//! Windows: stage a verified release into `<root>\versions\<version>-<sha12>\` (a raw `.exe`
//! is copied, a `.zip` is expanded with `Expand-Archive`), require a `Valid` Authenticode
//! signature from the expected publisher, then atomically rewrite the `current-version`
//! receipt and relaunch the new executable once this process exits.

use std::path::{Path, PathBuf};

use super::fsops;
use super::verify::{ToolRunner, WINDOWS_PUBLISHER, powershell_quote, verify_windows_authenticode};

/// The executable's file name inside a version directory.
pub(crate) const EXE_NAME: &str = "somewhere-desktop.exe";
/// The receipt naming the active version directory.
pub(crate) const CURRENT_RECEIPT: &str = "current-version";
const PREVIOUS_RECEIPT: &str = "previous-version";

/// Stages `artifact` into `<root>/versions/<dir_name>/` and verifies its signature.
pub(crate) fn stage(
    root: &Path,
    dir_name: &str,
    artifact: &Path,
    run: ToolRunner<'_>,
) -> Result<PathBuf, String> {
    let versions = root.join("versions");
    std::fs::create_dir_all(&versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let dest = versions.join(dir_name);
    let tmp = versions.join(format!(".{dir_name}.tmp-{}", fsops::random_suffix()));
    let result = (|| {
        std::fs::create_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let is_zip = artifact
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip {
            let script = format!(
                "Expand-Archive -LiteralPath {} -DestinationPath {} -Force",
                powershell_quote(&artifact.display().to_string()),
                powershell_quote(&tmp.display().to_string())
            );
            let out = run(
                "powershell.exe",
                &[
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    script,
                ],
            )?;
            if !out.success {
                return Err(format!("Couldn't unpack the update: {}", out.stderr.trim()));
            }
        } else {
            fsops::copy_executable(artifact, &tmp.join(EXE_NAME)).map_err(|e| e.to_string())?;
        }
        let exe = tmp.join(EXE_NAME);
        if !exe.is_file() {
            return Err(format!("The update has no {EXE_NAME}."));
        }
        verify_windows_authenticode(&exe, WINDOWS_PUBLISHER, run)?;
        fsops::remove_any(&dest).map_err(|e| e.to_string())?;
        fsops::rename(&tmp, &dest).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        drop(fsops::remove_any(&tmp));
    }
    result.map(|()| dest)
}

/// Atomically records `version_dir` as current, keeping the old receipt as previous.
pub(crate) fn activate(root: &Path, version_dir: &Path) -> Result<(), String> {
    let name = version_dir
        .file_name()
        .ok_or("The staged version has no directory name.")?
        .to_string_lossy()
        .into_owned();
    if let Ok(old) = std::fs::read_to_string(root.join(CURRENT_RECEIPT))
        && old.trim() != name
    {
        fsops::write_atomic(&root.join(PREVIOUS_RECEIPT), old.trim().as_bytes())
            .map_err(|e| e.to_string())?;
    }
    fsops::write_atomic(&root.join(CURRENT_RECEIPT), name.as_bytes()).map_err(|e| e.to_string())
}

/// The executable the receipt names.
#[must_use]
pub(crate) fn relaunch_exe(root: &Path) -> Option<PathBuf> {
    let name = std::fs::read_to_string(root.join(CURRENT_RECEIPT)).ok()?;
    let name = name.trim();
    (!name.is_empty() && !name.contains(['/', '\\']) && name != "..")
        .then(|| root.join("versions").join(name).join(EXE_NAME))
}

/// PowerShell arguments that wait for `pid` to exit, then start `exe`.
#[must_use]
pub(crate) fn relaunch_args(pid: u32, exe: &Path) -> Vec<String> {
    vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-WindowStyle".into(),
        "Hidden".into(),
        "-Command".into(),
        format!(
            "Wait-Process -Id {pid} -Timeout 60 -ErrorAction SilentlyContinue; Start-Process -FilePath {}",
            powershell_quote(&exe.display().to_string())
        ),
    ]
}

/// Removes temp staging and version directories neither receipt names.
pub(crate) fn cleanup(root: &Path) -> Vec<PathBuf> {
    let read = |f: &str| {
        std::fs::read_to_string(root.join(f))
            .map(|s| s.trim().to_owned())
            .ok()
    };
    let Some(current) = read(CURRENT_RECEIPT) else {
        return Vec::new();
    };
    let previous = read(PREVIOUS_RECEIPT);
    fsops::entries(&root.join("versions"))
        .into_iter()
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            name != current && Some(&name) != previous.as_ref()
        })
        .filter(|p| fsops::remove_any(p).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::verify::ToolOutput;

    fn runner(valid: bool) -> impl Fn(&str, &[String]) -> Result<ToolOutput, String> {
        move |_: &str, _: &[String]| {
            Ok(ToolOutput {
                success: true,
                stdout: if valid {
                    format!("Valid|{WINDOWS_PUBLISHER}")
                } else {
                    "HashMismatch|".into()
                },
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn stages_signed_exe_updates_receipt_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Somewhere");
        let exe = tmp.path().join("somewhere-desktop-0.3.0-windows-x64.exe");
        fsops::write_atomic(&exe, b"MZ...").unwrap();
        let d1 = stage(&root, "0.2.0-aaaaaaaaaaaa", &exe, &runner(true)).unwrap();
        activate(&root, &d1).unwrap();
        let d2 = stage(&root, "0.3.0-bbbbbbbbbbbb", &exe, &runner(true)).unwrap();
        activate(&root, &d2).unwrap();
        assert_eq!(relaunch_exe(&root), Some(d2.join(EXE_NAME)));
        assert_eq!(
            std::fs::read_to_string(root.join(PREVIOUS_RECEIPT)).unwrap(),
            "0.2.0-aaaaaaaaaaaa"
        );
        let d0 = stage(&root, "0.1.0-cccccccccccc", &exe, &runner(true)).unwrap();
        assert_eq!(cleanup(&root), vec![d0]);
        assert!(d1.exists() && d2.exists());
        let args = relaunch_args(7, &d2.join(EXE_NAME));
        assert!(args.last().unwrap().starts_with("Wait-Process -Id 7"));
    }

    #[test]
    fn refuses_bad_authenticode_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Somewhere");
        let exe = tmp.path().join("x.exe");
        fsops::write_atomic(&exe, b"MZ").unwrap();
        assert!(stage(&root, "0.3.0-x", &exe, &runner(false)).is_err());
        assert!(fsops::entries(&root.join("versions")).is_empty());
        assert_eq!(relaunch_exe(&root), None);
    }
}

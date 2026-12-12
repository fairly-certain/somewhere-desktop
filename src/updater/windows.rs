//! Windows: stage a verified standalone `.exe` into `<root>\\versions\\<version>-<sha12>\\`,
//! require a `Valid` Authenticode signature from the pinned certificate, then atomically
//! rewrite the `current-version` receipt and relaunch the new executable once this process
//! exits.
//!
//! Archives are refused outright: Rune's DX12 renderer loads shader-compiler DLLs from beside
//! the executable, so an unsigned DLL unpacked next to a signed `.exe` would run as the app.
//! Only the single verified executable is ever copied into a version directory. Staging,
//! activation and cleanup follow the same lock, manifest and staging marker as Linux
//! ([`super::managed`]).

use std::path::{Path, PathBuf};

use super::fsops;
use super::managed::{self, UpdaterLock, VERSIONS};
use super::verify::{ToolRunner, powershell_args, verify_file_sha256, verify_windows_authenticode};

/// The executable's file name inside a version directory.
pub(crate) const EXE_NAME: &str = "somewhere-desktop.exe";
/// The receipt naming the active version directory.
pub(crate) const CURRENT_RECEIPT: &str = "current-version";
const PREVIOUS_RECEIPT: &str = "previous-version";
/// The environment variables [`RELAUNCH_SCRIPT`] reads.
pub(crate) const OLD_PID_ENV: &str = "SW_OLD_PID";
pub(crate) const RELAUNCH_EXE_ENV: &str = "SW_RELAUNCH_EXE";
/// Waits for the old process, then starts the new executable. A constant: the PID and path
/// arrive only through the environment.
pub(crate) const RELAUNCH_SCRIPT: &str = "$ErrorActionPreference = 'SilentlyContinue'; \
Wait-Process -Id ([int]$env:SW_OLD_PID) -Timeout 60; \
Start-Process -FilePath $env:SW_RELAUNCH_EXE";

/// Whether `path` is a PE executable (`MZ`) rather than an archive or anything else.
fn check_standalone_exe(path: &Path) -> Result<(), String> {
    use std::io::Read as _;
    if path
        .extension()
        .is_some_and(|e| !e.eq_ignore_ascii_case("exe"))
    {
        return Err("The Windows update must be a standalone .exe, not an archive.".into());
    }
    let mut magic = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if magic == *b"MZ" {
        Ok(())
    } else {
        Err("The Windows update is not a standalone PE executable.".into())
    }
}

/// Copies the standalone executable `artifact` (SHA-256 `sha256`) into
/// `<root>/versions/<dir_name>/`, verifies the copy's Authenticode signature against
/// `thumbprint`, and marks it staged.
pub(crate) fn stage(
    root: &Path,
    dir_name: &str,
    artifact: &Path,
    sha256: &str,
    thumbprint: Option<&str>,
    run: ToolRunner<'_>,
    lock: &UpdaterLock,
) -> Result<PathBuf, String> {
    check_standalone_exe(artifact)?;
    let versions = root.join(VERSIONS);
    std::fs::create_dir_all(&versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    if read_receipt(root, CURRENT_RECEIPT).as_deref() == Some(dir_name) {
        return Err("Refusing to restage the running version.".into());
    }
    managed::record_version(root, dir_name, lock)?;
    let dest = versions.join(dir_name);
    let tmp = versions.join(format!(".{dir_name}.tmp-{}", fsops::random_suffix()));
    let result = (|| {
        std::fs::create_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let exe = tmp.join(EXE_NAME);
        fsops::copy_executable(artifact, &exe).map_err(|e| e.to_string())?;
        verify_file_sha256(&exe, sha256)?;
        verify_windows_authenticode(&exe, thumbprint, run)?;
        fsops::remove_any(&dest).map_err(|e| e.to_string())?;
        fsops::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        managed::write_staging(root, dir_name, sha256, lock)
    })();
    if result.is_err() {
        drop(fsops::remove_any(&tmp));
    }
    result.map(|()| dest)
}

fn read_receipt(root: &Path, file: &str) -> Option<String> {
    let name = std::fs::read_to_string(root.join(file)).ok()?;
    let name = name.trim();
    managed::plain_name(name).then(|| name.to_owned())
}

/// Under the lock, re-checks that `version_dir`'s executable still hashes to `sha256`, then
/// atomically records it as current, keeping the old receipt as previous.
pub(crate) fn activate(root: &Path, version_dir: &Path, sha256: &str) -> Result<(), String> {
    let name = version_dir
        .file_name()
        .ok_or("The staged version has no directory name.")?
        .to_string_lossy()
        .into_owned();
    if version_dir.parent() != Some(root.join(VERSIONS).as_path()) || !managed::plain_name(&name) {
        return Err("The staged version is outside this install's versions directory.".into());
    }
    let lock = UpdaterLock::acquire(root)?;
    let exe = version_dir.join(EXE_NAME);
    if !std::fs::symlink_metadata(&exe).is_ok_and(|m| m.is_file()) {
        return Err("The staged update is gone; download it again.".into());
    }
    verify_file_sha256(&exe, sha256)
        .map_err(|e| format!("The staged update changed since it was verified: {e}"))?;
    if let Some(old) = read_receipt(root, CURRENT_RECEIPT)
        && old != name
    {
        fsops::write_atomic(&root.join(PREVIOUS_RECEIPT), old.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    fsops::write_atomic(&root.join(CURRENT_RECEIPT), name.as_bytes()).map_err(|e| e.to_string())?;
    managed::clear_staging_if_matches(root, &name, sha256, &lock);
    Ok(())
}

/// The executable the receipt names.
#[must_use]
pub(crate) fn relaunch_exe(root: &Path) -> Option<PathBuf> {
    read_receipt(root, CURRENT_RECEIPT).map(|name| root.join(VERSIONS).join(name).join(EXE_NAME))
}

/// PowerShell arguments for the constant [`RELAUNCH_SCRIPT`].
#[must_use]
pub(crate) fn relaunch_args() -> Vec<String> {
    let mut args = powershell_args(RELAUNCH_SCRIPT);
    args.splice(2..2, ["-WindowStyle".to_owned(), "Hidden".to_owned()]);
    args
}

/// The environment [`RELAUNCH_SCRIPT`] reads: the old PID and the new executable.
#[must_use]
pub(crate) fn relaunch_env(pid: u32, exe: &Path) -> Vec<(&'static str, String)> {
    vec![
        (OLD_PID_ENV, pid.to_string()),
        (RELAUNCH_EXE_ENV, exe.display().to_string()),
    ]
}

/// Removes temp staging and recorded version directories neither receipt nor the staging
/// marker names. Skips everything while another process holds the lock.
pub(crate) fn cleanup(root: &Path) -> Vec<PathBuf> {
    let Ok(Some(lock)) = UpdaterLock::try_acquire(&root.join(managed::LOCK_FILE)) else {
        return Vec::new();
    };
    let Some(current) = read_receipt(root, CURRENT_RECEIPT) else {
        return Vec::new();
    };
    let mut retained = vec![current];
    retained.extend(read_receipt(root, PREVIOUS_RECEIPT));
    retained.extend(managed::staging(root).map(|s| s.version_dir));
    managed::prune(root, &retained, &lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::download::tests::sha;
    use crate::updater::verify::tests::{THUMB, fake};
    use crate::updater::verify::{AUTHENTICODE_SCRIPT, ToolEnv, ToolOutput};

    fn runner(valid: bool) -> impl Fn(&str, &[String], ToolEnv<'_>) -> Result<ToolOutput, String> {
        move |_: &str, args: &[String], _: ToolEnv<'_>| {
            assert_eq!(args.last().map(String::as_str), Some(AUTHENTICODE_SCRIPT));
            Ok(ToolOutput {
                success: true,
                stdout: if valid {
                    format!("Valid|{THUMB}|")
                } else {
                    "HashMismatch||".into()
                },
                stderr: String::new(),
            })
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Somewhere");
        std::fs::create_dir_all(&root).unwrap();
        (tmp, root)
    }

    fn stage_one(root: &Path, name: &str, exe: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
        let lock = UpdaterLock::acquire(root).unwrap();
        stage(
            root,
            name,
            exe,
            &sha(bytes),
            Some(THUMB),
            &runner(true),
            &lock,
        )
    }

    #[test]
    fn stages_signed_exe_updates_receipt_and_cleans_up() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (tmp, root) = setup();
        let exe = tmp.path().join("somewhere-desktop-0.3.0-windows-x64.exe");
        let bytes = b"MZ...";
        fsops::write_atomic(&exe, bytes).unwrap();
        let d1 = stage_one(&root, "0.2.0-aaaaaaaaaaaa", &exe, bytes).unwrap();
        activate(&root, &d1, &sha(bytes)).unwrap();
        let d2 = stage_one(&root, "0.3.0-bbbbbbbbbbbb", &exe, bytes).unwrap();
        // Only the single verified executable lands in the version directory.
        assert_eq!(fsops::entries(&d2), [d2.join(EXE_NAME)]);
        activate(&root, &d2, &sha(bytes)).unwrap();
        assert_eq!(relaunch_exe(&root), Some(d2.join(EXE_NAME)));
        assert_eq!(
            std::fs::read_to_string(root.join(PREVIOUS_RECEIPT)).unwrap(),
            "0.2.0-aaaaaaaaaaaa"
        );
        let d0 = stage_one(&root, "0.1.0-cccccccccccc", &exe, bytes).unwrap();
        // The staged-but-unapplied release survives cleanup...
        assert!(cleanup(&root).is_empty());
        // ...until the marker moves on.
        managed::clear_staging(&root, &UpdaterLock::acquire(&root).unwrap());
        let foreign = root.join("versions/handmade");
        std::fs::create_dir_all(&foreign).unwrap();
        assert_eq!(cleanup(&root), vec![d0]);
        assert!(d1.exists() && d2.exists() && foreign.exists());
    }

    #[test]
    fn activating_an_older_release_keeps_a_newer_staging_marker() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (tmp, root) = setup();
        let (one, two) = (b"MZ one".as_slice(), b"MZ two".as_slice());
        let exe1 = tmp.path().join("one.exe");
        let exe2 = tmp.path().join("two.exe");
        fsops::write_atomic(&exe1, one).unwrap();
        fsops::write_atomic(&exe2, two).unwrap();
        // Process A staged release 1; process B then staged release 2.
        let d1 = stage_one(&root, "0.2.0-aaaaaaaaaaaa", &exe1, one).unwrap();
        let d2 = stage_one(&root, "0.3.0-bbbbbbbbbbbb", &exe2, two).unwrap();
        // A activates release 1: B's marker for release 2 survives, and so does release 2.
        activate(&root, &d1, &sha(one)).unwrap();
        let marker = managed::staging(&root).unwrap();
        assert_eq!(marker.version_dir, "0.3.0-bbbbbbbbbbbb");
        assert_eq!(marker.sha256, sha(two));
        assert!(cleanup(&root).is_empty());
        activate(&root, &d2, &sha(two)).unwrap();
        assert_eq!(managed::staging(&root), None);
    }

    #[test]
    fn relaunch_passes_pid_and_path_only_through_the_environment() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let exe = Path::new("C:\\it\u{2019}s; $(evil)\\somewhere-desktop.exe");
        let args = relaunch_args();
        assert_eq!(args.last().map(String::as_str), Some(RELAUNCH_SCRIPT));
        assert!(args.iter().any(|a| a == "Hidden"));
        assert!(args.iter().all(|a| !a.contains("evil") && !a.contains('7')));
        assert_eq!(
            relaunch_env(7, exe),
            [
                (OLD_PID_ENV, "7".to_owned()),
                (RELAUNCH_EXE_ENV, exe.display().to_string())
            ]
        );
        assert!(
            RELAUNCH_SCRIPT.contains("$env:SW_OLD_PID")
                && RELAUNCH_SCRIPT.contains("$env:SW_RELAUNCH_EXE")
        );
    }

    #[test]
    fn refuses_archives_non_pe_files_bad_authenticode_and_unpinned_builds() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (tmp, root) = setup();
        let lock = UpdaterLock::acquire(&root).unwrap();
        let never = |_: &str, _: &[String], _: ToolEnv<'_>| -> Result<ToolOutput, String> {
            panic!("no tool may run for an archive or a non-PE file")
        };
        // A ZIP (by name or by content) is refused before anything is unpacked or verified.
        let zip = tmp.path().join("update.zip");
        fsops::write_atomic(&zip, b"PK\x03\x04...").unwrap();
        assert!(
            stage(
                &root,
                "0.3.0-x",
                &zip,
                &sha(b"PK\x03\x04..."),
                Some(THUMB),
                &never,
                &lock
            )
            .is_err_and(|e| e.contains("standalone"))
        );
        let disguised = tmp.path().join("update.exe");
        fsops::write_atomic(&disguised, b"PK\x03\x04...").unwrap();
        assert!(
            stage(
                &root,
                "0.3.0-x",
                &disguised,
                &sha(b"PK\x03\x04..."),
                Some(THUMB),
                &never,
                &lock
            )
            .is_err_and(|e| e.contains("PE"))
        );

        let exe = tmp.path().join("x.exe");
        fsops::write_atomic(&exe, b"MZ").unwrap();
        assert!(
            stage(
                &root,
                "0.3.0-x",
                &exe,
                &sha(b"MZ"),
                Some(THUMB),
                &runner(false),
                &lock
            )
            .is_err()
        );
        assert!(
            stage(
                &root,
                "0.3.0-x",
                &exe,
                &sha(b"MZ"),
                None,
                &fake(true, "Valid||"),
                &lock
            )
            .is_err_and(|e| e.contains("pinned"))
        );
        assert!(
            stage(
                &root,
                "0.3.0-x",
                &exe,
                &"0".repeat(64),
                Some(THUMB),
                &runner(true),
                &lock
            )
            .is_err()
        );
        assert!(fsops::entries(&root.join("versions")).is_empty());
        assert_eq!(relaunch_exe(&root), None);
    }
}

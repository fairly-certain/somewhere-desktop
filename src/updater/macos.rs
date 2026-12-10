//! macOS: unpack a verified `.zip` beside `Somewhere.app` (same volume, so the final moves are
//! renames), check its Developer ID signature and bundle ID, and hand the swap to a detached
//! `/bin/sh` script that waits for this process to exit, moves `Somewhere.app` to
//! `Somewhere.app.previous`, moves the staged bundle into place (rolling back if that fails)
//! and opens it. The next launch removes `Somewhere.app.previous` and stale staging.

use std::path::{Path, PathBuf};

use super::fsops;
use super::verify::{ToolRunner, verify_macos_bundle};

const STAGED_SUFFIX: &str = ".staged";
const PREVIOUS_SUFFIX: &str = ".previous";
const STAGING_PREFIX: &str = ".Somewhere.app.staging-";
const SCRIPT_PREFIX: &str = ".somewhere-swap-";

fn sibling(bundle: &Path, suffix: &str) -> Option<PathBuf> {
    let name = bundle.file_name()?.to_string_lossy().into_owned();
    Some(bundle.with_file_name(format!("{name}{suffix}")))
}

/// Where a staged bundle waits for the swap: `<parent>/.Somewhere.app.staged`.
pub(crate) fn staged_path(bundle: &Path) -> Option<PathBuf> {
    let name = bundle.file_name()?.to_string_lossy().into_owned();
    Some(bundle.with_file_name(format!(".{name}{STAGED_SUFFIX}")))
}

/// Unpacks `zip` with `ditto` into a private staging directory beside `bundle`, verifies the
/// `.app` inside, and moves it to [`staged_path`]. Returns the staged bundle.
pub(crate) fn stage(bundle: &Path, zip: &Path, run: ToolRunner<'_>) -> Result<PathBuf, String> {
    let parent = bundle
        .parent()
        .ok_or("The app bundle has no parent directory.")?;
    let staged = staged_path(bundle).ok_or("The app bundle has no name.")?;
    let staging = parent.join(format!("{STAGING_PREFIX}{}", fsops::random_suffix()));
    let result = (|| {
        std::fs::create_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        let args = vec![
            "-x".into(),
            "-k".into(),
            zip.display().to_string(),
            staging.display().to_string(),
        ];
        let out = run("/usr/bin/ditto", &args)?;
        if !out.success {
            return Err(format!("Couldn't unpack the update: {}", out.stderr.trim()));
        }
        let app = find_app(&staging)?;
        verify_macos_bundle(&app, run)?;
        fsops::remove_any(&staged).map_err(|e| e.to_string())?;
        fsops::rename(&app, &staged).map_err(|e| e.to_string())
    })();
    drop(fsops::remove_any(&staging));
    result.map(|()| staged)
}

/// The single `.app` bundle in `dir`.
fn find_app(dir: &Path) -> Result<PathBuf, String> {
    let apps: Vec<PathBuf> = fsops::entries(dir)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
        .collect();
    match apps.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("The update archive has no .app bundle.".into()),
        _ => Err("The update archive has more than one .app bundle.".into()),
    }
}

/// Quotes `text` for a POSIX shell.
#[must_use]
pub(crate) fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The swap script: waits for `pid`, backs up `bundle`, moves `staged` in, rolls back on
/// failure, and opens whichever bundle ends up in place.
#[must_use]
pub(crate) fn swap_script(bundle: &Path, staged: &Path, pid: u32) -> String {
    let app = sh_quote(&bundle.display().to_string());
    let staged = sh_quote(&staged.display().to_string());
    let previous = sibling(bundle, PREVIOUS_SUFFIX)
        .map(|p| sh_quote(&p.display().to_string()))
        .unwrap_or_default();
    format!(
        "#!/bin/sh\n\
         # Somewhere Desktop update swap (generated; deletes itself).\n\
         pid={pid}\napp={app}\nstaged={staged}\nprevious={previous}\n\
         i=0\n\
         while kill -0 \"$pid\" 2>/dev/null; do\n  i=$((i+1)); [ \"$i\" -gt 600 ] && exit 1\n  sleep 0.1\ndone\n\
         rm -rf \"$previous\"\n\
         if mv \"$app\" \"$previous\"; then\n  if mv \"$staged\" \"$app\"; then\n    rm -f \"$0\"\n    exec open -n \"$app\"\n  fi\n  mv \"$previous\" \"$app\"\nfi\n\
         rm -f \"$0\"\n\
         exec open -n \"$app\"\n"
    )
}

/// Writes the swap script beside `bundle` (`0700`) and returns its path.
pub(crate) fn write_swap_script(bundle: &Path, staged: &Path, pid: u32) -> Result<PathBuf, String> {
    let parent = bundle
        .parent()
        .ok_or("The app bundle has no parent directory.")?;
    let path = parent.join(format!("{SCRIPT_PREFIX}{}.sh", fsops::random_suffix()));
    fsops::write_atomic(&path, swap_script(bundle, staged, pid).as_bytes())
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Removes `Somewhere.app.previous` from a finished swap, unpack staging, unused staged
/// bundles and stale swap scripts beside `bundle`.
pub(crate) fn cleanup(bundle: &Path) -> Vec<PathBuf> {
    let Some(parent) = bundle.parent() else {
        return Vec::new();
    };
    let mut targets: Vec<PathBuf> = [sibling(bundle, PREVIOUS_SUFFIX), staged_path(bundle)]
        .into_iter()
        .flatten()
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    targets.extend(fsops::entries(parent).into_iter().filter(|p| {
        p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with(STAGING_PREFIX) || n.starts_with(SCRIPT_PREFIX)
        })
    }));
    targets
        .into_iter()
        .filter(|p| fsops::remove_any(p).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::verify::{BUNDLE_ID, ToolOutput};

    fn make_app(dir: &Path, id: &str) {
        let app = dir.join("Somewhere.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        let plist = format!(
            "<plist><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"
        );
        fsops::write_atomic(&app.join("Info.plist"), plist.as_bytes()).unwrap();
    }

    /// Fakes `ditto` by creating a bundle in the destination, and `codesign` as `signed`.
    fn runner(
        id: &'static str,
        signed: bool,
    ) -> impl Fn(&str, &[String]) -> Result<ToolOutput, String> {
        move |prog: &str, args: &[String]| {
            let success = if prog.ends_with("ditto") {
                make_app(Path::new(args.last().unwrap()), id);
                true
            } else {
                signed
            };
            Ok(ToolOutput {
                success,
                ..ToolOutput::default()
            })
        }
    }

    #[test]
    fn stages_verified_bundle_beside_the_app() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let zip = tmp.path().join("update.zip");
        let staged = stage(&bundle, &zip, &runner(BUNDLE_ID, true)).unwrap();
        assert_eq!(staged, tmp.path().join(".Somewhere.app.staged"));
        assert!(staged.join("Contents/Info.plist").is_file());
        assert!(
            !fsops::entries(tmp.path())
                .iter()
                .any(|p| p.to_string_lossy().contains("staging-")),
            "unpack staging is removed"
        );
    }

    #[test]
    fn refuses_unsigned_or_foreign_bundles() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        let zip = tmp.path().join("update.zip");
        assert!(
            stage(&bundle, &zip, &runner(BUNDLE_ID, false)).is_err_and(|e| e.contains("codesign"))
        );
        assert!(
            stage(&bundle, &zip, &runner("com.example.other", true))
                .is_err_and(|e| e.contains("identifier"))
        );
        assert!(staged_path(&bundle).is_some_and(|p| !p.exists()));
        assert!(fsops::entries(tmp.path()).is_empty());
    }

    #[test]
    fn swap_script_backs_up_swaps_rolls_back_and_quotes_paths() {
        let bundle = Path::new("/Users/o'neil/Applications/Somewhere.app");
        let staged = staged_path(bundle).unwrap();
        let script = swap_script(bundle, &staged, 4242);
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("pid=4242"));
        assert!(script.contains("app='/Users/o'\\''neil/Applications/Somewhere.app'"));
        assert!(
            script.contains("previous='/Users/o'\\''neil/Applications/Somewhere.app.previous'")
        );
        assert!(script.contains("kill -0 \"$pid\""));
        let backup = script.find("mv \"$app\" \"$previous\"").unwrap();
        let swap = script.find("mv \"$staged\" \"$app\"").unwrap();
        let rollback = script.find("mv \"$previous\" \"$app\"").unwrap();
        assert!(backup < swap && swap < rollback);
        assert!(script.contains("open -n \"$app\""));
        assert_eq!(sh_quote("a b"), "'a b'");
    }

    #[test]
    fn writes_private_script_and_cleans_previous_on_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let staged = staged_path(&bundle).unwrap();
        let script = write_swap_script(&bundle, &staged, 1).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        std::fs::create_dir_all(tmp.path().join("Somewhere.app.previous/Contents")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".Somewhere.app.staging-abc")).unwrap();
        let removed = cleanup(&bundle);
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert!(bundle.exists(), "the live bundle is never touched");
        assert!(!script.exists());
    }
}

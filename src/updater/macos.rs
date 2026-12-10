//! macOS: unpack a verified `.zip` beside `Somewhere.app` (same volume, so the final moves are
//! renames) after a bounded inspection of the archive ([`super::zipcheck`]), check its
//! Developer ID signature, pinned Team ID and bundle ID, and move it to a per-release sibling
//! (`.Somewhere.app.staged-<version>-<sha12>`) named by a staging marker
//! (`.Somewhere.app.staging.json`). All of that runs under the updater lock beside the bundle.
//!
//! A detached `/bin/sh` script waits for this process to exit, re-checks the staged bundle's
//! signature against the same code requirement, moves `Somewhere.app` to
//! `Somewhere.app.previous`, moves the staged bundle into place (rolling back if that fails)
//! and opens it. The next launch removes `Somewhere.app.previous`, stale staging and staged
//! bundles the marker does not name, unless another process holds the updater lock.

use std::path::{Path, PathBuf};

use super::fsops;
use super::managed::{self, UpdaterLock};
use super::verify::{ToolRunner, apple_team_id, macos_requirement, verify_macos_bundle};
use super::zipcheck::{self, ZipLimits};

const STAGED_INFIX: &str = ".staged";
const MARKER_SUFFIX: &str = ".staging.json";
const PREVIOUS_SUFFIX: &str = ".previous";
const STAGING_PREFIX: &str = ".Somewhere.app.staging-";
const SCRIPT_PREFIX: &str = ".somewhere-swap-";
const LOCK_SUFFIX: &str = ".updater.lock";

fn bundle_name(bundle: &Path) -> Option<String> {
    Some(bundle.file_name()?.to_string_lossy().into_owned())
}

/// The updater lock beside the bundle (`<parent>/.Somewhere.app.updater.lock`): never inside
/// the bundle, where a stray file would break its code signature.
pub(crate) fn lock_path(bundle: &Path) -> Option<PathBuf> {
    let name = bundle_name(bundle)?;
    Some(bundle.with_file_name(format!(".{name}{LOCK_SUFFIX}")))
}

/// The staging marker beside the bundle (`<parent>/.Somewhere.app.staging.json`).
pub(crate) fn marker_path(bundle: &Path) -> Option<PathBuf> {
    let name = bundle_name(bundle)?;
    Some(bundle.with_file_name(format!(".{name}{MARKER_SUFFIX}")))
}

fn sibling(bundle: &Path, suffix: &str) -> Option<PathBuf> {
    let name = bundle_name(bundle)?;
    Some(bundle.with_file_name(format!("{name}{suffix}")))
}

/// Where release `release` (`<version>-<sha12>`) waits for the swap:
/// `<parent>/.Somewhere.app.staged-<release>`. Each release has its own path, so staging one
/// never overwrites a bundle another release's swap script names.
pub(crate) fn staged_path(bundle: &Path, release: &str) -> Option<PathBuf> {
    if !managed::plain_name(release) {
        return None;
    }
    let name = bundle_name(bundle)?;
    Some(bundle.with_file_name(format!(".{name}{STAGED_INFIX}-{release}")))
}

/// Inspects `zip` against [`ZipLimits::UPDATE`], unpacks it with `ditto` into a private
/// staging directory beside `bundle`, verifies the `.app` inside against `team_id`, moves it
/// to [`staged_path`] for `release` and names it in the staging marker. The caller holds the
/// updater lock beside the bundle. Returns the staged bundle.
pub(crate) fn stage(
    bundle: &Path,
    release: &str,
    zip: &Path,
    sha256: &str,
    team_id: Option<&str>,
    run: ToolRunner<'_>,
    lock: &UpdaterLock,
) -> Result<PathBuf, String> {
    zipcheck::inspect(zip, ZipLimits::UPDATE)?;
    let parent = bundle
        .parent()
        .ok_or("The app bundle has no parent directory.")?;
    let staged = staged_path(bundle, release).ok_or("The release has no usable name.")?;
    let marker = marker_path(bundle).ok_or("The app bundle has no name.")?;
    let staging = parent.join(format!("{STAGING_PREFIX}{}", fsops::random_suffix()));
    let result = (|| {
        fsops::create_private_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        let args = vec![
            "-x".into(),
            "-k".into(),
            zip.display().to_string(),
            staging.display().to_string(),
        ];
        let out = run("/usr/bin/ditto", &args, &[])?;
        if !out.success {
            return Err(format!("Couldn't unpack the update: {}", out.stderr.trim()));
        }
        zipcheck::check_extracted(&staging, ZipLimits::UPDATE)?;
        let app = find_app(&staging)?;
        verify_macos_bundle(&app, team_id, run)?;
        fsops::remove_any(&staged).map_err(|e| e.to_string())?;
        fsops::rename(&app, &staged).map_err(|e| e.to_string())?;
        managed::write_staging_file(&marker, release, sha256, lock)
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

/// The swap script: waits for `pid`, takes the per-bundle updater lock (`flock`) across the
/// whole critical section (verification, backup, swap and rollback), re-verifies `staged`
/// against the code requirement for `team_id`, backs up `bundle`, moves `staged` in, rolls
/// back on failure, releases the lock, and opens whichever bundle ends up in place.
///
/// The critical section runs inline under `/usr/bin/perl`'s `flock` rather than re-reading
/// `$0`, so even if another launch's cleanup unlinks the script while it waits for `pid`, the
/// locked swap still completes safely.
#[must_use]
pub(crate) fn swap_script(bundle: &Path, staged: &Path, pid: u32, team_id: &str) -> String {
    let app = sh_quote(&bundle.display().to_string());
    let staged = sh_quote(&staged.display().to_string());
    let previous = sibling(bundle, PREVIOUS_SUFFIX)
        .map(|p| sh_quote(&p.display().to_string()))
        .unwrap_or_default();
    let lock = lock_path(bundle)
        .map(|p| sh_quote(&p.display().to_string()))
        .unwrap_or_default();
    let req = sh_quote(&format!("-R{}", macos_requirement(team_id)));
    format!(
        "#!/bin/sh\n\
         # Somewhere Desktop update swap (generated; deletes itself).\n\
         pid={pid}\napp={app}\nstaged={staged}\nprevious={previous}\nlock={lock}\nreq={req}\n\
         i=0\n\
         while kill -0 \"$pid\" 2>/dev/null; do\n  i=$((i+1)); [ \"$i\" -gt 600 ] && exit 1\n  sleep 0.1\ndone\n\
         /usr/bin/perl -e '\n\
         use Fcntl qw(:DEFAULT :flock);\n\
         my ($lock, $app, $staged, $previous, $req) = @ARGV;\n\
         sysopen(my $fh, $lock, O_WRONLY | O_CREAT | O_NOFOLLOW, 0600) or exit 1;\n\
         my $ok = 0;\n\
         for (1..300) {{\n\
           if (flock($fh, LOCK_EX | LOCK_NB)) {{ $ok = 1; last; }}\n\
           select(undef, undef, undef, 0.1);\n\
         }}\n\
         exit 1 unless $ok;\n\
         my $rc = system(\"/bin/sh\", \"-c\", q{{\n\
           if ! /usr/bin/codesign --verify --deep --strict \"$4\" \"$2\"; then exit 1; fi\n\
           rm -rf \"$3\"\n\
           if mv \"$1\" \"$3\"; then\n\
             if mv \"$2\" \"$1\"; then exit 0; fi\n\
             mv \"$3\" \"$1\"\n\
           fi\n\
           exit 1\n\
         }}, \"swap\", $app, $staged, $previous, $req);\n\
         close($fh);\n\
         exit($rc == 0 ? 0 : 1);\n\
         ' -- \"$lock\" \"$app\" \"$staged\" \"$previous\" \"$req\"\n\
         rm -f \"$0\"\n\
         exec open -n \"$app\"\n"
    )
}

/// Writes the swap script beside `bundle` (`0700`) and returns its path. Refuses a staged
/// path that is not one of this bundle's per-release siblings, and fails closed without a
/// pinned Team ID.
pub(crate) fn write_swap_script(
    bundle: &Path,
    staged: &Path,
    pid: u32,
    team_id: Option<&str>,
) -> Result<PathBuf, String> {
    let team_id = apple_team_id(team_id)?;
    let parent = bundle
        .parent()
        .ok_or("The app bundle has no parent directory.")?;
    let release = staged
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .and_then(|n| {
            let prefix = format!(".{}{STAGED_INFIX}-", bundle_name(bundle)?);
            n.strip_prefix(&prefix).map(str::to_owned)
        })
        .ok_or("The staged update is not beside this app bundle.")?;
    if staged_path(bundle, &release).as_deref() != Some(staged) {
        return Err("The staged update is not beside this app bundle.".into());
    }
    let path = parent.join(format!("{SCRIPT_PREFIX}{}.sh", fsops::random_suffix()));
    fsops::write_atomic(&path, swap_script(bundle, staged, pid, team_id).as_bytes())
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Under the updater lock: removes `Somewhere.app.previous` from a finished swap, unpack
/// staging, stale swap scripts, and staged bundles the staging marker does not name (a marker
/// naming a bundle that is gone goes too). Skips everything while another process holds the
/// lock; the staged bundle waiting for a restart is kept.
pub(crate) fn cleanup(bundle: &Path) -> Vec<PathBuf> {
    let (Some(parent), Some(name), Some(marker)) =
        (bundle.parent(), bundle_name(bundle), marker_path(bundle))
    else {
        return Vec::new();
    };
    let Some(Ok(Some(_lock))) = lock_path(bundle).map(|p| UpdaterLock::try_acquire(&p)) else {
        return Vec::new();
    };
    let keep = managed::staging_file(&marker)
        .and_then(|s| staged_path(bundle, &s.version_dir))
        .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()));
    let mut targets: Vec<PathBuf> = [sibling(bundle, PREVIOUS_SUFFIX)]
        .into_iter()
        .flatten()
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    if keep.is_none() && std::fs::symlink_metadata(&marker).is_ok() {
        targets.push(marker);
    }
    let staged_prefix = format!(".{name}{STAGED_INFIX}");
    targets.extend(fsops::entries(parent).into_iter().filter(|p| {
        if keep.as_deref() == Some(p.as_path()) {
            return false;
        }
        p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with(STAGING_PREFIX)
                || n.starts_with(SCRIPT_PREFIX)
                || n == staged_prefix
                || n.starts_with(&format!("{staged_prefix}-"))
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
    use crate::updater::verify::tests::TEAM;
    use crate::updater::verify::{BUNDLE_ID, ToolEnv, ToolOutput};
    use crate::updater::zipcheck::tests::{synthetic_zip, synthetic_zip_with_cd_trailer};

    /// A well-formed update archive for the inspector (`ditto` is faked).
    fn good_zip(dir: &Path) -> PathBuf {
        let zip = dir.join("update.zip");
        let entries = [
            ("Somewhere.app/", 0, 0o040_755),
            ("Somewhere.app/Contents/Info.plist", 100, 0o100_644),
        ];
        fsops::write_atomic(&zip, &synthetic_zip(&entries)).unwrap();
        zip
    }

    const RELEASE: &str = "0.3.0-abcdef012345";

    fn lock(bundle: &Path) -> UpdaterLock {
        UpdaterLock::try_acquire(&lock_path(bundle).unwrap())
            .unwrap()
            .unwrap()
    }

    /// The entries beside the bundle other than the updater lock file.
    fn leftovers(dir: &Path) -> Vec<PathBuf> {
        fsops::entries(dir)
            .into_iter()
            .filter(|p| !p.to_string_lossy().ends_with(LOCK_SUFFIX))
            .collect()
    }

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
    ) -> impl Fn(&str, &[String], ToolEnv<'_>) -> Result<ToolOutput, String> {
        move |prog: &str, args: &[String], _: ToolEnv<'_>| {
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
    fn stages_each_release_at_its_own_path_and_names_it_in_the_marker() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let zip = good_zip(tmp.path());
        let held = lock(&bundle);
        let run = runner(BUNDLE_ID, true);
        let a = stage(
            &bundle,
            RELEASE,
            &zip,
            &"a".repeat(64),
            Some(TEAM),
            &run,
            &held,
        )
        .unwrap();
        assert_eq!(
            a,
            tmp.path().join(".Somewhere.app.staged-0.3.0-abcdef012345")
        );
        assert!(a.join("Contents/Info.plist").is_file());
        let other = "0.4.0-0123456789ab";
        let b = stage(
            &bundle,
            other,
            &zip,
            &"b".repeat(64),
            Some(TEAM),
            &run,
            &held,
        )
        .unwrap();
        assert_ne!(
            a, b,
            "a second release never overwrites the first one's path"
        );
        assert!(a.is_dir() && b.is_dir());
        let marker = managed::staging_file(&marker_path(&bundle).unwrap()).unwrap();
        assert_eq!(marker.version_dir, other);
        assert_eq!(marker.sha256, "b".repeat(64));
        assert!(
            !fsops::entries(tmp.path())
                .iter()
                .any(|p| p.to_string_lossy().contains("staging-")),
            "unpack staging is removed"
        );
        assert_eq!(staged_path(&bundle, "../x"), None);
    }

    #[test]
    fn refuses_unsigned_or_foreign_bundles() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        let src = tempfile::tempdir().unwrap();
        let zip = good_zip(src.path());
        let held = lock(&bundle);
        let sha = "a".repeat(64);
        let try_stage = |id: &'static str, signed: bool, team: Option<&str>| {
            stage(
                &bundle,
                RELEASE,
                &zip,
                &sha,
                team,
                &runner(id, signed),
                &held,
            )
        };
        assert!(try_stage(BUNDLE_ID, false, Some(TEAM)).is_err_and(|e| e.contains("codesign")));
        assert!(
            try_stage("com.example.other", true, Some(TEAM))
                .is_err_and(|e| e.contains("identifier"))
        );
        assert!(try_stage(BUNDLE_ID, true, None).is_err_and(|e| e.contains("Team ID")));
        assert!(staged_path(&bundle, RELEASE).is_some_and(|p| !p.exists()));
        assert!(
            leftovers(tmp.path()).is_empty(),
            "{:?}",
            leftovers(tmp.path())
        );
    }

    #[test]
    fn refuses_hostile_archives_before_ditto_runs() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        let src = tempfile::tempdir().unwrap();
        let never = |_: &str, _: &[String], _: ToolEnv<'_>| -> Result<ToolOutput, String> {
            panic!("ditto must not run on a refused archive")
        };
        let held = lock(&bundle);
        let names: Vec<String> = (0..4097).map(|i| format!("Somewhere.app/f{i}")).collect();
        let many: Vec<(&str, u32, u32)> =
            names.iter().map(|n| (n.as_str(), 1, 0o100_644)).collect();
        for (label, entries) in [
            (
                "traversal",
                vec![("Somewhere.app/../../evil", 1, 0o100_644)],
            ),
            (
                "oversize",
                vec![("Somewhere.app/a", 600 * 1024 * 1024, 0o100_644)],
            ),
            ("too many", many),
        ] {
            let zip = src.path().join(format!("{label}.zip"));
            fsops::write_atomic(&zip, &synthetic_zip(&entries)).unwrap();
            let sha = "a".repeat(64);
            let staged = stage(&bundle, RELEASE, &zip, &sha, Some(TEAM), &never, &held);
            assert!(staged.is_err(), "{label}");
        }
        // A central directory with bytes past its counted entries is refused before ditto.
        let zip = src.path().join("trailer.zip");
        let trailer = synthetic_zip_with_cd_trailer(&[("Somewhere.app/", 0, 0o040_755)], b"junk");
        fsops::write_atomic(&zip, &trailer).unwrap();
        let sha = "a".repeat(64);
        let staged = stage(&bundle, RELEASE, &zip, &sha, Some(TEAM), &never, &held);
        assert!(staged.is_err_and(|e| e.contains("trailing")));
        assert!(leftovers(tmp.path()).is_empty(), "nothing extracted");
    }

    #[test]
    fn swap_script_holds_updater_lock_across_verify_swap_rollback_and_quotes_paths() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let bundle = Path::new("/Users/o'neil/Applications/Somewhere.app");
        let staged = staged_path(bundle, RELEASE).unwrap();
        let script = swap_script(bundle, &staged, 4242, TEAM);
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("pid=4242"));
        assert!(script.contains("app='/Users/o'\\''neil/Applications/Somewhere.app'"));
        assert!(script.contains(
            "staged='/Users/o'\\''neil/Applications/.Somewhere.app.staged-0.3.0-abcdef012345'"
        ));
        assert!(
            script.contains("previous='/Users/o'\\''neil/Applications/Somewhere.app.previous'")
        );
        assert!(script.contains(
            "lock='/Users/o'\\''neil/Applications/.Somewhere.app.updater.lock'"
        ));
        assert!(script.contains(&format!("req='-R{}'", macos_requirement(TEAM))));
        let wait = script.find("kill -0 \"$pid\"").unwrap();
        let take_lock = script.find("flock($fh, LOCK_EX | LOCK_NB)").unwrap();
        let recheck = script
            .find("if ! /usr/bin/codesign --verify --deep --strict \"$4\" \"$2\"; then exit 1; fi")
            .unwrap();
        let rm_prev = script.find("rm -rf \"$3\"").unwrap();
        let backup = script.find("mv \"$1\" \"$3\"").unwrap();
        let swap = script.find("mv \"$2\" \"$1\"").unwrap();
        let rollback = script.find("mv \"$3\" \"$1\"").unwrap();
        let release_lock = script.find("close($fh);").unwrap();
        let reopen = script.find("exec open -n \"$app\"").unwrap();
        assert!(
            wait < take_lock && take_lock < recheck && recheck < rm_prev && rm_prev < backup,
            "acquire lock after wait, re-verify under lock before touching previous or app"
        );
        assert!(
            backup < swap && swap < rollback && rollback < release_lock && release_lock < reopen,
            "hold lock through swap and rollback, release before reopening"
        );
        assert!(script.contains("O_NOFOLLOW"));
        assert_eq!(sh_quote("a b"), "'a b'");
    }

    #[test]
    #[cfg(unix)]
    fn swap_script_perl_lock_interlocks_with_rust_updater_lock() {
        let _gate = crate::updater::fsops::spawn_gate::spawning();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        let staged = staged_path(&bundle, RELEASE).unwrap();
        let lock_file = lock_path(&bundle).unwrap();
        let script = swap_script(&bundle, &staged, 999_999, TEAM);
        assert!(
            script.contains("flock($fh, LOCK_EX | LOCK_NB)"),
            "script uses flock"
        );
        // Hold Rust's UpdaterLock and confirm perl's non-blocking flock sees it as locked.
        let held = lock(&bundle);
        let probe = "use Fcntl qw(:DEFAULT :flock); \
            sysopen(my $fh, $ARGV[0], O_WRONLY | O_CREAT | O_NOFOLLOW, 0600) or exit 2; \
            exit(flock($fh, LOCK_EX | LOCK_NB) ? 0 : 1);";
        let args = ["-e".into(), probe.into(), lock_file.display().to_string()];
        let locked_out = crate::updater::verify::run_tool("/usr/bin/perl", &args, &[]).unwrap();
        assert!(
            !locked_out.success,
            "perl flock must fail with EWOULDBLOCK while UpdaterLock is held"
        );
        drop(held);
        let free_out = crate::updater::verify::run_tool("/usr/bin/perl", &args, &[]).unwrap();
        assert!(
            free_out.success,
            "perl flock must succeed once UpdaterLock is dropped: {}",
            free_out.stderr
        );
    }

    #[test]
    fn swap_script_needs_a_pinned_team_and_a_per_release_sibling() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        let staged = staged_path(&bundle, RELEASE).unwrap();
        assert!(write_swap_script(&bundle, &staged, 1, None).is_err_and(|e| e.contains("Team")));
        for bad in [
            tmp.path().join(".Somewhere.app.staged"),
            tmp.path()
                .join("elsewhere/.Somewhere.app.staged-0.3.0-abcdef012345"),
            tmp.path().join(".Somewhere.app.staged-../x"),
        ] {
            assert!(
                write_swap_script(&bundle, &bad, 1, Some(TEAM)).is_err(),
                "{bad:?}"
            );
        }
        assert!(leftovers(tmp.path()).is_empty());
    }

    #[test]
    fn writes_private_script_and_cleans_unreferenced_staging_on_startup() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("Somewhere.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let staged = staged_path(&bundle, RELEASE).unwrap();
        let script = write_swap_script(&bundle, &staged, 1, Some(TEAM)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let stale = staged_path(&bundle, "0.2.0-0123456789ab").unwrap();
        let legacy = tmp.path().join(".Somewhere.app.staged");
        for dir in [
            tmp.path().join("Somewhere.app.previous/Contents"),
            tmp.path().join(".Somewhere.app.staging-abc"),
            staged.clone(),
            stale.clone(),
            legacy.clone(),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let marker = marker_path(&bundle).unwrap();
        managed::write_staging_file(&marker, RELEASE, &"a".repeat(64), &lock(&bundle)).unwrap();
        // Another process staging an update holds the lock: nothing is touched.
        let held = lock(&bundle);
        assert!(cleanup(&bundle).is_empty());
        drop(held);
        let removed = cleanup(&bundle);
        assert_eq!(removed.len(), 5, "{removed:?}");
        assert!(
            staged.exists(),
            "the staged bundle the marker names is kept"
        );
        assert!(marker.exists());
        assert!(
            !stale.exists() && !legacy.exists(),
            "unreferenced staged bundles go"
        );
        assert!(bundle.exists(), "the live bundle is never touched");
        assert!(!script.exists());

        // Once the swap moved the staged bundle into place, the stale marker goes too.
        fsops::remove_any(&staged).unwrap();
        assert_eq!(cleanup(&bundle), vec![marker.clone()]);
        assert!(!marker.exists());
    }
}

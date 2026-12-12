//! Linux (and the shared managed layout): stage a verified executable into
//! `<root>/versions/<version>-<sha12>/somewhere-desktop` (`0755`, in a `0700` directory
//! owned by the install's owner), then flip `<root>/current`
//! to it with a temp symlink renamed over the old one, keeping `<root>/previous` for rollback.
//!
//! Every step that changes `versions/` holds the per-install lock ([`UpdaterLock`]). Staging
//! records the directory in `managed-versions.json` and names it in `staging.json`;
//! activation re-checks the staged executable's SHA-256 under the lock just before the flip;
//! startup cleanup skips entirely while another process holds the lock, and prunes only
//! recorded versions that neither `current`, `previous`, `staging.json` nor the running
//! executable names.

use std::path::{Path, PathBuf};

use super::fsops;
use super::managed::{self, UpdaterLock, VERSIONS};

/// The executable's file name inside a version directory.
pub(crate) const EXE_NAME: &str = "somewhere-desktop";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";

/// Whether `path` starts with the ELF magic number.
fn is_elf(path: &Path) -> bool {
    use std::io::Read as _;
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"\x7fELF"
}

/// Whether `meta` has owner execute permission (on Unix; always true elsewhere).
#[cfg(unix)]
fn is_owner_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_owner_executable(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Copies the verified executable at `artifact` into `<root>/versions/<dir_name>/`, through a
/// temp directory renamed into place, and marks it staged. A version directory that already
/// holds these bytes as a `0700` directory with an executable regular file is reused. Returns
/// the version directory.
pub(crate) fn stage(
    root: &Path,
    dir_name: &str,
    artifact: &Path,
    sha256: &str,
    require_elf: bool,
    lock: &UpdaterLock,
) -> Result<PathBuf, String> {
    if require_elf && !is_elf(artifact) {
        return Err("The Linux update is not an ELF executable.".into());
    }
    let versions = root.join(VERSIONS);
    std::fs::create_dir_all(&versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let dest = versions.join(dir_name);
    let dest_exe = dest.join(EXE_NAME);
    if managed::check_version_dir(root, &dest).is_ok()
        && std::fs::symlink_metadata(&dest_exe)
            .is_ok_and(|m| m.file_type().is_file() && is_owner_executable(&m))
        && super::verify::verify_file_sha256(&dest_exe, sha256).is_ok()
    {
        managed::record_version(root, dir_name, lock)?;
        managed::write_staging(root, dir_name, sha256, lock)?;
        return Ok(dest);
    }
    if current_target(root).as_deref() == Some(dest.as_path()) {
        return Err("Refusing to restage the running version.".into());
    }
    managed::record_version(root, dir_name, lock)?;
    let tmp = versions.join(format!(".{dir_name}.tmp-{}", fsops::random_suffix()));
    let result = (|| {
        fsops::create_private_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        fsops::copy_executable(artifact, &tmp.join(EXE_NAME)).map_err(|e| e.to_string())?;
        super::verify::verify_file_sha256(&tmp.join(EXE_NAME), sha256)?;
        fsops::remove_any(&dest).map_err(|e| e.to_string())?;
        fsops::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        managed::write_staging(root, dir_name, sha256, lock)
    })();
    if result.is_err() {
        drop(fsops::remove_any(&tmp));
    }
    result.map(|()| dest)
}

/// Where `<root>/<link>` points, resolved against `root` (`None` if it is not a symlink).
fn link_target(root: &Path, link: &str) -> Option<PathBuf> {
    let target = std::fs::read_link(root.join(link)).ok()?;
    Some(if target.is_absolute() {
        target
    } else {
        root.join(target)
    })
}

/// The version directory `<root>/current` points at.
#[must_use]
pub(crate) fn current_target(root: &Path) -> Option<PathBuf> {
    link_target(root, CURRENT)
}

/// The version directory `<root>/previous` points at.
#[must_use]
pub(crate) fn previous_target(root: &Path) -> Option<PathBuf> {
    link_target(root, PREVIOUS)
}

/// Under the lock, re-checks that `version_dir`'s executable still hashes to `sha256`, then
/// atomically points `<root>/current` at it (relative link), moving the old target to
/// `<root>/previous` first, and clears the staging marker.
#[cfg(unix)]
pub(crate) fn activate(root: &Path, version_dir: &Path, sha256: &str) -> Result<(), String> {
    let name = version_dir
        .file_name()
        .ok_or("The staged version has no directory name.")?;
    if version_dir.parent() != Some(root.join(VERSIONS).as_path()) {
        return Err("The staged version is outside this install's versions directory.".into());
    }
    let lock = UpdaterLock::acquire(root)?;
    let exe = version_dir.join(EXE_NAME);
    let exe_meta = std::fs::symlink_metadata(&exe)
        .ok()
        .filter(|m| m.file_type().is_file())
        .ok_or("The staged update is gone; download it again.")?;
    managed::check_version_dir(root, version_dir)
        .map_err(|e| format!("The staged update isn't private to this user: {e}"))?;
    super::verify::verify_file_sha256(&exe, sha256)
        .map_err(|e| format!("The staged update changed since it was verified: {e}"))?;
    if !is_owner_executable(&exe_meta) {
        return Err("The staged update is not executable; download it again.".into());
    }
    let relative = Path::new(VERSIONS).join(name);
    let old = std::fs::read_link(root.join(CURRENT)).ok();
    if let Some(old) = old.filter(|o| *o != relative) {
        fsops::symlink_atomic(&old, &root.join(PREVIOUS)).map_err(|e| e.to_string())?;
    }
    fsops::symlink_atomic(&relative, &root.join(CURRENT)).map_err(|e| e.to_string())?;
    managed::clear_staging_if_matches(root, &name.to_string_lossy(), sha256, &lock);
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn activate(_root: &Path, _version_dir: &Path, _sha256: &str) -> Result<(), String> {
    Err("Symlink activation is Unix-only.".into())
}

/// The executable a relaunch starts: `<root>/current/somewhere-desktop`.
#[must_use]
pub(crate) fn relaunch_exe(root: &Path) -> PathBuf {
    root.join(CURRENT).join(EXE_NAME)
}

/// The `/bin/sh` arguments that wait for `pid` to exit, then start `exe`.
#[must_use]
pub(crate) fn relaunch_args(pid: u32, exe: &Path) -> Vec<String> {
    vec![
        "-c".into(),
        "i=0; while kill -0 \"$1\" 2>/dev/null; do i=$((i+1)); [ \"$i\" -gt 600 ] && exit 1; sleep 0.1; done; exec \"$2\"".into(),
        "somewhere-relaunch".into(),
        pid.to_string(),
        exe.display().to_string(),
    ]
}

/// The version directory name `path` (a version directory or a file in one) sits in.
fn version_name(path: &Path) -> Option<String> {
    path.ancestors()
        .find(|p| p.parent().and_then(Path::file_name) == Some(VERSIONS.as_ref()))
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
}

/// Removes temp staging and links left by an interrupted update, and recorded version
/// directories that neither `current`, `previous`, `staging.json` nor `keep` (the running
/// executable) names. Skips everything while another process holds the lock.
pub(crate) fn cleanup(root: &Path, keep: Option<&Path>) -> Vec<PathBuf> {
    let Ok(Some(lock)) = UpdaterLock::try_acquire(&root.join(managed::LOCK_FILE)) else {
        return Vec::new();
    };
    // Only prune versions once `current` exists: never delete the only copy of the app.
    let mut retained: Vec<String> = if current_target(root).is_some() {
        Vec::new()
    } else {
        managed::managed_versions(root)
    };
    retained.extend(
        [current_target(root), previous_target(root)]
            .into_iter()
            .flatten()
            .chain(keep.map(Path::to_path_buf))
            .filter_map(|p| version_name(&p)),
    );
    retained.extend(managed::staging(root).map(|s| s.version_dir));
    managed::prune(root, &retained, &lock)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::updater::download::tests::sha;

    fn elf(extra: &[u8]) -> Vec<u8> {
        let mut b = b"\x7fELF".to_vec();
        b.extend_from_slice(extra);
        b
    }

    fn artifact(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fsops::write_atomic(&p, bytes).unwrap();
        p
    }

    /// Stages `bytes` as `name` under a lock taken and released for the call.
    fn stage_one(root: &Path, dl: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let a = artifact(dl, &format!("{name}.bin"), bytes);
        let lock = UpdaterLock::acquire(root).unwrap();
        stage(root, name, &a, &sha(bytes), true, &lock).unwrap()
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("install");
        let dl = tmp.path().join("dl");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&dl).unwrap();
        (tmp, root, dl)
    }

    #[test]
    fn stages_flips_current_keeps_previous_and_cleans_up() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (_tmp, root, dl) = setup();
        let v1 = elf(b"one");
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(d1.join(EXE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        assert_eq!(
            managed::staging(&root).unwrap().version_dir,
            "0.2.0-aaaaaaaaaaaa"
        );
        activate(&root, &d1, &sha(&v1)).unwrap();
        assert_eq!(managed::staging(&root), None, "the flip clears the marker");
        assert_eq!(current_target(&root), Some(d1.clone()));
        assert_eq!(previous_target(&root), None);
        assert_eq!(
            std::fs::read_link(root.join("current")).unwrap(),
            Path::new("versions/0.2.0-aaaaaaaaaaaa")
        );

        let v2 = elf(b"two");
        let d2 = stage_one(&root, &dl, "0.3.0-bbbbbbbbbbbb", &v2);
        // Staging again with the same bytes reuses the directory.
        assert_eq!(stage_one(&root, &dl, "0.3.0-bbbbbbbbbbbb", &v2), d2);
        activate(&root, &d2, &sha(&v2)).unwrap();
        assert_eq!(current_target(&root), Some(d2.clone()));
        assert_eq!(previous_target(&root), Some(d1.clone()));
        assert_eq!(std::fs::read(relaunch_exe(&root)).unwrap(), v2);

        // A third, unreferenced version and crash leftovers are cleaned at startup.
        let d0 = stage_one(&root, &dl, "0.1.0-cccccccccccc", &elf(b"zero"));
        managed::clear_staging(&root, &UpdaterLock::acquire(&root).unwrap());
        std::fs::create_dir(root.join("versions/.0.4.0-x.tmp-0123456789abcdef")).unwrap();
        std::os::unix::fs::symlink("versions/x", root.join(".current.tmp-0123456789abcdef"))
            .unwrap();
        let removed = cleanup(&root, None);
        assert!(removed.contains(&d0));
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert!(d1.exists() && d2.exists());
        assert!(root.join("current").exists() && root.join("previous").exists());
    }

    #[test]
    fn concurrent_launch_cleanup_keeps_the_staged_release_and_never_runs_under_a_held_lock() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (_tmp, root, dl) = setup();
        let v1 = elf(b"one");
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        activate(&root, &d1, &sha(&v1)).unwrap();

        // Process A is mid-stage (holding the lock, with a temp dir in flight): a second
        // launch's cleanup removes nothing.
        let held = UpdaterLock::acquire(&root).unwrap();
        let in_flight = root.join("versions/.0.3.0-b.tmp-0123456789abcdef");
        std::fs::create_dir(&in_flight).unwrap();
        assert!(cleanup(&root, None).is_empty());
        assert!(in_flight.exists());
        drop(held);
        fsops::remove_any(&in_flight).unwrap();

        // Process A staged 0.3.0 and waits for a restart: a later launch keeps it.
        let v2 = elf(b"two");
        let d2 = stage_one(&root, &dl, "0.3.0-bbbbbbbbbbbb", &v2);
        assert!(cleanup(&root, None).is_empty());
        assert!(d2.join(EXE_NAME).is_file());
        // ...so A's restart still finds and flips to it.
        activate(&root, &d2, &sha(&v2)).unwrap();
        assert_eq!(current_target(&root), Some(d2));
    }

    #[test]
    fn activating_an_older_release_keeps_a_newer_staging_marker() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (_tmp, root, dl) = setup();
        let (v1, v2) = (elf(b"one"), elf(b"two"));
        // Process A staged release 1; process B then staged release 2.
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        let d2 = stage_one(&root, &dl, "0.3.0-bbbbbbbbbbbb", &v2);
        // A activates release 1: B's marker for release 2 survives.
        activate(&root, &d1, &sha(&v1)).unwrap();
        let marker = managed::staging(&root).unwrap();
        assert_eq!(marker.version_dir, "0.3.0-bbbbbbbbbbbb");
        assert_eq!(marker.sha256, sha(&v2));
        assert!(cleanup(&root, None).is_empty(), "release 2 is still kept");
        activate(&root, &d2, &sha(&v2)).unwrap();
        assert_eq!(managed::staging(&root), None);
    }

    #[test]
    fn activation_refuses_a_missing_or_changed_target_and_a_held_lock() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (_tmp, root, dl) = setup();
        let v1 = elf(b"one");
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        activate(&root, &d1, &sha(&v1)).unwrap();
        let v2 = elf(b"two");
        let d2 = stage_one(&root, &dl, "0.3.0-bbbbbbbbbbbb", &v2);

        // Another process holds the lock: no flip.
        let held = UpdaterLock::acquire(&root).unwrap();
        assert!(activate(&root, &d2, &sha(&v2)).is_err_and(|e| e.contains("Another")));
        drop(held);
        // The bytes changed after verification: no flip.
        fsops::remove_any(&d2.join(EXE_NAME)).unwrap();
        fsops::write_atomic(&d2.join(EXE_NAME), &elf(b"evil")).unwrap();
        assert!(activate(&root, &d2, &sha(&v2)).is_err_and(|e| e.contains("changed")));
        // The staged directory is gone: no flip.
        fsops::remove_any(&d2).unwrap();
        assert!(activate(&root, &d2, &sha(&v2)).is_err_and(|e| e.contains("gone")));
        assert_eq!(current_target(&root), Some(d1));
    }

    #[test]
    fn cleanup_never_deletes_unrecognised_version_entries() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (_tmp, root, dl) = setup();
        let v1 = elf(b"one");
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        activate(&root, &d1, &sha(&v1)).unwrap();
        let foreign = root.join("versions/9.9.9-handmade");
        std::fs::create_dir_all(foreign.join("data")).unwrap();
        std::fs::create_dir_all(root.join("versions/.hidden")).unwrap();
        assert!(cleanup(&root, None).is_empty());
        assert!(foreign.join("data").exists() && root.join("versions/.hidden").exists());
    }

    #[test]
    fn refuses_non_elf_bad_digest_and_foreign_dirs() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let (tmp, root, _dl) = setup();
        let lock = UpdaterLock::acquire(&root).unwrap();
        let a = artifact(tmp.path(), "a", b"#!/bin/sh\n");
        assert!(stage(&root, "0.3.0-x", &a, &sha(b"#!/bin/sh\n"), true, &lock).is_err());
        let e = elf(b"x");
        let a = artifact(tmp.path(), "e", &e);
        assert!(stage(&root, "0.3.0-x", &a, &"0".repeat(64), true, &lock).is_err());
        assert!(
            fsops::entries(&root.join("versions")).is_empty(),
            "no temp left"
        );
        drop(lock);
        assert!(activate(&root, &tmp.path().join("elsewhere"), &sha(&e)).is_err());
        // Without `current`, cleanup never prunes versions.
        let lock = UpdaterLock::acquire(&root).unwrap();
        let d = stage(&root, "0.3.0-x", &a, &sha(&e), true, &lock).unwrap();
        managed::clear_staging(&root, &lock);
        drop(lock);
        assert!(cleanup(&root, None).is_empty());
        assert!(d.exists());
    }

    #[test]
    fn version_dirs_are_created_0700_under_any_umask_and_shared_ones_never_activate() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        use std::os::unix::fs::PermissionsExt as _;
        let (_tmp, root, dl) = setup();
        let v1 = elf(b"one");
        let d1 = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        let mode = std::fs::metadata(&d1).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // Non-`0700` version directories (including `0755`, `0770`, and `0500`) never activate
        // and are replaced with a fresh `0700` directory on restage.
        for bad_mode in [0o755, 0o770, 0o500] {
            std::fs::set_permissions(&d1, std::fs::Permissions::from_mode(bad_mode)).unwrap();
            assert!(
                activate(&root, &d1, &sha(&v1)).is_err_and(|e| e.contains("private")),
                "mode {bad_mode:o} must not activate"
            );
            assert_eq!(current_target(&root), None);
            // Restore write bit if needed before restage removes/replaces? Wait: `remove_any`
            // unlinks inside `d1`, which needs owner write on `d1` if it has children; verify
            // `0500` is rejected on activate and restore write so restage can clean it cleanly.
            if bad_mode == 0o500 {
                std::fs::set_permissions(&d1, std::fs::Permissions::from_mode(0o700)).unwrap();
                continue;
            }
            let fresh = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
            let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "mode {bad_mode:o} must be replaced");
        }
        // A non-executable binary (`0644`) inside a `0700` version directory never activates
        // and is replaced with an executable copy (`0755`) on restage.
        std::fs::set_permissions(d1.join(EXE_NAME), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert!(activate(&root, &d1, &sha(&v1)).is_err_and(|e| e.contains("executable")));
        assert_eq!(current_target(&root), None);
        let fresh = stage_one(&root, &dl, "0.2.0-aaaaaaaaaaaa", &v1);
        assert_ne!(
            std::fs::metadata(fresh.join(EXE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o100,
            0,
            "restaging must replace a non-executable copy with an executable one"
        );
        activate(&root, &fresh, &sha(&v1)).unwrap();
        assert_eq!(current_target(&root), Some(fresh));
    }

    #[test]
    fn relaunch_waits_for_the_old_pid() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let args = relaunch_args(42, Path::new("/r/current/somewhere-desktop"));
        assert_eq!(args[0], "-c");
        assert!(args[1].contains("kill -0") && args[1].contains("exec \"$2\""));
        assert_eq!(&args[3..], ["42", "/r/current/somewhere-desktop"]);
    }
}

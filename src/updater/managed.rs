//! Bookkeeping for the managed `<root>/versions/<v>/` layout shared by Linux and Windows.
//!
//! - `install.json` is the installer's receipt: a regular, non-symlinked file that no other
//!   user can write, with a product-specific schema naming this install's canonical root.
//!   Anything else means the layout is not ours to mutate ([`validate_layout`]).
//! - `.updater.lock` serialises every process that stages, activates or cleans up this
//!   install. It is an OS file lock ([`std::fs::File::try_lock`]), so a crashed holder never
//!   leaves it stale.
//! - `managed-versions.json` lists every version directory this installer created. Cleanup
//!   prunes only those: an entry it does not recognise under `versions/` is never deleted.
//! - `staging.json` names the verified release waiting for a restart, so a second launch's
//!   cleanup keeps it and activation can re-check its digest just before the flip.

use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fsops;

/// The installer receipt.
pub(crate) const RECEIPT_FILE: &str = "install.json";
/// The list of version directories this installer created.
pub(crate) const MANIFEST_FILE: &str = "managed-versions.json";
/// The staged release waiting for a restart.
pub(crate) const STAGING_FILE: &str = "staging.json";
/// The per-install updater lock.
pub(crate) const LOCK_FILE: &str = ".updater.lock";
/// The `versions/` directory.
pub(crate) const VERSIONS: &str = "versions";
/// The `app` every receipt must name.
const APP: &str = "somewhere-desktop";
const SCHEMA_VERSION: u32 = 1;
const MAX_JSON: u64 = 64 * 1024;

/// Holds the per-install updater lock until dropped.
#[derive(Debug)]
pub(crate) struct UpdaterLock {
    _file: File,
}

impl UpdaterLock {
    /// Takes the lock at `path`; `Ok(None)` when another process (or handle) holds it.
    pub(crate) fn try_acquire(path: &Path) -> Result<Option<Self>, String> {
        let file = fsops::open_lock_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Takes `<root>/.updater.lock`, refusing when another process holds it.
    pub(crate) fn acquire(root: &Path) -> Result<Self, String> {
        Self::try_acquire(&root.join(LOCK_FILE))?
            .ok_or_else(|| "Another Somewhere Desktop is updating this install right now.".into())
    }
}

/// The installer receipt's schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Receipt {
    schema_version: u32,
    app: String,
    managed_root: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    schema_version: u32,
    versions: Vec<String>,
}

/// The staged release waiting for a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Staging {
    schema_version: u32,
    pub(crate) version_dir: String,
    pub(crate) sha256: String,
}

/// A plain version directory name: no separators, no leading dot, not `..`.
#[must_use]
pub(crate) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
}

/// A temp entry this updater creates: `.<name>.tmp-<16 hex>`.
#[must_use]
pub(crate) fn is_temp_name(name: &str) -> bool {
    name.starts_with('.')
        && name.rsplit_once(".tmp-").is_some_and(|(head, suffix)| {
            !head.is_empty() && suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Refuses a symlink, a non-directory, or (on Unix) a group- or world-writable directory.
fn check_dir(dir: &Path) -> Result<std::fs::Metadata, String> {
    let meta = std::fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("{} is not a real directory.", dir.display()));
    }
    check_not_shared(dir, &meta)?;
    Ok(meta)
}

#[cfg(unix)]
fn check_not_shared(path: &Path, meta: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "{} is writable by other users, so it can't update itself.",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_not_shared(_path: &Path, _meta: &std::fs::Metadata) -> Result<(), String> {
    Ok(())
}

/// Refuses (on Unix) a file or directory any other user can read, list or write (`mode & 0o077`).
#[cfg(unix)]
fn check_owner_only(path: &Path, meta: &std::fs::Metadata, expected: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{} is readable or writable by other users (it must be {expected}).",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_owner_only(
    _path: &Path,
    _meta: &std::fs::Metadata,
    _expected: &str,
) -> Result<(), String> {
    Ok(())
}

/// Refuses (on Unix) `meta` when another user owns it than owns the install root.
#[cfg(unix)]
fn check_same_owner(
    path: &Path,
    meta: &std::fs::Metadata,
    root_meta: &std::fs::Metadata,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;
    if meta.uid() != root_meta.uid() {
        return Err(format!("{} has a different owner.", path.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_same_owner(
    _path: &Path,
    _meta: &std::fs::Metadata,
    _root_meta: &std::fs::Metadata,
) -> Result<(), String> {
    Ok(())
}

/// Refuses (on Unix) a directory whose mode is not exact `0700` (owner rwx only).
#[cfg(unix)]
fn check_dir_mode_0700(path: &Path, meta: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    if meta.permissions().mode() & 0o777 != 0o700 {
        return Err(format!(
            "{} must have mode 0700 (owner read/write/execute only).",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_dir_mode_0700(_path: &Path, _meta: &std::fs::Metadata) -> Result<(), String> {
    Ok(())
}

/// Checks `version_dir` (under `root`) is a real, exact `0700` (on Unix) directory owned
/// by the install's owner: the precondition for reusing or pointing `current` at it.
pub(crate) fn check_version_dir(root: &Path, version_dir: &Path) -> Result<(), String> {
    let root_meta = std::fs::metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let meta = check_dir(version_dir)?;
    check_dir_mode_0700(version_dir, &meta)?;
    check_same_owner(version_dir, &meta, &root_meta)
}

/// Reads a small JSON file without following a symlink.
fn read_json_nofollow<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file.", path.display()));
    }
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !fsops::same_file(&file, path).unwrap_or(false) {
        return Err(format!("{} changed while it was read.", path.display()));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_JSON + 1), &mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err(format!("{} is too large.", path.display()));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Checks `root` is a managed install this process may update: real, unshared `root` and
/// `versions/` directories, and a valid receipt naming `root`.
pub(crate) fn validate_layout(root: &Path) -> Result<(), String> {
    let root_meta = check_dir(root)?;
    let versions_meta = check_dir(&root.join(VERSIONS))?;
    let path = root.join(RECEIPT_FILE);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file.", path.display()));
    }
    check_owner_only(&path, &meta, "0600")?;
    check_same_owner(&root.join(VERSIONS), &versions_meta, &root_meta)?;
    check_same_owner(&path, &meta, &root_meta)?;
    let receipt: Receipt = read_json_nofollow(&path)?;
    let canonical = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    if receipt.schema_version != SCHEMA_VERSION
        || receipt.app != APP
        || receipt.managed_root != canonical
    {
        return Err(format!("{} is not this install's receipt.", path.display()));
    }
    Ok(())
}

/// The receipt the installer writes for `canonical_root` (tests and tooling).
#[must_use]
pub(crate) fn receipt_json(canonical_root: &Path) -> String {
    serde_json::to_string(&Receipt {
        schema_version: SCHEMA_VERSION,
        app: APP.into(),
        managed_root: canonical_root.to_path_buf(),
    })
    .unwrap_or_default()
}

/// The version directory names this installer created (plain names only).
#[must_use]
pub(crate) fn managed_versions(root: &Path) -> Vec<String> {
    read_json_nofollow::<Manifest>(&root.join(MANIFEST_FILE))
        .ok()
        .filter(|m| m.schema_version == SCHEMA_VERSION)
        .map(|m| m.versions.into_iter().filter(|n| plain_name(n)).collect())
        .unwrap_or_default()
}

fn write_manifest(root: &Path, versions: Vec<String>) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(&Manifest {
        schema_version: SCHEMA_VERSION,
        versions,
    })
    .map_err(|e| e.to_string())?;
    fsops::write_atomic(&root.join(MANIFEST_FILE), &body).map_err(|e| e.to_string())
}

/// Records `name` as a version directory this installer created (before it is created).
pub(crate) fn record_version(root: &Path, name: &str, _lock: &UpdaterLock) -> Result<(), String> {
    if !plain_name(name) {
        return Err(format!("{name:?} is not a version directory name."));
    }
    let mut versions = managed_versions(root);
    if !versions.iter().any(|v| v == name) {
        versions.push(name.to_owned());
        write_manifest(root, versions)?;
    }
    Ok(())
}

/// Marks `version_dir` (with its executable's `sha256`) as staged for the next restart.
pub(crate) fn write_staging(
    root: &Path,
    version_dir: &str,
    sha256: &str,
    lock: &UpdaterLock,
) -> Result<(), String> {
    write_staging_file(&root.join(STAGING_FILE), version_dir, sha256, lock)
}

/// Writes a staging marker at `path` (macOS keeps its marker beside the bundle).
pub(crate) fn write_staging_file(
    path: &Path,
    version_dir: &str,
    sha256: &str,
    _lock: &UpdaterLock,
) -> Result<(), String> {
    let body = serde_json::to_vec(&Staging {
        schema_version: SCHEMA_VERSION,
        version_dir: version_dir.to_owned(),
        sha256: sha256.to_owned(),
    })
    .map_err(|e| e.to_string())?;
    fsops::write_atomic(path, &body).map_err(|e| e.to_string())
}

/// The staged release, when the marker is valid.
#[must_use]
pub(crate) fn staging(root: &Path) -> Option<Staging> {
    staging_file(&root.join(STAGING_FILE))
}

/// The staging marker at `path`, when it is valid.
#[must_use]
pub(crate) fn staging_file(path: &Path) -> Option<Staging> {
    read_json_nofollow::<Staging>(path)
        .ok()
        .filter(|s| s.schema_version == SCHEMA_VERSION && plain_name(&s.version_dir))
}

/// Removes the staging marker unconditionally (tests and tooling).
#[cfg(test)]
pub(crate) fn clear_staging(root: &Path, _lock: &UpdaterLock) {
    drop(fsops::remove_any(&root.join(STAGING_FILE)));
}

/// After a flip, under the held lock: removes the staging marker only while it still names
/// `version_dir` with `sha256`. A process activating an older release never clears the
/// marker another process wrote for a newer one. Returns whether it was removed.
pub(crate) fn clear_staging_if_matches(
    root: &Path,
    version_dir: &str,
    sha256: &str,
    _lock: &UpdaterLock,
) -> bool {
    let matches = staging(root).is_some_and(|s| s.version_dir == version_dir && s.sha256 == sha256);
    matches && fsops::remove_any(&root.join(STAGING_FILE)).is_ok()
}

/// Under the lock: removes this updater's temp entries in `root` and `versions/`, and every
/// manifest-recorded version directory not named in `retained`. Unrecognised entries stay.
pub(crate) fn prune(root: &Path, retained: &[String], _lock: &UpdaterLock) -> Vec<PathBuf> {
    let name_of = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let versions_dir = root.join(VERSIONS);
    let mut removed: Vec<PathBuf> = fsops::entries(root)
        .into_iter()
        .chain(fsops::entries(&versions_dir))
        .filter(|p| is_temp_name(&name_of(p)))
        .filter(|p| fsops::remove_any(p).is_ok())
        .collect();
    let recorded = managed_versions(root);
    let mut kept = Vec::new();
    for name in recorded {
        if retained.contains(&name) {
            kept.push(name);
            continue;
        }
        let path = versions_dir.join(&name);
        match fsops::remove_any(&path) {
            Ok(()) => removed.push(path),
            Err(_) => kept.push(name),
        }
    }
    drop(write_manifest(root, kept));
    removed
}

#[cfg(test)]
#[cfg(unix)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A managed root with a valid receipt (the layout `scripts/install-linux.sh` writes).
    pub(crate) fn managed_root(dir: &Path) -> PathBuf {
        let root = dir.join("somewhere-desktop");
        std::fs::create_dir_all(root.join(VERSIONS)).unwrap();
        for d in [&root, &root.join(VERSIONS)] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let canonical = std::fs::canonicalize(&root).unwrap();
        fsops::write_atomic(
            &root.join(RECEIPT_FILE),
            receipt_json(&canonical).as_bytes(),
        )
        .unwrap();
        root
    }

    #[test]
    fn receipt_must_be_a_private_regular_file_naming_this_root() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        assert_eq!(validate_layout(&root), Ok(()));

        // Bogus receipts: another product, another root, a schema bump, not JSON.
        let receipt = root.join(RECEIPT_FILE);
        for bogus in [
            r#"{"schema_version":1,"app":"other","managed_root":"/x"}"#.to_owned(),
            format!(
                r#"{{"schema_version":1,"app":"somewhere-desktop","managed_root":"{}"}}"#,
                tmp.path().display()
            ),
            format!(
                r#"{{"schema_version":2,"app":"somewhere-desktop","managed_root":"{}"}}"#,
                std::fs::canonicalize(&root).unwrap().display()
            ),
            "{}".to_owned(),
            "installed".to_owned(),
        ] {
            fsops::write_atomic(&receipt, bogus.as_bytes()).unwrap();
            assert!(validate_layout(&root).is_err(), "{bogus}");
        }

        // A symlinked receipt is refused even when its target is valid.
        let elsewhere = tmp.path().join("real-receipt.json");
        let canonical = std::fs::canonicalize(&root).unwrap();
        fsops::write_atomic(&elsewhere, receipt_json(&canonical).as_bytes()).unwrap();
        fsops::remove_any(&receipt).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &receipt).unwrap();
        assert!(validate_layout(&root).is_err_and(|e| e.contains("regular file")));
        fsops::remove_any(&receipt).unwrap();

        // A world-writable receipt, root or versions directory is refused.
        fsops::write_atomic(&receipt, receipt_json(&canonical).as_bytes()).unwrap();
        assert_eq!(validate_layout(&root), Ok(()));

        // A group- or world-readable receipt (0644) is refused: it must be owner-only.
        std::fs::set_permissions(&receipt, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(validate_layout(&root).is_err_and(|e| e.contains("0600")));
        std::fs::set_permissions(&receipt, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(validate_layout(&root), Ok(()));
        for (path, mode) in [
            (&receipt, 0o666),
            (&root, 0o777),
            (&root.join(VERSIONS), 0o775),
        ] {
            let before = std::fs::metadata(path).unwrap().permissions().mode();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(validate_layout(&root).is_err_and(|e| e.contains("writable")));
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(before)).unwrap();
        }
        assert_eq!(validate_layout(&root), Ok(()));

        // A symlinked versions directory is refused.
        let real_versions = tmp.path().join("real-versions");
        fsops::rename(&root.join(VERSIONS), &real_versions).unwrap();
        std::os::unix::fs::symlink(&real_versions, root.join(VERSIONS)).unwrap();
        assert!(validate_layout(&root).is_err_and(|e| e.contains("real directory")));
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let held = UpdaterLock::acquire(tmp.path()).unwrap();
        assert!(
            UpdaterLock::try_acquire(&tmp.path().join(LOCK_FILE))
                .unwrap()
                .is_none()
        );
        assert!(UpdaterLock::acquire(tmp.path()).is_err_and(|e| e.contains("Another")));
        drop(held);
        assert!(UpdaterLock::acquire(tmp.path()).is_ok());
        // A planted symlink is never followed.
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(tmp.path().join("target"), other.path().join(LOCK_FILE))
            .unwrap();
        assert!(UpdaterLock::acquire(other.path()).is_err());
        assert!(!tmp.path().join("target").exists());
    }

    #[test]
    fn prune_removes_only_recorded_versions_and_temp_entries() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        let lock = UpdaterLock::acquire(&root).unwrap();
        let v = root.join(VERSIONS);
        for name in ["0.1.0-a", "0.2.0-b", "0.3.0-c", "user-notes"] {
            std::fs::create_dir(v.join(name)).unwrap();
        }
        for name in ["0.1.0-a", "0.2.0-b", "0.3.0-c"] {
            record_version(&root, name, &lock).unwrap();
        }
        assert!(record_version(&root, "../escape", &lock).is_err());
        std::fs::create_dir(v.join(".0.4.0-d.tmp-0123456789abcdef")).unwrap();
        std::fs::create_dir(v.join(".looks.tmp-like")).unwrap();
        let removed = prune(&root, &["0.2.0-b".into(), "0.3.0-c".into()], &lock);
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(!v.join("0.1.0-a").exists());
        assert!(v.join("0.2.0-b").exists() && v.join("0.3.0-c").exists());
        assert!(v.join("user-notes").exists(), "unrecognised entries stay");
        assert!(
            v.join(".looks.tmp-like").exists(),
            "only exact temp names go"
        );
        assert_eq!(managed_versions(&root), ["0.2.0-b", "0.3.0-c"]);
    }

    #[test]
    fn staging_marker_round_trips_and_refuses_unsafe_names() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let lock = UpdaterLock::acquire(tmp.path()).unwrap();
        assert_eq!(staging(tmp.path()), None);
        write_staging(tmp.path(), "0.3.0-abc", &"a".repeat(64), &lock).unwrap();
        assert_eq!(staging(tmp.path()).unwrap().version_dir, "0.3.0-abc");
        write_staging(tmp.path(), "../x", "a", &lock).unwrap();
        assert_eq!(staging(tmp.path()), None);
        clear_staging(tmp.path(), &lock);
        assert!(!tmp.path().join(STAGING_FILE).exists());
        // Only the marker naming the activated release is cleared.
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        write_staging(tmp.path(), "0.4.0-bbb", &b, &lock).unwrap();
        assert!(!clear_staging_if_matches(
            tmp.path(),
            "0.3.0-aaa",
            &a,
            &lock
        ));
        assert!(!clear_staging_if_matches(
            tmp.path(),
            "0.4.0-bbb",
            &a,
            &lock
        ));
        assert_eq!(staging(tmp.path()).unwrap().version_dir, "0.4.0-bbb");
        assert!(clear_staging_if_matches(tmp.path(), "0.4.0-bbb", &b, &lock));
        assert_eq!(staging(tmp.path()), None);
        assert!(is_temp_name(".current.tmp-0123456789abcdef"));
        assert!(!is_temp_name("current.tmp-0123456789abcdef"));
        assert!(!is_temp_name(".tmp-0123456789abcdef"));
    }
}

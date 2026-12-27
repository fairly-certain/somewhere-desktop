//! The self-updater's file-system home: every create, copy, rename and link it makes goes
//! through here, so the `debt(files)` exceptions to the workspace file bans sit in one place.
//!
//! Files are created with `create_new` (refusing an existing path or a planted symlink) and
//! private modes; publishes go through a sibling temp path and an atomic `rename`.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// A 16-hex random suffix for temp names.
#[must_use]
pub(crate) fn random_suffix() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        // Fall back to the PID: temp names stay unique per process, `create_new` refuses reuse.
        return format!("{:016x}", u64::from(std::process::id()));
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Creates a new owner-only (`0600`) file, refusing an existing path or symlink.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): the desktop self-updater stages downloads into new 0600 files"
)]
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Opens (creating if needed, never truncating) an owner-only lock file. A symlink at `path`
/// is refused, and on Unix the opened file must be the one `path` names.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): the self-updater's per-install lock file is opened, never written"
)]
pub(crate) fn open_lock_file(path: &Path) -> io::Result<File> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::other(format!("{} is a symlink", path.display())));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    if !same_file(&file, path)? {
        return Err(io::Error::other(format!(
            "{} changed while it was opened",
            path.display()
        )));
    }
    Ok(file)
}

const MANAGED_STATE_SEGMENTS: [&str; 3] = [".local", "state", "somewhere"];

/// Ensures any managed `.local/state/somewhere` parent chain exists as real (non-symlink)
/// directories without widening permissions on directories that already exist.
fn ensure_log_parent_safe(path: &Path) -> io::Result<()> {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    let comps: Vec<&std::ffi::OsStr> = parent.components().map(|c| c.as_os_str()).collect();
    if comps.len() >= MANAGED_STATE_SEGMENTS.len() {
        let tail = &comps[comps.len() - MANAGED_STATE_SEGMENTS.len()..];
        if tail
            .iter()
            .zip(MANAGED_STATE_SEGMENTS.iter())
            .all(|(got, want)| *got == std::ffi::OsStr::new(want))
            && let Some(base) = parent.ancestors().nth(MANAGED_STATE_SEGMENTS.len())
        {
            let mut cur = base.to_path_buf();
            for seg in MANAGED_STATE_SEGMENTS {
                cur.push(seg);
                if !check_existing_dir_not_symlink(&cur)? {
                    match create_private_dir(&cur) {
                        Ok(()) => {}
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(err) => return Err(err),
                    }
                    if !check_existing_dir_not_symlink(&cur)? {
                        return Err(io::Error::other(format!(
                            "{} disappeared during creation",
                            cur.display()
                        )));
                    }
                }
            }
            return Ok(());
        }
    }
    if !check_existing_dir_not_symlink(parent)? {
        std::fs::create_dir_all(parent)?;
        if !check_existing_dir_not_symlink(parent)? {
            return Err(io::Error::other(format!(
                "{} disappeared during creation",
                parent.display()
            )));
        }
    }
    Ok(())
}

/// Opens `path` for owner-only (`0600`) append without following symlinks, refusing
/// non-regular files and verifying the opened descriptor matches `path`.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): the detached updater helper appends diagnostics to its 0600 log"
)]
pub(crate) fn open_log_append(path: &Path) -> io::Result<File> {
    ensure_log_parent_safe(path)?;
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && !meta.file_type().is_file()
    {
        return Err(io::Error::other(format!(
            "{} is a symlink or non-regular file",
            path.display()
        )));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    if !same_file(&file, path)? {
        return Err(io::Error::other(format!(
            "{} changed while it was opened",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Whether the open `file` is the regular file `path` names, without following a symlink.
pub(crate) fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let link = std::fs::symlink_metadata(path)?;
    let opened = file.metadata()?;
    if !link.file_type().is_file() || !opened.is_file() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(link.dev() == opened.dev() && link.ino() == opened.ino())
    }
    #[cfg(not(unix))]
    {
        Ok(true)
    }
}

/// Creates a new owner-only (`0700`) directory. The mode is set explicitly after creation as
/// well, so no umask can leave it group- or world-writable.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

/// Atomically renames `from` over `to` (same file system).
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): the desktop self-updater publishes staged releases with an atomic rename"
)]
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// Writes `bytes` to `path` through a sibling temp file and an atomic rename (`0600`).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, 0o600)
}

const MANAGED_RECEIPT_SEGMENTS: [&str; 4] = [".local", "state", "somewhere", "components"];

/// Returns the managed directory chain ending at `receipt_dir`:
/// - When `receipt_dir` ends with `.local/state/somewhere/components`, returns all four
///   managed segments under that base directory (e.g. `$HOME`).
/// - Otherwise returns just `[receipt_dir]` so custom/test paths do not trip over OS root
///   symlinks such as `/var -> /private/var`.
#[must_use]
pub(crate) fn managed_receipt_dir_paths(receipt_dir: &Path) -> Vec<PathBuf> {
    let comps: Vec<&std::ffi::OsStr> = receipt_dir.components().map(|c| c.as_os_str()).collect();
    if comps.len() >= MANAGED_RECEIPT_SEGMENTS.len() {
        let tail = &comps[comps.len() - MANAGED_RECEIPT_SEGMENTS.len()..];
        if tail
            .iter()
            .zip(MANAGED_RECEIPT_SEGMENTS.iter())
            .all(|(got, want)| *got == std::ffi::OsStr::new(want))
            && let Some(base) = receipt_dir.ancestors().nth(MANAGED_RECEIPT_SEGMENTS.len())
        {
            let mut cur = base.to_path_buf();
            return MANAGED_RECEIPT_SEGMENTS
                .iter()
                .map(|seg| {
                    cur.push(seg);
                    cur.clone()
                })
                .collect();
        }
    }
    vec![receipt_dir.to_path_buf()]
}

fn check_existing_dir_not_symlink(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::other(format!("{} is a symlink", path.display())));
            }
            if !meta.file_type().is_dir() {
                return Err(io::Error::other(format!(
                    "{} is not a directory",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Ensures `base` followed by each segment in `segments` exists as a real (non-symlink)
/// directory. Only sets `mode` on the leaf directory so pre-existing parent permissions
/// (such as `~/.local` being `0700`) are never widened.
pub(crate) fn ensure_managed_dir_chain(
    base: &Path,
    segments: &[&str],
    mode: u32,
) -> io::Result<PathBuf> {
    let mut cur = base.to_path_buf();
    for seg in segments {
        cur.push(seg);
        if !check_existing_dir_not_symlink(&cur)? {
            match std::fs::create_dir(&cur) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
            if !check_existing_dir_not_symlink(&cur)? {
                return Err(io::Error::other(format!(
                    "{} disappeared during creation",
                    cur.display()
                )));
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(cur)
}

/// Validates every managed ancestor directory of `receipt_dir` and the final receipt file
/// (`receipt_dir/file_name`) without creating anything. Missing directories or a missing
/// destination file are allowed; any symlink, directory destination, or non-regular file is
/// refused.
pub(crate) fn validate_managed_receipt_path(
    receipt_dir: &Path,
    file_name: &str,
) -> io::Result<PathBuf> {
    for dir in managed_receipt_dir_paths(receipt_dir) {
        if !check_existing_dir_not_symlink(&dir)? {
            break;
        }
    }
    let dest = receipt_dir.join(file_name);
    match std::fs::symlink_metadata(&dest) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::other(format!("{} is a symlink", dest.display())));
            }
            if meta.file_type().is_dir() {
                return Err(io::Error::other(format!(
                    "{} is a directory",
                    dest.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(io::Error::other(format!(
                    "{} is not a regular file",
                    dest.display()
                )));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(dest)
}

/// Ensures `dir` exists as a real (non-symlink) directory with mode `mode` on Unix.
/// When `dir` ends in `.local/state/somewhere/components`, every managed ancestor segment
/// under its base directory is validated and created segment-by-segment.
pub(crate) fn ensure_dir_mode(dir: &Path, mode: u32) -> io::Result<()> {
    let chain = managed_receipt_dir_paths(dir);
    if chain.len() == MANAGED_RECEIPT_SEGMENTS.len()
        && let Some(base) = dir.ancestors().nth(MANAGED_RECEIPT_SEGMENTS.len())
    {
        drop(ensure_managed_dir_chain(
            base,
            &MANAGED_RECEIPT_SEGMENTS,
            mode,
        )?);
        return Ok(());
    }
    if !check_existing_dir_not_symlink(dir)? {
        std::fs::create_dir_all(dir)?;
        if !check_existing_dir_not_symlink(dir)? {
            return Err(io::Error::other(format!(
                "{} disappeared during creation",
                dir.display()
            )));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

/// Writes `bytes` to `path` through a sibling temp file, sets `mode` on Unix, and atomically
/// renames into place. Refuses symlinks on `path` and any managed ancestor directory, and
/// refuses a directory or non-regular file at `path`.
pub(crate) fn write_atomic_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _validated = validate_managed_receipt_path(parent, &name)?;
    let tmp = parent.join(format!(".{name}.tmp-{}", random_suffix()));
    let result = (|| {
        let mut file = create_private(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        if mode != 0o600 {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        rename(&tmp, path)
    })();
    if result.is_err() {
        drop(std::fs::remove_file(&tmp));
    }
    result
}

/// Copies `src` into a new file `dst` and marks it executable (`0755`) on Unix.
pub(crate) fn copy_executable(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    // Only a file this call created is removed on error: never an existing `dst`.
    let mut out = create_private(dst)?;
    let result = (|| {
        io::copy(&mut input, &mut out)?;
        out.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })();
    if result.is_err() {
        drop(std::fs::remove_file(dst));
    }
    result
}

/// Points the symlink `link` at `target` atomically: a temp symlink renamed over `link`.
#[cfg(unix)]
pub(crate) fn symlink_atomic(target: &Path, link: &Path) -> io::Result<()> {
    let parent = link.parent().unwrap_or_else(|| Path::new("."));
    let name = link
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{name}.tmp-{}", random_suffix()));
    std::os::unix::fs::symlink(target, &tmp)?;
    rename(&tmp, link).inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

/// Reads at most `max` bytes of `path`; a larger file is an error.
pub(crate) fn read_capped(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(io::Error::other(format!(
            "{} is larger than {max} bytes",
            path.display()
        )));
    }
    Ok(out)
}

/// Removes `path` whether it is a file, symlink or directory tree; a missing path is fine.
pub(crate) fn remove_any(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// The directory entries of `dir` (empty when it cannot be read).
#[must_use]
pub(crate) fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|it| it.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_create_refuses_existing_paths_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        drop(create_private(&path).unwrap());
        assert_eq!(
            create_private(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(dir.path().join("target"), &link).unwrap();
            assert!(create_private(&link).is_err());
            assert!(!dir.path().join("target").exists());
        }
    }

    #[test]
    fn atomic_write_copy_and_capped_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipt");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(read_capped(&path, 3).unwrap(), b"two");
        assert!(read_capped(&path, 2).is_err());
        let exe = dir.path().join("exe");
        copy_executable(&path, &exe).unwrap();
        assert!(copy_executable(&path, &exe).is_err(), "never overwrites");
        assert_eq!(entries(dir.path()).len(), 2, "no temp files left");
        remove_any(&exe).unwrap();
        remove_any(&exe).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn managed_dir_chain_and_atomic_write_refuse_symlinks_and_dir_targets() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let state_dir = home.path().join(".local").join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let somewhere_link = state_dir.join("somewhere");
        std::os::unix::fs::symlink(outside.path(), &somewhere_link).unwrap();

        let receipt_dir = somewhere_link.join("components");
        assert!(
            ensure_dir_mode(&receipt_dir, 0o755).is_err_and(|e| e.to_string().contains("symlink"))
        );
        assert!(
            ensure_managed_dir_chain(home.path(), &MANAGED_RECEIPT_SEGMENTS, 0o755)
                .is_err_and(|e| e.to_string().contains("symlink"))
        );
        assert!(
            validate_managed_receipt_path(&receipt_dir, "somewhere-desktop.json")
                .is_err_and(|e| e.to_string().contains("symlink"))
        );
        assert!(
            write_atomic_mode(&receipt_dir.join("somewhere-desktop.json"), b"{}", 0o644)
                .is_err_and(|e| e.to_string().contains("symlink"))
        );
        assert!(entries(outside.path()).is_empty());

        // Replace symlink with real directory; directory destination must be refused too.
        std::fs::remove_file(&somewhere_link).unwrap();
        let real_dir =
            ensure_managed_dir_chain(home.path(), &MANAGED_RECEIPT_SEGMENTS, 0o755).unwrap();
        let dst = real_dir.join("somewhere-desktop.json");
        std::fs::create_dir(&dst).unwrap();
        assert!(
            validate_managed_receipt_path(&real_dir, "somewhere-desktop.json")
                .is_err_and(|e| e.to_string().contains("directory"))
        );
        assert!(
            write_atomic_mode(&dst, b"{}", 0o644)
                .is_err_and(|e| e.to_string().contains("directory"))
        );
    }

    #[test]
    #[cfg(unix)]
    fn open_log_append_tightens_existing_permissive_file_to_0600() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let state_dir = home.path().join(".local").join("state").join("somewhere");
        std::fs::create_dir_all(&state_dir).unwrap();
        let log_path = state_dir.join("somewhere-desktop-swap.log");
        write_atomic_mode(&log_path, b"old\n", 0o644).unwrap();

        let file = open_log_append(&log_path).unwrap();
        let mode = file.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let disk_mode = std::fs::symlink_metadata(&log_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(disk_mode, 0o600);
    }
}

/// Keeps tests that spawn a real child process apart from tests that take and retake an
/// updater lock. A spawned child briefly holds a copy of every open descriptor until it
/// `exec`s, so a lock a parallel test just dropped can still look held for a moment.
#[cfg(test)]
pub(crate) mod spawn_gate {
    use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

    static GATE: RwLock<()> = RwLock::new(());

    /// Taken once per lock-using test: no real child process spawns while it is held.
    pub(crate) fn no_spawns() -> RwLockReadGuard<'static, ()> {
        GATE.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Taken by a test that spawns a real child process.
    pub(crate) fn spawning() -> RwLockWriteGuard<'static, ()> {
        GATE.write().unwrap_or_else(PoisonError::into_inner)
    }
}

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

/// Writes `bytes` to `path` through a sibling temp file and an atomic rename.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{name}.tmp-{}", random_suffix()));
    let result = (|| {
        let mut file = create_private(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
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

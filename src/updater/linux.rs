//! Linux (and the shared managed layout): stage a verified executable into
//! `<root>/versions/<version>-<sha12>/somewhere-desktop` (`0755`), then flip `<root>/current`
//! to it with a temp symlink renamed over the old one, keeping `<root>/previous` for rollback.
//! Startup cleanup removes temp staging left by a crash and versions nothing points at.

use std::path::{Path, PathBuf};

use super::fsops;

/// The executable's file name inside a version directory.
pub(crate) const EXE_NAME: &str = "somewhere-desktop";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";
const VERSIONS: &str = "versions";

/// Whether `path` starts with the ELF magic number.
fn is_elf(path: &Path) -> bool {
    use std::io::Read as _;
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"\x7fELF"
}

/// Copies the verified executable at `artifact` into `<root>/versions/<dir_name>/`, through a
/// temp directory renamed into place. A version directory that already holds these bytes is
/// reused. Returns the version directory.
pub(crate) fn stage(
    root: &Path,
    dir_name: &str,
    artifact: &Path,
    sha256: &str,
    require_elf: bool,
) -> Result<PathBuf, String> {
    if require_elf && !is_elf(artifact) {
        return Err("The Linux update is not an ELF executable.".into());
    }
    let versions = root.join(VERSIONS);
    std::fs::create_dir_all(&versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let dest = versions.join(dir_name);
    if dest.join(EXE_NAME).is_file()
        && super::verify::verify_file_sha256(&dest.join(EXE_NAME), sha256).is_ok()
    {
        return Ok(dest);
    }
    if current_target(root).as_deref() == Some(dest.as_path()) {
        return Err("Refusing to restage the running version.".into());
    }
    let tmp = versions.join(format!(".{dir_name}.tmp-{}", fsops::random_suffix()));
    let result = (|| {
        std::fs::create_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        fsops::copy_executable(artifact, &tmp.join(EXE_NAME)).map_err(|e| e.to_string())?;
        super::verify::verify_file_sha256(&tmp.join(EXE_NAME), sha256)?;
        fsops::remove_any(&dest).map_err(|e| e.to_string())?;
        fsops::rename(&tmp, &dest).map_err(|e| e.to_string())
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

/// Atomically points `<root>/current` at `version_dir` (relative link), moving the old target
/// to `<root>/previous` first.
#[cfg(unix)]
pub(crate) fn activate(root: &Path, version_dir: &Path) -> Result<(), String> {
    let name = version_dir
        .file_name()
        .ok_or("The staged version has no directory name.")?;
    if version_dir.parent() != Some(root.join(VERSIONS).as_path()) {
        return Err("The staged version is outside this install's versions directory.".into());
    }
    let relative = Path::new(VERSIONS).join(name);
    let old = std::fs::read_link(root.join(CURRENT)).ok();
    if let Some(old) = old.filter(|o| *o != relative) {
        fsops::symlink_atomic(&old, &root.join(PREVIOUS)).map_err(|e| e.to_string())?;
    }
    fsops::symlink_atomic(&relative, &root.join(CURRENT)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
pub(crate) fn activate(_root: &Path, _version_dir: &Path) -> Result<(), String> {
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

/// Removes temp staging and links left by an interrupted update, and version directories
/// that neither `current`, `previous` nor `keep` (the running executable's) points at.
pub(crate) fn cleanup(root: &Path, keep: Option<&Path>) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let mut retained: Vec<PathBuf> = [current_target(root), previous_target(root)]
        .into_iter()
        .flatten()
        .filter_map(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
        .collect();
    if let Some(keep) = keep {
        retained.push(std::fs::canonicalize(keep).unwrap_or_else(|_| keep.to_path_buf()));
    }
    let is_temp = |p: &Path| {
        p.file_name().is_some_and(|n| {
            n.to_string_lossy().starts_with('.') && n.to_string_lossy().contains(".tmp-")
        })
    };
    for entry in fsops::entries(root).into_iter().filter(|p| is_temp(p)) {
        if fsops::remove_any(&entry).is_ok() {
            removed.push(entry);
        }
    }
    // Only prune versions once `current` exists: never delete the only copy of the app.
    if current_target(root).is_none() {
        return removed;
    }
    for entry in fsops::entries(&root.join(VERSIONS)) {
        let canonical = std::fs::canonicalize(&entry).unwrap_or_else(|_| entry.clone());
        let kept = retained
            .iter()
            .any(|k| *k == canonical || k.starts_with(&canonical));
        if (is_temp(&entry) || !kept) && fsops::remove_any(&entry).is_ok() {
            removed.push(entry);
        }
    }
    removed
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

    #[test]
    fn stages_flips_current_keeps_previous_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("install");
        let dl = tmp.path().join("dl");
        std::fs::create_dir_all(&dl).unwrap();

        let v1 = elf(b"one");
        let a1 = artifact(&dl, "a1", &v1);
        let d1 = stage(&root, "0.2.0-aaaaaaaaaaaa", &a1, &sha(&v1), true).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(d1.join(EXE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        activate(&root, &d1).unwrap();
        assert_eq!(current_target(&root), Some(d1.clone()));
        assert_eq!(previous_target(&root), None);
        assert_eq!(
            std::fs::read_link(root.join("current")).unwrap(),
            Path::new("versions/0.2.0-aaaaaaaaaaaa")
        );

        let v2 = elf(b"two");
        let a2 = artifact(&dl, "a2", &v2);
        let d2 = stage(&root, "0.3.0-bbbbbbbbbbbb", &a2, &sha(&v2), true).unwrap();
        // Staging again with the same bytes reuses the directory.
        assert_eq!(
            stage(&root, "0.3.0-bbbbbbbbbbbb", &a2, &sha(&v2), true).unwrap(),
            d2
        );
        activate(&root, &d2).unwrap();
        assert_eq!(current_target(&root), Some(d2.clone()));
        assert_eq!(previous_target(&root), Some(d1.clone()));
        assert_eq!(std::fs::read(relaunch_exe(&root)).unwrap(), v2);

        // A third, unreferenced version and crash leftovers are cleaned at startup.
        let v0 = elf(b"zero");
        let a0 = artifact(&dl, "a0", &v0);
        let d0 = stage(&root, "0.1.0-cccccccccccc", &a0, &sha(&v0), true).unwrap();
        std::fs::create_dir(root.join("versions/.0.4.0-x.tmp-1234")).unwrap();
        std::os::unix::fs::symlink("versions/x", root.join(".current.tmp-99")).unwrap();
        let removed = cleanup(&root, None);
        assert!(removed.contains(&d0));
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert!(d1.exists() && d2.exists());
        assert!(root.join("current").exists() && root.join("previous").exists());
    }

    #[test]
    fn refuses_non_elf_bad_digest_and_foreign_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("install");
        let a = artifact(tmp.path(), "a", b"#!/bin/sh\n");
        assert!(stage(&root, "0.3.0-x", &a, &sha(b"#!/bin/sh\n"), true).is_err());
        let e = elf(b"x");
        let a = artifact(tmp.path(), "e", &e);
        assert!(stage(&root, "0.3.0-x", &a, &"0".repeat(64), true).is_err());
        assert!(
            fsops::entries(&root.join("versions")).is_empty(),
            "no temp left"
        );
        assert!(activate(&root, &tmp.path().join("elsewhere")).is_err());
        // Without `current`, cleanup never prunes versions.
        let d = stage(&root, "0.3.0-x", &a, &sha(&e), true).unwrap();
        assert!(cleanup(&root, None).is_empty());
        assert!(d.exists());
    }

    #[test]
    fn relaunch_waits_for_the_old_pid() {
        let args = relaunch_args(42, Path::new("/r/current/somewhere-desktop"));
        assert_eq!(args[0], "-c");
        assert!(args[1].contains("kill -0") && args[1].contains("exec \"$2\""));
        assert_eq!(&args[3..], ["42", "/r/current/somewhere-desktop"]);
    }
}

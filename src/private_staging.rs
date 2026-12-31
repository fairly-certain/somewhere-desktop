//! Hardened local staging for pasted VPN profiles (`.ovpn` / `.conf`) so private
//! key material never enters intent arguments or the SQLite intent store.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn stage_private_config(id: &str, ext: &str, content: &str) -> Option<String> {
    let dir = crate::platform::resolve_store_path()
        .parent()?
        .join("vpn-imports");
    let temp_root = std::env::temp_dir();
    if dir == temp_root || dir.starts_with(&temp_root) || dir == Path::new("/tmp") {
        return None;
    }
    stage_private_config_in(&dir, id, ext, content)
}

#[expect(
    clippy::disallowed_methods,
    reason = "home(files): desktop client stages pasted .ovpn/.conf into a 0600 local file so private keys never enter operation arguments"
)]
fn stage_private_config_in(dir: &Path, id: &str, ext: &str, content: &str) -> Option<String> {
    #[cfg(unix)]
    let dir_uid: u32;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .ok()?;
        }
        let dir_meta = std::fs::symlink_metadata(dir).ok()?;
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return None;
        }
        dir_uid = dir_meta.uid();
        if (dir_meta.mode() & 0o777) != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok()?;
        }
        let recheck = std::fs::symlink_metadata(dir).ok()?;
        if (recheck.mode() & 0o077) != 0 {
            return None;
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).ok()?;
    }

    let path = dir.join(format!("{id}.{ext}"));
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && meta.file_type().is_symlink()
    {
        return None;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{id}.{ext}.tmp.{}.{seq}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .ok()?;
        // Verify directory owner matches our effective UID (owner of the newly created file)
        // without requiring `unsafe` FFI.
        let file_meta = f.metadata().ok()?;
        if file_meta.uid() != dir_uid {
            drop(f);
            drop(std::fs::remove_file(&tmp));
            return None;
        }
        if f.write_all(content.as_bytes()).is_err() || f.sync_all().is_err() {
            drop(std::fs::remove_file(&tmp));
            return None;
        }
    }
    #[cfg(not(unix))]
    {
        if std::fs::write(&tmp, content.as_bytes()).is_err() {
            drop(std::fs::remove_file(&tmp));
            return None;
        }
    }
    if std::fs::rename(&tmp, &path).is_err() {
        drop(std::fs::remove_file(&tmp));
        return None;
    }
    Some(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn stages_with_0600_permissions_and_owner_only_dir() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::Builder::new()
            .prefix("sw-stage-")
            .tempdir()
            .expect("tempdir");
        let staging = dir.path().join("vpn-imports");
        let content = "client\nremote vpn.example 1194\n<key>\nsecret\n</key>\n";

        let path = stage_private_config_in(&staging, "profile", "ovpn", content)
            .expect("stage private config");
        let path = Path::new(&path);
        assert_eq!(path.parent(), Some(staging.as_path()));
        assert_eq!(std::fs::read_to_string(path).expect("read staged"), content);
        let file_mode = std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "staged file must be 0600");
        let dir_mode = std::fs::metadata(&staging)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "staging directory must be 0700");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_target_and_symlinked_staging_dir() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::Builder::new()
            .prefix("sw-stage-link-")
            .tempdir()
            .expect("tempdir");
        let staging = dir.path().join("vpn-imports");
        std::fs::create_dir(&staging).expect("mkdir staging");
        let victim = dir.path().join("victim.txt");
        crate::host_approvals::write_private_atomic(&victim, b"untouched").expect("seed victim");

        let link = staging.join("profile.ovpn");
        symlink(&victim, &link).expect("create target symlink");
        assert!(
            stage_private_config_in(&staging, "profile", "ovpn", "overwrite").is_none(),
            "must refuse a symlink target"
        );
        assert_eq!(
            std::fs::read_to_string(&victim).expect("read victim"),
            "untouched"
        );

        let linked_dir = dir.path().join("linked-imports");
        symlink(&staging, &linked_dir).expect("create dir symlink");
        assert!(
            stage_private_config_in(&linked_dir, "other", "conf", "data").is_none(),
            "must refuse a symlinked staging directory"
        );
    }

    #[test]
    fn atomically_replaces_existing_file_without_leftover_temp() {
        let dir = tempfile::Builder::new()
            .prefix("sw-stage-atomic-")
            .tempdir()
            .expect("tempdir");
        let staging = dir.path().join("vpn-imports");

        let first = stage_private_config_in(&staging, "profile", "conf", "first")
            .expect("stage first version");
        let second = stage_private_config_in(&staging, "profile", "conf", "second")
            .expect("stage replacement");
        assert_eq!(first, second);
        assert_eq!(
            std::fs::read_to_string(&second).expect("read replaced"),
            "second"
        );
        let leftovers = std::fs::read_dir(&staging)
            .expect("read staging dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .count();
        assert_eq!(leftovers, 0, "no temporary file may remain after rename");
    }
}

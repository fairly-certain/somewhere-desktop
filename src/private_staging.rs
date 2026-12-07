//! Hardened local staging for pasted VPN profiles (`.ovpn` / `.conf`) so private
//! key material never enters intent arguments or the SQLite intent store.

use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[expect(
    clippy::disallowed_methods,
    reason = "desktop client stages pasted .ovpn/.conf into a 0600 local file so private keys never enter operation arguments"
)]
pub(crate) fn stage_private_config(id: &str, ext: &str, content: &str) -> Option<String> {
    let dir = crate::platform::resolve_store_path()
        .parent()?
        .join("vpn-imports");
    let temp_root = std::env::temp_dir();
    if dir == temp_root || dir.starts_with(&temp_root) || dir == std::path::Path::new("/tmp") {
        return None;
    }
    #[cfg(unix)]
    let dir_uid: u32;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .ok()?;
        }
        let dir_meta = std::fs::symlink_metadata(&dir).ok()?;
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return None;
        }
        dir_uid = dir_meta.uid();
        if (dir_meta.mode() & 0o777) != 0o700 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
        }
        let recheck = std::fs::symlink_metadata(&dir).ok()?;
        if (recheck.mode() & 0o077) != 0 {
            return None;
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&dir).ok()?;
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

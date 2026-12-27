//! Persistent desktop client ID (`desk_<32 hex>`) stored beside the client-core store.

use std::path::{Path, PathBuf};

pub(crate) const CLIENT_ID_FILE: &str = "desktop-client-id";
const CLIENT_ID_PREFIX: &str = "desk_";

/// Where this desktop keeps its stable client ID: next to its client-core store.
#[must_use]
pub(crate) fn client_id_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(CLIENT_ID_FILE)
}

/// Reads and validates an existing client ID file without following symlinks and enforcing
/// owner-only (`0600`) permissions on Unix.
fn read_verified_client_id(path: &Path) -> Result<Option<String>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "Couldn't inspect the client ID at {}: {err}",
                path.display()
            ));
        }
    };
    if !meta.file_type().is_file() {
        return Err(format!(
            "Refusing non-regular file or symlink for client ID at {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if (meta.permissions().mode() & 0o077) != 0 {
            return Err(format!(
                "Refusing overly permissive client ID file at {} (expected owner-only 0600)",
                path.display()
            ));
        }
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Couldn't read the client ID at {}: {e}", path.display()))?;
    let trimmed = text.trim();
    if is_valid_client_id(trimmed) {
        Ok(Some(trimmed.to_owned()))
    } else {
        Err(format!("Malformed client ID at {}", path.display()))
    }
}

/// Loads this desktop's client ID, or publishes one atomically (`desk_` + 32 hex digits, 0600)
/// via a temp file + `hard_link` so concurrent launches never observe a half-written file.
pub(crate) fn load_or_create_client_id(path: &Path) -> Result<String, String> {
    if let Some(id) = read_verified_client_id(path)? {
        return Ok(id);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("Couldn't make a client ID: {e}"))?;
    let id: String = std::iter::once(CLIENT_ID_PREFIX.to_owned())
        .chain(bytes.iter().map(|b| format!("{b:02x}")))
        .collect();
    match publish_new_private(path, id.as_bytes()) {
        Ok(()) => Ok(id),
        // Another process won the atomic link race: validate and adopt its ID.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            read_verified_client_id(path)?.ok_or_else(|| {
                format!(
                    "Client ID disappeared after concurrent creation at {}",
                    path.display()
                )
            })
        }
        Err(err) => Err(format!(
            "Couldn't save the client ID at {}: {err}",
            path.display()
        )),
    }
}

pub(crate) fn is_valid_client_id(id: &str) -> bool {
    id.strip_prefix(CLIENT_ID_PREFIX)
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): desktop client atomically publishes its 0600 client ID via temp file + hard_link"
)]
pub(crate) fn publish_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|e| std::io::Error::other(e.to_string()))?;
    let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = parent.join(format!(".{CLIENT_ID_FILE}.tmp.{hex}"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(err) = write_res {
        drop(std::fs::remove_file(&tmp));
        return Err(err);
    }
    let link_res = std::fs::hard_link(&tmp, path);
    drop(std::fs::remove_file(&tmp));
    link_res
}

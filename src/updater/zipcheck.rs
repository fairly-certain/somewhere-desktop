//! Bounded inspection of a downloaded macOS update `.zip` before `ditto` extracts it.
//!
//! Reads only the ZIP end-of-central-directory record and the central directory (no
//! decompression, no extra dependency) and refuses the archive unless every entry sits inside
//! the single top-level `Somewhere.app/` directory (plus the `._Somewhere.app` AppleDouble
//! companion `ditto` writes for the bundle root), and the entry count and the declared
//! uncompressed total stay within [`ZipLimits`]. Absolute paths, `..` components, backslashes,
//! symlink entries, encrypted entries and ZIP64 archives (which only archives past these
//! limits need) are refused. The extracted tree is measured again afterwards
//! ([`check_extracted`]), because a central directory can understate what a stream inflates
//! to.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::install::APP_BUNDLE;

const EOCD_SIG: u32 = 0x0605_4b50;
const CDH_SIG: u32 = 0x0201_4b50;
const EOCD_LEN: usize = 22;
const CDH_LEN: usize = 46;
const MAX_COMMENT: usize = 0xFFFF;
/// The central directory of an archive within the limits is far smaller than this.
const MAX_CENTRAL_DIRECTORY: u64 = 16 * 1024 * 1024;
const S_IFMT: u32 = 0o170_000;
const S_IFLNK: u32 = 0o120_000;

/// What an update archive may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ZipLimits {
    pub(crate) max_entries: usize,
    pub(crate) max_total_bytes: u64,
}

impl ZipLimits {
    /// 4,096 entries and 512 MiB uncompressed.
    pub(crate) const UPDATE: Self = Self {
        max_entries: 4096,
        max_total_bytes: 512 * 1024 * 1024,
    };
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Whether `name` stays inside the top-level `Somewhere.app/` directory.
fn name_ok(name: &str) -> bool {
    if name == format!("._{APP_BUNDLE}") {
        return true;
    }
    if name.contains('\\') || name.contains('\0') || name.starts_with('/') {
        return false;
    }
    let mut parts = name.split('/');
    parts.next() == Some(APP_BUNDLE) && parts.all(|p| p != ".." && p != ".")
}

/// Inspects the archive at `path` against `limits`; returns `(entries, uncompressed bytes)`.
pub(crate) fn inspect(path: &Path, limits: ZipLimits) -> Result<(usize, u64), String> {
    let bad = |why: &str| format!("The update archive is refused: {why}.");
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let tail_len = len.min((EOCD_LEN + MAX_COMMENT) as u64);
    let mut tail = vec![0u8; usize::try_from(tail_len).unwrap_or(0)];
    file.seek(SeekFrom::Start(len - tail_len))
        .and_then(|_| file.read_exact(&mut tail))
        .map_err(|e| e.to_string())?;
    let eocd = (0..=tail.len().saturating_sub(EOCD_LEN))
        .rev()
        .find(|&i| {
            u32_at(&tail, i) == Some(EOCD_SIG)
                && u16_at(&tail, i + 20).map(usize::from) == Some(tail.len() - i - EOCD_LEN)
        })
        .ok_or_else(|| bad("it is not a ZIP archive"))?;
    let field = |at| u16_at(&tail, eocd + at).unwrap_or(u16::MAX);
    let (entries, cd_size, cd_offset) = (
        field(10),
        u32_at(&tail, eocd + 12).unwrap_or(u32::MAX),
        u32_at(&tail, eocd + 16).unwrap_or(u32::MAX),
    );
    if field(4) != 0 || field(6) != 0 || field(8) != entries {
        return Err(bad("it spans several disks"));
    }
    if entries == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
        return Err(bad("it is a ZIP64 archive, larger than any update"));
    }
    if usize::from(entries) > limits.max_entries {
        return Err(bad(&format!("more than {} entries", limits.max_entries)));
    }
    let eocd_pos = len - tail_len + eocd as u64;
    let (cd_size, cd_offset) = (u64::from(cd_size), u64::from(cd_offset));
    if cd_size > MAX_CENTRAL_DIRECTORY || cd_offset + cd_size > eocd_pos {
        return Err(bad("its central directory is out of bounds"));
    }
    let mut cd = vec![0u8; usize::try_from(cd_size).unwrap_or(0)];
    file.seek(SeekFrom::Start(cd_offset))
        .and_then(|_| file.read_exact(&mut cd))
        .map_err(|e| e.to_string())?;

    let (mut at, mut total) = (0usize, 0u64);
    for _ in 0..entries {
        let header = cd
            .get(at..at + CDH_LEN)
            .ok_or_else(|| bad("a truncated entry"))?;
        let get16 = |o| u16_at(header, o).map_or(0, usize::from);
        if u32_at(header, 0) != Some(CDH_SIG) {
            return Err(bad("a malformed central directory"));
        }
        if get16(8) & 1 != 0 {
            return Err(bad("an encrypted entry"));
        }
        let size = u32_at(header, 24).unwrap_or(u32::MAX);
        if size == u32::MAX {
            return Err(bad("an entry larger than any update"));
        }
        let (name_len, extra_len, comment_len) = (get16(28), get16(30), get16(32));
        let name = cd
            .get(at + CDH_LEN..at + CDH_LEN + name_len)
            .ok_or_else(|| bad("a truncated entry name"))?;
        let name = std::str::from_utf8(name).map_err(|_| bad("an entry name is not UTF-8"))?;
        if !name_ok(name) {
            return Err(bad(&format!("{name:?} is outside {APP_BUNDLE}/")));
        }
        let made_by_unix = get16(4) >> 8 == 3;
        let mode = u32_at(header, 38).unwrap_or(0) >> 16;
        if made_by_unix && mode & S_IFMT == S_IFLNK {
            return Err(bad(&format!("{name:?} is a symlink")));
        }
        total = total.saturating_add(u64::from(size));
        if total > limits.max_total_bytes {
            return Err(bad(&format!(
                "it unpacks to more than {}",
                crate::format::format_bytes(limits.max_total_bytes)
            )));
        }
        at += CDH_LEN + name_len + extra_len + comment_len;
    }
    // Every byte of the central directory belongs to a counted entry: trailing or overlapping
    // bytes could hide entries another unzipper (ditto) would still extract.
    if at != cd.len() {
        return Err(bad(
            "its central directory has trailing or inconsistent bytes",
        ));
    }
    Ok((usize::from(entries), total))
}

/// Measures the extracted tree under `dir` against `limits` without following symlinks.
pub(crate) fn check_extracted(dir: &Path, limits: ZipLimits) -> Result<(), String> {
    let (mut count, mut total, mut stack) = (0usize, 0u64, vec![dir.to_path_buf()]);
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let meta = entry.metadata().map_err(|e| e.to_string())?;
            count += 1;
            total = total.saturating_add(meta.len());
            if meta.is_dir() {
                stack.push(entry.path());
            }
            if count > limits.max_entries || total > limits.max_total_bytes {
                return Err("The unpacked update is larger than any update.".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A synthetic archive: one stored central-directory entry per `(name, size, unix_mode)`,
    /// with no file data (the inspector reads only the central directory).
    pub(crate) fn synthetic_zip(entries: &[(&str, u32, u32)]) -> Vec<u8> {
        synthetic_zip_with_cd_trailer(entries, &[])
    }

    /// [`synthetic_zip`] with `trailer` appended inside the central directory (counted in its
    /// size, but in no entry).
    pub(crate) fn synthetic_zip_with_cd_trailer(
        entries: &[(&str, u32, u32)],
        trailer: &[u8],
    ) -> Vec<u8> {
        let mut cd = Vec::new();
        for (name, size, mode) in entries {
            cd.extend_from_slice(&CDH_SIG.to_le_bytes());
            cd.extend_from_slice(&(0x0300u16 | 20).to_le_bytes()); // made by Unix
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&[0; 2 + 2 + 2 + 2 + 4 + 4]); // flags, method, time, date, crc, csize
            cd.extend_from_slice(&size.to_le_bytes());
            let name_len = u16::try_from(name.len()).unwrap();
            cd.extend_from_slice(&name_len.to_le_bytes());
            cd.extend_from_slice(&[0; 2 + 2 + 2 + 2]); // extra, comment, disk, internal attrs
            cd.extend_from_slice(&(mode << 16).to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        cd.extend_from_slice(trailer);
        let n = u16::try_from(entries.len()).unwrap();
        let mut zip = cd.clone();
        zip.extend_from_slice(&EOCD_SIG.to_le_bytes());
        zip.extend_from_slice(&[0; 4]);
        zip.extend_from_slice(&n.to_le_bytes());
        zip.extend_from_slice(&n.to_le_bytes());
        zip.extend_from_slice(&u32::try_from(cd.len()).unwrap().to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    fn check(entries: &[(&str, u32, u32)], limits: ZipLimits) -> Result<(usize, u64), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.zip");
        crate::updater::fsops::write_atomic(&path, &synthetic_zip(entries)).unwrap();
        inspect(&path, limits)
    }

    const DIR: u32 = 0o040_755;
    const FILE: u32 = 0o100_644;

    #[test]
    fn accepts_a_bundle_and_its_appledouble_companion() {
        let ok = [
            ("Somewhere.app/", 0, DIR),
            ("Somewhere.app/Contents/Info.plist", 900, FILE),
            (
                "Somewhere.app/Contents/MacOS/somewhere-desktop",
                40_000,
                0o100_755,
            ),
            ("._Somewhere.app", 120, FILE),
        ];
        assert_eq!(check(&ok, ZipLimits::UPDATE), Ok((4, 41_020)));
    }

    #[test]
    fn refuses_traversal_absolute_and_foreign_paths() {
        for name in [
            "Somewhere.app/../../etc/passwd",
            "Somewhere.app/Contents/../../x",
            "/Applications/Somewhere.app/x",
            "Other.app/Contents/Info.plist",
            "Somewhere.app\\..\\x",
            "x",
        ] {
            let entries = [("Somewhere.app/", 0, DIR), (name, 1, FILE)];
            assert!(
                check(&entries, ZipLimits::UPDATE).is_err_and(|e| e.contains("outside")),
                "{name}"
            );
        }
        let link = [("Somewhere.app/Contents/evil", 4, 0o120_777)];
        assert!(check(&link, ZipLimits::UPDATE).is_err_and(|e| e.contains("symlink")));
    }

    #[test]
    fn refuses_oversize_totals_and_too_many_entries() {
        let big = [
            ("Somewhere.app/a", 300 * 1024 * 1024, FILE),
            ("Somewhere.app/b", 300 * 1024 * 1024, FILE),
        ];
        assert!(check(&big, ZipLimits::UPDATE).is_err_and(|e| e.contains("more than")));
        let names: Vec<String> = (0..5).map(|i| format!("Somewhere.app/f{i}")).collect();
        let many: Vec<(&str, u32, u32)> = names.iter().map(|n| (n.as_str(), 1, FILE)).collect();
        let limits = ZipLimits {
            max_entries: 4,
            ..ZipLimits::UPDATE
        };
        assert!(check(&many, limits).is_err_and(|e| e.contains("entries")));
        assert_eq!(check(&many, ZipLimits::UPDATE), Ok((5, 5)));
    }

    #[test]
    fn refuses_non_zip_and_truncated_archives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.zip");
        crate::updater::fsops::write_atomic(&path, b"not a zip at all").unwrap();
        assert!(inspect(&path, ZipLimits::UPDATE).is_err_and(|e| e.contains("not a ZIP")));
        let mut zip = synthetic_zip(&[("Somewhere.app/", 0, DIR)]);
        zip.drain(..10);
        crate::updater::fsops::remove_any(&path).unwrap();
        crate::updater::fsops::write_atomic(&path, &zip).unwrap();
        assert!(inspect(&path, ZipLimits::UPDATE).is_err());
    }

    #[test]
    fn refuses_a_central_directory_with_bytes_no_entry_accounts_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.zip");
        let entries = [("Somewhere.app/", 0, DIR)];
        // A whole hidden entry past the counted ones, or a few stray bytes.
        let hidden = synthetic_zip(&[("Somewhere.app/../../evil", 1, FILE)]);
        let hidden_cd = &hidden[..hidden.len() - 22];
        for trailer in [hidden_cd, b"junk".as_slice()] {
            let zip = synthetic_zip_with_cd_trailer(&entries, trailer);
            crate::updater::fsops::remove_any(&path).unwrap();
            crate::updater::fsops::write_atomic(&path, &zip).unwrap();
            assert!(
                inspect(&path, ZipLimits::UPDATE).is_err_and(|e| e.contains("trailing")),
                "{trailer:?}"
            );
        }
    }

    #[test]
    fn measures_the_extracted_tree() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Somewhere.app/Contents")).unwrap();
        crate::updater::fsops::write_atomic(&dir.path().join("Somewhere.app/Contents/x"), &[0; 64])
            .unwrap();
        assert_eq!(check_extracted(dir.path(), ZipLimits::UPDATE), Ok(()));
        let tight = ZipLimits {
            max_entries: 2,
            max_total_bytes: u64::MAX,
        };
        assert!(check_extracted(dir.path(), tight).is_err());
    }
}

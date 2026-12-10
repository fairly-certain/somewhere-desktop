//! A safe HTTPS downloader for catalogue releases.
//!
//! Every [`ClientDownload`] is re-checked before any request ([`validate_download`]): an
//! `https://` URL with a real host and no userinfo, control characters or backslashes, a
//! 64-hex lowercase SHA-256, and a complete signature URL + SHA-256 pair or none. Requests
//! refuse any non-HTTPS hop (ureq's `https_only` applies to every redirect), bodies are
//! capped (256 MiB for an artifact, 64 KiB for a `.sig`), bytes stream into a new `0600` temp
//! file (`create_new`: never an existing path or a planted symlink) while being hashed, and the
//! temp file is deleted on any error.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sw_client_core::ClientDownload;

use super::fsops;
use super::verify::{StreamingSha256, is_sha256_hex};

/// The largest artifact (binary or archive) the updater accepts.
pub(crate) const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
/// The largest detached signature the updater accepts.
pub(crate) const MAX_SIG_BYTES: u64 = 64 * 1024;

/// Whether `url` is an `https://` URL with a real host: no userinfo, whitespace, control
/// character or backslash; DNS labels or a bracketed IPv6 literal; an optional 1-65535 port.
#[must_use]
pub(crate) fn is_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(literal) = authority.strip_prefix('[') {
        let Some((inside, after)) = literal.split_once(']') else {
            return false;
        };
        if inside.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => return true,
            port => match port.strip_prefix(':') {
                Some(port) => (None, Some(port)),
                None => return false,
            },
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (Some(host), Some(port)),
            None => (Some(authority), None),
        }
    };
    if let Some(port) = port
        && !(port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|p| (1..=65_535).contains(&p)))
    {
        return false;
    }
    let Some(host) = host else {
        return true;
    };
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Re-validates a catalogue download before the updater touches the network.
pub(crate) fn validate_download(d: &ClientDownload) -> Result<(), String> {
    if !is_https_url(&d.url) {
        return Err(format!(
            "The download URL {:?} is not a safe https:// URL.",
            d.url
        ));
    }
    if !is_sha256_hex(&d.sha256) {
        return Err("The download has no valid SHA-256.".into());
    }
    if d.size.is_some_and(|s| s > MAX_ARTIFACT_BYTES) {
        return Err("The download is larger than the 256 MiB limit.".into());
    }
    match (&d.signature_url, &d.signature_sha256) {
        (None, None) => Ok(()),
        (Some(url), Some(sha)) if is_https_url(url) && is_sha256_hex(sha) => Ok(()),
        _ => Err("The download's signature URL and SHA-256 are not a valid pair.".into()),
    }
}

/// The file name a download is saved under: the URL's last path segment, if it is plain.
pub(crate) fn file_name_of(url: &str) -> Result<String, String> {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'));
    plain
        .then(|| name.to_owned())
        .ok_or_else(|| format!("The download URL {url:?} has no usable file name."))
}

/// Opens an HTTPS body for reading, with its advertised length.
pub(crate) trait Fetch {
    fn open(&self, url: &str) -> Result<(Box<dyn Read>, Option<u64>), String>;
}

/// How long one download may take when the caller has no deadline of its own.
const DEFAULT_GLOBAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[expect(
    clippy::disallowed_methods,
    reason = "monotonic deadline tracking for updater HTTPS downloads"
)]
fn now_monotonic() -> Instant {
    Instant::now()
}

/// The real fetcher: ureq over rustls (ring) with the WebPKI roots, HTTPS-only on every hop.
/// When constructed with [`HttpsFetcher::with_deadline`], every request (signature and artifact)
/// recalculates its timeout from that single absolute deadline before opening a connection, so
/// one slow call never grants the next call a fresh budget.
#[derive(Debug)]
pub(crate) struct HttpsFetcher {
    deadline: Option<Instant>,
    timeout: Duration,
}

impl HttpsFetcher {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            deadline: None,
            timeout: DEFAULT_GLOBAL_TIMEOUT,
        }
    }

    /// A fetcher whose calls all share one absolute monotonic `deadline`.
    #[must_use]
    pub(crate) fn with_deadline(deadline: Instant) -> Self {
        Self {
            deadline: Some(deadline),
            timeout: DEFAULT_GLOBAL_TIMEOUT,
        }
    }

    /// Time left for the next HTTPS call at `now`, or an error once the deadline has passed.
    pub(crate) fn remaining_timeout(&self, now: Instant) -> Result<Duration, String> {
        let Some(deadline) = self.deadline else {
            return Ok(self.timeout);
        };
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return Err("No time is left to download the desktop update.".into());
        }
        Ok(remaining)
    }

    #[expect(
        deprecated,
        reason = "ring keeps aws-lc-rs/cmake out of the build; release trust rests on the pinned signature and SHA-256, not on post-quantum TLS"
    )]
    fn build_agent(timeout: Duration) -> ureq::Agent {
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(5)
            .user_agent(format!(
                "somewhere-desktop/{}",
                crate::updates::current_desktop_version()
            ))
            .timeout_connect(Some(timeout.min(Duration::from_secs(20))))
            .timeout_recv_response(Some(timeout.min(Duration::from_secs(60))))
            .timeout_global(Some(timeout))
            .tls_config(tls)
            .build();
        ureq::Agent::new_with_config(config)
    }
}

impl Fetch for HttpsFetcher {
    fn open(&self, url: &str) -> Result<(Box<dyn Read>, Option<u64>), String> {
        if !is_https_url(url) {
            return Err(format!("Refusing a non-HTTPS download: {url}"));
        }
        let timeout = self.remaining_timeout(now_monotonic())?;
        let agent = Self::build_agent(timeout);
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| format!("Download failed: {e}"))?;
        let body = resp.into_body();
        let len = body.content_length();
        Ok((
            Box::new(
                body.into_with_config()
                    .limit(MAX_ARTIFACT_BYTES + 1)
                    .reader(),
            ),
            len,
        ))
    }
}

/// A finished download: its path and the SHA-256 computed while streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Downloaded {
    pub(crate) path: PathBuf,
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
}

/// Streams `url` into a new private file `<dir>/<name>`, hashing as it goes. More than `max`
/// bytes, a digest other than `expected_sha256`, or any I/O error deletes the file.
pub(crate) fn download_to(
    fetch: &dyn Fetch,
    url: &str,
    dir: &Path,
    max: u64,
    expected_sha256: &str,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Downloaded, String> {
    let name = file_name_of(url)?;
    let (mut body, len) = fetch.open(url)?;
    if len.is_some_and(|l| l > max) {
        return Err(format!("The download is larger than the {max}-byte limit."));
    }
    let part = dir.join(format!(".{name}.part-{}", fsops::random_suffix()));
    let mut file = fsops::create_private(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let result = (|| {
        let mut hasher = StreamingSha256::default();
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let n = body
                .read(&mut buf)
                .map_err(|e| format!("Download interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > max {
                return Err(format!("The download is larger than the {max}-byte limit."));
            }
            let chunk = buf.get(..n).unwrap_or_default();
            hasher.update(chunk);
            file.write_all(chunk)
                .map_err(|e| format!("Couldn't save the download: {e}"))?;
            progress(done, len);
        }
        file.sync_all()
            .map_err(|e| format!("Couldn't save the download: {e}"))?;
        let sha256 = hasher.finish_hex();
        if sha256 != expected_sha256 {
            return Err(format!(
                "The download's SHA-256 is {sha256}, not the catalogue's {expected_sha256}."
            ));
        }
        let path = dir.join(&name);
        fsops::remove_any(&path).map_err(|e| e.to_string())?;
        fsops::rename(&part, &path).map_err(|e| e.to_string())?;
        Ok(Downloaded {
            path,
            sha256,
            bytes: done,
        })
    })();
    if result.is_err() {
        drop(std::fs::remove_file(&part));
    }
    result
}

/// A verified-by-digest artifact and its detached signature bytes (if the catalogue named one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub(crate) artifact: Downloaded,
    pub(crate) signature: Option<Vec<u8>>,
}

/// Validates `download`, then fetches its signature (checked against `sig_sha256`) and its
/// artifact (checked against `sha256`) into `dir`.
pub(crate) fn fetch_release(
    fetch: &dyn Fetch,
    download: &ClientDownload,
    dir: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Fetched, String> {
    validate_download(download)?;
    let signature = match (&download.signature_url, &download.signature_sha256) {
        (Some(url), Some(sha)) => {
            let sig = download_to(fetch, url, dir, MAX_SIG_BYTES, sha, &mut |_, _| {})?;
            let bytes = fsops::read_capped(&sig.path, MAX_SIG_BYTES).map_err(|e| e.to_string())?;
            drop(std::fs::remove_file(&sig.path));
            Some(bytes)
        }
        _ => None,
    };
    let max = download
        .size
        .map_or(MAX_ARTIFACT_BYTES, |s| s.min(MAX_ARTIFACT_BYTES));
    let artifact = download_to(fetch, &download.url, dir, max, &download.sha256, progress)?;
    Ok(Fetched {
        artifact,
        signature,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::updater::verify::sha256_reader;

    /// Serves fixed bodies by URL; an unknown URL is a fetch error.
    #[derive(Debug, Default)]
    pub(crate) struct FakeFetch(pub(crate) BTreeMap<String, Vec<u8>>);

    impl Fetch for FakeFetch {
        fn open(&self, url: &str) -> Result<(Box<dyn Read>, Option<u64>), String> {
            if !is_https_url(url) {
                return Err("Refusing a non-HTTPS download".into());
            }
            let body = self.0.get(url).cloned().ok_or("404")?;
            let len = body.len() as u64;
            Ok((Box::new(std::io::Cursor::new(body)), Some(len)))
        }
    }

    pub(crate) fn sha(bytes: &[u8]) -> String {
        sha256_reader(bytes).unwrap()
    }

    pub(crate) fn download(url: &str, body: &[u8], sig: Option<(&str, &[u8])>) -> ClientDownload {
        ClientDownload {
            target: "linux-x64".into(),
            url: url.into(),
            sha256: sha(body),
            size: Some(body.len() as u64),
            signature_url: sig.map(|(u, _)| u.to_owned()),
            signature_sha256: sig.map(|(_, b)| sha(b)),
        }
    }

    /// The catalogue `scripts/release-catalog.py` emits decodes as an
    /// `UpdateClientCatalogEntry` whose every target passes the updater's own checks.
    #[test]
    fn release_workflow_catalogue_decodes_and_validates() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/release-catalog.json"
        ))
        .unwrap();
        let entry: sw_client_core::UpdateClientCatalogEntry = serde_json::from_str(&text).unwrap();
        assert_eq!(entry.version, "0.3.0");
        assert_eq!(entry.min_daemon_api, Some(9));
        for target in ["linux-x64", "macos-arm64", "windows-x64"] {
            let d = entry.download(target).unwrap_or_else(|| panic!("{target}"));
            assert_eq!(validate_download(&d), Ok(()), "{target}");
        }
        let linux = entry.download("linux-x64").unwrap();
        assert!(
            linux
                .signature_url
                .as_deref()
                .is_some_and(|u| u.ends_with(".sig"))
        );
        assert!(entry.download("linux-arm64").is_none());
    }

    #[test]
    fn https_validation_refuses_unsafe_urls() {
        for ok in [
            "https://dl.example.com/a",
            "https://dl.example.com:8443/a?x#y",
            "https://[::1]/a",
            "https://[::1]:443/a",
        ] {
            assert!(is_https_url(ok), "{ok}");
        }
        for bad in [
            "http://dl.example.com/a",
            "https://user@dl.example.com/a",
            "https://:443/a",
            "https://host:/a",
            "https://host:70000/a",
            "https://ho st/a",
            "https://host/a\u{7}",
            "https://host\\a",
            "https://-bad.com/a",
            "https://[dead]/a",
            "ftp://x/a",
        ] {
            assert!(!is_https_url(bad), "{bad}");
        }
        let mut d = download("https://dl.example.com/a", b"x", None);
        assert_eq!(validate_download(&d), Ok(()));
        d.signature_url = Some("https://dl.example.com/a.sig".into());
        assert!(validate_download(&d).is_err(), "unpaired signature");
        d.signature_sha256 = Some("A".repeat(64));
        assert!(validate_download(&d).is_err(), "uppercase digest");
        d.signature_url = None;
        d.signature_sha256 = None;
        d.size = Some(MAX_ARTIFACT_BYTES + 1);
        assert!(validate_download(&d).is_err(), "over the cap");
        d.size = None;
        d.url = "http://dl.example.com/a".into();
        assert!(validate_download(&d).is_err(), "plain http");
        assert!(file_name_of("https://h/a/somewhere-desktop-0.3.0-linux-x64?x=1").is_ok());
        assert!(file_name_of("https://h/a/").is_err());
        assert!(file_name_of("https://h/.hidden").is_err());
    }

    #[test]
    fn fetches_signature_then_artifact_and_reports_progress() {
        let dir = tempfile::tempdir().unwrap();
        let body = vec![1u8; 200_000];
        let url = "https://dl.example.com/somewhere-desktop-linux-x64";
        let sig_url = "https://dl.example.com/somewhere-desktop-linux-x64.sig";
        let fetch = FakeFetch(BTreeMap::from([
            (url.to_owned(), body.clone()),
            (sig_url.to_owned(), b"SIG".to_vec()),
        ]));
        let d = download(url, &body, Some((sig_url, b"SIG")));
        let mut seen = Vec::new();
        let got = fetch_release(&fetch, &d, dir.path(), &mut |done, total| {
            seen.push((done, total))
        })
        .unwrap();
        assert_eq!(got.signature.as_deref(), Some(&b"SIG"[..]));
        assert_eq!(got.artifact.bytes, 200_000);
        assert_eq!(got.artifact.sha256, d.sha256);
        assert_eq!(seen.last(), Some(&(200_000, Some(200_000))));
        assert_eq!(
            fsops::entries(dir.path()),
            vec![dir.path().join("somewhere-desktop-linux-x64")]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&got.artifact.path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn mismatch_size_cap_and_http_leave_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://dl.example.com/artifact";
        let fetch = FakeFetch(BTreeMap::from([(url.to_owned(), vec![2u8; 4096])]));
        let mut d = download(url, &[2u8; 4096], None);
        d.sha256 = "0".repeat(64);
        assert!(
            fetch_release(&fetch, &d, dir.path(), &mut |_, _| {})
                .is_err_and(|e| e.contains("SHA-256"))
        );
        let d = download(url, &[2u8; 4096], None);
        assert!(
            download_to(&fetch, url, dir.path(), 1000, &d.sha256, &mut |_, _| {})
                .is_err_and(|e| e.contains("limit"))
        );
        let mut capped = d.clone();
        capped.size = Some(10);
        assert!(fetch_release(&fetch, &capped, dir.path(), &mut |_, _| {}).is_err());
        assert!(
            HttpsFetcher::new()
                .open("http://dl.example.com/artifact")
                .is_err()
        );
        // A caller's absolute deadline shrinks across consecutive calls and fails once expired.
        let base = now_monotonic();
        let fetcher = HttpsFetcher::with_deadline(base + Duration::from_secs(10));
        let first = fetcher.remaining_timeout(base).unwrap();
        assert_eq!(first, Duration::from_secs(10));
        let second = fetcher
            .remaining_timeout(base + Duration::from_secs(7))
            .unwrap();
        assert_eq!(second, Duration::from_secs(3));
        assert!(
            fetcher
                .remaining_timeout(base + Duration::from_secs(10))
                .is_err()
        );
        let agent = HttpsFetcher::build_agent(second);
        let t = agent.config().timeouts();
        assert_eq!(t.global, Some(Duration::from_secs(3)));
        assert_eq!(t.connect, Some(Duration::from_secs(3)));
        assert_eq!(t.recv_response, Some(Duration::from_secs(3)));
        let t = HttpsFetcher::build_agent(DEFAULT_GLOBAL_TIMEOUT)
            .config()
            .timeouts();
        assert_eq!(t.global, Some(DEFAULT_GLOBAL_TIMEOUT));
        let sig_bad = download(
            url,
            &[2u8; 4096],
            Some(("https://dl.example.com/missing.sig", b"x")),
        );
        assert!(fetch_release(&fetch, &sig_bad, dir.path(), &mut |_, _| {}).is_err());
        assert!(
            fsops::entries(dir.path()).is_empty(),
            "temp files are removed on error"
        );
    }
}

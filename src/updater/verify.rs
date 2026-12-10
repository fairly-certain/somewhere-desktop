//! Integrity and authenticity checks for a downloaded desktop release.
//!
//! - SHA-256 of the artifact (and of its detached `.sig`) against the catalogue's 64-hex
//!   lowercase digests, computed while streaming.
//! - Linux: an Ed25519 signature by a pinned release key over a domain-separated message
//!   naming the artifact's SHA-256 ([`signed_message`]). A missing signature, a missing key
//!   or a bad signature fails closed.
//! - macOS: `codesign --verify --deep --strict` against a Developer ID requirement for bundle
//!   ID `dev.fairlycertain.somewhere` (ad-hoc or unsigned bundles fail), plus the bundle's
//!   `Info.plist` `CFBundleIdentifier`.
//! - Windows: `Get-AuthenticodeSignature` must report `Valid` for the expected publisher.
//!
//! The catalogue's `sig_sha256` is metadata only: it proves the signature file arrived intact,
//! never that the release is genuine.

use std::io::Read;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

/// The bundle identifier every self-update must carry.
pub(crate) const BUNDLE_ID: &str = "dev.fairlycertain.somewhere";
/// Domain separation for the Linux release signature.
const LINUX_SIGNATURE_CONTEXT: &str = "fairlycertain.somewhere-desktop.linux-artifact.v1";
/// The Windows Authenticode publisher (certificate subject) a release must carry.
pub(crate) const WINDOWS_PUBLISHER: &str = match option_env!("SOMEWHERE_WINDOWS_PUBLISHER") {
    Some(p) => p,
    None => "CN=Fairly Certain",
};
/// The Linux release verifying key (64 hex), pinned at build time by the release workflow
/// from the `RELEASE_ED25519_PUBLIC_KEY` repository variable. Unset means no Linux build may
/// self-update: verification fails closed.
const PINNED_LINUX_KEY_HEX: Option<&str> = option_env!("SOMEWHERE_RELEASE_ED25519_PUBLIC_KEY");

/// Whether `digest` is a SHA-256 written as 64 lowercase hex digits.
#[must_use]
pub(crate) fn is_sha256_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A running SHA-256 for streamed bytes.
#[derive(Debug, Default, Clone)]
pub(crate) struct StreamingSha256(Sha256);

impl StreamingSha256 {
    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    #[must_use]
    pub(crate) fn finish_hex(self) -> String {
        hex_lower(&self.0.finalize())
    }
}

/// The SHA-256 of everything `reader` yields, as lowercase hex.
pub(crate) fn sha256_reader(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = StreamingSha256::default();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(hasher.finish_hex());
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
}

/// Checks `path` hashes to `expected` (64 lowercase hex).
pub(crate) fn verify_file_sha256(path: &Path, expected: &str) -> Result<(), String> {
    if !is_sha256_hex(expected) {
        return Err(format!("{expected:?} is not a 64-hex SHA-256"));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let actual = sha256_reader(file).map_err(|e| format!("{}: {e}", path.display()))?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        ))
    }
}

/// The trusted Ed25519 release verifying keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReleaseKeys(Vec<[u8; 32]>);

impl ReleaseKeys {
    /// The keys pinned into this build (none unless the release workflow set one).
    #[must_use]
    pub(crate) fn pinned() -> Self {
        Self::from_hex(PINNED_LINUX_KEY_HEX.into_iter())
    }

    /// Keys from 64-hex strings; malformed entries are dropped.
    #[must_use]
    pub(crate) fn from_hex<'a>(keys: impl Iterator<Item = &'a str>) -> Self {
        Self(
            keys.filter_map(|k| hex_decode(k.trim())?.try_into().ok())
                .collect(),
        )
    }

    /// Explicit keys (tests inject their own).
    #[must_use]
    pub(crate) fn new(keys: Vec<[u8; 32]>) -> Self {
        Self(keys)
    }

    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The bytes a Linux release signature signs: context, then the artifact's SHA-256.
#[must_use]
pub(crate) fn signed_message(sha256_hex: &str) -> String {
    format!("{LINUX_SIGNATURE_CONTEXT}\n{sha256_hex}\n")
}

/// Parses a detached signature: 64 raw bytes, or 128 hex characters (whitespace trimmed).
fn parse_signature(bytes: &[u8]) -> Option<Signature> {
    if let Ok(raw) = <[u8; 64]>::try_from(bytes) {
        return Some(Signature::from_bytes(&raw));
    }
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let raw: [u8; 64] = hex_decode(text)?.try_into().ok()?;
    Some(Signature::from_bytes(&raw))
}

/// Verifies a Linux artifact whose SHA-256 is `artifact_sha256` against `signature`, signed by
/// one of `keys`. Fails closed on a missing signature, no keys, or a bad signature.
pub(crate) fn verify_linux_signature(
    keys: &ReleaseKeys,
    artifact_sha256: &str,
    signature: Option<&[u8]>,
) -> Result<(), String> {
    let signature =
        signature.ok_or("The release has no detached signature, so it can't be trusted.")?;
    if keys.is_empty() {
        return Err(
            "This build has no pinned release key, so it can't verify Linux updates.".into(),
        );
    }
    if !is_sha256_hex(artifact_sha256) {
        return Err("The artifact digest is not a 64-hex SHA-256.".into());
    }
    let sig = parse_signature(signature).ok_or("The release signature is malformed.")?;
    let message = signed_message(artifact_sha256);
    let ok = keys.0.iter().any(|key| {
        VerifyingKey::from_bytes(key)
            .is_ok_and(|vk| vk.verify_strict(message.as_bytes(), &sig).is_ok())
    });
    if ok {
        Ok(())
    } else {
        Err("The release is not signed by a trusted release key.".into())
    }
}

/// What a verification tool printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ToolOutput {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Runs a verification tool; tests pass a fake.
pub(crate) type ToolRunner<'a> = &'a dyn Fn(&str, &[String]) -> Result<ToolOutput, String>;

/// Runs `program` with `args` and captures its output.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(process): the self-updater runs codesign/ditto/PowerShell to verify and unpack releases; each call waits for exit"
)]
pub(crate) fn run_tool(program: &str, args: &[String]) -> Result<ToolOutput, String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run {program}: {e}"))?;
    Ok(ToolOutput {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// The code requirement a self-update bundle must satisfy: Apple-anchored Developer ID for
/// this bundle ID (ad-hoc and unsigned bundles fail `anchor apple generic`).
#[must_use]
pub(crate) fn macos_requirement() -> String {
    format!(
        "=anchor apple generic and identifier \"{BUNDLE_ID}\" and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13]"
    )
}

/// Verifies a staged `.app` bundle's Developer ID signature and bundle identifier.
pub(crate) fn verify_macos_bundle(bundle: &Path, run: ToolRunner<'_>) -> Result<(), String> {
    let id = read_bundle_identifier(bundle)?;
    if id != BUNDLE_ID {
        return Err(format!(
            "The update's bundle identifier is {id:?}, not {BUNDLE_ID:?}."
        ));
    }
    let args = vec![
        "--verify".into(),
        "--deep".into(),
        "--strict".into(),
        format!("-R{}", macos_requirement()),
        bundle.display().to_string(),
    ];
    let out = run("/usr/bin/codesign", &args)?;
    if out.success {
        Ok(())
    } else {
        Err(format!(
            "codesign refused the update: {}",
            out.stderr.trim()
        ))
    }
}

/// Reads `CFBundleIdentifier` from `<bundle>/Contents/Info.plist` (XML plist).
pub(crate) fn read_bundle_identifier(bundle: &Path) -> Result<String, String> {
    let path = bundle.join("Contents").join("Info.plist");
    let bytes = super::fsops::read_capped(&path, 1024 * 1024)
        .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    let text =
        String::from_utf8(bytes).map_err(|_| "Info.plist is not an XML plist.".to_owned())?;
    plist_bundle_identifier(&text).ok_or_else(|| "Info.plist has no CFBundleIdentifier.".into())
}

/// `CFBundleIdentifier` from an XML plist's text.
#[must_use]
pub(crate) fn plist_bundle_identifier(xml: &str) -> Option<String> {
    let after_key = xml.split_once("<key>CFBundleIdentifier</key>")?.1;
    let after_open = after_key.trim_start().strip_prefix("<string>")?;
    let value = after_open.split_once("</string>")?.0.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Quotes `text` as a PowerShell single-quoted literal.
#[must_use]
pub(crate) fn powershell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Verifies a Windows executable's Authenticode signature is `Valid` for `publisher`.
pub(crate) fn verify_windows_authenticode(
    exe: &Path,
    publisher: &str,
    run: ToolRunner<'_>,
) -> Result<(), String> {
    let script = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath {}; Write-Output ($s.Status.ToString() + '|' + $s.SignerCertificate.Subject)",
        powershell_quote(&exe.display().to_string())
    );
    let args = vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        script,
    ];
    let out = run("powershell.exe", &args)?;
    let line = out.stdout.trim();
    let (status, subject) = line.split_once('|').unwrap_or((line, ""));
    if !out.success || status != "Valid" {
        return Err(format!("Authenticode status is {status:?}, not Valid."));
    }
    if !subject
        .split(',')
        .any(|part| part.trim() == publisher.trim())
    {
        return Err(format!(
            "The update is signed by {subject:?}, not {publisher:?}."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    const SEED: [u8; 32] = [7u8; 32];

    fn signing() -> SigningKey {
        SigningKey::from_bytes(&SEED)
    }

    fn keys() -> ReleaseKeys {
        ReleaseKeys::new(vec![signing().verifying_key().to_bytes()])
    }

    #[test]
    fn sha256_streaming_pass_and_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("artifact");
        crate::updater::fsops::write_atomic(&path, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_reader(&b"abc"[..]).unwrap(), abc);
        assert_eq!(verify_file_sha256(&path, abc), Ok(()));
        let wrong = "0".repeat(64);
        assert!(verify_file_sha256(&path, &wrong).is_err_and(|e| e.contains("mismatch")));
        assert!(verify_file_sha256(&path, &abc.to_uppercase()).is_err());
        assert!(is_sha256_hex(abc) && !is_sha256_hex("abc"));
    }

    #[test]
    fn ed25519_valid_wrong_key_tampered_and_missing_fail_closed() {
        let sha = "a".repeat(64);
        let sig = signing().sign(signed_message(&sha).as_bytes()).to_bytes();
        assert_eq!(verify_linux_signature(&keys(), &sha, Some(&sig)), Ok(()));
        // Hex-encoded signature files are accepted too.
        let hex_sig = format!("{}\n", hex_lower(&sig));
        assert_eq!(
            verify_linux_signature(&keys(), &sha, Some(hex_sig.as_bytes())),
            Ok(())
        );

        let other = ReleaseKeys::new(vec![
            SigningKey::from_bytes(&[9u8; 32])
                .verifying_key()
                .to_bytes(),
        ]);
        assert!(verify_linux_signature(&other, &sha, Some(&sig)).is_err());

        let tampered = "b".repeat(64);
        assert!(verify_linux_signature(&keys(), &tampered, Some(&sig)).is_err());

        assert!(
            verify_linux_signature(&keys(), &sha, None).is_err_and(|e| e.contains("no detached"))
        );
        assert!(
            verify_linux_signature(&ReleaseKeys::default(), &sha, Some(&sig))
                .is_err_and(|e| e.contains("no pinned"))
        );
        assert!(
            verify_linux_signature(&keys(), &sha, Some(b"short"))
                .is_err_and(|e| e.contains("malformed"))
        );
        // A signature over the raw digest without the context string is refused.
        let bare = signing().sign(sha.as_bytes()).to_bytes();
        assert!(verify_linux_signature(&keys(), &sha, Some(&bare)).is_err());
    }

    /// A signature made by `scripts/sign-linux-artifact.sh` (OpenSSL `pkeyutl -rawin`) over
    /// `abc`'s digest verifies here. The private key was discarded after signing.
    #[test]
    fn openssl_signature_from_the_release_script_verifies() {
        let keys = ReleaseKeys::from_hex(
            ["f4a2266e863e98c146e09826b376d52d0c5e99a325bdad828b7f0c0ef6b73d10"].into_iter(),
        );
        let sig = hex_decode("15afd9d002f66223c0ac905dc187518ac3c97bbeefea1369c6f4045d0d6fecbf3b10c6411e43e805324bff8c1cd2da8af004e6c42235c5dbed4934baae039d04").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(verify_linux_signature(&keys, abc, Some(&sig)), Ok(()));
        assert!(verify_linux_signature(&keys, &"0".repeat(64), Some(&sig)).is_err());
    }

    #[test]
    fn release_keys_parse_hex() {
        let hex = hex_lower(&signing().verifying_key().to_bytes());
        assert_eq!(
            ReleaseKeys::from_hex([hex.as_str(), "zz", ""].into_iter()),
            keys()
        );
    }

    fn fake(
        success: bool,
        stdout: &'static str,
    ) -> impl Fn(&str, &[String]) -> Result<ToolOutput, String> {
        move |_, _| {
            Ok(ToolOutput {
                success,
                stdout: stdout.into(),
                stderr: "rejected".into(),
            })
        }
    }

    fn bundle_with(dir: &Path, id: &str) -> std::path::PathBuf {
        let bundle = dir.join("Somewhere.app");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\"?><plist><dict><key>CFBundleName</key><string>Somewhere</string>\n<key>CFBundleIdentifier</key>\n  <string>{id}</string></dict></plist>"
        );
        crate::updater::fsops::write_atomic(&bundle.join("Contents/Info.plist"), plist.as_bytes())
            .unwrap();
        bundle
    }

    #[test]
    fn macos_bundle_id_and_codesign_requirement() {
        let dir = tempfile::tempdir().unwrap();
        let good = bundle_with(dir.path(), BUNDLE_ID);
        let seen = std::cell::RefCell::new(Vec::new());
        let recording = |prog: &str, args: &[String]| {
            seen.borrow_mut().push((prog.to_owned(), args.to_vec()));
            Ok(ToolOutput {
                success: true,
                ..ToolOutput::default()
            })
        };
        assert_eq!(verify_macos_bundle(&good, &recording), Ok(()));
        let (prog, args) = seen.borrow()[0].clone();
        assert_eq!(prog, "/usr/bin/codesign");
        assert!(args.iter().any(|a| a == "--strict") && args.iter().any(|a| a == "--deep"));
        assert!(
            args.iter()
                .any(|a| a.contains("anchor apple generic") && a.contains(BUNDLE_ID))
        );

        // An ad-hoc signature fails the requirement: codesign exits non-zero.
        assert!(
            verify_macos_bundle(&good, &fake(false, "")).is_err_and(|e| e.contains("codesign"))
        );

        let other = tempfile::tempdir().unwrap();
        let wrong = bundle_with(other.path(), "com.example.evil");
        assert!(
            verify_macos_bundle(&wrong, &fake(true, ""))
                .is_err_and(|e| e.contains("bundle identifier"))
        );
        assert_eq!(plist_bundle_identifier("<plist/>"), None);
    }

    #[test]
    fn windows_authenticode_status_and_publisher() {
        let exe = Path::new(r"C:\it's\somewhere-desktop.exe");
        let pubr = "CN=Fairly Certain";
        assert_eq!(
            verify_windows_authenticode(
                exe,
                pubr,
                &fake(true, "Valid|CN=Fairly Certain, O=Fairly Certain\r\n")
            ),
            Ok(())
        );
        assert!(verify_windows_authenticode(exe, pubr, &fake(true, "NotSigned|")).is_err());
        assert!(
            verify_windows_authenticode(exe, pubr, &fake(true, "Valid|CN=Someone Else")).is_err()
        );
        assert_eq!(powershell_quote("it's"), "'it''s'");
    }
}

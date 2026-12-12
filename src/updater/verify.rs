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
//!   The leaf certificate's subject OU must be the Apple Team ID pinned at build time
//!   (`SOMEWHERE_APPLE_TEAM_ID`); a build without one refuses every macOS update.
//! - Windows: `Get-AuthenticodeSignature` must report `Valid` and the signer certificate's
//!   thumbprint must equal the one pinned at build time (`SOMEWHERE_WINDOWS_CERT_THUMBPRINT`);
//!   a build without one refuses every Windows update.
//!
//! Paths reach PowerShell only through environment variables read by constant scripts
//! (`-LiteralPath $env:SW_VERIFY_PATH`), never interpolated into a `-Command` string.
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
/// The Apple Developer Team ID (leaf certificate subject OU) pinned at build time by the
/// release workflow from the `APPLE_TEAM_ID` repository variable. Unset fails closed.
const PINNED_APPLE_TEAM_ID: Option<&str> = option_env!("SOMEWHERE_APPLE_TEAM_ID");
/// The Windows Authenticode signer certificate thumbprint (40-hex SHA-1 or 64-hex SHA-256)
/// pinned at build time from the `WINDOWS_CERT_THUMBPRINT` variable. Unset fails closed.
const PINNED_WINDOWS_THUMBPRINT: Option<&str> = option_env!("SOMEWHERE_WINDOWS_CERT_THUMBPRINT");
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

/// Everything a self-update is checked against: the Linux release keys, the macOS Team ID
/// and the Windows signer thumbprint. Each platform fails closed when its anchor is missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TrustAnchors {
    pub(crate) linux: ReleaseKeys,
    pub(crate) apple_team_id: Option<String>,
    pub(crate) windows_thumbprint: Option<String>,
}

impl TrustAnchors {
    /// The anchors pinned into this build by the release workflow.
    #[must_use]
    pub(crate) fn pinned() -> Self {
        Self {
            linux: ReleaseKeys::pinned(),
            apple_team_id: PINNED_APPLE_TEAM_ID.map(str::to_owned),
            windows_thumbprint: PINNED_WINDOWS_THUMBPRINT.map(str::to_owned),
        }
    }
}

/// A pinned Apple Team ID: exactly 10 ASCII alphanumerics. Missing or malformed fails closed.
pub(crate) fn apple_team_id(raw: Option<&str>) -> Result<&str, String> {
    let id = raw
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or("This build has no pinned Apple Team ID, so it can't verify macOS updates.")?;
    if id.len() == 10 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(id)
    } else {
        Err(
            "This build's pinned Apple Team ID is malformed, so it can't verify macOS updates."
                .into(),
        )
    }
}

/// A pinned Windows signer thumbprint as uppercase hex: 40 (SHA-1) or 64 (SHA-256) hex digits,
/// spaces and colons ignored. Missing or malformed fails closed.
pub(crate) fn windows_thumbprint(raw: Option<&str>) -> Result<String, String> {
    let raw = raw.map(str::trim).filter(|t| !t.is_empty()).ok_or(
        "This build has no pinned Windows signing certificate, so it can't verify Windows updates.",
    )?;
    let hex: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | ':'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if matches!(hex.len(), 40 | 64) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex)
    } else {
        Err("This build's pinned Windows certificate thumbprint is malformed.".into())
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

/// Extra environment variables for a tool: how paths reach a constant PowerShell script.
pub(crate) type ToolEnv<'a> = &'a [(&'a str, String)];

/// Runs a verification tool with `args` and extra `env`; tests pass a fake.
pub(crate) type ToolRunner<'a> =
    &'a dyn Fn(&str, &[String], ToolEnv<'_>) -> Result<ToolOutput, String>;

/// Runs `program` with `args` and `env` added, and captures its output.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(process): the self-updater runs codesign/ditto/PowerShell to verify and unpack releases; each call waits for exit"
)]
pub(crate) fn run_tool(
    program: &str,
    args: &[String],
    env: ToolEnv<'_>,
) -> Result<ToolOutput, String> {
    let out = std::process::Command::new(program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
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
/// this bundle ID, signed by the pinned Team ID (ad-hoc and unsigned bundles fail
/// `anchor apple generic`; another developer's Developer ID fails the subject OU).
#[must_use]
pub(crate) fn macos_requirement(team_id: &str) -> String {
    format!(
        "=anchor apple generic and identifier \"{BUNDLE_ID}\" and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"{team_id}\""
    )
}

/// Verifies a staged `.app` bundle's Developer ID signature, Team ID and bundle identifier.
pub(crate) fn verify_macos_bundle(
    bundle: &Path,
    team_id: Option<&str>,
    run: ToolRunner<'_>,
) -> Result<(), String> {
    let team_id = apple_team_id(team_id)?;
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
        format!("-R{}", macos_requirement(team_id)),
        bundle.display().to_string(),
    ];
    let out = run("/usr/bin/codesign", &args, &[])?;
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

/// The environment variable naming the file [`AUTHENTICODE_SCRIPT`] checks.
pub(crate) const VERIFY_PATH_ENV: &str = "SW_VERIFY_PATH";

/// Prints `<status>|<SHA-1 thumbprint>|<SHA-256 thumbprint>` for `$env:SW_VERIFY_PATH`. A
/// constant: the path arrives only through the environment, never inside the script text.
pub(crate) const AUTHENTICODE_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
$s = Get-AuthenticodeSignature -LiteralPath $env:SW_VERIFY_PATH; \
$c = $s.SignerCertificate; $t1 = ''; $t2 = ''; \
if ($c) { $t1 = $c.Thumbprint; \
$t2 = -join ([System.Security.Cryptography.SHA256]::Create().ComputeHash($c.RawData) | ForEach-Object { $_.ToString('X2') }) }; \
Write-Output ($s.Status.ToString() + '|' + $t1 + '|' + $t2)";

/// The fixed PowerShell argument list for a constant `script`.
#[must_use]
pub(crate) fn powershell_args(script: &str) -> Vec<String> {
    vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        script.to_owned(),
    ]
}

/// Verifies a Windows executable's Authenticode signature is `Valid` and its signer
/// certificate matches the pinned `thumbprint` (SHA-1 or SHA-256, by length).
pub(crate) fn verify_windows_authenticode(
    exe: &Path,
    thumbprint: Option<&str>,
    run: ToolRunner<'_>,
) -> Result<(), String> {
    let pinned = windows_thumbprint(thumbprint)?;
    let env = [(VERIFY_PATH_ENV, exe.display().to_string())];
    let out = run(
        "powershell.exe",
        &powershell_args(AUTHENTICODE_SCRIPT),
        &env,
    )?;
    let line = out.stdout.trim();
    let mut parts = line.split('|').map(str::trim);
    let status = parts.next().unwrap_or_default();
    let (sha1, sha256) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    if !out.success || status != "Valid" {
        return Err(format!("Authenticode status is {status:?}, not Valid."));
    }
    let actual = if pinned.len() == 40 { sha1 } else { sha256 };
    if actual.eq_ignore_ascii_case(&pinned) {
        Ok(())
    } else {
        Err(format!(
            "The update is signed by certificate {actual:?}, not the pinned {pinned:?}."
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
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

    /// A test tool call: program, arguments and extra environment.
    pub(crate) type Call = (String, Vec<String>, Vec<(String, String)>);

    pub(crate) fn fake(
        success: bool,
        stdout: &'static str,
    ) -> impl Fn(&str, &[String], ToolEnv<'_>) -> Result<ToolOutput, String> {
        move |_, _, _| {
            Ok(ToolOutput {
                success,
                stdout: stdout.into(),
                stderr: "rejected".into(),
            })
        }
    }

    /// A pinned Team ID for tests.
    pub(crate) const TEAM: &str = "AB12CD34EF";
    /// A pinned SHA-1 signer thumbprint for tests.
    pub(crate) const THUMB: &str = "0123456789ABCDEF0123456789ABCDEF01234567";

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
    fn macos_bundle_id_team_id_and_codesign_requirement() {
        let dir = tempfile::tempdir().unwrap();
        let good = bundle_with(dir.path(), BUNDLE_ID);
        let seen = std::cell::RefCell::new(Vec::new());
        let recording = |prog: &str, args: &[String], _: ToolEnv<'_>| {
            seen.borrow_mut().push((prog.to_owned(), args.to_vec()));
            Ok(ToolOutput {
                success: true,
                ..ToolOutput::default()
            })
        };
        assert_eq!(verify_macos_bundle(&good, Some(TEAM), &recording), Ok(()));
        let (prog, args) = seen.borrow()[0].clone();
        assert_eq!(prog, "/usr/bin/codesign");
        assert!(args.iter().any(|a| a == "--strict") && args.iter().any(|a| a == "--deep"));
        assert!(args.iter().any(|a| a.contains("anchor apple generic")
            && a.contains(BUNDLE_ID)
            && a.contains("certificate leaf[subject.OU] = \"AB12CD34EF\"")));

        // An ad-hoc signature fails the requirement: codesign exits non-zero.
        assert!(
            verify_macos_bundle(&good, Some(TEAM), &fake(false, ""))
                .is_err_and(|e| e.contains("codesign"))
        );

        let other = tempfile::tempdir().unwrap();
        let wrong = bundle_with(other.path(), "com.example.evil");
        assert!(
            verify_macos_bundle(&wrong, Some(TEAM), &fake(true, ""))
                .is_err_and(|e| e.contains("bundle identifier"))
        );
        assert_eq!(plist_bundle_identifier("<plist/>"), None);
    }

    #[test]
    fn macos_team_id_missing_or_malformed_fails_closed_before_codesign() {
        let dir = tempfile::tempdir().unwrap();
        let good = bundle_with(dir.path(), BUNDLE_ID);
        let never = |_: &str, _: &[String], _: ToolEnv<'_>| -> Result<ToolOutput, String> {
            panic!("codesign must not run without a valid pinned Team ID")
        };
        for bad in [
            None,
            Some(""),
            Some("SHORT"),
            Some("AB12CD34EF1"),
            Some("AB12CD34E\""),
        ] {
            assert!(verify_macos_bundle(&good, bad, &never).is_err(), "{bad:?}");
            assert!(apple_team_id(bad).is_err(), "{bad:?}");
        }
        assert_eq!(apple_team_id(Some(" AB12CD34EF ")), Ok(TEAM));
        assert!(macos_requirement(TEAM).ends_with("certificate leaf[subject.OU] = \"AB12CD34EF\""));
    }

    #[test]
    fn windows_authenticode_needs_valid_status_and_the_pinned_thumbprint() {
        let exe = Path::new("C:\\it\u{2019}s; $(evil)\\somewhere-desktop.exe");
        let seen = std::cell::RefCell::new(Vec::<Call>::new());
        let good = format!("Valid|{THUMB}|{}\r\n", "AA".repeat(32));
        let recording = |prog: &str, args: &[String], env: ToolEnv<'_>| {
            let env = env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            seen.borrow_mut()
                .push((prog.to_owned(), args.to_vec(), env));
            Ok(ToolOutput {
                success: true,
                stdout: good.clone(),
                stderr: String::new(),
            })
        };
        assert_eq!(
            verify_windows_authenticode(exe, Some(THUMB), &recording),
            Ok(())
        );
        // Lower case, colons and a SHA-256 pin are accepted.
        let lower = THUMB.to_lowercase();
        assert_eq!(
            verify_windows_authenticode(exe, Some(&lower), &recording),
            Ok(())
        );
        let sha256 = "aa:".repeat(31) + "aa";
        assert_eq!(
            verify_windows_authenticode(exe, Some(&sha256), &recording),
            Ok(())
        );
        // The path travels only in the environment; the script is the fixed constant.
        let (prog, args, env) = seen.borrow()[0].clone();
        assert_eq!(prog, "powershell.exe");
        assert_eq!(args.last().map(String::as_str), Some(AUTHENTICODE_SCRIPT));
        assert!(args.iter().all(|a| !a.contains("evil")));
        assert_eq!(
            env,
            [(VERIFY_PATH_ENV.to_owned(), exe.display().to_string())]
        );
        assert!(AUTHENTICODE_SCRIPT.contains("-LiteralPath $env:SW_VERIFY_PATH"));

        // Wrong thumbprint, bad status, and unset or malformed pins all fail closed.
        let wrong = "F".repeat(40);
        assert!(
            verify_windows_authenticode(exe, Some(&wrong), &recording)
                .is_err_and(|e| e.contains("pinned"))
        );
        assert!(verify_windows_authenticode(exe, Some(THUMB), &fake(true, "NotSigned||")).is_err());
        assert!(
            verify_windows_authenticode(
                exe,
                Some(THUMB),
                &fake(
                    true,
                    "HashMismatch|0123456789ABCDEF0123456789ABCDEF01234567|"
                )
            )
            .is_err()
        );
        let never = |_: &str, _: &[String], _: ToolEnv<'_>| -> Result<ToolOutput, String> {
            panic!("PowerShell must not run without a valid pinned thumbprint")
        };
        for bad in [
            None,
            Some(""),
            Some("CN=Fairly Certain"),
            Some("0123"),
            Some(&*"G".repeat(40)),
        ] {
            assert!(
                verify_windows_authenticode(exe, bad, &never).is_err(),
                "{bad:?}"
            );
        }
    }
}

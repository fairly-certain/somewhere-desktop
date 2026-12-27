//! Platform dispatch for staging, applying and cleaning up a self-update.
//!
//! Staging verifies before anything moves: the artifact's SHA-256 was checked while it
//! streamed ([`super::download`]); here Linux checks the Ed25519 release signature, macOS the
//! Developer ID signature, Team ID and bundle ID, and Windows Authenticode against the pinned
//! certificate. Staging runs under the per-install [`UpdaterLock`] ([`lock`]); applying
//! re-checks the staged executable's digest under the lock, flips the platform's pointer
//! (symlink, bundle swap script, or receipt) and hands the relaunch to a detached helper that
//! waits for this process to exit.

use std::path::{Path, PathBuf};

use super::download::Fetched;
use super::install::InstallMethod;
use super::managed::{self, UpdaterLock};
use super::verify::{ToolEnv, ToolRunner, TrustAnchors, verify_linux_signature};
use super::{fsops, linux, macos, windows};

/// The OS family a self-update targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    /// This build's platform, when it can self-update at all.
    #[must_use]
    pub(crate) fn current() -> Option<Self> {
        match std::env::consts::OS {
            "linux" => Some(Self::Linux),
            "macos" => Some(Self::MacOs),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

/// A verified release waiting to be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedRelease {
    pub(crate) version: String,
    /// The version directory (Linux/Windows) or staged `.app` (macOS).
    pub(crate) staged_path: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) platform: Platform,
    /// The verified artifact's SHA-256 (the staged executable's, on Linux and Windows).
    pub(crate) sha256: String,
    /// Release channel (`canary`, `beta`, `stable`) recorded in the component receipt.
    pub(crate) channel: String,
    /// Lowest `swd` contract API version required to activate/run this desktop release.
    pub(crate) min_daemon_api: Option<u64>,
}

const COMPONENT_NAME: &str = "somewhere-desktop";
const COMPONENT_RECEIPT_FILE: &str = "somewhere-desktop.json";
const SWAP_LOG_FILE: &str = "somewhere-desktop-swap.log";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct ComponentReceipt {
    schema_version: u32,
    component: &'static str,
    version: String,
    commit: String,
    channel: String,
    dev_override: bool,
    installed_path: String,
    binary_sha256: String,
    service_unit: Option<String>,
    installed_at: String,
}

fn receipt_dir_from_env(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = home
        .filter(|v| !v.is_empty())
        .or_else(|| userprofile.filter(|v| !v.is_empty()))?;
    Some(
        PathBuf::from(base)
            .join(".local")
            .join("state")
            .join("somewhere")
            .join("components"),
    )
}

fn default_receipt_dir() -> Option<PathBuf> {
    receipt_dir_from_env(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// Diagnostic log path for detached swap/relaunch helpers (`$HOME/.local/state/somewhere/somewhere-desktop-swap.log`).
fn swap_log_path() -> Option<PathBuf> {
    let dir = default_receipt_dir()?;
    Some(dir.parent()?.join(SWAP_LOG_FILE))
}

#[expect(
    clippy::disallowed_methods,
    reason = "debt(time): component receipt stamps RFC3339 UTC installation time"
)]
fn now_rfc3339_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_rfc3339_utc(secs)
}

/// Howard Hinnant's `civil_from_days` converting Unix seconds to RFC3339 UTC.
fn format_rfc3339_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn normalized_channel(channel: &str) -> String {
    let c = channel.trim().to_ascii_lowercase();
    if c.is_empty() { "stable".to_owned() } else { c }
}

fn binary_sha256_for_receipt(staged: &StagedRelease) -> Result<String, String> {
    let hex = match staged.platform {
        Platform::MacOs => {
            let bin = staged
                .staged_path
                .join("Contents")
                .join("MacOS")
                .join(COMPONENT_NAME);
            let file = std::fs::File::open(&bin)
                .map_err(|e| format!("Couldn't open staged binary {}: {e}", bin.display()))?;
            super::verify::sha256_reader(file)
                .map_err(|e| format!("Couldn't hash staged binary {}: {e}", bin.display()))?
        }
        Platform::Linux => {
            let bin = staged.staged_path.join(linux::EXE_NAME);
            let file = std::fs::File::open(&bin)
                .map_err(|e| format!("Couldn't open staged binary {}: {e}", bin.display()))?;
            super::verify::sha256_reader(file)
                .map_err(|e| format!("Couldn't hash staged binary {}: {e}", bin.display()))?
        }
        Platform::Windows => {
            let bin = staged.staged_path.join(windows::EXE_NAME);
            let file = std::fs::File::open(&bin)
                .map_err(|e| format!("Couldn't open staged binary {}: {e}", bin.display()))?;
            super::verify::sha256_reader(file)
                .map_err(|e| format!("Couldn't hash staged binary {}: {e}", bin.display()))?
        }
    };
    Ok(format!("sha256:{hex}"))
}

fn serialize_receipt(
    staged: &StagedRelease,
    installed_path: &Path,
    binary_sha256: String,
    installed_at: String,
) -> Result<Vec<u8>, String> {
    let receipt = ComponentReceipt {
        schema_version: 1,
        component: COMPONENT_NAME,
        version: staged.version.trim().trim_start_matches('v').to_owned(),
        commit: String::new(),
        channel: normalized_channel(&staged.channel),
        dev_override: false,
        installed_path: installed_path.display().to_string(),
        binary_sha256,
        service_unit: None,
        installed_at,
    };
    let mut bytes = serde_json::to_vec_pretty(&receipt)
        .map_err(|e| format!("Couldn't encode component receipt: {e}"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn stage_receipt_temp(
    receipt_dir: &Path,
    staged: &StagedRelease,
    installed_path: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let dest = fsops::validate_managed_receipt_path(receipt_dir, COMPONENT_RECEIPT_FILE)
        .map_err(|e| format!("Refusing component receipt destination: {e}"))?;
    let digest = binary_sha256_for_receipt(staged)?;
    let bytes = serialize_receipt(staged, installed_path, digest, now_rfc3339_utc())?;
    fsops::ensure_dir_mode(receipt_dir, 0o755)
        .map_err(|e| format!("Couldn't prepare receipt directory: {e}"))?;
    let _dest = fsops::validate_managed_receipt_path(receipt_dir, COMPONENT_RECEIPT_FILE)
        .map_err(|e| format!("Refusing component receipt destination: {e}"))?;
    let tmp = receipt_dir.join(format!(
        ".{COMPONENT_RECEIPT_FILE}.tmp-{}",
        fsops::random_suffix()
    ));
    fsops::write_atomic_mode(&tmp, &bytes, 0o644)
        .map_err(|e| format!("Couldn't stage component receipt {}: {e}", tmp.display()))?;
    Ok((tmp, dest))
}

/// Commits a pre-staged temp receipt after activation. Any failure is logged and the temp file
/// removed without returning an error so an already-activated release still relaunches.
fn commit_staged_receipt_best_effort(tmp: &Path, dst: &Path) {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let publish_res = fsops::validate_managed_receipt_path(parent, COMPONENT_RECEIPT_FILE)
        .and_then(|_| fsops::rename(tmp, dst));
    if let Err(err) = publish_res {
        eprintln!(
            "somewhere-desktop updater: warning: release activated, but failed to publish component receipt {}: {err}",
            dst.display()
        );
        drop(fsops::remove_any(tmp));
    }
}

/// `<version>-<sha12>`, refusing a version that is not a plain SemVer-ish token.
pub(crate) fn version_dir_name(version: &str, sha256: &str) -> Result<String, String> {
    let version = version.trim().trim_start_matches('v');
    let plain = !version.is_empty()
        && version.len() <= 64
        && !version.starts_with('.')
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    if !plain {
        return Err(format!("{version:?} is not a usable release version."));
    }
    let short = sha256
        .get(..12)
        .ok_or("The artifact digest is too short.")?;
    Ok(format!("{version}-{short}"))
}

fn direct_root(install: &InstallMethod) -> Result<&Path, String> {
    match install {
        InstallMethod::Direct { root } => Ok(root),
        InstallMethod::Package {
            upgrade_command, ..
        } => Err(format!(
            "A package manager owns this install. Run: {upgrade_command}"
        )),
        InstallMethod::DownloadOnly { reason } => Err(reason.clone()),
        InstallMethod::Source => Err("Source builds update from their checkout.".into()),
        InstallMethod::Unknown => Err("This install can't update itself.".into()),
    }
}

/// Takes this install's updater lock for staging; refuses while another process holds it.
pub(crate) fn lock(install: &InstallMethod, platform: Platform) -> Result<UpdaterLock, String> {
    let root = direct_root(install)?;
    match platform {
        Platform::MacOs => {
            let path = macos::lock_path(root).ok_or("The app bundle has no name.")?;
            UpdaterLock::try_acquire(&path)?.ok_or_else(|| {
                "Another Somewhere Desktop is updating this install right now.".into()
            })
        }
        Platform::Linux | Platform::Windows => UpdaterLock::acquire(root),
    }
}

/// A new private scratch directory for downloads, where the platform's cleanup finds it.
pub(crate) fn scratch_dir(install: &InstallMethod, platform: Platform) -> Result<PathBuf, String> {
    let root = direct_root(install)?;
    let suffix = fsops::random_suffix();
    let dir = match platform {
        Platform::Linux => root.join(format!(".downloads.tmp-{suffix}")),
        Platform::Windows => root
            .join("versions")
            .join(format!(".downloads.tmp-{suffix}")),
        Platform::MacOs => root
            .parent()
            .ok_or("The app bundle has no parent directory.")?
            .join(format!(".Somewhere.app.staging-dl-{suffix}")),
    };
    std::fs::create_dir_all(dir.parent().unwrap_or(root)).map_err(|e| e.to_string())?;
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

/// Verifies `fetched` for `platform` against `trust` and stages it under the install's root,
/// holding `lock` (from [`lock`]).
#[expect(
    clippy::too_many_arguments,
    reason = "stage_release takes explicit dependencies so every failure path is unit-testable"
)]
pub(crate) fn stage_release(
    install: &InstallMethod,
    platform: Platform,
    version: &str,
    channel: &str,
    min_daemon_api: Option<u64>,
    fetched: &Fetched,
    trust: &TrustAnchors,
    run: ToolRunner<'_>,
    lock: &UpdaterLock,
) -> Result<StagedRelease, String> {
    let root = direct_root(install)?;
    let artifact = &fetched.artifact;
    let name = version_dir_name(version, &artifact.sha256)?;
    if platform != Platform::MacOs {
        managed::validate_layout(root)?;
    }
    let staged_path = match platform {
        Platform::Linux => {
            verify_linux_signature(&trust.linux, &artifact.sha256, fetched.signature.as_deref())?;
            linux::stage(root, &name, &artifact.path, &artifact.sha256, true, lock)?
        }
        Platform::MacOs => macos::stage(
            root,
            &name,
            &artifact.path,
            &artifact.sha256,
            trust.apple_team_id.as_deref(),
            run,
            lock,
        )?,
        Platform::Windows => windows::stage(
            root,
            &name,
            &artifact.path,
            &artifact.sha256,
            trust.windows_thumbprint.as_deref(),
            run,
            lock,
        )?,
    };
    Ok(StagedRelease {
        version: version.to_owned(),
        staged_path,
        root: root.to_path_buf(),
        platform,
        sha256: artifact.sha256.clone(),
        channel: normalized_channel(channel),
        min_daemon_api,
    })
}

/// Starts a detached helper with extra environment; tests pass a recorder.
pub(crate) type Spawner<'a> = &'a dyn Fn(&str, &[String], ToolEnv<'_>) -> Result<(), String>;

/// Starts `program` detached with `env` added, stdin/stdout discarded, and stderr redirected
/// to the owner-only swap diagnostic log ([`swap_log_path`]) so receipt publication warnings
/// and swap errors survive after the parent exits without holding an open pipe.
pub(crate) fn spawn_detached(
    program: &str,
    args: &[String],
    env: ToolEnv<'_>,
) -> Result<(), String> {
    spawn_detached_with_log(program, args, env, swap_log_path().as_deref())
}

/// Like [`spawn_detached`], redirecting helper stderr to `log_path` (opened append-only with
/// `0600` permissions and symlink refusal). If opening `log_path` fails, logs a warning and
/// falls back to `Stdio::null()` so a diagnostic-log problem never blocks a verified relaunch.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(spawn): the relaunch helper must outlive the desktop it replaces, so it is never joined"
)]
pub(crate) fn spawn_detached_with_log(
    program: &str,
    args: &[String],
    env: ToolEnv<'_>,
    log_path: Option<&Path>,
) -> Result<(), String> {
    use std::process::Stdio;
    let stderr = match log_path {
        Some(path) => match fsops::open_log_append(path) {
            Ok(file) => Stdio::from(file),
            Err(err) => {
                eprintln!(
                    "somewhere-desktop updater: warning: couldn't open helper log {}: {err}",
                    path.display()
                );
                Stdio::null()
            }
        },
        None => Stdio::null(),
    };
    std::process::Command::new(program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Couldn't start the relaunch helper: {e}"))
}

/// Flips the install to `staged`, records the component receipt, and starts a helper that
/// relaunches once `pid` exits. The caller quits the app afterwards.
pub(crate) fn apply(staged: &StagedRelease, pid: u32, spawn: Spawner<'_>) -> Result<(), String> {
    let receipt_dir = default_receipt_dir();
    apply_with_receipt_dir(staged, pid, spawn, receipt_dir.as_deref())
}

/// Like [`apply`], writing the `schema_version: 1` component receipt under `receipt_dir`
/// when provided (so tests never touch the user's live component ledger).
pub(crate) fn apply_with_receipt_dir(
    staged: &StagedRelease,
    pid: u32,
    spawn: Spawner<'_>,
    receipt_dir: Option<&Path>,
) -> Result<(), String> {
    match staged.platform {
        Platform::Linux => {
            let exe = linux::relaunch_exe(&staged.root);
            // Validate receipt path and prepare the temp receipt before flipping `current` so
            // any symlink, directory, or permission error fails cleanly before activation.
            let pending_receipt = match receipt_dir {
                Some(dir) => Some(stage_receipt_temp(dir, staged, &exe)?),
                None => None,
            };
            if let Err(err) = linux::activate(&staged.root, &staged.staged_path, &staged.sha256) {
                if let Some((tmp, _)) = &pending_receipt {
                    drop(fsops::remove_any(tmp));
                }
                return Err(err);
            }
            if let Some((tmp, dst)) = &pending_receipt {
                commit_staged_receipt_best_effort(tmp, dst);
            }
            spawn("/bin/sh", &linux::relaunch_args(pid, &exe), &[])
        }
        Platform::MacOs => {
            let team_id = super::verify::TrustAnchors::pinned().apple_team_id;
            let exe = staged
                .root
                .join("Contents")
                .join("MacOS")
                .join(COMPONENT_NAME);
            let pending_receipt = match receipt_dir {
                Some(dir) => Some(stage_receipt_temp(dir, staged, &exe)?),
                None => None,
            };
            let receipt_pair = pending_receipt
                .as_ref()
                .map(|(tmp, dst)| (tmp.as_path(), dst.as_path()));
            let args = macos::swap_args_with_receipt(
                &staged.root,
                &staged.staged_path,
                pid,
                team_id.as_deref(),
                receipt_pair,
            );
            let args = match args {
                Ok(a) => a,
                Err(err) => {
                    if let Some((tmp, _)) = &pending_receipt {
                        drop(fsops::remove_any(tmp));
                    }
                    return Err(err);
                }
            };
            let spawned = spawn("/bin/sh", &args, &[]);
            if spawned.is_err()
                && let Some((tmp, _)) = &pending_receipt
            {
                drop(fsops::remove_any(tmp));
            }
            spawned
        }
        Platform::Windows => {
            let target_exe = staged.staged_path.join(windows::EXE_NAME);
            // Hash the staged binary, validate receipt path, and pre-stage the temp receipt
            // before flipping `current-version` so any error fails cleanly before activation.
            let pending_receipt = match receipt_dir {
                Some(dir) => Some(stage_receipt_temp(dir, staged, &target_exe)?),
                None => None,
            };
            if let Err(err) = windows::activate(&staged.root, &staged.staged_path, &staged.sha256) {
                if let Some((tmp, _)) = &pending_receipt {
                    drop(fsops::remove_any(tmp));
                }
                return Err(err);
            }
            let exe = match windows::relaunch_exe(&staged.root) {
                Some(exe) => exe,
                None => {
                    if let Some((tmp, _)) = &pending_receipt {
                        drop(fsops::remove_any(tmp));
                    }
                    return Err("The current-version receipt is unreadable.".into());
                }
            };
            if let Some((tmp, dst)) = &pending_receipt {
                commit_staged_receipt_best_effort(tmp, dst);
            }
            spawn(
                "powershell.exe",
                &windows::relaunch_args(),
                &windows::relaunch_env(pid, &exe),
            )
        }
    }
}

/// Removes what an earlier update left behind: temp staging, `.previous` bundles after a
/// finished swap, and versions nothing points at. Non-`Direct` installs are left alone.
pub(crate) fn startup_cleanup(install: &InstallMethod, platform: Platform) -> Vec<PathBuf> {
    let InstallMethod::Direct { root } = install else {
        return Vec::new();
    };
    match platform {
        Platform::Linux => {
            let exe = std::env::current_exe().ok();
            linux::cleanup(root, exe.as_deref())
        }
        Platform::MacOs => macos::cleanup(root),
        Platform::Windows => windows::cleanup(root),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::updater::download::Downloaded;
    use crate::updater::download::tests::sha;
    use crate::updater::managed::tests::managed_root;
    use crate::updater::verify::{ReleaseKeys, ToolOutput, signed_message};
    use ed25519_dalek::{Signer as _, SigningKey};

    fn no_tools(_: &str, _: &[String], _: ToolEnv<'_>) -> Result<ToolOutput, String> {
        Err("no tools in this test".into())
    }

    #[test]
    fn version_names_are_plain() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let sha = "abcdef0123456789".repeat(4);
        assert_eq!(
            version_dir_name("v0.3.0", &sha).unwrap(),
            "0.3.0-abcdef012345"
        );
        assert_eq!(
            version_dir_name("0.3.0-beta.1+b7", &sha).unwrap(),
            "0.3.0-beta.1+b7-abcdef012345"
        );
        for bad in ["", "../x", "0.3/0", ".hidden", "a b"] {
            assert!(version_dir_name(bad, &sha).is_err(), "{bad}");
        }
    }

    #[test]
    fn linux_end_to_end_stage_apply_and_cleanup_fail_closed_without_signature() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        let install = InstallMethod::Direct { root: root.clone() };
        let lock = lock(&install, Platform::Linux).unwrap();
        assert!(
            super::lock(&install, Platform::Linux).is_err(),
            "one stager at a time"
        );
        let scratch = scratch_dir(&install, Platform::Linux).unwrap();
        let bytes = b"\x7fELFnew".to_vec();
        let path = scratch.join("somewhere-desktop-linux-x64");
        fsops::write_atomic(&path, &bytes).unwrap();
        let digest = sha(&bytes);
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let trust = TrustAnchors {
            linux: ReleaseKeys::new(vec![key.verifying_key().to_bytes()]),
            ..TrustAnchors::default()
        };
        let mut fetched = Fetched {
            artifact: Downloaded {
                path,
                sha256: digest.clone(),
                bytes: bytes.len() as u64,
            },
            signature: None,
        };
        // Missing signature: nothing is staged.
        assert!(
            stage_release(
                &install,
                Platform::Linux,
                "0.3.0",
                "canary",
                None,
                &fetched,
                &trust,
                &no_tools,
                &lock
            )
            .is_err()
        );
        assert!(fsops::entries(&root.join("versions")).is_empty());

        fetched.signature = Some(
            key.sign(signed_message(&digest).as_bytes())
                .to_bytes()
                .to_vec(),
        );
        let staged = stage_release(
            &install,
            Platform::Linux,
            "0.3.0",
            "canary",
            Some(9),
            &fetched,
            &trust,
            &no_tools,
            &lock,
        )
        .unwrap();
        assert_eq!(staged.sha256, digest);
        assert_eq!(staged.channel, "canary");
        assert_eq!(staged.min_daemon_api, Some(9));
        // While the stager holds the lock, another launch's cleanup removes nothing.
        assert!(startup_cleanup(&install, Platform::Linux).is_empty());
        drop(lock);
        assert_eq!(
            staged.staged_path,
            root.join("versions")
                .join(format!("0.3.0-{}", &digest[..12]))
        );

        let receipt_dir = tmp.path().join("components");
        let calls = RefCell::new(Vec::new());
        let record = |p: &str, a: &[String], _: ToolEnv<'_>| {
            calls.borrow_mut().push((p.to_owned(), a.to_vec()));
            Ok(())
        };
        apply_with_receipt_dir(&staged, 99, &record, Some(&receipt_dir)).unwrap();
        assert_eq!(
            linux::current_target(&root),
            Some(staged.staged_path.clone())
        );
        let receipt_path = receipt_dir.join("somewhere-desktop.json");
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
        assert_eq!(receipt["schema_version"], 1);
        assert_eq!(receipt["component"], "somewhere-desktop");
        assert_eq!(receipt["version"], "0.3.0");
        assert_eq!(receipt["channel"], "canary");
        assert_eq!(receipt["dev_override"], false);
        assert_eq!(receipt["binary_sha256"], format!("sha256:{digest}"));
        assert_eq!(
            receipt["installed_path"],
            root.join("current/somewhere-desktop").display().to_string()
        );
        assert!(receipt["service_unit"].is_null());
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&receipt_dir)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert_eq!(
                std::fs::metadata(&receipt_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644
            );
        }
        let (prog, args) = calls.borrow()[0].clone();
        assert_eq!(prog, "/bin/sh");
        assert_eq!(args[3], "99");
        assert!(args[4].ends_with("current/somewhere-desktop"));

        // Startup cleanup removes the scratch download directory.
        let removed = startup_cleanup(&install, Platform::Linux);
        assert!(removed.contains(&scratch), "{removed:?}");
    }

    #[test]
    fn linux_apply_refuses_symlink_before_activation_and_recovers_post_activation_commit_failure() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        let install = InstallMethod::Direct { root: root.clone() };
        let lock = lock(&install, Platform::Linux).unwrap();
        let scratch = scratch_dir(&install, Platform::Linux).unwrap();
        let bytes = b"\x7fELFrelease".to_vec();
        let path = scratch.join("somewhere-desktop-linux-x64");
        fsops::write_atomic(&path, &bytes).unwrap();
        let digest = sha(&bytes);
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let trust = TrustAnchors {
            linux: ReleaseKeys::new(vec![key.verifying_key().to_bytes()]),
            ..TrustAnchors::default()
        };
        let fetched = Fetched {
            artifact: Downloaded {
                path,
                sha256: digest.clone(),
                bytes: bytes.len() as u64,
            },
            signature: Some(
                key.sign(signed_message(&digest).as_bytes())
                    .to_bytes()
                    .to_vec(),
            ),
        };
        let staged = stage_release(
            &install,
            Platform::Linux,
            "0.4.0",
            "canary",
            None,
            &fetched,
            &trust,
            &no_tools,
            &lock,
        )
        .unwrap();
        drop(lock);

        // Symlinked ancestor `$HOME/.local/state/somewhere` must fail before flipping `current`.
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let state_dir = home.path().join(".local/state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::os::unix::fs::symlink(outside.path(), state_dir.join("somewhere")).unwrap();
        let bad_receipt_dir = home.path().join(".local/state/somewhere/components");
        let calls = RefCell::new(Vec::new());
        let record = |p: &str, a: &[String], _: ToolEnv<'_>| {
            calls.borrow_mut().push((p.to_owned(), a.to_vec()));
            Ok(())
        };
        assert!(
            apply_with_receipt_dir(&staged, 99, &record, Some(&bad_receipt_dir))
                .is_err_and(|e| e.contains("symlink"))
        );
        assert_eq!(linux::current_target(&root), None);
        assert!(calls.borrow().is_empty());
        assert!(fsops::entries(outside.path()).is_empty());

        // Post-activation commit failure (e.g. destination replaced with a directory after staging)
        // removes the temp receipt and does not abort or report an error.
        let clean_dir = tempfile::tempdir().unwrap();
        let exe = linux::relaunch_exe(&root);
        let (tmp_receipt, dst_receipt) =
            stage_receipt_temp(clean_dir.path(), &staged, &exe).unwrap();
        std::fs::create_dir(&dst_receipt).unwrap();
        commit_staged_receipt_best_effort(&tmp_receipt, &dst_receipt);
        assert!(!tmp_receipt.exists());
        assert!(dst_receipt.is_dir());
    }

    #[test]
    fn windows_apply_pre_stages_receipt_and_commits_best_effort() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        let bytes = b"MZwindows-release".to_vec();
        let digest = sha(&bytes);
        let dir_name = version_dir_name("0.5.0", &digest).unwrap();
        let staged_dir = root.join("versions").join(&dir_name);
        std::fs::create_dir_all(&staged_dir).unwrap();
        fsops::write_atomic(&staged_dir.join(windows::EXE_NAME), &bytes).unwrap();
        let staged = StagedRelease {
            version: "0.5.0".into(),
            staged_path: staged_dir.clone(),
            root: root.clone(),
            platform: Platform::Windows,
            sha256: digest.clone(),
            channel: "canary".into(),
            min_daemon_api: None,
        };

        // Symlinked receipt ancestor fails before activating `current-version`.
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let state_dir = home.path().join(".local/state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::os::unix::fs::symlink(outside.path(), state_dir.join("somewhere")).unwrap();
        let bad_dir = home.path().join(".local/state/somewhere/components");
        let calls = RefCell::new(Vec::new());
        let record = |p: &str, a: &[String], e: ToolEnv<'_>| {
            let env: Vec<(String, String)> = e
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            calls.borrow_mut().push((p.to_owned(), a.to_vec(), env));
            Ok(())
        };
        assert!(
            apply_with_receipt_dir(&staged, 42, &record, Some(&bad_dir))
                .is_err_and(|e| e.contains("symlink"))
        );
        assert_eq!(windows::relaunch_exe(&root), None);
        assert!(calls.borrow().is_empty());

        // Activation failure (mismatched sha256) cleans up temp receipt and skips relaunch.
        let receipt_dir = tmp.path().join("win-components");
        let bad_staged = StagedRelease {
            sha256: "0".repeat(64),
            ..staged.clone()
        };
        assert!(apply_with_receipt_dir(&bad_staged, 42, &record, Some(&receipt_dir)).is_err());
        assert!(fsops::entries(&receipt_dir).is_empty());
        assert_eq!(windows::relaunch_exe(&root), None);
        assert!(calls.borrow().is_empty());

        // Pre-existing directory at receipt destination is refused before activation.
        let dst = receipt_dir.join(COMPONENT_RECEIPT_FILE);
        std::fs::create_dir_all(&dst).unwrap();
        assert!(
            apply_with_receipt_dir(&staged, 42, &record, Some(&receipt_dir))
                .is_err_and(|e| e.contains("directory"))
        );
        assert_eq!(windows::relaunch_exe(&root), None);
        assert!(calls.borrow().is_empty());

        // Post-activation commit failure (destination replaced with a directory after staging)
        // removes the temp receipt without returning an error or skipping relaunch.
        std::fs::remove_dir(&dst).unwrap();
        let target_exe = staged_dir.join(windows::EXE_NAME);
        let (tmp_receipt, dst_receipt) =
            stage_receipt_temp(&receipt_dir, &staged, &target_exe).unwrap();
        std::fs::create_dir(&dst_receipt).unwrap();
        commit_staged_receipt_best_effort(&tmp_receipt, &dst_receipt);
        assert!(!tmp_receipt.exists());
        assert!(dst_receipt.is_dir());

        // Clean directory writes receipt with actual staged binary hash and channel.
        std::fs::remove_dir(&dst).unwrap();
        apply_with_receipt_dir(&staged, 42, &record, Some(&receipt_dir)).unwrap();
        assert_eq!(
            windows::relaunch_exe(&root),
            Some(staged_dir.join(windows::EXE_NAME))
        );
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&dst).unwrap()).unwrap();
        assert_eq!(receipt["channel"], "canary");
        assert_eq!(receipt["dev_override"], false);
        assert_eq!(receipt["binary_sha256"], format!("sha256:{digest}"));
        assert_eq!(calls.borrow().len(), 1);
        assert_eq!(calls.borrow()[0].0, "powershell.exe");

        // Second release activation updates receipt and triggers PowerShell relaunch again.
        let bytes2 = b"MZwindows-release-2".to_vec();
        let digest2 = sha(&bytes2);
        let dir_name2 = version_dir_name("0.6.0", &digest2).unwrap();
        let staged_dir2 = root.join("versions").join(&dir_name2);
        std::fs::create_dir_all(&staged_dir2).unwrap();
        fsops::write_atomic(&staged_dir2.join(windows::EXE_NAME), &bytes2).unwrap();
        let staged2 = StagedRelease {
            version: "0.6.0".into(),
            staged_path: staged_dir2,
            root,
            platform: Platform::Windows,
            sha256: digest2.clone(),
            channel: "canary".into(),
            min_daemon_api: None,
        };
        apply_with_receipt_dir(&staged2, 77, &record, Some(&receipt_dir)).unwrap();
        let receipt2: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&dst).unwrap()).unwrap();
        assert_eq!(receipt2["channel"], "canary");
        assert_eq!(receipt2["dev_override"], false);
        assert_eq!(receipt2["binary_sha256"], format!("sha256:{digest2}"));
        assert_eq!(calls.borrow().len(), 2);
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "test waits for detached /bin/sh helper marker file"
    )]
    fn wait_for_file(path: &Path) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        path.exists()
    }

    #[test]
    fn spawn_detached_captures_stderr_to_owner_only_log_and_refuses_symlinks() {
        let _gate = crate::updater::fsops::spawn_gate::spawning();
        let dir = tempfile::tempdir().unwrap();
        let log = dir
            .path()
            .join(".local/state/somewhere/somewhere-desktop-swap.log");
        let marker = dir.path().join("done");
        let script = format!(
            "echo 'somewhere-desktop updater: diagnostic line' >&2; printf ok > {}",
            macos::sh_quote(&marker.display().to_string())
        );
        spawn_detached_with_log("/bin/sh", &["-c".into(), script], &[], Some(&log)).unwrap();
        assert!(wait_for_file(&marker), "detached helper did not complete");
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("diagnostic line"), "{text}");
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // A planted symlink must never receive helper stderr output.
        let victim = dir.path().join("victim.log");
        let symlink_log = dir.path().join("link.log");
        std::os::unix::fs::symlink(&victim, &symlink_log).unwrap();
        let marker2 = dir.path().join("done2");
        let script2 = format!(
            "echo 'should not leak' >&2; printf ok > {}",
            macos::sh_quote(&marker2.display().to_string())
        );
        spawn_detached_with_log("/bin/sh", &["-c".into(), script2], &[], Some(&symlink_log))
            .unwrap();
        assert!(wait_for_file(&marker2), "second helper did not complete");
        assert!(!victim.exists(), "must never write stderr through symlink");
    }

    #[test]
    fn desktop_receipt_records_canary_channel_when_host_channel_is_local() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let sha_hex = "a".repeat(64);
        let page = sw_client_core::ViewPage {
            name: crate::updates::UPDATES_VIEW.into(),
            cursor: Some("dmn_local:1:2".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: serde_json::json!({
                "rows": [{
                    "key": "host",
                    "kind": "release",
                    "channel": "local",
                    "current_version": "0.1.0",
                    "available_version": "9.0.0",
                    "update_available": true,
                    "state": "available",
                    "return_to_channel_available": true,
                    "return_to_channel_version": "v0.2.0-canary.42",
                    "return_to_channel_manifest_digest": "sha256:canary",
                    "dev_override": {
                        "active": true,
                        "version": "dev-local",
                        "commit": "abcdef1",
                        "dirty": false,
                        "installed_at": "2026-12-27T01:00:00Z",
                        "return_channel": "canary"
                    },
                    "clients": {
                        crate::updates::CLIENT_KIND: {
                            "version": "9.0.0",
                            "archive": "somewhere-desktop-9.0.0.tar.zst",
                            "archive_sha256": sha_hex,
                            "targets": {
                                "linux-x64": {
                                    "url": "https://dl.example.invalid/d-linux-x64.tar.zst",
                                    "sha256": sha_hex
                                }
                            }
                        }
                    }
                }]
            })
            .to_string(),
        };
        let mut updates = crate::updates::UpdatesState::default();
        updates.my_client_id = crate::updates::FIXTURE_CLIENT_ID.into();
        updates.presence = crate::updates::Presence::Registered;
        updates.apply_page(&page).unwrap();
        let update = updates.desktop_update_for("linux-x64", None).unwrap();
        assert_eq!(update.channel, "canary");

        let tmp = tempfile::tempdir().unwrap();
        let root = managed_root(tmp.path());
        let install = InstallMethod::Direct { root: root.clone() };
        let held = lock(&install, Platform::Linux).unwrap();
        let scratch = scratch_dir(&install, Platform::Linux).unwrap();
        let bytes = b"\x7fELFcanary".to_vec();
        let path = scratch.join("somewhere-desktop-linux-x64");
        fsops::write_atomic(&path, &bytes).unwrap();
        let digest = sha(&bytes);
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let trust = TrustAnchors {
            linux: ReleaseKeys::new(vec![key.verifying_key().to_bytes()]),
            ..TrustAnchors::default()
        };
        let fetched = Fetched {
            artifact: Downloaded {
                path,
                sha256: digest.clone(),
                bytes: bytes.len() as u64,
            },
            signature: Some(
                key.sign(signed_message(&digest).as_bytes())
                    .to_bytes()
                    .to_vec(),
            ),
        };
        let staged = stage_release(
            &install,
            Platform::Linux,
            &update.version,
            &update.channel,
            update.min_daemon_api,
            &fetched,
            &trust,
            &no_tools,
            &held,
        )
        .unwrap();
        drop(held);
        let receipt_dir = tmp.path().join("components");
        let noop = |_: &str, _: &[String], _: ToolEnv<'_>| Ok(());
        apply_with_receipt_dir(&staged, 55, &noop, Some(&receipt_dir)).unwrap();
        let receipt: serde_json::Value = serde_json::from_slice(
            &std::fs::read(receipt_dir.join(COMPONENT_RECEIPT_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["channel"], "canary");
        assert_eq!(receipt["dev_override"], false);
    }

    #[test]
    fn rfc3339_utc_formats_known_timestamps() {
        assert_eq!(format_rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339_utc(1_798_375_500), "2026-12-27T12:45:00Z");
    }

    #[test]
    fn non_direct_installs_refuse_to_stage() {
        let _gate = crate::updater::fsops::spawn_gate::no_spawns();
        let fetched = Fetched {
            artifact: Downloaded {
                path: PathBuf::from("/x"),
                sha256: "a".repeat(64),
                bytes: 1,
            },
            signature: None,
        };
        let trust = TrustAnchors::default();
        let pkg = InstallMethod::package(super::super::install::PackageManager::Deb);
        assert!(lock(&pkg, Platform::Linux).is_err_and(|e| e.contains("apt")));
        let tmp = tempfile::tempdir().unwrap();
        let held = UpdaterLock::acquire(tmp.path()).unwrap();
        assert!(
            stage_release(
                &pkg,
                Platform::Linux,
                "1.0.0",
                "stable",
                None,
                &fetched,
                &trust,
                &no_tools,
                &held
            )
            .is_err_and(|e| e.contains("apt"))
        );
        assert!(
            stage_release(
                &InstallMethod::Source,
                Platform::Linux,
                "1.0.0",
                "stable",
                None,
                &fetched,
                &trust,
                &no_tools,
                &held
            )
            .is_err()
        );
        // A `Direct` root whose receipt is missing is refused before anything is written.
        let bare = InstallMethod::Direct {
            root: tmp.path().to_path_buf(),
        };
        assert!(
            stage_release(
                &bare,
                Platform::Linux,
                "1.0.0",
                "stable",
                None,
                &fetched,
                &trust,
                &no_tools,
                &held
            )
            .is_err()
        );
        assert!(startup_cleanup(&InstallMethod::Unknown, Platform::Linux).is_empty());
    }

    #[test]
    fn default_receipt_dir_falls_back_to_windows_userprofile() {
        let win = receipt_dir_from_env(None, Some(std::ffi::OsString::from(r"C:\Users\alice")));
        assert_eq!(
            win,
            Some(
                PathBuf::from(r"C:\Users\alice")
                    .join(".local")
                    .join("state")
                    .join("somewhere")
                    .join("components")
            )
        );
        let empty_home = receipt_dir_from_env(
            Some(std::ffi::OsString::new()),
            Some(std::ffi::OsString::from(r"C:\Users\bob")),
        );
        assert_eq!(
            empty_home,
            Some(
                PathBuf::from(r"C:\Users\bob")
                    .join(".local")
                    .join("state")
                    .join("somewhere")
                    .join("components")
            )
        );
        let both = receipt_dir_from_env(
            Some(std::ffi::OsString::from("/home/alice")),
            Some(std::ffi::OsString::from(r"C:\Users\alice")),
        );
        assert_eq!(
            both,
            Some(PathBuf::from(
                "/home/alice/.local/state/somewhere/components"
            ))
        );
        assert_eq!(receipt_dir_from_env(None, None), None);
    }
}

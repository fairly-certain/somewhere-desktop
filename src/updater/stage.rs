//! Platform dispatch for staging, applying and cleaning up a self-update.
//!
//! Staging verifies before anything moves: the artifact's SHA-256 was checked while it
//! streamed ([`super::download`]); here Linux checks the Ed25519 release signature, macOS the
//! Developer ID signature and bundle ID, and Windows Authenticode. Applying flips the
//! platform's pointer (symlink, bundle swap script, or receipt) and hands the relaunch to a
//! detached helper that waits for this process to exit.

use std::path::{Path, PathBuf};

use super::download::Fetched;
use super::install::InstallMethod;
use super::verify::{ReleaseKeys, ToolRunner, verify_linux_signature};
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

/// Verifies `fetched` for `platform` and stages it under the install's root.
pub(crate) fn stage_release(
    install: &InstallMethod,
    platform: Platform,
    version: &str,
    fetched: &Fetched,
    keys: &ReleaseKeys,
    run: ToolRunner<'_>,
) -> Result<StagedRelease, String> {
    let root = direct_root(install)?;
    let artifact = &fetched.artifact;
    let name = version_dir_name(version, &artifact.sha256)?;
    let staged_path = match platform {
        Platform::Linux => {
            verify_linux_signature(keys, &artifact.sha256, fetched.signature.as_deref())?;
            linux::stage(root, &name, &artifact.path, &artifact.sha256, true)?
        }
        Platform::MacOs => macos::stage(root, &artifact.path, run)?,
        Platform::Windows => windows::stage(root, &name, &artifact.path, run)?,
    };
    Ok(StagedRelease {
        version: version.to_owned(),
        staged_path,
        root: root.to_path_buf(),
        platform,
    })
}

/// Starts a detached helper; tests pass a recorder.
pub(crate) type Spawner<'a> = &'a dyn Fn(&str, &[String]) -> Result<(), String>;

/// Starts `program` detached with no stdio; the helper must outlive this process.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(spawn): the relaunch helper must outlive the desktop it replaces, so it is never joined"
)]
pub(crate) fn spawn_detached(program: &str, args: &[String]) -> Result<(), String> {
    use std::process::Stdio;
    std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("Couldn't start the relaunch helper: {e}"))
}

/// Flips the install to `staged` and starts a helper that relaunches once `pid` exits. The
/// caller quits the app afterwards.
pub(crate) fn apply(staged: &StagedRelease, pid: u32, spawn: Spawner<'_>) -> Result<(), String> {
    match staged.platform {
        Platform::Linux => {
            linux::activate(&staged.root, &staged.staged_path)?;
            let exe = linux::relaunch_exe(&staged.root);
            spawn("/bin/sh", &linux::relaunch_args(pid, &exe))
        }
        Platform::MacOs => {
            let script = macos::write_swap_script(&staged.root, &staged.staged_path, pid)?;
            spawn("/bin/sh", &[script.display().to_string()])
        }
        Platform::Windows => {
            windows::activate(&staged.root, &staged.staged_path)?;
            let exe = windows::relaunch_exe(&staged.root)
                .ok_or("The current-version receipt is unreadable.")?;
            spawn("powershell.exe", &windows::relaunch_args(pid, &exe))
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
    use crate::updater::verify::{ToolOutput, signed_message};
    use ed25519_dalek::{Signer as _, SigningKey};

    fn no_tools(_: &str, _: &[String]) -> Result<ToolOutput, String> {
        Err("no tools in this test".into())
    }

    #[test]
    fn version_names_are_plain() {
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
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("install");
        let install = InstallMethod::Direct { root: root.clone() };
        let scratch = scratch_dir(&install, Platform::Linux).unwrap();
        let bytes = b"\x7fELFnew".to_vec();
        let path = scratch.join("somewhere-desktop-linux-x64");
        fsops::write_atomic(&path, &bytes).unwrap();
        let digest = sha(&bytes);
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let keys = ReleaseKeys::new(vec![key.verifying_key().to_bytes()]);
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
                &fetched,
                &keys,
                &no_tools
            )
            .is_err()
        );
        assert!(!root.join("versions").exists());

        fetched.signature = Some(
            key.sign(signed_message(&digest).as_bytes())
                .to_bytes()
                .to_vec(),
        );
        let staged = stage_release(
            &install,
            Platform::Linux,
            "0.3.0",
            &fetched,
            &keys,
            &no_tools,
        )
        .unwrap();
        assert_eq!(
            staged.staged_path,
            root.join("versions")
                .join(format!("0.3.0-{}", &digest[..12]))
        );

        let calls = RefCell::new(Vec::new());
        let record = |p: &str, a: &[String]| {
            calls.borrow_mut().push((p.to_owned(), a.to_vec()));
            Ok(())
        };
        apply(&staged, 99, &record).unwrap();
        assert_eq!(
            linux::current_target(&root),
            Some(staged.staged_path.clone())
        );
        let (prog, args) = calls.borrow()[0].clone();
        assert_eq!(prog, "/bin/sh");
        assert_eq!(args[3], "99");
        assert!(args[4].ends_with("current/somewhere-desktop"));

        // Startup cleanup removes the scratch download directory.
        let removed = startup_cleanup(&install, Platform::Linux);
        assert!(removed.contains(&scratch), "{removed:?}");
    }

    #[test]
    fn non_direct_installs_refuse_to_stage() {
        let fetched = Fetched {
            artifact: Downloaded {
                path: PathBuf::from("/x"),
                sha256: "a".repeat(64),
                bytes: 1,
            },
            signature: None,
        };
        let keys = ReleaseKeys::default();
        let pkg = InstallMethod::package(super::super::install::PackageManager::Deb);
        assert!(
            stage_release(&pkg, Platform::Linux, "1.0.0", &fetched, &keys, &no_tools)
                .is_err_and(|e| e.contains("apt"))
        );
        assert!(
            stage_release(
                &InstallMethod::Source,
                Platform::Linux,
                "1.0.0",
                &fetched,
                &keys,
                &no_tools
            )
            .is_err()
        );
        assert!(startup_cleanup(&InstallMethod::Unknown, Platform::Linux).is_empty());
    }
}

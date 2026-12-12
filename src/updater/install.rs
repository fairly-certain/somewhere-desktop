//! How this desktop was installed, and therefore whether it may replace itself.
//!
//! Detection is a pure function of an [`InstallProbe`] (the executable path plus a few facts
//! read from disk), so every layout is unit-tested without touching the real system. Package
//! managers own their files: a package install never self-mutates and shows the exact upgrade
//! command instead. Only two layouts update in place:
//!
//! - a writable macOS `Somewhere.app` outside App Translocation, and
//! - the managed Linux/Windows layout `<root>/versions/<v>/somewhere-desktop` beside a valid
//!   `<root>/install.json` receipt written by the installer ([`super::managed::validate_layout`]:
//!   a private regular file naming this root, in unshared, non-symlinked directories).

use std::path::{Component, Path, PathBuf};

/// The macOS bundle directory name.
pub(crate) const APP_BUNDLE: &str = "Somewhere.app";
const PACKAGE_NAMES: &[&str] = &["somewhere-desktop", "somewhere"];

/// A package manager that owns this install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PackageManager {
    HomebrewCask,
    HomebrewFormula,
    Nix,
    Flatpak,
    Deb,
    Rpm,
    Pacman,
}

impl PackageManager {
    /// The `update_driver` this install registers with `swd`.
    #[must_use]
    pub(crate) const fn driver(self) -> &'static str {
        match self {
            Self::HomebrewCask | Self::HomebrewFormula => "brew",
            Self::Nix => "nix",
            Self::Flatpak => "flatpak",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Pacman => "pacman",
        }
    }

    /// A short human label for the Updates panel.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::HomebrewCask => "Homebrew cask",
            Self::HomebrewFormula => "Homebrew",
            Self::Nix => "Nix",
            Self::Flatpak => "Flatpak",
            Self::Deb => "APT (deb)",
            Self::Rpm => "DNF (rpm)",
            Self::Pacman => "pacman",
        }
    }

    /// The exact command a person runs to upgrade this install.
    #[must_use]
    pub(crate) const fn upgrade_command(self) -> &'static str {
        match self {
            Self::HomebrewCask => "brew upgrade --cask somewhere",
            Self::HomebrewFormula => "brew upgrade somewhere",
            Self::Nix => "nix profile upgrade somewhere-desktop",
            Self::Flatpak => "flatpak update dev.fairlycertain.somewhere",
            Self::Deb => "sudo apt update && sudo apt install --only-upgrade somewhere-desktop",
            Self::Rpm => "sudo dnf upgrade somewhere-desktop",
            Self::Pacman => "sudo pacman -Syu somewhere-desktop",
        }
    }
}

/// How this desktop is installed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum InstallMethod {
    /// Updates itself in place under `root` (the `.app` bundle, or the managed layout root).
    Direct { root: PathBuf },
    /// A build that can be replaced only by downloading it again (and why).
    DownloadOnly { reason: String },
    /// Owned by a package manager: never self-mutates.
    Package {
        manager: PackageManager,
        upgrade_command: String,
    },
    /// A debug build or one run from a Cargo `target/` directory or Git checkout.
    Source,
    #[default]
    Unknown,
}

impl InstallMethod {
    /// The `update_driver` value registered with `updates.client.register.v1`.
    #[must_use]
    pub(crate) fn update_driver(&self) -> &'static str {
        match self {
            Self::Direct { .. } => "self",
            Self::DownloadOnly { .. } => "download-only",
            Self::Package { manager, .. } => manager.driver(),
            Self::Source => "source",
            Self::Unknown => "unknown",
        }
    }

    /// A short label for the Updates panel.
    #[must_use]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Direct { .. } => "Direct (self-updating)".into(),
            Self::DownloadOnly { .. } => "Download only".into(),
            Self::Package { manager, .. } => manager.label().into(),
            Self::Source => "Source build".into(),
            Self::Unknown => "Unknown".into(),
        }
    }

    /// True when this install may download, stage and swap a release itself.
    #[must_use]
    pub(crate) const fn can_self_update(&self) -> bool {
        matches!(self, Self::Direct { .. })
    }

    /// Detects the running process's install method.
    #[must_use]
    pub(crate) fn current() -> Self {
        detect(&InstallProbe::current())
    }

    /// A package-manager install for previews and tests.
    #[must_use]
    pub(crate) fn package(manager: PackageManager) -> Self {
        Self::Package {
            manager,
            upgrade_command: manager.upgrade_command().to_owned(),
        }
    }
}

/// Facts about the running executable that decide its [`InstallMethod`].
#[derive(Debug, Clone, Default)]
pub(crate) struct InstallProbe {
    /// The canonical executable path (`None` when the OS would not say).
    pub(crate) exe: Option<PathBuf>,
    /// `std::env::consts::OS`.
    pub(crate) os: &'static str,
    pub(crate) debug_build: bool,
    /// `/.flatpak-info` exists (this process runs inside a Flatpak sandbox).
    pub(crate) flatpak: bool,
    /// A Homebrew Caskroom holds a `somewhere` cask.
    pub(crate) brew_cask: bool,
    /// A Linux package database lists the executable.
    pub(crate) linux_package: Option<PackageManager>,
    /// The directory that must be writable to self-update can be written by this user.
    pub(crate) writable: bool,
    /// `<root>/install.json` is a valid receipt for the managed `versions/` layout.
    pub(crate) receipt: bool,
}

impl InstallProbe {
    /// Reads the facts for this process. Cheap file checks only: no package-manager process.
    #[must_use]
    pub(crate) fn current() -> Self {
        let exe = std::env::current_exe()
            .ok()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p));
        Self::for_exe(exe, std::env::consts::OS, cfg!(debug_assertions))
    }

    /// Reads the facts for the canonical executable `exe` on `os`.
    #[must_use]
    pub(crate) fn for_exe(exe: Option<PathBuf>, os: &'static str, debug_build: bool) -> Self {
        let mut probe = Self {
            exe: exe.clone(),
            os,
            debug_build,
            flatpak: os == "linux" && Path::new("/.flatpak-info").exists(),
            ..Self::default()
        };
        let Some(exe) = exe else {
            return probe;
        };
        probe.brew_cask = os == "macos"
            && [
                "/opt/homebrew/Caskroom/somewhere",
                "/usr/local/Caskroom/somewhere",
            ]
            .iter()
            .any(|p| Path::new(p).exists());
        if os == "linux" {
            probe.linux_package = linux_package_owner(&exe);
        }
        let target = self_update_dir(&exe, os);
        probe.receipt =
            managed_root(&exe).is_some_and(|r| super::managed::validate_layout(&r).is_ok());
        probe.writable = target.as_deref().is_some_and(dir_writable);
        probe
    }
}

/// Decides the install method from `probe`.
#[must_use]
pub(crate) fn detect(probe: &InstallProbe) -> InstallMethod {
    let Some(exe) = probe.exe.as_deref() else {
        return InstallMethod::Unknown;
    };
    if probe.debug_build || in_source_checkout(exe) {
        return InstallMethod::Source;
    }
    let text = exe.to_string_lossy();
    if text.starts_with("/nix/store/") {
        return InstallMethod::package(PackageManager::Nix);
    }
    if probe.flatpak {
        return InstallMethod::package(PackageManager::Flatpak);
    }
    if text.contains("/Cellar/") || text.contains("/.linuxbrew/") {
        return InstallMethod::package(PackageManager::HomebrewFormula);
    }
    if text.contains("/Caskroom/") {
        return InstallMethod::package(PackageManager::HomebrewCask);
    }
    if let Some(manager) = probe.linux_package {
        return InstallMethod::package(manager);
    }
    match probe.os {
        "macos" => detect_macos(exe, probe),
        _ => detect_managed(exe, probe),
    }
}

fn detect_macos(exe: &Path, probe: &InstallProbe) -> InstallMethod {
    let Some(bundle) = app_bundle_of(exe) else {
        return InstallMethod::Unknown;
    };
    if exe.to_string_lossy().contains("/AppTranslocation/") {
        return InstallMethod::DownloadOnly {
            reason: "macOS is running this copy from a translocated quarantine folder. Move Somewhere.app to Applications and open it again.".into(),
        };
    }
    if probe.brew_cask && bundle.starts_with("/Applications") {
        return InstallMethod::package(PackageManager::HomebrewCask);
    }
    if !probe.writable {
        return InstallMethod::DownloadOnly {
            reason: format!(
                "This user can't write to {}.",
                bundle.parent().unwrap_or(&bundle).display()
            ),
        };
    }
    InstallMethod::Direct { root: bundle }
}

fn detect_managed(exe: &Path, probe: &InstallProbe) -> InstallMethod {
    let Some(root) = managed_root(exe) else {
        return InstallMethod::Unknown;
    };
    if !probe.receipt {
        return InstallMethod::Unknown;
    }
    if !probe.writable {
        return InstallMethod::DownloadOnly {
            reason: format!("This user can't write to {}.", root.display()),
        };
    }
    InstallMethod::Direct { root }
}

/// `<root>` for an executable at `<root>/versions/<v>/<exe>`.
#[must_use]
pub(crate) fn managed_root(exe: &Path) -> Option<PathBuf> {
    let version_dir = exe.parent()?;
    let versions = version_dir.parent()?;
    (versions.file_name()? == "versions").then(|| versions.parent().map(Path::to_path_buf))?
}

/// The `Somewhere.app` bundle containing `exe` (`…/Somewhere.app/Contents/MacOS/<exe>`).
#[must_use]
pub(crate) fn app_bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// The directory a self-update writes into: beside the bundle, or the managed root.
fn self_update_dir(exe: &Path, os: &str) -> Option<PathBuf> {
    if os == "macos" {
        app_bundle_of(exe).and_then(|b| b.parent().map(Path::to_path_buf))
    } else {
        managed_root(exe)
    }
}

/// A Cargo `target/` directory, or an executable inside a Git checkout.
fn in_source_checkout(exe: &Path) -> bool {
    exe.components()
        .any(|c| matches!(c, Component::Normal(n) if n == "target"))
        || exe
            .ancestors()
            .skip(1)
            .take(6)
            .any(|dir| dir.join(".git").exists() && dir.join("Cargo.toml").exists())
}

/// Whether this user can create a file in `dir` (probed with a `create_new` file).
fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".somewhere-write-probe-{}", std::process::id()));
    match crate::updater::fsops::create_private(&probe) {
        Ok(file) => {
            drop(file);
            drop(std::fs::remove_file(&probe));
            true
        }
        Err(_) => false,
    }
}

/// Which Linux package database lists `exe`, read from the databases' files (no process).
fn linux_package_owner(exe: &Path) -> Option<PackageManager> {
    let system = ["/usr/", "/opt/", "/bin/", "/sbin/"];
    let text = exe.to_string_lossy();
    if !system.iter().any(|p| text.starts_with(p)) {
        return None;
    }
    let listed = |path: &Path| {
        std::fs::read_to_string(path)
            .ok()
            .is_some_and(|list| list.lines().any(|l| Path::new(l.trim()) == exe))
    };
    for name in PACKAGE_NAMES {
        if listed(&Path::new("/var/lib/dpkg/info").join(format!("{name}.list"))) {
            return Some(PackageManager::Deb);
        }
    }
    if let Ok(entries) = std::fs::read_dir("/var/lib/pacman/local") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if PACKAGE_NAMES
                .iter()
                .any(|p| name.starts_with(&format!("{p}-")))
                && std::fs::read_to_string(entry.path().join("files"))
                    .ok()
                    .is_some_and(|f| f.lines().any(|l| text.ends_with(l.trim())))
            {
                return Some(PackageManager::Pacman);
            }
        }
    }
    // RPM keeps a binary database; a system path on an RPM host without dpkg is RPM-owned.
    (Path::new("/var/lib/rpm").is_dir() && !Path::new("/var/lib/dpkg").is_dir())
        .then_some(PackageManager::Rpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(exe: &str, os: &'static str) -> InstallProbe {
        InstallProbe {
            exe: Some(PathBuf::from(exe)),
            os,
            writable: true,
            receipt: true,
            ..InstallProbe::default()
        }
    }

    fn driver(p: &InstallProbe) -> &'static str {
        detect(p).update_driver()
    }

    #[test]
    fn macos_bundles_translocation_and_writability() {
        let app = "/Applications/Somewhere.app/Contents/MacOS/somewhere-desktop";
        assert_eq!(
            detect(&probe(app, "macos")),
            InstallMethod::Direct {
                root: PathBuf::from("/Applications/Somewhere.app")
            }
        );
        let translocated = "/private/var/folders/xx/T/AppTranslocation/ABCD/d/Somewhere.app/Contents/MacOS/somewhere-desktop";
        assert!(matches!(
            detect(&probe(translocated, "macos")),
            InstallMethod::DownloadOnly { reason } if reason.contains("translocated")
        ));
        let mut locked = probe(app, "macos");
        locked.writable = false;
        assert_eq!(driver(&locked), "download-only");
        // A bare binary outside any bundle is unknown on macOS.
        assert_eq!(
            driver(&probe("/usr/local/bin/somewhere-desktop", "macos")),
            "unknown"
        );
    }

    #[test]
    fn homebrew_cask_and_formula_show_their_upgrade_command() {
        let mut cask = probe(
            "/Applications/Somewhere.app/Contents/MacOS/somewhere-desktop",
            "macos",
        );
        cask.brew_cask = true;
        assert_eq!(
            detect(&cask),
            InstallMethod::Package {
                manager: PackageManager::HomebrewCask,
                upgrade_command: "brew upgrade --cask somewhere".into()
            }
        );
        let formula = probe(
            "/opt/homebrew/Cellar/somewhere/0.2.0/bin/somewhere-desktop",
            "macos",
        );
        assert!(matches!(
            detect(&formula),
            InstallMethod::Package { manager: PackageManager::HomebrewFormula, upgrade_command } if upgrade_command == "brew upgrade somewhere"
        ));
        let linuxbrew = probe("/home/linuxbrew/.linuxbrew/bin/somewhere-desktop", "linux");
        assert_eq!(driver(&linuxbrew), "brew");
        let caskroom = probe(
            "/opt/homebrew/Caskroom/somewhere/0.2.0/Somewhere.app/Contents/MacOS/somewhere-desktop",
            "macos",
        );
        assert_eq!(driver(&caskroom), "brew");
    }

    #[test]
    fn linux_packages_never_self_update() {
        assert_eq!(
            driver(&probe(
                "/nix/store/abc-somewhere/bin/somewhere-desktop",
                "linux"
            )),
            "nix"
        );
        let mut flatpak = probe("/app/bin/somewhere-desktop", "linux");
        flatpak.flatpak = true;
        assert_eq!(driver(&flatpak), "flatpak");
        for (manager, driver_name) in [
            (PackageManager::Deb, "deb"),
            (PackageManager::Rpm, "rpm"),
            (PackageManager::Pacman, "pacman"),
        ] {
            let mut p = probe("/usr/bin/somewhere-desktop", "linux");
            p.linux_package = Some(manager);
            let method = detect(&p);
            assert_eq!(method.update_driver(), driver_name);
            assert!(!method.can_self_update());
            assert!(
                matches!(method, InstallMethod::Package { upgrade_command, .. } if !upgrade_command.is_empty())
            );
        }
    }

    #[test]
    fn source_builds_and_cargo_targets() {
        assert_eq!(
            driver(&probe("/repo/target/release/somewhere-desktop", "linux")),
            "source"
        );
        let mut debug = probe("/opt/somewhere/versions/0.3.0/somewhere-desktop", "linux");
        debug.debug_build = true;
        assert_eq!(driver(&debug), "source");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        drop(crate::updater::fsops::create_private(&dir.path().join("Cargo.toml")).unwrap());
        let exe = dir.path().join("out/somewhere-desktop");
        assert_eq!(driver(&probe(&exe.to_string_lossy(), "linux")), "source");
    }

    #[test]
    fn managed_versions_layout_needs_a_receipt_and_write_access() {
        let exe =
            "/home/me/.local/share/somewhere-desktop/versions/0.3.0-abcdef012345/somewhere-desktop";
        assert_eq!(
            detect(&probe(exe, "linux")),
            InstallMethod::Direct {
                root: PathBuf::from("/home/me/.local/share/somewhere-desktop")
            }
        );
        let mut no_receipt = probe(exe, "linux");
        no_receipt.receipt = false;
        assert_eq!(driver(&no_receipt), "unknown");
        let mut locked = probe(exe, "linux");
        locked.writable = false;
        assert_eq!(driver(&locked), "download-only");
        // The managed rule is OS-neutral: Windows uses the same `versions/` layout.
        assert_eq!(
            managed_root(Path::new(
                "/c/Somewhere/versions/0.3.0/somewhere-desktop.exe"
            )),
            Some(PathBuf::from("/c/Somewhere"))
        );
    }

    /// `scripts/install-linux.sh --binary` lays out an install that detects as `Direct`
    /// through the `~/.local/bin` link, and a second install keeps it `Direct`.
    #[test]
    #[cfg(target_os = "linux")]
    fn install_linux_script_layout_is_detected_as_direct() {
        let _gate = crate::updater::fsops::spawn_gate::spawning();
        let home = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install-linux.sh");
        let install = |bytes: &[u8], version: &str| {
            let bin = home.path().join("built");
            drop(crate::updater::fsops::remove_any(&bin));
            crate::updater::fsops::write_atomic(&bin, bytes).unwrap();
            let args = [
                script.display().to_string(),
                "--binary".into(),
                bin.display().to_string(),
                "--version".into(),
                version.into(),
                "--no-desktop-integration".into(),
            ];
            let env = [("HOME", home.path().display().to_string())];
            let out = crate::updater::verify::run_tool("bash", &args, &env).unwrap();
            assert!(out.success, "{}{}", out.stdout, out.stderr);
        };
        let detect_link = || {
            let link = home.path().join(".local/bin/somewhere-desktop");
            let exe = std::fs::canonicalize(&link).unwrap();
            detect(&InstallProbe::for_exe(Some(exe), "linux", false))
        };
        let root = std::fs::canonicalize(home.path())
            .unwrap()
            .join(".local/share/somewhere-desktop");
        use super::super::managed;
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        install(b"\x7fELFone", "0.3.0");
        assert_eq!(detect_link(), InstallMethod::Direct { root: root.clone() });
        // A release another process staged for its restart keeps its marker across a reinstall.
        let lock = managed::UpdaterLock::acquire(&root).unwrap();
        managed::write_staging(&root, "9.9.9-other", &"f".repeat(64), &lock).unwrap();
        drop(lock);
        install(b"\x7fELFtwo", "0.4.0");
        assert_eq!(detect_link(), InstallMethod::Direct { root: root.clone() });
        assert_eq!(
            managed::staging(&root).map(|s| s.version_dir).as_deref(),
            Some("9.9.9-other")
        );
        managed::clear_staging(&root, &managed::UpdaterLock::acquire(&root).unwrap());
        install(b"\x7fELFthree", "0.5.0");
        assert_eq!(
            managed::staging(&root),
            None,
            "the installer's own marker is dropped"
        );
        // Owner-only receipt, version list and version directories; the layout validates.
        assert_eq!(managed::validate_layout(&root), Ok(()));
        for file in ["install.json", "managed-versions.json", ".updater.lock"] {
            assert_eq!(mode(&root.join(file)), 0o600, "{file}");
        }
        let names = managed::managed_versions(&root);
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(names.iter().all(|n| {
            let dir = root.join("versions").join(n);
            mode(&dir) == 0o700 && dir.join("somewhere-desktop").is_file()
        }));
        // A tampered receipt drops the install back to Unknown.
        crate::updater::fsops::write_atomic(&root.join("install.json"), b"{}").unwrap();
        assert_eq!(detect_link(), InstallMethod::Unknown);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn install_linux_script_requires_flock_and_refuses_symlinked_version_dirs() {
        use std::os::unix::fs::PermissionsExt as _;
        let _gate = crate::updater::fsops::spawn_gate::spawning();
        let home = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install-linux.sh");
        let bin = home.path().join("built");
        let bytes = b"\x7fELFguard";
        crate::updater::fsops::write_atomic(&bin, bytes).unwrap();
        let sha = crate::updater::download::tests::sha(bytes);
        let root = home.path().join(".local/share/somewhere-desktop");

        // 1. Without `flock` on PATH, installation refuses before creating the layout.
        let no_flock_bin = home.path().join("no-flock-bin");
        std::fs::create_dir(&no_flock_bin).unwrap();
        for tool in ["dirname", "basename", "sed", "tr"] {
            for dir in ["/usr/bin", "/bin"] {
                let src = Path::new(dir).join(tool);
                if src.is_file() {
                    std::os::unix::fs::symlink(&src, no_flock_bin.join(tool)).unwrap();
                    break;
                }
            }
        }
        let args = [
            script.display().to_string(),
            "--binary".into(),
            bin.display().to_string(),
            "--version".into(),
            "0.9.0".into(),
            "--no-desktop-integration".into(),
        ];
        let env_no_flock = [
            ("HOME", home.path().display().to_string()),
            ("PATH", no_flock_bin.display().to_string()),
        ];
        let out = crate::updater::verify::run_tool("/bin/bash", &args, &env_no_flock).unwrap();
        assert!(!out.success, "missing flock must refuse the install");
        assert!(out.stderr.contains("flock"), "{}", out.stderr);
        assert!(
            !root.exists(),
            "layout must not be created when flock is missing"
        );

        // 2. A symlinked version directory is refused without changing its external target's mode.
        let external = home.path().join("external-target");
        std::fs::create_dir(&external).unwrap();
        std::fs::set_permissions(&external, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::updater::fsops::write_atomic(&external.join("somewhere-desktop"), bytes).unwrap();
        let versions = root.join("versions");
        std::fs::create_dir_all(&versions).unwrap();
        let name = format!("0.9.0-{}", &sha[..12]);
        std::os::unix::fs::symlink(&external, versions.join(&name)).unwrap();

        let env = [("HOME", home.path().display().to_string())];
        let out = crate::updater::verify::run_tool("bash", &args, &env).unwrap();
        assert!(!out.success, "symlinked version dir must be refused");
        assert!(out.stderr.contains("symlink"), "{}", out.stderr);
        let ext_mode = std::fs::metadata(&external).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            ext_mode, 0o755,
            "external symlink target's permissions must not be changed"
        );

        // 3. A failed flock timeout must not create `versions/` or widen a private `0700` root.
        let home2 = tempfile::tempdir().unwrap();
        let root2 = home2.path().join(".local/share/somewhere-desktop");
        std::fs::create_dir_all(&root2).unwrap();
        std::fs::set_permissions(&root2, std::fs::Permissions::from_mode(0o700)).unwrap();
        let held = super::super::managed::UpdaterLock::acquire(&root2).unwrap();
        let env_locked = [
            ("HOME", home2.path().display().to_string()),
            ("SW_INSTALL_LOCK_WAIT", "0".into()),
        ];
        let out = crate::updater::verify::run_tool("bash", &args, &env_locked).unwrap();
        assert!(!out.success, "held lock must refuse the install");
        assert!(
            !root2.join("versions").exists(),
            "failed lock must not create versions/"
        );
        assert_eq!(
            std::fs::metadata(&root2).unwrap().permissions().mode() & 0o777,
            0o700,
            "failed lock must not widen a private root directory"
        );
        drop(held);
    }

    #[test]
    fn unknown_without_an_executable_or_a_recognised_layout() {
        assert_eq!(detect(&InstallProbe::default()), InstallMethod::Unknown);
        assert_eq!(
            driver(&probe("/home/me/bin/somewhere-desktop", "linux")),
            "unknown"
        );
        assert_eq!(InstallMethod::Unknown.label(), "Unknown");
    }

    #[test]
    fn writable_probe_and_current_detection_run() {
        let dir = tempfile::tempdir().unwrap();
        assert!(dir_writable(dir.path()));
        assert!(!dir_writable(&dir.path().join("missing")));
        // Tests run a debug build from `target/`: always source.
        assert_eq!(InstallMethod::current(), InstallMethod::Source);
    }
}

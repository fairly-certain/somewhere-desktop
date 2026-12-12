//! Platform capability matrix, socket/store discovery, and explicit OS-difference registry.
//!
//! Inspired by `anomalyco/hex`'s `platform::Capabilities` + `platform::DIFFERENCES`
//! contract: shared UI panes never scatter ad-hoc `#[cfg(target_os = ...)]` branches.
//! Every behavioural difference across macOS, Linux, and Windows is declared here
//! with an explicit reason and covered by `parity_tests`.

use std::path::PathBuf;

/// Desktop operating systems targeted by `somewhere-desktop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HostOs {
    MacOs,
    Linux,
    Windows,
}

impl HostOs {
    /// Returns the OS compiled into this binary.
    #[must_use]
    pub(crate) const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            Self::Linux
        }
    }

    /// Human-readable display label for status and diagnostics views.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }

    /// Expected default daemon transport endpoint description.
    /// Connects to `sw-api.sock` until Stage 5 renames the daemon socket to `sw-api.sock`.
    #[must_use]
    pub(crate) const fn default_socket_hint(self) -> &'static str {
        match self {
            Self::MacOs | Self::Linux => "~/.local/state/somewhere/sw-api.sock",
            Self::Windows => r"\\.\pipe\sw-api (or remote tailnet daemon)",
        }
    }
}

/// Resolves the live daemon socket path for interactive sessions.
///
/// Order: `SOMEWHERE_SOCKET` -> `~/.local/state/somewhere/sw-api.sock`.
#[must_use]
pub(crate) fn resolve_socket_path() -> String {
    if let Ok(val) = std::env::var("SOMEWHERE_SOCKET") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(home) = home {
        let state_root = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("state"));
        return state_root
            .join("somewhere")
            .join("sw-api.sock")
            .to_string_lossy()
            .into_owned();
    }
    HostOs::current().default_socket_hint().to_owned()
}

/// Resolves the SQLite View/Intent cache path used by `sw-client-core`.
#[must_use]
pub(crate) fn resolve_store_path() -> PathBuf {
    if let Ok(val) = std::env::var("SOMEWHERE_DESKTOP_STORE") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let state_root = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| h.join(".local").join("state"))
        })
        .unwrap_or_else(std::env::temp_dir);
    state_root.join("somewhere").join("desktop-core.db")
}

/// Resolves the local desktop preferences file (`desktop-prefs.json`) beside the store path.
#[must_use]
pub(crate) fn resolve_prefs_path() -> PathBuf {
    let store = resolve_store_path();
    store
        .parent()
        .map(|p| p.join("desktop-prefs.json"))
        .unwrap_or_else(|| PathBuf::from("desktop-prefs.json"))
}

/// Feature gates derived from the host OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub(crate) os: HostOs,
    /// Native menu-bar / system-tray host integration planned for this OS.
    pub(crate) status_tray: bool,
    /// Local hypervisor control (`apple` on macOS, `firecracker` on Linux).
    pub(crate) local_hypervisor: bool,
    /// Local work-VPN helper integration (`SMAppService` on macOS, `systemd` on Linux).
    pub(crate) local_vpn_helper: bool,
    /// Embedded `plugged-in-core` native KVM / device-fabric support (macOS & Linux Wayland).
    pub(crate) plugged_in: bool,
    /// Native daemon supervision via OS service manager.
    pub(crate) service_manager: &'static str,
}

impl Capabilities {
    /// Returns the declared capabilities for `os`.
    #[must_use]
    pub(crate) const fn for_os(os: HostOs) -> Self {
        match os {
            HostOs::MacOs => Self {
                os,
                status_tray: true,
                local_hypervisor: true,
                local_vpn_helper: true,
                plugged_in: true,
                service_manager: "launchd (SMAppService)",
            },
            HostOs::Linux => Self {
                os,
                status_tray: true,
                local_hypervisor: true,
                local_vpn_helper: true,
                plugged_in: true,
                service_manager: "systemd --user",
            },
            HostOs::Windows => Self {
                os,
                status_tray: true,
                local_hypervisor: false,
                local_vpn_helper: false,
                plugged_in: false,
                service_manager: "remote daemon / WSL2 bridge",
            },
        }
    }
}

/// One documented divergence between desktop operating systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlatformDifference {
    pub(crate) id: &'static str,
    pub(crate) os: HostOs,
    pub(crate) summary: &'static str,
    pub(crate) reason: &'static str,
}

/// Exhaustive registry of intentional OS differences.
pub(crate) const DIFFERENCES: &[PlatformDifference] = &[
    PlatformDifference {
        id: "windows-remote-compute",
        os: HostOs::Windows,
        summary: "Local hypervisor pane defers to remote enrolled daemons and cloud providers",
        reason: "Local VM providers target Apple Virtualization (macOS) and Firecracker/KVM (Linux); Windows drives remote daemons, Docker, or cloud sandboxes.",
    },
    PlatformDifference {
        id: "windows-vpn-helper",
        os: HostOs::Windows,
        summary: "Local split-tunnel VPN helper controls are hidden on Windows",
        reason: "Native work-VPN helper currently supports macOS launchd and Linux systemd.",
    },
    PlatformDifference {
        id: "socket-transport",
        os: HostOs::Windows,
        summary: "Windows connects via named pipe or authenticated remote tailnet endpoint",
        reason: "Unix domain socket path ~/.local/state/somewhere/sw-api.sock is POSIX-specific.",
    },
    PlatformDifference {
        id: "windows-plugged-in",
        os: HostOs::Windows,
        summary: "Embedded Plugged-In native KVM controls show an OS notice on Windows",
        reason: "Native input capture/injection currently supports macOS CGEventTap and Linux Wayland/uinput.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_every_disabled_capability_has_a_documented_difference() {
        for os in [HostOs::MacOs, HostOs::Linux, HostOs::Windows] {
            let caps = Capabilities::for_os(os);
            if !caps.local_hypervisor {
                assert!(
                    DIFFERENCES
                        .iter()
                        .any(|d| d.os == os && d.id == "windows-remote-compute"),
                    "missing difference entry for local_hypervisor on {os:?}"
                );
            }
            if !caps.local_vpn_helper {
                assert!(
                    DIFFERENCES
                        .iter()
                        .any(|d| d.os == os && d.id == "windows-vpn-helper"),
                    "missing difference entry for local_vpn_helper on {os:?}"
                );
            }
            if !caps.plugged_in {
                assert!(
                    DIFFERENCES
                        .iter()
                        .any(|d| d.os == os && d.id == "windows-plugged-in"),
                    "missing difference entry for plugged_in on {os:?}"
                );
            }
            assert!(!caps.service_manager.is_empty());
        }
    }

    #[test]
    fn parity_differences_have_unique_ids_and_non_empty_reasons() {
        let mut seen = std::collections::HashSet::new();
        for diff in DIFFERENCES {
            assert!(seen.insert(diff.id), "duplicate difference id: {}", diff.id);
            assert!(!diff.summary.trim().is_empty());
            assert!(!diff.reason.trim().is_empty());
        }
    }
}

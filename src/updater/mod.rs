//! The desktop self-updater, after anomalyco/hex's updater, under `#![forbid(unsafe_code)]`.
//!
//! - [`install`]: how this desktop was installed (`Direct`, `DownloadOnly`, `Package`,
//!   `Source`, `Unknown`) and the `update_driver` it registers.
//! - [`download`]: a capped, HTTPS-only, streaming downloader for catalogue releases.
//! - [`verify`]: SHA-256, Linux Ed25519 release signatures, macOS Developer ID and Windows
//!   Authenticode.
//! - [`stage`] (+ [`linux`], [`macos`], [`windows`]): staging, atomic apply with a detached
//!   relaunch helper, and startup cleanup.
//!
//! This module holds the two state machines the UI renders: [`SelfUpdatePhase`] for the
//! desktop's own download → verify → stage → apply flow, and [`CoupledUpdatePhase`] for
//! "Update Host & Desktop" (`host.upgrade.v1`, wait for `swd` to come back on the new
//! release, then stage the matching desktop and offer a restart).
//!
//! The UI reserves the coupled flow ([`SelfUpdater::begin_coupled`] → `Starting`) before it
//! sends anything, so a second submit and a standalone desktop stage are refused while it
//! runs ([`SelfUpdater::is_update_busy`]). Every worker event carries the `request_id` it
//! was started with; [`SelfUpdater::coupled_event`] drops events from a superseded request.

#![expect(
    dead_code,
    reason = "wired into the backend worker in the next Phase 3 commit"
)]

pub(crate) mod download;
pub(crate) mod fsops;
pub(crate) mod install;
pub(crate) mod linux;
pub(crate) mod macos;
pub(crate) mod managed;
pub(crate) mod stage;
pub(crate) mod verify;
pub(crate) mod windows;
pub(crate) mod zipcheck;

pub(crate) use install::InstallMethod;
pub(crate) use stage::StagedRelease;

/// The desktop's own update flow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum SelfUpdatePhase {
    #[default]
    Idle,
    Downloading {
        version: String,
        bytes_done: u64,
        bytes_total: Option<u64>,
    },
    Verifying {
        version: String,
    },
    Staged {
        version: String,
        staged_path: std::path::PathBuf,
    },
    Applying {
        version: String,
    },
    Failed {
        version: String,
        error: String,
    },
}

impl SelfUpdatePhase {
    /// True while a download, verification or apply is running.
    #[must_use]
    pub(crate) const fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Downloading { .. } | Self::Verifying { .. } | Self::Applying { .. }
        )
    }

    /// The release waiting for a restart.
    #[must_use]
    pub(crate) fn staged_version(&self) -> Option<&str> {
        match self {
            Self::Staged { version, .. } => Some(version),
            _ => None,
        }
    }

    /// A short status line for the Updates panel.
    #[must_use]
    pub(crate) fn status_line(&self) -> Option<String> {
        Some(match self {
            Self::Idle => return None,
            Self::Downloading {
                version,
                bytes_done,
                bytes_total,
            } => match bytes_total {
                Some(total) if *total > 0 => format!(
                    "Downloading {version}: {}% of {}",
                    bytes_done.saturating_mul(100) / total,
                    crate::format::format_bytes(*total)
                ),
                _ => format!(
                    "Downloading {version}: {}",
                    crate::format::format_bytes(*bytes_done)
                ),
            },
            Self::Verifying { version } => format!("Verifying {version}…"),
            Self::Staged { version, .. } => format!("{version} is ready. Restart to update."),
            Self::Applying { version } => format!("Restarting into {version}…"),
            Self::Failed { version, error } => format!("Updating to {version} failed: {error}"),
        })
    }
}

/// The coupled "Update Host & Desktop" flow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum CoupledUpdatePhase {
    #[default]
    Idle,
    /// Reserved by the UI; the worker has not yet admitted `host.upgrade.v1`.
    Starting {
        request_id: u64,
        target_version: String,
    },
    UpgradingHost {
        target_version: String,
        op_id: String,
    },
    WaitingForHostReload {
        host_version: String,
    },
    StagingDesktop {
        desktop_version: String,
    },
    ReadyToRestart {
        desktop_version: String,
    },
    Failed {
        error: String,
    },
}

/// What moves the coupled flow forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoupledEvent {
    /// `host.upgrade.v1` was admitted as `op_id`.
    HostSubmitted {
        target_version: String,
        op_id: String,
    },
    /// The host upgrade Operation settled.
    HostSettled {
        succeeded: bool,
        error: Option<String>,
    },
    /// The live `updates` View reports the target host release (and pinned digest);
    /// `desktop_version` is the desktop release that confirmed row offers this client, if any.
    HostReloaded {
        desktop_version: Option<String>,
    },
    DesktopStaged,
    DesktopFailed(String),
    /// Give up waiting or cancel the flow.
    Abort(String),
    Reset,
}

impl CoupledUpdatePhase {
    /// True while the flow is running (a second start is refused).
    #[must_use]
    pub(crate) const fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Starting { .. }
                | Self::UpgradingHost { .. }
                | Self::WaitingForHostReload { .. }
                | Self::StagingDesktop { .. }
        )
    }

    /// The next phase after `event`; an event that does not apply leaves the phase unchanged.
    #[must_use]
    pub(crate) fn advance(&self, event: CoupledEvent) -> Self {
        use CoupledEvent as E;
        match (self, event) {
            (_, E::Reset) => Self::Idle,
            (
                Self::Starting { .. },
                E::HostSubmitted {
                    target_version,
                    op_id,
                },
            ) => Self::UpgradingHost {
                target_version,
                op_id,
            },
            (
                Self::UpgradingHost { target_version, .. },
                E::HostSettled {
                    succeeded: true, ..
                },
            ) => Self::WaitingForHostReload {
                host_version: target_version.clone(),
            },
            (
                Self::UpgradingHost { target_version, .. },
                E::HostSettled {
                    succeeded: false,
                    error,
                },
            ) => Self::Failed {
                error: error
                    .unwrap_or_else(|| format!("The host upgrade to {target_version} failed.")),
            },
            (
                Self::WaitingForHostReload { .. },
                E::HostReloaded {
                    desktop_version: Some(v),
                },
            ) => Self::StagingDesktop { desktop_version: v },
            (
                Self::WaitingForHostReload { .. },
                E::HostReloaded {
                    desktop_version: None,
                },
            ) => Self::Idle,
            (Self::StagingDesktop { desktop_version }, E::DesktopStaged) => Self::ReadyToRestart {
                desktop_version: desktop_version.clone(),
            },
            (Self::StagingDesktop { .. }, E::DesktopFailed(error)) => Self::Failed { error },
            (s, E::Abort(error)) if s.is_active() => Self::Failed { error },
            (s, _) => s.clone(),
        }
    }

    /// A short status line for the Updates panel.
    #[must_use]
    pub(crate) fn status_line(&self) -> Option<String> {
        Some(match self {
            Self::Idle => return None,
            Self::Starting { target_version, .. } => {
                format!("Asking the host to update to {target_version}…")
            }
            Self::UpgradingHost { target_version, .. } => {
                format!("Updating the host to {target_version}…")
            }
            Self::WaitingForHostReload { host_version } => {
                format!("Waiting for swd to restart on {host_version}…")
            }
            Self::StagingDesktop { desktop_version } => {
                format!("Host updated. Staging Somewhere Desktop {desktop_version}…")
            }
            Self::ReadyToRestart { desktop_version } => {
                format!(
                    "Host and desktop are ready. Restart to finish updating to {desktop_version}."
                )
            }
            Self::Failed { error } => format!("Update Host & Desktop stopped: {error}"),
        })
    }
}

/// The self-updater's view state, held in [`crate::updates::UpdatesState`].
#[derive(Debug, Clone, Default)]
pub(crate) struct SelfUpdater {
    pub(crate) install: InstallMethod,
    pub(crate) phase: SelfUpdatePhase,
    pub(crate) coupled: CoupledUpdatePhase,
    /// The verified release `RestartToApplyDesktopUpdate` swaps in.
    pub(crate) staged: Option<StagedRelease>,
    /// The `request_id` of the newest coupled flow; events from older ones are dropped.
    pub(crate) coupled_request: u64,
}

impl SelfUpdater {
    /// True while a desktop download/verify/apply or a coupled host flow runs: one update at
    /// a time.
    #[must_use]
    pub(crate) const fn is_update_busy(&self) -> bool {
        self.phase.is_busy() || self.coupled.is_active()
    }

    /// Reserves the coupled flow for `target_version` before anything is sent. Returns the
    /// new `request_id`, or why another update blocks it.
    pub(crate) fn begin_coupled(&mut self, target_version: &str) -> Result<u64, String> {
        if self.is_update_busy() {
            return Err("Another update is already running. Wait for it to finish.".into());
        }
        self.coupled_request += 1;
        self.coupled = CoupledUpdatePhase::Starting {
            request_id: self.coupled_request,
            target_version: target_version.to_owned(),
        };
        Ok(self.coupled_request)
    }

    /// Applies a worker event for `request_id`; `false` (and no change) for a stale request.
    pub(crate) fn coupled_event(&mut self, request_id: u64, event: CoupledEvent) -> bool {
        if request_id != self.coupled_request {
            return false;
        }
        self.coupled = self.coupled.advance(event);
        true
    }

    /// True when a staged release is ready for a restart.
    #[must_use]
    pub(crate) fn restart_ready(&self) -> bool {
        self.staged.is_some() && matches!(self.phase, SelfUpdatePhase::Staged { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submitted() -> CoupledEvent {
        CoupledEvent::HostSubmitted {
            target_version: "0.45.0".into(),
            op_id: "op_1".into(),
        }
    }

    fn starting() -> CoupledUpdatePhase {
        CoupledUpdatePhase::Starting {
            request_id: 1,
            target_version: "0.45.0".into(),
        }
    }

    #[test]
    fn coupled_happy_path_reaches_ready_to_restart() {
        assert!(starting().is_active());
        assert_eq!(
            CoupledUpdatePhase::Idle.advance(submitted()),
            CoupledUpdatePhase::Idle
        );
        let p = starting().advance(submitted());
        assert_eq!(
            p,
            CoupledUpdatePhase::UpgradingHost {
                target_version: "0.45.0".into(),
                op_id: "op_1".into()
            }
        );
        assert!(p.is_active());
        let p = p.advance(CoupledEvent::HostSettled {
            succeeded: true,
            error: None,
        });
        assert_eq!(
            p,
            CoupledUpdatePhase::WaitingForHostReload {
                host_version: "0.45.0".into()
            }
        );
        let p = p.advance(CoupledEvent::HostReloaded {
            desktop_version: Some("0.3.0".into()),
        });
        assert_eq!(
            p,
            CoupledUpdatePhase::StagingDesktop {
                desktop_version: "0.3.0".into()
            }
        );
        let p = p.advance(CoupledEvent::DesktopStaged);
        assert_eq!(
            p,
            CoupledUpdatePhase::ReadyToRestart {
                desktop_version: "0.3.0".into()
            }
        );
        assert!(!p.is_active());
        assert!(p.status_line().is_some_and(|s| s.contains("Restart")));
    }

    #[test]
    fn coupled_failures_aborts_and_ignored_events() {
        let up = starting().advance(submitted());
        assert_eq!(
            up.advance(CoupledEvent::HostSettled {
                succeeded: false,
                error: None
            }),
            CoupledUpdatePhase::Failed {
                error: "The host upgrade to 0.45.0 failed.".into()
            }
        );
        assert_eq!(
            up.advance(CoupledEvent::Abort("timed out".into())),
            CoupledUpdatePhase::Failed {
                error: "timed out".into()
            }
        );
        // Events out of order leave the phase alone.
        assert_eq!(up.advance(CoupledEvent::DesktopStaged), up);
        assert_eq!(
            CoupledUpdatePhase::Idle.advance(CoupledEvent::DesktopStaged),
            CoupledUpdatePhase::Idle
        );
        assert_eq!(
            CoupledUpdatePhase::Idle.advance(CoupledEvent::Abort("x".into())),
            CoupledUpdatePhase::Idle
        );
        // A second submit while running is ignored, and only a reserved flow admits one.
        assert_eq!(up.advance(submitted()), up);
        let failed = CoupledUpdatePhase::Failed { error: "x".into() };
        assert_eq!(failed.advance(submitted()), failed);
        // A refused or failed submission fails the reserved flow directly.
        assert_eq!(
            starting().advance(CoupledEvent::Abort("refused".into())),
            CoupledUpdatePhase::Failed {
                error: "refused".into()
            }
        );
        // A host update with no matching desktop release finishes quietly.
        let waiting = CoupledUpdatePhase::WaitingForHostReload {
            host_version: "0.45.0".into(),
        };
        assert_eq!(
            waiting.advance(CoupledEvent::HostReloaded {
                desktop_version: None
            }),
            CoupledUpdatePhase::Idle
        );
        let staging = CoupledUpdatePhase::StagingDesktop {
            desktop_version: "0.3.0".into(),
        };
        assert_eq!(
            staging.advance(CoupledEvent::DesktopFailed("bad sig".into())),
            CoupledUpdatePhase::Failed {
                error: "bad sig".into()
            }
        );
        assert_eq!(
            staging.advance(CoupledEvent::Reset),
            CoupledUpdatePhase::Idle
        );
    }

    #[test]
    fn begin_coupled_reserves_one_update_and_drops_stale_events() {
        let mut u = SelfUpdater::default();
        let first = u.begin_coupled("0.45.0").unwrap();
        assert!(u.is_update_busy());
        assert!(
            matches!(u.coupled, CoupledUpdatePhase::Starting { request_id, .. } if request_id == first)
        );
        // A duplicate coupled submit is refused while the first is reserved or running.
        assert!(u.begin_coupled("0.45.0").is_err());
        assert!(u.coupled_event(first, submitted()));
        assert!(u.begin_coupled("0.46.0").is_err());

        // The first request fails; a retry supersedes it.
        assert!(u.coupled_event(first, CoupledEvent::Abort("timed out".into())));
        assert!(!u.is_update_busy());
        let second = u.begin_coupled("0.45.0").unwrap();
        assert!(second > first);
        // A late event from the superseded request changes nothing.
        let before = u.coupled.clone();
        assert!(!u.coupled_event(
            first,
            CoupledEvent::HostSettled {
                succeeded: true,
                error: None
            }
        ));
        assert!(!u.coupled_event(first, CoupledEvent::Abort("stale".into())));
        assert_eq!(u.coupled, before);
        assert!(u.coupled_event(second, submitted()));

        // A desktop download in flight blocks a coupled start too.
        let mut busy = SelfUpdater {
            phase: SelfUpdatePhase::Verifying {
                version: "0.3.0".into(),
            },
            ..SelfUpdater::default()
        };
        assert!(busy.is_update_busy() && busy.begin_coupled("0.45.0").is_err());
    }

    #[test]
    fn self_update_phase_lines() {
        let dl = SelfUpdatePhase::Downloading {
            version: "0.3.0".into(),
            bytes_done: 50,
            bytes_total: Some(200),
        };
        assert!(dl.is_busy());
        assert!(dl.status_line().is_some_and(|s| s.contains("25%")));
        let staged = SelfUpdatePhase::Staged {
            version: "0.3.0".into(),
            staged_path: "/x".into(),
        };
        assert_eq!(staged.staged_version(), Some("0.3.0"));
        assert!(!staged.is_busy());
        assert_eq!(SelfUpdatePhase::Idle.status_line(), None);
        assert!(!SelfUpdater::default().restart_ready());
    }
}

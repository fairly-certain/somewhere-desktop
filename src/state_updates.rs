//! `AppState` helpers the Updates & Fleet panel and the sidebar update control call: they
//! send [`UpdateCommand`]s to the worker (or, in a preview fixture with no daemon, record a
//! fixture Operation so the flow stays visible without touching anything).

use crate::backend::{BackendCommand, UpdateCommand};
use crate::model::{MAX_OPERATIONS, OperationItem};
use crate::state::{AppState, ConfirmAction};
use crate::updater::{CoupledEvent, SelfUpdatePhase};

impl UpdateCommand {
    /// The capability this command submits, when it submits one.
    #[must_use]
    pub(crate) fn capability(&self) -> Option<&'static str> {
        Some(match self {
            Self::SubmitHostUpgrade { .. } | Self::StartCoupledHostAndDesktopUpdate { .. } => {
                sw_names::HOST_UPGRADE_V1
            }
            Self::SubmitFleetConverge { dry_run: true, .. } => sw_names::HOST_UPGRADE_V1,
            Self::SubmitFleetConverge { .. } => sw_names::FLEET_CONVERGE_V1,
            Self::QuarantineRelease { .. } => sw_names::RELEASE_QUARANTINE_V1,
            Self::SnoozeDecision { .. } => sw_names::UPDATES_DECISION_SNOOZE_V1,
            _ => return None,
        })
    }
}

impl AppState {
    /// Sends `cmd` to the worker. Offline is refused; a preview records a fixture Operation.
    pub(crate) fn send_update(&mut self, cmd: UpdateCommand, summary: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cached views are read-only.");
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::Update(cmd));
            self.set_toast(format!("Sending {summary}…"));
            return;
        }
        let Some(capability) = cmd.capability() else {
            self.set_toast(format!("Preview: {summary} needs a live daemon."));
            return;
        };
        let id = format!("op_fixture_{}", self.operations.len() + 1);
        if let UpdateCommand::StartCoupledHostAndDesktopUpdate { target_version, .. } = &cmd {
            self.updates.self_update.coupled =
                self.updates
                    .self_update
                    .coupled
                    .advance(CoupledEvent::HostSubmitted {
                        target_version: target_version.clone(),
                        op_id: id.clone(),
                    });
        }
        self.triggered_operations.insert(id.clone());
        self.operations.insert(
            0,
            OperationItem {
                id,
                capability: capability.to_owned(),
                state: "accepted".into(),
                terminal: false,
                cancel_requested: false,
                summary: summary.to_owned(),
                stages: vec!["accepted".into()],
                error: None,
                machine: None,
                context: None,
                owner_label: None,
                forward_port: None,
                forward_listen: None,
                open_when_ready: false,
            },
        );
        self.operations.truncate(MAX_OPERATIONS);
        self.set_toast(format!("Submitted {summary}"));
    }

    /// Downloads, verifies and stages the catalogue's desktop release.
    pub(crate) fn stage_desktop_update(&mut self) {
        let api = self.daemon_info.as_ref().map(|d| d.api_max);
        let Some(update) = self.updates.available_desktop_download(api) else {
            self.set_error("No desktop update is available for this platform.");
            return;
        };
        if self.updates.self_update.phase.is_busy() {
            return;
        }
        if self.backend.is_some() {
            self.updates.self_update.phase = SelfUpdatePhase::Downloading {
                version: update.version.clone(),
                bytes_done: 0,
                bytes_total: update.download.size,
            };
        }
        let summary = format!("Download Somewhere Desktop {}", update.version);
        self.send_update(UpdateCommand::StageDesktopUpdate(update), &summary);
    }

    /// Swaps in the staged release and restarts.
    pub(crate) fn restart_to_update(&mut self) {
        let Some(staged) = self.updates.self_update.staged.clone() else {
            self.set_error("No desktop update is staged yet.");
            return;
        };
        let summary = format!("Restart into Somewhere Desktop {}", staged.version);
        self.send_update(UpdateCommand::RestartToApplyDesktopUpdate(staged), &summary);
    }

    /// Runs a confirmed `UpgradeHost` or `ConvergeFleet` action.
    pub(crate) fn run_update_confirm(&mut self, action: &ConfirmAction) {
        let host = self.updates.snapshot.host.as_ref();
        let channel = host
            .map(|h| h.channel.as_str().to_owned())
            .filter(|c| !c.is_empty());
        let digest = host.and_then(|h| h.manifest_digest.clone());
        match action {
            ConfirmAction::UpgradeHost {
                target,
                coupled: true,
            } => self.send_update(
                UpdateCommand::StartCoupledHostAndDesktopUpdate {
                    target_version: target.clone(),
                    channel,
                    manifest_digest: digest,
                },
                &format!("Update Host & Desktop to {target}"),
            ),
            ConfirmAction::UpgradeHost {
                target,
                coupled: false,
            } => self.send_update(
                UpdateCommand::SubmitHostUpgrade {
                    target_version: target.clone(),
                    host: None,
                    channel,
                    manifest_digest: digest,
                    dry_run: false,
                },
                &format!("Host upgrade to {target}"),
            ),
            ConfirmAction::ConvergeFleet => self.submit_fleet_converge(false),
            _ => {}
        }
    }

    /// Builds the rollout from the form and sends it (`dry_run` validates without moving).
    pub(crate) fn submit_fleet_converge(&mut self, dry_run: bool) {
        match self.fleet.request(self.updates.host_update_available()) {
            Ok(request) => {
                let what = if dry_run {
                    "Fleet dry run"
                } else {
                    "Fleet convergence"
                };
                let summary = format!("{what} to {}", request.target_version);
                self.fleet.form.dry_run_pending = dry_run && self.backend.is_some();
                self.send_update(
                    UpdateCommand::SubmitFleetConverge { request, dry_run },
                    &summary,
                );
            }
            Err(err) => self.set_error(err),
        }
    }

    /// Quarantines (or with `clear`, releases) `version` from convergence.
    pub(crate) fn submit_quarantine(&mut self, version: &str, reason: &str, clear: bool) {
        let version = version.trim();
        let reason = if reason.trim().is_empty() && clear {
            "Cleared from Somewhere Desktop"
        } else {
            reason.trim()
        };
        if version.is_empty() || reason.is_empty() {
            self.set_error("Enter a version and a reason to quarantine a release.");
            return;
        }
        let what = if clear {
            "Clear quarantine of"
        } else {
            "Quarantine"
        };
        self.send_update(
            UpdateCommand::QuarantineRelease {
                version: version.to_owned(),
                reason: reason.to_owned(),
                manifest_digest: None,
                clear,
            },
            &format!("{what} {version}"),
        );
        if !clear {
            self.fleet.form.quarantine_version = rune::TextEdit::default();
            self.fleet.form.quarantine_reason = rune::TextEdit::default();
        }
    }

    /// Snoozes a pending convergence decision for `seconds`.
    pub(crate) fn submit_snooze(&mut self, operation: &str, seconds: u64) {
        self.send_update(
            UpdateCommand::SnoozeDecision {
                operation: operation.to_owned(),
                duration_seconds: seconds,
                reason: Some("Snoozed from Somewhere Desktop".into()),
            },
            &format!("Snooze {operation}"),
        );
    }
}

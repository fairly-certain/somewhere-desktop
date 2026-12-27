//! `AppState` helpers the Updates & Fleet panel and the sidebar update control call: they
//! send [`UpdateCommand`]s to the worker (or, in a preview fixture with no daemon, record a
//! fixture Operation so the flow stays visible without touching anything).

use crate::backend::{BackendCommand, UpdateCommand};
use crate::model::{MAX_OPERATIONS, OperationItem};
use crate::state::{AppState, ConfirmAction};
use crate::updater::{CoupledEvent, SelfUpdatePhase};
use crate::updates::Presence;

impl UpdateCommand {
    /// The capability this command submits, when it submits one.
    #[must_use]
    pub(crate) fn capability(&self) -> Option<&'static str> {
        Some(match self {
            Self::RegisterUpdateClient(_) => sw_names::UPDATES_CLIENT_REGISTER_V1,
            Self::SubmitHostUpgrade { .. } | Self::StartCoupledHostAndDesktopUpdate { .. } => {
                sw_names::HOST_UPGRADE_V1
            }
            Self::SubmitFleetConverge { .. } => sw_names::FLEET_CONVERGE_V1,
            Self::QuarantineRelease { .. } => sw_names::RELEASE_QUARANTINE_V1,
            Self::SnoozeDecision { .. } => sw_names::UPDATES_DECISION_SNOOZE_V1,
            _ => return None,
        })
    }
}

impl AppState {
    pub(crate) fn restart_request_waiting(&self) -> bool {
        self.decisions
            .iter()
            .any(|ask| ask.action == sw_names::UPDATES_CLIENT_REGISTER_V1)
    }

    pub(crate) fn enable_restart_notices(&mut self) {
        if !self.updates.loaded
            || self.updates.my_client_id.is_empty()
            || !matches!(
                self.updates.presence,
                Presence::Unregistered | Presence::Failed(_)
            )
            || self.restart_request_waiting()
        {
            return;
        }
        let cmd = UpdateCommand::RegisterUpdateClient(self.updates.my_client_id.clone());
        if self.send_update(cmd, "restart notice request") {
            self.updates.presence = Presence::Submitting;
        }
    }

    /// Sends `cmd` to the worker; `false` when it was not sent. Offline is refused; a preview
    /// records a fixture Operation.
    pub(crate) fn send_update(&mut self, cmd: UpdateCommand, summary: &str) -> bool {
        if !self.is_live() {
            self.set_error("Daemon is offline; cached views are read-only.");
            return false;
        }
        if let Some(backend) = &self.backend {
            if !backend.send(BackendCommand::Update(cmd)) {
                self.set_error(format!("Couldn't send {summary}: the worker has stopped."));
                return false;
            }
            self.set_toast(format!("Sending {summary}…"));
            return true;
        }
        let Some(capability) = cmd.capability() else {
            self.set_toast(format!("Preview: {summary} needs a live daemon."));
            return true;
        };
        let id = format!("op_fixture_{}", self.operations.len() + 1);
        if let UpdateCommand::StartCoupledHostAndDesktopUpdate {
            target_version,
            request_id,
            ..
        } = &cmd
        {
            self.updates.self_update.coupled_event(
                *request_id,
                CoupledEvent::HostSubmitted {
                    target_version: target_version.clone(),
                    op_id: id.clone(),
                },
            );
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
        true
    }

    /// Downloads, verifies and stages the catalogue's desktop release.
    pub(crate) fn stage_desktop_update(&mut self) {
        let api = self.daemon_info.as_ref().and_then(|d| d.api_max);
        let Some(update) = self.updates.available_desktop_download(api) else {
            let gate_error = self
                .updates
                .snapshot
                .host
                .as_ref()
                .and_then(|h| h.clients.get(crate::updates::CLIENT_KIND))
                .filter(|entry| {
                    crate::updates::version_is_newer(
                        &entry.version,
                        crate::updates::current_desktop_version(),
                    )
                })
                .and_then(|entry| {
                    crate::updates::check_min_daemon_api(&entry.version, entry.min_daemon_api, api)
                        .err()
                });
            self.set_error(
                gate_error
                    .unwrap_or_else(|| "No desktop update is available for this platform.".into()),
            );
            return;
        };
        if self.updates.self_update.is_update_busy() {
            self.set_error("Another update is already running. Wait for it to finish.");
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
        if !self.send_update(UpdateCommand::StageDesktopUpdate(update), &summary) {
            self.updates.self_update.phase = SelfUpdatePhase::Idle;
        }
    }

    /// Swaps in the staged release and restarts after re-checking `min_daemon_api`.
    pub(crate) fn restart_to_update(&mut self) {
        let Some(staged) = self.updates.self_update.staged.clone() else {
            self.set_error("No desktop update is staged yet.");
            return;
        };
        let api = self.daemon_info.as_ref().and_then(|d| d.api_max);
        if let Err(err) =
            crate::updates::check_min_daemon_api(&staged.version, staged.min_daemon_api, api)
        {
            self.set_error(err);
            return;
        }
        if self.updates.self_update.is_update_busy() {
            self.set_error("Another update is still running. Wait for it to finish.");
            return;
        }
        let summary = format!("Restart into Somewhere Desktop {}", staged.version);
        self.send_update(UpdateCommand::RestartToApplyDesktopUpdate(staged), &summary);
    }

    /// Returns the host from a local `dev_override` lease back to its configured signed channel.
    /// Triggers the coupled host + desktop flow (requiring `dev_override` to clear before staging
    /// the desktop cut) when self-update is supported and idle, falling back to a host-only
    /// upgrade otherwise.
    pub(crate) fn return_to_channel(&mut self) {
        let Some(target) = self.updates.return_channel_target() else {
            self.set_error("No signed release is available to return to.");
            return;
        };
        if self.updates.self_update.is_update_busy() {
            self.set_error("Another update is already running. Wait for it to finish.");
            return;
        }
        let summary = format!("Return to {}", target.channel);
        if self.updates.self_update.install.can_self_update() {
            let request_id = match self.updates.self_update.begin_coupled(&target.version) {
                Ok(id) => id,
                Err(err) => {
                    self.set_error(err);
                    return;
                }
            };
            let sent = self.send_update(
                UpdateCommand::StartCoupledHostAndDesktopUpdate {
                    request_id,
                    target_version: target.version,
                    channel: Some(target.channel),
                    manifest_digest: Some(target.manifest_digest),
                    expect_clear_dev_override: true,
                },
                &summary,
            );
            if !sent {
                self.updates.self_update.coupled_event(
                    request_id,
                    CoupledEvent::Abort("The update request couldn't be sent.".into()),
                );
            }
            return;
        }
        self.send_update(
            UpdateCommand::SubmitHostUpgrade {
                target_version: target.version,
                host: None,
                channel: Some(target.channel),
                manifest_digest: Some(target.manifest_digest),
                dry_run: false,
            },
            &summary,
        );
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
            } => {
                // Reserve the flow before sending, so a duplicate submit or a standalone desktop
                // stage is refused while this one is in flight.
                let request_id = match self.updates.self_update.begin_coupled(target) {
                    Ok(id) => id,
                    Err(err) => return self.set_error(err),
                };
                let sent = self.send_update(
                    UpdateCommand::StartCoupledHostAndDesktopUpdate {
                        request_id,
                        target_version: target.clone(),
                        channel,
                        manifest_digest: digest,
                        expect_clear_dev_override: false,
                    },
                    &format!("Update Host & Desktop to {target}"),
                );
                if !sent {
                    self.updates.self_update.coupled_event(
                        request_id,
                        CoupledEvent::Abort("The update request couldn't be sent.".into()),
                    );
                }
            }
            ConfirmAction::UpgradeHost {
                target,
                coupled: false,
            } => {
                self.send_update(
                    UpdateCommand::SubmitHostUpgrade {
                        target_version: target.clone(),
                        host: None,
                        channel,
                        manifest_digest: digest,
                        dry_run: false,
                    },
                    &format!("Host upgrade to {target}"),
                );
            }
            ConfirmAction::ConvergeFleet(plan) => {
                let request = plan.to_request();
                let context = Some(plan.context().to_owned());
                let summary = format!("Fleet convergence to {}", request.target_version);
                self.send_update(
                    UpdateCommand::SubmitFleetConverge { request, context },
                    &summary,
                );
            }
            _ => {}
        }
    }

    /// The rollout the Fleet form describes, built once for both the preview and the submit:
    /// sandboxes are the running machines this host owns in the active workspace context
    /// (untagged machines belong to `default`), clients the registered presences.
    pub(crate) fn fleet_plan(&self) -> Result<crate::fleet::FleetPlan, String> {
        let active = Some(self.context_name.trim())
            .filter(|c| !c.is_empty())
            .unwrap_or("default");
        let sandboxes = self
            .machines
            .iter()
            .filter(|m| m.source == "local" && m.is_running() && m.context_label() == active)
            .map(|m| m.machine.clone())
            .collect();
        self.fleet.plan(
            self.updates.host_update_available(),
            active,
            sandboxes,
            self.updates.snapshot.clients.len(),
        )
    }

    /// Opens the confirmation for the Fleet form's plan, or shows why it can't run.
    pub(crate) fn confirm_fleet_converge(&mut self) {
        match self.fleet_plan() {
            Ok(plan) => self.confirm_action = Some(ConfirmAction::ConvergeFleet(Box::new(plan))),
            Err(err) => self.set_error(err),
        }
    }

    /// Checks the target release on this host only: `host.upgrade.v1` with `dry_run`, which
    /// validates the release and manifest without moving anything.
    pub(crate) fn check_local_host_dry_run(&mut self) {
        let target = self.fleet.target(self.updates.host_update_available());
        if target.is_empty() {
            self.set_error("Enter a target version first.");
            return;
        }
        let channel = crate::fleet::CHANNELS
            .get(self.fleet.form.channel_idx)
            .map(|c| (*c).to_owned());
        self.fleet.form.dry_run_pending = self.backend.is_some();
        self.send_update(
            UpdateCommand::SubmitHostUpgrade {
                target_version: target.clone(),
                host: None,
                channel,
                manifest_digest: None,
                dry_run: true,
            },
            &format!("Local host dry run to {target}"),
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_notices_only_submit_once_and_respect_an_existing_approval() {
        let mut state = AppState::scene_updates();
        state.updates.presence = Presence::Unregistered;
        let mut ask = AppState::scene_operations().decisions.pop().unwrap();
        ask.action = sw_names::UPDATES_CLIENT_REGISTER_V1.into();
        state.decisions.push(ask);
        let before = state.operations.len();
        state.enable_restart_notices();
        assert_eq!(state.operations.len(), before);
        drop(state.decisions.pop());
        state.enable_restart_notices();
        state.enable_restart_notices();
        assert_eq!(state.operations.len(), before + 1);
        assert_eq!(
            state.operations[0].capability,
            sw_names::UPDATES_CLIENT_REGISTER_V1
        );
        assert_eq!(state.updates.presence, Presence::Submitting);
    }

    #[test]
    fn return_to_channel_submits_exact_signed_target_and_refuses_when_unavailable() {
        use crate::updates_inventory::DevOverrideInfo;

        let (backend, rx) = crate::backend::BackendHandle::test_channel();
        let mut state = AppState::scene_updates();
        state.backend = Some(backend);
        state.updates.dev_override = Some(DevOverrideInfo {
            active: true,
            version: Some("dev-20261227T010000Z-abcdef1".into()),
            commit: "abcdef1".into(),
            dirty: false,
            installed_at: "2026-12-27T01:00:00Z".into(),
            return_channel: Some("canary".into()),
        });
        state.updates.return_to_channel_available = false;
        state.updates.return_to_channel_version = Some("v0.2.0-canary.42.abcdef1".into());
        state.updates.return_to_channel_manifest_digest = Some("sha256:cafebabe".into());

        // Unavailable: must refuse cleanly without submitting anything.
        state.return_to_channel();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("No signed release"))
        );

        // Local dev-* version: must refuse cleanly without submitting anything.
        state.last_error = None;
        state.updates.return_to_channel_available = true;
        state.updates.return_to_channel_version = Some("dev-20261227T010000Z-abcdef1".into());
        state.return_to_channel();
        assert!(rx.try_recv().is_err());
        assert!(state.last_error.is_some());

        // Missing or blank manifest digest: must refuse cleanly without submitting anything.
        state.last_error = None;
        state.updates.return_to_channel_version = Some("v0.2.0-canary.42.abcdef1".into());
        state.updates.return_to_channel_manifest_digest = None;
        state.return_to_channel();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("No signed release"))
        );

        state.last_error = None;
        state.updates.return_to_channel_manifest_digest = Some("   ".into());
        state.return_to_channel();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("No signed release"))
        );

        let next_update_cmd = || {
            std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
                BackendCommand::Update(u) => Some(u),
                _ => None,
            })
        };

        // Valid signed version and digest with self-update supported and idle:
        // must trigger coupled host + desktop flow requiring `dev_override` to clear.
        state.last_error = None;
        state.updates.return_to_channel_manifest_digest = Some("sha256:cafebabe".into());
        state.return_to_channel();
        match next_update_cmd().expect("expected StartCoupledHostAndDesktopUpdate command") {
            UpdateCommand::StartCoupledHostAndDesktopUpdate {
                request_id,
                target_version,
                channel,
                manifest_digest,
                expect_clear_dev_override,
            } => {
                assert!(request_id > 0);
                assert_eq!(target_version, "v0.2.0-canary.42.abcdef1");
                assert_eq!(channel.as_deref(), Some("canary"));
                assert_eq!(manifest_digest.as_deref(), Some("sha256:cafebabe"));
                assert!(expect_clear_dev_override);
            }
            other => panic!("unexpected update command: {other:?}"),
        }

        // When another update is busy, refuse cleanly without submitting a competing host upgrade.
        state.last_error = None;
        state.return_to_channel();
        assert!(next_update_cmd().is_none());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("Another update is already running")),
            "{:?}",
            state.last_error
        );

        // When idle and self-update is unsupported, falls back cleanly to SubmitHostUpgrade.
        state.last_error = None;
        state.updates.self_update.coupled = crate::updater::CoupledUpdatePhase::Idle;
        state.updates.self_update.install = crate::updater::InstallMethod::Source;
        state.return_to_channel();
        match next_update_cmd().expect("expected SubmitHostUpgrade when self-update unsupported") {
            UpdateCommand::SubmitHostUpgrade {
                target_version,
                channel,
                manifest_digest,
                dry_run,
                ..
            } => {
                assert_eq!(target_version, "v0.2.0-canary.42.abcdef1");
                assert_eq!(channel.as_deref(), Some("canary"));
                assert_eq!(manifest_digest.as_deref(), Some("sha256:cafebabe"));
                assert!(!dry_run);
            }
            other => panic!("unexpected update command: {other:?}"),
        }
    }

    #[test]
    fn min_daemon_api_gates_both_staging_and_restart_activation() {
        use crate::model::DaemonInfoView;
        use crate::updater::{StagedRelease, stage::Platform};
        use crate::updates::{CLIENT_KIND, UPDATES_VIEW, host_target_key};
        use sw_client_core::ViewPage;

        let (backend, rx) = crate::backend::BackendHandle::test_channel();
        let mut state = AppState::scene_updates();
        state.backend = Some(backend);
        let target = host_target_key().expect("supported test host target");
        let page = ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_test:1:10".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: serde_json::json!({
                "rows": [{
                    "key": "host",
                    "kind": "release",
                    "channel": "canary",
                    "current_version": "0.45.0",
                    "available_version": "0.45.0",
                    "update_available": false,
                    "state": "up_to_date",
                    "clients": {
                        CLIENT_KIND: {
                            "version": "9.0.0",
                            "archive": "d.tar.zst",
                            "archive_sha256": "a".repeat(64),
                            "min_daemon_api": 12,
                            "targets": {
                                target: {
                                    "url": "https://dl.example.invalid/desktop",
                                    "sha256": "b".repeat(64)
                                }
                            }
                        }
                    }
                }]
            })
            .to_string(),
        };
        state.updates.apply_page(&page).unwrap();

        // Offer/stage refused when running swd API is unknown (`daemon_info == None`).
        state.daemon_info = None;
        state.stage_desktop_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("unknown")),
            "{:?}",
            state.last_error
        );

        // Offer/stage refused when running swd api_max is unknown on a live DaemonInfoView.
        state.last_error = None;
        state.daemon_info = Some(DaemonInfoView {
            id: "dmn_test".into(),
            build: "0.44.0".into(),
            epoch: 1,
            api_min: None,
            api_max: None,
            cached: false,
            age_ms: 0,
        });
        state.stage_desktop_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("unknown")),
            "{:?}",
            state.last_error
        );

        // Offer/stage refused when running swd api_max < min_daemon_api.
        state.last_error = None;
        state.daemon_info = Some(DaemonInfoView {
            id: "dmn_test".into(),
            build: "0.44.0".into(),
            epoch: 1,
            api_min: Some(9),
            api_max: Some(9),
            cached: false,
            age_ms: 0,
        });
        state.stage_desktop_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("API 9")),
            "{:?}",
            state.last_error
        );

        // Restart/activate refused when staged release has min_daemon_api > daemon_info.api_max.
        state.last_error = None;
        state.updates.self_update.staged = Some(StagedRelease {
            version: "9.0.0".into(),
            staged_path: std::path::PathBuf::from("/staged/9.0.0"),
            root: std::path::PathBuf::from("/root"),
            platform: Platform::Linux,
            sha256: "a".repeat(64),
            channel: "canary".into(),
            min_daemon_api: Some(12),
        });
        state.restart_to_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("API 9")),
            "{:?}",
            state.last_error
        );
        assert!(state.updates.self_update.staged.is_some());

        // Restart/activate also refused when daemon_info is unknown (`None`) or omits `api_max`.
        state.last_error = None;
        state.daemon_info = None;
        state.restart_to_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("unknown")),
            "{:?}",
            state.last_error
        );

        state.last_error = None;
        state.daemon_info = Some(DaemonInfoView {
            id: "dmn_test".into(),
            build: "0.44.0".into(),
            epoch: 1,
            api_min: None,
            api_max: None,
            cached: false,
            age_ms: 0,
        });
        state.restart_to_update();
        assert!(rx.try_recv().is_err());
        assert!(
            state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("API 12") && e.contains("unknown")),
            "{:?}",
            state.last_error
        );

        // Once swd api_max >= min_daemon_api, both staging and restart proceed.
        state.last_error = None;
        state.daemon_info = Some(DaemonInfoView {
            id: "dmn_test".into(),
            build: "0.45.0".into(),
            epoch: 2,
            api_min: Some(9),
            api_max: Some(12),
            cached: false,
            age_ms: 0,
        });
        state.restart_to_update();
        assert!(matches!(
            rx.try_recv(),
            Ok(BackendCommand::Update(
                UpdateCommand::RestartToApplyDesktopUpdate(s)
            )) if s.min_daemon_api == Some(12)
        ));
    }
}

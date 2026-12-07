//! Client view state and Intent dispatch helpers.
//!
//! Follows the Forge client contract (`docs/proposals/clients/README.md`):
//! the desktop app sends Intents and folds Views through `forge-client-core`
//! and never embeds daemon policy, placement, or retry logic.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rune::{ColorScheme, TextEdit};

use crate::backend::{BackendCommand, BackendHandle};
use crate::host_config::HostConfigState;
use crate::ingress::{
    IngressEndpointRow, IngressGrantRow, IngressPersonaBinding, IngressPersonaSpec,
    IngressRuntimeInfo, IngressShareRow,
};
use crate::model::{
    DaemonInfoView, DaemonStatus, DecisionItem, IssueItem, LogStreamState, MachineCoverageWarning,
    MachineInfo, OperationItem, ProviderItem, ProxyStatusView, ReadinessStep, ResolvedPreview,
};
use crate::platform::{Capabilities, HostOs};
use crate::plugged_in::DevicesState;
use crate::prefs::{AutoApproveMode, DesktopPrefs, load_prefs, save_prefs};
use crate::secrets::SecretsState;
use crate::vpn_discover::VpnDiscoverState;
use crate::vpn_gateway::{VpnGatewaySplitDnsState, VpnPackItem};
use crate::vpn_profiles::{VpnProfileForm, VpnProfileItem};

pub(crate) use crate::nav::{ConfirmAction, MachineDetailTab, Section, SettingsPane};

/// Root state for `somewhere-desktop`.
#[derive(Debug, Clone)]
pub(crate) struct AppState {
    pub(crate) section: Section,
    pub(crate) settings_pane: SettingsPane,
    pub(crate) appearance: ColorScheme,
    pub(crate) auto_approve: AutoApproveMode,
    pub(crate) auto_approve_save_always: bool,
    pub(crate) prefs_path: Option<PathBuf>,
    pub(crate) triggered_operations: BTreeSet<String>,
    pub(crate) auto_answered_ops: BTreeSet<String>,
    pub(crate) auto_in_flight_ops: BTreeSet<String>,
    pub(crate) pending_decision_answers: BTreeSet<String>,
    pub(crate) decision_errors: BTreeMap<String, String>,
    pub(crate) host_config: HostConfigState,

    pub(crate) capabilities: Capabilities,
    pub(crate) context_name: String,
    pub(crate) context_from_view: bool,
    pub(crate) socket_path: String,
    pub(crate) daemon_status: DaemonStatus,
    pub(crate) daemon_info: Option<DaemonInfoView>,
    pub(crate) initial_load_pending: bool,
    pub(crate) refreshing: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) toast: Option<String>,
    pub(crate) toast_seq: u64,
    pub(crate) copied_key: Option<(String, u64)>,

    pub(crate) machines: Vec<MachineInfo>,
    pub(crate) machines_coverage_warnings: Vec<MachineCoverageWarning>,
    pub(crate) machines_cached: bool,
    pub(crate) machines_age_ms: u64,
    pub(crate) selected_machine: Option<String>,
    pub(crate) machine_tab: MachineDetailTab,
    pub(crate) machine_search_input: TextEdit,
    pub(crate) machine_filter_running_only: bool,
    /// Optional workspace/context filter (`None` = show all workspaces by default).
    pub(crate) workspace_filter: Option<String>,
    /// Open state for the header workspace dropdown when too many workspaces exist for segments.
    pub(crate) workspace_select_open: bool,
    pub(crate) show_advanced_forward: bool,

    pub(crate) vpn_age_ms: u64,
    pub(crate) vpn_profiles: Vec<VpnProfileItem>,
    pub(crate) vpn_profile_form: VpnProfileForm,
    pub(crate) vpn_discover: VpnDiscoverState,
    pub(crate) vpn_gateway: VpnGatewaySplitDnsState,
    pub(crate) vpn_packs: Vec<VpnPackItem>,
    pub(crate) secrets: SecretsState,
    pub(crate) pending_vpn_submit: Option<String>,
    pub(crate) vpn_readiness: Vec<ReadinessStep>,
    pub(crate) machine_readiness: Vec<ReadinessStep>,
    pub(crate) machine_readiness_by_instance: BTreeMap<String, Vec<ReadinessStep>>,
    pub(crate) daemon_readiness: Vec<ReadinessStep>,
    pub(crate) tailscale_reauth_busy: bool,

    pub(crate) decisions: Vec<DecisionItem>,
    pub(crate) issues: Vec<IssueItem>,
    pub(crate) providers: Vec<ProviderItem>,
    pub(crate) enabling_runtime: Option<String>,
    pub(crate) operations: Vec<OperationItem>,
    /// Optimistic in-flight machine submissions (machine unique key -> capability) before `forged`
    /// returns `202 Accepted`, ensuring zero-lag `"Starting…"` / `"Stopping…"` feedback.
    pub(crate) pending_machine_submits: BTreeMap<String, String>,
    pub(crate) proxy_status: ProxyStatusView,
    pub(crate) ingress_endpoints: Vec<IngressEndpointRow>,
    pub(crate) ingress_shares: Vec<IngressShareRow>,
    pub(crate) ingress_grants: Vec<IngressGrantRow>,
    pub(crate) ingress_personas: Vec<IngressPersonaBinding>,
    pub(crate) ingress_persona_catalog: Vec<IngressPersonaSpec>,
    pub(crate) ingress_runtime: IngressRuntimeInfo,
    pub(crate) peer_labels: BTreeMap<String, String>,
    /// Friendly peer display names keyed by daemon ULID, folded from the `peers` View.
    pub(crate) peer_names: BTreeMap<String, String>,
    /// Peer reachability keyed by daemon ULID, folded from the `peers` View.
    pub(crate) peer_reachable: BTreeMap<String, bool>,
    pub(crate) logs: LogStreamState,

    // Interactive form buffers (empty by default so placeholders and visible labels stay crisp).
    pub(crate) code_input: TextEdit,
    pub(crate) rule_filter_input: TextEdit,
    pub(crate) create_machine_name: TextEdit,
    pub(crate) create_machine_provider: TextEdit,
    pub(crate) show_create_machine: bool,
    pub(crate) forward_port_input: TextEdit,
    pub(crate) preview_port_input: TextEdit,
    pub(crate) resolved_preview: Option<ResolvedPreview>,
    pub(crate) log_components_input: TextEdit,
    pub(crate) log_filter_input: TextEdit,
    pub(crate) confirm_action: Option<ConfirmAction>,
    pub(crate) devices: DevicesState,

    pub(crate) backend: Option<BackendHandle>,
}

impl Default for AppState {
    fn default() -> Self {
        let caps = Capabilities::for_os(HostOs::current());
        Self {
            section: Section::Overview,
            settings_pane: SettingsPane::General,
            appearance: ColorScheme::System,
            auto_approve: AutoApproveMode::Off,
            auto_approve_save_always: false,
            prefs_path: None,
            triggered_operations: BTreeSet::new(),
            auto_answered_ops: BTreeSet::new(),
            auto_in_flight_ops: BTreeSet::new(),
            pending_decision_answers: BTreeSet::new(),
            decision_errors: BTreeMap::new(),
            host_config: HostConfigState::default(),
            capabilities: caps,
            context_name: "default".into(),
            context_from_view: false,
            socket_path: caps.os.default_socket_hint().into(),
            daemon_status: DaemonStatus::Reconnecting,
            daemon_info: None,
            initial_load_pending: false,
            refreshing: false,
            last_error: None,
            toast: None,
            toast_seq: 0,
            copied_key: None,
            machines: Vec::new(),
            machines_coverage_warnings: Vec::new(),
            machines_cached: false,
            machines_age_ms: 0,
            selected_machine: None,
            machine_tab: MachineDetailTab::Controls,
            machine_search_input: TextEdit::default(),
            machine_filter_running_only: false,
            workspace_filter: None,
            workspace_select_open: false,
            show_advanced_forward: false,
            vpn_age_ms: 0,
            vpn_profiles: Vec::new(),
            vpn_profile_form: VpnProfileForm::default(),
            vpn_discover: VpnDiscoverState::default(),
            vpn_gateway: VpnGatewaySplitDnsState::default(),
            vpn_packs: Vec::new(),
            secrets: SecretsState::default(),
            pending_vpn_submit: None,
            vpn_readiness: Vec::new(),
            machine_readiness: Vec::new(),
            machine_readiness_by_instance: BTreeMap::new(),
            daemon_readiness: Vec::new(),
            tailscale_reauth_busy: false,
            decisions: Vec::new(),
            issues: Vec::new(),
            providers: Vec::new(),
            enabling_runtime: None,
            operations: Vec::new(),
            pending_machine_submits: BTreeMap::new(),
            proxy_status: ProxyStatusView::default(),
            ingress_endpoints: Vec::new(),
            ingress_shares: Vec::new(),
            ingress_grants: Vec::new(),
            ingress_personas: Vec::new(),
            ingress_persona_catalog: Vec::new(),
            ingress_runtime: IngressRuntimeInfo::default(),
            peer_labels: BTreeMap::new(),
            peer_names: BTreeMap::new(),
            peer_reachable: BTreeMap::new(),
            logs: LogStreamState::default(),
            code_input: TextEdit::default(),
            rule_filter_input: TextEdit::default(),
            create_machine_name: TextEdit::default(),
            create_machine_provider: TextEdit::default(),
            show_create_machine: false,
            forward_port_input: TextEdit::default(),
            preview_port_input: TextEdit::default(),
            resolved_preview: None,
            log_components_input: TextEdit::default(),
            log_filter_input: TextEdit::default(),
            confirm_action: None,
            devices: DevicesState::default(),
            backend: None,
        }
    }
}

impl AppState {
    /// Creates an interactive state bound to a live background worker and local prefs file.
    #[must_use]
    pub(crate) fn live(
        socket_path: String,
        prefs_path: PathBuf,
        backend: BackendHandle,
        screen_surface: Option<rune::NativeSurface>,
    ) -> Self {
        let loaded = load_prefs(&prefs_path);
        let mut state = Self {
            socket_path,
            appearance: loaded.appearance,
            auto_approve: loaded.auto_approve,
            auto_approve_save_always: loaded.auto_approve_save_always,
            prefs_path: Some(prefs_path),
            initial_load_pending: true,
            backend: Some(backend),
            ..Self::default()
        };
        state.devices.screen_viewer.surface = screen_surface;
        state
    }

    pub(crate) fn persist_prefs(&mut self) {
        let Some(path) = self.prefs_path.clone() else {
            return;
        };
        let prefs = DesktopPrefs {
            appearance: self.appearance,
            auto_approve: self.auto_approve,
            auto_approve_save_always: self.auto_approve_save_always,
        };
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::SavePrefs { path, prefs });
        } else if let Err(err) = save_prefs(&path, prefs) {
            self.set_error(format!(
                "Applied for this session only — could not save preferences: {err}"
            ));
        }
    }

    pub(crate) fn set_appearance(&mut self, scheme: ColorScheme) {
        self.appearance = scheme;
        self.persist_prefs();
    }

    /// Updates Desktop auto-approval for **future** prompts only.
    ///
    /// Existing queued prompts are explicitly marked skipped so changing this setting never
    /// retroactively approves an already-waiting prompt (such as a pending deletion).
    pub(crate) fn set_auto_approve(&mut self, mode: AutoApproveMode) {
        if mode != AutoApproveMode::Off {
            for dec in &self.decisions {
                self.auto_answered_ops.insert(dec.operation.clone());
            }
        }
        self.auto_approve = mode;
        self.persist_prefs();
    }

    /// Toggles whether Desktop auto-approval sends `always` (persisting the rule in swd) vs `once`.
    pub(crate) fn set_auto_approve_save_always(&mut self, save_always: bool) {
        self.auto_approve_save_always = save_always;
        self.persist_prefs();
    }

    #[must_use]
    pub(crate) fn is_live(&self) -> bool {
        self.daemon_status.is_live()
    }

    #[must_use]
    pub(crate) fn current_machine(&self) -> Option<&MachineInfo> {
        let sel = self.selected_machine.as_deref()?;
        self.machines
            .iter()
            .find(|m| m.unique_key() == sel)
            .or_else(|| self.machines.iter().find(|m| m.machine == sel))
    }

    #[must_use]
    pub(crate) fn self_daemon_id(&self) -> Option<&str> {
        self.daemon_info.as_ref().map(|d| d.id.as_str())
    }

    /// Resolves a daemon ULID or owner string into a friendly host display name from `peers` View.
    #[must_use]
    pub(crate) fn peer_display_name(&self, owner: &str) -> String {
        if owner.is_empty() || owner == "local" {
            return "local".into();
        }
        if let Some(name) = self.peer_names.get(owner)
            && !name.is_empty()
        {
            return name.clone();
        }
        let lowered = owner.trim().to_ascii_lowercase();
        if let Some(label) = self.peer_labels.get(&lowered)
            && !label.is_empty()
        {
            return label.clone();
        }
        if self.self_daemon_id() == Some(owner) {
            return "this host".into();
        }
        if owner.starts_with("dmn_") && owner.len() > 14 {
            return format!("{}…", &owner[..12]);
        }
        owner.to_owned()
    }

    /// True when both the row itself and its owning peer (if known in `peers` / `coverage`) are reachable.
    #[must_use]
    pub(crate) fn is_peer_reachable(&self, owner: &str, row_reachable: bool) -> bool {
        if !row_reachable {
            return false;
        }
        if let Some(&peer_ok) = self.peer_reachable.get(owner)
            && !peer_ok
        {
            return false;
        }
        !self.machines_coverage_warnings.iter().any(|w| {
            (w.source == owner || w.source.starts_with(&format!("{owner}/")))
                && (w.status.eq_ignore_ascii_case("unavailable")
                    || w.freshness.eq_ignore_ascii_case("unavailable"))
        })
    }

    #[must_use]
    pub(crate) fn coverage_warning_for(&self, m: &MachineInfo) -> Option<&MachineCoverageWarning> {
        self.machines_coverage_warnings
            .iter()
            .find(|w| w.source == m.owner || w.source == m.source)
    }

    /// Shows an error toast, clearing any older status toast so dismissing never reveals stale state.
    pub(crate) fn set_error(&mut self, msg: impl Into<String>) {
        self.last_error = Some(msg.into());
        self.toast = None;
    }

    /// Shows an auto-dismissing status toast, clearing any older error toast.
    pub(crate) fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.toast = Some(msg.into());
        self.last_error = None;
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ScheduleToastExpiry {
                seq: self.toast_seq,
            });
        }
    }

    /// Briefly flips a copy button to `"Copied"` inline (auto-resetting after 1.6 s).
    pub(crate) fn mark_copied(&mut self, key: impl Into<String>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.copied_key = Some((key.into(), self.toast_seq));
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ScheduleCopiedExpiry {
                seq: self.toast_seq,
            });
        }
    }

    #[must_use]
    pub(crate) fn is_copied(&self, key: &str) -> bool {
        self.copied_key
            .as_ref()
            .is_some_and(|(k, _)| k.as_str() == key)
    }

    #[must_use]
    pub(crate) fn running_machine_count(&self) -> usize {
        self.machines.iter().filter(|m| m.is_running()).count()
    }

    #[must_use]
    pub(crate) fn pending_code_decision(&self) -> Option<&DecisionItem> {
        self.decisions.iter().find(|d| d.is_code_entry())
    }

    #[must_use]
    pub(crate) fn cached_age_ms(&self) -> u64 {
        self.machines_age_ms
            .max(self.vpn_age_ms)
            .max(self.daemon_info.as_ref().map_or(0, |d| d.age_ms))
    }

    /// Submits a typed Intent to `forged` via `forge-client-core`.
    pub(crate) fn submit_intent(
        &mut self,
        capability: &str,
        arguments_json: String,
        summary: impl Into<String>,
        machine: Option<String>,
        forward_port: Option<u16>,
    ) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cached views are read-only.");
            return;
        }
        let summary = summary.into();
        let intent_context = machine
            .as_deref()
            .and_then(|target| {
                self.machines
                    .iter()
                    .find(|row| row.unique_key() == target)
                    .map(|row| row.context_label().to_owned())
            })
            .or_else(|| self.workspace_filter.clone());
        if let Some(backend) = &self.backend {
            if let Some(ref target) = machine
                && capability != sw_names::MACHINE_FORWARD_V1
            {
                self.pending_machine_submits
                    .insert(target.clone(), capability.to_owned());
            } else if capability.starts_with("vpn.") {
                self.pending_vpn_submit = Some(capability.to_owned());
            }
            backend.send(BackendCommand::SubmitIntent {
                capability: capability.to_owned(),
                arguments_json,
                summary: summary.clone(),
                machine,
                context: intent_context,
                forward_port,
                open_when_ready: false,
            });
            let quiet_read = capability.ends_with(".observe.v1")
                || capability.starts_with("readiness.check.")
                || capability == crate::secrets::CAP_SECRETS_PROVIDER_ITEMS;
            if !quiet_read {
                self.set_toast(format!("Sending {summary}…"));
            }
        } else {
            let id = format!("op_fixture_{}", self.operations.len() + 1);
            self.triggered_operations.insert(id.clone());
            self.operations.insert(
                0,
                OperationItem {
                    id,
                    capability: capability.to_owned(),
                    state: "accepted".into(),
                    terminal: false,
                    cancel_requested: false,
                    summary: summary.clone(),
                    stages: vec!["accepted".into()],
                    error: None,
                    machine,
                    context: intent_context.or_else(|| Some(self.context_name.clone())),
                    owner_label: None,
                    forward_port,
                    forward_listen: forward_port.map(|p| format!("http://127.0.0.1:{p}/")),
                    open_when_ready: false,
                },
            );
            self.set_toast(format!("Submitted {summary}"));
        }
    }

    /// Submits a policy reply (`once`, `always`, `reject`) for a pending Decision.
    ///
    /// Keeps the card in a disabled `Sending reply…` state until the daemon acknowledges it.
    pub(crate) fn submit_policy_answer(&mut self, operation: &str, attempt: &str, reply: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot answer decision.");
            return;
        }
        self.decision_errors.remove(operation);
        let arguments_json = serde_json::json!({ "reply": reply }).to_string();
        if let Some(backend) = &self.backend {
            self.pending_decision_answers.insert(operation.to_owned());
            backend.send(BackendCommand::AnswerDecision {
                operation: operation.to_owned(),
                attempt: attempt.to_owned(),
                arguments_json,
                is_auto: false,
            });
        } else {
            self.decisions.retain(|d| d.operation != operation);
            self.set_toast(format!("Replied '{reply}'"));
        }
    }

    /// Submits an explicit confirmation (`confirmed: true`) for a `Confirm` interaction.
    pub(crate) fn submit_confirm_answer(&mut self, operation: &str, attempt: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot confirm action.");
            return;
        }
        self.decision_errors.remove(operation);
        let arguments_json = serde_json::json!({ "confirmed": true }).to_string();
        if let Some(backend) = &self.backend {
            self.pending_decision_answers.insert(operation.to_owned());
            backend.send(BackendCommand::AnswerDecision {
                operation: operation.to_owned(),
                attempt: attempt.to_owned(),
                arguments_json,
                is_auto: false,
            });
        } else {
            self.decisions.retain(|d| d.operation != operation);
            self.set_toast("Confirmed action");
        }
    }

    pub(crate) fn cancel_operation(&mut self, operation: &str) {
        if !self.is_live() {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::CancelOperation {
                operation: operation.to_owned(),
            });
        }
        if let Some(op) = self.operations.iter_mut().find(|o| o.id == operation) {
            op.cancel_requested = true;
        }
        self.set_toast("Cancel requested");
    }

    pub(crate) fn undo_operation(&mut self, operation: &str) {
        if !self.is_live() {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::UndoOperation {
                operation: operation.to_owned(),
            });
        }
        self.set_toast("Undo requested");
    }

    pub(crate) fn start_logs(&mut self, machine_key: String, machine: String, follow: bool) {
        if !self.is_live() {
            self.set_error("Daemon is offline; live log streaming unavailable.");
            return;
        }
        if let Some(m) = self
            .machines
            .iter()
            .find(|row| row.unique_key() == machine_key)
            .cloned()
            && self.machine_ambiguous_for_local_intent(&m)
        {
            self.set_error(self.ambiguous_remote_machine_notice(&m));
            return;
        }
        let components: Vec<String> = self
            .log_components_input
            .text
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let filter = {
            let trimmed = self.log_filter_input.text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::StartLogs {
                machine_key,
                machine,
                components,
                filter,
                follow,
            });
        } else {
            self.logs.machine = Some(machine_key);
            self.logs.active = true;
            self.logs.follow = follow;
            self.logs.status_note = "Streaming live output".into();
        }
    }

    pub(crate) fn stop_logs(&mut self) {
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::StopLogs);
        }
        self.logs.active = false;
        self.logs.status_note = "Stopped".into();
    }

    pub(crate) fn clear_logs(&mut self) {
        self.logs.lines.clear();
    }

    pub(crate) fn refresh_all(&mut self) {
        if let Some(backend) = &self.backend {
            self.refreshing = true;
            backend.send(BackendCommand::ProbeAndRefresh);
            self.set_toast("Refreshing…");
        } else {
            self.set_toast("Views refreshed");
        }
    }

    pub(crate) fn refresh_readiness(&mut self, subject: &str, instance: Option<String>) {
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::RefreshReadiness {
                subject: subject.to_owned(),
                instance,
            });
        }
    }

    /// Resolves a machine's server-side preview URL (`POST /v1/preview/url`) off the UI thread.
    pub(crate) fn resolve_preview_url(
        &mut self,
        machine_key: String,
        machine: String,
        port: u16,
        instance: Option<String>,
        open_in_browser: bool,
    ) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot open port.");
            return;
        }
        if let Some(m) = self
            .machines
            .iter()
            .find(|row| row.unique_key() == machine_key)
            .cloned()
            && self.machine_ambiguous_for_local_intent(&m)
        {
            self.set_error(self.ambiguous_remote_machine_notice(&m));
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ResolvePreviewUrl {
                machine_key,
                machine: machine.clone(),
                port,
                instance,
                open_in_browser,
            });
            self.set_toast(format!("Opening {machine} :{port}…"));
        } else {
            let clean = format!("https://{}-{port}.boat.dev", machine.replace('/', "-"));
            self.resolved_preview = Some(ResolvedPreview {
                machine_key,
                machine,
                instance,
                port,
                url: clean.clone(),
                access: "token_url".into(),
            });
            self.set_toast(format!("Opened {clean}"));
        }
    }

    /// Triggers Tailscale LocalAPI `login-interactive` through `swd` (`POST /v1/host/tailscale/reauth`).
    pub(crate) fn reauth_tailscale(&mut self) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot start Tailscale re-authentication.");
            return;
        }
        if self.tailscale_reauth_busy {
            return;
        }
        self.tailscale_reauth_busy = true;
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ReauthTailscale);
            self.set_toast("Starting Tailscale re-authentication…");
        } else {
            self.tailscale_reauth_busy = false;
            self.set_toast("Tailscale re-authentication requested");
        }
    }
}

//! Derived activity, filtering, scoped readiness, and desktop auto-approval logic on `AppState`.

use rune::TextEdit;

use crate::backend::BackendCommand;
use crate::format::{human_capability_title, machine_transition_verb, vpn_transition_verb};
use crate::model::{
    DecisionItem, IssueItem, MachineActivity, MachineInfo, OperationItem, ReadinessStep,
    VpnActivity,
};
use crate::prefs::AutoApproveMode;
use crate::state::AppState;

/// Matches an operation or pending-submit target string against `m` without cross-peer leaks.
///
/// Exact composite `owner:machine` keys match across all owners; unprefixed targets (such as
/// `<instance>/<name>` or bare `<name>` from `machine.create.v1`) match only local-owned machines.
#[must_use]
pub(crate) fn op_target_matches_machine(target: &str, m: &MachineInfo, is_local: bool) -> bool {
    if target == m.unique_key() {
        return true;
    }
    if !is_local || target.contains(':') {
        return false;
    }
    if target == m.machine || target == m.name {
        return true;
    }
    if let Some((prefix, bare_name)) = target.split_once('/') {
        return bare_name == m.name && (prefix == m.provider_instance || prefix == m.provider);
    }
    false
}

impl AppState {
    /// Builds a concise plain-text diagnostics bundle for one-click copy in Settings.
    #[must_use]
    pub(crate) fn diagnostics_bundle(&self) -> String {
        let daemon_id = self.daemon_info.as_ref().map_or("-", |d| d.id.as_str());
        let build = self
            .daemon_info
            .as_ref()
            .map_or("unknown", |d| d.build.as_str());
        let contract = self
            .daemon_info
            .as_ref()
            .map_or_else(|| "pending".into(), |d| d.contract_label());
        let connected_profiles = self
            .vpn_profiles
            .iter()
            .filter(|pr| pr.is_connected())
            .count();
        let runtime = crate::screen_viewer::summary::RuntimeMediaProbe::detect();
        format!(
            "Somewhere Desktop diagnostics\nOS: {}\nDesktop version: {} (install_method={})\nLaunch media env hint: {}\nContext: {}\nDaemon status: {}\nDaemon ID: {daemon_id}\nBuild: {build}\nContract: {contract}\nSocket: {}\nMachines: {}/{} running\nVPN: {}/{} profiles connected (gateway: {})\nDesktop auto-approve: {}",
            self.capabilities.os.label(),
            runtime.desktop_version,
            runtime.install_method,
            runtime.launch_media_env_hint,
            self.context_name,
            self.daemon_status.label(),
            self.socket_path,
            self.running_machine_count(),
            self.machines.len(),
            connected_profiles,
            self.vpn_profiles.len(),
            self.vpn_gateway.placement,
            self.auto_approve.badge_label(),
        )
    }

    /// Returns sorted distinct workspace/context names present across loaded machines, issues, and operations.
    #[must_use]
    pub(crate) fn available_workspaces(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for m in &self.machines {
            set.insert(m.context_label().to_owned());
        }
        for i in &self.issues {
            if let Some(ctx) = i
                .context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                set.insert(ctx.to_owned());
            }
        }
        for op in &self.operations {
            if let Some(ctx) = op
                .context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                set.insert(ctx.to_owned());
            }
        }
        if !self.context_name.trim().is_empty() {
            set.insert(self.context_name.trim().to_owned());
        }
        set.into_iter().collect()
    }

    /// Returns whether `ctx` matches the active workspace filter (`None` = all workspaces).
    #[must_use]
    pub(crate) fn matches_workspace_filter(&self, ctx: &str) -> bool {
        self.workspace_filter
            .as_deref()
            .is_none_or(|want| ctx.eq_ignore_ascii_case(want))
    }

    /// Updates the active workspace scope, closing any dropdown and keeping machine selection aligned.
    pub(crate) fn set_workspace_filter(&mut self, next: Option<String>) {
        self.workspace_filter = next;
        self.workspace_select_open = false;
        let filtered = self.filtered_machines();
        let selected_visible = self.selected_machine.as_deref().is_some_and(|sel| {
            filtered
                .iter()
                .any(|m| m.unique_key() == sel || m.machine == sel)
        });
        if !selected_visible && let Some(first) = filtered.first() {
            self.selected_machine = Some(first.unique_key());
            self.confirm_action = None;
        }
    }

    /// Resets search, running-only, and workspace filters on the Machines pane.
    pub(crate) fn clear_machine_filters(&mut self) {
        self.machine_search_input = TextEdit::default();
        self.machine_filter_running_only = false;
        self.workspace_filter = None;
        self.workspace_select_open = false;
    }

    /// Returns the workspace/context that newly created machines will target.
    #[must_use]
    pub(crate) fn effective_create_workspace(&self) -> &str {
        self.workspace_filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let ctx = self.context_name.trim();
                (!ctx.is_empty()).then_some(ctx)
            })
            .unwrap_or("default")
    }

    /// Returns operations matching the current workspace filter (context-less operations stay visible).
    #[must_use]
    pub(crate) fn filtered_operations(&self) -> Vec<&OperationItem> {
        self.operations
            .iter()
            .filter(|op| self.operation_in_scope(op))
            .collect()
    }

    /// Whether `op` shows under the current workspace filter (context-less ops always do).
    #[must_use]
    pub(crate) fn operation_in_scope(&self, op: &OperationItem) -> bool {
        op.context
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none_or(|ctx| self.matches_workspace_filter(ctx))
    }

    /// Returns issues matching the current workspace filter (host/global issues always stay visible).
    #[must_use]
    pub(crate) fn filtered_issues(&self) -> Vec<&IssueItem> {
        self.issues
            .iter()
            .filter(|i| {
                i.context
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|ctx| self.matches_workspace_filter(ctx))
            })
            .collect()
    }

    /// Returns the Overview machine shortlist (all workspaces by default, or filtered when picked).
    #[must_use]
    pub(crate) fn overview_machines(&self) -> Vec<&MachineInfo> {
        let mut items: Vec<&MachineInfo> = self
            .machines
            .iter()
            .filter(|m| self.matches_workspace_filter(m.context_label()))
            .collect();
        items.sort_by(|a, b| {
            b.is_running()
                .cmp(&a.is_running())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.owner.cmp(&b.owner))
        });
        items
    }

    /// Returns machines matching the current workspace, search query, and status filter (running first).
    #[must_use]
    pub(crate) fn filtered_machines(&self) -> Vec<&MachineInfo> {
        let query = self.machine_search_input.text.trim().to_ascii_lowercase();
        let mut items: Vec<&MachineInfo> = self
            .machines
            .iter()
            .filter(|m| {
                if !self.matches_workspace_filter(m.context_label()) {
                    return false;
                }
                if self.machine_filter_running_only && !m.is_running() {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                let peer = self.peer_display_name(&m.owner).to_ascii_lowercase();
                m.name.to_ascii_lowercase().contains(&query)
                    || m.machine.to_ascii_lowercase().contains(&query)
                    || m.host.to_ascii_lowercase().contains(&query)
                    || m.context_label().to_ascii_lowercase().contains(&query)
                    || peer.contains(&query)
                    || m.provider.to_ascii_lowercase().contains(&query)
                    || m.provider_instance.to_ascii_lowercase().contains(&query)
                    || m.ticket
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&query))
            })
            .collect();
        let grouped = self.workspace_filter.is_none() && self.available_workspaces().len() > 1;
        items.sort_by(|a, b| {
            let group_ord = if grouped {
                a.context_label().cmp(b.context_label())
            } else {
                std::cmp::Ordering::Equal
            };
            group_ord
                .then_with(|| b.is_running().cmp(&a.is_running()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.owner.cmp(&b.owner))
        });
        items
    }

    /// Moves machine selection up (`-1`) or down (`+1`) through the filtered list.
    pub(crate) fn select_adjacent_machine(&mut self, delta: isize) {
        let targets: Vec<String> = self
            .filtered_machines()
            .into_iter()
            .map(MachineInfo::unique_key)
            .collect();
        if targets.is_empty() {
            return;
        }
        let current = self
            .selected_machine
            .as_deref()
            .and_then(|sel| targets.iter().position(|t| t == sel));
        let next_idx = match current {
            Some(idx) => {
                let len = targets.len() as isize;
                ((idx as isize + delta).rem_euclid(len)) as usize
            }
            None => 0,
        };
        self.selected_machine = Some(targets[next_idx].clone());
        self.check_emulator();
        self.confirm_action = None;
    }

    /// Finds a machine by exact composite `owner:machine` key (falling back to bare `machine` only
    /// when `key` carries no `:` owner prefix).
    #[must_use]
    pub(crate) fn find_machine_by_key(&self, key: &str) -> Option<&MachineInfo> {
        self.machines
            .iter()
            .find(|row| row.unique_key() == key)
            .or_else(|| {
                (!key.contains(':'))
                    .then(|| self.machines.iter().find(|row| row.machine == key))
                    .flatten()
            })
    }

    /// True when `m` is owned by a remote peer and at least one other machine in the federated
    /// fleet shares `m.machine` (such as a local machine with the same wire target), so local
    /// target-only Intents, preview resolution, or log streams could act on the wrong host.
    #[must_use]
    pub(crate) fn machine_ambiguous_for_local_intent(&self, m: &MachineInfo) -> bool {
        if m.is_local_owner(self.self_daemon_id()) {
            return false;
        }
        let unique_key = m.unique_key();
        self.machines
            .iter()
            .any(|other| other.machine == m.machine && other.unique_key() != unique_key)
    }

    /// Human-readable notice explaining why local actions are blocked on a colliding remote machine.
    #[must_use]
    pub(crate) fn ambiguous_remote_machine_notice(&self, m: &MachineInfo) -> String {
        let peer_name = self.peer_display_name(&m.owner);
        format!(
            "Another host also has a machine named {}. Actions for this copy on {peer_name} are disabled here to avoid affecting the wrong machine — manage it directly on {peer_name}.",
            m.machine
        )
    }

    /// Returns readiness steps scoped to `(m.owner, m.provider_instance)` (falling back to global
    /// local readiness only for local machines when no scoped checks have been recorded yet).
    #[must_use]
    pub(crate) fn readiness_for_machine(&self, m: &MachineInfo) -> &[ReadinessStep] {
        let scoped_key = format!("{}:{}", m.owner, m.provider_instance);
        if let Some(scoped) = self.machine_readiness_by_instance.get(&scoped_key) {
            return scoped.as_slice();
        }
        if m.is_local_owner(self.self_daemon_id()) && self.machine_readiness_by_instance.is_empty()
        {
            return self.machine_readiness.as_slice();
        }
        &[]
    }

    /// Returns all pending Decisions targeting `m` (by unique key, subject, or tracked Operation).
    #[must_use]
    pub(crate) fn decisions_for_machine(&self, m: &MachineInfo) -> Vec<&DecisionItem> {
        let unique_key = m.unique_key();
        let suffix = format!("/{}", m.name);
        let duplicate_machine = self
            .machines
            .iter()
            .filter(|other| other.machine == m.machine)
            .count()
            > 1;
        let is_local = m.is_local_owner(self.self_daemon_id());
        self.decisions
            .iter()
            .filter(|d| {
                if d.is_code_entry() {
                    return false;
                }
                if let Some(op) = self.operations.iter().find(|op| op.id == d.operation)
                    && let Some(op_machine) = op.machine.as_deref()
                {
                    if op_machine == unique_key {
                        return true;
                    }
                    if op_machine.contains(':') {
                        return false;
                    }
                    return op_target_matches_machine(op_machine, m, is_local);
                }
                if d.subject == unique_key || d.subject == m.key {
                    return true;
                }
                if duplicate_machine && !is_local {
                    return false;
                }
                d.subject == m.machine || d.subject == m.name || d.subject.ends_with(&suffix)
            })
            .collect()
    }

    /// Computes live transitional activity for `m` so buttons and row pills react immediately.
    #[must_use]
    pub(crate) fn machine_activity(&self, m: &MachineInfo) -> Option<MachineActivity> {
        let unique_key = m.unique_key();
        let is_local = m.is_local_owner(self.self_daemon_id());
        let matching_op = self.operations.iter().find(|op| {
            !op.terminal
                && op.capability != sw_names::MACHINE_FORWARD_V1
                && op
                    .machine
                    .as_deref()
                    .is_some_and(|target| op_target_matches_machine(target, m, is_local))
        });

        if let Some(dec) = self.decisions_for_machine(m).first().copied() {
            let (_, gerund) = machine_transition_verb(&dec.action);
            return Some(MachineActivity {
                pill: "Needs approval".into(),
                detail: format!("{gerund} paused — confirm or reject below."),
                operation_id: matching_op
                    .map(|op| op.id.clone())
                    .or_else(|| Some(dec.operation.clone())),
                capability: dec.action.clone(),
                needs_approval: true,
                cancel_requested: matching_op.is_some_and(|op| op.cancel_requested),
            });
        }

        if let Some(op) = matching_op {
            let (short_pill, gerund) = machine_transition_verb(&op.capability);
            let waiting = op.state.eq_ignore_ascii_case("waiting");
            let pill = if op.cancel_requested {
                "Cancelling…".into()
            } else if waiting {
                "Needs approval".into()
            } else {
                short_pill.into()
            };
            let trail = if op.stages.is_empty() {
                crate::format::format_operation_stage(&op.state).unwrap_or_else(|| op.state.clone())
            } else {
                crate::format::format_operation_stages(&op.stages)
            };
            let owner_ctx = op.context.as_deref().unwrap_or_else(|| m.context_label());
            let owner_host = if is_local {
                m.host.as_str()
            } else {
                op.owner_label.as_deref().unwrap_or(m.host.as_str())
            };
            let detail = if op.cancel_requested {
                format!(
                    "Cancelling {} ({}) · {} · {}…",
                    op.summary, op.state, owner_ctx, owner_host
                )
            } else if waiting {
                format!(
                    "{gerund} paused awaiting confirmation ({trail}) · {owner_ctx} · {owner_host}."
                )
            } else {
                format!("{gerund}… ({trail}) · {owner_ctx} · {owner_host}")
            };
            return Some(MachineActivity {
                pill,
                detail,
                operation_id: Some(op.id.clone()),
                capability: op.capability.clone(),
                needs_approval: waiting,
                cancel_requested: op.cancel_requested,
            });
        }

        let pending_cap = self.pending_machine_submits.get(&unique_key).or_else(|| {
            self.pending_machine_submits
                .iter()
                .find(|(k, _)| op_target_matches_machine(k, m, is_local))
                .map(|(_, cap)| cap)
        });
        if let Some(cap) = pending_cap {
            let (short_pill, gerund) = machine_transition_verb(cap);
            return Some(MachineActivity {
                pill: short_pill.into(),
                detail: format!("{gerund} — contacting daemon…"),
                operation_id: None,
                capability: cap.clone(),
                needs_approval: false,
                cancel_requested: false,
            });
        }

        None
    }

    /// Computes live transitional activity for Work VPN actions so VPN matches Machines UX.
    #[must_use]
    pub(crate) fn vpn_activity(&self) -> Option<VpnActivity> {
        let matching_op = self
            .operations
            .iter()
            .find(|op| !op.terminal && op.capability.starts_with("vpn."));

        if let Some(code_dec) = self.pending_code_decision() {
            return Some(VpnActivity {
                pill: "Needs code".into(),
                detail: "Enter the one-time MFA verification code above to continue.".into(),
                operation_id: matching_op
                    .map(|op| op.id.clone())
                    .or_else(|| Some(code_dec.operation.clone())),
                capability: code_dec.action.clone(),
                needs_code: true,
                cancel_requested: matching_op.is_some_and(|op| op.cancel_requested),
            });
        }

        if let Some(op) = matching_op {
            let (short_pill, gerund) = vpn_transition_verb(&op.capability);
            let pill = if op.cancel_requested {
                "Cancelling…".into()
            } else {
                short_pill.into()
            };
            let detail = if op.cancel_requested {
                format!("Cancelling {}…", op.summary)
            } else {
                format!("{gerund}…")
            };
            return Some(VpnActivity {
                pill,
                detail,
                operation_id: Some(op.id.clone()),
                capability: op.capability.clone(),
                needs_code: false,
                cancel_requested: op.cancel_requested,
            });
        }

        if let Some(cap) = &self.pending_vpn_submit {
            let (short_pill, gerund) = vpn_transition_verb(cap);
            return Some(VpnActivity {
                pill: short_pill.into(),
                detail: format!("{gerund} — contacting daemon…"),
                operation_id: None,
                capability: cap.clone(),
                needs_code: false,
                cancel_requested: false,
            });
        }

        None
    }

    /// Validates a one-shot MFA code before clearing the input buffer and submitting.
    pub(crate) fn submit_code_answer(&mut self, operation: &str, attempt: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot submit verification code.");
            return;
        }
        let is_profile_connect = self
            .decisions
            .iter()
            .find(|d| d.operation == operation)
            .is_some_and(|d| d.action == sw_names::VPN_PROFILE_CONNECT_V1);
        let raw = self.code_input.text.trim();
        let cleaned: String = if raw
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '-')
        {
            raw.chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .collect()
        } else {
            raw.to_owned()
        };
        let valid = if is_profile_connect {
            cleaned.len() >= 4
                && cleaned.len() <= 128
                && !cleaned
                    .chars()
                    .any(|c| matches!(c, '\r' | '\n' | '\0' | '"' | '\\'))
        } else {
            cleaned.len() == 6 && cleaned.bytes().all(|b| b.is_ascii_digit())
        };
        let key = (operation.to_owned(), attempt.to_owned());
        if !valid {
            let msg = if is_profile_connect {
                "Enter your 2FA verification code (4–128 characters)."
            } else {
                "Enter a 6-digit numeric code from your authenticator app."
            };
            self.decision_errors.insert(key, msg.into());
            return;
        }
        self.decision_errors.remove(&key);
        self.code_input = TextEdit::default();
        let arguments_json = serde_json::json!({ "code": cleaned }).to_string();
        if let Some(backend) = &self.backend {
            if backend.send(BackendCommand::AnswerDecision {
                operation: operation.to_owned(),
                attempt: attempt.to_owned(),
                arguments_json,
                is_auto: false,
            }) {
                self.pending_decision_answers.insert(operation.to_owned());
            } else {
                let msg = "Daemon worker stopped; verification code was not sent.".to_owned();
                self.decision_errors.insert(key, msg.clone());
                self.set_error(msg);
            }
        } else {
            self.decisions.retain(|d| d.operation != operation);
            self.set_toast("Verification code submitted");
        }
    }

    /// Returns the local OS principal (`user@host`) when a real non-localhost hostname is known.
    ///
    /// Never reads `saved-approvals.yaml`, which may hold stale or foreign principals.
    #[must_use]
    pub(crate) fn known_local_principal() -> Option<String> {
        let p = crate::host_approvals::infer_local_principal();
        let trimmed = p.trim();
        (!trimmed.is_empty() && !trimmed.ends_with("@localhost")).then(|| trimmed.to_owned())
    }

    /// True when `addressed_to` names a principal that differs from a known local principal.
    #[must_use]
    pub(crate) fn principal_differs(addressed_to: Option<&str>, local: Option<&str>) -> bool {
        let (Some(target), Some(local)) = (addressed_to.map(str::trim), local.map(str::trim))
        else {
            return false;
        };
        !target.is_empty() && !local.is_empty() && !target.eq_ignore_ascii_case(local)
    }

    /// True when `dec` names a target principal (`to`) that differs from this host's OS principal.
    #[must_use]
    pub(crate) fn is_addressed_to_other_principal(&self, dec: &DecisionItem) -> bool {
        Self::principal_differs(
            dec.addressed_to.as_deref(),
            Self::known_local_principal().as_deref(),
        )
    }

    /// Evaluates newly arrived Decisions against Desktop's client-side `auto_approve` preference.
    ///
    /// MFA (`CodeEntry`), unknown interactions, errored/failed attempts, and asks addressed to
    /// another host's principal are never auto-approved.
    pub(crate) fn apply_desktop_auto_approve(&mut self) {
        if self.auto_approve == AutoApproveMode::Off || !self.is_live() {
            return;
        }
        let local_principal = Self::known_local_principal();
        let mut to_answer: Vec<(String, String, String, String)> = Vec::new();
        for dec in &self.decisions {
            let attempt_key = (dec.operation.clone(), dec.attempt_key().to_owned());
            if self.auto_answered_ops.contains(&dec.operation)
                || self.auto_in_flight_ops.contains(&dec.operation)
                || self.pending_decision_answers.contains(&dec.operation)
                || self.auto_failed_attempts.contains(&attempt_key)
                || self.decision_errors.contains_key(&attempt_key)
                || Self::principal_differs(dec.addressed_to.as_deref(), local_principal.as_deref())
            {
                continue;
            }
            let triggered = self.triggered_operations.contains(&dec.operation)
                || self.triggered_operations.contains(&dec.tree_root);
            if let Some(args_json) = self.auto_approve.auto_answer_json_for(
                dec,
                triggered,
                self.auto_approve_save_always,
            ) {
                let label = format!("{} ({})", human_capability_title(&dec.action), dec.subject);
                to_answer.push((
                    dec.operation.clone(),
                    dec.attempt_key().to_owned(),
                    args_json,
                    label,
                ));
            }
        }
        if to_answer.is_empty() {
            return;
        }
        for (op_id, attempt, arguments_json, label) in to_answer {
            if let Some(backend) = &self.backend {
                if backend.send(BackendCommand::AnswerDecision {
                    operation: op_id.clone(),
                    attempt: attempt.clone(),
                    arguments_json,
                    is_auto: true,
                }) {
                    self.auto_in_flight_ops.insert(op_id.clone());
                    self.pending_decision_answers.insert(op_id);
                    self.set_toast(format!("Auto-approving: {label}…"));
                } else {
                    let key = (op_id, attempt);
                    self.auto_failed_attempts.insert(key.clone());
                    self.decision_errors
                        .insert(key, "Daemon worker stopped; reply was not sent.".into());
                }
            } else {
                self.auto_answered_ops.insert(op_id.clone());
                self.decisions.retain(|d| d.operation != op_id);
                self.set_toast(format!("Auto-approved: {label}"));
            }
        }
    }
}

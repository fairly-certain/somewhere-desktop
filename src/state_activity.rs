//! Derived activity, filtering, scoped readiness, and desktop auto-approval logic on `AppState`.

use rune::TextEdit;

use crate::backend::BackendCommand;
use crate::format::{human_capability_title, machine_transition_verb, vpn_transition_verb};
use crate::model::{DecisionItem, MachineActivity, MachineInfo, ReadinessStep, VpnActivity};
use crate::prefs::AutoApproveMode;
use crate::state::AppState;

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
        format!(
            "Somewhere Desktop diagnostics\nOS: {}\nContext: {}\nDaemon status: {}\nDaemon ID: {daemon_id}\nBuild: {build}\nContract: {contract}\nSocket: {}\nMachines: {}/{} running\nVPN: {} ({})\nDesktop auto-approve: {}",
            self.capabilities.os.label(),
            self.context_name,
            self.daemon_status.label(),
            self.socket_path,
            self.running_machine_count(),
            self.machines.len(),
            if self.vpn.state.is_empty() {
                "unknown"
            } else {
                &self.vpn.state
            },
            if self.vpn.placement.is_empty() {
                "-"
            } else {
                &self.vpn.placement
            },
            self.auto_approve.badge_label(),
        )
    }

    /// Returns the unfiltered full-fleet machine shortlist for Overview (running first, then name).
    #[must_use]
    pub(crate) fn overview_machines(&self) -> Vec<&MachineInfo> {
        let mut items: Vec<&MachineInfo> = self.machines.iter().collect();
        items.sort_by(|a, b| {
            b.is_running()
                .cmp(&a.is_running())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.owner.cmp(&b.owner))
        });
        items
    }

    /// Returns machines matching the current search query and status filter (running first).
    #[must_use]
    pub(crate) fn filtered_machines(&self) -> Vec<&MachineInfo> {
        let query = self.machine_search_input.text.trim().to_ascii_lowercase();
        let mut items: Vec<&MachineInfo> = self
            .machines
            .iter()
            .filter(|m| {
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
                    || peer.contains(&query)
                    || m.provider.to_ascii_lowercase().contains(&query)
                    || m.provider_instance.to_ascii_lowercase().contains(&query)
                    || m.ticket
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&query))
            })
            .collect();
        items.sort_by(|a, b| {
            b.is_running()
                .cmp(&a.is_running())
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
        self.confirm_action = None;
    }

    /// Returns readiness steps scoped to `m.provider_instance` (falling back to global only when
    /// no instance-scoped checks have been recorded yet).
    #[must_use]
    pub(crate) fn readiness_for_machine(&self, m: &MachineInfo) -> &[ReadinessStep] {
        if let Some(scoped) = self.machine_readiness_by_instance.get(&m.provider_instance) {
            return scoped.as_slice();
        }
        if self.machine_readiness_by_instance.is_empty() {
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
                let op_matches = self.operations.iter().any(|op| {
                    op.id == d.operation
                        && (op.machine.as_deref() == Some(unique_key.as_str())
                            || (!duplicate_machine
                                && op.machine.as_deref() == Some(m.machine.as_str())))
                });
                if op_matches {
                    return true;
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
        let matching_op = self.operations.iter().find(|op| {
            !op.terminal
                && op.capability != sw_names::MACHINE_FORWARD_V1
                && (op.machine.as_deref() == Some(unique_key.as_str())
                    || (op.machine.as_deref() == Some(m.machine.as_str())
                        && m.is_local_owner(self.self_daemon_id())))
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
                op.state.clone()
            } else {
                op.stages.join(" → ")
            };
            let detail = if op.cancel_requested {
                format!("Cancelling {} ({})…", op.summary, op.state)
            } else if waiting {
                format!("{gerund} paused awaiting confirmation ({trail}).")
            } else {
                format!("{gerund}… ({trail})")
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

        if let Some(cap) = self.pending_machine_submits.get(&unique_key) {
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
        if !valid {
            let msg = if is_profile_connect {
                "Enter your 2FA verification code (4–128 characters)."
            } else {
                "Enter a 6-digit numeric code from your authenticator app."
            };
            self.decision_errors
                .insert(operation.to_owned(), msg.into());
            return;
        }
        self.decision_errors.remove(operation);
        self.code_input = TextEdit::default();
        let arguments_json = serde_json::json!({ "code": cleaned }).to_string();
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
            self.set_toast("Verification code submitted");
        }
    }

    /// Evaluates newly arrived Decisions against Desktop's client-side `auto_approve` preference.
    ///
    /// MFA (`CodeEntry`) and unknown interactions are never auto-approved. Cards remain visible
    /// in a sending state until the daemon acknowledges acceptance (no silent disappearance on error).
    pub(crate) fn apply_desktop_auto_approve(&mut self) {
        if self.auto_approve == AutoApproveMode::Off || !self.is_live() {
            return;
        }
        let mut to_answer: Vec<(String, String, String, String)> = Vec::new();
        for dec in &self.decisions {
            if self.auto_answered_ops.contains(&dec.operation)
                || self.auto_in_flight_ops.contains(&dec.operation)
                || self.pending_decision_answers.contains(&dec.operation)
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
                self.auto_in_flight_ops.insert(op_id.clone());
                self.pending_decision_answers.insert(op_id.clone());
                backend.send(BackendCommand::AnswerDecision {
                    operation: op_id,
                    attempt,
                    arguments_json,
                    is_auto: true,
                });
                self.set_toast(format!("Auto-approving: {label}…"));
            } else {
                self.auto_answered_ops.insert(op_id.clone());
                self.decisions.retain(|d| d.operation != op_id);
                self.set_toast(format!("Auto-approved: {label}"));
            }
        }
    }
}

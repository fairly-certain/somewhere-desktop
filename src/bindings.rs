//! Data models, status formatting, query helpers, and Intent dispatch for host folders
//! (`hostdir`), attached ports (`_observed`), directed service bindings, and witnesses.

use rune::TextEdit;

use crate::ingress::{IngressEndpointRow, endpoint_matches_machine};
use crate::platform::HostOs;
use crate::state::AppState;

/// Selection key prefix for standalone attached-port groups in the Machines list.
pub(crate) const ATTACHED_SELECTION_PREFIX: &str = "attached:";

/// One recorded incarnation transition on a [`ServiceBindingRow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncarnationTransitionRow {
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    pub(crate) at: String,
}

/// One directed, both-end-fenced service binding folded from `sw://views/bindings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceBindingRow {
    pub(crate) key: String,
    pub(crate) source: String,
    pub(crate) authority: String,
    pub(crate) binding_id: String,
    pub(crate) consumer_scope: String,
    pub(crate) consumer_generation: Option<String>,
    pub(crate) listen_port: u16,
    pub(crate) listen_url: String,
    pub(crate) provider_instance: String,
    pub(crate) machine: String,
    pub(crate) machine_generation: Option<String>,
    pub(crate) service: String,
    pub(crate) target_port: u16,
    pub(crate) host_rewrite: String,
    pub(crate) mode: String,
    pub(crate) pinned_incarnation: Option<String>,
    pub(crate) observed_incarnation: Option<String>,
    pub(crate) status: String,
    pub(crate) last_error: Option<String>,
    pub(crate) shared_target: bool,
    pub(crate) consumer_count: usize,
    pub(crate) tap_enabled: bool,
    pub(crate) fixture_ref: Option<String>,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) transitions: Vec<IncarnationTransitionRow>,
}

impl ServiceBindingRow {
    #[must_use]
    pub(crate) fn is_local_owner(&self, self_daemon_id: Option<&str>) -> bool {
        if self.source.contains('/') {
            return false;
        }
        if let Some(self_id) = self_daemon_id
            && !self.authority.is_empty()
            && !self.authority.eq_ignore_ascii_case("local")
            && !self.authority.eq_ignore_ascii_case(self_id)
            && self.authority.starts_with("dmn_")
        {
            return false;
        }
        true
    }

    #[must_use]
    pub(crate) fn is_pinned(&self) -> bool {
        self.mode.eq_ignore_ascii_case("pin")
    }

    #[must_use]
    pub(crate) fn is_broken(&self) -> bool {
        matches!(
            self.status.as_str(),
            "incarnation_mismatch" | "target_stopped" | "unavailable"
        )
    }
}

/// Structured epistemic witness result returned by `ingress.witness.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceWitnessView {
    pub(crate) epistemic_status: String,
    pub(crate) reason: String,
    pub(crate) binding_id: Option<String>,
    pub(crate) consumer_scope: Option<String>,
    pub(crate) target_endpoint: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) pinned_incarnation: Option<String>,
    pub(crate) observed_incarnation: Option<String>,
    pub(crate) incarnation_match: Option<bool>,
    pub(crate) shared_target: bool,
    pub(crate) consumer_count: usize,
    pub(crate) request_nonce: String,
    pub(crate) probe_status: Option<u16>,
    pub(crate) responding_revision: Option<String>,
    pub(crate) echoed_nonce: Option<String>,
    pub(crate) expected_revision: Option<String>,
    pub(crate) revision_match: Option<bool>,
    pub(crate) fixture_ref: Option<String>,
    pub(crate) responding_fixture_ref: Option<String>,
    pub(crate) fixture_match: Option<bool>,
    pub(crate) observed_at: String,
    pub(crate) source: String,
}

/// Returns `(label, is_warning)` for non-active binding statuses.
///
/// `active` returns `None` intentionally so the UI never infers a green "healthy" badge
/// from stored status alone.
#[must_use]
pub(crate) fn binding_status_display(status: &str) -> Option<(&'static str, bool)> {
    match status {
        "active" => None,
        "incarnation_mismatch" => Some(("Backend restarted", true)),
        "target_stopped" => Some(("Backend unavailable", true)),
        "unavailable" => Some(("Address in use", true)),
        _ => None,
    }
}

/// Formats a truthful plain-language label for a witness check result.
#[must_use]
pub(crate) fn witness_status_label(w: &ServiceWitnessView) -> String {
    match w.epistemic_status.as_str() {
        "independently_confirmed" => "Confirmed".into(),
        "observed" => match w.probe_status {
            Some(200..=299) | None => "Answered, not confirmed".into(),
            Some(410) => "Refused: backend restarted".into(),
            Some(code) => format!("Answered with HTTP {code}"),
        },
        "declared" => "Not checked".into(),
        _ => "No answer".into(),
    }
}

/// Group of standalone `_observed` endpoints that do not match any row in `machines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachedPortGroup {
    pub(crate) key: String,
    pub(crate) owner: String,
    pub(crate) machine: String,
    pub(crate) local: bool,
    pub(crate) endpoints: Vec<IngressEndpointRow>,
}

/// Local endpoint candidate shown in the **Connect backend...** picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindTargetOption {
    pub(crate) key: String,
    pub(crate) machine: String,
    pub(crate) service: String,
    pub(crate) port: u16,
    pub(crate) observed: bool,
    pub(crate) incarnation: Option<String>,
}

/// Form state for **Add folder...** (`machine.enroll.v1`).
#[derive(Debug, Clone, Default)]
pub(crate) struct AddFolderForm {
    pub(crate) open: bool,
    pub(crate) path: TextEdit,
    pub(crate) name: TextEdit,
    pub(crate) routes: TextEdit,
}

/// One local listening TCP port discovered on demand by `ingress.listeners.observe.v1`.
///
/// Never exposes process argv or environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalListenerItem {
    pub(crate) port: u16,
    pub(crate) pid: u32,
    pub(crate) process_name: String,
    pub(crate) cwd: Option<String>,
    pub(crate) incarnation: Option<String>,
    pub(crate) attached: bool,
    pub(crate) attached_machine: Option<String>,
    pub(crate) attached_service: Option<String>,
}

impl LocalListenerItem {
    /// Optional DNS-safe folder label suggestion derived from the last segment of `cwd`.
    ///
    /// Used only when the user's `Name` field is blank; never infers ownership.
    #[must_use]
    pub(crate) fn suggested_label(&self) -> Option<String> {
        let cwd = self.cwd.as_deref()?.trim();
        if cwd.is_empty() {
            return None;
        }
        let tail = cwd
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()?;
        let label = crate::ingress::sanitize_dns_label(tail);
        (!label.is_empty()).then_some(label)
    }
}

/// Form state for **Attach port...** (`ingress.attach.v1`).
#[derive(Debug, Clone, Default)]
pub(crate) struct AttachPortForm {
    pub(crate) open: bool,
    pub(crate) name: TextEdit,
    pub(crate) service: TextEdit,
    pub(crate) port: TextEdit,
    pub(crate) host_rewrite_localhost: bool,
    pub(crate) scanning: bool,
    pub(crate) scanned_once: bool,
    pub(crate) discovered: Vec<LocalListenerItem>,
}

/// Grouped interactive forms for folder enrolment, port attachment, and backend wiring.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaneForms {
    pub(crate) add_folder: AddFolderForm,
    pub(crate) attach_port: AttachPortForm,
    pub(crate) connect_backend: ConnectBackendForm,
}

/// Form state for **Connect backend...** (`ingress.bind.v1`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ConnectBackendForm {
    pub(crate) open: bool,
    pub(crate) target_key: String,
    pub(crate) consumer_scope: TextEdit,
    pub(crate) mode_pin: bool,
    pub(crate) listen_port: TextEdit,
    pub(crate) target_port_override: Option<u16>,
}

fn binding_matches_owner(
    b: &ServiceBindingRow,
    is_local: bool,
    owner: &str,
    self_id: Option<&str>,
) -> bool {
    let b_local = b.is_local_owner(self_id);
    if b_local != is_local {
        return false;
    }
    if b_local {
        return true;
    }
    if let Some((src_peer, _)) = b.source.split_once('/')
        && !owner.is_empty()
        && src_peer.eq_ignore_ascii_case(owner)
    {
        return true;
    }
    !owner.is_empty() && b.authority.eq_ignore_ascii_case(owner)
}

fn normalize_folder_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .rsplit_once('/')
        .map_or(trimmed, |(_, tail)| tail.trim())
}

impl AppState {
    /// Applies a fresh `bindings` View snapshot and clears cached witnesses whenever a binding's
    /// observed or pinned incarnation changes (or when the binding disappears).
    pub(crate) fn apply_bindings(&mut self, bindings: Vec<ServiceBindingRow>) -> bool {
        let mut changed = false;
        let before_len = self.binding_witnesses.len();
        self.binding_witnesses.retain(|id, witness| {
            let Some(binding) = bindings.iter().find(|b| b.binding_id == *id) else {
                return false;
            };
            witness.observed_incarnation == binding.observed_incarnation
                && witness.pinned_incarnation == binding.pinned_incarnation
        });
        if self.binding_witnesses.len() != before_len {
            changed = true;
        }
        if self.bindings != bindings {
            self.bindings = bindings;
            changed = true;
        }
        changed
    }

    /// Returns standalone `_observed` endpoint groups not matched by any machine or folder row.
    #[must_use]
    pub(crate) fn standalone_attached_groups(&self) -> Vec<AttachedPortGroup> {
        let self_id = self.self_daemon_id();
        let mut groups: Vec<AttachedPortGroup> = Vec::new();
        for ep in &self.ingress_endpoints {
            if !ep.observed {
                continue;
            }
            if self
                .machines
                .iter()
                .any(|m| endpoint_matches_machine(ep, m, self_id))
            {
                continue;
            }
            let local = ep.is_local_owner(self_id);
            let owner = if local {
                self_id.unwrap_or("local").to_owned()
            } else if !ep.authority.is_empty() {
                ep.authority.clone()
            } else {
                ep.source
                    .split_once('/')
                    .map_or(ep.source.as_str(), |(p, _)| p)
                    .to_owned()
            };
            let key = format!("{ATTACHED_SELECTION_PREFIX}{owner}:{}", ep.machine);
            if let Some(group) = groups.iter_mut().find(|g| g.key == key) {
                group.endpoints.push(ep.clone());
            } else {
                groups.push(AttachedPortGroup {
                    key,
                    owner,
                    machine: ep.machine.clone(),
                    local,
                    endpoints: vec![ep.clone()],
                });
            }
        }
        groups.sort_by(|a, b| {
            b.local
                .cmp(&a.local)
                .then_with(|| a.owner.cmp(&b.owner))
                .then_with(|| a.machine.cmp(&b.machine))
        });
        groups
    }

    #[must_use]
    pub(crate) fn selected_attached_group(&self) -> Option<AttachedPortGroup> {
        let sel = self.selected_attached_port.as_deref()?;
        self.standalone_attached_groups()
            .into_iter()
            .find(|g| g.key == sel)
    }

    /// Returns bindings consumed by `scope_name` on the given owner.
    #[must_use]
    pub(crate) fn bindings_consumed_by(
        &self,
        scope_name: &str,
        is_local: bool,
        owner: &str,
    ) -> Vec<&ServiceBindingRow> {
        let scope = scope_name.trim();
        if scope.is_empty() {
            return Vec::new();
        }
        let self_id = self.self_daemon_id();
        self.bindings
            .iter()
            .filter(|b| {
                binding_matches_owner(b, is_local, owner, self_id)
                    && b.consumer_scope.eq_ignore_ascii_case(scope)
            })
            .collect()
    }

    /// Returns bindings targeting the given machine/folder on the given owner (for **Used by**).
    #[must_use]
    pub(crate) fn bindings_targeting(
        &self,
        machine_name: &str,
        machine_qualified: &str,
        is_local: bool,
        owner: &str,
    ) -> Vec<&ServiceBindingRow> {
        let self_id = self.self_daemon_id();
        self.bindings
            .iter()
            .filter(|b| {
                binding_matches_owner(b, is_local, owner, self_id)
                    && (b.machine.eq_ignore_ascii_case(machine_name)
                        || (!machine_qualified.is_empty()
                            && b.machine.eq_ignore_ascii_case(machine_qualified)))
            })
            .collect()
    }

    /// Lists all local running endpoints usable as targets for **Connect backend...**.
    #[must_use]
    pub(crate) fn local_bind_targets(&self) -> Vec<BindTargetOption> {
        let self_id = self.self_daemon_id();
        let mut out: Vec<BindTargetOption> = self
            .ingress_endpoints
            .iter()
            .filter(|ep| ep.is_local_owner(self_id) && ep.state.eq_ignore_ascii_case("running"))
            .map(|ep| BindTargetOption {
                key: ep.key.clone(),
                machine: ep.machine.clone(),
                service: ep.service.clone(),
                port: ep.port,
                observed: ep.observed,
                incarnation: ep.incarnation.clone(),
            })
            .collect();
        out.sort_by(|a, b| {
            a.machine
                .cmp(&b.machine)
                .then_with(|| a.service.cmp(&b.service))
                .then_with(|| a.port.cmp(&b.port))
        });
        out
    }

    /// Returns whether **Pin to this process** is supported for `target` on this host OS.
    ///
    /// On macOS, attached ports without an observed incarnation cannot detect process restarts.
    #[must_use]
    pub(crate) fn can_pin_target(&self, target: &BindTargetOption) -> bool {
        !(self.capabilities.os == HostOs::MacOs && target.observed && target.incarnation.is_none())
    }

    pub(crate) fn submit_machine_enroll(
        &mut self,
        path: &str,
        name: Option<&str>,
        routes: &[String],
    ) {
        let path_trimmed = path.trim();
        let derived_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                std::path::Path::new(path_trimmed)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(crate::ingress::sanitize_dns_label)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "folder".into())
            });
        let mut payload = serde_json::json!({
            "name": derived_name,
            "path": path_trimmed,
        });
        let clean_routes: Vec<String> = routes
            .iter()
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty())
            .collect();
        if !clean_routes.is_empty() {
            payload["routes"] = serde_json::json!(clean_routes);
        }
        self.submit_intent(
            sw_names::MACHINE_ENROLL_V1,
            payload.to_string(),
            format!("Add folder {derived_name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_remove_folder(&mut self, machine: &str, _instance: &str) {
        let name = normalize_folder_name(machine);
        let payload = serde_json::json!({ "name": name });
        self.submit_intent(
            sw_names::MACHINE_DETACH_V1,
            payload.to_string(),
            format!("Remove folder {name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_attach(
        &mut self,
        name: &str,
        service: &str,
        port: u16,
        host_rewrite_localhost: bool,
    ) {
        let machine = name.trim();
        let svc = service.trim();
        let host_rewrite = if host_rewrite_localhost {
            "localhost"
        } else {
            "preserve"
        };
        let payload = serde_json::json!({
            "machine": machine,
            "service": svc,
            "port": port,
            "host_rewrite": host_rewrite,
        });
        self.submit_intent(
            sw_names::INGRESS_ATTACH_V1,
            payload.to_string(),
            format!("Attach port {machine}/{svc} :{port}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_stop_routing_port(&mut self, name: &str, service: &str) {
        let machine = name.trim();
        let svc = service.trim();
        let payload = serde_json::json!({
            "machine": machine,
            "service": svc,
        });
        self.submit_intent(
            sw_names::INGRESS_DETACH_V1,
            payload.to_string(),
            format!("Stop routing {machine}/{svc}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_bind(
        &mut self,
        machine: &str,
        service: &str,
        consumer_scope: &str,
        pin: bool,
        target_port: Option<u16>,
        listen_port: Option<u16>,
    ) {
        let machine = machine.trim();
        let svc = service.trim();
        let consumer = consumer_scope.trim();
        let mode = if pin { "pin" } else { "follow" };
        let mut payload = serde_json::json!({
            "machine": machine,
            "service": svc,
            "consumer_scope": consumer,
            "mode": mode,
        });
        if let Some(p) = target_port.filter(|p| *p >= 1024) {
            payload["port"] = serde_json::Value::from(p);
        }
        if let Some(lp) = listen_port.filter(|p| *p >= 1024) {
            payload["listen_port"] = serde_json::Value::from(lp);
        }
        self.submit_intent(
            sw_names::INGRESS_BIND_V1,
            payload.to_string(),
            format!("Connect {consumer} to {machine}/{svc}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_rebind(
        &mut self,
        binding_id: &str,
        expected_incarnation: Option<&str>,
        ttl_seconds: Option<u64>,
    ) {
        let id = binding_id.trim();
        let mut payload = serde_json::json!({ "binding_id": id });
        if let Some(inc) = expected_incarnation
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            payload["expected_incarnation"] = serde_json::Value::String(inc.to_owned());
        }
        if let Some(ttl) = ttl_seconds {
            payload["ttl_seconds"] = serde_json::Value::from(ttl);
        }
        let summary = if ttl_seconds.is_some() && expected_incarnation.is_none() {
            format!("Extend backend connection {id}")
        } else {
            format!("Update backend connection {id}")
        };
        self.submit_intent(
            sw_names::INGRESS_REBIND_V1,
            payload.to_string(),
            summary,
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_unbind(&mut self, binding_id: &str) {
        let id = binding_id.trim();
        let payload = serde_json::json!({ "binding_id": id });
        self.submit_intent(
            sw_names::INGRESS_UNBIND_V1,
            payload.to_string(),
            format!("Disconnect {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_witness(&mut self, binding_id: &str) {
        let id = binding_id.trim();
        let payload = serde_json::json!({ "binding_id": id });
        self.submit_intent(
            sw_names::INGRESS_WITNESS_V1,
            payload.to_string(),
            format!("Check backend {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_bindings_observe(&mut self) {
        self.submit_intent(
            sw_names::INGRESS_BINDINGS_OBSERVE_V1,
            "{}".into(),
            "Refresh backend connections",
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_listeners_observe(&mut self) {
        self.lane_forms.attach_port.scanning = true;
        self.submit_intent(
            sw_names::INGRESS_LISTENERS_OBSERVE_V1,
            "{}".into(),
            "Scan local listening ports",
            None,
            None,
        );
    }
}

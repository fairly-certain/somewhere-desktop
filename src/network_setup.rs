//! Owner-only Tailscale setup. Only the versioned projection survives decoding. In
//! particular, login URLs and the host's raw status never enter desktop preferences.

use std::collections::BTreeSet;

use rune::TextEdit;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::backend::BackendCommand;
use crate::state::{AppState, Section};

pub(crate) const ENROLL: &str = sw_names::KERNEL_DAEMON_ENROLL_V1;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Snapshot {
    version: u32,
    pub(crate) local_node_id: String,
    pub(crate) state: String,
    pub(crate) message: String,
    pub(crate) candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) node_id: String,
    pub(crate) dns_name: String,
    pub(crate) state: String,
    pub(crate) message: String,
    online: bool,
    enroll: Option<Enrollment>,
    catalogue_enroll: Option<Enrollment>,
    access_request: Option<Request>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Enrollment {
    pub(crate) key: String,
    pub(crate) arguments: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Request {
    kind: String,
    review_only: bool,
    source_node_id: String,
    destination_node_id: String,
    grant: Value,
}

impl Snapshot {
    pub(crate) fn decode(raw: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct Status {
            network_setup: Snapshot,
        }
        let setup = serde_json::from_str::<Status>(raw).ok()?.network_setup;
        (setup.version == 1).then_some(setup)
    }

    fn account(&self) -> String {
        Sha256::digest(self.local_node_id.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn candidate(&self, id: &str) -> Option<&Candidate> {
        if self.state != "ready"
            || self.local_node_id.is_empty()
            || id.is_empty()
            || id == self.local_node_id
        {
            return None;
        }
        let mut matches = self.candidates.iter().filter(|c| c.node_id == id);
        let candidate = matches.next()?;
        (matches.next().is_none() && !candidate.dns_name.is_empty()).then_some(candidate)
    }

    pub(crate) fn enrollment(&self, id: &str) -> Option<&Enrollment> {
        self.reviewed(id, "authority")
    }

    pub(crate) fn reviewed(&self, id: &str, role: &str) -> Option<&Enrollment> {
        let c = self.candidate(id)?;
        let plan = match role {
            "authority" => c.enroll.as_ref()?,
            "catalogue" => c.catalogue_enroll.as_ref()?,
            _ => return None,
        };
        // Never submit an additional role or a different identity under the displayed
        // consent. A newer grant shape must first get its own explanation.
        (c.online
            && c.state == "available"
            && !plan.key.is_empty()
            && plan.arguments
                == json!({
                    "peer": c.dns_name, "roles": [role], "identity": "new",
                    "selection": {"local_node_id": self.local_node_id, "node_id": id}
                }))
        .then_some(plan)
    }

    /// The server rotates retry keys. A fresh key is safe only for identical arguments.
    pub(crate) fn refreshed_key(&self, plan: &Enrollment) -> Option<String> {
        let id = plan.arguments.pointer("/selection/node_id")?.as_str()?;
        ["authority", "catalogue"]
            .into_iter()
            .filter_map(|role| self.reviewed(id, role))
            .find(|fresh| fresh.arguments == plan.arguments)
            .map(|fresh| fresh.key.clone())
    }

    pub(crate) fn grant(&self, id: &str) -> Option<String> {
        let candidate = self.candidate(id)?;
        if !candidate.online || !matches!(candidate.state.as_str(), "available" | "enrolled") {
            return None;
        }
        let request = candidate.access_request.as_ref()?;
        if request.kind != "tailscale_peer"
            || !request.review_only
            || request.source_node_id != self.local_node_id
            || request.destination_node_id != id
            || !request.grant.is_object()
        {
            return None;
        }
        serde_json::to_string_pretty(&request.grant).ok()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NetworkSetup {
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) checked: bool,
    pub(crate) expanded: bool,
    pub(crate) search: TextEdit,
    pub(crate) selected: Option<String>,
    pub(crate) dismissed: BTreeSet<String>,
    pub(crate) submitting: Option<String>,
    pub(crate) operation: Option<String>,
}

impl NetworkSetup {
    #[cfg(test)]
    pub(crate) fn observe(&mut self, snapshot: Option<Snapshot>) {
        let _ = self.observe_changed(snapshot);
    }

    /// Updates observed Tailscale status and returns `true` only when visible state changed.
    pub(crate) fn observe_changed(&mut self, snapshot: Option<Snapshot>) -> bool {
        let mut changed = !self.checked;
        self.checked = true;
        let old_account = self.snapshot.as_ref().map(|s| &s.local_node_id);
        let new_account = snapshot.as_ref().map(|s| &s.local_node_id);
        if old_account != new_account {
            if !self.search.text.is_empty() {
                changed = true;
            }
            self.search = TextEdit::default();
        }
        if old_account != new_account
            || self
                .selected
                .as_ref()
                .is_some_and(|id| snapshot.as_ref().and_then(|s| s.candidate(id)).is_none())
        {
            if self.selected.is_some() || self.submitting.is_some() || self.operation.is_some() {
                changed = true;
            }
            self.selected = None;
            self.submitting = None;
            self.operation = None;
        }
        if self.snapshot != snapshot {
            self.snapshot = snapshot;
            changed = true;
        }
        changed
    }

    pub(crate) fn offer(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            s.state == "ready"
                && !self.dismissed.contains(&s.account())
                && s.candidates
                    .iter()
                    .any(|peer| s.enrollment(&peer.node_id).is_some())
        })
    }

    pub(crate) fn selected(&self) -> Option<&Candidate> {
        self.snapshot.as_ref()?.candidate(self.selected.as_deref()?)
    }

    pub(crate) fn bind_operation(&mut self, key: &str, operation: String) {
        if self.submitting.as_deref() == Some(key) {
            self.submitting = None;
            self.operation = Some(operation);
        }
    }
}

impl AppState {
    pub(crate) fn open_device_setup(&mut self, tx: &mut rune::Tx) {
        self.set_section(Section::Devices, tx);
        self.network_setup.expanded = true;
        if let Some(worker) = &self.backend {
            worker.send(BackendCommand::RefreshDeviceSeats);
        }
    }

    pub(crate) fn dismiss_device_setup(&mut self) {
        if let Some(s) = &self.network_setup.snapshot {
            self.network_setup.dismissed.insert(s.account());
            self.persist_prefs();
        }
    }

    pub(crate) fn enrollment_busy(&self) -> bool {
        self.network_setup.submitting.is_some()
            || self
                .operations
                .iter()
                .any(|op| Some(&op.id) == self.network_setup.operation.as_ref() && !op.terminal)
    }

    pub(crate) fn connect_device(&mut self, reviewed: &Enrollment) {
        let Some(c) = self.network_setup.selected() else {
            return;
        };
        let Some(snapshot) = &self.network_setup.snapshot else {
            return;
        };
        let catalogue = snapshot
            .reviewed(&c.node_id, "catalogue")
            .is_some_and(|p| p.arguments == reviewed.arguments);
        if !self.is_live()
            || self.enrollment_busy()
            || (!catalogue
                && !snapshot
                    .enrollment(&c.node_id)
                    .is_some_and(|p| p.arguments == reviewed.arguments))
        {
            return;
        }
        let summary = if catalogue {
            format!("Allow {} to read this computer’s fleet", c.dns_name)
        } else {
            format!("Trust {} to provide fleet information", c.dns_name)
        };
        let Some(worker) = &self.backend else { return };
        if worker.send(BackendCommand::ConnectDevice(reviewed.clone(), summary)) {
            self.network_setup.submitting = Some(reviewed.key.clone());
            self.network_setup.operation = None;
        } else {
            self.set_error("Connection worker stopped. Restart Somewhere and try again.");
        }
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> Snapshot {
    let enrollment = |role: &str| {
        json!({
            "key":format!("network-setup-{role}"),
            "arguments":{
                "peer":"linux.example.ts.net", "roles":[role], "identity":"new",
                "selection":{"local_node_id":"nMac", "node_id":"nLinux"}
            }
        })
    };
    let wire = json!({
        "auth_url":"https://sensitive.example.invalid",
        "network_setup":{
            "local_node_id":"nMac", "version":1, "state":"ready", "message":"Choose a computer.",
            "candidates":[{
                "node_id":"nLinux", "dns_name":"linux.example.ts.net", "online":true,
                "state":"available", "message":"Review this computer before connecting.",
                "enroll":enrollment("authority"), "catalogue_enroll":enrollment("catalogue"),
                "access_request":{
                    "kind":"tailscale_peer","review_only":true,
                    "source_node_id":"nMac","destination_node_id":"nLinux",
                    "grant":{"src":["100.64.0.1"],"dst":["100.64.0.2"],"ip":["tcp:7443"]}
                }
            }]
        }
    });
    Snapshot::decode(&wire.to_string()).expect("owner projection")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_explicit_offer_for_the_displayed_role_can_be_submitted() {
        let mut snapshot = fixture();
        assert!(!format!("{snapshot:?}").contains("sensitive.example"));
        let approved = snapshot.enrollment("nLinux").expect("test fixture").clone();
        snapshot.candidates[0]
            .enroll
            .as_mut()
            .expect("test fixture")
            .key = "next".into();
        assert_eq!(snapshot.refreshed_key(&approved).as_deref(), Some("next"));
        assert!(
            snapshot
                .refreshed_key(
                    snapshot
                        .reviewed("nLinux", "catalogue")
                        .expect("test fixture")
                )
                .is_some()
        );
        assert!(snapshot.reviewed("nLinux", "admin").is_none());
        let target = &mut snapshot.candidates[0];
        target.enroll.as_mut().expect("test fixture").arguments["roles"] =
            json!(["authority", "catalogue"]);
        assert!(snapshot.enrollment("nLinux").is_none());
        assert!(snapshot.refreshed_key(&approved).is_none());
        let mut snapshot = fixture();
        snapshot.local_node_id = "nOther".into();
        assert!(snapshot.refreshed_key(&approved).is_none());
        assert!(snapshot.grant("nLinux").is_none());
        let mut snapshot = fixture();
        snapshot.candidates[0].online = false;
        assert!(snapshot.refreshed_key(&approved).is_none());
        let mut snapshot = fixture();
        snapshot.candidates.push(snapshot.candidates[0].clone());
        assert!(snapshot.refreshed_key(&approved).is_none());
        assert!(snapshot.grant("nLinux").is_none());
        assert!(Snapshot::decode(r#"{"backend_state":"Running"}"#).is_none());
        assert!(Snapshot::decode(r#"{"network_setup":{"version":2,"local_node_id":"","state":"ready","message":"","candidates":[]}}"#).is_none());
    }

    #[test]
    fn dismissal_survives_reload_for_only_this_account_and_stale_callbacks_are_ignored() {
        let dir = tempfile::tempdir().expect("test fixture");
        let file = dir.path().join("prefs.json");
        let mut app = AppState::scene_overview();
        app.prefs_path = Some(file.clone());
        app.network_setup.observe(Some(fixture()));
        assert!(app.network_setup.offer());
        app.dismiss_device_setup();
        let mut setup = NetworkSetup {
            dismissed: crate::prefs::load_prefs(&file).dismissed_network_accounts,
            ..Default::default()
        };
        let stored = std::fs::read_to_string(file).expect("test fixture");
        assert!(!stored.contains("nMac") && !stored.contains("linux.example"));
        assert!(setup.observe_changed(Some(fixture())));
        assert!(
            !setup.observe_changed(Some(fixture())),
            "identical Tailscale snapshot must not trigger UI rebuild"
        );
        assert!(!setup.offer());
        setup.selected = Some("nLinux".into());
        setup.submitting = Some("old".into());
        let mut other = fixture();
        other.local_node_id = "nOther".into();
        other.candidates[0]
            .enroll
            .as_mut()
            .expect("test fixture")
            .arguments["selection"]["local_node_id"] = json!("nOther");
        setup.observe(Some(other));
        setup.bind_operation("old", "op_old".into());
        assert!(setup.operation.is_none());
        assert!(setup.selected.is_none());
        assert!(setup.offer());
    }

    #[test]
    fn export_copies_only_the_selected_grant_for_review() {
        let mut setup = fixture();
        assert_eq!(
            serde_json::from_str::<Value>(&setup.grant("nLinux").expect("test fixture"))
                .expect("test fixture"),
            json!({"src":["100.64.0.1"],"dst":["100.64.0.2"],"ip":["tcp:7443"]})
        );
        let request = setup.candidates[0]
            .access_request
            .as_mut()
            .expect("test fixture");
        request.review_only = false;
        assert!(setup.grant("nLinux").is_none());
        assert!(setup.grant("nUnknown").is_none());
    }
}

//! Deterministic preview scenes for the Updates section (`--scene updates`) and Fleet
//! Convergence (`--scene fleet-convergence`).

use std::path::PathBuf;

use sw_client_core::{ClientPresence, QuarantineRow, SnoozeRow};

use crate::fleet::{FleetPeer, FleetState};
use crate::model::{DecisionItem, OperationItem};
use crate::state::{AppState, Section};
use crate::updater::InstallMethod;
use crate::updates::UpdatesState;

fn peer(
    daemon: &str,
    name: &str,
    version: &str,
    channel: &str,
    is_self: bool,
    gateway: bool,
) -> FleetPeer {
    FleetPeer {
        daemon: daemon.into(),
        name: name.into(),
        is_self,
        gateway,
        version: Some(version.into()),
        channel: Some(channel.into()),
        manifest_digest: Some(format!("sha256:{}", "4f2a9c".repeat(10))),
        platform: Some("linux-amd64".into()),
        ..FleetPeer::default()
    }
}

fn op(
    id: &str,
    capability: &str,
    state: &str,
    summary: &str,
    error: Option<&str>,
) -> OperationItem {
    OperationItem {
        id: id.into(),
        capability: capability.into(),
        state: state.into(),
        terminal: state != "running",
        cancel_requested: false,
        summary: summary.into(),
        stages: vec![state.into()],
        error: error.map(str::to_owned),
        machine: None,
        context: None,
        owner_label: None,
        forward_port: None,
        forward_listen: None,
        open_when_ready: false,
    }
}

impl AppState {
    /// Updates with a desktop release to stage, a host release, and a privileged step.
    #[must_use]
    pub(crate) fn scene_updates() -> Self {
        let mut s = Self {
            section: Section::Updates,
            ..Self::scene_overview()
        };
        s.updates = UpdatesState::fixture();
        s.updates.reload = None;
        s.updates.self_update.install = InstallMethod::Direct {
            root: PathBuf::from("/home/you/.local/share/somewhere-desktop"),
        };
        s.fleet = fleet_fixture();
        s
    }

    /// Fleet Convergence mid-rollout: drift, a canary choice, a quarantine and a snooze.
    #[must_use]
    pub(crate) fn scene_fleet_convergence() -> Self {
        let mut s = Self::scene_updates();
        s.fleet.show_fleet = true;
        // The local sandbox in the sample belongs to the `vsware` context.
        s.context_name = "vsware".into();
        let snap = &mut s.updates.snapshot;
        snap.clients.push(ClientPresence {
            key: "client:web_1".into(),
            kind: "client".into(),
            client_id: "web_1".into(),
            client_kind: "web".into(),
            version: "1.0.0".into(),
            platform: "web".into(),
            update_driver: "browser".into(),
            compatible: false,
            last_seen: "2026-12-10T12:00:00Z".into(),
            ..ClientPresence::default()
        });
        snap.quarantines.push(QuarantineRow {
            key: "quarantine:0.44.1".into(),
            kind: "quarantine".into(),
            version: "0.44.1".into(),
            quarantined: true,
            reason: "Canary health gate failed: swd did not answer /hello".into(),
            updated_at: "2026-12-09T18:00:00Z".into(),
            ..QuarantineRow::default()
        });
        snap.snoozes.push(SnoozeRow {
            key: "snooze:op_fleet_old".into(),
            kind: "snooze".into(),
            operation: "op_fleet_old".into(),
            until: "2026-12-11T09:00:00Z".into(),
            ..SnoozeRow::default()
        });
        s.operations = vec![
            op(
                "op_fleet_1",
                sw_names::FLEET_CONVERGE_V1,
                "running",
                "Fleet convergence to 0.45.0",
                None,
            ),
            op(
                "op_host_9",
                sw_names::HOST_UPGRADE_V1,
                "failed",
                "Host upgrade to 0.44.1 on nas",
                Some("health gate failed after restart; rolled back to 0.43.2."),
            ),
        ];
        s.decisions = vec![DecisionItem {
            operation: "op_fleet_1".into(),
            tree_root: "op_fleet_1".into(),
            action: sw_names::FLEET_CONVERGE_V1.into(),
            subject: "fleet".into(),
            summary: "Continue to Wave 3 (hosts & bundles)?".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-12-10T12:00:00Z".into(),
            deadline: "2026-12-10T13:00:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "reject".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        }];
        s
    }
}

fn fleet_fixture() -> FleetState {
    let mut fleet = FleetState {
        peers: vec![
            peer("dmn_01studio", "studio", "0.44.0", "stable", true, false),
            peer("dmn_01edge", "edge-gw", "0.45.0", "stable", false, true),
            peer("dmn_01nas", "nas", "0.43.2", "stable", false, false),
        ],
        ..FleetState::default()
    };
    fleet.peers[2].last_error = Some("rolled back from 0.44.1".into());
    fleet.form.canary = crate::fleet::CanaryPick::Host("dmn_01edge".into());
    fleet.form.defer_offline = true;
    fleet
}

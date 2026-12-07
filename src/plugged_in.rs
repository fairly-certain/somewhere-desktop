//! Federated Plugged-In device-seat state folded into `AppState` from `swd`'s `/v1/devices/*`
//! coordinator (which talks to the single-owner local `plugged-in-agent` and relays ephemeral
//! mutually-pinned offers over Tailscale federation).

use std::collections::BTreeMap;
use std::sync::Arc;

use plugged_in_core::{EngineSnapshot, FocusOwner};
use plugged_in_protocol::{
    ActiveScreenSession, ActiveSeatSession, Edge, PermissionKind, PermissionReport,
    PermissionStatus, SeatDescriptor,
};
use serde_json::Value;

use crate::screen_viewer::ScreenViewerState;

/// One enrolled remote Tailscale peer discovered through `swd` (`GET /v1/devices/seats`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FederatedDevicePeer {
    pub(crate) daemon: String,
    pub(crate) display_name: String,
    pub(crate) reachable: bool,
    pub(crate) agent_running: bool,
    pub(crate) readiness: String,
    pub(crate) os: String,
    pub(crate) form_factor: String,
    pub(crate) roles: Vec<String>,
    pub(crate) remembered_edge: Edge,
    pub(crate) error: Option<String>,
}

impl FederatedDevicePeer {
    /// Returns true when this peer advertises the `screen_source` seat role.
    #[must_use]
    pub(crate) fn supports_screen_source(&self) -> bool {
        self.roles.iter().any(|r| r == "screen_source")
    }
}

/// Device-fabric state for the **Devices** section.
#[derive(Debug, Clone)]
pub(crate) struct DevicesState {
    pub(crate) snapshot: Arc<EngineSnapshot>,
    pub(crate) log_tail: Vec<String>,
    pub(crate) local_agent_running: bool,
    pub(crate) local_agent_error: Option<String>,
    pub(crate) local_host_name: String,
    pub(crate) active_session: Option<ActiveSeatSession>,
    pub(crate) active_screen_session: Option<ActiveScreenSession>,
    pub(crate) screen_viewer: ScreenViewerState,
    pub(crate) federated_peers: Vec<FederatedDevicePeer>,
    pub(crate) selected_edges: BTreeMap<String, Edge>,
    pub(crate) permissions: PermissionReport,
    pub(crate) sharing_busy: bool,
    pub(crate) screen_busy: bool,
    /// True only in deterministic fixture scenes so live builds never fabricate transitions.
    pub(crate) scene_preview: bool,
}

impl Default for DevicesState {
    fn default() -> Self {
        Self {
            snapshot: Arc::new(EngineSnapshot::default()),
            log_tail: Vec::new(),
            local_agent_running: false,
            local_agent_error: None,
            local_host_name: "Local Seat".into(),
            active_session: None,
            active_screen_session: None,
            screen_viewer: ScreenViewerState::default(),
            federated_peers: Vec::new(),
            selected_edges: BTreeMap::new(),
            permissions: PermissionReport::default(),
            sharing_busy: false,
            screen_busy: false,
            scene_preview: false,
        }
    }
}

impl DevicesState {
    /// Returns true when an active mutually-pinned KVM peer link is connected.
    #[must_use]
    pub(crate) fn is_connected(&self) -> bool {
        self.active_session.as_ref().is_some_and(|s| s.connected)
            || (self.snapshot.running && self.snapshot.peer_connected)
    }

    /// Returns true when input focus is currently routed to the remote peer.
    #[must_use]
    pub(crate) fn is_remote_focus(&self) -> bool {
        self.active_session.as_ref().is_some_and(|s| s.focus_remote)
            || matches!(self.snapshot.focus, FocusOwner::Remote { .. })
    }

    /// Returns the currently selected edge for `peer_daemon` (falling back to remembered edge).
    #[must_use]
    pub(crate) fn edge_for_peer(&self, peer: &FederatedDevicePeer) -> Edge {
        self.selected_edges
            .get(&peer.daemon)
            .copied()
            .unwrap_or(peer.remembered_edge)
    }

    /// Sets the selected trigger edge for `peer_daemon`.
    pub(crate) fn set_edge_for_peer(&mut self, peer_daemon: &str, edge: Edge) {
        let _prev = self.selected_edges.insert(peer_daemon.to_owned(), edge);
    }

    /// Returns whether focus controls should be interactive.
    #[must_use]
    pub(crate) fn can_control_focus(&self) -> bool {
        (self.is_connected()
            && self
                .active_session
                .as_ref()
                .is_none_or(|s| s.role == "sender"))
            || self.scene_preview
    }

    /// Returns true if `peer` is the authenticated peer of the current active session.
    #[must_use]
    pub(crate) fn is_active_peer(&self, peer: &FederatedDevicePeer) -> bool {
        self.active_session.as_ref().is_some_and(|sess| {
            if let Some(ref did) = sess.peer_daemon_id {
                did == &peer.daemon
            } else {
                sess.peer_label.eq_ignore_ascii_case(&peer.display_name)
                    || sess.peer_label == peer.daemon
            }
        })
    }

    /// Clear stale live session state whenever the daemon or local agent becomes unreachable.
    pub(crate) fn clear_on_refresh_error(&mut self, msg: String) {
        self.local_agent_running = false;
        self.local_agent_error = Some(msg);
        self.active_session = None;
        self.active_screen_session = None;
        self.snapshot = Arc::new(EngineSnapshot::default());
    }

    /// Update local preview focus state strictly in deterministic scene mode.
    pub(crate) fn apply_preview_focus(&mut self, remote: bool) {
        if !self.scene_preview {
            return;
        }
        let target = if remote {
            FocusOwner::Remote {
                edge_normalized: 0.5,
            }
        } else {
            FocusOwner::Local
        };
        let mut next = (*self.snapshot).clone();
        next.focus = target;
        self.snapshot = Arc::new(next);
        if let Some(ref mut sess) = self.active_session {
            sess.focus_remote = remote;
        }
    }

    /// Simulate granting a permission strictly in deterministic fixture scene mode.
    pub(crate) fn apply_preview_permission_grant(&mut self, kind: PermissionKind) {
        if !self.scene_preview {
            return;
        }
        for entry in &mut self.permissions.entries {
            if entry.kind == kind {
                entry.status = PermissionStatus::Granted;
                entry.detail = format!("Granted ({})", entry.title());
            }
        }
    }

    /// Fold raw JSON from `swd`'s `GET /v1/devices/seats` into `DevicesState`.
    pub(crate) fn apply_daemon_seats_json(&mut self, raw: &str) {
        let Ok(root) = serde_json::from_str::<Value>(raw) else {
            self.clear_on_refresh_error("failed to parse /v1/devices/seats JSON".into());
            return;
        };

        if let Some(local) = root.get("local") {
            let running = local
                .get("agent_running")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            self.local_agent_running = running;
            self.local_agent_error = local
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned);

            if !running {
                self.active_session = None;
                self.active_screen_session = None;
                self.snapshot = Arc::new(EngineSnapshot::default());
            } else if let Some(desc_val) = local.get("descriptor") {
                match serde_json::from_value::<SeatDescriptor>(desc_val.clone()) {
                    Ok(desc) => {
                        self.local_host_name = desc.host_name;
                        self.permissions = desc.permissions;
                        self.log_tail = desc.recent_logs;
                        if let Some(ref sess) = desc.active_session {
                            let mut snap = (*self.snapshot).clone();
                            snap.running = true;
                            snap.peer_connected = sess.connected;
                            snap.local_addr = sess.local_addr.parse().ok();
                            snap.peer_addr = sess.peer_addr.as_deref().and_then(|s| s.parse().ok());
                            snap.focus = if sess.focus_remote {
                                FocusOwner::Remote {
                                    edge_normalized: 0.5,
                                }
                            } else {
                                FocusOwner::Local
                            };
                            snap.events_forwarded = sess.events_forwarded;
                            snap.events_injected = sess.events_injected;
                            snap.clipboard_offers = sess.clipboard_offers;
                            snap.wakeup_send_p50_us = sess.wakeup_send_p50_us;
                            snap.wakeup_send_p99_us = sess.wakeup_send_p99_us;
                            snap.return_dead_p50_us = sess.return_dead_p50_us;
                            self.snapshot = Arc::new(snap);
                        } else {
                            self.snapshot = Arc::new(EngineSnapshot::default());
                        }
                        self.active_session = desc.active_session;
                        self.active_screen_session = desc.active_screen_session;
                    }
                    Err(e) => {
                        self.active_session = None;
                        self.active_screen_session = None;
                        self.snapshot = Arc::new(EngineSnapshot::default());
                        self.local_agent_error =
                            Some(format!("failed to decode seat descriptor: {e}"));
                    }
                }
            } else {
                self.active_session = None;
                self.active_screen_session = None;
                self.snapshot = Arc::new(EngineSnapshot::default());
            }
        }

        if let Some(peers_arr) = root.get("peers").and_then(Value::as_array) {
            let mut parsed = Vec::with_capacity(peers_arr.len());
            for row in peers_arr {
                let Some(daemon) = row.get("daemon").and_then(Value::as_str) else {
                    continue;
                };
                let display_name = row
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or(daemon)
                    .to_owned();
                let remembered_edge = parse_edge_str(
                    row.get("remembered_edge")
                        .and_then(Value::as_str)
                        .unwrap_or("left"),
                );
                let roles = row
                    .get("roles")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let peer = FederatedDevicePeer {
                    daemon: daemon.to_owned(),
                    display_name,
                    reachable: row
                        .get("reachable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    agent_running: row
                        .get("agent_running")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    readiness: row
                        .get("readiness")
                        .and_then(Value::as_str)
                        .unwrap_or("unavailable")
                        .to_owned(),
                    os: row
                        .get("os")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned(),
                    form_factor: row
                        .get("form_factor")
                        .and_then(Value::as_str)
                        .unwrap_or("desktop")
                        .to_owned(),
                    roles,
                    remembered_edge,
                    error: row.get("error").and_then(Value::as_str).map(str::to_owned),
                };
                self.selected_edges
                    .entry(peer.daemon.clone())
                    .or_insert(peer.remembered_edge);
                parsed.push(peer);
            }
            self.federated_peers = parsed;
        }
    }
}

pub(crate) fn edge_wire_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
    }
}

pub(crate) fn permission_wire_name(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Accessibility => "accessibility",
        PermissionKind::ScreenRecording => "screen_recording",
        PermissionKind::FullDiskAccess => "full_disk_access",
    }
}

fn parse_edge_str(raw: &str) -> Edge {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" => Edge::Left,
        "top" => Edge::Top,
        "bottom" => Edge::Bottom,
        _ => Edge::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_federated_device_seats_snapshot_and_remembers_edge() {
        let raw = r#"{
            "local": {
                "agent_running": true,
                "descriptor": {
                    "protocol_version": 1,
                    "os": "macos",
                    "host_name": "macbook",
                    "form_factor": "desktop",
                    "roles": ["input_source", "input_sink"],
                    "readiness": "ready",
                    "permissions": {
                        "os_label": "macOS 27.0.1 (Privacy & Security)",
                        "app_bundle_path": "/Applications/Plugged-In Agent.app",
                        "responsible_app": "Plugged-In Agent.app",
                        "entries": []
                    },
                    "topology": { "generation": 1, "displays": [] },
                    "owner_pid": 1234,
                    "owner_generation": 1,
                    "active_session": null,
                    "active_screen_session": {
                        "session_id": "screen-host-1",
                        "peer_daemon_id": "01TESTPEER",
                        "peer_label": "maybe",
                        "role": "host",
                        "source_mode": "display",
                        "local_addr": "192.168.0.12:51000",
                        "peer_addr": "192.168.0.65:54321",
                        "connected": true,
                        "allow_input": false,
                        "frames_sent": 420,
                        "bitrate_kbps": 14500,
                        "width": 1920,
                        "height": 1080
                    },
                    "recent_logs": []
                }
            },
            "peers": [
                {
                    "daemon": "01TESTPEER",
                    "display_name": "maybe",
                    "reachable": true,
                    "agent_running": true,
                    "readiness": "ready",
                    "os": "linux",
                    "form_factor": "desktop",
                    "roles": ["input_source", "input_sink", "screen_source", "screen_sink"],
                    "remembered_edge": "left"
                }
            ]
        }"#;
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(raw);
        assert!(st.local_agent_running);
        assert_eq!(st.local_host_name, "macbook");
        assert_eq!(st.federated_peers.len(), 1);
        assert_eq!(st.federated_peers[0].display_name, "maybe");
        assert!(st.federated_peers[0].supports_screen_source());
        assert_eq!(st.edge_for_peer(&st.federated_peers[0]), Edge::Left);
        let hosted = st
            .active_screen_session
            .as_ref()
            .expect("active_screen_session decoded");
        assert_eq!(hosted.role, "host");
        assert_eq!(hosted.frames_sent, 420);
        assert_eq!(hosted.width, 1920);
        assert_eq!(hosted.height, 1080);
    }
}

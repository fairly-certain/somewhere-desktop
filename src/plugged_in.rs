//! Federated Plugged-In device-seat state folded into `AppState` from `swd`'s `/v1/devices/*`
//! coordinator (which talks to the single-owner local `plugged-in-agent` and relays ephemeral
//! mutually-pinned offers over Tailscale federation).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use plugged_in_core::{EngineSnapshot, FocusOwner};
use plugged_in_protocol::{
    ActiveScreenSession, ActiveSeatSession, Edge, PermissionKind, PermissionReport,
    PermissionStatus, SeatDescriptor, SeatSourceStatus,
};
use serde_json::Value;

use crate::screen_viewer::ScreenViewerState;
use crate::seat_custody::SeatCustodyState;

/// Canonical six-state route to a peer, as `swd` projects it on `GET /v1/devices/status`
/// (`network_path: { kind, region? }`) and `sw devices status -o json` prints it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PeerNetworkPath {
    /// Active local LAN fast path.
    DirectLan,
    /// Active Tailscale WireGuard direct tunnel.
    TailscaleDirect,
    /// Active Tailscale peer relay.
    TailscalePeerRelay,
    /// Active DERP-relayed session; `region` is empty when `swd` did not name one.
    TailscaleDerp { region: String },
    /// Online peer with no recent traffic. Healthy, never a DERP warning.
    Idle,
    /// Offline peer, or the host's Tailscale is unreachable.
    #[default]
    Unavailable,
}

impl PeerNetworkPath {
    /// Parses a wire slug (`direct_lan`, `tailscale_derp`, ...); unknown slugs are `Unavailable`.
    #[must_use]
    pub(crate) fn from_slug(slug: &str, region: Option<&str>) -> Self {
        match slug.trim().to_ascii_lowercase().as_str() {
            "direct_lan" => Self::DirectLan,
            "tailscale_direct" => Self::TailscaleDirect,
            "tailscale_peer_relay" => Self::TailscalePeerRelay,
            "tailscale_derp" => Self::TailscaleDerp {
                region: region.map(str::trim).unwrap_or_default().to_owned(),
            },
            "idle" => Self::Idle,
            _ => Self::Unavailable,
        }
    }

    /// Decodes the tagged `network_path` object, falling back to `network_path_kind`.
    fn from_row(row: &Value) -> Option<Self> {
        let tagged = row.get("network_path");
        let kind = tagged
            .and_then(|v| v.get("kind").or(Some(v)))
            .and_then(Value::as_str)
            .or_else(|| row.get("network_path_kind").and_then(Value::as_str))?;
        let region = tagged.and_then(|v| v.get("region")).and_then(Value::as_str);
        Some(Self::from_slug(kind, region))
    }

    /// The wire slug `swd` uses for this state.
    #[must_use]
    pub(crate) fn slug(&self) -> &'static str {
        match self {
            Self::DirectLan => "direct_lan",
            Self::TailscaleDirect => "tailscale_direct",
            Self::TailscalePeerRelay => "tailscale_peer_relay",
            Self::TailscaleDerp { .. } => "tailscale_derp",
            Self::Idle => "idle",
            Self::Unavailable => "unavailable",
        }
    }

    /// Short human label for route badges.
    #[must_use]
    pub(crate) fn display_label(&self) -> String {
        match self {
            Self::DirectLan => "Direct LAN".into(),
            Self::TailscaleDirect => "Tailscale Direct".into(),
            Self::TailscalePeerRelay => "Peer Relay".into(),
            Self::TailscaleDerp { region } if region.is_empty() => "DERP Relay".into(),
            Self::TailscaleDerp { region } => format!("DERP ({region})"),
            Self::Idle => "Idle".into(),
            Self::Unavailable => "Unavailable".into(),
        }
    }

    /// True only for routes that warrant remediation: `TailscaleDerp` and `Unavailable`.
    #[must_use]
    pub(crate) fn is_degraded(&self) -> bool {
        matches!(self, Self::TailscaleDerp { .. } | Self::Unavailable)
    }
}

/// One ordered, structured remediation step `swd` attaches to a degraded route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PeerRemediationHint {
    pub(crate) id: String,
    pub(crate) priority: u8,
    pub(crate) title: String,
    pub(crate) detail: String,
}

/// Decodes `remediation_hints` (structured objects, or bare strings from older fakes),
/// sorted by ascending priority. Healthy and idle routes never carry hints.
fn decode_remediation_hints(row: &Value, path: &PeerNetworkPath) -> Vec<PeerRemediationHint> {
    if !path.is_degraded() {
        return Vec::new();
    }
    let Some(arr) = row.get("remediation_hints").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut hints: Vec<PeerRemediationHint> = arr
        .iter()
        .enumerate()
        .filter_map(|(idx, h)| {
            let fallback_priority = u8::try_from(idx + 1).unwrap_or(u8::MAX);
            if let Some(title) = h.as_str() {
                return Some(PeerRemediationHint {
                    id: format!("hint_{}", idx + 1),
                    priority: fallback_priority,
                    title: title.to_owned(),
                    detail: String::new(),
                });
            }
            let str_field = |k: &str| h.get(k).and_then(Value::as_str).map(str::to_owned);
            let title = str_field("title").or_else(|| str_field("detail"))?;
            Some(PeerRemediationHint {
                id: str_field("id").unwrap_or_else(|| format!("hint_{}", idx + 1)),
                priority: h
                    .get("priority")
                    .and_then(Value::as_u64)
                    .and_then(|v| u8::try_from(v).ok())
                    .unwrap_or(fallback_priority),
                detail: str_field("detail")
                    .filter(|d| *d != title)
                    .unwrap_or_default(),
                title,
            })
        })
        .collect();
    hints.sort_by_key(|h| h.priority);
    hints
}

/// Decodes `SeatDescriptor.sources` from a peer row (`sources`, or `descriptor.sources`),
/// skipping entries this build cannot read.
fn decode_seat_sources(row: &Value) -> Option<Vec<SeatSourceStatus>> {
    row.get("sources")
        .or_else(|| row.get("descriptor").and_then(|d| d.get("sources")))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect()
        })
}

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
    /// The peer signalled a pre-sleep drain (`GET /v1/devices/status`).
    pub(crate) draining: bool,
    pub(crate) network_path: PeerNetworkPath,
    /// Priority-ordered; always empty unless `network_path.is_degraded()`.
    pub(crate) remediation_hints: Vec<PeerRemediationHint>,
    /// Per-source readiness (`display` / `virtual`) from the peer's `SeatDescriptor.sources`;
    /// empty for a daemon that does not report it.
    pub(crate) sources: Vec<SeatSourceStatus>,
}

impl FederatedDevicePeer {
    /// Returns true when this peer advertises the `screen_source` seat role.
    #[must_use]
    pub(crate) fn supports_screen_source(&self) -> bool {
        self.roles.iter().any(|r| r == "screen_source")
    }

    /// Returns true when this peer can accept remote input (advertises `input_sink`, or omitted
    /// role metadata on older daemons where the host still enforces its own policy).
    #[must_use]
    pub(crate) fn supports_input_sink(&self) -> bool {
        self.roles.is_empty() || self.roles.iter().any(|r| r == "input_sink")
    }

    /// Folds the diagnostics fields of a `GET /v1/devices/status` (or seats) peer row.
    fn apply_status_row(&mut self, row: &Value) {
        // Partial status updates may omit sources. An explicit empty list clears them.
        if let Some(sources) = decode_seat_sources(row) {
            self.sources = sources;
        }
        if let Some(reachable) = row.get("reachable").and_then(Value::as_bool) {
            self.reachable = reachable;
        }
        if let Some(running) = row.get("agent_running").and_then(Value::as_bool) {
            self.agent_running = running;
        }
        if let Some(roles) = row.get("roles").and_then(Value::as_array) {
            self.roles = roles
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(readiness) = row.get("readiness").and_then(Value::as_str) {
            self.readiness = readiness.to_owned();
        }
        if let Some(os) = row.get("os").and_then(Value::as_str)
            && !os.is_empty()
            && os != "unknown"
        {
            self.os = os.to_owned();
        }
        if let Some(err) = row.get("error").and_then(Value::as_str) {
            self.error = Some(err.to_owned());
        } else if row.get("reachable").is_some() {
            self.error = None;
        }
        if let Some(draining) = row.get("draining").and_then(Value::as_bool) {
            self.draining = draining;
        }
        if let Some(path) = PeerNetworkPath::from_row(row) {
            self.network_path = path;
        }
        if row.get("remediation_hints").is_some() {
            self.remediation_hints = decode_remediation_hints(row, &self.network_path);
        } else if !self.network_path.is_degraded() {
            self.remediation_hints.clear();
        }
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
    /// Zero-trust seat custody: source mode, grants, pairing and lockdown (ADR-006).
    pub(crate) custody: SeatCustodyState,
    pub(crate) federated_peers: Vec<FederatedDevicePeer>,
    pub(crate) selected_edges: BTreeMap<String, Edge>,
    pub(crate) permissions: PermissionReport,
    pub(crate) sharing_busy: bool,
    pub(crate) screen_busy: bool,
    /// Whether new **View Screen** / **Sidecar Display** sessions request interactive control.
    pub(crate) screen_interactive_requested: bool,
    /// This host signalled a pre-sleep drain (`local.draining` on `GET /v1/devices/status`).
    pub(crate) local_draining: bool,
    /// Peers whose remediation hint list is expanded inline.
    pub(crate) expanded_hint_peers: BTreeSet<String>,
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
            custody: SeatCustodyState::default(),
            federated_peers: Vec::new(),
            selected_edges: BTreeMap::new(),
            permissions: PermissionReport::default(),
            sharing_busy: false,
            screen_busy: false,
            screen_interactive_requested: true,
            local_draining: false,
            expanded_hint_peers: BTreeSet::new(),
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

    /// Expands or collapses the inline remediation hints for `daemon`.
    pub(crate) fn toggle_peer_hints(&mut self, daemon: &str) {
        if !self.expanded_hint_peers.remove(daemon) {
            let _new = self.expanded_hint_peers.insert(daemon.to_owned());
        }
    }

    /// Returns true when the remediation hints for `daemon` are expanded.
    #[must_use]
    pub(crate) fn peer_hints_expanded(&self, daemon: &str) -> bool {
        self.expanded_hint_peers.contains(daemon)
    }

    /// Merges `swd`'s read-only `GET /v1/devices/status` diagnostics: local drain state plus
    /// each peer's draining flag, six-state route and remediation hints, matched by `daemon`.
    /// Never clears seat state, so an unparsable or older payload leaves seats untouched.
    pub(crate) fn apply_daemon_status_json(&mut self, raw: &str) {
        let Ok(root) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        if let Some(draining) = root
            .get("local")
            .and_then(|l| l.get("draining"))
            .and_then(Value::as_bool)
        {
            self.local_draining = draining;
        }
        let Some(rows) = root.get("peers").and_then(Value::as_array) else {
            return;
        };
        for row in rows {
            let Some(daemon) = row.get("daemon").and_then(Value::as_str) else {
                continue;
            };
            if let Some(peer) = self.federated_peers.iter_mut().find(|p| p.daemon == daemon) {
                peer.apply_status_row(row);
            }
        }
    }

    /// An offline daemon invalidates the entire peer list. An agent error
    /// or malformed seats response alone does not establish that.
    pub(crate) fn clear_on_daemon_offline(&mut self, msg: String) {
        self.federated_peers.clear();
        self.clear_on_refresh_error(msg);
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
            let mut previous = std::mem::take(&mut self.federated_peers);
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
                // Status-only fields survive a seats refresh until the next status merge.
                let (draining, network_path, remediation_hints) = previous
                    .iter()
                    .position(|p| p.daemon == daemon)
                    .map(|i| previous.swap_remove(i))
                    .map(|p| (p.draining, p.network_path, p.remediation_hints))
                    .unwrap_or_default();
                let mut peer = FederatedDevicePeer {
                    daemon: daemon.to_owned(),
                    display_name,
                    reachable: false,
                    agent_running: false,
                    readiness: "unavailable".into(),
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
                    roles: Vec::new(),
                    remembered_edge,
                    error: row.get("error").and_then(Value::as_str).map(str::to_owned),
                    draining,
                    network_path,
                    remediation_hints,
                    sources: Vec::new(),
                };
                peer.apply_status_row(row);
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

    fn seats_with_peers(daemons: &[&str]) -> String {
        let peers: Vec<Value> = daemons
            .iter()
            .map(|d| {
                serde_json::json!({
                    "daemon": d,
                    "display_name": d,
                    "reachable": true,
                    "agent_running": true,
                    "readiness": "ready",
                    "os": "linux",
                    "form_factor": "desktop",
                    "roles": ["input_source"],
                    "remembered_edge": "left"
                })
            })
            .collect();
        serde_json::json!({ "local": { "agent_running": false }, "peers": peers }).to_string()
    }

    fn peer<'a>(st: &'a DevicesState, daemon: &str) -> &'a FederatedDevicePeer {
        st.federated_peers
            .iter()
            .find(|p| p.daemon == daemon)
            .expect("peer present")
    }

    fn hint(id: &str, priority: u8) -> Value {
        serde_json::json!({
            "id": id,
            "priority": priority,
            "title": format!("title {id}"),
            "detail": format!("detail {id}"),
        })
    }

    #[test]
    fn status_json_decodes_all_six_canonical_network_paths_draining_and_ordered_hints() {
        let daemons = ["lan", "direct", "relay", "derp", "idle", "gone"];
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(&seats_with_peers(&daemons));
        assert!(
            st.federated_peers
                .iter()
                .all(|p| p.network_path == PeerNetworkPath::Unavailable)
        );

        let status = serde_json::json!({
            "local": { "daemon": "dmn_local", "draining": true },
            "peers": [
                { "daemon": "lan", "network_path": { "kind": "direct_lan" }, "network_path_kind": "direct_lan", "remediation_hints": [] },
                { "daemon": "direct", "network_path": { "kind": "tailscale_direct" }, "remediation_hints": [] },
                { "daemon": "relay", "network_path_kind": "tailscale_peer_relay" },
                {
                    "daemon": "derp",
                    "draining": false,
                    "network_path": { "kind": "tailscale_derp", "region": "lhr" },
                    "network_path_kind": "tailscale_derp",
                    "remediation_hints": [hint("check_ipv6_reachability", 3), hint("bypass_local_proxy_tun", 1), hint("allow_tailscale_udp", 2)]
                },
                { "daemon": "idle", "network_path": { "kind": "idle" }, "remediation_hints": [] },
                {
                    "daemon": "gone",
                    "draining": true,
                    "network_path": { "kind": "unavailable" },
                    "remediation_hints": [hint("peer_sleeping_or_draining", 1)]
                },
                { "daemon": "not-a-seat", "network_path": { "kind": "direct_lan" } }
            ]
        })
        .to_string();
        st.apply_daemon_status_json(&status);

        assert!(st.local_draining);
        assert_eq!(
            st.federated_peers.len(),
            daemons.len(),
            "status never adds seats"
        );
        let expected = [
            ("lan", PeerNetworkPath::DirectLan, "Direct LAN"),
            (
                "direct",
                PeerNetworkPath::TailscaleDirect,
                "Tailscale Direct",
            ),
            ("relay", PeerNetworkPath::TailscalePeerRelay, "Peer Relay"),
            (
                "derp",
                PeerNetworkPath::TailscaleDerp {
                    region: "lhr".into(),
                },
                "DERP (lhr)",
            ),
            ("idle", PeerNetworkPath::Idle, "Idle"),
            ("gone", PeerNetworkPath::Unavailable, "Unavailable"),
        ];
        for (daemon, path, label) in expected {
            let p = peer(&st, daemon);
            assert_eq!(p.network_path, path, "{daemon}");
            assert_eq!(p.network_path.display_label(), label, "{daemon}");
            let reparsed = PeerNetworkPath::from_slug(p.network_path.slug(), Some("lhr"));
            assert_eq!(reparsed, p.network_path, "{daemon} slug round-trips");
        }
        let derp = peer(&st, "derp");
        assert!(derp.network_path.is_degraded());
        assert!(!derp.draining);
        let ids: Vec<&str> = derp
            .remediation_hints
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "bypass_local_proxy_tun",
                "allow_tailscale_udp",
                "check_ipv6_reachability"
            ]
        );
        assert_eq!(
            derp.remediation_hints[0].detail,
            "detail bypass_local_proxy_tun"
        );
        let gone = peer(&st, "gone");
        assert!(gone.draining);
        assert_eq!(gone.remediation_hints.len(), 1);
        for healthy in ["lan", "direct", "relay", "idle"] {
            let p = peer(&st, healthy);
            assert!(!p.network_path.is_degraded(), "{healthy}");
            assert!(p.remediation_hints.is_empty(), "{healthy}");
        }
        assert_eq!(
            PeerNetworkPath::TailscaleDerp {
                region: String::new()
            }
            .display_label(),
            "DERP Relay"
        );
    }

    #[test]
    fn idle_and_healthy_peers_never_keep_hints_even_if_payload_attaches_them() {
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(&seats_with_peers(&["idle", "lan", "relay"]));
        let bogus = serde_json::json!({
            "peers": [
                { "daemon": "idle", "network_path": { "kind": "idle", "region": "lhr" }, "remediation_hints": [hint("bypass_local_proxy_tun", 1)] },
                { "daemon": "lan", "network_path_kind": "direct_lan", "remediation_hints": ["Route via DERP"] },
                { "daemon": "relay", "network_path": { "kind": "tailscale_peer_relay" }, "remediation_hints": [hint("x", 1)] }
            ]
        })
        .to_string();
        st.apply_daemon_status_json(&bogus);
        assert_eq!(peer(&st, "idle").network_path, PeerNetworkPath::Idle);
        assert!(!PeerNetworkPath::Idle.is_degraded());
        for d in ["idle", "lan", "relay"] {
            assert!(peer(&st, d).remediation_hints.is_empty(), "{d}");
        }

        // A DERP peer that later goes idle drops its hints even without a hints field.
        st.apply_daemon_status_json(
            &serde_json::json!({ "peers": [{ "daemon": "idle", "network_path": { "kind": "tailscale_derp" }, "remediation_hints": [hint("a", 1)] }] }).to_string(),
        );
        assert_eq!(peer(&st, "idle").remediation_hints.len(), 1);
        st.apply_daemon_status_json(
            &serde_json::json!({ "peers": [{ "daemon": "idle", "network_path_kind": "idle" }] })
                .to_string(),
        );
        assert!(peer(&st, "idle").remediation_hints.is_empty());
    }

    #[test]
    fn status_refresh_replaces_source_diagnostics_for_the_matching_peer() {
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(r#"{"peers":[{"daemon":"a","descriptor":{"sources":[{"mode":"display","readiness":"locked"}]}},{"daemon":"b"}]}"#);
        assert_eq!(peer(&st, "a").sources[0].readiness.as_str(), "locked");
        st.apply_daemon_status_json(r#"{"peers":[{"daemon":"a","reachable":true,"agent_running":true,"roles":["screen_source"],"sources":[{"mode":"virtual","readiness":"ready","token_persisted":true},{"mode":"future"}]}]}"#);
        st.apply_daemon_status_json(r#"{"peers":[{"daemon":"a","draining":true}]}"#);
        let a = peer(&st, "a");
        assert!(a.reachable && a.agent_running && !a.supports_input_sink());
        assert_eq!(a.sources.len(), 1);
        assert_eq!(a.sources[0].mode.as_str(), "virtual");
        assert!(a.sources[0].token_persisted);
        assert!(peer(&st, "b").sources.is_empty());
        st.apply_daemon_status_json(r#"{"peers":[{"daemon":"a","sources":[]}]}"#);
        assert!(peer(&st, "a").sources.is_empty());
    }

    #[test]
    fn seats_refresh_preserves_status_fields_and_bad_status_is_ignored() {
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(&seats_with_peers(&["derp"]));
        st.apply_daemon_status_json(
            &serde_json::json!({
                "local": { "draining": true },
                "peers": [{ "daemon": "derp", "draining": true, "network_path": { "kind": "tailscale_derp", "region": "fra" }, "remediation_hints": ["The peer is going to sleep."] }]
            })
            .to_string(),
        );
        st.apply_daemon_seats_json(&seats_with_peers(&["derp"]));
        let p = peer(&st, "derp");
        assert!(p.draining);
        assert_eq!(p.network_path.display_label(), "DERP (fra)");
        assert_eq!(p.remediation_hints.len(), 1);
        assert_eq!(p.remediation_hints[0].title, "The peer is going to sleep.");

        st.apply_daemon_status_json("not json");
        st.apply_daemon_status_json(r#"{"error":{"code":"not-found"}}"#);
        assert!(st.local_draining);
        assert_eq!(st.federated_peers.len(), 1);
        assert!(peer(&st, "derp").draining);
    }

    #[test]
    fn seats_rows_carrying_route_fields_decode_them_too() {
        let mut st = DevicesState::default();
        let raw = serde_json::json!({
            "peers": [{
                "daemon": "p1",
                "draining": true,
                "network_path": { "kind": "tailscale_peer_relay" },
                "remediation_hints": []
            }]
        })
        .to_string();
        st.apply_daemon_seats_json(&raw);
        let p = peer(&st, "p1");
        assert!(p.draining);
        assert_eq!(p.network_path, PeerNetworkPath::TailscalePeerRelay);
    }

    #[test]
    fn toggling_peer_hints_expands_and_collapses() {
        let mut st = DevicesState::default();
        assert!(!st.peer_hints_expanded("p1"));
        st.toggle_peer_hints("p1");
        assert!(st.peer_hints_expanded("p1"));
        st.toggle_peer_hints("p1");
        assert!(!st.peer_hints_expanded("p1"));
    }
}

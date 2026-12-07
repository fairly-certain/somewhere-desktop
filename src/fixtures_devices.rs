//! Deterministic headless fixtures for the federated Plugged-In Devices section.
//!
//! Pure literal data with no clock, no socket, and no background threads.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use plugged_in_core::{EngineSnapshot, FocusOwner};
use plugged_in_protocol::{
    ActiveSeatSession, Edge, PermissionEntry, PermissionKind, PermissionReport, PermissionStatus,
    ReceiverTelemetry,
};

use crate::nav::Section;
use crate::plugged_in::{DevicesState, FederatedDevicePeer};
use crate::state::AppState;

fn local_mac_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 12)), 52141)
}

fn remote_linux_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 65)), 53420)
}

impl AppState {
    /// Deterministic Devices scene with a live Mac ↔ Linux (`maybe`) federated KVM link.
    #[must_use]
    pub(crate) fn scene_devices() -> Self {
        let mut s = Self::scene_overview();
        s.section = Section::Devices;
        let mut selected_edges = BTreeMap::new();
        let _prev = selected_edges.insert("01MAYBEPEER0000000000000000".into(), Edge::Left);
        s.devices = DevicesState {
            snapshot: Arc::new(EngineSnapshot {
                running: true,
                peer_connected: true,
                local_addr: Some(local_mac_addr()),
                peer_addr: Some(remote_linux_addr()),
                focus: FocusOwner::Local,
                events_forwarded: 18_420,
                events_injected: 4_110,
                clipboard_offers: 12,
                edge_crossings: 9,
                return_crossings: 9,
                last_tap_overhead_us: 142,
                last_wakeup_send_us: 198,
                wakeup_send_p50_us: 185,
                wakeup_send_p99_us: 410,
                tap_overhead_p50_us: 130,
                tap_overhead_p99_us: 290,
                last_return_dead_us: 640,
                return_dead_p50_us: 610,
                return_dead_p99_us: 1_120,
                return_actor_p50_us: 420,
                return_actor_p99_us: 890,
                last_cursor_cg_error: 0,
                warp_spikes_suppressed: 2,
                human_override: false,
                remote_telemetry: Some(ReceiverTelemetry {
                    focus_active: false,
                    active_epoch: 18,
                    cursor_x: 1918.0,
                    cursor_y: 540.0,
                    cursor_norm_x: 0.999,
                    cursor_norm_y: 0.500,
                    injected_events: 18_420,
                    mouse_events: 16_900,
                    abs_events: 18,
                    stale_epoch_dropped: 0,
                    acc_dx: 4_820,
                    acc_dy: -310,
                    held_keys: 0,
                    held_buttons: 0,
                    inject_p50_us: 92,
                    inject_p99_us: 280,
                    edge_returns: 9,
                }),
            }),
            log_tail: vec![
                "[plugged-in-agent] Mutual TLS pinned QUIC linked: 192.168.0.65:53420 (DirectLan)"
                    .into(),
                "[plugged-in-agent] Ephemeral session seat-1 negotiated via swd Tailscale federation"
                    .into(),
                "[plugged-in-agent] Focus returned to local seat (epoch 18, 0 stuck keys)".into(),
            ],
            local_agent_running: true,
            local_agent_error: None,
            local_host_name: "MacBook-Pro".into(),
            active_session: Some(ActiveSeatSession {
                session_id: "seat-1".into(),
                peer_daemon_id: Some("01MAYBEPEER0000000000000000".into()),
                peer_label: "maybe".into(),
                role: "sender".into(),
                edge: Edge::Left,
                local_addr: local_mac_addr().to_string(),
                peer_addr: Some(remote_linux_addr().to_string()),
                connected: true,
                focus_remote: false,
                events_forwarded: 18_420,
                events_injected: 4_110,
                clipboard_offers: 12,
                wakeup_send_p50_us: 185,
                wakeup_send_p99_us: 410,
                return_dead_p50_us: 610,
            }),
            federated_peers: vec![FederatedDevicePeer {
                daemon: "01MAYBEPEER0000000000000000".into(),
                display_name: "maybe".into(),
                reachable: true,
                agent_running: true,
                readiness: "ready".into(),
                os: "linux".into(),
                form_factor: "desktop".into(),
                remembered_edge: Edge::Left,
                error: None,
            }],
            selected_edges,
            permissions: PermissionReport {
                os_label: "macOS 27.0.1 (Privacy & Security)".into(),
                app_bundle_path: Some("/Applications/Plugged-In Agent.app".into()),
                responsible_app: "Plugged-In Agent.app".into(),
                entries: vec![
                    PermissionEntry::new(
                        PermissionKind::Accessibility,
                        PermissionStatus::Granted,
                        "Granted via Privacy & Security -> Device Control and Data Access (CGEventTap / CGEventPost ready).",
                    )
                    .with_title("Device Control and Data Access (Accessibility)"),
                    PermissionEntry::new(
                        PermissionKind::ScreenRecording,
                        PermissionStatus::Missing,
                        "Enable Plugged-In Agent.app in Privacy & Security -> Screen & System Audio Recording.",
                    ),
                    PermissionEntry::new(
                        PermissionKind::FullDiskAccess,
                        PermissionStatus::Missing,
                        "Prepared for VM disk images & backups — click Reveal Agent in Finder and drag into Full Disk Access.",
                    ),
                ],
            },
            sharing_busy: false,
            scene_preview: true,
        };
        s
    }

    /// Deterministic Devices scene with active Remote focus routed to `maybe`.
    #[must_use]
    pub(crate) fn scene_devices_remote() -> Self {
        let mut s = Self::scene_devices();
        s.devices.apply_preview_focus(true);
        s.devices.log_tail.push(
            "[plugged-in-agent] FocusEnter committed on maybe (epoch 19, FocusAck 0.42ms)".into(),
        );
        s
    }
}

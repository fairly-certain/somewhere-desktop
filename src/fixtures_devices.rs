//! Deterministic headless fixtures for the embedded `plugged-in-core` Devices section.
//!
//! Pure literal `EngineSnapshot` data with no clock, no socket, and no background threads.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use plugged_in_core::{EngineSnapshot, FocusOwner, KvmRole};
use plugged_in_protocol::{
    Edge, PermissionEntry, PermissionKind, PermissionReport, PermissionStatus, ReceiverTelemetry,
};
use rune::TextEdit;

use crate::nav::Section;
use crate::plugged_in::DevicesState;
use crate::state::AppState;

fn local_mac_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 12)), 24910)
}

fn remote_linux_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 65)), 24910)
}

impl AppState {
    /// Deterministic Devices scene with a live Mac ↔ Linux (`maybe`) LAN KVM link on Local focus.
    #[must_use]
    pub(crate) fn scene_devices() -> Self {
        let mut s = Self::scene_overview();
        s.section = Section::Devices;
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
                "[plugged-in-core] QUIC DirectLan peer linked: 192.168.0.65:24910 (0-RTT)".into(),
                "[plugged-in-core] TopologyUpdate received: HDMI-1 1920x1080@60Hz (scale 1.0x)"
                    .into(),
                "[plugged-in-core] TwoLanePacker active (32B mouse, 4x stride FEC discrete)".into(),
                "[plugged-in-core] Focus returned to local seat (epoch 18, 0 stuck keys)".into(),
            ],
            link: None,
            kvm_role: KvmRole::Sender,
            kvm_edge: Edge::Right,
            kvm_addr_input: TextEdit::new("192.168.0.65:24910"),
            kvm_enabled: true,
            permissions: PermissionReport {
                os_label: "macOS 27.0.1 (Privacy & Security)".into(),
                app_bundle_path: Some("/Applications/Somewhere.app".into()),
                responsible_app: "Somewhere.app".into(),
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
                        "Enable Somewhere.app in Privacy & Security -> Screen & System Audio Recording, then click Relaunch Somewhere.",
                    ),
                    PermissionEntry::new(
                        PermissionKind::FullDiskAccess,
                        PermissionStatus::Missing,
                        "Prepared for VM disk images & backups — click Reveal in Finder and drag Somewhere.app into Privacy & Security -> Full Disk Access.",
                    ),
                ],
            },
            waiting_for_permission: None,
            scene_preview: true,
        };
        s
    }

    /// Deterministic Devices scene with active Remote focus routed to `maybe` (`192.168.0.65`).
    #[must_use]
    pub(crate) fn scene_devices_remote() -> Self {
        let mut s = Self::scene_devices();
        let mut snap = (*s.devices.snapshot).clone();
        snap.focus = FocusOwner::Remote {
            edge_normalized: 0.5,
        };
        snap.events_forwarded = 24_910;
        snap.edge_crossings = 10;
        if let Some(ref mut rt) = snap.remote_telemetry {
            rt.focus_active = true;
            rt.active_epoch = 19;
            rt.cursor_x = 960.0;
            rt.cursor_y = 540.0;
            rt.cursor_norm_x = 0.500;
            rt.cursor_norm_y = 0.500;
            rt.injected_events = 24_910;
        }
        s.devices.snapshot = Arc::new(snap);
        s.devices.log_tail.push(
            "[plugged-in-core] FocusEnter committed on peer (epoch 19, FocusAck 0.42ms)".into(),
        );
        s
    }
}

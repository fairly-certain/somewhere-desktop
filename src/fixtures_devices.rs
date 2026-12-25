//! Deterministic headless fixtures for the federated Plugged-In Devices section.
//!
//! Pure literal data with no clock, no socket, and no background threads.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use plugged_in_core::{EngineSnapshot, FocusOwner};
use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_protocol::{
    ActiveScreenSession, ActiveSeatSession, CursorOwner, Edge, PermissionEntry, PermissionKind,
    PermissionReport, PermissionStatus, ReceiverTelemetry, SeatSourceStatus, SourceMode,
    SourceReadiness,
};
use rune::NativeSurface;

use crate::link_hud::{CarrierTier, LinkRoute, WaterfallSample};
use crate::nav::Section;
use crate::plugged_in::{DevicesState, FederatedDevicePeer, PeerNetworkPath};
use crate::screen_viewer::ScreenViewerState;
use crate::seat_custody::{DeviceGrant, GrantStatus, LeaseScope, SeatCustodyState};
use crate::state::AppState;

fn local_mac_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 12)), 52141)
}

fn remote_linux_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 65)), 53420)
}

/// Fixed fixture clock (2026-12-09T00:00:00Z) so lease fixtures stay deterministic.
const FIXTURE_NOW_UNIX_S: u64 = 1_796_774_400;

fn fixture_custody() -> SeatCustodyState {
    let mut custody = SeatCustodyState::default();
    let _prev = custody.grants.insert(
        "01MAYBEPEER0000000000000000".into(),
        DeviceGrant::unattended(
            "p256:3f9a1c0d7be24e5a",
            LeaseScope::Personal,
            FIXTURE_NOW_UNIX_S,
        ),
    );
    let _prev = custody.grants.insert(
        "01STUDIOMAC0000000000000000".into(),
        DeviceGrant {
            grant_id: Some("sgr_studio_view".into()),
            controller_id: "p256:3f9a1c0d7be24e5a".into(),
            principal_kind: "device".into(),
            principal_spki_b64: None,
            label: "studio-mac".into(),
            status: GrantStatus::ViewOnly,
            lease_expires_at_unix_s: None,
        },
    );
    let _prev = custody.grants.insert(
        "01LINUXLAPTOP00000000000000".into(),
        DeviceGrant::unattended("p256:3f9a1c0d7be24e5a", LeaseScope::Org, FIXTURE_NOW_UNIX_S),
    );
    custody
}

impl AppState {
    /// Deterministic Devices scene with a live Mac ↔ Linux (`maybe`) federated KVM link.
    #[must_use]
    pub(crate) fn scene_devices() -> Self {
        let mut s = Self {
            section: Section::Devices,
            ..Self::scene_overview()
        };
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
                ..EngineSnapshot::default()
            }),
            log_tail: vec![
                "[plugged-in-agent] Mutual TLS pinned QUIC linked: 192.168.0.65:53420 (DirectLan)"
                    .into(),
                "[plugged-in-agent] Ephemeral session seat-1 negotiated via swd Tailscale federation"
                    .into(),
                "[plugged-in-agent] Focus returned to local seat (epoch 18, 0 stuck keys)".into(),
            ],
            local_agent_running: true,
            local_agent_starting: false,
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
            active_screen_session: None,
            more_screen_sessions: Vec::new(),
            screen_viewer: ScreenViewerState::default(),
            custody: fixture_custody(),
            io_routing: crate::io_routing::IoRoutingState::sample_desk(),
            federated_peers: vec![FederatedDevicePeer {
                daemon: "01MAYBEPEER0000000000000000".into(),
                display_name: "maybe".into(),
                reachable: true,
                agent_running: true,
                readiness: "ready".into(),
                os: "linux".into(),
                form_factor: "desktop".into(),
                roles: vec![
                    "input_source".into(),
                    "input_sink".into(),
                    "screen_source".into(),
                    "screen_sink".into(),
                ],
                remembered_edge: Edge::Left,
                error: None,
                draining: false,
                network_path: PeerNetworkPath::DirectLan,
                remediation_hints: Vec::new(),
                sources: [SourceMode::Display, SourceMode::Virtual]
                    .into_iter()
                    .map(|mode| SeatSourceStatus {
                        mode,
                        readiness: SourceReadiness::Ready,
                        token_persisted: false,
                    })
                    .collect(),
                known_controllers: Vec::new(),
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
            screen_busy: false,
            screen_interactive_requested: true,
            local_draining: false,
            expanded_hint_peers: BTreeSet::new(),
            scene_preview: true,
        };
        s
    }

    /// Relayed peer with a blocked monitor and an independently available Sidecar.
    #[must_use]
    pub(crate) fn scene_devices_mixed() -> Self {
        let mut s = Self::scene_devices();
        s.devices.custody.source_mode = crate::seat_custody::SourceMode::PhysicalDisplay;
        let peer = &mut s.devices.federated_peers[0];
        peer.network_path = PeerNetworkPath::TailscaleDerp {
            region: "fra".into(),
        };
        peer.sources[0].readiness = SourceReadiness::NeedsConsent;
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

    /// Freeze before the start RPC replies. No daemon, timers or media are involved.
    #[must_use]
    pub(crate) fn scene_devices_starting() -> Self {
        let mut s = Self::scene_devices();
        let peer = &s.devices.federated_peers[0];
        let _attempt = s.devices.screen_viewer.begin_connecting(
            peer.daemon.clone(),
            peer.display_name.clone(),
            "display".into(),
            true,
        );
        s.devices.screen_busy = true;
        s
    }

    /// Deterministic Devices scene showcasing both a live zero-copy GPU screen-viewing card,
    /// an active Host "Being Viewed By" banner, and federated peers with 1-click Screen / Sidecar controls.
    #[must_use]
    pub(crate) fn scene_devices_screen() -> Self {
        let mut s = Self::scene_devices();
        let surface = NativeSurface::new();
        let mut bridge = RuneVideoBridge::without_wgpu();
        drop(bridge.push_test_card(&surface, 1280, 720, 42));

        s.devices.active_screen_session = Some(ActiveScreenSession {
            session_id: "screen-host-01".into(),
            peer_daemon_id: Some("01STUDIOMAC0000000000000000".into()),
            peer_label: "studio-mac".into(),
            role: "host".into(),
            source_mode: "display".into(),
            local_addr: local_mac_addr().to_string(),
            peer_addr: Some("192.168.0.48:54110".into()),
            connected: true,
            allow_input: false,
            frames_sent: 1_840,
            bitrate_kbps: 18_400,
            width: 2560,
            height: 1440,
            ..ActiveScreenSession::default()
        });

        s.devices.screen_viewer = ScreenViewerState {
            surface: Some(surface),
            active: true,
            connecting: false,
            session_id: Some("screen-view-01".into()),
            peer_daemon: Some("01MAYBEPEER0000000000000000".into()),
            peer_label: "maybe".into(),
            source_mode: "display".into(),
            allow_input: true,
            status_label: "Live".into(),
            transport_label: "Direct LAN".into(),
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_mbps: 14.8,
            rtt_ms: Some(1.4),
            zero_copy: true,
            frames_rendered: 3_640,
            cursor_visible: true,
            cursor_x: 0.62,
            cursor_y: 0.44,
            cursor_owner: CursorOwner::PicrOverlay,
            error: None,
            viewport_size: [840.0, 460.0],
            ..ScreenViewerState::default()
        };
        s.devices.screen_viewer.sync_cursor_offset();

        s.devices.federated_peers.push(FederatedDevicePeer {
            daemon: "01STUDIOMAC0000000000000000".into(),
            display_name: "studio-mac".into(),
            reachable: true,
            agent_running: true,
            readiness: "ready".into(),
            os: "macos".into(),
            form_factor: "desktop".into(),
            roles: vec![
                "input_source".into(),
                "input_sink".into(),
                "screen_source".into(),
                "screen_sink".into(),
            ],
            remembered_edge: Edge::Right,
            error: None,
            draining: false,
            network_path: PeerNetworkPath::TailscaleDirect,
            remediation_hints: Vec::new(),
            sources: Vec::new(),
            known_controllers: Vec::new(),
        });
        s.devices.federated_peers.push(FederatedDevicePeer {
            daemon: "01LINUXLAPTOP00000000000000".into(),
            display_name: "linux-laptop".into(),
            reachable: true,
            agent_running: true,
            readiness: "ready".into(),
            os: "linux".into(),
            form_factor: "desktop".into(),
            roles: vec!["input_source".into(), "input_sink".into()],
            remembered_edge: Edge::Bottom,
            error: None,
            draining: false,
            // Online with no recent traffic: a healthy `idle` route never carries hints.
            network_path: PeerNetworkPath::Idle,
            remediation_hints: Vec::new(),
            sources: Vec::new(),
            known_controllers: Vec::new(),
        });
        s.devices.log_tail.push(
            "[plugged-in-agent] Zero-copy HEVC NV12 viewer streaming maybe (1920x1080 @ 60fps, Direct LAN)"
                .into(),
        );
        s
    }

    /// Studio Mac views us while mouse sharing points at a different peer.
    #[must_use]
    pub(crate) fn scene_devices_host_only() -> Self {
        let mut s = Self::scene_devices_screen();
        s.devices.screen_viewer = ScreenViewerState::default();
        s
    }

    /// Relayed screen session in default-on `CappedRecovery` (`Relayed · Low-Bandwidth`) with
    /// the 10 Hz Live Waterfall & Stress Suite HUD open.
    #[must_use]
    pub(crate) fn scene_devices_relayed() -> Self {
        let mut s = Self::scene_devices_screen();
        s.devices.active_screen_session = None;
        let sv = &mut s.devices.screen_viewer;
        sv.transport_label = "Tailscale DERP".into();
        sv.route = LinkRoute::new(CarrierTier::TailscaleRelay, true);
        sv.fps = 30.0;
        sv.bitrate_mbps = 1.42;
        sv.rtt_ms = Some(46.0);
        sv.waterfall.visible = true;
        for i in 0..40_u64 {
            let idle = i % 10 >= 7;
            let _stored = sv.waterfall.record(WaterfallSample {
                at_ms: i * 100,
                fps: if idle { 0.0 } else { 30.0 },
                bitrate_mbps: if idle {
                    0.0
                } else {
                    1.1 + (i % 4) as f64 * 0.1
                },
                rtt_ms: Some(42.0 + (i % 6) as f64),
                capped: true,
            });
        }
        if let Some(peer) = s.devices.federated_peers.first_mut() {
            peer.network_path = PeerNetworkPath::TailscaleDerp {
                region: "lhr".into(),
            };
        }
        s
    }
}

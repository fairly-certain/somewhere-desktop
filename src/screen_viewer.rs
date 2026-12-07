//! Zero-copy GPU mutually-pinned screen viewer for `Somewhere.app`.
//!
//! Coordinates ephemeral viewer keypair binding (`QuicPeer::bind_client_only`), `swd` signaling
//! (`POST /v1/devices/screen/start`), candidate ordering (Direct LAN first, Tailscale fallback),
//! and zero-copy frame presentation through [`RuneVideoBridge`] into Rune's [`NativeSurface`].

use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_media::VideoFrame;
use plugged_in_platform::BufferProfile;
use plugged_in_protocol::{CandidateKind, ScreenShareAnswer};
use plugged_in_session::{
    CursorUpdate, FramePresentation, PinnedViewerConfig, PinnedViewerHandle, ScreenShareHost,
    SessionLinkStatus, SessionStats, SessionTransportKind, spawn_pinned_viewer,
};
use plugged_in_transport::{NodeId, PathKind, QuicPeer, TrafficClass};
use rune::{AppHandle, NativeSurface};
use serde_json::Value;
use sw_client_core::Core;

use crate::state::AppState;

/// Pure UI-facing state for an active (or connecting) zero-copy GPU screen-viewing session.
///
/// Stored on [`crate::plugged_in::DevicesState`] so [`AppState`] stays `Clone + Debug`.
/// The owning [`ActivePinnedViewer`] lives exclusively on `DeviceWorker`.
#[derive(Debug, Clone)]
pub(crate) struct ScreenViewerState {
    pub(crate) surface: Option<NativeSurface>,
    pub(crate) active: bool,
    pub(crate) connecting: bool,
    pub(crate) session_id: Option<String>,
    pub(crate) peer_daemon: Option<String>,
    pub(crate) peer_label: String,
    pub(crate) source_mode: String,
    pub(crate) allow_input: bool,
    pub(crate) status_label: String,
    pub(crate) transport_label: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f64,
    pub(crate) bitrate_mbps: f64,
    pub(crate) rtt_ms: f64,
    pub(crate) zero_copy: bool,
    pub(crate) frames_rendered: u64,
    pub(crate) cursor_visible: bool,
    pub(crate) cursor_x: f32,
    pub(crate) cursor_y: f32,
    pub(crate) error: Option<String>,
    /// Last measured logical canvas dimensions (`[width, height]`) for cursor overlay mapping.
    pub(crate) viewport_size: [f32; 2],
}

impl Default for ScreenViewerState {
    fn default() -> Self {
        Self {
            surface: None,
            active: false,
            connecting: false,
            session_id: None,
            peer_daemon: None,
            peer_label: String::new(),
            source_mode: "display".into(),
            allow_input: false,
            status_label: "Idle".into(),
            transport_label: "Negotiating".into(),
            width: 0,
            height: 0,
            fps: 0.0,
            bitrate_mbps: 0.0,
            rtt_ms: 0.0,
            zero_copy: false,
            frames_rendered: 0,
            cursor_visible: false,
            cursor_x: 0.5,
            cursor_y: 0.5,
            error: None,
            viewport_size: [0.0, 0.0],
        }
    }
}

impl ScreenViewerState {
    /// Returns true when the viewer is currently active or connecting to `peer_daemon`.
    #[must_use]
    pub(crate) fn is_viewing_peer(&self, peer_daemon: &str) -> bool {
        (self.active || self.connecting) && self.peer_daemon.as_deref() == Some(peer_daemon)
    }

    /// Human-readable source badge label (`Display`, `Sidecar Display`, or `Test Signal`).
    #[must_use]
    pub(crate) fn source_badge_label(&self) -> &'static str {
        source_mode_label(&self.source_mode)
    }

    /// Marks the viewer as connecting to a peer before `swd` signaling returns.
    pub(crate) fn begin_connecting(
        &mut self,
        peer_daemon: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
    ) {
        self.active = true;
        self.connecting = true;
        self.session_id = None;
        self.peer_daemon = Some(peer_daemon);
        self.peer_label = peer_label;
        self.source_mode = source_mode;
        self.allow_input = allow_input;
        self.status_label = "Connecting".into();
        self.transport_label = "Negotiating".into();
        self.width = 0;
        self.height = 0;
        self.fps = 0.0;
        self.bitrate_mbps = 0.0;
        self.rtt_ms = 0.0;
        self.zero_copy = false;
        self.frames_rendered = 0;
        self.cursor_visible = false;
        self.error = None;
    }

    /// Records the negotiated session identity and host-authoritative mode/input flags.
    pub(crate) fn mark_negotiated(
        &mut self,
        session_id: String,
        peer_daemon: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
    ) {
        self.active = true;
        self.connecting = true;
        self.session_id = Some(session_id);
        self.peer_daemon = Some(peer_daemon);
        self.peer_label = peer_label;
        self.source_mode = source_mode;
        self.allow_input = allow_input;
        self.status_label = "Connecting".into();
        self.error = None;
    }

    /// Resets live viewer telemetry while preserving the shared GPU [`NativeSurface`].
    pub(crate) fn reset(&mut self, error: Option<String>) {
        let surface = self.surface.clone();
        let viewport_size = self.viewport_size;
        *self = Self {
            surface,
            error,
            viewport_size,
            ..Self::default()
        };
    }
}

/// Human-readable label for a wire `source_mode` (`"display"`, `"virtual"`, `"synthetic"`).
#[must_use]
pub(crate) fn source_mode_label(mode: &str) -> &'static str {
    match mode {
        "virtual" => "Sidecar Display",
        "synthetic" => "Test Signal",
        _ => "Display",
    }
}

/// Decoded and validated `/v1/devices/screen/start` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedScreenStart {
    pub(crate) session_id: String,
    pub(crate) peer_daemon: String,
    pub(crate) peer_label: String,
    pub(crate) source_mode: String,
    pub(crate) allow_input: bool,
    pub(crate) expected_host: NodeId,
    pub(crate) candidates: Vec<(SocketAddr, PathKind)>,
}

/// Parses and validates `{ session_id, peer, peer_label, answer }` from `POST /v1/devices/screen/start`.
///
/// Orders candidates with `DirectLan` first and `Tailscale` fallback, and honors host-authoritative
/// `answer.allow_input` and `answer.source_mode`.
pub(crate) fn parse_screen_start_response(
    raw: &str,
    fallback_peer: &str,
    fallback_label: &str,
    requested_allow_input: bool,
) -> Result<ParsedScreenStart, (Option<String>, Option<String>, String)> {
    let root = serde_json::from_str::<Value>(raw).map_err(|e| {
        (
            None,
            None,
            format!("invalid /v1/devices/screen/start response JSON: {e}"),
        )
    })?;

    let session_id = root
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let peer_daemon = root
        .get("peer")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_peer)
        .to_owned();
    let peer_label = root
        .get("peer_label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_label)
        .to_owned();

    let cleanup_peer = Some(peer_daemon.clone());

    let Some(answer_val) = root.get("answer") else {
        return Err((
            cleanup_peer,
            session_id,
            "screen start response missing `answer` payload".into(),
        ));
    };
    let answer = serde_json::from_value::<ScreenShareAnswer>(answer_val.clone()).map_err(|e| {
        (
            cleanup_peer.clone(),
            session_id.clone(),
            format!("failed to decode ScreenShareAnswer: {e}"),
        )
    })?;

    let resolved_session_id = session_id.unwrap_or_else(|| answer.session_id.clone());
    if resolved_session_id.trim().is_empty() {
        return Err((
            cleanup_peer,
            None,
            "screen start response missing non-empty session_id".into(),
        ));
    }
    let cleanup_sid = Some(resolved_session_id.clone());

    let expected_host = NodeId::from_hex(&answer.host_node_id).map_err(|e| {
        (
            cleanup_peer.clone(),
            cleanup_sid.clone(),
            format!("invalid host_node_id in ScreenShareAnswer: {e}"),
        )
    })?;

    let mut lan = Vec::new();
    let mut tailscale = Vec::new();
    for cand in &answer.candidates {
        match cand.kind {
            CandidateKind::DirectLan => lan.push((cand.addr, PathKind::DirectLan)),
            CandidateKind::Tailscale => tailscale.push((cand.addr, PathKind::Tailscale)),
        }
    }
    lan.extend(tailscale);
    if lan.is_empty() {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!("peer {peer_label} returned no dialable QUIC candidates for screen sharing"),
        ));
    }

    Ok(ParsedScreenStart {
        session_id: resolved_session_id,
        peer_daemon,
        peer_label,
        source_mode: answer.source_mode,
        allow_input: requested_allow_input && answer.allow_input,
        expected_host,
        candidates: lan,
    })
}

/// Owned handle to a live mutually-pinned screen viewer running on `DeviceWorker`.
///
/// Field declaration order is load-bearing: `handle` MUST drop BEFORE `_rt` so
/// `PinnedViewerHandle::drop` can flush `ReleaseAll` + `CONNECTION_CLOSE` (`wait_idle`) and
/// join the viewer OS thread while the Tokio runtime driving `QuicPeer`'s `EndpointDriver`
/// is still alive.
pub(crate) struct ActivePinnedViewer {
    handle: PinnedViewerHandle,
    session_id: String,
    peer_daemon: String,
    _rt: tokio::runtime::Runtime,
}

impl fmt::Debug for ActivePinnedViewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivePinnedViewer")
            .field("session_id", &self.session_id)
            .field("peer_daemon", &self.peer_daemon)
            .field("allow_input", &self.handle.allow_input())
            .finish_non_exhaustive()
    }
}

impl ActivePinnedViewer {
    /// Negotiates a mutually-pinned screen session via `swd` and spawns the zero-copy GPU viewer.
    pub(crate) fn start(
        core: &Core,
        app: &AppHandle<AppState>,
        surface: Option<NativeSurface>,
        peer_daemon: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
    ) -> Result<Self, String> {
        let surface = surface
            .ok_or_else(|| "GPU video surface is unavailable in headless mode".to_owned())?;

        // Use a 1-worker multi-thread runtime so `quinn::EndpointDriver` spawned inside
        // `QuicPeer::bind_client_only` is actively driven off `DeviceWorker`'s synchronous loop.
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("somewhere-viewer-quic")
            .enable_all()
            .build()
            .map_err(|e| format!("failed to initialize viewer QUIC runtime: {e}"))?;

        let peer = {
            let _enter = rt.enter();
            QuicPeer::bind_client_only(
                SocketAddr::from(([0, 0, 0, 0], 0)),
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
            )
            .map_err(|e| format!("failed to bind client-only QUIC peer: {e}"))?
        };
        let viewer_node_id = peer.node_id().to_hex();

        let raw = core
            .devices_screen_start(
                peer_daemon.clone(),
                source_mode.clone(),
                allow_input,
                Some(viewer_node_id),
            )
            .map_err(|e| e.to_string())?;

        let parsed = match parse_screen_start_response(&raw, &peer_daemon, &peer_label, allow_input)
        {
            Ok(p) => p,
            Err((cleanup_peer, cleanup_sid, msg)) => {
                if cleanup_sid.is_some() {
                    drop(core.devices_screen_stop(cleanup_peer, cleanup_sid));
                }
                return Err(msg);
            }
        };

        #[cfg(target_os = "linux")]
        let bridge = rt
            .block_on(RuneVideoBridge::new())
            .unwrap_or_else(|_| RuneVideoBridge::without_wgpu());
        #[cfg(not(target_os = "linux"))]
        let bridge = RuneVideoBridge::without_wgpu();

        let sid_ui = parsed.session_id.clone();
        let peer_ui = parsed.peer_daemon.clone();
        let label_ui = parsed.peer_label.clone();
        let mode_ui = parsed.source_mode.clone();
        let allow_ui = parsed.allow_input;
        app.update(move |s, _tx| {
            s.devices
                .screen_viewer
                .mark_negotiated(sid_ui, peer_ui, label_ui, mode_ui, allow_ui);
        });

        let host = Arc::new(SomewhereScreenHost {
            surface,
            bridge: Mutex::new(bridge),
            app: app.clone(),
            session_id: parsed.session_id.clone(),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
        });

        let handle = spawn_pinned_viewer(
            PinnedViewerConfig {
                peer,
                expected_host: parsed.expected_host,
                candidates: parsed.candidates,
                allow_input: parsed.allow_input,
            },
            host,
        );

        Ok(Self {
            handle,
            session_id: parsed.session_id,
            peer_daemon: parsed.peer_daemon,
            _rt: rt,
        })
    }

    #[must_use]
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub(crate) fn peer_daemon(&self) -> &str {
        &self.peer_daemon
    }

    /// Requests an immediate IDR recovery keyframe from the remote host.
    pub(crate) fn force_keyframe(&self) {
        self.handle.force_keyframe();
    }

    /// Gracefully sends `ReleaseAll` (when interactive) + `Shutdown` to the viewer thread.
    pub(crate) fn shutdown(&self) {
        self.handle.shutdown();
    }
}

struct SomewhereScreenHost {
    surface: NativeSurface,
    bridge: Mutex<RuneVideoBridge>,
    app: AppHandle<AppState>,
    session_id: String,
    /// Latest-wins cursor slot + coalescing flag so 120 Hz `PICR` updates never flood Rune UI.
    pending_cursor: Arc<Mutex<Option<CursorUpdate>>>,
    cursor_update_scheduled: Arc<AtomicBool>,
}

impl ScreenShareHost for SomewhereScreenHost {
    fn on_video_frame(&self, frame: &VideoFrame, _is_warmup: bool) -> FramePresentation {
        let mut bridge = self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match bridge.push_frame(&self.surface, frame) {
            Ok(res) => FramePresentation {
                presented: true,
                zero_copy: res.used_zero_copy,
                used_nv12_renderer: res.used_nv12_renderer,
                gpu_ms: res
                    .gpu_timing
                    .map_or(0.0, |gt| gt.gpu_done_us as f64 / 1000.0),
            },
            Err(_) => FramePresentation::default(),
        }
    }

    fn presented_frame_count(&self) -> Option<u64> {
        Some(self.surface.counts().1)
    }

    fn on_transport_discovered(&self, kind: SessionTransportKind, _label: String) {
        let transport_label = match kind {
            SessionTransportKind::DirectLan => "Direct LAN",
            SessionTransportKind::TailscaleDirect => "Tailscale",
            SessionTransportKind::DerpRelay => "Tailscale DERP",
        };
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                s.devices.screen_viewer.transport_label = transport_label.to_owned();
            }
        });
    }

    fn on_peer_connected(&self, _peer_addr: SocketAddr) {
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                s.devices.screen_viewer.active = true;
                s.devices.screen_viewer.connecting = false;
                s.devices.screen_viewer.status_label = "Live".into();
                s.devices.screen_viewer.error = None;
            }
        });
    }

    fn on_peer_disconnected(&self, _listen_addr: SocketAddr) {
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                let peer = s.devices.screen_viewer.peer_daemon.clone();
                let reason = s
                    .devices
                    .screen_viewer
                    .error
                    .clone()
                    .unwrap_or_else(|| "Disconnected from remote screen host".into());
                s.devices.screen_viewer.reset(Some(reason));
                if let Some(worker) = &s.backend {
                    worker.send(crate::backend::BackendCommand::DeviceScreenStop {
                        peer,
                        session_id: Some(sid),
                    });
                }
            }
        });
    }

    fn on_stats(&self, stats: SessionStats) {
        let status_label = match stats.status {
            SessionLinkStatus::Waiting => "Connecting",
            SessionLinkStatus::Live => "Live",
            SessionLinkStatus::IdleSkipping => "Idle",
            SessionLinkStatus::Degraded => "Degraded",
        };
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            if sv.session_id.as_deref() != Some(sid.as_str()) {
                return;
            }
            sv.connecting = stats.status == SessionLinkStatus::Waiting;
            sv.status_label = status_label.to_owned();
            if stats.width > 0 && stats.height > 0 {
                sv.width = stats.width;
                sv.height = stats.height;
            }
            sv.fps = stats.fps;
            sv.bitrate_mbps = stats.bitrate_mbps;
            sv.zero_copy = stats.zero_copy;
            sv.frames_rendered = stats.frames_rendered;
            if let Some(note) = stats.notice
                && note.to_ascii_lowercase().starts_with("error")
            {
                sv.error = Some(note);
            }
        });
    }

    fn on_cursor(&self, cursor: CursorUpdate) {
        {
            let mut slot = self
                .pending_cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(cursor);
        }
        if self
            .cursor_update_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let pending = Arc::clone(&self.pending_cursor);
            let scheduled = Arc::clone(&self.cursor_update_scheduled);
            let sid = self.session_id.clone();
            self.app.update_if(move |s, _tx| {
                scheduled.store(false, Ordering::Release);
                let latest = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                let Some(c) = latest else {
                    return false;
                };
                let sv = &mut s.devices.screen_viewer;
                if sv.session_id.as_deref() != Some(sid.as_str()) {
                    return false;
                }
                let nx = c.norm_x.clamp(0.0, 1.0);
                let ny = c.norm_y.clamp(0.0, 1.0);
                let changed = sv.cursor_visible != c.visible
                    || (sv.cursor_x - nx).abs() > 0.0005
                    || (sv.cursor_y - ny).abs() > 0.0005;
                sv.cursor_visible = c.visible;
                sv.cursor_x = nx;
                sv.cursor_y = ny;
                changed
            });
        }
    }

    fn on_rtt_ms(&self, rtt_ms: f64) {
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                s.devices.screen_viewer.rtt_ms = rtt_ms;
            }
        });
    }

    fn on_notice(&self, message: String) {
        let sid = self.session_id.clone();
        let lower = message.to_ascii_lowercase();
        let is_err =
            lower.starts_with("error") || lower.contains("failed") || lower.contains("timed out");
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() != Some(sid.as_str()) {
                return;
            }
            if is_err {
                s.devices.screen_viewer.error = Some(message.clone());
                s.devices.screen_viewer.connecting = false;
                s.set_error(message);
            } else {
                s.set_toast(message);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn parse_screen_start_orders_direct_lan_before_tailscale_and_honors_host_flags() {
        let host_hex = "a".repeat(64);
        let raw = serde_json::json!({
            "session_id": "screen-42",
            "peer": "01MAYBEPEER",
            "peer_label": "maybe",
            "answer": {
                "protocol_version": 1,
                "session_id": "screen-42",
                "host_node_id": host_hex,
                "host_label": "maybe",
                "source_mode": "virtual",
                "allow_input": false,
                "candidates": [
                    { "addr": "100.64.0.10:51000", "kind": "tailscale" },
                    { "addr": "192.168.0.65:51000", "kind": "direct_lan" }
                ],
                "topology": { "generation": 1, "displays": [] },
                "readiness": "ready",
                "permissions": {
                    "os_label": "Linux",
                    "responsible_app": "plugged-in-agent",
                    "entries": []
                }
            }
        })
        .to_string();

        let parsed = parse_screen_start_response(&raw, "fallback", "fallback-label", false)
            .expect("parse ok");
        assert_eq!(parsed.session_id, "screen-42");
        assert_eq!(parsed.peer_daemon, "01MAYBEPEER");
        assert_eq!(parsed.peer_label, "maybe");
        assert_eq!(parsed.source_mode, "virtual");
        assert!(!parsed.allow_input);
        assert_eq!(parsed.candidates.len(), 2);
        assert_eq!(parsed.candidates[0].1, PathKind::DirectLan);
        assert_eq!(
            parsed.candidates[0].0,
            "192.168.0.65:51000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(parsed.candidates[1].1, PathKind::Tailscale);
        assert_eq!(
            parsed.candidates[1].0,
            "100.64.0.10:51000".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn parse_screen_start_rejects_empty_candidates_and_returns_cleanup_ids() {
        let raw = serde_json::json!({
            "session_id": "screen-empty",
            "peer": "01MAYBEPEER",
            "peer_label": "maybe",
            "answer": {
                "protocol_version": 1,
                "session_id": "screen-empty",
                "host_node_id": "b".repeat(64),
                "host_label": "maybe",
                "source_mode": "display",
                "allow_input": false,
                "candidates": [],
                "topology": { "generation": 1, "displays": [] },
                "readiness": "ready",
                "permissions": {
                    "os_label": "Linux",
                    "responsible_app": "plugged-in-agent",
                    "entries": []
                }
            }
        })
        .to_string();

        let err = parse_screen_start_response(&raw, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(err.0.as_deref(), Some("01MAYBEPEER"));
        assert_eq!(err.1.as_deref(), Some("screen-empty"));
        assert!(err.2.contains("no dialable QUIC candidates"));
    }

    #[test]
    fn viewer_quic_runtime_drives_client_peer_across_spawn_pinned_viewer_thread() {
        struct CountingSink {
            connected: AtomicBool,
            frames: AtomicU64,
        }
        impl ScreenShareHost for CountingSink {
            fn on_video_frame(&self, _frame: &VideoFrame, _is_warmup: bool) -> FramePresentation {
                self.frames.fetch_add(1, Ordering::Release);
                FramePresentation {
                    presented: true,
                    zero_copy: false,
                    used_nv12_renderer: false,
                    gpu_ms: 0.1,
                }
            }
            fn on_peer_connected(&self, _peer_addr: SocketAddr) {
                self.connected.store(true, Ordering::Release);
            }
        }

        let viewer_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-viewer-quic")
            .enable_all()
            .build()
            .expect("viewer runtime");
        let viewer_peer = {
            let _enter = viewer_rt.enter();
            QuicPeer::bind_client_only(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
            )
            .expect("bind viewer peer")
        };

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-host-quic")
            .enable_all()
            .build()
            .expect("host runtime");
        let host_peer = {
            let _enter = host_rt.enter();
            QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
                viewer_peer.node_id(),
            )
            .expect("bind host peer")
        };
        let host_addr = host_peer.local_addr().expect("host addr");
        let host_node_id = host_peer.node_id();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        #[allow(clippy::disallowed_methods)]
        let host_task = host_rt.spawn(async move {
            if let Ok(Some(sess)) = host_peer.accept().await {
                drop((&mut stop_rx).await);
                sess.close();
            }
            host_peer.close();
        });

        let sink = Arc::new(CountingSink {
            connected: AtomicBool::new(false),
            frames: AtomicU64::new(0),
        });
        let handle = spawn_pinned_viewer(
            PinnedViewerConfig {
                peer: viewer_peer,
                expected_host: host_node_id,
                candidates: vec![(host_addr, PathKind::DirectLan)],
                allow_input: false,
            },
            Arc::clone(&sink) as Arc<dyn ScreenShareHost>,
        );

        let mut connected = false;
        for _ in 0..80 {
            if sink.connected.load(Ordering::Acquire) {
                connected = true;
                break;
            }
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(
            connected,
            "client-only QuicPeer bound on viewer runtime must complete handshake from pinned viewer thread"
        );

        // Verify drop order: handle drops before viewer_rt without hanging.
        drop(handle);
        drop(stop_tx);
        drop(host_rt.block_on(host_task));
        drop(viewer_rt);
        drop(host_rt);
    }
}

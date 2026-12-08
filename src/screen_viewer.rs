//! Zero-copy GPU mutually-pinned screen viewer for `Somewhere.app` (Seat Wire Protocol v2, ADR-004).
//!
//! Coordinates dual-channel (`VO` control + `VI` media) viewer endpoint binding via
//! `PinnedViewerTransport::bind_for_direction`, `swd` signaling (`POST /v1/devices/screen/start`),
//! fail-closed Seat v2 `ViewerSessionGrant` validation (rejecting legacy v1 answers), candidate
//! ordering (`DirectLan` first, `Tailscale` fallback), and zero-copy frame presentation through
//! `RuneVideoBridge` into Rune's [`NativeSurface`].

#[cfg(feature = "plugged-in-live")]
use std::fmt;
#[cfg(feature = "plugged-in-live")]
use std::net::{IpAddr, Ipv4Addr};
#[cfg(feature = "plugged-in-live")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "plugged-in-live")]
use std::sync::{Arc, Mutex};

#[cfg(feature = "plugged-in-live")]
use plugged_in_desktop_surface::{RuneVideoBridge, install_frame_presented_observer};
#[cfg(any(test, feature = "plugged-in-live"))]
use plugged_in_protocol::{
    CandidateAddr, CandidateKind, SEAT_PROTOCOL_VERSION, ScreenDialDirection, ScreenPermission,
    ScreenShareAnswer, ViewerSessionGrant, is_valid_session_binding_token,
};
use plugged_in_protocol::{CursorOwner, CursorShape, InputKind};
#[cfg(feature = "plugged-in-live")]
use plugged_in_session::{
    PinnedViewerConfig, PinnedViewerHandle, PinnedViewerTransport, spawn_pinned_viewer,
};
use rune::{AppHandle, NativeSurface};
#[cfg(any(test, feature = "plugged-in-live"))]
use serde_json::Value;
use sw_client_core::Core;

use crate::screen_input::ScreenInputSink;
#[cfg(feature = "plugged-in-live")]
use crate::screen_viewer_host::SomewhereScreenHost;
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
    pub(crate) input_paused: bool,
    pub(crate) input_sink: ScreenInputSink,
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
    pub(crate) cursor_shape: CursorShape,
    pub(crate) cursor_hotspot_x: f32,
    pub(crate) cursor_hotspot_y: f32,
    pub(crate) cursor_scale: f32,
    pub(crate) cursor_owner: CursorOwner,
    pub(crate) waiting_hint: Option<String>,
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
            input_paused: false,
            input_sink: ScreenInputSink::new(),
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
            cursor_shape: CursorShape::Arrow,
            cursor_hotspot_x: 0.0,
            cursor_hotspot_y: 0.0,
            cursor_scale: 1.0,
            cursor_owner: CursorOwner::EmbeddedInVideo,
            waiting_hint: None,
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

    /// True when live in-window mouse/keyboard/scroll events should be forwarded to the host.
    /// Requires at least one rendered video frame with valid dimensions so users never blindly
    /// inject input onto a black `0`-frame waiting canvas.
    #[must_use]
    pub(crate) fn can_send_input(&self) -> bool {
        self.active
            && !self.connecting
            && self.allow_input
            && !self.input_paused
            && self.frames_rendered > 0
            && self.width > 0
            && self.height > 0
    }

    /// Pauses or resumes live remote input forwarding; pausing immediately sends `ReleaseAll`.
    pub(crate) fn set_input_paused(&mut self, paused: bool) {
        let was_paused = self.input_paused;
        self.input_paused = paused;
        if !was_paused && paused && self.active && self.allow_input {
            self.input_sink.release_all_now();
        }
    }

    /// Forwards one input event when `can_send_input()` holds; returns true when dispatched.
    pub(crate) fn send_input(&self, kind: InputKind, code: u16, val_a: i32, val_b: i32) -> bool {
        if !self.can_send_input() {
            return false;
        }
        let _ev = self.input_sink.forward_kind(kind, code, val_a, val_b);
        true
    }

    /// Ungated `ReleaseAll` burst for `FocusLost` safety (fires even if `input_paused` was just
    /// toggled, while staying a no-op for view-only or inactive sessions).
    pub(crate) fn release_all_ungated(&self) {
        if self.active && self.allow_input {
            self.input_sink.release_all_now();
        }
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
        self.input_paused = false;
        self.input_sink = ScreenInputSink::new();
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
        self.cursor_owner = CursorOwner::EmbeddedInVideo;
        self.waiting_hint = None;
        self.error = None;
    }

    /// Records the negotiated session identity and host-authoritative mode/input flags.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn mark_negotiated(
        &mut self,
        session_id: String,
        peer_daemon: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
        input_sink: ScreenInputSink,
    ) {
        self.active = true;
        self.connecting = true;
        self.session_id = Some(session_id);
        self.peer_daemon = Some(peer_daemon);
        self.peer_label = peer_label;
        self.source_mode = source_mode;
        self.allow_input = allow_input;
        self.input_paused = false;
        self.input_sink = input_sink;
        self.status_label = "Connecting".into();
        self.cursor_owner = CursorOwner::EmbeddedInVideo;
        self.waiting_hint = None;
        self.error = None;
    }

    /// Resets live viewer telemetry while preserving the shared GPU [`NativeSurface`].
    pub(crate) fn reset(&mut self, error: Option<String>) {
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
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

#[cfg(any(test, feature = "plugged-in-live"))]
fn validate_pin_hex(hex_str: &str) -> Result<(), String> {
    let s = hex_str.trim();
    if s.len() != 64 {
        return Err(format!("expected 64 hex chars, got {}", s.len()));
    }
    for idx in (0..64).step_by(2) {
        u8::from_str_radix(&s[idx..idx + 2], 16)
            .map_err(|e| format!("invalid hex byte at {idx}: {e}"))?;
    }
    Ok(())
}

#[cfg(any(test, feature = "plugged-in-live"))]
fn sort_lan_before_tailscale(candidates: &[CandidateAddr]) -> Vec<CandidateAddr> {
    let mut lan = Vec::with_capacity(candidates.len());
    let mut tailscale = Vec::new();
    for cand in candidates {
        if cand.addr.port() == 0 {
            continue;
        }
        match cand.kind {
            CandidateKind::DirectLan => lan.push(cand.clone()),
            CandidateKind::Tailscale => tailscale.push(cand.clone()),
        }
    }
    lan.extend(tailscale);
    lan
}

/// Decoded and validated Seat v2 `/v1/devices/screen/start` response.
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedScreenStart {
    pub(crate) session_id: String,
    pub(crate) peer_daemon: String,
    pub(crate) peer_label: String,
    pub(crate) source_mode: String,
    pub(crate) allow_input: bool,
    pub(crate) viewer_grant: ViewerSessionGrant,
}

/// Parses and validates `{ session_id, peer, peer_label, answer, viewer_grant }` from
/// `POST /v1/devices/screen/start` under Seat Wire Protocol v2 (ADR-004).
///
/// Fails closed on legacy `protocol_version < 2`, missing/mismatched `viewer_grant`, invalid
/// 32-hex `session_binding_token`, or empty `VO`/`VI` candidates for `ViewerDialsHost`. Orders
/// both `control_candidates` and `media_candidates` with `DirectLan` before `Tailscale`, and
/// clamps `viewer_grant.permissions` against requested and host-authoritative interaction flags.
#[cfg(any(test, feature = "plugged-in-live"))]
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

    if answer.protocol_version < SEAT_PROTOCOL_VERSION {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!(
                "peer {peer_label} returned unsupported Seat protocol_version {} (expected >= {SEAT_PROTOCOL_VERSION})",
                answer.protocol_version
            ),
        ));
    }

    let Some(grant_val) = root.get("viewer_grant") else {
        return Err((
            cleanup_peer,
            cleanup_sid,
            "screen start response missing Seat v2 `viewer_grant` payload".into(),
        ));
    };
    let mut grant =
        serde_json::from_value::<ViewerSessionGrant>(grant_val.clone()).map_err(|e| {
            (
                cleanup_peer.clone(),
                cleanup_sid.clone(),
                format!("failed to decode ViewerSessionGrant: {e}"),
            )
        })?;

    if grant.session_id.trim() != resolved_session_id {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!(
                "viewer_grant session_id {:?} does not match response session_id {:?}",
                grant.session_id, resolved_session_id
            ),
        ));
    }
    validate_pin_hex(&grant.host_node_id).map_err(|e| {
        (
            cleanup_peer.clone(),
            cleanup_sid.clone(),
            format!("invalid host_node_id in ViewerSessionGrant: {e}"),
        )
    })?;
    if let Some(ref media_pin) = grant.host_media_node_id {
        validate_pin_hex(media_pin).map_err(|e| {
            (
                cleanup_peer.clone(),
                cleanup_sid.clone(),
                format!("invalid host_media_node_id in ViewerSessionGrant: {e}"),
            )
        })?;
    }
    if !is_valid_session_binding_token(&grant.session_binding_token) {
        return Err((
            cleanup_peer,
            cleanup_sid,
            "viewer_grant session_binding_token must be 32 lowercase hex chars".into(),
        ));
    }

    grant.control_candidates = sort_lan_before_tailscale(&grant.control_candidates);
    grant.media_candidates = sort_lan_before_tailscale(&grant.media_candidates);
    if grant.direction == ScreenDialDirection::ViewerDialsHost
        && (grant.control_candidates.is_empty() || grant.media_candidates.is_empty())
    {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!(
                "peer {peer_label} returned incomplete dual-channel (VO+VI) QUIC candidates for screen sharing"
            ),
        ));
    }

    let effective_interactive = requested_allow_input
        && answer.allow_input
        && answer.permissions == ScreenPermission::Interactive
        && grant.permissions == ScreenPermission::Interactive;
    grant.permissions = if effective_interactive {
        ScreenPermission::Interactive
    } else {
        ScreenPermission::ViewOnly
    };

    Ok(ParsedScreenStart {
        session_id: resolved_session_id,
        peer_daemon,
        peer_label,
        source_mode: answer.source_mode,
        allow_input: effective_interactive,
        viewer_grant: grant,
    })
}

#[cfg(not(feature = "plugged-in-live"))]
#[derive(Debug)]
pub(crate) struct ActivePinnedViewer(std::convert::Infallible);

#[cfg(not(feature = "plugged-in-live"))]
impl Drop for ActivePinnedViewer {
    fn drop(&mut self) {}
}

#[cfg(not(feature = "plugged-in-live"))]
impl ActivePinnedViewer {
    pub(crate) fn start(
        _c: &Core,
        _a: &AppHandle<AppState>,
        _s: Option<NativeSurface>,
        _d: String,
        _l: String,
        _m: String,
        _i: bool,
    ) -> Result<Self, String> {
        Err("Live QUIC screen viewing requires `--features plugged-in-live`.".into())
    }
    #[must_use]
    pub(crate) fn session_id(&self) -> &str {
        match self.0 {}
    }
    #[must_use]
    pub(crate) fn peer_daemon(&self) -> &str {
        match self.0 {}
    }
    pub(crate) fn force_keyframe(&self) {}
    pub(crate) fn shutdown(&self) {}
}

/// Owned handle to a live dual-channel (`VO` + `VI`) mutually-pinned screen viewer on `DeviceWorker`.
#[cfg(feature = "plugged-in-live")]
pub(crate) struct ActivePinnedViewer {
    handle: PinnedViewerHandle,
    input_sink: ScreenInputSink,
    session_id: String,
    peer_daemon: String,
    intentional_shutdown: Arc<AtomicBool>,
}

#[cfg(feature = "plugged-in-live")]
impl fmt::Debug for ActivePinnedViewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivePinnedViewer")
            .field("session_id", &self.session_id)
            .field("peer_daemon", &self.peer_daemon)
            .field("allow_input", &self.handle.allow_input())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "plugged-in-live")]
impl ActivePinnedViewer {
    /// Negotiates a Seat v2 dual-channel mutually-pinned screen session via `swd` and spawns the
    /// zero-copy GPU viewer.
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

        // Bind both `VO` (InteractiveVoice/Input) and `VI` (InteractiveVideo/Media) client-only
        // endpoints on `plugged-in-session`'s `'static` sync QUIC reactor so endpoint drivers
        // outlive every `PinnedViewerHandle::drop` drain.
        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            ScreenDialDirection::ViewerDialsHost,
        )
        .map_err(|e| format!("failed to bind dual-channel viewer QUIC endpoints: {e}"))?;

        let raw = core
            .devices_screen_start_v2(
                peer_daemon.clone(),
                source_mode,
                allow_input,
                Some(advert.control_node_id.to_hex()),
                Some(advert.media_node_id.to_hex()),
                Some("spki_der_sha256_v2".into()),
                Some("viewer_dials_host".into()),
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

        let cfg = match PinnedViewerConfig::from_grant(&parsed.viewer_grant, transport) {
            Ok(cfg) => cfg,
            Err(msg) => {
                drop(core.devices_screen_stop(Some(parsed.peer_daemon), Some(parsed.session_id)));
                return Err(msg);
            }
        };

        #[cfg(target_os = "linux")]
        let bridge = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("create tokio runtime: {e}"))
            .and_then(|rt| rt.block_on(RuneVideoBridge::new()))
        {
            Ok(bridge) => bridge,
            Err(e) => {
                drop(core.devices_screen_stop(Some(parsed.peer_daemon), Some(parsed.session_id)));
                return Err(format!("failed to initialize Linux GPU video bridge: {e}"));
            }
        };
        #[cfg(not(target_os = "linux"))]
        let bridge = RuneVideoBridge::without_wgpu();

        let input_sink = ScreenInputSink::new();
        let sink_ui = input_sink.clone();
        let sid_ui = parsed.session_id.clone();
        let peer_ui = parsed.peer_daemon.clone();
        let label_ui = parsed.peer_label.clone();
        let mode_ui = parsed.source_mode.clone();
        let allow_ui = parsed.allow_input;
        app.update(move |s, _tx| {
            s.devices
                .screen_viewer
                .mark_negotiated(sid_ui, peer_ui, label_ui, mode_ui, allow_ui, sink_ui);
        });

        let intentional_shutdown = Arc::new(AtomicBool::new(false));
        let surface_for_observer = surface.clone();
        let host = Arc::new(SomewhereScreenHost {
            surface,
            bridge: Mutex::new(bridge),
            app: app.clone(),
            session_id: parsed.session_id.clone(),
            intentional_shutdown: Arc::clone(&intentional_shutdown),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
            first_frame_seen: AtomicBool::new(false),
            presentation_error_reported: AtomicBool::new(false),
        });

        let handle = spawn_pinned_viewer(cfg, host);
        let handle_for_observer = handle.clone();
        install_frame_presented_observer(&surface_for_observer, move |frame_id, present_ts_us| {
            handle_for_observer.frame_presented(frame_id, present_ts_us);
        });
        input_sink.attach_live(handle.clone());

        Ok(Self {
            handle,
            input_sink,
            session_id: parsed.session_id,
            peer_daemon: parsed.peer_daemon,
            intentional_shutdown,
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
        self.intentional_shutdown.store(true, Ordering::Release);
        self.input_sink.detach_live();
        self.handle.shutdown();
    }
}

#[cfg(feature = "plugged-in-live")]
impl Drop for ActivePinnedViewer {
    fn drop(&mut self) {
        self.intentional_shutdown.store(true, Ordering::Release);
        self.input_sink.detach_live();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn sample_v2_response(
        protocol_version: u32,
        include_grant: bool,
        ctrl_candidates: serde_json::Value,
        media_candidates: serde_json::Value,
    ) -> String {
        let host_ctrl = "a".repeat(64);
        let host_media = "b".repeat(64);
        let token = "0123456789abcdef0123456789abcdef";
        let mut root = serde_json::json!({
            "session_id": "screen-42",
            "peer": "01MAYBEPEER",
            "peer_label": "maybe",
            "answer": {
                "protocol_version": protocol_version,
                "session_id": "screen-42",
                "pin_scheme": "spki_der_sha256_v2",
                "direction": "viewer_dials_host",
                "host_node_id": host_ctrl,
                "host_media_node_id": host_media,
                "host_label": "maybe",
                "source_mode": "virtual",
                "permissions": "interactive",
                "allow_input": true,
                "control_candidates": ctrl_candidates,
                "media_candidates": media_candidates,
                "topology": { "generation": 1, "displays": [] },
                "readiness": "ready",
                "os_permissions": {
                    "os_label": "Linux",
                    "responsible_app": "plugged-in-agent",
                    "entries": []
                }
            }
        });
        if include_grant {
            root["viewer_grant"] = serde_json::json!({
                "session_id": "screen-42",
                "host_label": "maybe",
                "host_node_id": "a".repeat(64),
                "host_media_node_id": "b".repeat(64),
                "pin_scheme": "spki_der_sha256_v2",
                "direction": "viewer_dials_host",
                "permissions": "interactive",
                "control_candidates": ctrl_candidates,
                "media_candidates": media_candidates,
                "session_binding_token": token,
                "expires_at_unix_s": 0
            });
        }
        root.to_string()
    }

    #[test]
    fn parse_screen_start_orders_direct_lan_before_tailscale_and_clamps_permissions() {
        let ctrl = serde_json::json!([
            { "addr": "100.64.0.10:51000", "kind": "tailscale" },
            { "addr": "192.168.0.65:51000", "kind": "direct_lan" }
        ]);
        let media = serde_json::json!([
            { "addr": "100.64.0.10:51001", "kind": "tailscale" },
            { "addr": "192.168.0.65:51001", "kind": "direct_lan" }
        ]);
        let raw = sample_v2_response(2, true, ctrl, media);

        // Caller requested view-only (`requested_allow_input = false`), so even though host
        // offered `interactive`, the resulting grant MUST clamp to `ViewOnly`.
        let parsed = parse_screen_start_response(&raw, "fallback", "fallback-label", false)
            .expect("parse v2 ok");
        assert_eq!(parsed.session_id, "screen-42");
        assert_eq!(parsed.peer_daemon, "01MAYBEPEER");
        assert_eq!(parsed.peer_label, "maybe");
        assert_eq!(parsed.source_mode, "virtual");
        assert!(!parsed.allow_input);
        assert_eq!(parsed.viewer_grant.permissions, ScreenPermission::ViewOnly);
        assert_eq!(
            parsed.viewer_grant.control_candidates[0].addr,
            "192.168.0.65:51000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.control_candidates[1].addr,
            "100.64.0.10:51000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.media_candidates[0].addr,
            "192.168.0.65:51001".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.media_candidates[1].addr,
            "100.64.0.10:51001".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn parse_screen_start_rejects_v1_missing_grant_and_incomplete_legs_with_cleanup_ids() {
        let cands = serde_json::json!([{ "addr": "192.168.0.65:51000", "kind": "direct_lan" }]);

        // 1. Legacy Seat v1 answer must fail closed with cleanup IDs so `swd` rolls back.
        let v1_raw = sample_v2_response(1, true, cands.clone(), cands.clone());
        let v1_err =
            parse_screen_start_response(&v1_raw, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(v1_err.0.as_deref(), Some("01MAYBEPEER"));
        assert_eq!(v1_err.1.as_deref(), Some("screen-42"));
        assert!(v1_err.2.contains("unsupported Seat protocol_version 1"));

        // 2. Missing `viewer_grant` must fail closed.
        let no_grant = sample_v2_response(2, false, cands.clone(), cands.clone());
        let ng_err =
            parse_screen_start_response(&no_grant, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(ng_err.1.as_deref(), Some("screen-42"));
        assert!(ng_err.2.contains("viewer_grant"));

        // 3. Missing media leg (`VI` candidates empty) must fail closed.
        let no_media = sample_v2_response(2, true, cands, serde_json::json!([]));
        let nm_err =
            parse_screen_start_response(&no_media, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(nm_err.1.as_deref(), Some("screen-42"));
        assert!(nm_err.2.contains("incomplete dual-channel"));
    }

    #[test]
    fn cross_repo_contract_decodes_sw_client_core_fake_daemon_v2_response() {
        use crate::backend::make_core_config;
        use std::path::Path;
        use std::sync::Arc;
        use sw_client_core::SystemClock;
        use sw_client_core::fake::FakeDaemon;
        use sw_client_core::fixture::load_client_fixture;

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-screen-v2-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let raw = core
            .devices_screen_start_v2(
                "maybe".into(),
                "virtual".into(),
                true,
                Some("1".repeat(64)),
                Some("2".repeat(64)),
                Some("spki_der_sha256_v2".into()),
                Some("viewer_dials_host".into()),
            )
            .expect("fake devices_screen_start_v2");
        let parsed =
            parse_screen_start_response(&raw, "maybe", "maybe", true).expect("v2 contract ok");
        assert_eq!(parsed.session_id, "screen-fake-01");
        assert_eq!(parsed.source_mode, "virtual");
        assert!(parsed.allow_input);
        assert_eq!(
            parsed.viewer_grant.permissions,
            ScreenPermission::Interactive
        );
        assert_eq!(parsed.viewer_grant.control_candidates.len(), 1);
        assert_eq!(parsed.viewer_grant.media_candidates.len(), 1);
        fake.stop();
    }

    #[test]
    fn screen_viewer_defaults_to_embedded_cursor_and_blocks_input_until_first_frame() {
        let mut sv = ScreenViewerState::default();
        assert_eq!(sv.cursor_owner, CursorOwner::EmbeddedInVideo);
        assert!(!sv.can_send_input());

        sv.active = true;
        sv.connecting = false;
        sv.allow_input = true;
        sv.input_paused = false;
        assert!(
            !sv.can_send_input(),
            "zero-frame waiting canvas must not forward blind mouse/keyboard input"
        );

        sv.frames_rendered = 1;
        assert!(
            !sv.can_send_input(),
            "valid stream dimensions are required before forwarding input"
        );

        sv.width = 1920;
        sv.height = 1080;
        assert!(
            sv.can_send_input(),
            "interactive session with rendered frames and valid dimensions forwards input"
        );
    }

    #[cfg(feature = "plugged-in-live")]
    #[test]
    fn dual_channel_viewer_completes_magic_bind_and_drops_cleanly_from_sync_thread() {
        use plugged_in_media::VideoFrame;
        use plugged_in_platform::{BufferProfile, TrafficClass};
        use plugged_in_protocol::PinScheme;
        use plugged_in_session::{
            BindLegRole, FramePresentation, ScreenShareHost, SingleUseBindSlot, accept_pinned_leg,
            generate_session_binding_token,
        };
        use plugged_in_transport::{PathKind, QuicPeer};
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;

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

        // Bind both viewer legs from a synchronous non-Tokio test thread, proving
        // `PinnedViewerTransport::bind_for_direction` lazily drives both QUIC endpoints.
        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            ScreenDialDirection::ViewerDialsHost,
        )
        .expect("bind dual-channel viewer transport");
        assert_ne!(
            advert.control_node_id, advert.media_node_id,
            "VO and VI viewer endpoints must use distinct ephemeral TLS pins"
        );

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-host-quic-v2")
            .enable_all()
            .build()
            .expect("host runtime");
        let (host_ctrl, host_media) = {
            let _enter = host_rt.enter();
            let ctrl = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVoice,
                BufferProfile::Input,
                advert.control_node_id,
            )
            .expect("bind host VO control");
            let media = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
                advert.media_node_id,
            )
            .expect("bind host VI media");
            (ctrl, media)
        };
        let host_ctrl_addr = host_ctrl.local_addr().expect("host ctrl addr");
        let host_media_addr = host_media.local_addr().expect("host media addr");
        let host_ctrl_id = host_ctrl.node_id();
        let host_media_id = host_media.node_id();
        let token = generate_session_binding_token().expect("generate token");
        let slot = Arc::new(SingleUseBindSlot::new("screen-live-v2", &token).expect("bind slot"));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

        #[allow(clippy::disallowed_methods)]
        let host_task = host_rt.spawn(async move {
            let accepted = tokio::try_join!(
                accept_pinned_leg(
                    &host_ctrl,
                    BindLegRole::Control,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
                accept_pinned_leg(
                    &host_media,
                    BindLegRole::Media,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
            );
            if let Ok((ctrl_sess, media_sess)) = accepted {
                drop(stop_rx.await);
                ctrl_sess.close();
                media_sess.close();
            }
            host_ctrl.close();
            host_media.close();
        });

        let grant = ViewerSessionGrant {
            session_id: "screen-live-v2".into(),
            host_label: "loopback-host".into(),
            host_node_id: host_ctrl_id.to_hex(),
            host_media_node_id: Some(host_media_id.to_hex()),
            pin_scheme: PinScheme::SpkiDerSha256V2,
            direction: ScreenDialDirection::ViewerDialsHost,
            permissions: ScreenPermission::ViewOnly,
            control_candidates: vec![CandidateAddr {
                addr: host_ctrl_addr,
                kind: CandidateKind::DirectLan,
            }],
            media_candidates: vec![CandidateAddr {
                addr: host_media_addr,
                kind: CandidateKind::DirectLan,
            }],
            session_binding_token: token,
            expires_at_unix_s: 0,
        };
        let cfg = PinnedViewerConfig::from_grant(&grant, transport).expect("config from grant");

        let sink = Arc::new(CountingSink {
            connected: AtomicBool::new(false),
            frames: AtomicU64::new(0),
        });
        let handle = spawn_pinned_viewer(cfg, Arc::clone(&sink) as Arc<dyn ScreenShareHost>);

        let mut connected = false;
        for _ in 0..100 {
            if sink.connected.load(Ordering::Acquire) {
                connected = true;
                break;
            }
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            connected,
            "dual-channel VO+VI PinnedViewerTransport must complete mutual TLS + MAGIC_BIND handshake"
        );

        drop(handle);
        drop(stop_tx);
        drop(host_rt.block_on(host_task));
        drop(host_rt);
    }
}

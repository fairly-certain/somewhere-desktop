//! Zero-copy GPU mutually-pinned screen viewer for `Somewhere.app` (Seat Wire Protocol v2, ADR-004).
//!
//! Coordinates dual-channel (`VO` control + `VI` media) viewer endpoint binding via
//! `PinnedViewerTransport::bind_for_direction`, `swd` signaling (`POST /v1/devices/screen/start`),
//! fail-closed Seat v2 `ViewerSessionGrant` validation (rejecting legacy v1 answers), candidate
//! ordering (`DirectLan` first, `Tailscale` fallback), and zero-copy frame presentation through
//! `RuneVideoBridge` into Rune's [`NativeSurface`].

pub(crate) mod attempt;
mod cursor;
#[cfg(any(test, feature = "plugged-in-live"))]
pub(crate) mod presentation;
pub(crate) mod receiver;
use attempt::Attempt;
use std::sync::Arc;

#[cfg(feature = "plugged-in-live")]
use std::fmt;
#[cfg(feature = "plugged-in-live")]
use std::net::{IpAddr, Ipv4Addr};
#[cfg(feature = "plugged-in-live")]
use std::sync::Mutex;
#[cfg(feature = "plugged-in-live")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(feature = "plugged-in-live")]
use plugged_in_desktop_surface::RuneVideoBridge;
#[cfg(feature = "plugged-in-live")]
use plugged_in_protocol::ScreenDialDirection;
use plugged_in_protocol::StressDirective;
use plugged_in_protocol::{CursorOwner, CursorShape, InputKind};
#[cfg(feature = "plugged-in-live")]
use plugged_in_session::{
    PinnedViewerConfig, PinnedViewerHandle, PinnedViewerTransport, SessionFlightRecorder,
    StressController, spawn_pinned_viewer,
};
use rune::{AppHandle, Live, NativeSurface};
use sw_client_core::Core;

use crate::link_hud::{LinkRoute, WaterfallHud};
use crate::screen_input::ScreenInputSink;
#[cfg(feature = "plugged-in-live")]
use crate::screen_viewer_grant::parse_screen_start_response;
#[cfg(feature = "plugged-in-live")]
use crate::screen_viewer_host::{SomewhereScreenHost, VideoBridgeSlot};
use crate::state::AppState;

#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaterfallReceiverDigest {
    session_submitted: Option<u64>,
    fec_recovered: Option<u64>,
    decode_thousandths: Option<i64>,
    gpu_thousandths: Option<i64>,
    drops_detail: [u64; 8],
}

/// Displayed telemetry snapshot used by `on_stats` to skip full UI rebuilds when no visible
/// header, telemetry-strip, or open waterfall metric changed.
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TelemetryDigest {
    status_label: String,
    transport_label: String,
    route: LinkRoute,
    width: u32,
    height: u32,
    sampled: bool,
    fps_rounded: Option<i64>,
    bitrate_tenths: Option<i64>,
    rtt_thousandths: Option<i64>,
    gpu_confirmed: u64,
    drops_total: Option<u64>,
    needs_keyframe: Option<bool>,
    renderer_pending: bool,
    zero_copy: bool,
    frames_nonzero: bool,
    waiting_hint: Option<String>,
    error: Option<String>,
    waterfall_visible: bool,
    waterfall_samples: usize,
    waterfall_receiver: Option<WaterfallReceiverDigest>,
}

/// Pure UI-facing state for an active (or connecting) zero-copy GPU screen-viewing session.
///
/// Stored on [`crate::plugged_in::DevicesState`] so [`AppState`] stays `Clone + Debug`.
/// The owning [`ActivePinnedViewer`] lives exclusively on `DeviceWorker`.
#[derive(Debug, Clone)]
pub(crate) struct ScreenViewerState {
    pub(crate) attempt: Option<Arc<Attempt>>,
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
    /// Carrier tier and relay flag driving the `Relayed · Low-Bandwidth` pill (ADR-006).
    pub(crate) route: LinkRoute,
    /// Toggleable Live Waterfall & Stress Suite HUD.
    pub(crate) waterfall: WaterfallHud,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f64,
    pub(crate) bitrate_mbps: f64,
    pub(crate) rtt_ms: Option<f64>,
    pub(crate) zero_copy: bool,
    pub(crate) frames_rendered: u64,
    pub(crate) prediction: cursor::CursorPrediction,
    pub(crate) cursor_visible: bool,
    pub(crate) cursor_x: f32,
    pub(crate) cursor_y: f32,
    pub(crate) cursor_shape: CursorShape,
    pub(crate) cursor_hotspot_x: f32,
    pub(crate) cursor_hotspot_y: f32,
    pub(crate) cursor_scale: f32,
    pub(crate) cursor_owner: CursorOwner,
    /// Top-left of the cursor overlay inside `devices-screen-canvas`, in logical points. Bound
    /// with `El::live_offset` so pointer moves and 120 Hz `PICR` updates redraw without running
    /// the view.
    pub(crate) cursor_offset: Live<[f32; 2]>,
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) telemetry_digest: Option<TelemetryDigest>,
    pub(crate) waiting_hint: Option<String>,
    pub(crate) error: Option<String>,
    /// Last measured logical canvas dimensions (`[width, height]`) for cursor overlay mapping.
    pub(crate) viewport_size: [f32; 2],
}

impl Default for ScreenViewerState {
    fn default() -> Self {
        Self {
            attempt: None,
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
            route: LinkRoute::default(),
            waterfall: WaterfallHud::default(),
            width: 0,
            height: 0,
            fps: 0.0,
            bitrate_mbps: 0.0,
            rtt_ms: None,
            zero_copy: false,
            frames_rendered: 0,
            prediction: cursor::CursorPrediction::default(),
            cursor_visible: false,
            cursor_x: 0.5,
            cursor_y: 0.5,
            cursor_shape: CursorShape::Arrow,
            cursor_hotspot_x: 0.0,
            cursor_hotspot_y: 0.0,
            cursor_scale: 1.0,
            cursor_owner: CursorOwner::EmbeddedInVideo,
            cursor_offset: Live::new([0.0, 0.0]),
            #[cfg(any(test, feature = "plugged-in-live"))]
            telemetry_digest: None,
            waiting_hint: None,
            error: None,
            viewport_size: [0.0, 0.0],
        }
    }
}

impl ScreenViewerState {
    pub(crate) fn attempt_id(&self) -> Option<u64> {
        self.attempt.as_ref().map(|a| a.id)
    }

    pub(crate) fn owns(&self, attempt: &Arc<Attempt>) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, attempt))
            && !attempt.cancelled()
    }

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
            && self.attempt.as_ref().is_none_or(|a| !a.cancelled())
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
        if paused {
            self.finish_prediction();
        }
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
    ) -> Arc<Attempt> {
        self.release_all_ungated();
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
        self.waterfall.clear();
        let attempt = Arc::new(Attempt::new(source_mode.clone(), allow_input));
        self.attempt = Some(Arc::clone(&attempt));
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
        self.route = LinkRoute::default();
        self.width = 0;
        self.height = 0;
        self.fps = 0.0;
        self.bitrate_mbps = 0.0;
        self.rtt_ms = None;
        self.zero_copy = false;
        self.frames_rendered = 0;
        self.cursor_visible = false;
        self.prediction = cursor::CursorPrediction::default();
        self.cursor_owner = CursorOwner::EmbeddedInVideo;
        self.sync_cursor_offset();
        #[cfg(any(test, feature = "plugged-in-live"))]
        {
            self.telemetry_digest = None;
        }
        self.waiting_hint = None;
        self.error = None;
        attempt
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
        self.prediction = cursor::CursorPrediction::default();
        self.cursor_owner = CursorOwner::EmbeddedInVideo;
        self.sync_cursor_offset();
        #[cfg(any(test, feature = "plugged-in-live"))]
        {
            self.telemetry_digest = None;
        }
        self.waiting_hint = None;
        self.error = None;
    }

    /// Resets live viewer telemetry while preserving the shared GPU [`NativeSurface`].
    pub(crate) fn reset(&mut self, error: Option<String>) {
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
        let surface = self.surface.clone();
        let viewport_size = self.viewport_size;
        let waterfall_visible = self.waterfall.visible;
        *self = Self {
            surface,
            error,
            viewport_size,
            ..Self::default()
        };
        self.waterfall.visible = waterfall_visible;
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    fn compute_telemetry_digest(
        &self,
        receiver: Option<receiver::ReceiverHealth>,
    ) -> TelemetryDigest {
        let sampled = self.waterfall.samples().next().is_some();
        let quantise = |v: f64, scale: f64| v.is_finite().then(|| (v * scale).round() as i64);
        let fps_rounded = (sampled || self.fps > 0.0)
            .then(|| quantise(self.fps, 1.0))
            .flatten();
        let bitrate_tenths = (sampled || self.bitrate_mbps > 0.0)
            .then(|| quantise(self.bitrate_mbps, 10.0))
            .flatten();
        let rtt_thousandths = receiver
            .and_then(|h| h.control_rtt_ms)
            .or(self.rtt_ms)
            .and_then(|v| quantise(v, 1000.0));
        let gpu_confirmed = receiver
            .map(|h| h.gpu_confirmed)
            .unwrap_or(self.frames_rendered);
        let renderer_pending = self.attempt.is_some()
            && receiver.is_none_or(|h| h.session_submitted.unwrap_or_default() == 0);
        let waterfall_receiver = self
            .waterfall
            .visible
            .then(|| {
                receiver.map(|h| {
                    let d = h.drops;
                    WaterfallReceiverDigest {
                        session_submitted: h.session_submitted,
                        fec_recovered: h.fec_recovered,
                        decode_thousandths: h
                            .reassembly_to_decode_ms
                            .and_then(|v| quantise(v, 1000.0)),
                        gpu_thousandths: h.bridge_gpu_ms.and_then(|v| quantise(v, 1000.0)),
                        drops_detail: [
                            d.total,
                            d.incomplete,
                            d.lost,
                            d.suppressed,
                            d.queue_full,
                            d.decode_error,
                            d.surface,
                            d.other,
                        ],
                    }
                })
            })
            .flatten();
        TelemetryDigest {
            status_label: self.status_label.clone(),
            transport_label: self.transport_label.clone(),
            route: self.route,
            width: self.width,
            height: self.height,
            sampled,
            fps_rounded,
            bitrate_tenths,
            rtt_thousandths,
            gpu_confirmed,
            drops_total: receiver.map(|h| h.drops.total),
            needs_keyframe: receiver.and_then(|h| h.needs_keyframe),
            renderer_pending,
            zero_copy: self.zero_copy,
            frames_nonzero: self.frames_rendered > 0,
            waiting_hint: self.waiting_hint.clone(),
            error: self.error.clone(),
            waterfall_visible: self.waterfall.visible,
            waterfall_samples: if self.waterfall.visible {
                self.waterfall.samples().count()
            } else {
                0
            },
            waterfall_receiver,
        }
    }

    /// Returns `true` when any telemetry metric displayed in the viewer header, telemetry strip,
    /// or (when open) waterfall HUD changed since the last rebuilt stats tick.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn should_rebuild_telemetry(
        &mut self,
        receiver: Option<receiver::ReceiverHealth>,
        waterfall_stored: bool,
    ) -> bool {
        let next = self.compute_telemetry_digest(receiver);
        let changed = self.telemetry_digest.as_ref() != Some(&next)
            || (self.waterfall.visible && waterfall_stored);
        if changed {
            self.telemetry_digest = Some(next);
        }
        changed
    }
}

/// Human-readable label for a wire `source_mode` (`"display"`, `"virtual"`, `"synthetic"`).
#[must_use]
pub(crate) fn source_mode_label(mode: &str) -> &'static str {
    match mode {
        "virtual" => "Sidecar Display",
        "synthetic" => "Test Signal",
        "auto" => "Auto",
        _ => "Display",
    }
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
        _attempt: Arc<Attempt>,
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
    pub(crate) fn send_stress(&self, _directive: StressDirective) -> bool {
        match self.0 {}
    }
    #[must_use]
    pub(crate) fn export_flight_bundle_json(&self) -> String {
        match self.0 {}
    }
    pub(crate) fn shutdown(&self) {}
    pub(crate) fn has_first_frame(&self) -> bool {
        match self.0 {}
    }
}

/// Owned handle to a live dual-channel (`VO` + `VI`) mutually-pinned screen viewer on `DeviceWorker`.
#[cfg(feature = "plugged-in-live")]
pub(crate) struct ActivePinnedViewer {
    handle: PinnedViewerHandle,
    host: std::sync::Weak<SomewhereScreenHost>,
    /// 10 Hz waterfall ring + stress state for the flight-recorder bundle.
    recorder: Arc<SessionFlightRecorder>,
    /// The host adapter's handle slot, cleared on shutdown so no handle outlives the session.
    viewer_slot: Arc<Mutex<Option<PinnedViewerHandle>>>,
    input_sink: ScreenInputSink,
    session_id: String,
    peer_daemon: String,
    intentional_shutdown: Arc<AtomicBool>,
    attempt: Arc<Attempt>,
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
        attempt: Arc<Attempt>,
    ) -> Result<Self, String> {
        let source_mode = attempt.source.clone();
        let allow_input = attempt.request_input;
        let surface = surface
            .ok_or_else(|| "GPU video surface is unavailable in headless mode".to_owned())?;

        // Overlap Linux Vulkan/wgpu `RuneVideoBridge::new()` (~60 ms ICD probe) on a background
        // thread with QUIC endpoint bind, `swd` signaling, QUIC dial, and Frame #1 encode so
        // real-app Linux viewer TTFF hides the entire Vulkan device init latency.
        #[cfg(target_os = "linux")]
        let bridge_slot = {
            #[expect(
                clippy::disallowed_methods,
                reason = "home(spawn): owned by VideoBridgeSlot which joins on resolve or Drop"
            )]
            let handle = std::thread::Builder::new()
                .name("sw-wgpu-bridge-init".into())
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| format!("create tokio runtime: {e}"))
                        .and_then(|rt| rt.block_on(RuneVideoBridge::new()))
                })
                .map_err(|e| format!("spawn Linux GPU video bridge init thread: {e}"))?;
            VideoBridgeSlot::Pending(Some(handle))
        };
        #[cfg(not(target_os = "linux"))]
        let bridge_slot = VideoBridgeSlot::Ready(Box::new(RuneVideoBridge::without_wgpu()));

        // Bind both `VO` (InteractiveVoice/Input) and `VI` (InteractiveVideo/Media) client-only
        // endpoints on `plugged-in-session`'s `'static` sync QUIC reactor so endpoint drivers
        // outlive every `PinnedViewerHandle::drop` drain.
        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            ScreenDialDirection::ViewerDialsHost,
        )
        .map_err(|e| format!("failed to bind dual-channel viewer QUIC endpoints: {e}"))?;

        if attempt.cancelled() {
            return Err("Screen start cancelled".into());
        }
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
                    attempt
                        .rolled_back(core.devices_screen_stop(cleanup_peer, cleanup_sid).is_ok());
                }
                return Err(msg);
            }
        };

        attempt.granted(&parsed.session_id, &parsed.source_mode, parsed.allow_input);
        let check_grant = || {
            attempt.check_grant(&parsed.peer_daemon, &parsed.session_id, |peer, sid| {
                core.devices_screen_stop(Some(peer.to_owned()), Some(sid.to_owned()))
                    .is_ok()
            })
        };
        check_grant()?;
        let cfg = match PinnedViewerConfig::from_grant_with_network(
            &parsed.viewer_grant,
            transport,
            Some(plugged_in_platform::NetworkCoordinator::system()),
        ) {
            Ok(cfg) => cfg.with_power(plugged_in_platform::PowerCoordinator::system()),
            Err(msg) => {
                attempt.rolled_back(
                    core.devices_screen_stop(Some(parsed.peer_daemon), Some(parsed.session_id))
                        .is_ok(),
                );
                return Err(msg);
            }
        };

        let input_sink = ScreenInputSink::new();
        let sink_ui = input_sink.clone();
        let sid_ui = parsed.session_id.clone();
        let peer_ui = parsed.peer_daemon.clone();
        let label_ui = parsed.peer_label.clone();
        let mode_ui = parsed.source_mode.clone();
        let allow_ui = parsed.allow_input;
        let owner = Arc::clone(&attempt);
        app.update(move |s, _tx| {
            if !s.devices.screen_viewer.owns(&owner) {
                return;
            }
            s.devices
                .screen_viewer
                .mark_negotiated(sid_ui, peer_ui, label_ui, mode_ui, allow_ui, sink_ui);
        });

        let intentional_shutdown = Arc::new(AtomicBool::new(false));

        let surface_for_observer = surface.clone();
        // The viewer's legs run through the process-wide stress controller, so the recorder
        // shares it: a preset started here masks and drops on this side too.
        let recorder = Arc::new(SessionFlightRecorder::new(
            "viewer",
            Arc::clone(StressController::global()),
        ));
        let viewer_slot: Arc<Mutex<Option<PinnedViewerHandle>>> = Arc::new(Mutex::new(None));
        let host = Arc::new(SomewhereScreenHost {
            recorder: Arc::clone(&recorder),
            viewer: Arc::clone(&viewer_slot),
            surface,
            bridge: Mutex::new(bridge_slot),
            app: app.clone(),
            session_id: parsed.session_id.clone(),
            intentional_shutdown: Arc::clone(&intentional_shutdown),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
            attempt: Arc::clone(&attempt),
            latest_rtt_bits: AtomicU64::new(f64::NAN.to_bits()),
            presentation_error_reported: AtomicBool::new(false),
        });

        let host_ref = Arc::downgrade(&host);
        let presenter = host_ref.clone();
        // The bridge helper discards submitted_at and deduplicates by ID before
        // we can reject a delayed draw from a previous user of this surface.
        surface_for_observer.set_observer(Arc::new(move |timing| {
            if let Some(completed) = timing.completed_at
                && let Ok(id) = u32::try_from(timing.frame_id)
                && let Some(host) = presenter.upgrade()
            {
                host.confirm_presented(id, timing.submitted_at, completed);
            }
        }));
        check_grant()?;
        attempt.receiver().health = Some(receiver::ReceiverHealth::default());
        let handle = spawn_pinned_viewer(cfg, host);
        *viewer_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle.clone());
        input_sink.attach_live(handle.clone());

        Ok(Self {
            handle,
            host: host_ref,
            recorder,
            viewer_slot,
            input_sink,
            session_id: parsed.session_id,
            peer_daemon: parsed.peer_daemon,
            intentional_shutdown,
            attempt,
        })
    }

    pub(crate) fn has_first_frame(&self) -> bool {
        self.attempt.has_presented()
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

    /// Applies `directive` to the local stress controller and sends it to the host as an `STRS`
    /// datagram (the host applies it only with `diagnostics_stress`). `false` before `VO` is up.
    pub(crate) fn send_stress(&self, directive: StressDirective) -> bool {
        let now_us = crate::link_hud::wall_clock_ms().saturating_mul(1_000);
        // The local apply is pre-authorized, so it cannot be refused.
        if self
            .recorder
            .stress()
            .apply_directive(directive, true, now_us)
            .is_err()
        {
            return false;
        }
        self.handle.send_stress_directive(&directive)
    }

    /// The `schema_version: 1` flight-recorder bundle for this session.
    #[must_use]
    pub(crate) fn export_flight_bundle_json(&self) -> String {
        let raw = self.recorder.export_bundle_json(
            Some(&self.session_id),
            self.handle.network_path(),
            self.handle.carrier_tier(),
            0,
        );
        let Ok(mut bundle) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return raw;
        };
        bundle["screen_attempt"] = self.attempt.snapshot();
        bundle.to_string()
    }

    /// Gracefully sends `ReleaseAll` (when interactive) + `Shutdown` to the viewer thread.
    pub(crate) fn shutdown(&self) {
        self.intentional_shutdown.store(true, Ordering::Release);
        self.input_sink.detach_live();
        self.clear_viewer_slot();
        self.handle.shutdown();
        // Drain a push already inside the bridge before the worker clears and reuses the surface.
        if let Some(host) = self.host.upgrade() {
            drop(
                host.bridge
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }

    fn clear_viewer_slot(&self) {
        drop(
            self.viewer_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        );
    }
}

#[cfg(feature = "plugged-in-live")]
impl Drop for ActivePinnedViewer {
    fn drop(&mut self) {
        self.intentional_shutdown.store(true, Ordering::Release);
        self.input_sink.detach_live();
        self.clear_viewer_slot();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_closes_even_a_retained_interactive_state_and_retry_has_a_new_owner() {
        let mut viewer = ScreenViewerState::default();
        let start = |sv: &mut ScreenViewerState| {
            sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true)
        };
        let old = start(&mut viewer);
        viewer.session_id = Some("session".into());
        viewer.connecting = false;
        viewer.frames_rendered = 1;
        viewer.width = 640;
        viewer.height = 480;
        let retained = viewer.clone();
        assert!(retained.can_send_input());
        old.cancel();
        assert!(!retained.send_input(InputKind::MouseButton, 0, 1, 0));
        let retry = start(&mut viewer);
        viewer.session_id = Some("session".into());
        assert_ne!(retained.attempt_id(), viewer.attempt_id());
        assert!(!viewer.owns(&old));
        assert!(viewer.owns(&retry));
        assert!(!viewer.can_send_input());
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

    #[test]
    fn telemetry_digest_skips_unchanged_ticks_and_rebuilds_on_visible_metric_or_open_waterfall() {
        let mut sv = ScreenViewerState {
            active: true,
            frames_rendered: 120,
            status_label: "Live".into(),
            transport_label: "Direct LAN".into(),
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_mbps: 14.8,
            rtt_ms: Some(1.400),
            zero_copy: true,
            ..ScreenViewerState::default()
        };
        let mut health = receiver::ReceiverHealth {
            gpu_confirmed: 120,
            session_submitted: Some(120),
            control_rtt_ms: Some(1.400),
            ..receiver::ReceiverHealth::default()
        };

        assert!(
            sv.should_rebuild_telemetry(Some(health), false),
            "first stats tick establishes baseline and rebuilds"
        );
        assert!(
            !sv.should_rebuild_telemetry(Some(health), true),
            "identical tick with waterfall hidden must not rebuild even if a waterfall sample was binned"
        );

        // Sub-display jitter (rounds to same 60 fps, 14.8 Mbps, 1.400 ms) skips rebuild.
        sv.fps = 60.2;
        sv.bitrate_mbps = 14.82;
        sv.rtt_ms = Some(1.4002);
        health.control_rtt_ms = Some(1.4002);
        assert!(
            !sv.should_rebuild_telemetry(Some(health), true),
            "sub-display metric jitter must not trigger a full UI rebuild"
        );

        // Coalesced RTT change visible at 3 decimals triggers a rebuild on the stats tick.
        sv.rtt_ms = Some(2.250);
        health.control_rtt_ms = Some(2.250);
        assert!(
            sv.should_rebuild_telemetry(Some(health), false),
            "visible RTT change must rebuild on the coalesced stats tick"
        );
        assert!(!sv.should_rebuild_telemetry(Some(health), false));

        // Drop event recorded between stats ticks triggers a rebuild on the next stats tick.
        health.drops.total = 1;
        assert!(
            sv.should_rebuild_telemetry(Some(health), false),
            "new drop event must rebuild on the next stats tick"
        );

        // When the waterfall HUD is open, newly stored bins trigger a rebuild even if strip text matches.
        sv.waterfall.visible = true;
        assert!(sv.should_rebuild_telemetry(Some(health), false));
        assert!(!sv.should_rebuild_telemetry(Some(health), false));
        assert!(
            sv.should_rebuild_telemetry(Some(health), true),
            "open waterfall HUD must rebuild when a new waterfall bin is recorded"
        );
    }
}

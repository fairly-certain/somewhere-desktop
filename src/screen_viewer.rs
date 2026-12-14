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
mod notices;
#[cfg(any(test, feature = "plugged-in-live"))]
pub(crate) mod presentation;
pub(crate) mod receiver;
#[cfg(any(test, feature = "plugged-in-live"))]
mod telemetry;
use attempt::Attempt;
use std::sync::Arc;
#[cfg(any(test, feature = "plugged-in-live"))]
use telemetry::TelemetryDigest;

#[cfg(feature = "plugged-in-live")]
use std::fmt;
#[cfg(feature = "plugged-in-live")]
use std::net::{IpAddr, Ipv4Addr};
#[cfg(feature = "plugged-in-live")]
use std::sync::Mutex;
#[cfg(feature = "plugged-in-live")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(feature = "plugged-in-live")]
use arc_swap::ArcSwapOption;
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
use crate::screen_viewer_host::SomewhereScreenHost;
use crate::state::AppState;

/// Pure UI-facing state for an active (or connecting) zero-copy GPU screen-viewing session.
///
/// Stored on [`crate::plugged_in::DevicesState`] so [`AppState`] stays `Clone + Debug`.
/// The backend owns the live [`ActivePinnedViewer`] independently of the UI.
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
    /// When true (and viewing in `Section::Devices`), hides the translucent sidebar and requests
    /// an opaque native window (`Tx::set_window_transparent(false)`) to bypass alpha-blended
    /// compositing during live screen viewing.
    pub(crate) focus_view: bool,
    /// Physical key swallowed by a local canvas shortcut (e.g. `Cmd/Ctrl+Shift+F`), retained
    /// until its matching `KeyUp` or focus loss so repeats/release never leak to the host.
    pub(crate) swallowed_shortcut_key: Option<rune::PhysicalKeyCode>,
    /// Set after an intercepted local shortcut flushes `ReleaseAll` to the host; swallows
    /// non-shortcut key events while stale modifiers remain held locally until modifiers clear.
    pub(crate) shortcut_modifier_quarantine: bool,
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
            focus_view: false,
            swallowed_shortcut_key: None,
            shortcut_modifier_quarantine: false,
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

    /// True once a real visible frame has presented on the compositor (or, in attempt-less
    /// headless preview scenes, when fixture `frames_rendered > 0`).
    #[must_use]
    pub(crate) fn first_visible_frame_presented(&self) -> bool {
        self.frames_rendered > 0 && self.attempt.as_ref().is_none_or(|a| a.has_presented())
    }

    /// True when live in-window mouse/keyboard/scroll events should be forwarded to the host.
    /// Requires at least one visibly presented video frame with valid dimensions so users never
    /// blindly inject input onto a black `0`-frame or occluded unrendered canvas.
    #[must_use]
    pub(crate) fn can_send_input(&self) -> bool {
        self.active
            && self.attempt.as_ref().is_none_or(|a| !a.cancelled())
            && !self.connecting
            && self.allow_input
            && !self.input_paused
            && self.first_visible_frame_presented()
            && self.width > 0
            && self.height > 0
    }

    /// Transitions the viewer cleanly to live visible presentation, clearing any stale startup
    /// waiting hints or error notices once a real compositor frame has rendered. Returns any
    /// previously recorded viewer error so the caller can clear a matching app-level error banner.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn mark_visible_frame_presented(&mut self) -> Option<String> {
        self.connecting = false;
        self.status_label = "Live".into();
        self.frames_rendered = self.frames_rendered.max(1);
        self.waiting_hint = None;
        self.error.take()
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
        if let Some(prev) = &self.attempt {
            prev.clear_cursor_reconcile();
        }
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
        self.waterfall.clear();
        // Detach the preceding target even while the next RPC is still pending.
        if self.surface.is_some() {
            self.surface = Some(NativeSurface::new());
        }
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
        self.focus_view = false;
        self.swallowed_shortcut_key = None;
        self.shortcut_modifier_quarantine = false;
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

    /// Resets live viewer telemetry while retiring the previous GPU [`NativeSurface`].
    pub(crate) fn reset(&mut self, error: Option<String>) {
        if let Some(prev) = &self.attempt {
            prev.clear_cursor_reconcile();
        }
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
        let surface = self.surface.as_ref().map(|_| NativeSurface::new());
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
        _publish: impl FnOnce(&str),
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
    pub(crate) fn handle_idle(&self) -> bool {
        match self.0 {}
    }
}

#[cfg(any(test, feature = "plugged-in-live"))]
fn generation_surface() -> NativeSurface {
    NativeSurface::new()
}

#[cfg(any(test, feature = "plugged-in-live"))]
fn retire_generation(attempt: &Attempt, retired: &std::sync::atomic::AtomicBool) {
    retired.store(true, std::sync::atomic::Ordering::Release);
    attempt.cancel();
}

#[cfg(any(test, feature = "plugged-in-live"))]
fn release_before_detach(interactive: bool, release: impl FnOnce(), detach: impl FnOnce()) {
    if interactive {
        release();
    }
    detach();
}

/// Owned handle to a live dual-channel (`VO` + `VI`) mutually-pinned screen viewer on `DeviceWorker`.
#[cfg(feature = "plugged-in-live")]
pub(crate) struct ActivePinnedViewer {
    handle: Arc<PinnedViewerHandle>,
    /// 10 Hz waterfall ring + stress state for the flight-recorder bundle.
    recorder: Arc<SessionFlightRecorder>,
    /// The host adapter's handle slot, cleared on shutdown so no handle outlives the session.
    viewer_slot: Arc<ArcSwapOption<PinnedViewerHandle>>,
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
        publish: impl FnOnce(&str),
    ) -> Result<Self, String> {
        let source_mode = attempt.source.clone();
        let allow_input = attempt.request_input;
        surface.ok_or_else(|| "GPU video surface is unavailable in headless mode".to_owned())?;
        // Never reuse a decoder's target. A push already inside a wedged bridge can
        // finish after shutdown, but it can only paint that generation's surface.
        let surface = generation_surface();
        let wake = app.clone();
        surface.set_waker(Arc::new(move || wake.wake()));

        // Linux NV12 DMA-BUF frames present zero-copy directly via Rune's `push_dmabuf`, macOS
        // presents zero-copy `IOSurface` frames, and `RuneVideoBridge` initializes
        // `HeadlessVideoRenderer` lazily only if fallback is needed.
        let bridge = RuneVideoBridge::without_wgpu();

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
        let target = surface.clone();
        let sid_ui = parsed.session_id.clone();
        let peer_ui = parsed.peer_daemon.clone();
        let label_ui = parsed.peer_label.clone();
        let mode_ui = parsed.source_mode.clone();
        let allow_ui = parsed.allow_input;
        let owner = Arc::clone(&attempt);
        let intentional_shutdown = Arc::new(AtomicBool::new(false));

        let surface_for_observer = surface.clone();
        // The viewer's legs run through the process-wide stress controller, so the recorder
        // shares it: a preset started here masks and drops on this side too.
        let recorder = Arc::new(SessionFlightRecorder::new(
            "viewer",
            Arc::clone(StressController::global()),
        ));
        let viewer_slot: Arc<ArcSwapOption<PinnedViewerHandle>> = Arc::new(ArcSwapOption::empty());
        let host = Arc::new(SomewhereScreenHost {
            recorder: Arc::clone(&recorder),
            viewer: Arc::clone(&viewer_slot),
            surface,
            bridge: Mutex::new(bridge),
            app: app.clone(),
            intentional_shutdown: Arc::clone(&intentional_shutdown),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
            attempt: Arc::clone(&attempt),
            latest_rtt_bits: AtomicU64::new(f64::NAN.to_bits()),
            presentation_error_reported: AtomicBool::new(false),
        });

        let presenter = Arc::downgrade(&host);
        // Preserve submitted_at for the generation’s presentation ledger.
        surface_for_observer.set_observer(Arc::new(move |timing| {
            if let Some(completed) = timing.completed_at
                && let Ok(id) = u32::try_from(timing.frame_id)
                && let Some(host) = presenter.upgrade()
            {
                host.confirm_presented(id, timing.submitted_at, completed);
            }
        }));
        check_grant()?;
        // From publication onwards an exact stop belongs to Urgent, never
        // to the synchronous grant rollback path above.
        publish(&parsed.session_id);
        app.update(move |s, _tx| {
            if !s.devices.screen_viewer.owns(&owner) {
                return;
            }
            s.devices.screen_viewer.surface = Some(target);
            s.devices
                .screen_viewer
                .mark_negotiated(sid_ui, peer_ui, label_ui, mode_ui, allow_ui, sink_ui);
        });

        attempt.receiver().health = Some(receiver::ReceiverHealth::default());
        #[cfg(feature = "screen-benchmark")]
        let cfg = {
            let hub = recorder.hub();
            attempt.benchmark.hub.get_or_init(|| Arc::clone(&hub));
            cfg.with_telemetry(hub)
        };
        #[cfg(all(target_os = "macos", not(feature = "screen-benchmark")))]
        let handle = if matches!(parsed.source_mode.as_str(), "virtual" | "synthetic") {
            spawn_pinned_viewer(cfg, host)
        } else {
            let track = plugged_in_session::audio::desktop_track(&cfg.session_binding_token);
            match plugged_in_session::mac_audio::playback(track) {
                Ok(audio) => plugged_in_session::spawn_pinned_viewer_with_audio(
                    cfg,
                    host,
                    audio.wait_for_user(),
                ),
                Err(error) => {
                    eprintln!("Screen audio playback unavailable: {error}");
                    plugged_in_session::spawn_pinned_viewer_audio_unavailable(cfg, host)
                }
            }
        };
        #[cfg(any(not(target_os = "macos"), feature = "screen-benchmark"))]
        let handle = spawn_pinned_viewer(cfg, host);
        let handle = Arc::new(handle);
        viewer_slot.store(Some(handle.clone()));
        input_sink.attach_live(handle.clone());

        Ok(Self {
            handle,
            recorder,
            viewer_slot,
            input_sink,
            session_id: parsed.session_id,
            peer_daemon: parsed.peer_daemon,
            intentional_shutdown,
            attempt,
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
        retire_generation(&self.attempt, &self.intentional_shutdown);
        release_before_detach(
            self.handle.allow_input(),
            || {
                self.handle.release_all_now();
            },
            || self.input_sink.detach_live(),
        );
        self.clear_viewer_slot();
        self.handle.shutdown();
    }

    pub(crate) fn handle_idle(&self) -> bool {
        Arc::strong_count(&self.handle) == 1
    }

    fn clear_viewer_slot(&self) {
        self.viewer_slot.store(None);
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
    fn interactive_shutdown_releases_before_live_detach() {
        for interactive in [true, false] {
            let sink = ScreenInputSink::new();
            release_before_detach(
                interactive,
                || sink.release_all_now(),
                || {
                    assert_eq!(sink.release_all_count(), u64::from(interactive));
                },
            );
        }
    }

    #[test]
    fn replacement_releases_previous_interactive_sink() {
        let mut state = ScreenViewerState::default();
        let _first = state.begin_connecting("old".into(), "Old".into(), "display".into(), true);
        let old = state.input_sink.clone();
        let _second = state.begin_connecting("new".into(), "New".into(), "display".into(), true);
        assert_eq!(old.release_all_count(), 1);
        assert_eq!(state.input_sink.release_all_count(), 0);
    }

    #[test]
    fn retirement_ignores_held_bridge_and_late_frame_cannot_paint_successor() {
        use std::sync::{Mutex, atomic::AtomicBool, mpsc};
        use std::time::Duration;
        let old = generation_surface();
        let mut state = ScreenViewerState {
            surface: Some(old.clone()),
            ..ScreenViewerState::default()
        };
        let bridge = Mutex::new(plugged_in_desktop_surface::RuneVideoBridge::without_wgpu());
        let owner = Attempt::new("display".into(), true);
        let retired = AtomicBool::new(false);
        let (ready, held) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        std::thread::scope(|scope| {
            let old = old.clone();
            let bridge = &bridge;
            scope.spawn(move || {
                let mut guard = bridge.lock().unwrap();
                ready.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(2)).unwrap();
                guard.push_test_card(&old, 320, 240, 42).unwrap();
            });
            held.recv().unwrap();
            retire_generation(&owner, &retired);
            state.reset(None);
            let _new_owner =
                state.begin_connecting("peer".into(), "Peer".into(), "display".into(), true);
            assert!(owner.cancelled());
            assert!(retired.load(std::sync::atomic::Ordering::Acquire));
            assert!(!owner.submitted(1));
            release.send(()).unwrap();
        });
        assert!(old.latest().is_some());
        assert!(state.surface.unwrap().latest().is_none());
    }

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
        // Media/UI flags alone cannot open interactive input without compositor presentation.
        assert!(!viewer.first_visible_frame_presented());
        assert!(!viewer.can_send_input());
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(old.submitted(now_us));
        assert!(old.present(1, now_us + 10));
        let retained = viewer.clone();
        assert!(retained.first_visible_frame_presented());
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
    fn c08_media_received_while_occluded_keeps_input_disabled_until_visible_presentation() {
        let mut sv = ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        sv.width = 1920;
        sv.height = 1080;
        sv.error = Some("Direct LAN probe timed out; retrying Tailscale".into());

        // Decoded/submitted frames arrive while occluded, with zero compositor presentation acks.
        assert!(!attempt.set_occluded(true));
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.decoded());
        assert!(attempt.submitted(now_us));
        assert!(!attempt.record_media_progress(now_us + 45_000_000));
        assert!(attempt.has_media_progress());
        assert!(!attempt.has_presented());
        assert!(!sv.first_visible_frame_presented());
        assert!(!sv.can_send_input());
        assert!(!sv.send_input(InputKind::MouseButton, 0, 1, 0));

        // Even if UI fields were toggled prematurely, input stays strictly disabled until real
        // visible presentation completes on the compositor.
        sv.connecting = false;
        sv.frames_rendered = 100;
        assert!(!sv.first_visible_frame_presented());
        assert!(!sv.can_send_input());

        // Restoring the window and completing visible presentation unlocks input and clears stale
        // startup error notices.
        assert!(attempt.present(2_701, now_us + 45_016_000));
        sv.mark_visible_frame_presented();
        assert!(!attempt.is_occluded());
        assert!(sv.first_visible_frame_presented());
        assert!(sv.can_send_input());
        assert_eq!(sv.status_label, "Live");
        assert_eq!(sv.error, None);
        assert_eq!(sv.waiting_hint, None);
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

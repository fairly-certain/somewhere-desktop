//! Zero-copy GPU mutually-pinned screen viewer for `Somewhere.app` (Seat Wire Protocol v2, ADR-004).
//!
//! Coordinates dual-channel (`VO` control + `VI` media) viewer endpoint binding via
//! `PinnedViewerTransport::bind_for_direction`, `swd` signaling (`POST /v1/devices/screen/start`),
//! fail-closed Seat v2 `ViewerSessionGrant` validation (rejecting legacy v1 answers), candidate
//! ordering (`DirectLan` first, `Tailscale` fallback), and zero-copy frame presentation through
//! `RuneVideoBridge` into Rune's [`NativeSurface`].

#[cfg(feature = "plugged-in-live")]
mod active;
#[cfg(feature = "plugged-in-live")]
pub(crate) use active::ActivePinnedViewer;
pub(crate) mod attempt;
pub(crate) mod capture;
mod cursor;
pub(crate) use cursor::canvas_cursor_to_rune;
pub(crate) mod file_drop;
pub(crate) mod file_drop_dispatch;
mod keyboard;
pub(crate) use keyboard::default_keyboard_profile_for_peer_os;
mod lifecycle;
#[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
mod mac_tap;
#[cfg(any(test, feature = "plugged-in-live"))]
mod notices;
#[cfg(any(test, feature = "plugged-in-live"))]
pub(crate) mod presentation;
#[cfg(feature = "plugged-in-live")]
pub(crate) use plugged_in_desktop_surface::push_errors;
pub(crate) mod receiver;
#[cfg(feature = "plugged-in-live")]
mod recovery;
#[cfg(feature = "plugged-in-live")]
mod recovery_rpc;
#[cfg(feature = "plugged-in-live")]
pub(crate) mod session_log;
#[cfg(not(feature = "plugged-in-live"))]
mod stub;
#[cfg(not(feature = "plugged-in-live"))]
pub(crate) use stub::ActivePinnedViewer;
#[cfg(all(
    feature = "plugged-in-live",
    any(target_os = "macos", target_os = "linux"),
    not(feature = "screen-benchmark")
))]
mod sound;
pub(crate) mod stop_state;
pub(crate) mod summary;
#[cfg(any(test, feature = "plugged-in-live"))]
mod telemetry;

use std::sync::Arc;

use attempt::Attempt;
pub(crate) use lifecycle::{ReconnectTarget, ScreenViewerPhase};
use plugged_in_desktop_surface::cursor::HostTakeoverDetector;
use plugged_in_protocol::{CursorOwner, CursorShape, InputKind, KeyTranslator, KeyboardProfile};
use rune::{Live, NativeSurface};
#[cfg(any(test, feature = "plugged-in-live"))]
use telemetry::TelemetryDigest;

use crate::link_hud::{LinkRoute, WaterfallHud};
use crate::screen_input::ScreenInputSink;

/// Pure UI-facing state for an active (or connecting) zero-copy GPU screen-viewing session.
///
/// Stored on [`crate::plugged_in::DevicesState`] so [`AppState`] stays `Clone + Debug`.
/// The backend owns the live [`ActivePinnedViewer`] independently of the UI.
#[derive(Debug, Clone)]
pub(crate) struct ScreenViewerState {
    pub(crate) attempt: Option<Arc<Attempt>>,
    pub(crate) last_attempt: Option<Arc<Attempt>>,
    pub(crate) surface: Option<NativeSurface>,
    pub(crate) active: bool,
    pub(crate) connecting: bool,
    pub(crate) phase: ScreenViewerPhase,
    pub(crate) last_reconnect_target: Option<ReconnectTarget>,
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
    /// Last absolute pointer position (`0..=65535`) synced to the remote host, used to prepend
    /// `MouseAbs` before scroll gestures when needed.
    pub(crate) last_synced_abs: Option<(u16, u16)>,
    /// `true` while a pinch gesture started in the viewer canvas is active on the host so
    /// mid-gesture drift into letterbox bars keeps Rune's gesture ownership alive and gate
    /// close/reopen starts cleanly with a fresh `Began`.
    pub(crate) pinch_active: bool,
    /// True while the local viewer pointer is inside the fitted video rectangle (`fit_rect`).
    pub(crate) pointer_in_video_rect: bool,
    /// Detects when a physical mouse on the remote host takes over while the viewer pointer is idle.
    pub(crate) host_takeover: HostTakeoverDetector,
    /// Stateful client-side Mac-to-Linux / terminal / 1:1 physical keyboard shortcut translator.
    pub(crate) key_translator: KeyTranslator,
    /// Explicit user keyboard profile override; when `None`, auto-selects by remote peer OS.
    pub(crate) keyboard_profile_override: Option<KeyboardProfile>,
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) telemetry_digest: Option<TelemetryDigest>,
    pub(crate) waiting_hint: Option<String>,
    pub(crate) error: Option<String>,
    /// Tracks the `(seq, message)` decode-error banner currently owned by the active viewer
    /// attempt so visibility promotion never erases an active decode warning and state
    /// reconciliation is idempotent for already-applied notices without overwriting newer errors.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) displayed_decode_error: Option<(u64, String)>,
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
    /// Tier 2 keyboard capture, Tier 3 FPS pointer lock, auto-lock detector, HUD pill, and
    /// optional macOS `MacViewerInputTap` state.
    pub(crate) capture: capture::ScreenCaptureController,
    /// Fail-closed OS file drag-and-drop hover state and pending `PIFS` offers.
    pub(crate) file_drop: file_drop::ScreenFileDropState,
}

impl Default for ScreenViewerState {
    fn default() -> Self {
        Self {
            attempt: None,
            last_attempt: None,
            surface: None,
            active: false,
            connecting: false,
            phase: ScreenViewerPhase::Idle,
            last_reconnect_target: None,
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
            last_synced_abs: None,
            pinch_active: false,
            pointer_in_video_rect: false,
            host_takeover: HostTakeoverDetector::new(),
            key_translator: KeyTranslator::new(default_keyboard_profile_for_peer_os(None)),
            keyboard_profile_override: None,
            #[cfg(any(test, feature = "plugged-in-live"))]
            telemetry_digest: None,
            waiting_hint: None,
            error: None,
            #[cfg(any(test, feature = "plugged-in-live"))]
            displayed_decode_error: None,
            viewport_size: [0.0, 0.0],
            focus_view: false,
            swallowed_shortcut_key: None,
            shortcut_modifier_quarantine: false,
            capture: capture::ScreenCaptureController::default(),
            file_drop: file_drop::ScreenFileDropState::default(),
        }
    }
}

impl ScreenViewerState {
    pub(crate) fn attempt_id(&self) -> Option<u64> {
        self.attempt.as_ref().map(|a| a.id)
    }

    pub(crate) fn active_or_last_attempt(&self) -> Option<&Arc<Attempt>> {
        self.attempt.as_ref().or(self.last_attempt.as_ref())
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
    /// Requires [`ScreenViewerPhase::Live`] and at least one visibly presented video frame with
    /// valid dimensions so users never blindly inject input onto a black `0`-frame, reconnecting,
    /// or occluded unrendered canvas.
    #[must_use]
    pub(crate) fn can_send_input(&self) -> bool {
        matches!(self.effective_phase(), ScreenViewerPhase::Live)
            && self.active
            && self.attempt.as_ref().is_none_or(|a| !a.cancelled())
            && !self.connecting
            && self.allow_input
            && !self.input_paused
            && self.first_visible_frame_presented()
            && self.width > 0
            && self.height > 0
    }

    /// Pauses or resumes live remote input forwarding; pausing immediately exits capture and sends `ReleaseAll`.
    pub(crate) fn set_input_paused(&mut self, paused: bool) {
        let was_paused = self.input_paused;
        self.input_paused = paused;
        if paused {
            if !was_paused || self.capture.is_captured() {
                let _ =
                    self.exit_capture_forced(capture::ForcedCaptureExit::ViewOnlyOrPaused, None);
            } else {
                let _ = self.finish_prediction();
                self.last_synced_abs = None;
                self.key_translator.reset();
            }
            self.pinch_active = false;
            self.pointer_in_video_rect = false;
            self.host_takeover.reset();
            let _cleared = self.file_drop.clear_hover();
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
    pub(crate) fn release_all_ungated(&mut self) {
        self.key_translator.reset();
        self.last_synced_abs = None;
        self.pinch_active = false;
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
        let _ = self.exit_capture_forced(capture::ForcedCaptureExit::Disconnect, None);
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
        let same_or_first_peer =
            self.peer_daemon.is_none() || self.peer_daemon.as_deref() == Some(peer_daemon.as_str());
        if !same_or_first_peer {
            self.keyboard_profile_override = None;
        }
        let profile = self
            .keyboard_profile_override
            .unwrap_or_else(|| default_keyboard_profile_for_peer_os(None));
        let attempt = Arc::new(Attempt::new(source_mode.clone(), allow_input));
        self.attempt = Some(Arc::clone(&attempt));
        self.active = true;
        self.connecting = true;
        self.phase = ScreenViewerPhase::Connecting;
        self.last_reconnect_target = None;
        self.session_id = None;
        self.peer_daemon = Some(peer_daemon);
        self.peer_label = peer_label;
        self.source_mode = source_mode;
        self.allow_input = allow_input;
        self.input_paused = false;
        self.input_sink = ScreenInputSink::new();
        self.status_label = self.phase.status_label();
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
        self.last_synced_abs = None;
        self.pinch_active = false;
        self.pointer_in_video_rect = false;
        self.host_takeover.reset();
        self.key_translator = KeyTranslator::new(profile);
        self.sync_cursor_offset();
        #[cfg(any(test, feature = "plugged-in-live"))]
        {
            self.telemetry_digest = None;
            self.displayed_decode_error = None;
        }
        self.waiting_hint = None;
        self.error = None;
        self.focus_view = false;
        self.swallowed_shortcut_key = None;
        self.shortcut_modifier_quarantine = false;
        self.file_drop.reset_and_detach();
        attempt
    }

    /// Records the negotiated session identity and host-authoritative mode/input flags.
    #[cfg(feature = "plugged-in-live")]
    #[expect(
        clippy::too_many_arguments,
        reason = "negotiated session identity, peer flags, input sink, and weak PIFS drop sink"
    )]
    pub(crate) fn mark_negotiated(
        &mut self,
        session_id: String,
        peer_daemon: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
        input_sink: ScreenInputSink,
        drop_sink: file_drop_dispatch::ScreenFileDropSink,
    ) {
        if !allow_input {
            let _ = self.exit_capture_forced(capture::ForcedCaptureExit::ViewOnlyOrPaused, None);
        }
        self.active = true;
        self.connecting = true;
        self.phase = ScreenViewerPhase::Connecting;
        self.last_reconnect_target = None;
        self.session_id = Some(session_id);
        self.peer_daemon = Some(peer_daemon);
        self.peer_label = peer_label;
        self.source_mode = source_mode;
        self.allow_input = allow_input;
        self.input_paused = false;
        self.input_sink = input_sink;
        self.status_label = self.phase.status_label();
        self.prediction = cursor::CursorPrediction::default();
        self.cursor_owner = CursorOwner::EmbeddedInVideo;
        self.last_synced_abs = None;
        self.pinch_active = false;
        self.pointer_in_video_rect = false;
        self.host_takeover.reset();
        self.key_translator.reset();
        self.sync_cursor_offset();
        #[cfg(any(test, feature = "plugged-in-live"))]
        {
            self.telemetry_digest = None;
            self.displayed_decode_error = None;
        }
        self.waiting_hint = None;
        self.error = None;
        self.file_drop.reset_with_sink(drop_sink);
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

#[cfg(any(test, feature = "plugged-in-live"))]
pub(super) fn generation_surface() -> rune::NativeSurface {
    rune::NativeSurface::new()
}

#[cfg(any(test, feature = "plugged-in-live"))]
pub(super) fn retire_generation(attempt: &Attempt, retired: &std::sync::atomic::AtomicBool) {
    retired.store(true, std::sync::atomic::Ordering::Release);
    attempt.cancel();
}

#[cfg(any(test, feature = "plugged-in-live"))]
pub(super) fn release_before_detach(
    interactive: bool,
    release: impl FnOnce(),
    detach: impl FnOnce(),
) {
    if interactive {
        release();
    }
    detach();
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
        viewer.mark_visible_frame_presented();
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

        // Sub-display jitter (rounds to same 60 fps, 14.8 Mbps, 1.4 ms) skips rebuild.
        sv.fps = 60.2;
        sv.bitrate_mbps = 14.82;
        sv.rtt_ms = Some(1.44);
        health.control_rtt_ms = Some(1.44);
        assert!(
            !sv.should_rebuild_telemetry(Some(health), true),
            "sub-display metric jitter must not trigger a full UI rebuild"
        );

        // Incrementing gpu_confirmed while the waterfall diagnostics panel is hidden skips rebuild.
        health.gpu_confirmed += 1;
        assert!(
            !sv.should_rebuild_telemetry(Some(health), false),
            "gpu_confirmed changes must not rebuild when waterfall diagnostics are hidden"
        );

        // Coalesced RTT change visible at 1 decimal triggers a rebuild on the stats tick.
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

        // When the waterfall HUD is open, newly stored bins and gpu_confirmed trigger rebuilds.
        sv.waterfall.visible = true;
        assert!(sv.should_rebuild_telemetry(Some(health), false));
        assert!(!sv.should_rebuild_telemetry(Some(health), false));
        health.gpu_confirmed += 1;
        assert!(
            sv.should_rebuild_telemetry(Some(health), false),
            "open waterfall diagnostics must rebuild when gpu_confirmed advances"
        );
        assert!(!sv.should_rebuild_telemetry(Some(health), false));
        assert!(
            sv.should_rebuild_telemetry(Some(health), true),
            "open waterfall HUD must rebuild when a new waterfall bin is recorded"
        );
    }

    #[test]
    fn telemetry_chrome_visible_gates_off_section_and_native_fullscreen() {
        let mut state = crate::state::AppState::scene_devices_screen();
        assert!(state.telemetry_chrome_visible());

        state.section = crate::nav::Section::Machines;
        assert!(
            !state.telemetry_chrome_visible(),
            "telemetry chrome is hidden outside Devices"
        );

        state.section = crate::nav::Section::Devices;
        state.devices.screen_viewer.attempt = None;
        state.devices.screen_viewer.capture.in_native_fullscreen = true;
        state.devices.screen_viewer.active = true;
        state.devices.screen_viewer.connecting = false;
        state.devices.screen_viewer.error = None;
        state.devices.screen_viewer.phase = ScreenViewerPhase::Live;
        state.devices.screen_viewer.frames_rendered = 1;
        // Host banner remains visible in native fullscreen.
        assert!(
            state.telemetry_chrome_visible(),
            "host screen session keeps chrome visible in native fullscreen"
        );
        state.devices.active_screen_session = None;
        assert!(
            !state.telemetry_chrome_visible(),
            "live native fullscreen hides telemetry chrome"
        );

        // An error exits fullscreen back to the windowed viewer card.
        state.devices.screen_viewer.error = Some("link lost".into());
        assert!(
            state.telemetry_chrome_visible(),
            "errors restore telemetry chrome visibility"
        );
    }

    #[test]
    fn keyboard_profile_defaults_by_peer_os_flushes_on_switch_and_resets_with_input_state() {
        use plugged_in_protocol::hid;

        let expected_linux = if cfg!(target_os = "macos") {
            KeyboardProfile::MacToLinux
        } else {
            KeyboardProfile::Physical
        };
        assert_eq!(
            default_keyboard_profile_for_peer_os(Some("linux")),
            expected_linux
        );
        assert_eq!(default_keyboard_profile_for_peer_os(None), expected_linux);
        assert_eq!(
            default_keyboard_profile_for_peer_os(Some("macos")),
            KeyboardProfile::Physical
        );
        assert_eq!(
            default_keyboard_profile_for_peer_os(Some("darwin")),
            KeyboardProfile::Physical
        );

        let mut sv = ScreenViewerState {
            active: true,
            allow_input: true,
            frames_rendered: 1,
            width: 1920,
            height: 1080,
            ..ScreenViewerState::default()
        };
        sv.apply_default_keyboard_profile(Some("macos"));
        assert_eq!(sv.key_translator.profile(), KeyboardProfile::Physical);
        sv.apply_default_keyboard_profile(Some("linux"));
        assert_eq!(sv.key_translator.profile(), expected_linux);

        // Switching profile while Cmd+C is held flushes KeyUp(C) and KeyUp(LeftCtrl).
        sv.set_keyboard_profile(KeyboardProfile::MacToLinux);
        let actions_cmd = sv.key_translator.on_key(hid::KEY_LEFT_GUI, true);
        let _ = sv.forward_key_actions(actions_cmd);
        let actions_c = sv.key_translator.on_key(hid::KEY_C, true);
        let _ = sv.forward_key_actions(actions_c);
        sv.input_sink.clear_recorded();
        sv.set_keyboard_profile(KeyboardProfile::Physical);
        let flushed = sv.input_sink.recorded_events();
        assert!(
            flushed
                .iter()
                .any(|e| e.kind == InputKind::KeyUp && e.code == u16::from(hid::KEY_C)),
            "live profile switch must release held KEY_C"
        );
        assert!(
            flushed
                .iter()
                .any(|e| e.kind == InputKind::KeyUp && e.code == u16::from(hid::KEY_LEFT_CTRL)),
            "live profile switch must release held virtual LeftCtrl"
        );
        assert!(sv.key_translator.virtual_held().is_empty());

        // Explicit override survives reconnecting to the same peer, and clears on peer switch.
        sv.peer_daemon = Some("peer-linux".into());
        let _a1 = sv.begin_connecting("peer-linux".into(), "maybe".into(), "display".into(), true);
        sv.apply_default_keyboard_profile(Some("linux"));
        assert_eq!(sv.key_translator.profile(), KeyboardProfile::Physical);

        let _a2 = sv.begin_connecting("peer-other".into(), "other".into(), "display".into(), true);
        sv.apply_default_keyboard_profile(Some("linux"));
        assert_eq!(sv.key_translator.profile(), expected_linux);

        // Pausing and reset clear pointer_in_video_rect, last_synced_abs, host_takeover, and key state.
        sv.last_synced_abs = Some((1000, 2000));
        sv.pointer_in_video_rect = true;
        let _ = sv.host_takeover.on_local_move(0.1, 0.1, 100);
        assert!(sv.host_takeover.on_host_sample(0.9, 0.9, true, 300_000));
        let _ = sv.key_translator.on_key(hid::KEY_A, true);
        sv.set_input_paused(true);
        assert_eq!(sv.last_synced_abs, None);
        assert!(!sv.pointer_in_video_rect);
        assert!(!sv.host_takeover.is_takeover());
        assert!(sv.key_translator.physical_held().is_empty());
        assert!(sv.key_translator.virtual_held().is_empty());
    }
}

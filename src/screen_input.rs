//! Pure letterbox geometry, USB HID keymap, and zero-hop input forwarding sink for
//! in-window interactive remote screen control in `Somewhere.app`.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(feature = "plugged-in-live")]
use arc_swap::ArcSwapOption;
use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::{InputEvent, InputKind, hid};
#[cfg(feature = "plugged-in-live")]
use plugged_in_session::PinnedViewerHandle;
use rune::PhysicalKeyCode;

/// Axis-aligned rectangle in logical element-local coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FitRect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
}

/// Computes the exact letterboxed content rectangle for `SurfaceFit::Fit` inside a container
/// of size `(container_w, container_h)` showing a stream of `(stream_w, stream_h)`.
#[must_use]
pub(crate) fn fit_rect(
    container_w: f32,
    container_h: f32,
    stream_w: u32,
    stream_h: u32,
) -> FitRect {
    if !container_w.is_finite()
        || !container_h.is_finite()
        || container_w <= 0.0
        || container_h <= 0.0
        || stream_w == 0
        || stream_h == 0
    {
        return FitRect::default();
    }
    let sw = stream_w as f32;
    let sh = stream_h as f32;
    let scale = (container_w / sw).min(container_h / sh);
    let w = sw * scale;
    let h = sh * scale;
    let x = (container_w - w) * 0.5;
    let y = (container_h - h) * 0.5;
    FitRect { x, y, w, h }
}

/// Maps an element-local pointer coordinate `(local_x, local_y)` through the `SurfaceFit::Fit`
/// letterbox into normalized `[0.0, 1.0]` stream coordinates and `MouseAbs` `0..=65535` integers.
///
/// Returns `None` for non-finite coordinates, degenerate stream/container dimensions, or pointers
/// falling inside the letterbox/pillarbox bars outside the fitted video surface.
#[must_use]
pub(crate) fn local_to_stream_norm(
    local_x: f32,
    local_y: f32,
    container_w: f32,
    container_h: f32,
    stream_w: u32,
    stream_h: u32,
) -> Option<(f32, f32, u16, u16)> {
    if !local_x.is_finite() || !local_y.is_finite() {
        return None;
    }
    let r = fit_rect(container_w, container_h, stream_w, stream_h);
    if r.w <= 1.0 || r.h <= 1.0 {
        return None;
    }
    if local_x < r.x || local_x > r.x + r.w || local_y < r.y || local_y > r.y + r.h {
        return None;
    }
    let nx = ((local_x - r.x) / r.w).clamp(0.0, 1.0);
    let ny = ((local_y - r.y) / r.h).clamp(0.0, 1.0);
    let ax = (nx * 65535.0).round() as u16;
    let ay = (ny * 65535.0).round() as u16;
    Some((nx, ny, ax, ay))
}

/// Maps a physical `rune::PhysicalKeyCode` (layout-independent scancode) to its
/// USB HID Usage Page `0x07` usage ID for `InputEvent` (`InputKind::KeyDown` / `KeyUp`).
#[must_use]
pub(crate) const fn keycode_to_hid(code: PhysicalKeyCode) -> Option<u8> {
    match code {
        PhysicalKeyCode::KeyA => Some(hid::KEY_A),
        PhysicalKeyCode::KeyB => Some(hid::KEY_B),
        PhysicalKeyCode::KeyC => Some(hid::KEY_C),
        PhysicalKeyCode::KeyD => Some(hid::KEY_D),
        PhysicalKeyCode::KeyE => Some(hid::KEY_E),
        PhysicalKeyCode::KeyF => Some(hid::KEY_F),
        PhysicalKeyCode::KeyG => Some(hid::KEY_G),
        PhysicalKeyCode::KeyH => Some(hid::KEY_H),
        PhysicalKeyCode::KeyI => Some(hid::KEY_I),
        PhysicalKeyCode::KeyJ => Some(hid::KEY_J),
        PhysicalKeyCode::KeyK => Some(hid::KEY_K),
        PhysicalKeyCode::KeyL => Some(hid::KEY_L),
        PhysicalKeyCode::KeyM => Some(hid::KEY_M),
        PhysicalKeyCode::KeyN => Some(hid::KEY_N),
        PhysicalKeyCode::KeyO => Some(hid::KEY_O),
        PhysicalKeyCode::KeyP => Some(hid::KEY_P),
        PhysicalKeyCode::KeyQ => Some(hid::KEY_Q),
        PhysicalKeyCode::KeyR => Some(hid::KEY_R),
        PhysicalKeyCode::KeyS => Some(hid::KEY_S),
        PhysicalKeyCode::KeyT => Some(hid::KEY_T),
        PhysicalKeyCode::KeyU => Some(hid::KEY_U),
        PhysicalKeyCode::KeyV => Some(hid::KEY_V),
        PhysicalKeyCode::KeyW => Some(hid::KEY_W),
        PhysicalKeyCode::KeyX => Some(hid::KEY_X),
        PhysicalKeyCode::KeyY => Some(hid::KEY_Y),
        PhysicalKeyCode::KeyZ => Some(hid::KEY_Z),
        PhysicalKeyCode::Digit1 => Some(hid::KEY_1),
        PhysicalKeyCode::Digit2 => Some(hid::KEY_2),
        PhysicalKeyCode::Digit3 => Some(hid::KEY_3),
        PhysicalKeyCode::Digit4 => Some(hid::KEY_4),
        PhysicalKeyCode::Digit5 => Some(hid::KEY_5),
        PhysicalKeyCode::Digit6 => Some(hid::KEY_6),
        PhysicalKeyCode::Digit7 => Some(hid::KEY_7),
        PhysicalKeyCode::Digit8 => Some(hid::KEY_8),
        PhysicalKeyCode::Digit9 => Some(hid::KEY_9),
        PhysicalKeyCode::Digit0 => Some(hid::KEY_0),
        PhysicalKeyCode::Enter => Some(hid::KEY_ENTER),
        PhysicalKeyCode::Escape => Some(hid::KEY_ESCAPE),
        PhysicalKeyCode::Backspace => Some(hid::KEY_BACKSPACE),
        PhysicalKeyCode::Tab => Some(hid::KEY_TAB),
        PhysicalKeyCode::Space => Some(hid::KEY_SPACE),
        PhysicalKeyCode::Minus => Some(0x2D),
        PhysicalKeyCode::Equal => Some(0x2E),
        PhysicalKeyCode::BracketLeft => Some(0x2F),
        PhysicalKeyCode::BracketRight => Some(0x30),
        PhysicalKeyCode::Backslash => Some(0x31),
        PhysicalKeyCode::Semicolon => Some(0x33),
        PhysicalKeyCode::Quote => Some(0x34),
        PhysicalKeyCode::Backquote => Some(0x35),
        PhysicalKeyCode::Comma => Some(0x36),
        PhysicalKeyCode::Period => Some(0x37),
        PhysicalKeyCode::Slash => Some(0x38),
        PhysicalKeyCode::CapsLock => Some(0x39),
        PhysicalKeyCode::F1 => Some(0x3A),
        PhysicalKeyCode::F2 => Some(0x3B),
        PhysicalKeyCode::F3 => Some(0x3C),
        PhysicalKeyCode::F4 => Some(0x3D),
        PhysicalKeyCode::F5 => Some(0x3E),
        PhysicalKeyCode::F6 => Some(0x3F),
        PhysicalKeyCode::F7 => Some(0x40),
        PhysicalKeyCode::F8 => Some(0x41),
        PhysicalKeyCode::F9 => Some(0x42),
        PhysicalKeyCode::F10 => Some(0x43),
        PhysicalKeyCode::F11 => Some(hid::KEY_F11),
        PhysicalKeyCode::F12 => Some(hid::KEY_F12),
        PhysicalKeyCode::PrintScreen => Some(0x46),
        PhysicalKeyCode::ScrollLock => Some(0x47),
        PhysicalKeyCode::Pause => Some(0x48),
        PhysicalKeyCode::Insert => Some(hid::KEY_INSERT),
        PhysicalKeyCode::Home => Some(hid::KEY_HOME),
        PhysicalKeyCode::PageUp => Some(hid::KEY_PAGE_UP),
        PhysicalKeyCode::Delete => Some(hid::KEY_DELETE),
        PhysicalKeyCode::End => Some(hid::KEY_END),
        PhysicalKeyCode::PageDown => Some(hid::KEY_PAGE_DOWN),
        PhysicalKeyCode::ArrowRight => Some(0x4F),
        PhysicalKeyCode::ArrowLeft => Some(0x50),
        PhysicalKeyCode::ArrowDown => Some(0x51),
        PhysicalKeyCode::ArrowUp => Some(0x52),
        PhysicalKeyCode::NumLock => Some(0x53),
        PhysicalKeyCode::NumpadDivide => Some(0x54),
        PhysicalKeyCode::NumpadMultiply => Some(0x55),
        PhysicalKeyCode::NumpadSubtract => Some(0x56),
        PhysicalKeyCode::NumpadAdd => Some(0x57),
        PhysicalKeyCode::NumpadEnter => Some(0x58),
        PhysicalKeyCode::Numpad1 => Some(0x59),
        PhysicalKeyCode::Numpad2 => Some(0x5A),
        PhysicalKeyCode::Numpad3 => Some(0x5B),
        PhysicalKeyCode::Numpad4 => Some(0x5C),
        PhysicalKeyCode::Numpad5 => Some(0x5D),
        PhysicalKeyCode::Numpad6 => Some(0x5E),
        PhysicalKeyCode::Numpad7 => Some(0x5F),
        PhysicalKeyCode::Numpad8 => Some(0x60),
        PhysicalKeyCode::Numpad9 => Some(0x61),
        PhysicalKeyCode::Numpad0 => Some(0x62),
        PhysicalKeyCode::NumpadDecimal => Some(0x63),
        PhysicalKeyCode::ContextMenu => Some(0x65),
        PhysicalKeyCode::ControlLeft => Some(hid::KEY_LEFT_CTRL),
        PhysicalKeyCode::ShiftLeft => Some(hid::KEY_LEFT_SHIFT),
        PhysicalKeyCode::AltLeft => Some(hid::KEY_LEFT_ALT),
        PhysicalKeyCode::SuperLeft => Some(hid::KEY_LEFT_GUI),
        PhysicalKeyCode::ControlRight => Some(hid::KEY_RIGHT_CTRL),
        PhysicalKeyCode::ShiftRight => Some(hid::KEY_RIGHT_SHIFT),
        PhysicalKeyCode::AltRight => Some(hid::KEY_RIGHT_ALT),
        PhysicalKeyCode::SuperRight => Some(hid::KEY_RIGHT_GUI),
        _ => None,
    }
}

struct ScreenInputSinkInner {
    seq: AtomicU32,
    input_events_forwarded: AtomicU64,
    release_all_count: AtomicU64,
    #[cfg(feature = "plugged-in-live")]
    live: ArcSwapOption<PinnedViewerHandle>,
    #[cfg(test)]
    recorded: std::sync::Mutex<Vec<InputEvent>>,
}

/// Lock-free, zero-hop input forwarding sink stored on [`crate::screen_viewer::ScreenViewerState`].
///
/// Dispatches 240–1000 Hz pointer, button, wheel, keyboard, and `ReleaseAll` events directly to
/// the live [`PinnedViewerHandle`] without detouring through `BackendCommand` mpsc or blocking
/// video presentation, while keeping atomic counters (and event capture in tests) for preview
/// scenes and deterministic UI verification.
#[derive(Clone)]
pub(crate) struct ScreenInputSink {
    inner: Arc<ScreenInputSinkInner>,
}

impl Default for ScreenInputSink {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ScreenInputSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut ds = f.debug_struct("ScreenInputSink");
        ds.field("input_events_forwarded", &self.input_events_forwarded())
            .field("release_all_count", &self.release_all_count());
        #[cfg(feature = "plugged-in-live")]
        ds.field("has_live", &self.inner.live.load().is_some());
        ds.finish_non_exhaustive()
    }
}

impl ScreenInputSink {
    /// Creates a fresh sink with sequence counter starting at `1`.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_initial_seq(1)
    }

    fn with_initial_seq(initial_seq: u32) -> Self {
        let start = if initial_seq == 0 { 1 } else { initial_seq };
        Self {
            inner: Arc::new(ScreenInputSinkInner {
                seq: AtomicU32::new(start),
                input_events_forwarded: AtomicU64::new(0),
                release_all_count: AtomicU64::new(0),
                #[cfg(feature = "plugged-in-live")]
                live: ArcSwapOption::empty(),
                #[cfg(test)]
                recorded: std::sync::Mutex::new(Vec::new()),
            }),
        }
    }

    /// Attaches a live [`PinnedViewerHandle`] for lock-free zero-hop forwarding.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn attach_live(&self, handle: PinnedViewerHandle) {
        self.inner.live.store(Some(Arc::new(handle)));
    }

    /// Detaches any live [`PinnedViewerHandle`] so the viewer thread is joined on `DeviceWorker`,
    /// never on the GUI thread.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn detach_live(&self) {
        self.inner.live.store(None);
    }

    /// Allocates the next strictly non-zero monotonic sequence number (`1..=u32::MAX`), skipping
    /// `0` on wrap-around because `plugged-in` forbids `seq == 0` on `ReleaseAll`.
    #[must_use]
    pub(crate) fn next_seq(&self) -> u64 {
        loop {
            let prev = self.inner.seq.fetch_add(1, Ordering::Relaxed);
            if prev != 0 {
                return u64::from(prev);
            }
        }
    }

    /// Builds a timestamped 32-byte wire [`InputEvent`] and forwards it directly to the live
    /// viewer (when attached), updating atomic telemetry counters.
    pub(crate) fn forward_kind(
        &self,
        kind: InputKind,
        code: u16,
        val_a: i32,
        val_b: i32,
    ) -> InputEvent {
        let ev = InputEvent::new(
            self.next_seq(),
            now_monotonic_us(),
            kind,
            code,
            val_a,
            val_b,
        );
        self.inner
            .input_events_forwarded
            .fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        self.inner
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(ev);
        #[cfg(feature = "plugged-in-live")]
        if let Some(handle) = self.inner.live.load().as_deref() {
            handle.forward_input(ev);
        }
        ev
    }

    /// Fires an immediate ungated `ReleaseAll` burst so held keys/buttons can never stick.
    pub(crate) fn release_all_now(&self) {
        let seq = self.next_seq();
        self.inner.release_all_count.fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        {
            let ev = InputEvent::new(seq, now_monotonic_us(), InputKind::ReleaseAll, 0, 0, 0);
            self.inner
                .recorded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(ev);
        }
        #[cfg(not(test))]
        let _ = seq;
        #[cfg(feature = "plugged-in-live")]
        if let Some(handle) = self.inner.live.load().as_deref() {
            handle.release_all_now();
        }
    }

    /// Total non-`ReleaseAll` input events forwarded through this sink.
    #[must_use]
    pub(crate) fn input_events_forwarded(&self) -> u64 {
        self.inner.input_events_forwarded.load(Ordering::Relaxed)
    }

    /// Total `ReleaseAll` bursts emitted through this sink.
    #[must_use]
    pub(crate) fn release_all_count(&self) -> u64 {
        self.inner.release_all_count.load(Ordering::Relaxed)
    }

    /// Returns the most recently recorded [`InputEvent`] in unit/UI tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn last_event(&self) -> Option<InputEvent> {
        self.inner
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .copied()
    }

    /// Returns a snapshot of all recorded [`InputEvent`]s in unit/UI tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn recorded_events(&self) -> Vec<InputEvent> {
        self.inner
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Clears the recorded test event buffer while leaving counters intact.
    #[cfg(test)]
    pub(crate) fn clear_recorded(&self) {
        self.inner
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_letterboxes_and_pillarboxes_accurately() {
        // Wide container (2000x1000) showing 16:9 (1920x1080) -> pillarboxed left/right.
        let pillar = fit_rect(2000.0, 1000.0, 1920, 1080);
        assert!((pillar.h - 1000.0).abs() < 0.01);
        assert!((pillar.w - 1777.78).abs() < 0.1);
        assert!((pillar.x - 111.11).abs() < 0.1);
        assert!((pillar.y - 0.0).abs() < 0.01);

        // Tall container (800x1000) showing 16:9 (1920x1080) -> letterboxed top/bottom.
        let letter = fit_rect(800.0, 1000.0, 1920, 1080);
        assert!((letter.w - 800.0).abs() < 0.01);
        assert!((letter.h - 450.0).abs() < 0.01);
        assert!((letter.x - 0.0).abs() < 0.01);
        assert!((letter.y - 275.0).abs() < 0.01);
    }

    #[test]
    fn local_to_stream_norm_maps_corners_and_rejects_bars_and_degenerate_dims() {
        // 16:9 inside 800x1000 -> fitted rect is x=[0, 800], y=[275, 725].
        let top_left = local_to_stream_norm(0.0, 275.0, 800.0, 1000.0, 1920, 1080)
            .expect("top-left corner valid");
        assert_eq!((top_left.2, top_left.3), (0, 0));

        let bottom_right = local_to_stream_norm(800.0, 725.0, 800.0, 1000.0, 1920, 1080)
            .expect("bottom-right corner valid");
        assert_eq!((bottom_right.2, bottom_right.3), (65535, 65535));

        let center =
            local_to_stream_norm(400.0, 500.0, 800.0, 1000.0, 1920, 1080).expect("center valid");
        assert!((center.0 - 0.5).abs() < 0.001);
        assert!((center.1 - 0.5).abs() < 0.001);
        assert!(center.2.abs_diff(32768) <= 1);
        assert!(center.3.abs_diff(32768) <= 1);

        // Top and bottom letterbox bars are rejected.
        assert_eq!(
            local_to_stream_norm(400.0, 100.0, 800.0, 1000.0, 1920, 1080),
            None
        );
        assert_eq!(
            local_to_stream_norm(400.0, 900.0, 800.0, 1000.0, 1920, 1080),
            None
        );
        // Left/right pillarbox bars are rejected.
        assert_eq!(
            local_to_stream_norm(50.0, 500.0, 2000.0, 1000.0, 1920, 1080),
            None
        );
        assert_eq!(
            local_to_stream_norm(1950.0, 500.0, 2000.0, 1000.0, 1920, 1080),
            None
        );
        // Non-finite and degenerate inputs are rejected.
        assert_eq!(
            local_to_stream_norm(f32::NAN, 500.0, 2000.0, 1000.0, 1920, 1080),
            None
        );
        assert_eq!(
            local_to_stream_norm(f32::INFINITY, 500.0, 2000.0, 1000.0, 1920, 1080),
            None
        );
        assert_eq!(
            local_to_stream_norm(500.0, 500.0, 2000.0, 1000.0, 0, 1080),
            None
        );
        assert_eq!(local_to_stream_norm(0.5, 0.5, 1.0, 1.0, 1920, 1080), None);
    }

    #[test]
    fn keycode_to_hid_covers_letters_digits_nav_function_numpad_and_modifiers() {
        assert_eq!(keycode_to_hid(PhysicalKeyCode::KeyA), Some(hid::KEY_A));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::KeyZ), Some(hid::KEY_Z));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Digit1), Some(hid::KEY_1));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Digit0), Some(hid::KEY_0));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Enter), Some(hid::KEY_ENTER));
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::Escape),
            Some(hid::KEY_ESCAPE)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::Backspace),
            Some(hid::KEY_BACKSPACE)
        );
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Tab), Some(hid::KEY_TAB));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Space), Some(hid::KEY_SPACE));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::F1), Some(0x3A));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::F12), Some(hid::KEY_F12));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::ArrowUp), Some(0x52));
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::Delete),
            Some(hid::KEY_DELETE)
        );
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Home), Some(hid::KEY_HOME));
        assert_eq!(keycode_to_hid(PhysicalKeyCode::End), Some(hid::KEY_END));
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::PageUp),
            Some(hid::KEY_PAGE_UP)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::PageDown),
            Some(hid::KEY_PAGE_DOWN)
        );
        assert_eq!(keycode_to_hid(PhysicalKeyCode::Numpad0), Some(0x62));
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::ControlLeft),
            Some(hid::KEY_LEFT_CTRL)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::ShiftLeft),
            Some(hid::KEY_LEFT_SHIFT)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::AltRight),
            Some(hid::KEY_RIGHT_ALT)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::SuperLeft),
            Some(hid::KEY_LEFT_GUI)
        );
        assert_eq!(
            keycode_to_hid(PhysicalKeyCode::SuperRight),
            Some(hid::KEY_RIGHT_GUI)
        );
    }

    #[test]
    fn screen_input_sink_skips_zero_on_u32_wrap_and_records_release_all() {
        let sink = ScreenInputSink::with_initial_seq(u32::MAX - 1);
        assert_eq!(sink.next_seq(), u64::from(u32::MAX - 1));
        assert_eq!(sink.next_seq(), u64::from(u32::MAX));
        // Wrap past u32::MAX must skip 0 and resume at 1.
        assert_eq!(sink.next_seq(), 1);
        assert_eq!(sink.next_seq(), 2);

        let ev = sink.forward_kind(InputKind::KeyDown, u16::from(hid::KEY_A), 1, 0);
        assert_eq!(ev.seq, 3);
        assert_eq!(ev.kind, InputKind::KeyDown);
        assert_eq!(ev.code, u16::from(hid::KEY_A));
        assert_eq!(sink.input_events_forwarded(), 1);
        assert_eq!(sink.release_all_count(), 0);
        assert_eq!(sink.last_event(), Some(ev));

        sink.release_all_now();
        assert_eq!(sink.release_all_count(), 1);
        let rel = sink.last_event().expect("release_all recorded");
        assert_eq!(rel.kind, InputKind::ReleaseAll);
        assert_ne!(rel.seq, 0, "ReleaseAll must always carry a non-zero seq");
    }
}

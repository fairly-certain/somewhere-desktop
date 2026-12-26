//! Optional macOS `MacViewerInputTap` bridge for Tier 2 OS-chord capture and Tier 3 1000 Hz FPS
//! relative pointer forwarding (`#![forbid(unsafe_code)]`).
//!
//! Never prompts for macOS Accessibility (TCC) trust automatically. Only spawns the underlying
//! `CGEventTap` thread once `plugged_in_platform::macos_accessibility_trusted()` returns `true`
//! and the viewer enters Tier 2 or Tier 3 capture.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwapOption;
use plugged_in_desktop_surface::capture::CaptureTier;
use plugged_in_platform::{
    MacViewerInputTap, MacViewerTapEvent, MacViewerTapMode, macos_accessibility_trusted,
};
use plugged_in_protocol::InputKind;
use rune::Waker;

use crate::screen_input::ScreenInputSink;

/// Non-RT tap events routed through a lightweight queue drained in `AppSpec::poll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueuedTapEvent {
    /// OS-eaten keyboard chord (`Cmd+Tab`, `Cmd+Space`, `Cmd+H`, `Cmd+M`, `Ctrl+Arrows`).
    Key { hid: u8, pressed: bool },
    /// Emergency release chord (`⌃⌥Esc` / `⌃⌥⇧Esc`) detected on the RT tap thread.
    ReleaseChordTriggered,
    /// macOS temporarily disabled the tap due to timeout; viewer must flush `ReleaseAll`.
    TapDisabledByTimeout,
}

struct TapBridge {
    /// Lock-free active input sink read on the 1000 Hz RT tap callback thread.
    sink: ArcSwapOption<ScreenInputSink>,
    /// Lock-free cumulative relative mouse deltas (`MouseAccum`) for Tier 3 FPS pointer lock.
    rel_accum_x: AtomicI32,
    rel_accum_y: AtomicI32,
    /// `f32::to_bits` fractional sub-pixel remainders so non-integer sensitivity never drops
    /// slow single-count relative mouse deltas on the RT tap thread.
    rel_rem_x_bits: AtomicU32,
    rel_rem_y_bits: AtomicU32,
    /// Lock-free active indicator for Tier 3 pointer streaming (`FullPointerAndKeyboard`).
    streaming_pointer: AtomicBool,
    /// `f32::to_bits` pointer-lock sensitivity scalar (default `1.0`).
    sensitivity_bits: AtomicU32,
    /// Rare OS-chord / release-chord / timeout events queued for the UI thread's `AppSpec::poll`.
    queue: Mutex<VecDeque<QueuedTapEvent>>,
    /// Rune event-loop waker so queued OS chords and `⌃⌥Esc` wake `AppSpec::poll` immediately.
    waker: Mutex<Option<Waker>>,
}

impl TapBridge {
    fn new() -> Self {
        Self {
            sink: ArcSwapOption::empty(),
            rel_accum_x: AtomicI32::new(0),
            rel_accum_y: AtomicI32::new(0),
            rel_rem_x_bits: AtomicU32::new(0.0_f32.to_bits()),
            rel_rem_y_bits: AtomicU32::new(0.0_f32.to_bits()),
            streaming_pointer: AtomicBool::new(false),
            sensitivity_bits: AtomicU32::new(1.0_f32.to_bits()),
            queue: Mutex::new(VecDeque::with_capacity(16)),
            waker: Mutex::new(None),
        }
    }

    fn reset_rel_accum(&self) {
        self.rel_accum_x.store(0, Ordering::Release);
        self.rel_accum_y.store(0, Ordering::Release);
        self.rel_rem_x_bits
            .store(0.0_f32.to_bits(), Ordering::Release);
        self.rel_rem_y_bits
            .store(0.0_f32.to_bits(), Ordering::Release);
    }

    fn set_sensitivity(&self, sensitivity: f32) {
        let clamped = if sensitivity.is_finite() && sensitivity > 0.0 {
            sensitivity
        } else {
            1.0
        };
        self.sensitivity_bits
            .store(clamped.to_bits(), Ordering::Release);
    }

    fn push_queued(&self, ev: QueuedTapEvent) {
        {
            let mut q = self
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if q.len() >= 128 {
                let _ = q.pop_front();
            }
            q.push_back(ev);
        }
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    /// Lock-free RT handler invoked directly on the `plugged-in-viewer-tap` thread.
    fn handle_rt_event(&self, ev: MacViewerTapEvent) {
        match ev {
            MacViewerTapEvent::MouseRelative { dx, dy } => {
                if let Some(sink) = self.sink.load().as_deref() {
                    let sens = f32::from_bits(self.sensitivity_bits.load(Ordering::Acquire));
                    let (sdx, sdy) = if (sens - 1.0).abs() <= f32::EPSILON {
                        (dx, dy)
                    } else {
                        (
                            accumulate_scaled_delta(&self.rel_rem_x_bits, dx, sens),
                            accumulate_scaled_delta(&self.rel_rem_y_bits, dy, sens),
                        )
                    };
                    if sdx != 0 || sdy != 0 {
                        let ax = self
                            .rel_accum_x
                            .fetch_add(sdx, Ordering::AcqRel)
                            .wrapping_add(sdx);
                        let ay = self
                            .rel_accum_y
                            .fetch_add(sdy, Ordering::AcqRel)
                            .wrapping_add(sdy);
                        let _ = sink.forward_kind(InputKind::MouseAccum, 0, ax, ay);
                    }
                }
            }
            MacViewerTapEvent::MouseButton { button, pressed } => {
                if let Some(sink) = self.sink.load().as_deref() {
                    let _ =
                        sink.forward_kind(InputKind::MouseButton, button, i32::from(pressed), 0);
                }
            }
            MacViewerTapEvent::ScrollContinuous {
                packed_code,
                dx,
                dy,
            } => {
                if let Some(sink) = self.sink.load().as_deref() {
                    let _ = sink.forward_kind(InputKind::ScrollContinuous, packed_code, dx, dy);
                }
            }
            MacViewerTapEvent::ScrollDiscrete { dx, dy } => {
                if let Some(sink) = self.sink.load().as_deref() {
                    let _ = sink.forward_kind(InputKind::ScrollDiscrete, 0, dx, dy);
                }
            }
            MacViewerTapEvent::Key { hid, pressed } => {
                self.push_queued(QueuedTapEvent::Key { hid, pressed });
            }
            MacViewerTapEvent::ReleaseChordTriggered => {
                self.sink.store(None);
                self.streaming_pointer.store(false, Ordering::Release);
                self.push_queued(QueuedTapEvent::ReleaseChordTriggered);
            }
            MacViewerTapEvent::TapDisabledByTimeout => {
                // `MacViewerInputTap` immediately re-enables the OS tap while `sink` remains
                // attached, so keep `streaming_pointer` unchanged to avoid double delivery.
                self.push_queued(QueuedTapEvent::TapDisabledByTimeout);
            }
        }
    }
}

struct MacTapInner {
    bridge: Arc<TapBridge>,
    tap: Mutex<Option<MacViewerInputTap>>,
}

/// Cloneable, `Debug`-friendly handle owning the optional macOS [`MacViewerInputTap`].
#[derive(Clone)]
pub(crate) struct MacTapController {
    inner: Arc<MacTapInner>,
}

impl Default for MacTapController {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MacTapController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active = self.is_streaming_pointer();
        f.debug_struct("MacTapController")
            .field("streaming_pointer", &active)
            .finish_non_exhaustive()
    }
}

impl MacTapController {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(MacTapInner {
                bridge: Arc::new(TapBridge::new()),
                tap: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        let mut slot = self
            .inner
            .bridge
            .waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(waker);
    }

    pub(crate) fn reset_rel_accum(&self) {
        self.inner.bridge.reset_rel_accum();
    }

    pub(crate) fn set_window_is_key(&self, is_key: bool) {
        let guard = self
            .inner
            .tap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tap) = guard.as_ref() {
            tap.set_window_is_key(is_key);
        }
        if !is_key {
            self.inner.bridge.sink.store(None);
            self.inner
                .bridge
                .streaming_pointer
                .store(false, Ordering::Release);
        }
    }

    /// Synchronises tap mode, active sink, and `window_is_key` with viewer capture state.
    /// Lazily starts `MacViewerInputTap` only when Accessibility trust is already granted and
    /// `tier >= KeyboardCaptured` (never prompts automatically).
    pub(crate) fn sync(
        &self,
        tier: CaptureTier,
        can_send_input: bool,
        window_is_focused: bool,
        sensitivity: f32,
        sink: &ScreenInputSink,
    ) {
        let desired_mode = if !can_send_input || !window_is_focused {
            MacViewerTapMode::Disabled
        } else {
            match tier {
                CaptureTier::Uncaptured => MacViewerTapMode::Disabled,
                CaptureTier::KeyboardCaptured => MacViewerTapMode::KeyboardSystemChordsOnly,
                CaptureTier::PointerLocked => MacViewerTapMode::FullPointerAndKeyboard,
            }
        };

        self.inner.bridge.set_sensitivity(sensitivity);
        if desired_mode == MacViewerTapMode::FullPointerAndKeyboard {
            self.inner.bridge.sink.store(Some(Arc::new(sink.clone())));
        } else {
            self.inner.bridge.sink.store(None);
        }

        let mut guard = self
            .inner
            .tap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if desired_mode != MacViewerTapMode::Disabled
            && guard.is_none()
            && macos_accessibility_trusted()
        {
            let bridge = Arc::clone(&self.inner.bridge);
            if let Ok(started) = MacViewerInputTap::start(move |ev| bridge.handle_rt_event(ev)) {
                *guard = Some(started);
            }
        }
        if let Some(tap) = guard.as_ref() {
            tap.set_window_is_key(window_is_focused);
            tap.set_mode(desired_mode);
            let streaming =
                tap.is_active() && desired_mode == MacViewerTapMode::FullPointerAndKeyboard;
            self.inner
                .bridge
                .streaming_pointer
                .store(streaming, Ordering::Release);
        } else {
            self.inner
                .bridge
                .streaming_pointer
                .store(false, Ordering::Release);
        }
    }

    /// Immediately disables the tap and detaches the sink (safety barrier on exit/blur/reset).
    pub(crate) fn disable(&self) {
        self.inner.bridge.sink.store(None);
        self.inner
            .bridge
            .streaming_pointer
            .store(false, Ordering::Release);
        let guard = self
            .inner
            .tap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tap) = guard.as_ref() {
            tap.set_mode(MacViewerTapMode::Disabled);
            tap.set_window_is_key(false);
        }
    }

    /// Disables and stops any live tap thread (called on session reset).
    pub(crate) fn shutdown(&self) {
        self.disable();
        let mut guard = self
            .inner
            .tap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
        self.inner
            .bridge
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Returns `true` when the RT `MacViewerInputTap` is actively streaming Tier 3 pointer motion
    /// and buttons directly to `ScreenInputSink`, so Rune's raw pointer buffers must be discarded.
    #[must_use]
    pub(crate) fn is_streaming_pointer(&self) -> bool {
        self.inner.bridge.streaming_pointer.load(Ordering::Acquire)
    }

    /// Drains any queued non-RT tap events (`Key`, `ReleaseChordTriggered`, `TapDisabledByTimeout`).
    pub(crate) fn drain_queued(&self, out: &mut Vec<QueuedTapEvent>) {
        let mut q = self
            .inner
            .bridge
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while let Some(ev) = q.pop_front() {
            out.push(ev);
        }
    }
}

/// Lock-free fractional-remainder scaling for RT mouse deltas so slow single-count moves at
/// non-integer sensitivity (e.g. `0.4`) accumulate accurately instead of rounding to zero.
fn accumulate_scaled_delta(rem_bits: &AtomicU32, delta: i32, sens: f32) -> i32 {
    if delta == 0 {
        return 0;
    }
    let scaled = delta as f32 * sens;
    let mut current_bits = rem_bits.load(Ordering::Acquire);
    loop {
        let prev_rem = f32::from_bits(current_bits);
        let safe_rem = if prev_rem.is_finite() { prev_rem } else { 0.0 };
        let total = safe_rem + scaled;
        let clamped = total.clamp(i32::MIN as f32, i32::MAX as f32);
        let whole = clamped.trunc() as i32;
        let next_rem = if (clamped - total).abs() > 0.0 {
            0.0
        } else {
            total - whole as f32
        };
        let next_bits = if next_rem.is_finite() {
            next_rem.to_bits()
        } else {
            0.0_f32.to_bits()
        };
        match rem_bits.compare_exchange_weak(
            current_bits,
            next_bits,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return whole,
            Err(observed) => current_bits = observed,
        }
    }
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::hid;

    use super::*;

    #[test]
    fn rt_tap_bridge_preserves_subpixel_remainders_and_resets_cleanly() {
        let ctrl = MacTapController::new();
        let sink = ScreenInputSink::new();
        ctrl.inner.bridge.sink.store(Some(Arc::new(sink.clone())));
        ctrl.inner.bridge.set_sensitivity(0.4);

        for _ in 0..5 {
            ctrl.inner
                .bridge
                .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 1, dy: -1 });
        }
        let recorded = sink.recorded_events();
        assert_eq!(
            recorded.len(),
            2,
            "expected 2 MouseAccum events, got {recorded:?}"
        );
        assert_eq!((recorded[0].val_a, recorded[0].val_b), (1, -1));
        assert_eq!((recorded[1].val_a, recorded[1].val_b), (2, -2));

        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 1, dy: 0 });
        ctrl.reset_rel_accum();
        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 1, dy: 0 });
        assert_eq!(
            sink.recorded_events().len(),
            2,
            "reset_rel_accum must clear fractional remainder"
        );
    }

    #[test]
    fn rt_tap_bridge_forwards_mouse_lock_free_and_queues_chords_and_release() {
        let ctrl = MacTapController::new();
        let sink = ScreenInputSink::new();
        ctrl.inner.bridge.sink.store(Some(Arc::new(sink.clone())));

        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 10, dy: -4 });
        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 5, dy: 2 });
        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseButton {
                button: 0,
                pressed: true,
            });
        ctrl.inner.bridge.handle_rt_event(MacViewerTapEvent::Key {
            hid: hid::KEY_TAB,
            pressed: true,
        });
        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::ReleaseChordTriggered);
        // After ReleaseChordTriggered, sink is detached so trailing RT mouse events are dropped.
        ctrl.inner
            .bridge
            .handle_rt_event(MacViewerTapEvent::MouseRelative { dx: 99, dy: 99 });

        let recorded = sink.recorded_events();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].kind, InputKind::MouseAccum);
        assert_eq!((recorded[0].val_a, recorded[0].val_b), (10, -4));
        assert_eq!(recorded[1].kind, InputKind::MouseAccum);
        assert_eq!((recorded[1].val_a, recorded[1].val_b), (15, -2));
        assert_eq!(recorded[2].kind, InputKind::MouseButton);
        assert_eq!((recorded[2].code, recorded[2].val_a), (0, 1));

        let mut queued = Vec::new();
        ctrl.drain_queued(&mut queued);
        assert_eq!(
            queued,
            vec![
                QueuedTapEvent::Key {
                    hid: hid::KEY_TAB,
                    pressed: true,
                },
                QueuedTapEvent::ReleaseChordTriggered,
            ]
        );
    }
}

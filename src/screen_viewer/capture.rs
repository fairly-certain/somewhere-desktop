//! Tier 2 immersive keyboard capture, Tier 3 FPS pointer lock, release chord (`⌃⌥Esc`),
//! auto-pointer-lock state machine, capture HUD pill lifecycle, and `AppSpec::poll` raw pointer
//! drain for `Somewhere.app`.

use std::time::Duration;

use plugged_in_desktop_surface::capture::{
    AutoLockAction, AutoPointerLockDetector, CaptureState, CaptureTier, PointerLockReason,
    is_release_chord,
};
use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::{InputKind, KeyboardProfile};
use rune::{Mods, PointerMode, Tx, WakeKey};

use super::ScreenViewerState;
#[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
use super::mac_tap::{MacTapController, QueuedTapEvent};
use crate::screen_input::pointer_button_code;
use crate::state::AppState;

/// Capture HUD pill auto-fade lifetime (`2.2 s` in microseconds).
pub(crate) const CAPTURE_HUD_TTL_US: u64 = 2_200_000;

/// HUD pill message displayed when releasing capture via `⌃⌥Esc` or toolbar toggle.
pub(crate) const HUD_INPUT_RELEASED: &str = "Input released";

const WAKE_CAPTURE_HUD: WakeKey = WakeKey::new(0x5357_4855_4401);
const WAKE_AUTO_LOCK: WakeKey = WakeKey::new(0x5357_4155_5402);

/// Reason capture is being forcibly torn down outside an explicit user release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForcedCaptureExit {
    FocusLost,
    ViewOnlyOrPaused,
    Disconnect,
}

/// Returns `true` when the platform's Super/Command modifier is held (`Cmd` on macOS, `Super`
/// elsewhere; note Rune sets `mods.cmd` with `Ctrl` off macOS).
#[must_use]
pub(crate) const fn is_super_modifier_held(mods: Mods) -> bool {
    if cfg!(target_os = "macos") {
        mods.cmd || mods.logo
    } else {
        mods.logo
    }
}

/// Returns `true` when `(mods, is_escape)` matches the universal release chord (`⌃⌥Esc` /
/// `⌃⌥⇧Esc`), excluding `⌘⌥Esc` Force Quit on macOS while working identically on Linux/Windows.
#[must_use]
pub(crate) const fn matches_release_chord(mods: Mods, is_escape: bool) -> bool {
    is_release_chord(mods.ctrl, mods.alt, is_super_modifier_held(mods), is_escape)
}

/// Returns `true` for `Ctrl+Opt` (`Ctrl+Alt` off macOS) without `Cmd`/`Super`.
#[must_use]
pub(crate) const fn is_ctrl_opt_chord(mods: Mods) -> bool {
    mods.ctrl && mods.alt && !is_super_modifier_held(mods)
}

/// Returns `true` when a USB HID Usage Page `0x07` code is a keyboard modifier (`0xE0..=0xE7`).
#[must_use]
pub(crate) const fn is_modifier_hid(hid_code: u8) -> bool {
    hid_code >= 0xE0 && hid_code <= 0xE7
}

/// Capture state, auto-lock detector, HUD pill deadline, relative mouse accumulators, and optional
/// macOS `MacViewerInputTap` controller housed on [`ScreenViewerState`].
#[derive(Debug, Clone)]
pub(crate) struct ScreenCaptureController {
    pub(crate) capture: CaptureState,
    pub(crate) auto_lock: AutoPointerLockDetector,
    pub(crate) auto_pointer_lock_enabled: bool,
    pub(crate) auto_physical_keys_on_lock: bool,
    pub(crate) saved_profile_before_lock: Option<KeyboardProfile>,
    pub(crate) capture_hud_message: Option<(&'static str, u64)>,
    pub(crate) window_is_focused: bool,
    pub(crate) in_native_fullscreen: bool,
    pub(crate) rel_accum_x: i32,
    pub(crate) rel_accum_y: i32,
    pub(crate) rel_rem_x: f32,
    pub(crate) rel_rem_y: f32,
    pub(crate) pointer_lock_sensitivity: f32,
    #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
    pub(crate) mac_tap: MacTapController,
    #[cfg(test)]
    pub(crate) test_tap_streaming_override: Option<bool>,
}

impl Default for ScreenCaptureController {
    fn default() -> Self {
        Self {
            capture: CaptureState::new(),
            auto_lock: AutoPointerLockDetector::new(),
            auto_pointer_lock_enabled: true,
            auto_physical_keys_on_lock: true,
            saved_profile_before_lock: None,
            capture_hud_message: None,
            window_is_focused: true,
            in_native_fullscreen: false,
            rel_accum_x: 0,
            rel_accum_y: 0,
            rel_rem_x: 0.0,
            rel_rem_y: 0.0,
            pointer_lock_sensitivity: 1.0,
            #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
            mac_tap: MacTapController::new(),
            #[cfg(test)]
            test_tap_streaming_override: None,
        }
    }
}

impl ScreenCaptureController {
    #[must_use]
    pub(crate) const fn tier(&self) -> CaptureTier {
        self.capture.tier()
    }

    #[must_use]
    pub(crate) const fn is_captured(&self) -> bool {
        self.capture.is_captured()
    }

    #[must_use]
    pub(crate) const fn is_pointer_locked(&self) -> bool {
        self.capture.is_pointer_locked()
    }

    #[must_use]
    pub(crate) const fn is_auto_pointer_locked(&self) -> bool {
        self.capture.is_auto_pointer_locked()
    }

    /// Returns the active capture HUD pill message if it has not expired at `now_us`.
    #[must_use]
    pub(crate) fn hud_message(&self, now_us: u64) -> Option<&'static str> {
        self.capture_hud_message
            .and_then(|(msg, deadline)| (now_us < deadline).then_some(msg))
    }

    /// Displays `msg` in the capture HUD pill for [`CAPTURE_HUD_TTL_US`] (`2.2 s`).
    pub(crate) fn set_hud_message(&mut self, msg: &'static str, now_us: u64, tx: Option<&mut Tx>) {
        self.capture_hud_message = Some((msg, now_us.saturating_add(CAPTURE_HUD_TTL_US)));
        if let Some(tx) = tx {
            tx.wake_after_key(WAKE_CAPTURE_HUD, Duration::from_micros(CAPTURE_HUD_TTL_US));
        }
    }

    /// Clears the capture HUD pill immediately if expired at `now_us`; returns `true` when an
    /// active pill just expired so the UI rebuilds to hide it.
    pub(crate) fn expire_hud(&mut self, now_us: u64) -> bool {
        if let Some((_, deadline)) = self.capture_hud_message
            && now_us >= deadline
        {
            self.capture_hud_message = None;
            return true;
        }
        false
    }

    /// Resets both UI-thread and RT-tap relative mouse accumulators and fractional remainders.
    pub(crate) fn reset_rel_accum(&mut self) {
        self.rel_accum_x = 0;
        self.rel_accum_y = 0;
        self.rel_rem_x = 0.0;
        self.rel_rem_y = 0.0;
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.mac_tap.reset_rel_accum();
    }

    /// Accumulates fractional raw pointer motion `(dx, dy)` using `pointer_lock_sensitivity` and
    /// fractional remainders, returning the next wrapping cumulative `(ax, ay)` when non-zero.
    pub(crate) fn accumulate_raw_motion(&mut self, dx: f32, dy: f32) -> Option<(i32, i32)> {
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        let sens =
            if self.pointer_lock_sensitivity.is_finite() && self.pointer_lock_sensitivity > 0.0 {
                self.pointer_lock_sensitivity
            } else {
                1.0
            };
        let sx = dx * sens + self.rel_rem_x;
        let sy = dy * sens + self.rel_rem_y;
        let ix = sx.trunc().clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        let iy = sy.trunc().clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        self.rel_rem_x = sx - ix as f32;
        self.rel_rem_y = sy - iy as f32;
        if ix == 0 && iy == 0 {
            return None;
        }
        self.rel_accum_x = self.rel_accum_x.wrapping_add(ix);
        self.rel_accum_y = self.rel_accum_y.wrapping_add(iy);
        Some((self.rel_accum_x, self.rel_accum_y))
    }

    /// Returns `true` when the optional RT macOS `MacViewerInputTap` is actively streaming Tier 3
    /// pointer motion and buttons directly to `ScreenInputSink`.
    #[must_use]
    pub(crate) fn tap_streaming_pointer(&self) -> bool {
        #[cfg(test)]
        if let Some(v) = self.test_tap_streaming_override {
            return v;
        }
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        {
            self.mac_tap.is_streaming_pointer()
        }
        #[cfg(not(all(target_os = "macos", feature = "plugged-in-live")))]
        {
            false
        }
    }

    /// Registers the Rune event-loop waker so queued tap events wake `AppSpec::poll` immediately.
    pub(crate) fn set_waker(&self, _waker: rune::Waker) {
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.mac_tap.set_waker(_waker);
    }

    /// Immediately disables the optional macOS tap without blocking the UI thread.
    pub(crate) fn disable_tap(&self) {
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.mac_tap.disable();
    }

    /// Disables and stops any live macOS tap thread while preserving the registered Rune waker.
    pub(crate) fn shutdown_tap(&self) {
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.mac_tap.shutdown();
    }
}

impl ScreenViewerState {
    /// Synchronises the optional macOS `MacViewerInputTap` with current capture tier, interactivity,
    /// and window focus state.
    pub(crate) fn sync_mac_tap(&self) {
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.capture.mac_tap.sync(
            self.capture.tier(),
            self.can_send_input(),
            self.capture.window_is_focused,
            self.capture.pointer_lock_sensitivity,
            &self.input_sink,
        );
    }

    /// Enters Tier 2 (`CaptureTier::KeyboardCaptured`) when interactive and focused.
    pub(crate) fn enter_keyboard_capture(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        if !self.can_send_input() || !self.capture.window_is_focused {
            return false;
        }
        let tr = self.capture.capture.enter_keyboard_capture();
        if !tr.tier_changed {
            self.sync_mac_tap();
            return false;
        }
        if tr.pointer_locked_changed {
            tx.set_pointer_mode(PointerMode::FREE);
            self.capture.reset_rel_accum();
            self.restore_saved_keyboard_profile();
        }
        if tr.should_release_all {
            self.release_all_ungated();
        }
        if let Some(msg) = tr.hud_message {
            self.capture.set_hud_message(msg, now_us, Some(tx));
        }
        tx.focus("devices-screen-canvas", false);
        self.sync_mac_tap();
        true
    }

    /// Enters Tier 3 (`CaptureTier::PointerLocked`) with `reason`, locking the OS pointer and
    /// auto-switching `key_translator` to `KeyboardProfile::Physical` when configured.
    pub(crate) fn enter_pointer_lock(
        &mut self,
        reason: PointerLockReason,
        tx: &mut Tx,
        now_us: u64,
    ) -> bool {
        if !self.can_send_input() || !self.capture.window_is_focused {
            return false;
        }
        let tr = self.capture.capture.enter_pointer_lock(reason);
        if !tr.tier_changed {
            self.sync_mac_tap();
            return false;
        }
        tx.set_pointer_mode(PointerMode::locked());
        self.capture.reset_rel_accum();
        if self.capture.auto_physical_keys_on_lock {
            if self.capture.saved_profile_before_lock.is_none() {
                self.capture.saved_profile_before_lock = Some(self.key_translator.profile());
            }
            self.switch_keyboard_profile_transient(KeyboardProfile::Physical);
        }
        if let Some(msg) = tr.hud_message {
            self.capture.set_hud_message(msg, now_us, Some(tx));
        }
        tx.focus("devices-screen-canvas", false);
        self.sync_mac_tap();
        true
    }

    /// Explicitly releases Tier 2 or Tier 3 capture back to Tier 1 (`Uncaptured`), suppressing
    /// auto-re-lock until the next intentional click in video or visible->hidden cycle.
    pub(crate) fn release_capture_manual(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        if !self.capture.is_captured() {
            return false;
        }
        let tr = self.capture.capture.release_to_uncaptured();
        self.capture.auto_lock.on_manual_release();
        tx.set_pointer_mode(PointerMode::FREE);
        self.capture.disable_tap();
        self.capture.reset_rel_accum();
        self.restore_saved_keyboard_profile();
        self.release_all_ungated();
        self.capture
            .set_hud_message(HUD_INPUT_RELEASED, now_us, Some(tx));
        self.sync_mac_tap();
        tr.tier_changed
    }

    /// Toggles Tier 2 keyboard capture (`KeyboardCaptured <-> Uncaptured`; steps down from
    /// `PointerLocked` to `KeyboardCaptured`).
    pub(crate) fn toggle_keyboard_capture(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        match self.capture.tier() {
            CaptureTier::Uncaptured | CaptureTier::PointerLocked => {
                self.enter_keyboard_capture(tx, now_us)
            }
            CaptureTier::KeyboardCaptured => self.release_capture_manual(tx, now_us),
        }
    }

    /// Toggles Tier 3 manual FPS pointer lock (`PointerLocked(Manual) <-> Uncaptured`).
    pub(crate) fn toggle_pointer_lock(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        if self.capture.is_pointer_locked() {
            self.release_capture_manual(tx, now_us)
        } else {
            self.enter_pointer_lock(PointerLockReason::Manual, tx, now_us)
        }
    }

    /// Auto-unlocks Tier 3 back to Tier 2 when the remote host shows a menu cursor, syncing one
    /// `MouseAbs` to the host cursor coordinates.
    pub(crate) fn step_down_auto_pointer_lock(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        let changed = self.enter_keyboard_capture(tx, now_us);
        if changed && self.can_send_input() {
            let ax = (self.cursor_x.clamp(0.0, 1.0) * 65535.0).round() as u16;
            let ay = (self.cursor_y.clamp(0.0, 1.0) * 65535.0).round() as u16;
            self.last_synced_abs = Some((ax, ay));
            let _ = self.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
        }
        changed
    }

    /// Safety barrier: unconditionally exits capture to `Uncaptured`, disables `MacViewerInputTap`,
    /// frees OS pointer mode, resets `auto_lock` & `key_translator`, restores any saved keyboard
    /// profile, and dispatches `ReleaseAll`. Returns `true` when visible capture/HUD state changed.
    pub(crate) fn exit_capture_forced(
        &mut self,
        reason: ForcedCaptureExit,
        tx: Option<&mut Tx>,
    ) -> bool {
        let hud_was_visible = self.capture.capture_hud_message.take().is_some();
        let tr = match reason {
            ForcedCaptureExit::FocusLost => self.capture.capture.on_focus_lost(),
            ForcedCaptureExit::ViewOnlyOrPaused => self.capture.capture.on_view_only_or_paused(),
            ForcedCaptureExit::Disconnect => self.capture.capture.on_disconnect(),
        };
        if let Some(tx) = tx {
            tx.set_pointer_mode(PointerMode::FREE);
            tx.cancel_wake(WAKE_CAPTURE_HUD);
            tx.cancel_wake(WAKE_AUTO_LOCK);
        }
        self.capture.disable_tap();
        self.capture.auto_lock.reset();
        self.capture.reset_rel_accum();
        self.restore_saved_keyboard_profile();
        self.swallowed_shortcut_key = None;
        self.shortcut_modifier_quarantine = false;
        let _cleared_drop = self.file_drop.clear_hover();
        self.release_all_ungated();
        let _reconciled = self.finish_prediction();
        tr.tier_changed || hud_was_visible
    }

    /// Syncs native window focus state with `MacViewerInputTap` and exits capture on blur.
    pub(crate) fn set_window_focused(&mut self, focused: bool, tx: &mut Tx) -> bool {
        self.capture.window_is_focused = focused;
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        self.capture.mac_tap.set_window_is_key(focused);
        if !focused {
            self.exit_capture_forced(ForcedCaptureExit::FocusLost, Some(tx))
        } else {
            self.sync_mac_tap();
            false
        }
    }

    /// Drains Rune's raw pointer motion and button buffers when in Tier 3 FPS pointer lock.
    ///
    /// Discards Rune's buffers without emitting duplicates whenever the RT `MacViewerInputTap` is
    /// actively streaming Tier 3 pointer input.
    pub(crate) fn drain_raw_pointer_input(&mut self, tx: &mut Tx) {
        if !self.capture.is_pointer_locked() || !self.can_send_input() {
            return;
        }
        let [dx, dy] = tx.take_raw_pointer_motion();
        let buttons = tx.take_raw_pointer_buttons();
        if self.capture.tap_streaming_pointer() {
            return;
        }
        if (dx != 0.0 || dy != 0.0)
            && let Some((ax, ay)) = self.capture.accumulate_raw_motion(dx, dy)
        {
            let _ = self.send_input(InputKind::MouseAccum, 0, ax, ay);
        }
        for ev in buttons {
            let code = pointer_button_code(ev.button);
            let _ = self.send_input(InputKind::MouseButton, code, i32::from(ev.pressed), 0);
        }
    }

    /// Drains any queued non-RT `MacViewerInputTap` events (`Key`, `ReleaseChordTriggered`,
    /// `TapDisabledByTimeout`), returning `true` if visible capture/UI state changed.
    pub(crate) fn drain_mac_tap_events(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        {
            let mut events = Vec::new();
            self.capture.mac_tap.drain_queued(&mut events);
            let mut ui_changed = false;
            for ev in events {
                match ev {
                    QueuedTapEvent::Key { hid, pressed } => {
                        if self.can_send_input() {
                            if pressed && !is_modifier_hid(hid) {
                                self.capture.auto_lock.on_typing_key_down(now_us);
                            }
                            let actions = self.key_translator.on_key(hid, pressed);
                            let _ = self.forward_key_actions(actions);
                        }
                    }
                    QueuedTapEvent::ReleaseChordTriggered => {
                        if self.release_capture_manual(tx, now_us) {
                            ui_changed = true;
                        }
                    }
                    QueuedTapEvent::TapDisabledByTimeout => {
                        self.release_all_ungated();
                    }
                }
            }
            ui_changed
        }
        #[cfg(not(all(target_os = "macos", feature = "plugged-in-live")))]
        {
            let _ = (tx, now_us);
            false
        }
    }
}

impl AppState {
    /// Evaluates [`AutoPointerLockDetector`] against current host cursor visibility/shape,
    /// scheduling a keyed wake when a 100 ms lock or 50 ms unlock debounce is pending.
    pub(crate) fn evaluate_auto_pointer_lock(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        let focus_active = self.is_screen_focus_view_active();
        let sv = &mut self.devices.screen_viewer;
        if !sv.active || !sv.allow_input {
            return false;
        }
        let can_auto_lock = sv.capture.auto_pointer_lock_enabled
            && sv.can_send_input()
            && sv.cursor_owner.picr_renders_overlay()
            && sv.capture.window_is_focused
            && sv.pointer_in_video_rect
            && (sv.capture.is_captured() || focus_active || sv.capture.in_native_fullscreen);
        let shape_code = u8::try_from(sv.cursor_shape.as_u16()).unwrap_or(u8::MAX);
        let action = sv.capture.auto_lock.on_cursor_sample(
            sv.cursor_visible,
            shape_code,
            can_auto_lock,
            sv.capture.is_auto_pointer_locked(),
            now_us,
        );
        match action {
            AutoLockAction::EngageAutoLock => {
                tx.cancel_wake(WAKE_AUTO_LOCK);
                sv.enter_pointer_lock(PointerLockReason::AutoHostHidden, tx, now_us)
            }
            AutoLockAction::ReleaseAutoLock => {
                tx.cancel_wake(WAKE_AUTO_LOCK);
                sv.step_down_auto_pointer_lock(tx, now_us)
            }
            AutoLockAction::None => {
                if can_auto_lock && !sv.cursor_visible && !sv.capture.is_auto_pointer_locked() {
                    tx.wake_after_key(WAKE_AUTO_LOCK, Duration::from_millis(55));
                } else if sv.cursor_visible && sv.capture.is_auto_pointer_locked() {
                    tx.wake_after_key(WAKE_AUTO_LOCK, Duration::from_millis(30));
                }
                false
            }
        }
    }

    /// Enters or exits opaque Focus View, auto-entering Tier 2 keyboard capture when interactive
    /// and exiting capture cleanly when leaving Focus View.
    pub(crate) fn apply_screen_focus_view(&mut self, enabled: bool, tx: &mut Tx) {
        let next = enabled && self.can_screen_focus_view();
        if self.devices.screen_viewer.focus_view != next {
            if next {
                let _flushed = self.flush_screen_viewer_input();
            } else {
                let _ = self
                    .devices
                    .screen_viewer
                    .exit_capture_forced(ForcedCaptureExit::FocusLost, Some(tx));
            }
        }
        self.devices.screen_viewer.focus_view = next;
        self.sync_screen_window_transparency(tx);
        if next && self.devices.screen_viewer.can_send_input() {
            let _ = self
                .devices
                .screen_viewer
                .enter_keyboard_capture(tx, now_monotonic_us());
        }
    }

    /// Universal `⌃⌥Esc` / `⌃⌥⇧Esc` release-chord action shared by canvas physical input and
    /// global shortcut preview:
    /// - If currently captured (Tier 2 or Tier 3), releases capture back to Tier 1 without
    ///   exiting Focus View.
    /// - If already `Uncaptured` and in Focus View, exits Focus View cleanly.
    pub(crate) fn handle_universal_release_chord(&mut self, tx: &mut Tx, now_us: u64) -> bool {
        if self.devices.screen_viewer.capture.is_captured() {
            let _ = self
                .devices
                .screen_viewer
                .release_capture_manual(tx, now_us);
            return true;
        }
        if self.is_screen_focus_view_active() {
            self.set_screen_focus_view(false, tx);
            return true;
        }
        false
    }

    /// `AppSpec::poll` handler: drains Rune raw pointer input (when Tier 3 is active and the RT
    /// macOS tap is not streaming), drains queued macOS tap events, evaluates auto-lock debounces,
    /// reconciles OS pointer mode, and expires the 2.2 s capture HUD pill.
    ///
    /// Calls `tx.live_only()` and returns `false` when no visual UI state changed.
    pub(crate) fn poll_screen_viewer_capture(&mut self, _clock_s: f64, tx: &mut Tx) -> bool {
        let now_us = now_monotonic_us();
        let mut ui_changed = false;

        let sv = &mut self.devices.screen_viewer;
        if !sv.capture.is_pointer_locked() && tx.pointer_mode().is_taken() {
            tx.set_pointer_mode(PointerMode::FREE);
        }
        if sv.capture.is_captured() && (!sv.can_send_input() || !sv.capture.window_is_focused) {
            if sv.exit_capture_forced(ForcedCaptureExit::ViewOnlyOrPaused, Some(tx)) {
                ui_changed = true;
            }
        } else {
            sv.drain_raw_pointer_input(tx);
            if sv.drain_mac_tap_events(tx, now_us) {
                ui_changed = true;
            }
        }

        if self.evaluate_auto_pointer_lock(tx, now_us) {
            ui_changed = true;
        }
        if self.devices.screen_viewer.capture.expire_hud(now_us) {
            ui_changed = true;
        }

        if !ui_changed {
            tx.live_only();
        }
        ui_changed
    }
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::{CursorOwner, CursorShape};
    use rune::{PointerButton, PointerButtonEvent};

    use super::*;

    fn interactive_state() -> AppState {
        let mut s = AppState::scene_devices_screen();
        let sv = &mut s.devices.screen_viewer;
        sv.cursor_owner = CursorOwner::PicrOverlay;
        sv.cursor_visible = true;
        sv.cursor_shape = CursorShape::Arrow;
        sv.cursor_x = 0.4;
        sv.cursor_y = 0.6;
        sv.pointer_in_video_rect = true;
        sv.capture.window_is_focused = true;
        s
    }

    #[test]
    fn raw_motion_accumulates_fractional_remainders_and_deduplicates_when_mac_tap_streams() {
        let mut s = interactive_state();
        let mut tx = Tx::default();
        assert!(s.devices.screen_viewer.enter_pointer_lock(
            PointerLockReason::Manual,
            &mut tx,
            1_000
        ));
        let sv = &mut s.devices.screen_viewer;
        sv.capture.pointer_lock_sensitivity = 1.0;

        // Sub-pixel motion carries remainders without dropping precision.
        assert_eq!(sv.capture.accumulate_raw_motion(0.4, 0.4), None);
        assert_eq!(sv.capture.accumulate_raw_motion(0.4, 0.4), None);
        assert_eq!(sv.capture.accumulate_raw_motion(0.4, 0.4), Some((1, 1)));
        assert_eq!(sv.capture.accumulate_raw_motion(-2.5, 3.0), Some((-1, 4)));

        // Non-finite inputs are ignored safely.
        assert_eq!(sv.capture.accumulate_raw_motion(f32::NAN, 1.0), None);
        assert_eq!(sv.capture.accumulate_raw_motion(f32::INFINITY, 0.0), None);

        // Dual-engine deduplication: when RT tap is streaming pointer, Rune raw motion/buttons
        // must be discarded with zero duplicate events emitted.
        sv.capture.test_tap_streaming_override = Some(true);
        sv.input_sink.clear_recorded();
        let mut rt = rune::Runtime::new(
            s,
            crate::ui::view,
            (800.0, 600.0),
            rune::Env::new(true, 2.0),
        );
        rt.update(|st, tx| {
            // Simulate draining raw input while RT tap owns pointer streaming.
            assert!(st.devices.screen_viewer.capture.tap_streaming_pointer());
            st.devices.screen_viewer.drain_raw_pointer_input(tx);
        });
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty(),
            "active RT MacViewerInputTap must suppress duplicate Rune raw pointer forwarding"
        );

        // Fallback path (`tap_streaming_pointer == false`): raw button helper maps cleanly and
        // fractional motion emits cumulative MouseAccum.
        assert_eq!(
            pointer_button_code(PointerButtonEvent::down(PointerButton::Secondary).button),
            1
        );
        rt.state
            .devices
            .screen_viewer
            .capture
            .test_tap_streaming_override = Some(false);
        rt.state.devices.screen_viewer.capture.reset_rel_accum();
        let acc = rt
            .state
            .devices
            .screen_viewer
            .capture
            .accumulate_raw_motion(5.0, -3.0)
            .expect("delta accumulated");
        assert!(
            rt.state
                .devices
                .screen_viewer
                .send_input(InputKind::MouseAccum, 0, acc.0, acc.1)
        );
        let last = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .last_event()
            .expect("MouseAccum recorded");
        assert_eq!(last.kind, InputKind::MouseAccum);
        assert_eq!((last.val_a, last.val_b), (5, -3));
    }

    #[test]
    fn auto_pointer_lock_wiring_engages_after_100ms_hidden_unlocks_on_menu_and_respects_typing() {
        let mut s = interactive_state();
        let mut tx = Tx::default();
        s.devices
            .screen_viewer
            .set_keyboard_profile(KeyboardProfile::MacToLinux);
        assert!(
            s.devices
                .screen_viewer
                .enter_keyboard_capture(&mut tx, 1_000_000)
        );

        // 1. Hide-while-typing (IBeam or within 400 ms of typing key) must NOT auto-lock.
        s.devices.screen_viewer.cursor_shape = CursorShape::IBeam;
        s.devices.screen_viewer.cursor_visible = true;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 1_010_000));
        s.devices.screen_viewer.cursor_visible = false;
        s.devices.screen_viewer.cursor_shape = CursorShape::Hidden;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 1_020_000));
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 1_300_000));
        assert_eq!(
            s.devices.screen_viewer.capture.tier(),
            CaptureTier::KeyboardCaptured
        );

        // 2. Game shows Arrow cursor, user clicks in video, game hides cursor >= 100 ms -> Tier 3!
        s.devices.screen_viewer.cursor_visible = true;
        s.devices.screen_viewer.cursor_shape = CursorShape::Arrow;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 2_000_000));
        s.devices
            .screen_viewer
            .capture
            .auto_lock
            .on_pointer_click_in_video();
        s.devices.screen_viewer.cursor_visible = false;
        s.devices.screen_viewer.cursor_shape = CursorShape::Hidden;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 2_010_000));
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 2_090_000));
        assert!(
            s.evaluate_auto_pointer_lock(&mut tx, 2_130_000),
            "120 ms hidden game cursor must engage AutoHostHidden Tier 3 pointer lock"
        );
        assert!(s.devices.screen_viewer.capture.is_auto_pointer_locked());
        assert_eq!(
            s.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::Physical
        );

        // 3. Game opens pause menu (cursor visible >= 50 ms) -> drops to Tier 2, restores
        //    MacToLinux profile, and syncs one MouseAbs to host cursor coordinates!
        s.devices.screen_viewer.input_sink.clear_recorded();
        s.devices.screen_viewer.cursor_visible = true;
        s.devices.screen_viewer.cursor_shape = CursorShape::Arrow;
        s.devices.screen_viewer.cursor_x = 0.25;
        s.devices.screen_viewer.cursor_y = 0.75;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 3_000_000));
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 3_040_000));
        assert!(
            s.evaluate_auto_pointer_lock(&mut tx, 3_060_000),
            "60 ms visible menu cursor must step down from Tier 3 to Tier 2"
        );
        assert_eq!(
            s.devices.screen_viewer.capture.tier(),
            CaptureTier::KeyboardCaptured
        );
        assert_eq!(
            s.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::MacToLinux
        );
        let events = s.devices.screen_viewer.input_sink.recorded_events();
        assert!(
            events.iter().any(|e| e.kind == InputKind::MouseAbs),
            "auto-unlock must sync MouseAbs to the host cursor coordinates"
        );

        // 4. EmbeddedInVideo (no PICR visibility signal) must NEVER falsely trigger auto-lock.
        s.devices.screen_viewer.cursor_owner = CursorOwner::EmbeddedInVideo;
        s.devices.screen_viewer.cursor_visible = false;
        s.devices.screen_viewer.cursor_shape = CursorShape::Hidden;
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 4_000_000));
        assert!(!s.evaluate_auto_pointer_lock(&mut tx, 4_500_000));
        assert_eq!(
            s.devices.screen_viewer.capture.tier(),
            CaptureTier::KeyboardCaptured
        );

        // 5. HUD pill expires cleanly past 2.2 s TTL.
        s.devices.screen_viewer.capture.set_hud_message(
            HUD_INPUT_RELEASED,
            5_000_000,
            Some(&mut tx),
        );
        assert!(
            !s.devices
                .screen_viewer
                .capture
                .expire_hud(5_000_000 + CAPTURE_HUD_TTL_US - 1)
        );
        assert!(
            s.devices
                .screen_viewer
                .capture
                .expire_hud(5_000_000 + CAPTURE_HUD_TTL_US)
        );
        assert_eq!(
            s.devices
                .screen_viewer
                .capture
                .hud_message(5_000_000 + CAPTURE_HUD_TTL_US),
            None
        );
    }
}

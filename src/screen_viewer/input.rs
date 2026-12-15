//! Input forwarding, keyboard profiles and release on focus loss.
use super::{ScreenViewerPhase, ScreenViewerState, default_keyboard_profile_for_peer_os};
use plugged_in_protocol::{InputKind, KeyAction, KeyboardProfile};

impl ScreenViewerState {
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

    /// Pauses or resumes live remote input forwarding; pausing immediately sends `ReleaseAll`.
    pub(crate) fn set_input_paused(&mut self, paused: bool) {
        let was_paused = self.input_paused;
        self.input_paused = paused;
        if paused {
            self.finish_prediction();
            self.last_synced_abs = None;
            self.pointer_in_video_rect = false;
            self.host_takeover.reset();
            self.key_translator.reset();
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

    /// Forwards a sequence of translated [`KeyAction`] transitions when `can_send_input()` holds.
    pub(crate) fn forward_key_actions(&self, actions: impl IntoIterator<Item = KeyAction>) -> bool {
        let mut emitted = false;
        for action in actions {
            let kind = if action.pressed {
                InputKind::KeyDown
            } else {
                InputKind::KeyUp
            };
            if self.send_input(kind, u16::from(action.hid), i32::from(action.pressed), 0) {
                emitted = true;
            }
        }
        emitted
    }

    /// Switches the active [`KeyboardProfile`], flushing any held virtual keys cleanly.
    pub(crate) fn set_keyboard_profile(&mut self, next: KeyboardProfile) {
        self.keyboard_profile_override = Some(next);
        let releases = self.key_translator.set_profile(next);
        let _emitted = self.forward_key_actions(releases);
    }

    /// Selects the OS-appropriate default keyboard profile unless the user explicitly overrode it.
    pub(crate) fn apply_default_keyboard_profile(&mut self, peer_os: Option<&str>) {
        if self.keyboard_profile_override.is_none() {
            let profile = default_keyboard_profile_for_peer_os(peer_os);
            let releases = self.key_translator.set_profile(profile);
            let _emitted = self.forward_key_actions(releases);
            self.key_translator.reset();
        }
    }

    /// Emits a single `Super` (`LeftGui`) tap through `key_translator` when interactive.
    pub(crate) fn send_super_tap(&mut self) -> bool {
        if !self.can_send_input() {
            return false;
        }
        let actions = self.key_translator.send_super_tap();
        self.forward_key_actions(actions)
    }

    /// Ungated `ReleaseAll` burst for `FocusLost` safety (fires even if `input_paused` was just
    /// toggled, while staying a no-op for view-only or inactive sessions).
    pub(crate) fn release_all_ungated(&mut self) {
        self.key_translator.reset();
        self.last_synced_abs = None;
        if self.active && self.allow_input {
            self.input_sink.release_all_now();
        }
    }
}

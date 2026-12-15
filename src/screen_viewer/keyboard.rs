//! Client-side keyboard translation helpers and profile management for `ScreenViewerState`.

use plugged_in_protocol::{InputKind, KeyAction, KeyboardProfile};

use super::ScreenViewerState;

/// Default client-side keyboard translation profile based on local viewer OS and remote peer OS.
///
/// On macOS, defaults to [`KeyboardProfile::MacToLinux`] for Linux/unknown peers and
/// [`KeyboardProfile::Physical`] for macOS peers; on non-macOS viewers, always defaults to
/// [`KeyboardProfile::Physical`].
#[must_use]
pub(crate) fn default_keyboard_profile_for_peer_os(peer_os: Option<&str>) -> KeyboardProfile {
    if !cfg!(target_os = "macos") {
        return KeyboardProfile::Physical;
    }
    match peer_os.map(|os| os.trim().to_ascii_lowercase()).as_deref() {
        Some("macos" | "darwin" | "osx" | "mac") => KeyboardProfile::Physical,
        _ => KeyboardProfile::MacToLinux,
    }
}

impl ScreenViewerState {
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

    /// Switches the active [`KeyboardProfile`], flushing any held virtual keys cleanly and
    /// recording an explicit user override (clearing any auto-lock saved profile).
    pub(crate) fn set_keyboard_profile(&mut self, next: KeyboardProfile) {
        self.keyboard_profile_override = Some(next);
        self.capture.saved_profile_before_lock = None;
        let releases = self.key_translator.set_profile(next);
        let _emitted = self.forward_key_actions(releases);
    }

    /// Temporarily switches `key_translator` to `next` without altering `keyboard_profile_override`
    /// (used when entering/exiting Tier 3 FPS pointer lock with `auto_physical_keys_on_lock`).
    pub(super) fn switch_keyboard_profile_transient(&mut self, next: KeyboardProfile) {
        if self.key_translator.profile() == next {
            return;
        }
        let releases = self.key_translator.set_profile(next);
        let _emitted = self.forward_key_actions(releases);
    }

    /// Restores any keyboard profile saved prior to entering Tier 3 FPS pointer lock.
    pub(super) fn restore_saved_keyboard_profile(&mut self) {
        if let Some(prev) = self.capture.saved_profile_before_lock.take() {
            self.switch_keyboard_profile_transient(prev);
        }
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
}

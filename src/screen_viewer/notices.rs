//! Screen-viewer notice and visible-presentation error synchronization on [`AppState`].

use std::sync::Arc;

use crate::screen_viewer::ScreenViewerPhase;
use crate::screen_viewer::attempt::Attempt;
use crate::state::AppState;

impl AppState {
    /// Applies a `ScreenShareHost::on_notice` message for the owning viewer attempt.
    ///
    /// While a session has rendered zero video frames (`frames_rendered == 0`) or is actively
    /// recovering (`ScreenViewerPhase::Reconnecting`), notices (including non-fatal diagnostic/
    /// probe errors containing `"failed"` or `"timed out"`) must never prematurely clear
    /// `connecting`: the viewer stays in `connecting` until an actual fresh video frame is
    /// confirmed rendered (`record_render`) or teardown/disconnect resets the viewer.
    ///
    /// When `emitted_before_present` is `true`, a delayed startup notice arriving after the owning
    /// attempt has already completed visible presentation is dropped so it cannot re-set a stale
    /// startup error banner.
    pub(crate) fn apply_screen_viewer_notice_for_phase(
        &mut self,
        owner: &Arc<Attempt>,
        message: String,
        emitted_before_present: bool,
    ) {
        if !self.devices.screen_viewer.owns(owner) {
            return;
        }
        if emitted_before_present
            && (owner.has_presented() || self.devices.screen_viewer.first_visible_frame_presented())
        {
            return;
        }
        let lower = message.to_ascii_lowercase();
        let is_err =
            lower.starts_with("error") || lower.contains("failed") || lower.contains("timed out");
        if is_err {
            self.devices.screen_viewer.error = Some(message.clone());
            if self.devices.screen_viewer.frames_rendered > 0
                && matches!(self.devices.screen_viewer.phase, ScreenViewerPhase::Live)
            {
                self.devices.screen_viewer.connecting = false;
            }
            self.set_error(message);
        } else {
            self.set_toast(message);
        }
    }

    #[cfg(test)]
    pub(crate) fn apply_screen_viewer_notice(&mut self, owner: &Arc<Attempt>, message: String) {
        let emitted_before_present =
            !owner.has_presented() && self.devices.screen_viewer.frames_rendered == 0;
        self.apply_screen_viewer_notice_for_phase(owner, message, emitted_before_present);
    }

    /// Clears the owning attempt's transient viewer error and removes `last_error` only when it
    /// matches the cleared viewer error (preserving unrelated application errors).
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn clear_screen_viewer_error(&mut self, owner: &Arc<Attempt>) {
        if !self.devices.screen_viewer.owns(owner) {
            return;
        }
        let cleared_error = self.devices.screen_viewer.error.take();
        if let Some(err) = cleared_error
            && self.last_error.as_deref() == Some(err.as_str())
        {
            self.last_error = None;
            self.last_error_detail = None;
        }
    }

    /// Clears the owning attempt's transient viewer error only when it matches `expected`,
    /// removing `last_error` only when it matches as well (preserving unrelated errors).
    pub(crate) fn clear_matching_screen_viewer_error(
        &mut self,
        owner: &Arc<Attempt>,
        expected: &str,
    ) -> bool {
        if !self.devices.screen_viewer.owns(owner)
            || self.devices.screen_viewer.error.as_deref() != Some(expected)
        {
            return false;
        }
        self.devices.screen_viewer.error = None;
        if self.last_error.as_deref() == Some(expected) {
            self.last_error = None;
            self.last_error_detail = None;
        }
        true
    }

    /// Marks the owning attempt as visibly presented on the compositor and clears `last_error`
    /// only when it matches the cleared viewer error for this attempt (preserving unrelated app
    /// errors).
    #[cfg(test)]
    pub(crate) fn mark_screen_viewer_visible_frame_presented(&mut self, owner: &Arc<Attempt>) {
        self.mark_screen_viewer_visible_frame_presented_for_epoch(
            owner,
            owner.current_recovery_epoch(),
        );
    }

    /// Epoch-fenced variant of [`Self::mark_screen_viewer_visible_frame_presented`]: rejects
    /// delayed UI updates queued from a pre-recovery epoch so they cannot promote recovery
    /// prematurely.
    pub(crate) fn mark_screen_viewer_visible_frame_presented_for_epoch(
        &mut self,
        owner: &Arc<Attempt>,
        frame_epoch: u64,
    ) {
        if !self.devices.screen_viewer.owns(owner) || owner.current_recovery_epoch() != frame_epoch
        {
            return;
        }
        let cleared_error = self.devices.screen_viewer.mark_visible_frame_presented();
        if let Some(err) = cleared_error
            && self.last_error.as_deref() == Some(err.as_str())
        {
            self.last_error = None;
            self.last_error_detail = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_presentation_clears_matching_startup_error_but_preserves_unrelated_app_error() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let notice = "Direct LAN probe timed out; falling back to relay";
        state.apply_screen_viewer_notice(&attempt, notice.into());
        assert_eq!(state.devices.screen_viewer.error.as_deref(), Some(notice));
        assert_eq!(state.last_error.as_deref(), Some(notice));

        // Completing visible presentation clears BOTH `sv.error` and the matching `last_error`.
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 10));
        state.mark_screen_viewer_visible_frame_presented(&attempt);
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.last_error, None);
        assert_eq!(state.devices.screen_viewer.status_label, "Live");
        assert!(!state.devices.screen_viewer.connecting);

        // A delayed startup notice emitted before presentation must not re-set `sv.error` or
        // `last_error` once visible presentation has already occurred.
        state.apply_screen_viewer_notice_for_phase(&attempt, notice.into(), true);
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.last_error, None);

        // A genuine post-presentation runtime error notice still surfaces cleanly.
        state.apply_screen_viewer_notice_for_phase(
            &attempt,
            "error: encoder stalled".into(),
            false,
        );
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("error: encoder stalled")
        );
        assert_eq!(state.last_error.as_deref(), Some("error: encoder stalled"));

        // Repeat with an unrelated intervening `AppState.last_error`: presentation clears only
        // `sv.error` and preserves the unrelated application error.
        let mut state = AppState::scene_devices();
        let attempt2 = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        state.apply_screen_viewer_notice(&attempt2, notice.into());
        assert_eq!(state.devices.screen_viewer.error.as_deref(), Some(notice));
        assert_eq!(state.last_error.as_deref(), Some(notice));

        let unrelated = "Daemon refresh failed: permission denied";
        state.set_error(unrelated);
        assert_eq!(state.last_error.as_deref(), Some(unrelated));

        let t2 = plugged_in_media::now_monotonic_us();
        assert!(attempt2.submitted(t2));
        assert!(attempt2.present(2, t2 + 10));
        state.mark_screen_viewer_visible_frame_presented(&attempt2);
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(
            state.last_error.as_deref(),
            Some(unrelated),
            "unrelated intervening AppState.last_error must survive visible presentation"
        );
    }

    #[test]
    fn error_notice_during_reconnecting_keeps_connecting_and_input_locked() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 10));
        state.devices.screen_viewer.width = 1920;
        state.devices.screen_viewer.height = 1080;
        state.mark_screen_viewer_visible_frame_presented(&attempt);
        assert!(state.devices.screen_viewer.can_send_input());

        state.devices.screen_viewer.mark_reconnecting(
            1,
            6,
            Some("UDP blackout".into()),
            Some(1000),
        );
        assert!(state.devices.screen_viewer.connecting);
        assert!(!state.devices.screen_viewer.can_send_input());

        state.apply_screen_viewer_notice_for_phase(
            &attempt,
            "error: reconnect attempt failed".into(),
            false,
        );
        assert!(
            state.devices.screen_viewer.connecting,
            "recovery error notice must not clear connecting"
        );
        assert!(matches!(
            state.devices.screen_viewer.phase,
            ScreenViewerPhase::Reconnecting { attempt: 1, .. }
        ));
        assert!(!state.devices.screen_viewer.can_send_input());
    }

    #[test]
    fn clear_matching_screen_viewer_error_preserves_unrelated_errors() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let push_err = "Frame presentation error: surface busy";
        state.devices.screen_viewer.error = Some(push_err.into());
        state.set_error(push_err);

        // Non-matching clear leaves both errors untouched.
        assert!(
            !state.clear_matching_screen_viewer_error(&attempt, "Frame presentation error: other")
        );
        assert_eq!(state.devices.screen_viewer.error.as_deref(), Some(push_err));
        assert_eq!(state.last_error.as_deref(), Some(push_err));

        // Matching clear removes both when they match.
        assert!(state.clear_matching_screen_viewer_error(&attempt, push_err));
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.last_error, None);

        // When `last_error` holds an unrelated error, only `sv.error` is cleared.
        state.devices.screen_viewer.error = Some(push_err.into());
        state.set_error("Unrelated daemon error");
        assert!(state.clear_matching_screen_viewer_error(&attempt, push_err));
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.last_error.as_deref(), Some("Unrelated daemon error"));
    }

    #[test]
    fn same_attempt_recovery_rejects_stale_presentation_and_promotes_only_fresh_epoch() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let t0 = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(t0));
        assert!(attempt.present_for_epoch(1, t0 + 10, 0));
        state.devices.screen_viewer.width = 1920;
        state.devices.screen_viewer.height = 1080;
        state.mark_screen_viewer_visible_frame_presented_for_epoch(&attempt, 0);
        assert_eq!(state.devices.screen_viewer.phase, ScreenViewerPhase::Live);
        assert!(state.devices.screen_viewer.can_send_input());

        // Enter recovery -> bumps attempt recovery_epoch to 1 and locks input.
        state
            .devices
            .screen_viewer
            .mark_reconnecting(1, 6, Some("blackout".into()), None);
        let rec_epoch = attempt.current_recovery_epoch();
        assert_eq!(rec_epoch, 1);
        assert!(!state.devices.screen_viewer.can_send_input());

        // A stale completion from epoch 0 cannot promote recovery on Attempt or AppState.
        assert!(!attempt.present_for_epoch(2, t0 + 20, 0));
        state.mark_screen_viewer_visible_frame_presented_for_epoch(&attempt, 0);
        assert!(matches!(
            state.devices.screen_viewer.phase,
            ScreenViewerPhase::Reconnecting { .. }
        ));
        assert!(!state.devices.screen_viewer.can_send_input());

        // A fresh completion from epoch 1 promotes recovery back to Live and unlocks input.
        assert!(attempt.present_for_epoch(3, t0 + 30, rec_epoch));
        state.mark_screen_viewer_visible_frame_presented_for_epoch(&attempt, rec_epoch);
        assert_eq!(state.devices.screen_viewer.phase, ScreenViewerPhase::Live);
        assert!(!state.devices.screen_viewer.connecting);
        assert!(state.devices.screen_viewer.can_send_input());
    }
}

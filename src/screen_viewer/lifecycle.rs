//! Explicit typed 5-state screen viewer lifecycle and one-click reconnect target (`F-20`).
//!
//! Keeps [`ScreenViewerPhase`], `status_label`, input gating, and reconnect-target preservation
//! synchronized across startup, live presentation, bounded recovery, and terminal teardown.

use rune::NativeSurface;

use super::ScreenViewerState;

/// Explicit typed lifecycle phase for the embedded zero-copy screen viewer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ScreenViewerPhase {
    #[default]
    Idle,
    Connecting,
    AwaitingCapture,
    Live,
    #[cfg_attr(not(test), allow(dead_code))]
    Reconnecting {
        attempt: u32,
        max_attempts: u32,
        reason: Option<String>,
        next_retry_ms: Option<u64>,
    },
    Terminal {
        reason: String,
    },
}

impl ScreenViewerPhase {
    /// Crisp status pill label synchronized with this lifecycle phase.
    #[must_use]
    pub(crate) fn status_label(&self) -> String {
        match self {
            Self::Idle => "Idle".into(),
            Self::Connecting => "Connecting".into(),
            Self::AwaitingCapture => "Awaiting capture".into(),
            Self::Live => "Live".into(),
            Self::Reconnecting {
                attempt,
                max_attempts,
                ..
            } => {
                if *max_attempts > 0 {
                    format!("Reconnecting ({attempt}/{max_attempts})")
                } else {
                    "Reconnecting".into()
                }
            }
            Self::Terminal { .. } => "Disconnected".into(),
        }
    }
}

/// Saved peer and mode target for one-click Reconnect after a drop or startup failure.
///
/// Intentionally omits `session_id`, `ViewerSessionGrant`, and `session_binding_token` so
/// reconnecting always performs fresh `swd` signalling and fresh host authorisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReconnectTarget {
    pub(crate) peer_daemon: String,
    pub(crate) peer_label: String,
    pub(crate) source_mode: String,
    pub(crate) allow_input: bool,
}

impl ScreenViewerState {
    /// Effective viewer lifecycle phase.
    ///
    /// Live attempts and explicit transitions always report `self.phase`. Attempt-less headless
    /// preview fixtures constructed via `ScreenViewerState { active: true, ..Default::default() }`
    /// resolve to `Live`, `AwaitingCapture`, or `Connecting` from their fixture flags so preview
    /// scenes preserve consistent colours and input gating.
    #[must_use]
    pub(crate) fn effective_phase(&self) -> ScreenViewerPhase {
        if !matches!(self.phase, ScreenViewerPhase::Idle) || self.attempt.is_some() {
            return self.phase.clone();
        }
        if self.active && !self.connecting && self.frames_rendered > 0 {
            ScreenViewerPhase::Live
        } else if self.active || self.connecting {
            if matches!(
                self.status_label.as_str(),
                "Awaiting capture" | "Waiting for video" | "Video decoded" | "Waiting for GPU"
            ) {
                ScreenViewerPhase::AwaitingCapture
            } else {
                ScreenViewerPhase::Connecting
            }
        } else {
            ScreenViewerPhase::Idle
        }
    }

    /// Disconnect or startup failure message to display on the terminal card, if any.
    #[must_use]
    pub(crate) fn terminal_error(&self) -> Option<&str> {
        match &self.phase {
            ScreenViewerPhase::Terminal { reason } => Some(reason.as_str()),
            _ => self.error.as_deref(),
        }
    }

    /// Advances an active viewer into [`ScreenViewerPhase::AwaitingCapture`] once the peer
    /// connects (or frames decode/submit) while still waiting for the first visible GPU frame.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn mark_awaiting_capture(&mut self, waiting_hint: Option<String>) {
        self.active = true;
        self.connecting = true;
        self.phase = ScreenViewerPhase::AwaitingCapture;
        self.status_label = self.phase.status_label();
        if let Some(hint) = waiting_hint
            && (self.waiting_hint.is_none() || hint != "Waiting for video")
        {
            self.waiting_hint = Some(hint);
        }
    }

    /// Transitions the viewer cleanly to live visible presentation, clearing any stale startup
    /// waiting hints or error notices once a real compositor frame has rendered. Returns any
    /// previously recorded viewer error so the caller can clear a matching app-level error banner.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn mark_visible_frame_presented(&mut self) -> Option<String> {
        self.active = true;
        self.connecting = false;
        self.phase = ScreenViewerPhase::Live;
        self.status_label = self.phase.status_label();
        self.frames_rendered = self.frames_rendered.max(1);
        self.waiting_hint = None;
        if self
            .displayed_decode_error
            .as_ref()
            .is_some_and(|(_, msg)| self.error.as_deref() == Some(msg.as_str()))
        {
            None
        } else {
            self.error.take()
        }
    }

    /// Enters bounded [`ScreenViewerPhase::Reconnecting`] recovery while keeping the viewer card
    /// mounted. Immediately flushes held remote input and cursor prediction so input stays locked.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn mark_reconnecting(
        &mut self,
        attempt: u32,
        max_attempts: u32,
        reason: Option<String>,
        next_retry_ms: Option<u64>,
    ) {
        let entering = !matches!(self.phase, ScreenViewerPhase::Reconnecting { .. });
        let _ = self.exit_capture_forced(super::capture::ForcedCaptureExit::Disconnect, None);
        if entering && let Some(attempt) = &self.attempt {
            let _epoch = attempt.begin_recovery();
        }
        self.active = true;
        self.connecting = true;
        self.phase = ScreenViewerPhase::Reconnecting {
            attempt,
            max_attempts,
            reason,
            next_retry_ms,
        };
        self.status_label = self.phase.status_label();
    }

    /// Resets live viewer telemetry while retiring the previous GPU [`NativeSurface`].
    ///
    /// Passing `Some(reason)` enters [`ScreenViewerPhase::Terminal`] and preserves
    /// `last_reconnect_target` for one-click Reconnect. Passing `None` represents an intentional
    /// Stop Viewing, Cancel, or Lockdown and returns cleanly to [`ScreenViewerPhase::Idle`].
    pub(crate) fn reset(&mut self, error: Option<String>) {
        match error {
            Some(reason) => self.reset_preserving_reconnect(reason),
            None => self.reset_base(ScreenViewerPhase::Idle, None, None),
        }
    }

    /// Tears down the viewer on disconnect/failure, preserving only peer/mode/input preferences
    /// (never `session_id` or grants) in `last_reconnect_target` for one-click Reconnect.
    pub(crate) fn reset_preserving_reconnect(&mut self, reason: String) {
        let target = self
            .peer_daemon
            .clone()
            .map(|peer_daemon| ReconnectTarget {
                peer_daemon,
                peer_label: self.peer_label.clone(),
                source_mode: self.source_mode.clone(),
                allow_input: self.allow_input,
            })
            .or_else(|| self.last_reconnect_target.clone());
        self.reset_base(
            ScreenViewerPhase::Terminal {
                reason: reason.clone(),
            },
            Some(reason),
            target,
        );
    }

    /// Dismisses the terminal error card when no active viewer replaced it, returning to `Idle`.
    pub(crate) fn dismiss_terminal_error(&mut self, expected_reason: &str) {
        if !self.active && !self.connecting && self.terminal_error() == Some(expected_reason) {
            self.error = None;
            self.last_reconnect_target = None;
            self.last_attempt = None;
            self.phase = ScreenViewerPhase::Idle;
            self.status_label = self.phase.status_label();
        }
    }

    /// Dismisses the completed/stopped last-attempt card only if `expected` is still current.
    pub(crate) fn dismiss_last_attempt(
        &mut self,
        expected: &std::sync::Arc<super::attempt::Attempt>,
    ) {
        if !self.active
            && !self.connecting
            && self
                .last_attempt
                .as_ref()
                .is_some_and(|cur| std::sync::Arc::ptr_eq(cur, expected))
        {
            self.last_attempt = None;
        }
    }

    fn reset_base(
        &mut self,
        phase: ScreenViewerPhase,
        error: Option<String>,
        last_reconnect_target: Option<ReconnectTarget>,
    ) {
        let _ = self.exit_capture_forced(super::capture::ForcedCaptureExit::Disconnect, None);
        self.capture.shutdown_tap();
        if let Some(prev) = &self.attempt {
            prev.clear_cursor_reconcile();
        }
        // Keep the attempt just retired by this reset, or preserve an existing terminal attempt
        // only while staying in Terminal. An attempt-less Idle reset (such as lockdown) clears it.
        let last_attempt = self.attempt.clone().or_else(|| {
            matches!(phase, ScreenViewerPhase::Terminal { .. })
                .then(|| self.last_attempt.clone())
                .flatten()
        });
        #[cfg(feature = "plugged-in-live")]
        self.input_sink.detach_live();
        self.file_drop.reset_and_detach();
        let surface = self.surface.as_ref().map(|_| NativeSurface::new());
        let viewport_size = self.viewport_size;
        let waterfall_visible = self.waterfall.visible;
        let window_is_focused = self.capture.window_is_focused;
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        let mac_tap = self.capture.mac_tap.clone();
        let status_label = phase.status_label();
        *self = Self {
            last_attempt,
            surface,
            phase,
            status_label,
            error,
            last_reconnect_target,
            viewport_size,
            ..Self::default()
        };
        self.waterfall.visible = waterfall_visible;
        self.capture.window_is_focused = window_is_focused;
        #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
        {
            self.capture.mac_tap = mac_tap;
        }
    }
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::{CursorOwner, CursorShape, InputKind};

    use super::*;

    #[test]
    fn five_state_lifecycle_transitions_and_status_labels_stay_synchronized() {
        let mut sv = ScreenViewerState::default();
        assert_eq!(sv.phase, ScreenViewerPhase::Idle);
        assert_eq!(sv.status_label, "Idle");
        assert!(!sv.can_send_input());

        // 1. Connecting
        let attempt = sv.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        sv.session_id = Some("sess-secret-123".into());
        sv.width = 1920;
        sv.height = 1080;
        assert_eq!(sv.phase, ScreenViewerPhase::Connecting);
        assert_eq!(sv.status_label, "Connecting");
        assert!(sv.active && sv.connecting);
        assert_eq!(sv.last_reconnect_target, None);
        assert!(!sv.can_send_input());

        // 2. AwaitingCapture
        sv.mark_awaiting_capture(Some("Waiting for video".into()));
        assert_eq!(sv.phase, ScreenViewerPhase::AwaitingCapture);
        assert_eq!(sv.status_label, "Awaiting capture");
        assert_eq!(sv.waiting_hint.as_deref(), Some("Waiting for video"));
        assert!(sv.active && sv.connecting);
        assert!(!sv.can_send_input());

        // 3. Live (requires real compositor presentation)
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 10));
        let cleared = sv.mark_visible_frame_presented();
        assert_eq!(cleared, None);
        assert_eq!(sv.phase, ScreenViewerPhase::Live);
        assert_eq!(sv.status_label, "Live");
        assert!(sv.active && !sv.connecting);
        assert_eq!(sv.waiting_hint, None);
        assert!(sv.can_send_input());

        // 4. Reconnecting (locks input, flushes ReleaseAll + cursor prediction, stays mounted)
        sv.cursor_visible = true;
        sv.cursor_owner = CursorOwner::PicrOverlay;
        sv.cursor_shape = CursorShape::Arrow;
        sv.cursor_x = 0.2;
        sv.cursor_y = 0.3;
        let _mounted = sv.set_viewport_size([800.0, 450.0]);
        sv.predict_pointer(0.8, 0.7, now_us + 50);
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.8, 0.7));
        assert_eq!(sv.input_sink.release_all_count(), 0);

        sv.mark_reconnecting(2, 5, Some("QUIC path lost".into()), Some(1500));
        assert_eq!(
            sv.phase,
            ScreenViewerPhase::Reconnecting {
                attempt: 2,
                max_attempts: 5,
                reason: Some("QUIC path lost".into()),
                next_retry_ms: Some(1500),
            }
        );
        assert_eq!(sv.status_label, "Reconnecting (2/5)");
        assert!(sv.active && sv.connecting);
        assert_eq!(sv.input_sink.release_all_count(), 1);
        assert_eq!(
            (sv.cursor_x, sv.cursor_y),
            (0.2, 0.3),
            "mark_reconnecting must finish cursor prediction back to host anchor"
        );
        assert!(!sv.can_send_input());
        assert!(!sv.send_input(InputKind::MouseButton, 0, 1, 0));

        // Unbounded/zero max_attempts formats cleanly without `(a/0)`.
        sv.mark_reconnecting(1, 0, None, None);
        assert_eq!(sv.status_label, "Reconnecting");
        assert!(!sv.can_send_input());

        // 5. Terminal (preserves ReconnectTarget without session_id or grant)
        sv.reset(Some("Disconnected from remote screen host".into()));
        assert_eq!(
            sv.phase,
            ScreenViewerPhase::Terminal {
                reason: "Disconnected from remote screen host".into(),
            }
        );
        assert_eq!(sv.status_label, "Disconnected");
        assert!(!sv.active && !sv.connecting);
        assert_eq!(sv.session_id, None);
        assert_eq!(
            sv.error.as_deref(),
            Some("Disconnected from remote screen host")
        );
        assert_eq!(
            sv.last_reconnect_target,
            Some(ReconnectTarget {
                peer_daemon: "01MAYBEPEER0000000000000000".into(),
                peer_label: "maybe".into(),
                source_mode: "display".into(),
                allow_input: true,
            })
        );
        assert!(!sv.can_send_input());

        // Intentional Idle reset clears last_reconnect_target and error.
        sv.reset(None);
        assert_eq!(sv.phase, ScreenViewerPhase::Idle);
        assert_eq!(sv.status_label, "Idle");
        assert_eq!(sv.error, None);
        assert_eq!(sv.last_reconnect_target, None);
        assert!(!sv.can_send_input());
    }

    #[test]
    fn can_send_input_is_strictly_false_outside_live_and_gated_by_live_invariants() {
        let mut sv = ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 10));
        sv.width = 1920;
        sv.height = 1080;
        sv.frames_rendered = 10;
        sv.connecting = false;

        for blocked_phase in [
            ScreenViewerPhase::Idle,
            ScreenViewerPhase::Connecting,
            ScreenViewerPhase::AwaitingCapture,
            ScreenViewerPhase::Reconnecting {
                attempt: 1,
                max_attempts: 3,
                reason: None,
                next_retry_ms: Some(500),
            },
            ScreenViewerPhase::Terminal {
                reason: "dropped".into(),
            },
        ] {
            sv.phase = blocked_phase.clone();
            assert!(
                !sv.can_send_input(),
                "can_send_input must be false in {blocked_phase:?}"
            );
        }

        // Only Live with valid dims + allow_input + !input_paused allows input.
        sv.phase = ScreenViewerPhase::Live;
        assert!(sv.can_send_input());

        sv.input_paused = true;
        assert!(!sv.can_send_input());
        sv.input_paused = false;

        sv.allow_input = false;
        assert!(!sv.can_send_input());
        sv.allow_input = true;

        sv.width = 0;
        assert!(!sv.can_send_input());
        sv.width = 1920;
        assert!(sv.can_send_input());
    }

    #[test]
    fn reset_none_clears_reconnect_target_and_dismiss_returns_to_idle() {
        let mut sv = ScreenViewerState::default();
        let _attempt =
            sv.begin_connecting("peer-1".into(), "studio".into(), "virtual".into(), false);
        sv.session_id = Some("sid-should-not-persist".into());
        sv.reset(None);
        assert_eq!(sv.phase, ScreenViewerPhase::Idle);
        assert_eq!(sv.error, None);
        assert_eq!(sv.last_reconnect_target, None);
        assert_eq!(sv.session_id, None);

        let _attempt2 =
            sv.begin_connecting("peer-1".into(), "studio".into(), "virtual".into(), false);
        sv.session_id = Some("sid-2".into());
        sv.reset(Some("Timed out waiting for capture".into()));
        assert_eq!(sv.session_id, None);
        assert!(sv.last_reconnect_target.is_some());
        assert_eq!(sv.terminal_error(), Some("Timed out waiting for capture"));

        // Wrong expected reason does not dismiss a newer error.
        sv.dismiss_terminal_error("some other error");
        assert!(sv.last_reconnect_target.is_some());

        sv.dismiss_terminal_error("Timed out waiting for capture");
        assert_eq!(sv.phase, ScreenViewerPhase::Idle);
        assert_eq!(sv.status_label, "Idle");
        assert_eq!(sv.error, None);
        assert_eq!(sv.last_reconnect_target, None);
    }
}

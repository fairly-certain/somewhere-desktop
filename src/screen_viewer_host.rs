//! `ScreenShareHost` Rune UI + zero-copy `RuneVideoBridge` adapter for `Somewhere.app`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_swap::ArcSwapOption;
use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_media::{VideoFrame, now_monotonic_us};
use plugged_in_session::{
    CursorUpdate, FramePresentation, PinnedViewerHandle, ScreenShareHost, SessionFlightRecorder,
    SessionStats, SessionTransportKind,
};
use rune::{AppHandle, NativeSurface};

use crate::link_hud::LinkRoute;
use crate::state::AppState;

#[path = "screen_viewer/host_stats.rs"]
mod host_stats;
#[cfg(test)]
use crate::screen_viewer::ScreenViewerPhase;
#[cfg(test)]
use host_stats::stats_indicate_media_progress;
#[cfg(test)]
use plugged_in_session::SessionLinkStatus;

/// Latest-wins slot with an edge-triggered scheduled flag for coalescing UI wakes.
///
/// `store` replaces the pending value and returns `true` only on the false→true scheduled
/// edge so the producer schedules a single UI update. `take` extracts the latest value and
/// clears the scheduled flag atomically under the slot lock, so a concurrent `store` either
/// lands before `take` (and is returned by it) or observes the cleared flag and schedules a
/// fresh wake. No update can be lost between `take` and `store`.
pub(crate) struct CoalescedSlot<T> {
    state: Mutex<CoalescedSlotState<T>>,
}

struct CoalescedSlotState<T> {
    value: Option<T>,
    scheduled: bool,
}

impl<T> CoalescedSlot<T> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(CoalescedSlotState {
                value: None,
                scheduled: false,
            }),
        }
    }

    /// Stores `value` as the latest pending item, returning `true` only when a UI wake must
    /// be scheduled for it.
    fn store(&self, value: T) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.value = Some(value);
        if state.scheduled {
            false
        } else {
            state.scheduled = true;
            true
        }
    }

    /// Takes the latest pending item and clears the scheduled flag atomically under the lock.
    fn take(&self) -> Option<T> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.scheduled = false;
        state.value.take()
    }

    /// Clones the latest pending value and clears the scheduled flag while retaining the value
    /// for idempotent reconciliations.
    fn load(&self) -> Option<T>
    where
        T: Clone,
    {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.scheduled = false;
        state.value.clone()
    }

    /// Clears the pending value, returning `true` only when a new UI wake must be scheduled.
    fn clear(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.value.take().is_none() {
            return false;
        }
        if state.scheduled {
            false
        } else {
            state.scheduled = true;
            true
        }
    }

    #[cfg(test)]
    fn is_scheduled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .scheduled
    }
}

pub(super) struct SomewhereScreenHost {
    /// Session flight recorder fed one 10 Hz waterfall snapshot per stats tick.
    pub(super) recorder: Arc<SessionFlightRecorder>,
    /// Persistent rolling JSONL screen + sound telemetry logger.
    pub(super) media_log: Arc<crate::screen_viewer::session_log::ViewerMediaLogger>,
    /// Fail-open coordinator suspending `io-fabric` desk audio for this peer while screen-share
    /// computer sound is active.
    pub(super) audio_coex: Arc<plugged_in_desktop_io_fabric::ScreenShareAudioCoordinator>,
    /// The viewer handle, set right after spawn, read lock-free on 120 Hz GPU presentation
    /// confirmations and stats ticks.
    pub(super) viewer: Arc<ArcSwapOption<PinnedViewerHandle>>,
    pub(super) surface: NativeSurface,
    pub(super) bridge: Mutex<RuneVideoBridge>,
    pub(super) app: AppHandle<AppState>,
    /// Set synchronously before local `PinnedViewerHandle::shutdown` so intentional teardown never
    /// fires a trailing duplicate `DeviceScreenStop` from `on_peer_disconnected`.
    pub(super) intentional_shutdown: Arc<AtomicBool>,
    /// Latest-wins cursor slot with coalescing flag so 120 Hz `PICR` updates never flood Rune UI.
    pub(super) pending_cursor: Arc<CoalescedSlot<CursorUpdate>>,
    pub(super) attempt: Arc<crate::screen_viewer::attempt::Attempt>,
    /// Latest control RTT (ms) as `f64::to_bits` (`f64::NAN` before first sample), coalesced into
    /// `on_stats` ticks instead of triggering unsynchronized UI rebuilds.
    pub(super) latest_rtt_bits: AtomicU64,
    /// Submit-to-GPU-completion duration (µs) of the last validated presented frame (`0` before first).
    pub(super) last_present_us: AtomicU64,
    /// Latest desired `(seq, message)` decode-error banner, updated under `attempt.receiver()` and
    /// reconciled idempotently onto `ScreenViewerState` on the UI thread.
    pub(super) desired_decode_error: Arc<CoalescedSlot<(u64, String)>>,
}

fn reconcile_decode_error_banner(
    state: &mut AppState,
    owner: &Arc<crate::screen_viewer::attempt::Attempt>,
    desired: &CoalescedSlot<(u64, String)>,
) -> bool {
    let latest = desired.load();
    let sv = &mut state.devices.screen_viewer;
    if !sv.owns(owner) {
        return false;
    }
    match latest {
        Some((seq, msg)) => {
            if sv
                .displayed_decode_error
                .as_ref()
                .is_some_and(|(cur_seq, _)| *cur_seq == seq)
            {
                return false;
            }
            let changed = sv.error.as_deref() != Some(msg.as_str());
            sv.displayed_decode_error = Some((seq, msg.clone()));
            sv.error = Some(msg);
            changed
        }
        None => {
            let Some((_, prev)) = sv.displayed_decode_error.take() else {
                return false;
            };
            state.clear_matching_screen_viewer_error(owner, &prev)
        }
    }
}

impl SomewhereScreenHost {
    fn latest_rtt_ms(&self) -> Option<f64> {
        let rtt = f64::from_bits(self.latest_rtt_bits.load(Ordering::Acquire));
        rtt.is_finite().then_some(rtt)
    }

    fn reconcile_idle_cursor_if_due(&self, now_us: u64) {
        if self.intentional_shutdown.load(Ordering::Acquire)
            || self.attempt.cancelled()
            || !self.attempt.claim_due_cursor_reconcile(now_us)
        {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update_if(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            sv.owns(&owner) && sv.reconcile_idle_pointer(now_monotonic_us())
        });
    }

    pub(super) fn confirm_presented(&self, frame_id: u32, drawn: Instant, completed: Instant) {
        let _ = self.record_render(frame_id, |frames| {
            frames.complete_with_epoch(frame_id, drawn, completed)
        });
    }

    fn take_cleared_decode_error_locked(
        &self,
        receiver: &mut crate::screen_viewer::receiver::Receiver,
        presented: crate::screen_viewer::presentation::PresentedFrame,
    ) -> bool {
        let current_epoch = self.attempt.current_recovery_epoch();
        if presented.epoch != current_epoch {
            return false;
        }
        let Some(notice) = receiver.decode_error_notice.as_ref() else {
            return false;
        };
        let clears = presented.epoch > notice.epoch
            || (presented.epoch == notice.epoch && presented.seq > notice.after_seq);
        if !clears {
            return false;
        }
        receiver.decode_error_notice = None;
        self.desired_decode_error.clear()
    }

    fn finish_presented_locked(
        &self,
        frame_id: u32,
        presented: crate::screen_viewer::presentation::PresentedFrame,
    ) -> (u64, u64, bool) {
        let current_epoch = self.attempt.current_recovery_epoch();
        let valid_epoch = presented.epoch == current_epoch;
        let promoted = self
            .attempt
            .present_for_epoch(frame_id, presented.at_us, presented.epoch);
        let was_occluded = valid_epoch && self.attempt.set_occluded(false);
        if valid_epoch && self.attempt.has_submitted() {
            self.last_present_us
                .store(presented.present_us, Ordering::Relaxed);
        }
        (presented.at_us, presented.epoch, promoted || was_occluded)
    }

    fn notify_render_outcome(
        &self,
        frame_id: u32,
        outcome: Option<(u64, u64, bool)>,
        cleared_decode_error: bool,
    ) -> Option<u64> {
        if cleared_decode_error {
            let owner = Arc::clone(&self.attempt);
            let desired = Arc::clone(&self.desired_decode_error);
            self.app
                .update_if(move |s, _tx| reconcile_decode_error_banner(s, &owner, &desired));
        }
        let (at_us, frame_epoch, notify_visible) = outcome?;
        self.reconcile_idle_cursor_if_due(at_us);
        if let Some(viewer) = self.viewer.load().as_deref() {
            viewer.frame_presented(frame_id, at_us);
        }
        if notify_visible {
            let owner = Arc::clone(&self.attempt);
            self.app.update(move |s, _tx| {
                s.mark_screen_viewer_visible_frame_presented_for_epoch(&owner, frame_epoch);
            });
        }
        Some(at_us)
    }

    fn clear_matching_push_error(&self, cleared_push_error: Option<String>) {
        if let Some(expected) = cleared_push_error {
            let owner = Arc::clone(&self.attempt);
            self.app
                .update_if(move |s, _tx| s.clear_matching_screen_viewer_error(&owner, &expected));
        }
    }

    fn record_render(
        &self,
        frame_id: u32,
        update: impl FnOnce(
            &mut crate::screen_viewer::presentation::Presentations,
        ) -> Option<crate::screen_viewer::presentation::PresentedFrame>,
    ) -> Option<u64> {
        let (outcome, cleared_decode_error) = {
            let mut receiver = self.attempt.receiver();
            if self.intentional_shutdown.load(Ordering::Acquire) || self.attempt.cancelled() {
                return None;
            }
            let presented = update(&mut receiver.frames)?;
            let cleared_decode_error =
                self.take_cleared_decode_error_locked(&mut receiver, presented);
            let outcome = self.finish_presented_locked(frame_id, presented);
            (Some(outcome), cleared_decode_error)
        };
        self.notify_render_outcome(frame_id, outcome, cleared_decode_error)
    }
}

impl ScreenShareHost for SomewhereScreenHost {
    fn on_video_frame(&self, frame: &VideoFrame, is_warmup: bool) -> FramePresentation {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return FramePresentation::default();
        }
        let video = !is_warmup && frame.frame_id != 0;
        if video && self.attempt.decoded() {
            let owner = Arc::clone(&self.attempt);
            self.app.update(move |s, _tx| {
                let sv = &mut s.devices.screen_viewer;
                if sv.owns(&owner) && sv.frames_rendered == 0 && !owner.has_submitted() {
                    sv.mark_awaiting_capture(Some("Video decoded".into()));
                }
            });
        }
        let push_start = video.then(|| {
            let start_us = now_monotonic_us();
            let frame_epoch = self.attempt.current_recovery_epoch();
            #[expect(
                clippy::disallowed_methods,
                reason = "compare with Rune FrameTiming::submitted_at"
            )]
            let submitted_at = Instant::now();
            (submitted_at, start_us, frame_epoch)
        });
        // Register before acquiring `bridge` or waking Rune so early completions match without
        // nesting `attempt.receiver()` inside `bridge.lock()`.
        if let Some((submitted_at, start_us, frame_epoch)) = push_start {
            self.attempt.receiver().frames.begin_with_epoch(
                frame.frame_id,
                submitted_at,
                start_us,
                frame_epoch,
            );
        }
        let mut bridge = self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            drop(bridge);
            if video {
                self.attempt.receiver().frames.failed(frame.frame_id);
            }
            return FramePresentation::default();
        }
        let push_result = bridge.push_frame(&self.surface, frame);
        drop(bridge);
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            if video && push_result.is_err() {
                self.attempt.receiver().frames.failed(frame.frame_id);
            }
            return FramePresentation::default();
        }
        match push_result {
            Ok(res) => {
                if let Some((_, start_us, _)) = push_start {
                    let first = self.attempt.submitted(start_us);
                    let (outcome, cleared_push_error, cleared_decode_error) = {
                        let mut receiver = self.attempt.receiver();
                        let presented = receiver.frames.accepted_with_epoch(frame.frame_id);
                        let cleared_push_error = receiver.push_errors.record_success();
                        let cleared_decode_error = presented.is_some_and(|pres| {
                            self.take_cleared_decode_error_locked(&mut receiver, pres)
                        });
                        let outcome = presented
                            .map(|pres| self.finish_presented_locked(frame.frame_id, pres));
                        (outcome, cleared_push_error, cleared_decode_error)
                    };
                    self.clear_matching_push_error(cleared_push_error);
                    let _ =
                        self.notify_render_outcome(frame.frame_id, outcome, cleared_decode_error);
                    if first {
                        let owner = Arc::clone(&self.attempt);
                        let w = frame.width;
                        let h = frame.height;
                        self.app.update(move |s, _tx| {
                            let sv = &mut s.devices.screen_viewer;
                            if sv.owns(&owner) {
                                if w > 0 && h > 0 {
                                    sv.width = w;
                                    sv.height = h;
                                    let _moved = sv.sync_cursor_offset();
                                }
                                if sv.frames_rendered == 0 {
                                    sv.mark_awaiting_capture(Some("Waiting for GPU".into()));
                                }
                            }
                        });
                    }
                } else {
                    let cleared_push_error = self.attempt.receiver().push_errors.record_success();
                    self.clear_matching_push_error(cleared_push_error);
                }
                // The decoder treats false as a dropped push. Only the Rune callback
                // counts towards the viewer's displayed frames and input gate.
                FramePresentation {
                    presented: true,
                    zero_copy: res.used_zero_copy,
                    used_nv12_renderer: res.used_nv12_renderer,
                    gpu_ms: res
                        .gpu_timing
                        .map_or(0.0, |gt| gt.gpu_done_us as f64 / 1000.0),
                }
            }
            Err(e) => {
                let err_text = e.to_string();
                let notice = {
                    let mut receiver = self.attempt.receiver();
                    if video {
                        receiver.frames.failed(frame.frame_id);
                    }
                    let now = push_start.map_or_else(
                        || {
                            #[expect(
                                clippy::disallowed_methods,
                                reason = "throttle push error notices on monotonic clock"
                            )]
                            Instant::now()
                        },
                        |(submitted_at, _, _)| submitted_at,
                    );
                    receiver.push_errors.record_error(&err_text, now)
                };
                if let Some(msg) = notice {
                    eprintln!("[somewhere-desktop] {msg}");
                    let emitted_before_present = !self.attempt.has_presented();
                    let owner = Arc::clone(&self.attempt);
                    self.app.update_if(move |s, _tx| {
                        let sv = &mut s.devices.screen_viewer;
                        if !sv.owns(&owner)
                            || (emitted_before_present
                                && (owner.has_presented() || sv.first_visible_frame_presented()))
                            || sv.error.as_deref() == Some(msg.as_str())
                        {
                            return false;
                        }
                        sv.error = Some(msg);
                        true
                    });
                }
                FramePresentation::default()
            }
        }
    }

    fn presented_frame_count(&self) -> Option<u64> {
        Some(self.attempt.receiver().frames.completed)
    }

    fn on_transport_discovered(&self, kind: SessionTransportKind, _label: String) {
        let transport_label = match kind {
            SessionTransportKind::DirectLan => "Direct LAN",
            SessionTransportKind::TailscaleDirect => "Tailscale",
            SessionTransportKind::DerpRelay => "Tailscale DERP",
        };
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.owns(&owner) {
                s.devices.screen_viewer.transport_label = transport_label.to_owned();
                s.devices.screen_viewer.route = LinkRoute::from_transport_label(transport_label);
            }
        });
    }

    fn on_peer_connected(&self, _peer_addr: SocketAddr) {
        self.attempt.connected();
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            let owned = {
                let sv = &mut s.devices.screen_viewer;
                if sv.owns(&owner) {
                    sv.active = true;
                    if sv.frames_rendered == 0 && !sv.first_visible_frame_presented() {
                        sv.mark_awaiting_capture(
                            owner
                                .first_frame()
                                .decoded_us
                                .is_none()
                                .then(|| "Waiting for video".into()),
                        );
                    }
                    true
                } else {
                    false
                }
            };
            if owned {
                s.clear_screen_viewer_error(&owner);
            }
        });
    }

    fn on_peer_disconnected(&self, _listen_addr: SocketAddr) {
        self.audio_coex.stop();
        if self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        let waiting = self.attempt.waiting_message();
        self.app.update(move |s, tx| {
            if s.devices.screen_viewer.owns(&owner) {
                let reason = s.devices.screen_viewer.error.clone().unwrap_or_else(|| {
                    if s.devices.screen_viewer.frames_rendered == 0 {
                        format!(
                            "{} disconnected. {waiting}",
                            s.devices.screen_viewer.peer_label
                        )
                    } else {
                        "Disconnected from remote screen host".into()
                    }
                });
                let _flushed = s.flush_screen_viewer_input();
                tx.set_pointer_mode(rune::PointerMode::FREE);
                s.devices.screen_busy = false;
                s.devices.screen_viewer.reset(Some(reason.clone()));
                s.sync_screen_window_transparency(tx);
                s.set_error(reason);
                if let Some(worker) = &s.backend {
                    // Both the button and this callback claim the same active
                    // attempt. A stale disconnect must never fall back to a peer stop.
                    worker.send(crate::backend::BackendCommand::DeviceScreenCancel(owner));
                }
            }
        });
    }

    fn on_recovery_state(&self, status: plugged_in_session::RecoveryStatus) {
        if matches!(
            status.phase,
            plugged_in_session::RecoveryPhase::FailedTerminal
                | plugged_in_session::RecoveryPhase::Cancelled
        ) {
            self.audio_coex.stop();
        }
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, tx| {
            let sv = &mut s.devices.screen_viewer;
            if !sv.owns(&owner) {
                return;
            }
            match status.phase {
                plugged_in_session::RecoveryPhase::Reconnecting => {
                    tx.set_pointer_mode(rune::PointerMode::FREE);
                    sv.mark_reconnecting(
                        status.attempt,
                        status.max_attempts,
                        status.reason,
                        status.next_retry_ms,
                    );
                }
                plugged_in_session::RecoveryPhase::AwaitingFirstFrame => {
                    tx.set_pointer_mode(rune::PointerMode::FREE);
                    sv.mark_reconnecting(
                        status.attempt,
                        status.max_attempts,
                        status
                            .reason
                            .or_else(|| Some("Awaiting fresh video frame".into())),
                        None,
                    );
                }
                plugged_in_session::RecoveryPhase::FailedTerminal => {
                    if let Some(reason) = status.reason {
                        sv.error = Some(reason);
                    }
                }
                plugged_in_session::RecoveryPhase::Idle
                | plugged_in_session::RecoveryPhase::Recovered
                | plugged_in_session::RecoveryPhase::Cancelled => {}
            }
        });
    }

    fn on_stats(&self, stats: SessionStats) {
        self.handle_stats(stats);
    }

    fn on_drop_event(
        &self,
        stage: &'static str,
        _capture_seq: u64,
        _frame_id: Option<u32>,
        detail: &str,
    ) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let decode_notice_changed = {
            let mut receiver = self.attempt.receiver();
            if let Some(health) = receiver.health.as_mut() {
                health.record_drop(stage);
            }
            if stage == "viewer_decode_err" {
                let msg = format!("Video decode error: {detail}");
                let epoch = self.attempt.current_recovery_epoch();
                let after_seq = receiver.frames.current_seq();
                let (seq, changed) = match receiver.decode_error_notice.as_ref() {
                    Some(prev) if prev.message == msg => (prev.seq, false),
                    _ => {
                        receiver.next_decode_error_seq =
                            receiver.next_decode_error_seq.saturating_add(1);
                        (receiver.next_decode_error_seq, true)
                    }
                };
                receiver.decode_error_notice =
                    Some(crate::screen_viewer::receiver::DecodeErrorNotice {
                        seq,
                        message: msg.clone(),
                        epoch,
                        after_seq,
                    });
                if changed {
                    let scheduled = self.desired_decode_error.store((seq, msg.clone()));
                    (Some(msg), scheduled)
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            }
        };
        self.media_log
            .log_drop_event(self.attempt.id, stage, detail);
        match decode_notice_changed {
            (Some(msg), true) => {
                eprintln!("[somewhere-desktop] {msg}");
                let owner = Arc::clone(&self.attempt);
                let desired = Arc::clone(&self.desired_decode_error);
                self.app
                    .update_if(move |s, _tx| reconcile_decode_error_banner(s, &owner, &desired));
            }
            (Some(msg), false) => eprintln!("[somewhere-desktop] {msg}"),
            (None, _) => {}
        }
    }

    fn on_cursor(&self, cursor: CursorUpdate) {
        if self.pending_cursor.store(cursor) {
            let pending = Arc::clone(&self.pending_cursor);
            let owner = Arc::clone(&self.attempt);
            self.app.update_if(move |s, tx| {
                let Some(c) = pending.take() else {
                    return false;
                };
                if !s.devices.screen_viewer.owns(&owner) {
                    return false;
                }
                let now_us = now_monotonic_us();
                let cursor_rebuilt = s.devices.screen_viewer.apply_host_cursor(c, now_us);
                let lock_changed = s.evaluate_auto_pointer_lock(tx, now_us);
                cursor_rebuilt || lock_changed
            });
        }
    }

    fn on_rtt_ms(&self, rtt_ms: f64) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        if let Some(health) = self.attempt.receiver().health.as_mut() {
            health.control_rtt_ms = Some(rtt_ms);
        }
        if rtt_ms.is_finite() {
            self.latest_rtt_bits
                .store(rtt_ms.to_bits(), Ordering::Release);
        }
    }

    fn on_notice(&self, message: String) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let emitted_before_present = !self.attempt.has_presented();
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            s.apply_screen_viewer_notice_for_phase(&owner, message, emitted_before_present);
        });
    }

    fn on_input_ignored(&self) {
        self.on_notice("Another device is in control. You can take over when it stops.".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugged_in_platform::{BufferProfile, TrafficClass};
    use plugged_in_protocol::{
        CandidateAddr, CandidateKind, PinScheme, ScreenDialDirection, ScreenPermission,
        ViewerSessionGrant,
    };
    use plugged_in_session::{
        BindLegRole, PinnedViewerConfig, PinnedViewerTransport, SingleUseBindSlot,
        accept_pinned_leg, generate_session_binding_token, spawn_pinned_viewer,
    };
    use plugged_in_transport::{PathKind, QuicPeer};
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;

    #[test]
    fn coalesced_slot_coalesces_latest_value_and_rearms_on_take() {
        let slot = CoalescedSlot::new();
        assert!(slot.store(1), "first store schedules a UI wake");
        assert!(
            !slot.store(2),
            "store while scheduled coalesces without a second wake"
        );
        assert!(!slot.store(3), "latest value replaces older pending values");
        assert_eq!(slot.take(), Some(3), "take returns the latest value");
        assert!(!slot.is_scheduled(), "take clears the scheduled flag");
        assert_eq!(slot.take(), None, "empty take is a no-op");
        assert!(slot.store(4), "store after take schedules a fresh wake");
        assert_eq!(slot.take(), Some(4));
    }

    #[test]
    fn coalesced_slot_does_not_lose_store_after_take_or_clear() {
        let slot = CoalescedSlot::new();
        assert!(slot.store("a"));
        assert_eq!(slot.take(), Some("a"));
        // The scheduled flag was cleared atomically under the slot lock with `take`, so a
        // store landing immediately after take must rearm the wake rather than be lost.
        assert!(!slot.is_scheduled());
        assert!(slot.store("b"));
        assert!(slot.is_scheduled());
        assert_eq!(slot.take(), Some("b"));

        assert!(slot.store("c"));
        assert_eq!(slot.load(), Some("c"), "load retains the latest value");
        assert!(!slot.is_scheduled(), "load clears the scheduled flag");
        assert!(slot.store("d"), "store after load rearms the wake");
        assert_eq!(slot.load(), Some("d"));

        assert!(slot.clear(), "clearing a pending value schedules a wake");
        assert_eq!(slot.load(), None);
        assert!(!slot.clear(), "clearing an already-empty slot is a no-op");
        assert!(!slot.is_scheduled());
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn coalesced_slot_concurrent_take_and_store_never_drop_final_value() {
        use std::sync::Barrier;

        let slot = Arc::new(CoalescedSlot::new());
        let barrier = Arc::new(Barrier::new(2));
        let producer = {
            let slot = Arc::clone(&slot);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                for value in 0..20_000_u32 {
                    let _ = slot.store(value);
                }
                slot.store(u32::MAX)
            })
        };
        let consumer = {
            let slot = Arc::clone(&slot);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let mut last = None;
                for _ in 0..40_000 {
                    if let Some(value) = slot.take() {
                        last = Some(value);
                        if value == u32::MAX {
                            break;
                        }
                    }
                }
                last
            })
        };
        let _ = producer.join().expect("producer thread");
        let consumed_last = consumer.join().expect("consumer thread");
        // After the producer has stored the marker, the marker must either still be pending
        // or have been consumed by the consumer; no earlier value may survive it.
        let remaining = slot.take();
        assert!(
            consumed_last == Some(u32::MAX) || remaining == Some(u32::MAX),
            "final marker must be consumed or still pending (last={consumed_last:?}, remaining={remaining:?})"
        );
        assert!(remaining.is_none() || remaining == Some(u32::MAX));
    }

    #[test]
    fn dual_channel_viewer_completes_magic_bind_and_drops_cleanly_from_sync_thread() {
        struct CountingSink {
            connected: AtomicBool,
            frames: AtomicU64,
        }
        impl ScreenShareHost for CountingSink {
            fn on_video_frame(&self, _frame: &VideoFrame, _is_warmup: bool) -> FramePresentation {
                self.frames.fetch_add(1, Ordering::Release);
                FramePresentation {
                    presented: true,
                    zero_copy: false,
                    used_nv12_renderer: false,
                    gpu_ms: 0.1,
                }
            }
            fn on_peer_connected(&self, _peer_addr: SocketAddr) {
                self.connected.store(true, Ordering::Release);
            }
        }

        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            ScreenDialDirection::ViewerDialsHost,
        )
        .expect("bind dual-channel viewer transport");
        assert_ne!(
            advert.control_node_id, advert.media_node_id,
            "VO and VI viewer endpoints must use distinct ephemeral TLS pins"
        );

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-host-quic-v2")
            .enable_all()
            .build()
            .expect("host runtime");
        let (host_ctrl, host_media) = {
            let _enter = host_rt.enter();
            let ctrl = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVoice,
                BufferProfile::Input,
                advert.control_node_id,
            )
            .expect("bind host VO control");
            let media = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
                advert.media_node_id,
            )
            .expect("bind host VI media");
            (ctrl, media)
        };
        let host_ctrl_addr = host_ctrl.local_addr().expect("host ctrl addr");
        let host_media_addr = host_media.local_addr().expect("host media addr");
        let host_ctrl_id = host_ctrl.node_id();
        let host_media_id = host_media.node_id();
        let token = generate_session_binding_token().expect("generate token");
        let slot = Arc::new(SingleUseBindSlot::new("screen-live-v2", &token).expect("bind slot"));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

        #[expect(
            clippy::disallowed_methods,
            reason = "loopback host joined by this test"
        )]
        let host_task = host_rt.handle().spawn(async move {
            let accepted = tokio::try_join!(
                accept_pinned_leg(
                    &host_ctrl,
                    BindLegRole::Control,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
                accept_pinned_leg(
                    &host_media,
                    BindLegRole::Media,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
            );
            if let Ok((ctrl_sess, media_sess)) = accepted {
                drop(stop_rx.await);
                ctrl_sess.close();
                media_sess.close();
            }
            host_ctrl.close();
            host_media.close();
        });

        let grant = ViewerSessionGrant {
            session_id: "screen-live-v2".into(),
            host_label: "loopback-host".into(),
            host_node_id: host_ctrl_id.to_hex(),
            host_media_node_id: Some(host_media_id.to_hex()),
            pin_scheme: PinScheme::SpkiDerSha256V2,
            direction: ScreenDialDirection::ViewerDialsHost,
            permissions: ScreenPermission::ViewOnly,
            control_candidates: vec![CandidateAddr {
                addr: host_ctrl_addr,
                kind: CandidateKind::DirectLan,
            }],
            media_candidates: vec![CandidateAddr {
                addr: host_media_addr,
                kind: CandidateKind::DirectLan,
            }],
            session_binding_token: token,
            expires_at_unix_s: 0,
            ..ViewerSessionGrant::default()
        };
        let cfg = PinnedViewerConfig::from_grant(&grant, transport).expect("config from grant");

        let sink = Arc::new(CountingSink {
            connected: AtomicBool::new(false),
            frames: AtomicU64::new(0),
        });
        let handle = spawn_pinned_viewer(cfg, Arc::clone(&sink) as Arc<dyn ScreenShareHost>);

        let mut connected = false;
        for _ in 0..100 {
            if sink.connected.load(Ordering::Acquire) {
                connected = true;
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "bounded wait for the real loopback handshake"
            )]
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            connected,
            "dual-channel VO+VI PinnedViewerTransport must complete mutual TLS + MAGIC_BIND handshake"
        );

        drop(handle);
        drop(stop_tx);
        drop(host_rt.block_on(host_task));
        drop(host_rt);
    }

    #[test]
    fn on_notice_keeps_connecting_true_while_zero_frames_received() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        assert!(state.devices.screen_viewer.connecting);
        assert_eq!(state.devices.screen_viewer.frames_rendered, 0);

        state.apply_screen_viewer_notice(
            &attempt,
            "Direct LAN probe timed out; falling back to relay".into(),
        );
        assert!(
            state.devices.screen_viewer.connecting,
            "0-frame session must stay connecting after diagnostic notice"
        );
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Direct LAN probe timed out; falling back to relay")
        );

        state.apply_screen_viewer_notice(&attempt, "Rebinding media socket".into());
        assert!(
            state.devices.screen_viewer.connecting,
            "0-frame session must stay connecting after informational notice"
        );

        // Terminal disconnect resets the viewer cleanly and preserves the reconnect target.
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected from remote screen host".into()));
        assert!(!state.devices.screen_viewer.connecting);
        assert!(!state.devices.screen_viewer.active);
        assert_eq!(
            state.devices.screen_viewer.phase,
            ScreenViewerPhase::Terminal {
                reason: "Disconnected from remote screen host".into(),
            }
        );
        assert!(state.devices.screen_viewer.last_reconnect_target.is_some());
    }

    fn test_screen_host(
        attempt: Arc<crate::screen_viewer::attempt::Attempt>,
    ) -> SomewhereScreenHost {
        let app = rune::App::new(rune::AppSpec::new(
            "test-host",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        SomewhereScreenHost {
            recorder: Arc::new(SessionFlightRecorder::new(
                "viewer",
                Arc::clone(plugged_in_session::StressController::global()),
            )),
            media_log: Arc::new(crate::screen_viewer::session_log::ViewerMediaLogger::disabled()),
            audio_coex: Arc::new(
                plugged_in_desktop_io_fabric::ScreenShareAudioCoordinator::with_socket_path(
                    std::path::PathBuf::new(),
                    "test-screen-share",
                    None,
                    None,
                    Vec::new(),
                ),
            ),
            viewer: Arc::new(ArcSwapOption::empty()),
            surface: NativeSurface::new(),
            bridge: Mutex::new(RuneVideoBridge::without_wgpu()),
            app: app.handle(),
            intentional_shutdown: Arc::new(AtomicBool::new(false)),
            pending_cursor: Arc::new(CoalescedSlot::new()),
            attempt,
            latest_rtt_bits: AtomicU64::new(f64::NAN.to_bits()),
            last_present_us: AtomicU64::new(0),
            desired_decode_error: Arc::new(CoalescedSlot::new()),
        }
    }

    #[test]
    fn c08_zero_frame_stats_never_suspend_first_media_watchdog() {
        let attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let host = test_screen_host(Arc::clone(&attempt));
        let t0 = crate::backend::test_now_monotonic();
        let mut watchdog = crate::backend::StartupWatchdog::default();
        watchdog.arm(Arc::clone(&attempt), t0);

        for status in [
            SessionLinkStatus::Waiting,
            SessionLinkStatus::Live,
            SessionLinkStatus::IdleSkipping,
            SessionLinkStatus::Degraded,
        ] {
            let stats = SessionStats {
                status,
                frames_rendered: 0,
                ..SessionStats::default()
            };
            assert!(
                !stats_indicate_media_progress(&stats),
                "zero-frame {status:?} stats must not indicate media progress"
            );
            host.on_stats(stats);
        }
        assert!(!attempt.has_media_progress());
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(34), true),
            crate::backend::WatchdogAction::WaitUntil(at)
                if at == t0 + crate::backend::FIRST_MEDIA_TIMEOUT
        ));
        assert!(matches!(
            watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::TimedOut(timed_out) if Arc::ptr_eq(&timed_out, &attempt)
        ));

        // Positive frame counts do indicate active media progress and suspend the watchdog.
        for status in [
            SessionLinkStatus::Degraded,
            SessionLinkStatus::IdleSkipping,
            SessionLinkStatus::Live,
        ] {
            let active = SessionStats {
                status,
                frames_rendered: 1,
                ..SessionStats::default()
            };
            assert!(stats_indicate_media_progress(&active));
        }
    }

    #[test]
    fn c08_failed_push_frame_times_out_at_35s_while_accepted_push_survives_45s_occluded() {
        use plugged_in_media::{ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat};

        // Persistent `bridge.push_frame` failure before first presentation must NOT suspend the
        // startup watchdog: it still times out cleanly at 35 s.
        let failing_attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let failing_host = test_screen_host(Arc::clone(&failing_attempt));
        let t0 = crate::backend::test_now_monotonic();
        let mut failing_watchdog = crate::backend::StartupWatchdog::default();
        failing_watchdog.arm(Arc::clone(&failing_attempt), t0);

        for frame_id in 1..=5_u32 {
            // Mismatched dimensions (4x4 frame with 2x2 NV12 planes) deterministically force
            // `RuneVideoBridge::push_frame` -> `NativeSurface::push_bytes` to return `Err`.
            let bad_frame = VideoFrame {
                frame_id,
                width: 4,
                height: 4,
                pixel_format: PixelFormat::Nv12,
                matrix: ColorMatrix::Bt709Full,
                is_keyframe: frame_id == 1,
                capture_ts_us: 100,
                decode_done_us: 200,
                backing: FrameBacking::CpuNv12(Nv12Buffer::new(2, 2, ColorMatrix::Bt709Full)),
            };
            let pres = failing_host.on_video_frame(&bad_frame, false);
            assert!(!pres.presented);
        }
        assert!(failing_attempt.first_frame().decoded_us.is_some());
        assert!(!failing_attempt.has_submitted());
        assert!(!failing_attempt.has_media_progress());
        assert!(failing_attempt.waiting_message().contains("submit"));
        assert!(matches!(
            failing_watchdog.poll(t0 + Duration::from_secs(34), true),
            crate::backend::WatchdogAction::WaitUntil(at)
                if at == t0 + crate::backend::FIRST_MEDIA_TIMEOUT
        ));
        assert!(matches!(
            failing_watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::TimedOut(timed_out)
                if Arc::ptr_eq(&timed_out, &failing_attempt)
        ));

        // Healthy occluded stream where `bridge.push_frame` succeeds without compositor
        // `confirm_presented` suspends the startup watchdog past 45 s.
        let occluded_attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        assert!(!occluded_attempt.set_occluded(true));
        let occluded_host = test_screen_host(Arc::clone(&occluded_attempt));
        let mut occluded_watchdog = crate::backend::StartupWatchdog::default();
        occluded_watchdog.arm(Arc::clone(&occluded_attempt), t0);

        let good_frame = VideoFrame {
            frame_id: 1,
            width: 4,
            height: 4,
            pixel_format: PixelFormat::Nv12,
            matrix: ColorMatrix::Bt709Full,
            is_keyframe: true,
            capture_ts_us: 100,
            decode_done_us: 200,
            backing: FrameBacking::CpuNv12(Nv12Buffer::new(4, 4, ColorMatrix::Bt709Full)),
        };
        let pres = occluded_host.on_video_frame(&good_frame, false);
        assert!(pres.presented);
        assert!(occluded_attempt.has_submitted());
        assert!(occluded_attempt.has_media_progress());
        assert!(!occluded_attempt.has_presented());
        assert!(matches!(
            occluded_watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::Suspended
        ));
        assert!(matches!(
            occluded_watchdog.poll(t0 + Duration::from_secs(45), true),
            crate::backend::WatchdogAction::Suspended
        ));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn last_present_us_only_updates_for_validated_current_epoch_completions() {
        let attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let host = test_screen_host(Arc::clone(&attempt));
        let base_instant = Instant::now();
        let old_instant = base_instant - Duration::from_secs(1);
        let base_us = now_monotonic_us();

        let last_present = || host.last_present_us.load(Ordering::Relaxed);
        assert_eq!(last_present(), 0);

        // Warm-up, unknown, previous-attempt, and inverted completions never publish.
        host.confirm_presented(0, base_instant, base_instant + Duration::from_millis(9));
        host.confirm_presented(99, base_instant, base_instant + Duration::from_millis(8));
        assert_eq!(last_present(), 0);

        // Register frame 1 in epoch 0 and mark it submitted + accepted.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(1, base_instant, base_us, 0);
        assert!(attempt.submitted(base_us));
        host.record_render(1, |frames| frames.accepted_with_epoch(1));
        assert_eq!(last_present(), 0);

        // Stale previous-attempt draw and inverted completion for frame 1 are rejected.
        host.confirm_presented(1, old_instant, base_instant + Duration::from_millis(12));
        host.confirm_presented(1, base_instant + Duration::from_millis(5), base_instant);
        assert_eq!(last_present(), 0);

        // Validated normal completion publishes submit-to-completion duration.
        host.confirm_presented(
            1,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(4),
        );
        assert_eq!(last_present(), 3_000);

        // Duplicate, warm-up, unknown, and failed-push completions do not overwrite.
        host.confirm_presented(1, base_instant, base_instant + Duration::from_millis(20));
        host.confirm_presented(0, base_instant, base_instant + Duration::from_millis(20));
        host.confirm_presented(42, base_instant, base_instant + Duration::from_millis(20));
        attempt
            .receiver()
            .frames
            .begin_with_epoch(2, base_instant, base_us + 10_000, 0);
        host.confirm_presented(2, base_instant, base_instant + Duration::from_millis(15));
        attempt.receiver().frames.failed(2);
        host.record_render(2, |frames| frames.accepted_with_epoch(2));
        assert_eq!(last_present(), 3_000);

        // Wrong-epoch normal completion does not overwrite after recovery advances the epoch.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(3, base_instant, base_us + 20_000, 0);
        host.record_render(3, |frames| frames.accepted_with_epoch(3));
        assert_eq!(attempt.begin_recovery(), 1);
        host.confirm_presented(3, base_instant, base_instant + Duration::from_millis(25));
        assert_eq!(last_present(), 3_000);

        // Validated early completion keeps its first timestamp and publishes on acceptance.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(4, base_instant, base_us + 30_000, 1);
        host.confirm_presented(
            4,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(6),
        );
        host.confirm_presented(
            4,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(20),
        );
        assert_eq!(last_present(), 3_000);
        host.record_render(4, |frames| frames.accepted_with_epoch(4));
        assert_eq!(last_present(), 5_000);

        // Early completion whose epoch goes stale before acceptance does not overwrite.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(5, base_instant, base_us + 40_000, 1);
        host.confirm_presented(5, base_instant, base_instant + Duration::from_millis(12));
        assert_eq!(attempt.begin_recovery(), 2);
        host.record_render(5, |frames| frames.accepted_with_epoch(5));
        assert_eq!(last_present(), 5_000);

        // Validated normal completion in the new epoch updates cleanly.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(6, base_instant, base_us + 50_000, 2);
        host.record_render(6, |frames| frames.accepted_with_epoch(6));
        host.confirm_presented(6, base_instant, base_instant + Duration::from_millis(2));
        assert_eq!(last_present(), 2_000);

        // Completions after intentional shutdown do not overwrite.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(7, base_instant, base_us + 60_000, 2);
        host.record_render(7, |frames| frames.accepted_with_epoch(7));
        host.intentional_shutdown.store(true, Ordering::Release);
        host.confirm_presented(7, base_instant, base_instant + Duration::from_millis(50));
        assert_eq!(last_present(), 2_000);
    }

    #[test]
    fn push_errors_throttle_and_clear_on_healthy_frame_without_latching() {
        use plugged_in_media::{ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat};

        let attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let host = test_screen_host(Arc::clone(&attempt));
        let bad_frame = |frame_id: u32| VideoFrame {
            frame_id,
            width: 4,
            height: 4,
            pixel_format: PixelFormat::Nv12,
            matrix: ColorMatrix::Bt709Full,
            is_keyframe: frame_id == 1,
            capture_ts_us: 100,
            decode_done_us: 200,
            backing: FrameBacking::CpuNv12(Nv12Buffer::new(2, 2, ColorMatrix::Bt709Full)),
        };
        let good_frame = |frame_id: u32| VideoFrame {
            frame_id,
            width: 4,
            height: 4,
            pixel_format: PixelFormat::Nv12,
            matrix: ColorMatrix::Bt709Full,
            is_keyframe: false,
            capture_ts_us: 100,
            decode_done_us: 200,
            backing: FrameBacking::CpuNv12(Nv12Buffer::new(4, 4, ColorMatrix::Bt709Full)),
        };

        for id in 1..=10_u32 {
            assert!(!host.on_video_frame(&bad_frame(id), false).presented);
        }
        {
            let receiver = attempt.receiver();
            assert_eq!(receiver.push_errors.snapshot().consecutive, 10);
            assert_eq!(receiver.push_errors.snapshot().total, 10);
            assert_eq!(receiver.push_errors.snapshot().notices_emitted, 2);
        }

        // Next healthy frame resets consecutive push errors without losing total count.
        assert!(host.on_video_frame(&good_frame(11), false).presented);
        {
            let receiver = attempt.receiver();
            assert_eq!(receiver.push_errors.snapshot().consecutive, 0);
            assert_eq!(receiver.push_errors.snapshot().total, 10);
            assert_eq!(receiver.push_errors.last_error(), None);
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn decode_error_notice_ignores_stale_completions_and_reconciles_latest_state() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let host = test_screen_host(Arc::clone(&attempt));
        let base_instant = Instant::now();
        let base_us = now_monotonic_us();

        // 1) Pre-error frame 1 completes first and promotes visibility -> must preserve active
        //    decode error banner rather than wiping it in mark_visible_frame_presented.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(1, base_instant, base_us, 0);
        assert!(attempt.submitted(base_us));
        host.record_render(1, |frames| frames.accepted_with_epoch(1));

        host.on_drop_event("viewer_decode_err", 0, Some(2), "error A");
        assert!(reconcile_decode_error_banner(
            &mut state,
            &attempt,
            &host.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Video decode error: error A")
        );

        host.confirm_presented(1, base_instant, base_instant + Duration::from_millis(2));
        assert!(
            attempt.receiver().decode_error_notice.is_some(),
            "pre-error frame completion must not clear newer decode error"
        );
        // Simulate first visibility promotion arriving from pre-error frame 1.
        state.mark_screen_viewer_visible_frame_presented_for_epoch(&attempt, 0);
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Video decode error: error A"),
            "visibility promotion must preserve active decode error"
        );

        // 2) Repeated errors: error A -> submit frame 2 -> error B -> complete frame 2 must NOT
        //    clear error B because error B refreshed after_seq past frame 2.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(2, base_instant, base_us + 5_000, 0);
        host.record_render(2, |frames| frames.accepted_with_epoch(2));
        host.on_drop_event("viewer_decode_err", 0, Some(3), "error B");
        host.confirm_presented(2, base_instant, base_instant + Duration::from_millis(2));
        assert_eq!(
            attempt
                .receiver()
                .decode_error_notice
                .as_ref()
                .map(|n| n.message.as_str()),
            Some("Video decode error: error B"),
            "frame submitted before repeated error B must not clear error B"
        );

        // 3) Stale epoch completion must not clear error B after recovery advances epoch.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(3, base_instant, base_us + 10_000, 0);
        host.record_render(3, |frames| frames.accepted_with_epoch(3));
        assert_eq!(attempt.begin_recovery(), 1);
        host.confirm_presented(3, base_instant, base_instant + Duration::from_millis(3));
        assert!(attempt.receiver().decode_error_notice.is_some());

        // 4) Notice A is still displayed on UI while clear A / set B / clear B all happened before
        //    UI drains: frame 4 in epoch 1 clears error B, then one UI reconcile clears A cleanly
        //    without stranding banner A!
        attempt
            .receiver()
            .frames
            .begin_with_epoch(4, base_instant, base_us + 20_000, 1);
        host.record_render(4, |frames| frames.accepted_with_epoch(4));
        host.confirm_presented(4, base_instant, base_instant + Duration::from_millis(2));
        assert!(attempt.receiver().decode_error_notice.is_none());
        assert!(reconcile_decode_error_banner(
            &mut state,
            &attempt,
            &host.desired_decode_error
        ));
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.devices.screen_viewer.displayed_decode_error, None);

        // 5) Idempotent reconciliation: B is displayed, a newer unrelated error arrives, and a
        //    delayed reconciliation closure runs -> must NOT restore B over the unrelated error,
        //    and clearing B afterwards must preserve that unrelated error.
        host.on_drop_event("viewer_decode_err", 0, Some(5), "error C");
        assert!(reconcile_decode_error_banner(
            &mut state,
            &attempt,
            &host.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Video decode error: error C")
        );
        state.devices.screen_viewer.error = Some("Unrelated transport error".into());
        // Delayed reconcile for an already-applied decode notice C must be a no-op.
        assert!(!reconcile_decode_error_banner(
            &mut state,
            &attempt,
            &host.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Unrelated transport error"),
            "delayed reconcile must not overwrite a newer unrelated error"
        );
        // Subsequent healthy frame clears decode notice C while preserving the unrelated error.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(5, base_instant, base_us + 30_000, 1);
        host.record_render(5, |frames| frames.accepted_with_epoch(5));
        host.confirm_presented(5, base_instant, base_instant + Duration::from_millis(2));
        assert!(!reconcile_decode_error_banner(
            &mut state,
            &attempt,
            &host.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Unrelated transport error")
        );
        assert_eq!(state.devices.screen_viewer.displayed_decode_error, None);

        // 6) Consecutive attempts without intervening reset(): attempt 1 displays seq=1,
        //    attempt 2 starts via begin_connecting() and also emits seq=1 -> must NOT be
        //    suppressed by attempt 1's stale displayed_decode_error!
        let attempt_a = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let host_a = test_screen_host(Arc::clone(&attempt_a));
        host_a.on_drop_event("viewer_decode_err", 0, Some(1), "attempt A err");
        assert!(reconcile_decode_error_banner(
            &mut state,
            &attempt_a,
            &host_a.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Video decode error: attempt A err")
        );

        let attempt_b = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        assert_eq!(state.devices.screen_viewer.displayed_decode_error, None);
        let host_b = test_screen_host(Arc::clone(&attempt_b));
        host_b.on_drop_event("viewer_decode_err", 0, Some(1), "attempt B err");
        assert!(reconcile_decode_error_banner(
            &mut state,
            &attempt_b,
            &host_b.desired_decode_error
        ));
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Video decode error: attempt B err")
        );
    }
}

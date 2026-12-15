//! One bounded, redacted record per viewer attempt. No raw RPC, peer, input or frame data.
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::CarrierTier;
use serde_json::{Value, json};
#[cfg(any(test, feature = "plugged-in-live"))]
use sha2::{Digest, Sha256};

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default)]
struct Route {
    media: Option<CarrierTier>,
    simulated: Option<CarrierTier>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FirstFrame {
    pub(crate) decoded_us: Option<u64>,
    pub(crate) submitted_us: Option<u64>,
    pub(crate) gpu_complete_us: Option<u64>,
}

#[derive(Default)]
struct ReconcileWake(OnceLock<Arc<dyn Fn() + Send + Sync>>);

impl ReconcileWake {
    fn set(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        drop(self.0.set(wake));
    }

    fn wake(&self) {
        if let Some(wake) = self.0.get() {
            wake();
        }
    }
}

impl fmt::Debug for ReconcileWake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ReconcileWake")
            .field(&self.0.get().is_some())
            .finish()
    }
}

pub(crate) use super::stop_state::{CleanupState, StopConfirmation, StopFailureKind};

/// Typed granted-source metadata without session identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GrantedSummary {
    pub(crate) source: &'static str,
    pub(crate) input_allowed: bool,
}

/// Typed monotonic attempt milestones and recovery state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AttemptMilestones {
    pub(crate) backend_us: Option<u64>,
    pub(crate) queued_us: Option<u64>,
    pub(crate) worker_us: Option<u64>,
    pub(crate) request_us: Option<u64>,
    pub(crate) grant_us: Option<u64>,
    pub(crate) connected_us: Option<u64>,
    pub(crate) first_media_us: Option<u64>,
    pub(crate) decoded_us: Option<u64>,
    pub(crate) submitted_us: Option<u64>,
    pub(crate) gpu_complete_us: Option<u64>,
    pub(crate) occluded: bool,
    pub(crate) recovery_epoch: u64,
    pub(crate) awaiting_recovery_frame: bool,
}

#[derive(Debug)]
pub(crate) struct Attempt {
    pub(crate) id: u64,
    cancelled: AtomicBool,
    start_us: u64,
    pub(crate) source: String,
    pub(crate) request_input: bool,
    grant: OnceLock<Value>,
    granted_summary: OnceLock<GrantedSummary>,
    rollback: OnceLock<bool>,
    backend: OnceLock<u64>,
    queued: OnceLock<u64>,
    worker: OnceLock<u64>,
    request: OnceLock<u64>,
    connected: OnceLock<u64>,
    first_media: OnceLock<u64>,
    last_media_rel_us: AtomicU64,
    occluded: AtomicBool,
    cursor_reconcile_at_us: AtomicU64,
    reconcile_wake: ReconcileWake,
    cancel_hook: ReconcileWake,
    decoded: OnceLock<u64>,
    submitted: OnceLock<u64>,
    presented: OnceLock<u64>,
    /// Packed recovery state: bits `63..1` = monotonic recovery epoch, bit `0` = awaiting fresh
    /// visible presentation for that epoch. Updating both in one atomic prevents a stale
    /// completion from consuming a newer epoch's presentation gate.
    recovery_state: AtomicU64,
    route: Mutex<Route>,
    receiver: Mutex<super::receiver::Receiver>,
    outcome: OnceLock<&'static str>,
    cleanup: Mutex<CleanupState>,
    #[cfg(feature = "screen-benchmark")]
    pub(crate) benchmark: crate::screen_benchmark::Measurements,
}

impl Attempt {
    pub(crate) fn new(source: String, request_input: bool) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            id: NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed),
            start_us: now_monotonic_us(),
            source,
            request_input,
            grant: OnceLock::new(),
            granted_summary: OnceLock::new(),
            rollback: OnceLock::new(),
            backend: OnceLock::new(),
            queued: OnceLock::new(),
            worker: OnceLock::new(),
            request: OnceLock::new(),
            connected: OnceLock::new(),
            first_media: OnceLock::new(),
            last_media_rel_us: AtomicU64::new(0),
            occluded: AtomicBool::new(false),
            cursor_reconcile_at_us: AtomicU64::new(0),
            reconcile_wake: ReconcileWake::default(),
            cancel_hook: ReconcileWake::default(),
            decoded: OnceLock::new(),
            submitted: OnceLock::new(),
            presented: OnceLock::new(),
            recovery_state: AtomicU64::new(0),
            route: Mutex::default(),
            receiver: Mutex::default(),
            outcome: OnceLock::new(),
            cleanup: Mutex::default(),
            #[cfg(feature = "screen-benchmark")]
            benchmark: Default::default(),
        }
    }

    pub(crate) fn cancel(&self) {
        #[cfg(feature = "screen-benchmark")]
        self.benchmark.cancel_us.get_or_init(|| self.elapsed());
        self.cancelled.store(true, Ordering::Release);
        self.cursor_reconcile_at_us.store(0, Ordering::Release);
        self.cancel_hook.wake();
    }

    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn set_cancel_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.cancel_hook.set(hook);
        if self.cancelled() {
            self.cancel_hook.wake();
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// The start RPC cannot be interrupted. A late reply still owns an exact remote seat.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn check_grant(
        &self,
        peer: &str,
        session: &str,
        stop: impl FnOnce(&str, &str) -> StopConfirmation,
    ) -> Result<(), String> {
        if self.cancelled() {
            self.record_rollback(stop(peer, session));
            return Err("Screen start cancelled".into());
        }
        Ok(())
    }

    fn elapsed(&self) -> u64 {
        now_monotonic_us().saturating_sub(self.start_us)
    }

    fn source_label(source: &str) -> &'static str {
        match source {
            "display" => "display",
            "virtual" => "virtual",
            "auto" => "auto",
            "synthetic" => "synthetic",
            _ => "unknown",
        }
    }

    pub(crate) fn backend_received(&self) {
        self.backend.get_or_init(|| self.elapsed());
    }

    pub(crate) fn device_queued(&self) {
        self.queued.get_or_init(|| self.elapsed());
    }

    pub(crate) fn worker_started(&self) {
        self.worker.get_or_init(|| self.elapsed());
    }

    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn request_started(&self) {
        self.request.get_or_init(|| self.elapsed());
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn granted(&self, session_id: &str, source: &str, input: bool) {
        let label = Self::source_label(source);
        self.granted_summary.get_or_init(|| GrantedSummary {
            source: label,
            input_allowed: input,
        });
        self.grant.get_or_init(|| {
            json!({
                "at_us": self.elapsed(),
                "session_sha256": Sha256::digest(session_id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "source": label,
                "input_allowed": input,
            })
        });
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn record_rollback(&self, confirmation: StopConfirmation) {
        self.rollback
            .get_or_init(|| confirmation == StopConfirmation::Confirmed);
        self.record_stop_result(confirmation);
    }

    /// Allocates one sequence slot for an exact-session Stop RPC so timeout + late reply cannot
    /// double-count one request or allow a timeout to overwrite a final response.
    pub(crate) fn begin_stop_attempt(&self) -> u32 {
        self.cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin_attempt()
    }

    /// Records the result of Stop attempt `seq`. A non-final timeout (`is_final == false`) cannot
    /// overwrite a final response (`is_final == true`) for the same or newer attempt.
    pub(crate) fn record_stop_result_for(
        &self,
        seq: u32,
        confirmation: StopConfirmation,
        is_final: bool,
    ) {
        self.cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_for(seq, confirmation, is_final);
    }

    /// Updates the latest exact-session Stop cleanup result as a new single-shot attempt.
    pub(crate) fn record_stop_result(&self, confirmation: StopConfirmation) {
        let seq = self.begin_stop_attempt();
        self.record_stop_result_for(seq, confirmation, true);
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn connected(&self) {
        self.connected.get_or_init(|| self.elapsed());
    }

    /// Lock-free recording of transport/decode media progress (real video frames or live stats),
    /// distinct from compositor presentation confirmation. Returns `true` on the first transition.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn record_media_progress(&self, at_us: u64) -> bool {
        if self.cancelled() {
            return false;
        }
        let rel = at_us.saturating_sub(self.start_us);
        self.last_media_rel_us.store(rel, Ordering::Release);
        self.first_media.get().is_none() && self.first_media.set(rel).is_ok()
    }

    /// True once an accepted video submission or positive frame stats have arrived (even if
    /// compositor presentation has not occurred because the window or surface is occluded/hidden).
    /// Decoding alone does not count so persistent GPU surface submission failures still time out.
    pub(crate) fn has_media_progress(&self) -> bool {
        self.first_media.get().is_some()
            || self.submitted.get().is_some()
            || self.presented.get().is_some()
    }

    /// Marks whether visible compositor presentation is currently occluded/hidden; returns the
    /// previous occluded state.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn set_occluded(&self, occluded: bool) -> bool {
        self.occluded.swap(occluded, Ordering::AcqRel)
    }

    pub(crate) fn is_occluded(&self) -> bool {
        self.occluded.load(Ordering::Acquire)
    }

    pub(crate) fn set_reconcile_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.reconcile_wake.set(wake);
        if self.cursor_reconcile_at_us.load(Ordering::Acquire) != 0 {
            self.reconcile_wake.wake();
        }
    }

    /// Arms or extends the monotonic deadline (in microseconds) for reconciling local cursor
    /// prediction outside `on_stats`. Wakes the background worker only on `0 -> armed` transitions
    /// so 120 Hz mouse motion incurs zero channel sends or allocations.
    pub(crate) fn arm_cursor_reconcile(&self, until_us: u64) {
        if self.cancelled() {
            return;
        }
        let prev = self
            .cursor_reconcile_at_us
            .swap(until_us.max(1), Ordering::AcqRel);
        if self.cancelled() {
            self.cursor_reconcile_at_us.store(0, Ordering::Release);
            return;
        }
        if prev == 0 {
            self.reconcile_wake.wake();
        }
    }

    pub(crate) fn clear_cursor_reconcile(&self) {
        self.cursor_reconcile_at_us.store(0, Ordering::Release);
    }

    pub(crate) fn cursor_reconcile_deadline_us(&self) -> Option<u64> {
        let at = self.cursor_reconcile_at_us.load(Ordering::Acquire);
        (at != 0).then_some(at)
    }

    /// Atomically claims an expired cursor-prediction deadline so exactly one caller dispatches a
    /// lightweight UI reconciliation update.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn claim_due_cursor_reconcile(&self, now_us: u64) -> bool {
        let mut deadline = self.cursor_reconcile_at_us.load(Ordering::Acquire);
        loop {
            if deadline == 0 || now_us < deadline || self.cancelled() {
                return false;
            }
            match self.cursor_reconcile_at_us.compare_exchange_weak(
                deadline,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => deadline = observed,
            }
        }
    }

    /// Atomically claims a specific previously-read cursor-prediction deadline, returning `false`
    /// if another caller cleared, cancelled, or replaced it with a newer deadline.
    pub(crate) fn claim_cursor_reconcile_deadline(&self, expected_deadline_us: u64) -> bool {
        expected_deadline_us != 0
            && !self.cancelled()
            && self
                .cursor_reconcile_at_us
                .compare_exchange(expected_deadline_us, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn decoded(&self) -> bool {
        if self.cancelled() {
            return false;
        }
        self.decoded.get().is_none() && self.decoded.set(self.elapsed()).is_ok()
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn submitted(&self, at_us: u64) -> bool {
        if self.cancelled() {
            return false;
        }
        let rel = at_us.saturating_sub(self.start_us);
        let _first_media = self.record_media_progress(at_us);
        self.submitted.set(rel).is_ok()
    }

    pub(crate) fn has_submitted(&self) -> bool {
        self.submitted.get().is_some()
    }

    /// Frame zero is the decoder warm-up. Never let it authorise input.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn present(&self, frame_id: u32, ts_us: u64) -> bool {
        let presented = !self.cancelled()
            && frame_id != 0
            && self
                .submitted
                .get()
                .is_some_and(|t| ts_us >= self.start_us.saturating_add(*t))
            && self.presented.set(ts_us - self.start_us).is_ok();
        if presented {
            self.occluded.store(false, Ordering::Release);
        }
        presented
    }

    pub(crate) fn has_presented(&self) -> bool {
        self.presented.get().is_some()
    }

    /// Current recovery epoch (`0` for the initial connection; incremented on each
    /// same-attempt recovery so stale pre-recovery completions cannot promote recovery).
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn current_recovery_epoch(&self) -> u64 {
        self.recovery_state.load(Ordering::Acquire) >> 1
    }

    /// Atomically advances the recovery epoch and arms its fresh-frame presentation gate.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn begin_recovery(&self) -> u64 {
        let mut cur = self.recovery_state.load(Ordering::Acquire);
        loop {
            let next_epoch = (cur >> 1).saturating_add(1);
            let next_state = (next_epoch << 1) | 1;
            match self.recovery_state.compare_exchange_weak(
                cur,
                next_state,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return next_epoch,
                Err(observed) => cur = observed,
            }
        }
    }

    /// Records a visible frame presentation tagged with the `frame_epoch` captured when the
    /// frame was submitted. Returns `true` when this completion proves the initial first frame
    /// or the first fresh frame of the current recovery epoch.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn present_for_epoch(&self, frame_id: u32, ts_us: u64, frame_epoch: u64) -> bool {
        if self.cancelled() || frame_id == 0 {
            return false;
        }
        let state = self.recovery_state.load(Ordering::Acquire);
        if (state >> 1) != frame_epoch {
            return false;
        }
        if frame_epoch == 0 {
            return self.present(frame_id, ts_us);
        }
        let submitted_ok = self
            .submitted
            .get()
            .is_some_and(|t| ts_us >= self.start_us.saturating_add(*t));
        if !submitted_ok {
            return false;
        }
        let expected = (frame_epoch << 1) | 1;
        let cleared = frame_epoch << 1;
        if self
            .recovery_state
            .compare_exchange(expected, cleared, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let _ = self.present(frame_id, ts_us);
            self.occluded.store(false, Ordering::Release);
            true
        } else {
            false
        }
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn route(&self, tier: Option<CarrierTier>, mask: Option<CarrierTier>) {
        let mut route = self
            .route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        route.simulated = mask;
        route.media = if mask.is_some() { None } else { tier };
    }

    pub(crate) fn first_frame(&self) -> FirstFrame {
        // Read from the last stage backwards so a concurrent write cannot
        // supply a completion without its preceding submission.
        FirstFrame {
            gpu_complete_us: self.presented.get().copied(),
            submitted_us: self.submitted.get().copied(),
            decoded_us: self.decoded.get().copied(),
        }
    }

    pub(crate) fn waiting_message(&self) -> &'static str {
        if self.has_submitted() {
            "Video was submitted but the GPU did not confirm rendering."
        } else if self.decoded.get().is_some() {
            "The viewer decoded video but could not submit it to the GPU."
        } else if self.connected.get().is_some() {
            "No video decoded. Check for a screen sharing prompt on the host."
        } else {
            "The viewer did not connect. Check the link to the host."
        }
    }

    pub(crate) fn receiver(&self) -> std::sync::MutexGuard<'_, super::receiver::Receiver> {
        self.receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Value {
        let route = self
            .route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let receiver = self.receiver();
        let first = self.first_frame();
        json!({
            "schema": "screen_attempt.v1",
            "attempt": self.id,
            "elapsed_us": self.elapsed(),
            "source_requested": Self::source_label(&self.source),
            "input_requested": self.request_input,
            "grant": self.grant.get(),
            "backend_us": self.backend.get(),
            "queued_us": self.queued.get(),
            "worker_us": self.worker.get(),
            "request_us": self.request.get(),
            "connected_us": self.connected.get(),
            "first_media_us": self.first_media.get(),
            "last_media_us": self
                .first_media
                .get()
                .map(|_| self.last_media_rel_us.load(Ordering::Acquire)),
            "occluded": self.is_occluded(),
            "first_decoded_us": first.decoded_us,
            "first_submitted_us": first.submitted_us,
            "first_gpu_complete_us": first.gpu_complete_us,
            "receiver": receiver.snapshot(),
            "media_carrier": route.media,
            "simulated_carrier": route.simulated,
        })
    }

    pub(crate) fn source_requested(&self) -> &'static str {
        Self::source_label(&self.source)
    }

    pub(crate) fn granted_summary(&self) -> Option<GrantedSummary> {
        self.granted_summary.get().copied()
    }

    pub(crate) fn milestones(&self) -> AttemptMilestones {
        let first = self.first_frame();
        let recovery = self.recovery_state.load(Ordering::Acquire);
        AttemptMilestones {
            connected_us: self.connected.get().copied(),
            grant_us: self.grant.get().and_then(|v| v.get("at_us")?.as_u64()),
            request_us: self.request.get().copied(),
            worker_us: self.worker.get().copied(),
            queued_us: self.queued.get().copied(),
            backend_us: self.backend.get().copied(),
            first_media_us: self.first_media.get().copied(),
            decoded_us: first.decoded_us,
            submitted_us: first.submitted_us,
            gpu_complete_us: first.gpu_complete_us,
            occluded: self.is_occluded(),
            recovery_epoch: recovery >> 1,
            awaiting_recovery_frame: (recovery & 1) == 1,
        }
    }

    pub(crate) fn carriers(&self) -> (Option<CarrierTier>, Option<CarrierTier>) {
        let route = self
            .route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (route.media, route.simulated)
    }

    pub(crate) fn outcome(&self) -> Option<&'static str> {
        self.outcome.get().copied()
    }

    pub(crate) fn cleanup_state(&self) -> CleanupState {
        *self
            .cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Only the worker that owns the RPC writes the terminal lifecycle outcome.
    pub(crate) fn finish(&self, outcome: &'static str, stop_ack: Option<bool>) {
        let confirmation = match stop_ack {
            Some(true) => Some(StopConfirmation::Confirmed),
            Some(false) => Some(StopConfirmation::Failed(StopFailureKind::Other)),
            None => None,
        };
        self.finish_with_stop(outcome, confirmation);
    }

    /// Records the terminal lifecycle outcome and optionally updates the exact-session Stop state.
    pub(crate) fn finish_with_stop(&self, outcome: &'static str, stop: Option<StopConfirmation>) {
        self.outcome.get_or_init(|| outcome);
        if let Some(confirmation) = stop {
            self.record_stop_result(confirmation);
        }
        let cleanup = self.cleanup_state();
        let effective_stop_ack = cleanup
            .stop
            .is_acknowledged()
            .or_else(|| self.rollback.get().copied());
        #[cfg(feature = "screen-benchmark")]
        self.benchmark.finished.get_or_init(|| {
            self.benchmark.terminal_details.get_or_init(|| {
                json!({
                    "finished_us": self.elapsed(),
                    "stop_attempts": cleanup.attempts,
                    "stop_error": cleanup.stop.failure_kind().map(StopFailureKind::as_str),
                })
            });
            (outcome, effective_stop_ack)
        });
        if std::env::var("SW_SCREEN_TRACE").as_deref() == Ok("1") {
            let mut record = self.snapshot();
            record["outcome"] = json!(outcome);
            record["stop_acknowledged"] = json!(effective_stop_ack);
            record["stop_error"] = json!(cleanup.stop.failure_kind().map(StopFailureKind::as_str));
            eprintln!("{record}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_grant_rolls_back_only_the_returned_session_and_blocks_presentation() {
        let a = Attempt::new("display".into(), true);
        a.granted("late-session", "display", false);
        a.check_grant("peer", "late-session", |_, _| panic!("still active"))
            .expect("active");
        assert!(a.submitted(now_monotonic_us()));
        a.cancel();
        let result = a.check_grant("peer", "late-session", |peer, sid| {
            assert_eq!((peer, sid), ("peer", "late-session"));
            StopConfirmation::Failed(StopFailureKind::Timeout)
        });
        assert!(result.is_err());
        assert_eq!(a.rollback.get(), Some(&false));
        assert_eq!(
            a.cleanup_state().stop,
            StopConfirmation::Failed(StopFailureKind::Timeout)
        );
        assert!(!a.present(1, u64::MAX));
        assert!(a.snapshot()["first_gpu_complete_us"].is_null());
        assert!(!a.snapshot().to_string().contains("late-session"));
    }

    #[test]
    fn only_a_real_gpu_completion_opens_the_gate() {
        let mut a = Attempt::new("virtual".into(), true);
        a.start_us = 100;
        let t = a.start_us;
        assert!(!a.present(1, t));
        assert!(a.decoded());
        assert!(!a.decoded());
        assert!(!a.present(1, t + 10));
        assert!(a.waiting_message().contains("submit"));
        assert!(a.submitted(t + 20));
        assert_eq!(a.snapshot()["first_submitted_us"], 20);
        assert!(a.snapshot()["first_gpu_complete_us"].is_null());
        let completed = t + 120;
        assert!(a.waiting_message().contains("rendering"));
        assert!(!a.present(9, t - 1));
        assert!(!a.present(0, completed));
        assert!(!a.has_presented());
        assert!(a.present(9, completed));
        assert!(!a.present(10, completed + 20));
        let snapshot = a.snapshot();
        assert_eq!(snapshot["first_gpu_complete_us"], completed - t);
        assert_eq!(
            snapshot["first_decoded_us"].as_u64(),
            a.first_frame().decoded_us
        );
        assert!(Attempt::new("auto".into(), false).snapshot()["first_gpu_complete_us"].is_null());
    }

    #[test]
    fn screen_start_distinguishes_backend_wait_from_device_queue() {
        let a = Attempt::new("auto".into(), false);
        assert!(a.milestones().backend_us.is_none());
        a.backend_received();
        let initial = a.milestones().backend_us.unwrap();
        assert!(a.milestones().queued_us.is_none());
        a.device_queued();
        assert!(a.milestones().worker_us.is_none());
        a.worker_started();
        a.backend_received();
        let snap = a.milestones();
        assert_eq!(snap.backend_us, Some(initial));
        assert!(initial <= snap.queued_us.unwrap());
        assert!(snap.queued_us.unwrap() <= snap.worker_us.unwrap());
        assert_eq!(a.snapshot()["queued_us"], snap.queued_us.unwrap());
    }

    #[test]
    fn redacts_the_grant_and_separates_simulated_paths() {
        let a = Attempt::new("unrecognised-secret".into(), true);
        a.record_rollback(StopConfirmation::Failed(StopFailureKind::Transport));
        assert_eq!(a.rollback.get(), Some(&false));
        a.granted("secret-id", "virtual", false);
        a.connected();
        a.route(Some(CarrierTier::DirectLan), None);
        assert_eq!(a.snapshot()["media_carrier"]["kind"], "direct_lan");
        let mask = CarrierTier::IrohRelay {
            capped_recovery: true,
        };
        a.route(Some(mask), Some(mask));
        let v = a.snapshot();
        assert!(v["media_carrier"].is_null());
        assert_eq!(v["simulated_carrier"]["kind"], "iroh_relay");
        assert_eq!(v["grant"]["input_allowed"], false);
        assert!(!v.to_string().contains("secret"));
    }

    #[test]
    fn c08_media_progress_and_occlusion_are_distinct_from_visible_presentation() {
        // Decoding without an accepted GPU submission must NOT count as media progress.
        let mut a = Attempt::new("display".into(), true);
        a.start_us = 1_000;
        assert!(!a.has_media_progress());
        assert!(a.decoded());
        assert!(!a.has_media_progress());
        assert!(!a.has_presented());
        assert!(!a.is_occluded());

        // Occluded media arrival advances first-media progress without opening visible presentation.
        assert!(!a.set_occluded(true));
        assert!(a.is_occluded());
        assert!(a.record_media_progress(1_500));
        assert!(!a.record_media_progress(2_500));
        assert!(a.has_media_progress());
        assert!(!a.has_presented());
        let snap = a.snapshot();
        assert_eq!(snap["first_media_us"], 500);
        assert_eq!(snap["last_media_us"], 1_500);
        assert_eq!(snap["occluded"], true);
        assert!(snap["first_gpu_complete_us"].is_null());

        // Visible presentation clears occlusion and opens the presentation gate.
        assert!(a.submitted(2_600));
        assert!(a.present(7, 2_900));
        assert!(a.has_presented());
        assert!(!a.is_occluded());
        assert_eq!(a.snapshot()["occluded"], false);

        // Cancellation clears pending cursor reconciliation and blocks new media progress.
        let b = Attempt::new("display".into(), true);
        b.arm_cursor_reconcile(500_000);
        assert_eq!(b.cursor_reconcile_deadline_us(), Some(500_000));
        b.cancel();
        assert_eq!(b.cursor_reconcile_deadline_us(), None);
        assert!(!b.record_media_progress(600_000));
        assert!(!b.has_media_progress());
    }

    #[test]
    fn packed_recovery_epoch_prevents_stale_completion_from_consuming_newer_epoch_gate() {
        let mut a = Attempt::new("display".into(), true);
        a.start_us = 1_000;
        assert!(a.submitted(1_200));
        assert!(a.present_for_epoch(1, 1_300, 0));

        // First recovery begins (epoch 1), then a second recovery supersedes it (epoch 2)
        // before any epoch-1 frame completes.
        let epoch1 = a.begin_recovery();
        assert_eq!(epoch1, 1);
        let epoch2 = a.begin_recovery();
        assert_eq!(epoch2, 2);

        // Stale epoch-0 and epoch-1 completions MUST fail and MUST NOT consume epoch 2's gate.
        assert!(!a.present_for_epoch(2, 1_400, 0));
        assert!(!a.present_for_epoch(3, 1_500, epoch1));

        // The first fresh epoch-2 completion succeeds exactly once; subsequent ones return false.
        assert!(a.present_for_epoch(4, 1_600, epoch2));
        assert!(!a.present_for_epoch(5, 1_700, epoch2));
    }
}

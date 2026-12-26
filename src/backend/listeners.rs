//! `forge-client-core` stream and raw-output listener bridges into Rune's `AppHandle`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rune::AppHandle;
use sw_client_core::{
    Core, Frame, OperationRecord, OutputEnd, OutputListener, StreamListener, StreamState, ViewPage,
};

use crate::backend::{
    BackendCommand, apply_merged_view_cached, update_operation_record_cached, views,
};
use crate::model::{DaemonStatus, LogLine};
use crate::state::AppState;

use super::decode;

/// Maximum time a buffered log batch waits before flushing to the UI (~33 Hz).
pub(crate) const LOG_BATCH_FLUSH_INTERVAL: Duration = Duration::from_millis(30);

/// Maximum buffered log lines before triggering an immediate UI flush.
pub(crate) const LOG_BATCH_MAX_LINES: usize = 64;

/// Result of pushing a decoded line into [`LogBatchBuffer`].
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LogPushOutcome {
    Buffered,
    ScheduleFlush,
    FlushNow(Vec<LogLine>),
}

#[derive(Debug, Default)]
struct PendingLogs {
    lines: Vec<LogLine>,
    first_buffered_at: Option<Instant>,
}

/// Thread-safe bounded batch buffer for streaming log lines so high-volume streams
/// coalesce into ~30 UI updates/sec instead of one `app.update` per line.
///
/// `flush_lock` is always acquired before `pending` and held across `drain` + `app.update_if`
/// so timed flushes, full-batch flushes, `behind` flushes, and `on_end` flushes preserve strict
/// FIFO order.
#[derive(Debug)]
pub(crate) struct LogBatchBuffer {
    machine_key: String,
    flush_lock: Mutex<()>,
    pending: Mutex<PendingLogs>,
    flush_scheduled: AtomicBool,
}

impl LogBatchBuffer {
    pub(crate) fn new(machine_key: String) -> Self {
        Self {
            machine_key,
            flush_lock: Mutex::new(()),
            pending: Mutex::new(PendingLogs::default()),
            flush_scheduled: AtomicBool::new(false),
        }
    }

    pub(crate) fn first_buffered_at(&self) -> Option<Instant> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .first_buffered_at
    }

    #[cfg(test)]
    pub(crate) fn push(&self, line: LogLine) -> LogPushOutcome {
        self.push_at(line, super::worker::now_monotonic())
    }

    #[cfg(test)]
    pub(crate) fn push_at(&self, line: LogLine, now: Instant) -> LogPushOutcome {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.lines.is_empty() {
            pending.first_buffered_at = Some(now);
        }
        pending.lines.push(line);
        if pending.lines.len() >= LOG_BATCH_MAX_LINES {
            pending.first_buffered_at = None;
            self.flush_scheduled.store(false, Ordering::Release);
            let batch = std::mem::take(&mut pending.lines);
            return LogPushOutcome::FlushNow(batch);
        }
        if !self.flush_scheduled.swap(true, Ordering::AcqRel) {
            LogPushOutcome::ScheduleFlush
        } else {
            LogPushOutcome::Buffered
        }
    }

    /// Pushes `line`, recording `first_buffered_at` if the buffer was empty. When the batch
    /// reaches [`LOG_BATCH_MAX_LINES`], flushes under `flush_lock` so concurrent timed or
    /// stream-end flushes can never overtake it. Returns `true` if a timed flush should be
    /// scheduled with the worker.
    pub(crate) fn push_and_maybe_flush(
        &self,
        line: LogLine,
        now: Instant,
        app: &AppHandle<AppState>,
    ) -> bool {
        let (flush_now, schedule) = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.lines.is_empty() {
                pending.first_buffered_at = Some(now);
            }
            pending.lines.push(line);
            if pending.lines.len() >= LOG_BATCH_MAX_LINES {
                (true, false)
            } else if !self.flush_scheduled.swap(true, Ordering::AcqRel) {
                (false, true)
            } else {
                (false, false)
            }
        };
        if flush_now {
            self.flush_into(app);
        }
        schedule
    }

    fn drain_locked(&self) -> Vec<LogLine> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.first_buffered_at = None;
        self.flush_scheduled.store(false, Ordering::Release);
        std::mem::take(&mut pending.lines)
    }

    #[cfg(test)]
    pub(crate) fn drain(&self) -> Vec<LogLine> {
        let _guard = self
            .flush_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.drain_locked()
    }

    pub(crate) fn flush_into(&self, app: &AppHandle<AppState>) {
        let _guard = self
            .flush_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let batch = self.drain_locked();
        flush_log_batch(app, &self.machine_key, batch);
    }

    pub(crate) fn set_status_note_ordered(&self, app: &AppHandle<AppState>, note: &'static str) {
        let _guard = self
            .flush_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let batch = self.drain_locked();
        flush_log_batch(app, &self.machine_key, batch);
        let machine_key = self.machine_key.clone();
        app.update_if(move |s, _tx| {
            if s.logs.machine.as_deref() == Some(machine_key.as_str()) && s.logs.status_note != note
            {
                s.logs.status_note = note.into();
                return true;
            }
            false
        });
    }

    pub(crate) fn finish_into(&self, app: &AppHandle<AppState>, note: String) {
        let _guard = self
            .flush_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = self.drain_locked();
        let machine_key = self.machine_key.clone();
        app.update_if(move |s, _tx| {
            if s.logs.machine.as_deref() == Some(machine_key.as_str()) {
                for line in pending {
                    s.logs.push_line(line);
                }
                s.logs.active = false;
                s.logs.status_note = note;
                true
            } else {
                false
            }
        });
    }
}

pub(crate) fn flush_log_batch(app: &AppHandle<AppState>, machine_key: &str, batch: Vec<LogLine>) {
    if batch.is_empty() {
        return;
    }
    let mk = machine_key.to_owned();
    app.update_if(move |s, _tx| {
        if s.logs.machine.as_deref() != Some(mk.as_str()) {
            return false;
        }
        for line in batch {
            s.logs.push_line(line);
        }
        true
    });
}

#[derive(Debug, Default)]
pub(crate) struct RefreshState {
    in_flight: bool,
    dirty: bool,
}

struct RefreshInFlightGuard<'a> {
    state: &'a Mutex<RefreshState>,
    armed: bool,
}

impl Drop for RefreshInFlightGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.in_flight = false;
            state.dirty = false;
        }
    }
}

/// Coalesces concurrent refresh triggers under a single mutex so no trailing frame can be lost
/// between clearing `dirty` and releasing `in_flight`. Returns `false` if `read` returned `false`
/// (caller should schedule a retry).
pub(crate) fn run_coalesced_refresh(
    refresh_state: &Mutex<RefreshState>,
    mut read: impl FnMut() -> bool,
) -> bool {
    {
        let mut state = refresh_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.in_flight {
            state.dirty = true;
            return true;
        }
        state.in_flight = true;
        state.dirty = false;
    }
    let mut guard = RefreshInFlightGuard {
        state: refresh_state,
        armed: true,
    };
    loop {
        if !read() {
            let mut state = refresh_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.in_flight = false;
            state.dirty = false;
            guard.armed = false;
            return false;
        }
        let mut state = refresh_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.dirty {
            state.dirty = false;
            continue;
        }
        state.in_flight = false;
        guard.armed = false;
        return true;
    }
}

pub(crate) struct ViewListener {
    pub(crate) view_name: String,
    pub(crate) core: Arc<Core>,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
    pub(crate) view_cache: Arc<views::ViewSnapshotCache>,
    pub(crate) refresh_state: Mutex<RefreshState>,
}

impl StreamListener for ViewListener {
    fn on_frame(&self, _frame: Frame) {
        let ok =
            run_coalesced_refresh(&self.refresh_state, || {
                match views::read_full_view_merged(&self.core, &self.view_name, None) {
                    Ok(merged) => {
                        apply_merged_view_cached(
                            &self.app,
                            &self.view_name,
                            None,
                            None,
                            &merged,
                            &self.view_cache,
                        );
                        true
                    }
                    Err(_) => false,
                }
            });
        if !ok {
            drop(self.worker_tx.send(BackendCommand::RefreshView {
                view_name: self.view_name.clone(),
                attempt: 0,
            }));
        }
    }

    fn on_snapshot(&self, page: ViewPage) {
        match views::complete_view_page_merged(&self.core, &self.view_name, None, page) {
            Ok(merged) => apply_merged_view_cached(
                &self.app,
                &self.view_name,
                None,
                None,
                &merged,
                &self.view_cache,
            ),
            Err(_) => {
                drop(self.worker_tx.send(BackendCommand::RefreshView {
                    view_name: self.view_name.clone(),
                    attempt: 0,
                }));
            }
        }
    }

    fn on_operation(&self, _operation: OperationRecord) {}

    fn on_state(&self, state: StreamState) {
        if self.view_name != "machines" {
            if matches!(state, StreamState::Ended { .. }) && self.view_name == "providers" {
                drop(self.worker_tx.send(BackendCommand::RefreshView {
                    view_name: self.view_name.clone(),
                    attempt: 0,
                }));
            }
            return;
        }
        let app = self.app.clone();
        match state {
            StreamState::Connected { .. } => {
                self.view_cache.set_daemon_connected(true);
                app.update_if(|s, _tx| super::daemon_connected_changed(s));
                drop(self.worker_tx.send(BackendCommand::RefreshAuxiliaryViews));
                // Refresh the catalogue without asking for permission to register a client.
                drop(self.worker_tx.send(BackendCommand::Update(
                    super::UpdateCommand::RefreshUpdateClient,
                )));
            }
            StreamState::Reconnecting { .. } => {
                self.view_cache.set_daemon_connected(false);
                app.update_if(|s, _tx| {
                    if s.daemon_status == DaemonStatus::Reconnecting {
                        false
                    } else {
                        s.daemon_status = DaemonStatus::Reconnecting;
                        true
                    }
                });
            }
            StreamState::Ended { .. } => {
                self.view_cache.set_daemon_connected(false);
                self.view_cache.clear();
                app.update(|s, _tx| {
                    super::daemon_offline(s);
                });
            }
        }
    }
}

pub(crate) struct OpListener {
    pub(crate) op_id: String,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
    pub(crate) view_cache: Option<Arc<views::ViewSnapshotCache>>,
    pub(crate) refreshed_on_settle: AtomicBool,
}

fn send_settled_refresh_once(latch: &AtomicBool, worker_tx: &mpsc::Sender<BackendCommand>) {
    if !latch.swap(true, Ordering::AcqRel) {
        drop(worker_tx.send(BackendCommand::ProbeAndRefresh));
    }
}

impl OpListener {
    pub(crate) fn new(
        op_id: String,
        app: AppHandle<AppState>,
        worker_tx: mpsc::Sender<BackendCommand>,
        view_cache: Option<Arc<views::ViewSnapshotCache>>,
    ) -> Self {
        Self {
            op_id,
            app,
            worker_tx,
            view_cache,
            refreshed_on_settle: AtomicBool::new(false),
        }
    }

    fn trigger_settled_refresh(&self) {
        send_settled_refresh_once(&self.refreshed_on_settle, &self.worker_tx);
    }
}

impl StreamListener for OpListener {
    fn on_frame(&self, frame: Frame) {
        let op_id = self.op_id.clone();
        let stage = if frame.event.is_empty() {
            "event".into()
        } else {
            frame.event
        };
        let data = frame.data;
        let terminal_hint = matches!(
            stage.as_str(),
            "settled" | "failed" | "cancelled" | "faulted" | "succeeded"
        );
        let decision_hint = matches!(stage.as_str(), "waiting" | "decision" | "asked")
            || data.contains("\"waiting\"")
            || data.contains("\"decision\"");
        self.app.update(move |s, _tx| {
            if let Some(op) = s.operations.iter_mut().find(|o| o.id == op_id) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&data) {
                    if let Some(st) = val.get("state").and_then(|v| v.as_str()) {
                        op.state = st.to_owned();
                    }
                    let msg = val
                        .get("result")
                        .and_then(|r| r.get("error"))
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .or_else(|| {
                            val.get("error")
                                .and_then(|e| e.get("message"))
                                .and_then(|m| m.as_str())
                        });
                    let reason = val
                        .get("result")
                        .and_then(|r| r.get("error"))
                        .and_then(|e| e.get("reason"))
                        .and_then(|m| m.as_str())
                        .or_else(|| {
                            val.get("error")
                                .and_then(|e| e.get("reason"))
                                .and_then(|m| m.as_str())
                        });
                    if let Some(msg) = msg {
                        op.error = Some(crate::errors::format_human_error(msg, reason));
                    }
                }
                if op.stages.last().map(String::as_str) != Some(stage.as_str()) {
                    op.stages.push(stage);
                }
                if terminal_hint {
                    op.terminal = true;
                }
            }
        });
        if decision_hint {
            drop(self.worker_tx.send(BackendCommand::RefreshDecisions));
        }
        if terminal_hint {
            self.trigger_settled_refresh();
        }
    }

    fn on_snapshot(&self, _page: ViewPage) {}

    fn on_operation(&self, record: OperationRecord) {
        update_operation_record_cached(&self.app, &record, self.view_cache.clone());
        if record.state.eq_ignore_ascii_case("waiting") {
            drop(self.worker_tx.send(BackendCommand::RefreshDecisions));
        }
        if record.terminal {
            self.trigger_settled_refresh();
        }
    }

    fn on_state(&self, state: StreamState) {
        if matches!(state, StreamState::Ended { .. }) {
            self.trigger_settled_refresh();
        }
    }
}

pub(crate) struct RawLogListener {
    pub(crate) buffer: Arc<LogBatchBuffer>,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
}

impl OutputListener for RawLogListener {
    fn on_frame(&self, kind: String, frame: String) {
        match kind.as_str() {
            "line" => {
                if let Some(line) = decode::decode_output_line(&frame)
                    && self.buffer.push_and_maybe_flush(
                        line,
                        super::worker::now_monotonic(),
                        &self.app,
                    )
                {
                    drop(self.worker_tx.send(BackendCommand::ScheduleLogFlush {
                        buffer: Arc::clone(&self.buffer),
                    }));
                }
            }
            "behind" => {
                self.buffer
                    .set_status_note_ordered(&self.app, "Catching up from newest cursor…");
            }
            _ => {}
        }
    }

    fn on_end(&self, end: OutputEnd) {
        let note = match end {
            OutputEnd::Finished => "Stream finished".into(),
            OutputEnd::Cancelled => "Stream stopped".into(),
            OutputEnd::Refused { refusal } => format!("Refused: {}", refusal.message),
            OutputEnd::Failed { error } => format!("Stream error: {error}"),
            OutputEnd::Unreachable { detail } => format!("Disconnected: {detail}"),
            OutputEnd::Malformed { detail } => format!("Malformed frame: {detail}"),
        };
        self.buffer.finish_into(&self.app, note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_log_line(i: usize) -> LogLine {
        LogLine {
            timestamp: format!("2026-12-20T12:00:{:02}Z", i % 60),
            component: "swd".into(),
            text: format!("line {i}"),
        }
    }

    #[test]
    fn op_listener_deduplicates_settled_probe_and_refresh_bursts() {
        let (tx, rx) = mpsc::channel();
        let latch = AtomicBool::new(false);
        // Simulate on_frame("settled"), on_operation(terminal=true), and on_state(Ended).
        send_settled_refresh_once(&latch, &tx);
        send_settled_refresh_once(&latch, &tx);
        send_settled_refresh_once(&latch, &tx);
        drop(tx);
        let cmds: Vec<BackendCommand> = rx.into_iter().collect();
        assert_eq!(
            cmds.len(),
            1,
            "a single settled operation must emit exactly one ProbeAndRefresh"
        );
        assert!(matches!(cmds[0], BackendCommand::ProbeAndRefresh));
    }

    #[test]
    fn log_batch_buffer_coalesces_lines_and_flushes_at_cap_and_drain() {
        let buf = LogBatchBuffer::new("machine-1".into());
        assert_eq!(buf.push(test_log_line(0)), LogPushOutcome::ScheduleFlush);
        for i in 1..(LOG_BATCH_MAX_LINES - 1) {
            assert_eq!(buf.push(test_log_line(i)), LogPushOutcome::Buffered);
        }
        match buf.push(test_log_line(LOG_BATCH_MAX_LINES - 1)) {
            LogPushOutcome::FlushNow(batch) => assert_eq!(batch.len(), LOG_BATCH_MAX_LINES),
            other => panic!("expected FlushNow at batch cap, got {other:?}"),
        }

        // After FlushNow, the next line schedules a fresh delayed flush and drain empties it.
        assert_eq!(buf.push(test_log_line(100)), LogPushOutcome::ScheduleFlush);
        assert_eq!(buf.push(test_log_line(101)), LogPushOutcome::Buffered);
        let drained = buf.drain();
        assert_eq!(drained.len(), 2);
        assert!(buf.drain().is_empty());
    }

    #[test]
    fn view_snapshot_cache_skips_identical_snapshots_and_rejects_stale_concurrent_claims() {
        let cache = views::ViewSnapshotCache::default();
        let page_a = ViewPage {
            name: "machines".into(),
            body: r#"{"rows":[{"id":"a"}]}"#.into(),
            cursor: Some("dmn:1:10".into()),
            fold: Some("sha256:aaa".into()),
            continuation: None,
            cached: true,
            age_ms: 500,
        };
        let merged_a = views::MergedViewPage::from_single(page_a.clone());
        let claim_a = cache
            .claim("machines", None, None, &merged_a.meta, merged_a.body_hash)
            .expect("first claim succeeds");
        assert!(cache.try_commit(&claim_a));
        assert!(
            cache
                .claim("machines", None, None, &merged_a.meta, merged_a.body_hash)
                .is_none(),
            "identical cached snapshot must be deduplicated"
        );

        // Cached age crossing a whole second must NOT be deduplicated.
        let mut page_a_older = page_a.clone();
        page_a_older.age_ms = 2500;
        let merged_a_older = views::MergedViewPage::from_single(page_a_older);
        assert!(
            cache
                .claim(
                    "machines",
                    None,
                    None,
                    &merged_a_older.meta,
                    merged_a_older.body_hash,
                )
                .is_some(),
            "cached age second transition must re-apply"
        );

        // Transitioning cached -> live with identical body must NOT be skipped.
        let mut live_a = page_a.clone();
        live_a.cached = false;
        let merged_live_a = views::MergedViewPage::from_single(live_a);
        let claim_live_a = cache
            .claim(
                "machines",
                None,
                None,
                &merged_live_a.meta,
                merged_live_a.body_hash,
            )
            .expect("cached -> live transition must not be skipped");
        assert!(cache.try_commit(&claim_live_a));

        // Deterministic two-producer ordering: producer 1 claims A2 (gen N), producer 2 claims B
        // (gen N+1), producer 2 commits B first, then producer 1 attempts to commit A2 and MUST
        // be rejected while cache retains B.
        let mut page_a2 = page_a.clone();
        page_a2.cached = false;
        page_a2.cursor = Some("dmn:1:11".into());
        let merged_a2 = views::MergedViewPage::from_single(page_a2);
        let mut page_b = page_a;
        page_b.cached = false;
        page_b.cursor = Some("dmn:1:12".into());
        page_b.body = r#"{"rows":[{"id":"b"}]}"#.into();
        let merged_b = views::MergedViewPage::from_single(page_b);

        let claim_p1 = cache
            .claim("machines", None, None, &merged_a2.meta, merged_a2.body_hash)
            .expect("producer 1 claim");
        let claim_p2 = cache
            .claim("machines", None, None, &merged_b.meta, merged_b.body_hash)
            .expect("producer 2 claim");
        assert!(cache.try_commit(&claim_p2), "newer producer 2 wins");
        assert!(
            !cache.try_commit(&claim_p1),
            "older producer 1 must be rejected after newer producer 2 committed"
        );
        assert!(
            cache
                .claim("machines", None, None, &merged_b.meta, merged_b.body_hash)
                .is_none(),
            "cache must retain winning producer 2 signature B"
        );
        assert!(
            cache
                .claim("machines", None, None, &merged_a2.meta, merged_a2.body_hash)
                .is_some(),
            "rejected signature A2 must not have overwritten B in cache"
        );

        // Invalidate fences in-flight claims and allows the winning signature to apply again.
        let inflight = cache
            .claim("machines", None, None, &merged_a2.meta, merged_a2.body_hash)
            .expect("in-flight claim before invalidate");
        cache.invalidate_views(&["machines"]);
        assert!(
            !cache.try_commit(&inflight),
            "invalidate must fence pre-existing in-flight claims"
        );
        assert!(
            cache
                .claim("machines", None, None, &merged_b.meta, merged_b.body_hash)
                .is_some(),
            "after invalidate, B is accepted again"
        );

        // After clear() (offline/repair), the same snapshot is accepted again.
        cache.clear();
        assert!(
            cache
                .claim(
                    "machines",
                    None,
                    None,
                    &merged_live_a.meta,
                    merged_live_a.body_hash,
                )
                .is_some()
        );
    }

    #[test]
    fn log_batch_buffer_records_first_buffered_at_and_clears_on_drain() {
        let buf = LogBatchBuffer::new("machine-1".into());
        assert!(buf.first_buffered_at().is_none());
        let t0 = super::super::worker::now_monotonic();
        assert_eq!(
            buf.push_at(test_log_line(0), t0),
            LogPushOutcome::ScheduleFlush
        );
        assert_eq!(buf.first_buffered_at(), Some(t0));
        let t1 = t0 + Duration::from_millis(12);
        assert_eq!(buf.push_at(test_log_line(1), t1), LogPushOutcome::Buffered);
        assert_eq!(
            buf.first_buffered_at(),
            Some(t0),
            "subsequent lines must preserve first_buffered_at"
        );
        assert_eq!(buf.drain().len(), 2);
        assert!(buf.first_buffered_at().is_none());
    }

    #[test]
    fn log_batch_buffer_flush_lock_serializes_full_batch_and_end_flushes() {
        let app = rune::App::new(rune::AppSpec::new(
            "test-logs",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let handle = app.handle();
        handle.update(|s, _tx| {
            s.logs.machine = Some("machine-ord".into());
            s.logs.active = true;
        });
        let buf = Arc::new(LogBatchBuffer::new("machine-ord".into()));
        let t0 = super::super::worker::now_monotonic();
        for i in 0..LOG_BATCH_MAX_LINES {
            let _ = buf.push_and_maybe_flush(test_log_line(i), t0, &handle);
        }
        let _ = buf.push_and_maybe_flush(test_log_line(LOG_BATCH_MAX_LINES), t0, &handle);
        buf.finish_into(&handle, "Stream finished".into());
        assert!(buf.first_buffered_at().is_none());
        assert!(buf.drain().is_empty());
    }

    #[test]
    fn coalesced_refresh_reruns_when_dirty_arrives_during_in_flight_read() {
        use std::sync::atomic::AtomicUsize;

        let state = Arc::new(Mutex::new(RefreshState::default()));
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let state_bg = Arc::clone(&state);
        let calls_bg = Arc::clone(&calls);
        #[expect(
            clippy::disallowed_methods,
            reason = "unit test joins this thread before returning"
        )]
        let t = std::thread::Builder::new()
            .name("test-coalesced-refresh".into())
            .spawn(move || {
                run_coalesced_refresh(&state_bg, || {
                    let n = calls_bg.fetch_add(1, Ordering::AcqRel);
                    if n == 0 {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                    }
                    true
                })
            })
            .unwrap();

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Concurrent frame arrives while read #0 is in flight; marks dirty and returns immediately.
        assert!(run_coalesced_refresh(&state, || {
            panic!("concurrent caller must coalesce instead of running read concurrently");
        }));
        release_tx.send(()).unwrap();
        assert!(t.join().unwrap());
        assert_eq!(calls.load(Ordering::Acquire), 2);
        let final_state = state.lock().unwrap();
        assert!(!final_state.in_flight);
        assert!(!final_state.dirty);
    }
}

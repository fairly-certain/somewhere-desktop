//! `forge-client-core` stream and raw-output listener bridges into Rune's `AppHandle`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rune::AppHandle;
use sw_client_core::{
    Core, Frame, OperationRecord, OutputEnd, OutputListener, StreamListener, StreamState, ViewPage,
};

use crate::backend::{
    BackendCommand, apply_merged_view_cached_guarded, update_operation_record_cached, views,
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

pub(crate) struct MultiplexedViewListener {
    pub(crate) core: Arc<Core>,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
    pub(crate) view_cache: Arc<views::ViewSnapshotCache>,
    pub(crate) controller: Arc<views::ViewRefreshController>,
}

impl StreamListener for MultiplexedViewListener {
    fn on_frame(&self, _frame: Frame) {
        self.controller.enqueue_active(&self.core);
    }

    fn on_snapshot(&self, page: ViewPage) {
        self.controller.bump_generation();
        let guard = self.controller.guard(&self.view_cache);
        match views::complete_view_page_merged(&self.core, "machines", None, page) {
            Ok(merged) => {
                if guard.is_current() {
                    apply_merged_view_cached_guarded(
                        &self.app,
                        "machines",
                        None,
                        None,
                        &merged,
                        &self.view_cache,
                        Some(guard),
                    );
                }
            }
            Err(_) => {
                if guard.is_current() {
                    drop(self.worker_tx.send(BackendCommand::RefreshView {
                        view_name: "machines".into(),
                        attempt: 0,
                    }));
                }
            }
        }
        // Hydrate every other active view off the SSE thread so connect and resnapshot
        // refresh the full shell + any activated section views without stalling reads.
        self.controller.enqueue_other_active(&self.core, "machines");
    }

    fn on_operation(&self, _operation: OperationRecord) {}

    fn on_state(&self, state: StreamState) {
        let app = self.app.clone();
        match state {
            StreamState::Connected { .. } => {
                self.controller.record_sub_connected();
                self.view_cache.set_daemon_connected(true);
                app.update_if(|s, _tx| super::daemon_connected_changed(s));
                // Resume-from-cursor reconnects may skip `on_snapshot`, so always hydrate every
                // active view (including sections activated while disconnected).
                self.controller.enqueue_active(&self.core);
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
            StreamState::Ended { reason } => {
                self.view_cache.set_daemon_connected(false);
                self.view_cache.clear();
                self.controller.bump_generation();
                let retry_views = if reason != "cancelled" {
                    self.controller
                        .record_sub_failed(super::worker::now_monotonic());
                    self.controller.active_views()
                } else {
                    Vec::new()
                };
                let worker_tx = self.worker_tx.clone();
                // ast-grep-ignore: no-unconditional-ui-update -- event stream failure transitions app to offline state
                app.update(move |s, _tx| {
                    super::daemon_offline(s);
                });
                for view_name in retry_views {
                    drop(worker_tx.send(BackendCommand::RefreshView {
                        view_name: view_name.to_owned(),
                        attempt: 0,
                    }));
                }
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
        // ast-grep-ignore: no-unconditional-ui-update -- operation SSE frame updates live op stage/state/error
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
                .is_none(),
            "older scoped cursor dmn:1:11 must be rejected after dmn:1:12 committed"
        );

        // Invalidate fences in-flight claims and allows the winning signature to apply again.
        let mut meta_a3 = merged_a2.meta.clone();
        meta_a3.cursor = Some("dmn:1:13".into());
        let inflight = cache
            .claim("machines", None, None, &meta_a3, merged_a2.body_hash)
            .expect("newer in-flight claim before invalidate");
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

    fn make_listener_fixture() -> (
        tempfile::TempDir,
        MultiplexedViewListener,
        mpsc::Receiver<BackendCommand>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = crate::backend::make_core_config(
            dir.path().join("missing.sock").display().to_string(),
            &dir.path().join("store.sqlite"),
        );
        let core = Core::new(cfg).expect("open core");
        let app = rune::App::new(rune::AppSpec::new(
            "test-listener",
            (640.0, 480.0),
            AppState::default,
            crate::ui::view,
        ));
        let (worker_tx, worker_rx) = mpsc::channel();
        let view_cache = Arc::new(views::ViewSnapshotCache::default());
        let controller = Arc::new(views::ViewRefreshController::new(
            app.handle(),
            worker_tx.clone(),
            Arc::clone(&view_cache),
        ));
        let listener = MultiplexedViewListener {
            core,
            app: app.handle(),
            worker_tx,
            view_cache,
            controller,
        };
        (dir, listener, worker_rx)
    }

    #[test]
    fn connected_without_snapshot_hydrates_views_activated_while_disconnected() {
        let (_dir, listener, worker_rx) = make_listener_fixture();

        // Simulate opening Sharing while disconnected/reconnecting (no immediate read).
        let added = listener.controller.activate_views(
            views::section_live_views(crate::nav::Section::Sharing),
            None,
        );
        assert!(added.contains(&"personas"));
        assert!(worker_rx.try_recv().is_err());

        // Transition straight to Connected with ZERO on_snapshot/on_frame callbacks.
        listener.on_state(StreamState::Connected { after: None });

        let mut retried = std::collections::BTreeSet::new();
        let deadline = super::super::worker::now_monotonic() + Duration::from_secs(2);
        while super::super::worker::now_monotonic() < deadline && !retried.contains("personas") {
            match worker_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(BackendCommand::RefreshView { view_name, attempt }) => {
                    assert_eq!(attempt, 0);
                    retried.insert(view_name);
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(
            retried.contains("personas"),
            "reconnect without on_snapshot must hydrate personas activated while disconnected, saw {retried:?}"
        );
    }

    #[test]
    fn ended_stream_retries_machines_and_shell_views_unless_cancelled() {
        let (_dir, listener, worker_rx) = make_listener_fixture();

        // Intentional cancellation must NOT schedule RefreshView retries.
        listener.on_state(StreamState::Ended {
            reason: "cancelled".into(),
        });
        assert!(
            worker_rx.try_recv().is_err(),
            "cancelled stream must not emit RefreshView retries"
        );

        // Unexpected stream end must retry machines + every shell/active view.
        listener.on_state(StreamState::Ended {
            reason: "initial read failed".into(),
        });
        let mut retried = std::collections::BTreeSet::new();
        while let Ok(cmd) = worker_rx.try_recv() {
            if let BackendCommand::RefreshView { view_name, attempt } = cmd {
                assert_eq!(attempt, 0);
                retried.insert(view_name);
            }
        }
        for &view in &views::SHELL_LIVE_VIEW_NAMES {
            assert!(
                retried.contains(view),
                "unexpected stream end must schedule retry for shell view {view}, saw {retried:?}"
            );
        }
    }
}

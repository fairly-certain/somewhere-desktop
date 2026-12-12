//! `forge-client-core` stream and raw-output listener bridges into Rune's `AppHandle`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use rune::AppHandle;
use sw_client_core::{
    Core, Frame, OperationRecord, OutputEnd, OutputListener, StreamListener, StreamState, ViewPage,
};

use crate::backend::{BackendCommand, apply_view_page, update_operation_record, views};
use crate::model::DaemonStatus;
use crate::state::AppState;

use super::decode;

pub(crate) struct ViewListener {
    pub(crate) view_name: String,
    pub(crate) core: Arc<Core>,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
    pub(crate) refresh_guard: Mutex<()>,
}

impl StreamListener for ViewListener {
    fn on_frame(&self, _frame: Frame) {
        // Re-read the full server-folded View snapshot (following continuation pages) on journal
        // updates so the client never duplicates daemon projection logic or truncates at 16 KiB.
        let Ok(_guard) = self.refresh_guard.try_lock() else {
            return;
        };
        if let Ok(page) = views::read_full_view(&self.core, &self.view_name, None) {
            apply_view_page(&self.app, &self.view_name, None, page);
        }
    }

    fn on_snapshot(&self, page: ViewPage) {
        if let Ok(full) = views::complete_view_page(&self.core, &self.view_name, None, page) {
            apply_view_page(&self.app, &self.view_name, None, full);
        }
    }

    fn on_operation(&self, _operation: OperationRecord) {}

    fn on_state(&self, state: StreamState) {
        if self.view_name != "machines" {
            return;
        }
        let app = self.app.clone();
        match state {
            StreamState::Connected { .. } => {
                app.update(|s, _tx| {
                    s.daemon_status = DaemonStatus::Connected;
                });
                drop(self.worker_tx.send(BackendCommand::RefreshAuxiliaryViews));
                // Refresh the catalogue without asking for permission to register a client.
                drop(self.worker_tx.send(BackendCommand::Update(
                    super::UpdateCommand::RefreshUpdateClient,
                )));
            }
            StreamState::Reconnecting { .. } => app.update(|s, _tx| {
                s.daemon_status = DaemonStatus::Reconnecting;
            }),
            StreamState::Ended { .. } => app.update(|s, _tx| {
                s.daemon_status = DaemonStatus::Offline;
            }),
        }
    }
}

pub(crate) struct OpListener {
    pub(crate) op_id: String,
    pub(crate) app: AppHandle<AppState>,
    pub(crate) worker_tx: mpsc::Sender<BackendCommand>,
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
    ) -> Self {
        Self {
            op_id,
            app,
            worker_tx,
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
        update_operation_record(&self.app, &record);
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
    pub(crate) machine_key: String,
    pub(crate) app: AppHandle<AppState>,
}

impl OutputListener for RawLogListener {
    fn on_frame(&self, kind: String, frame: String) {
        match kind.as_str() {
            "line" => {
                if let Some(line) = decode::decode_output_line(&frame) {
                    let machine_key = self.machine_key.clone();
                    self.app.update(move |s, _tx| {
                        if s.logs.machine.as_deref() == Some(machine_key.as_str()) {
                            s.logs.push_line(line);
                        }
                    });
                }
            }
            "behind" => {
                let machine_key = self.machine_key.clone();
                self.app.update(move |s, _tx| {
                    if s.logs.machine.as_deref() == Some(machine_key.as_str()) {
                        s.logs.status_note = "Catching up from newest cursor…".into();
                    }
                });
            }
            _ => {}
        }
    }

    fn on_end(&self, end: OutputEnd) {
        let machine_key = self.machine_key.clone();
        let note = match end {
            OutputEnd::Finished => "Stream finished".into(),
            OutputEnd::Cancelled => "Stream stopped".into(),
            OutputEnd::Refused { refusal } => format!("Refused: {}", refusal.message),
            OutputEnd::Failed { error } => format!("Stream error: {error}"),
            OutputEnd::Unreachable { detail } => format!("Disconnected: {detail}"),
            OutputEnd::Malformed { detail } => format!("Malformed frame: {detail}"),
        };
        self.app.update(move |s, _tx| {
            if s.logs.machine.as_deref() == Some(machine_key.as_str()) {
                s.logs.active = false;
                s.logs.status_note = note;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

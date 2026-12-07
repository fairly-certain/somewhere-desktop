//! Dedicated owned worker thread for `/v1/devices/*` seat RPCs so multi-second Tailscale
//! handshakes never stall the primary `BackendCommand` worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use rune::AppHandle;
use sw_client_core::Core;

use super::push_notice;
use crate::state::AppState;

enum DeviceTask {
    Refresh(Arc<Core>),
    Share {
        core: Arc<Core>,
        peer: String,
        edge: String,
    },
    Stop {
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    },
    Focus {
        core: Arc<Core>,
        remote: bool,
    },
    Permission {
        core: Arc<Core>,
        kind: String,
    },
    Shutdown,
}

pub(super) struct DeviceWorker {
    tx: mpsc::Sender<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DeviceWorker {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        let (tx, rx) = mpsc::channel();
        let refresh_queued = Arc::new(AtomicBool::new(false));
        let rq_thread = Arc::clone(&refresh_queued);
        #[allow(clippy::disallowed_methods)] // owned and joined in DeviceWorker::drop
        let handle = std::thread::Builder::new()
            .name("somewhere-devices-worker".into())
            .spawn(move || run_device_loop(app, rx, rq_thread))
            .ok();
        Self {
            tx,
            refresh_queued,
            handle,
        }
    }

    pub(super) fn enqueue_refresh(&self, core: Arc<Core>) {
        if self
            .refresh_queued
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && self.tx.send(DeviceTask::Refresh(core)).is_err()
        {
            self.refresh_queued.store(false, Ordering::Release);
        }
    }

    pub(super) fn enqueue_share(&self, core: Arc<Core>, peer: String, edge: String) {
        drop(self.tx.send(DeviceTask::Share { core, peer, edge }));
    }

    pub(super) fn enqueue_stop(
        &self,
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::Stop {
            core,
            peer,
            session_id,
        }));
    }

    pub(super) fn enqueue_focus(&self, core: Arc<Core>, remote: bool) {
        drop(self.tx.send(DeviceTask::Focus { core, remote }));
    }

    pub(super) fn enqueue_permission(&self, core: Arc<Core>, kind: String) {
        drop(self.tx.send(DeviceTask::Permission { core, kind }));
    }
}

impl Drop for DeviceWorker {
    fn drop(&mut self) {
        drop(self.tx.send(DeviceTask::Shutdown));
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

fn run_device_loop(
    app: AppHandle<AppState>,
    rx: mpsc::Receiver<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
) {
    while let Ok(task) = rx.recv() {
        match task {
            DeviceTask::Refresh(core) => {
                refresh_queued.store(false, Ordering::Release);
                refresh_sync(&core, &app);
            }
            DeviceTask::Share { core, peer, edge } => match core.devices_share(peer, edge, true) {
                Ok(raw) => {
                    let msg = serde_json::from_str::<serde_json::Value>(&raw)
                        .ok()
                        .and_then(|v| {
                            v.get("message")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "Mouse & keyboard sharing armed".into());
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, msg, false);
                    refresh_sync(&core, &app);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, format!("Share failed: {err}"), true);
                    refresh_sync(&core, &app);
                }
            },
            DeviceTask::Stop {
                core,
                peer,
                session_id,
            } => match core.devices_stop(peer, session_id) {
                Ok(raw) => {
                    let msg = serde_json::from_str::<serde_json::Value>(&raw)
                        .ok()
                        .and_then(|v| {
                            v.get("message")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "Mouse & keyboard sharing stopped".into());
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, msg, false);
                    refresh_sync(&core, &app);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, format!("Stop failed: {err}"), true);
                    refresh_sync(&core, &app);
                }
            },
            DeviceTask::Focus { core, remote } => match core.devices_focus(remote) {
                Ok(_) => {
                    push_notice(
                        &app,
                        if remote {
                            "Focus routed to remote peer".into()
                        } else {
                            "Focus returned to local seat".into()
                        },
                        false,
                    );
                    refresh_sync(&core, &app);
                }
                Err(err) => push_notice(&app, format!("Focus switch failed: {err}"), true),
            },
            DeviceTask::Permission { core, kind } => {
                let is_reveal = kind == "reveal";
                match core.devices_permission(kind) {
                    Ok(_) => {
                        let msg = if is_reveal {
                            "Revealed Plugged-In Agent in Finder".into()
                        } else {
                            "Opened system privacy settings for Plugged-In Agent".into()
                        };
                        push_notice(&app, msg, false);
                        refresh_sync(&core, &app);
                    }
                    Err(err) => push_notice(&app, format!("Permission action failed: {err}"), true),
                }
            }
            DeviceTask::Shutdown => break,
        }
    }
}

fn refresh_sync(core: &Core, app: &AppHandle<AppState>) {
    match core.devices_seats_json() {
        Ok(raw) => {
            app.update(move |s, _tx| {
                s.devices.apply_daemon_seats_json(&raw);
            });
        }
        Err(err) => {
            let msg = err.to_string();
            app.update(move |s, _tx| {
                s.devices.clear_on_refresh_error(msg);
            });
        }
    }
}

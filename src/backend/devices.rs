//! Dedicated owned worker thread for `/v1/devices/*` seat RPCs and the in-process zero-copy
//! GPU pinned screen viewer so multi-second Tailscale handshakes never stall the primary
//! `BackendCommand` worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use rune::{AppHandle, NativeSurface};
use sw_client_core::Core;

use super::push_notice;
use crate::screen_viewer::ActivePinnedViewer;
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
    ScreenStart {
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
    },
    ScreenStop {
        core: Option<Arc<Core>>,
        peer: Option<String>,
        session_id: Option<String>,
    },
    ScreenForceKeyframe,
    Shutdown,
}

pub(super) struct DeviceWorker {
    tx: mpsc::Sender<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DeviceWorker {
    pub(super) fn start(app: AppHandle<AppState>, surface: Option<NativeSurface>) -> Self {
        let (tx, rx) = mpsc::channel();
        let refresh_queued = Arc::new(AtomicBool::new(false));
        let rq_thread = Arc::clone(&refresh_queued);
        #[allow(clippy::disallowed_methods)] // owned and joined in DeviceWorker::drop
        let handle = std::thread::Builder::new()
            .name("somewhere-devices-worker".into())
            .spawn(move || run_device_loop(app, surface, rx, rq_thread))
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

    pub(super) fn enqueue_screen_start(
        &self,
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        source_mode: String,
        allow_input: bool,
    ) {
        drop(self.tx.send(DeviceTask::ScreenStart {
            core,
            peer,
            peer_label,
            source_mode,
            allow_input,
        }));
    }

    pub(super) fn enqueue_screen_stop(
        &self,
        core: Option<Arc<Core>>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::ScreenStop {
            core,
            peer,
            session_id,
        }));
    }

    pub(super) fn enqueue_screen_force_keyframe(&self) {
        drop(self.tx.send(DeviceTask::ScreenForceKeyframe));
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

fn should_stop_local_viewer(
    viewer: &ActivePinnedViewer,
    peer: Option<&str>,
    session_id: Option<&str>,
) -> bool {
    match (peer, session_id) {
        (None, None) => true,
        (_, Some(sid)) => viewer.session_id() == sid,
        (Some(p), None) => viewer.peer_daemon() == p,
    }
}

fn run_device_loop(
    app: AppHandle<AppState>,
    surface: Option<NativeSurface>,
    rx: mpsc::Receiver<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
) {
    let mut active_viewer: Option<ActivePinnedViewer> = None;

    while let Ok(task) = rx.recv() {
        match task {
            DeviceTask::Refresh(core) => {
                refresh_queued.store(false, Ordering::Release);
                refresh_sync(&core, &app);
            }
            DeviceTask::Share { core, peer, edge } => match core.devices_share(peer, edge, true) {
                Ok(raw) => {
                    let msg = extract_message(&raw, "Mouse & keyboard sharing armed");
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
                    let msg = extract_message(&raw, "Mouse & keyboard sharing stopped");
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
            DeviceTask::ScreenStart {
                core,
                peer,
                peer_label,
                source_mode,
                allow_input,
            } => {
                if let Some(prev) = active_viewer.take() {
                    prev.shutdown();
                    drop(prev);
                }
                if let Some(ref surf) = surface {
                    surf.clear();
                }
                let p_ui = peer.clone();
                let l_ui = peer_label.clone();
                let m_ui = source_mode.clone();
                app.update(move |s, _tx| {
                    s.devices
                        .screen_viewer
                        .begin_connecting(p_ui, l_ui, m_ui, allow_input);
                });
                match ActivePinnedViewer::start(
                    &core,
                    &app,
                    surface.clone(),
                    peer,
                    peer_label.clone(),
                    source_mode,
                    allow_input,
                ) {
                    Ok(viewer) => {
                        active_viewer = Some(viewer);
                        app.update(|s, _tx| s.devices.screen_busy = false);
                        push_notice(
                            &app,
                            format!("Screen viewer connecting to {peer_label}"),
                            false,
                        );
                        refresh_sync(&core, &app);
                    }
                    Err(err) => {
                        let err_ui = err.clone();
                        app.update(move |s, _tx| {
                            s.devices.screen_busy = false;
                            s.devices.screen_viewer.reset(Some(err_ui));
                        });
                        push_notice(&app, format!("Screen sharing failed: {err}"), true);
                        refresh_sync(&core, &app);
                    }
                }
            }
            DeviceTask::ScreenStop {
                core,
                peer,
                session_id,
            } => {
                let mut stop_peer = peer;
                let mut stop_sid = session_id;
                let stop_local = active_viewer.as_ref().is_some_and(|v| {
                    should_stop_local_viewer(v, stop_peer.as_deref(), stop_sid.as_deref())
                });
                if stop_local && let Some(prev) = active_viewer.take() {
                    if stop_peer.is_none() {
                        stop_peer = Some(prev.peer_daemon().to_owned());
                    }
                    if stop_sid.is_none() {
                        stop_sid = Some(prev.session_id().to_owned());
                    }
                    prev.shutdown();
                    drop(prev);
                    if let Some(ref surf) = surface {
                        surf.clear();
                    }
                    app.update(|s, _tx| {
                        let prev_err = s.devices.screen_viewer.error.clone();
                        s.devices.screen_viewer.reset(prev_err);
                    });
                }

                if let Some(core) = core {
                    match core.devices_screen_stop(stop_peer, stop_sid) {
                        Ok(raw) => {
                            let msg = extract_message(&raw, "Screen sharing stopped");
                            app.update(|s, _tx| s.devices.screen_busy = false);
                            push_notice(&app, msg, false);
                            refresh_sync(&core, &app);
                        }
                        Err(err) => {
                            app.update(|s, _tx| s.devices.screen_busy = false);
                            push_notice(&app, format!("Stop screen sharing failed: {err}"), true);
                            refresh_sync(&core, &app);
                        }
                    }
                } else {
                    app.update(|s, _tx| s.devices.screen_busy = false);
                    push_notice(&app, "Screen viewer stopped".into(), false);
                }
            }
            DeviceTask::ScreenForceKeyframe => {
                if let Some(ref viewer) = active_viewer {
                    viewer.force_keyframe();
                    push_notice(&app, "Requested fresh video keyframe".into(), false);
                }
            }
            DeviceTask::Shutdown => break,
        }
    }

    if let Some(viewer) = active_viewer.take() {
        viewer.shutdown();
        drop(viewer);
    }
    if let Some(ref surf) = surface {
        surf.clear();
    }
}

fn extract_message(raw: &str, fallback: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| fallback.to_owned())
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

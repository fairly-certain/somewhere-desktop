//! Dedicated single-owner background thread talking to the local `io-fabric daemon` Unix socket.
//!
//! Keeps 3-second Unix socket timeouts completely off both the Rune UI thread and the primary
//! `somewhere-core-worker` / `DeviceWorker` queues.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use plugged_in_desktop_io_fabric::{
    FabricClient, IoFabricAction, UnixFabricClient, default_socket_path, execute_action,
};
use rune::AppHandle;

use crate::state::AppState;

enum IoFabricTask {
    Poll,
    Action(IoFabricAction),
    Shutdown,
}

/// Owned background worker polling and dispatching commands to the local `io-fabric` daemon.
pub(super) struct IoFabricWorker {
    tx: mpsc::Sender<IoFabricTask>,
    pending_poll: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for IoFabricWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoFabricWorker").finish_non_exhaustive()
    }
}

impl Drop for IoFabricWorker {
    fn drop(&mut self) {
        drop(self.tx.send(IoFabricTask::Shutdown));
        if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take()
            && handle.is_finished()
        {
            drop(handle.join());
        }
    }
}

impl IoFabricWorker {
    #[must_use]
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        let (tx, rx) = mpsc::channel();
        let pending_poll = Arc::new(AtomicBool::new(false));
        let poll_flag = Arc::clone(&pending_poll);
        #[expect(
            clippy::disallowed_methods,
            reason = "home(spawn): IoFabricWorker owns its local io-fabric.sock polling thread and stops it on Drop"
        )]
        let handle = std::thread::Builder::new()
            .name("io-fabric-worker".into())
            .spawn(move || run_loop(app, rx, poll_flag))
            .ok();
        Self {
            tx,
            pending_poll,
            handle: Mutex::new(handle),
        }
    }

    /// Enqueues a coalesced status poll; no-ops if a poll is already queued or running.
    pub(super) fn enqueue_poll(&self) {
        if self
            .pending_poll
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && self.tx.send(IoFabricTask::Poll).is_err()
        {
            self.pending_poll.store(false, Ordering::Release);
        }
    }

    /// Enqueues an explicit user action against the local `io-fabric` daemon.
    pub(super) fn enqueue_action(&self, action: IoFabricAction) {
        drop(self.tx.send(IoFabricTask::Action(action)));
    }
}

fn run_loop(
    app: AppHandle<AppState>,
    rx: mpsc::Receiver<IoFabricTask>,
    pending_poll: Arc<AtomicBool>,
) {
    let client = UnixFabricClient::default_user();
    let socket_label = default_socket_path()
        .map_or_else(|| "io-fabric.sock".to_owned(), |p| p.display().to_string());
    let mut deferred = std::collections::VecDeque::new();
    while let Some(task) = deferred.pop_front().or_else(|| rx.recv().ok()) {
        match task {
            IoFabricTask::Shutdown => break,
            IoFabricTask::Poll => {
                let res = match &client {
                    Some(c) => c.status().map_err(|e| e.to_string()),
                    None => Err("Cannot resolve user io-fabric.sock path".to_owned()),
                };
                pending_poll.store(false, Ordering::Release);
                let label = socket_label.clone();
                app.update_if(move |s, _tx| {
                    if s.devices.scene_preview {
                        return false;
                    }
                    let panel = &mut s.devices.io_routing.panel;
                    let mut changed = false;
                    if panel.socket_label != label {
                        panel.socket_label = label;
                        changed = true;
                    }
                    match res {
                        Ok(status) => {
                            if panel.status.as_ref() != Some(&status) {
                                panel.status = Some(status);
                                changed = true;
                            }
                            if panel.error.take().is_some() {
                                changed = true;
                            }
                        }
                        Err(msg) => {
                            if panel.status.take().is_some() {
                                changed = true;
                            }
                            if panel.error.as_deref() != Some(msg.as_str()) {
                                panel.error = Some(msg);
                                changed = true;
                            }
                        }
                    }
                    changed
                });
            }
            IoFabricTask::Action(mut action) => {
                // Coalesce consecutive queued FocusPeer actions to the latest target (bounded and
                // stopping at the first non-focus task so ordering with Shutdown / ConnectTrusted /
                // DisconnectPeer is strictly preserved).
                if matches!(action, IoFabricAction::FocusPeer(_)) {
                    for _ in 0..64 {
                        match rx.try_recv() {
                            Ok(IoFabricTask::Action(IoFabricAction::FocusPeer(peer))) => {
                                action = IoFabricAction::FocusPeer(peer);
                            }
                            Ok(other) => {
                                deferred.push_back(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }
                let was_focus = matches!(action, IoFabricAction::FocusPeer(_));
                let outcome = match &client {
                    Some(c) => execute_action(c, &action),
                    None => Err("Cannot resolve user io-fabric.sock path".to_owned()),
                };
                let label = socket_label.clone();
                app.update_if(move |s, _tx| {
                    let routing = &mut s.devices.io_routing;
                    routing.panel.busy = false;
                    routing.panel.socket_label = label;
                    match outcome {
                        Ok((status, note)) => {
                            routing.panel.status = Some(status);
                            routing.panel.error = None;
                            routing.panel.last_action = note;
                        }
                        Err(err) => {
                            if was_focus {
                                routing.clear_kvm_focus();
                            }
                            routing.panel.error = Some(err);
                        }
                    }
                    true
                });
            }
        }
    }
}

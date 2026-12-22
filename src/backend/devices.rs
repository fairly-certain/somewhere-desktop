//! Dedicated owned worker thread for `/v1/devices/*` seat RPCs and the in-process zero-copy
//! GPU pinned screen viewer so multi-second Tailscale handshakes never stall the primary
//! `BackendCommand` worker thread.

mod agent_launch;
mod refresh;
use agent_launch::launch_local_plugged_in_agent;
use refresh::Refresh;
use std::sync::{Arc, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rune::{AppHandle, NativeSurface};
use sw_client_core::Core;

use super::devices_urgent::ActiveView;
pub(super) use super::devices_urgent::Urgent;
use super::{push_error_detailed, push_notice, worker::now_monotonic};
use crate::errors::format_core_error;
use crate::screen_viewer::ActivePinnedViewer;
use crate::screen_viewer::attempt::Attempt;
use crate::state::AppState;

// The Linux ScreenCast portal gives the host 30 seconds to approve capture.
// This watchdog bounds time until the first accepted video submission or positive frame stats
// arrive; once media flows, visible compositor presentation stays suspended while occluded.
pub(crate) const FIRST_MEDIA_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Debug)]
pub(crate) enum WatchdogAction {
    Idle,
    WaitUntil(Instant),
    Suspended,
    TimedOut(Arc<Attempt>),
}

#[derive(Debug, Default)]
pub(crate) struct StartupWatchdog {
    pending: Option<(Instant, Arc<Attempt>)>,
}

impl StartupWatchdog {
    pub(crate) fn arm(&mut self, attempt: Arc<Attempt>, now: Instant) {
        self.pending = Some((now + FIRST_MEDIA_TIMEOUT, attempt));
    }

    pub(crate) fn poll(&mut self, now: Instant, viewer_alive: bool) -> WatchdogAction {
        let Some((deadline, owner)) = self.pending.as_ref() else {
            return WatchdogAction::Idle;
        };
        if !viewer_alive || owner.cancelled() || owner.has_presented() {
            self.pending = None;
            return WatchdogAction::Idle;
        }
        if owner.has_media_progress() {
            return WatchdogAction::Suspended;
        }
        if now >= *deadline {
            let Some((_, timed_out)) = self.pending.take() else {
                return WatchdogAction::Idle;
            };
            return WatchdogAction::TimedOut(timed_out);
        }
        WatchdogAction::WaitUntil(*deadline)
    }
}

enum DeviceTask {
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
    StartLocalAgent {
        core: Option<Arc<Core>>,
    },
    ScreenStart {
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        attempt: Arc<Attempt>,
    },
    ScreenForceKeyframe,
    ScreenStress(plugged_in_protocol::StressDirective),
    ScreenExportFlightBundle,
    ReconcileCursor,
    Presleep {
        core: Arc<Core>,
        action: String,
        reason: Option<String>,
    },
    Shutdown,
}

// A warmed viewer can use the existing serial device queue directly. Publish
// only after the startup wake has been queued. Never keep a worker alive from
// the UI or run DeviceWorker::drop there.
pub(super) struct ScreenQueue(Weak<mpsc::Sender<DeviceTask>>);

impl ScreenQueue {
    pub(super) fn send(
        &self,
        urgent: &Urgent,
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        attempt: Arc<Attempt>,
    ) -> bool {
        attempt.backend_received();
        attempt.device_queued();
        if self.0.upgrade().is_some_and(|tx| {
            tx.send(DeviceTask::ScreenStart {
                core,
                peer,
                peer_label,
                attempt: attempt.clone(),
            })
            .is_ok()
        }) {
            true
        } else {
            super::worker::start_unavailable(&urgent.app, attempt);
            false
        }
    }
}

pub(super) struct DeviceWorker {
    pub(super) urgent: Arc<Urgent>,
    pub(super) network: super::network::Observer,
    tx: Arc<mpsc::Sender<DeviceTask>>,
    refresh: Refresh,
    handle: Option<JoinHandle<()>>,
}

impl DeviceWorker {
    pub(super) fn start(
        app: AppHandle<AppState>,
        surface: Option<NativeSurface>,
        urgent: Arc<Urgent>,
        socket_path: String,
    ) -> Self {
        let network = super::network::Observer::start(app.clone());
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let wake_tx = Arc::downgrade(&tx);
        let refresh = Refresh::start(app.clone());
        let control = urgent.clone();
        let rq_thread = refresh.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "DeviceWorker detaches an unfinished RPC on close"
        )]
        let handle = std::thread::Builder::new()
            .name("somewhere-devices-worker".into())
            .spawn(move || {
                run_device_loop(app, surface, rx, wake_tx, rq_thread, control, socket_path)
            })
            .ok();
        Self {
            urgent,
            network,
            tx,
            refresh,
            handle,
        }
    }

    pub(super) fn enqueue_refresh(&self, core: Arc<Core>) {
        self.refresh.request(core);
    }

    pub(super) fn refresh_after_action(&self, core: Arc<Core>) {
        self.refresh.after_action(core);
    }

    pub(super) fn enqueue_share(&self, core: Arc<Core>, peer: String, edge: String) {
        if self
            .tx
            .send(DeviceTask::Share { core, peer, edge })
            .is_err()
        {
            self.urgent
                .app
                .update(|s, _| s.devices.sharing_busy = false);
        }
    }

    pub(super) fn enqueue_stop(
        &self,
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        if self
            .tx
            .send(DeviceTask::Stop {
                core,
                peer,
                session_id,
            })
            .is_err()
        {
            self.urgent
                .app
                .update(|s, _| s.devices.sharing_busy = false);
        }
    }

    pub(super) fn enqueue_focus(&self, core: Arc<Core>, remote: bool) {
        drop(self.tx.send(DeviceTask::Focus { core, remote }));
    }

    pub(super) fn enqueue_permission(&self, core: Arc<Core>, kind: String) {
        drop(self.tx.send(DeviceTask::Permission { core, kind }));
    }

    pub(super) fn enqueue_start_local_agent(&self, core: Option<Arc<Core>>) {
        if self.tx.send(DeviceTask::StartLocalAgent { core }).is_err() {
            self.urgent
                .app
                .update(|s, _| s.devices.local_agent_starting = false);
        }
    }

    pub(super) fn screen_queue(&self) -> ScreenQueue {
        ScreenQueue(Arc::downgrade(&self.tx))
    }

    pub(super) fn enqueue_screen_force_keyframe(&self) {
        drop(self.tx.send(DeviceTask::ScreenForceKeyframe));
    }

    pub(super) fn enqueue_screen_stress(&self, directive: plugged_in_protocol::StressDirective) {
        if self.tx.send(DeviceTask::ScreenStress(directive)).is_err() {
            self.urgent.app.update(|s, _| {
                let _directive = s.devices.screen_viewer.waterfall.stop_stress();
            });
        }
    }

    pub(super) fn enqueue_screen_export_flight_bundle(&self) {
        drop(self.tx.send(DeviceTask::ScreenExportFlightBundle));
    }

    /// Queues a best-effort lifecycle `POST /v1/devices/presleep` (`sleep` / `wake`).
    pub(super) fn enqueue_presleep(&self, core: Arc<Core>, action: &str, reason: &str) {
        self.enqueue_presleep_owned(core, action.to_owned(), Some(reason.to_owned()));
    }

    pub(super) fn enqueue_presleep_owned(
        &self,
        core: Arc<Core>,
        action: String,
        reason: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::Presleep {
            core,
            action,
            reason,
        }));
    }
}

impl Drop for DeviceWorker {
    fn drop(&mut self) {
        self.urgent.close();
        drop(self.tx.send(DeviceTask::Shutdown));
        if let Some(handle) = self.handle.take()
            && handle.is_finished()
        {
            drop(handle.join());
        }
    }
}

fn handle_first_media_timeout(app: &AppHandle<AppState>, urgent: &Urgent, owner: Arc<Attempt>) {
    let waiting = owner.waiting_message();
    urgent.cancel(&owner, "first_media_timeout");
    app.update(move |state, tx| {
        let viewer = &mut state.devices.screen_viewer;
        if viewer
            .attempt
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(a, &owner))
        {
            let message = format!("Timed out viewing {}. {waiting}", viewer.peer_label);
            viewer.reset(Some(message.clone()));
            state.sync_screen_window_transparency(tx);
            state.devices.screen_busy = false;
            state.set_error(message);
        }
    });
}

type AppUpdateFn = Box<dyn FnOnce(&mut AppState, &mut rune::Tx) -> bool + Send>;

fn poll_cursor_reconcile(
    app: &AppHandle<AppState>,
    active_attempt: &mut Option<Arc<Attempt>>,
    viewer_alive: bool,
    now: Instant,
    now_us: u64,
) -> Option<Instant> {
    poll_cursor_reconcile_with(
        active_attempt,
        viewer_alive,
        now,
        now_us,
        |_| {},
        |update| app.update_if(update),
    )
}

fn poll_cursor_reconcile_with(
    active_attempt: &mut Option<Arc<Attempt>>,
    viewer_alive: bool,
    now: Instant,
    now_us: u64,
    mut before_claim: impl FnMut(u64),
    mut post_update: impl FnMut(AppUpdateFn),
) -> Option<Instant> {
    loop {
        if active_attempt
            .as_ref()
            .is_none_or(|owner| !viewer_alive || owner.cancelled())
        {
            *active_attempt = None;
            return None;
        }
        let owner = active_attempt.as_ref()?;
        let deadline_us = owner.cursor_reconcile_deadline_us()?;
        if now_us < deadline_us {
            let wait = Duration::from_micros(deadline_us - now_us).max(Duration::from_millis(1));
            return Some(now + wait);
        }
        before_claim(deadline_us);
        if owner.claim_cursor_reconcile_deadline(deadline_us) {
            let owner = Arc::clone(owner);
            post_update(Box::new(move |s, _tx| {
                let sv = &mut s.devices.screen_viewer;
                sv.owns(&owner)
                    && sv.reconcile_idle_pointer(plugged_in_media::now_monotonic_us().max(now_us))
            }));
            return None;
        }
        // Deadline changed between read and CAS (extended to a future D2, cleared, or cancelled);
        // loop and re-read so D2 is scheduled instead of stranding the worker in `rx.recv()`.
    }
}

fn run_device_loop(
    app: AppHandle<AppState>,
    surface: Option<NativeSurface>,
    rx: mpsc::Receiver<DeviceTask>,
    wake_tx: Weak<mpsc::Sender<DeviceTask>>,
    refresh: Refresh,
    urgent: Arc<Urgent>,
    socket_path: String,
) {
    let mut active_viewer = Weak::<ActivePinnedViewer>::new();
    let mut active_attempt = None::<Arc<Attempt>>;
    let mut watchdog = StartupWatchdog::default();
    loop {
        let now = now_monotonic();
        let viewer_alive = active_viewer.upgrade().is_some();
        let media_deadline = match watchdog.poll(now, viewer_alive) {
            WatchdogAction::Idle | WatchdogAction::Suspended => None,
            WatchdogAction::WaitUntil(at) => Some(at),
            WatchdogAction::TimedOut(owner) => {
                handle_first_media_timeout(&app, &urgent, owner);
                active_attempt = None;
                continue;
            }
        };
        let cursor_deadline = poll_cursor_reconcile(
            &app,
            &mut active_attempt,
            viewer_alive,
            now,
            plugged_in_media::now_monotonic_us(),
        );
        let next_deadline = [media_deadline, cursor_deadline]
            .into_iter()
            .flatten()
            .min();
        let task = if let Some(deadline) = next_deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(now_monotonic())) {
                Ok(task) => task,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        } else {
            let Ok(task) = rx.recv() else { break };
            task
        };
        match task {
            DeviceTask::Share { core, peer, edge } => match core.devices_share(peer, edge, true) {
                Ok(raw) => {
                    let msg = extract_message(&raw, "Mouse & keyboard sharing armed");
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, msg, false);
                    refresh.after_action(core);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_error_detailed(&app, format_core_error("Couldn't share mouse", &err));
                    refresh.after_action(core);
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
                    refresh.after_action(core);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_error_detailed(&app, format_core_error("Couldn't stop sharing", &err));
                    refresh.after_action(core);
                }
            },
            DeviceTask::Focus { core, remote } => match core.devices_focus(remote) {
                Ok(_) => {
                    push_notice(
                        &app,
                        if remote {
                            "Focus routed to remote peer".into()
                        } else {
                            "Keyboard and mouse returned to this computer".into()
                        },
                        false,
                    );
                    refresh.after_action(core);
                }
                Err(err) => {
                    push_error_detailed(&app, format_core_error("Couldn't switch focus", &err));
                }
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
                        refresh.after_action(core);
                    }
                    Err(err) => push_error_detailed(
                        &app,
                        format_core_error("Couldn't update permission", &err),
                    ),
                }
            }
            DeviceTask::StartLocalAgent { core } => match launch_local_plugged_in_agent() {
                Ok(msg) => {
                    app.update(|s, _tx| s.devices.local_agent_starting = false);
                    push_notice(&app, msg.to_owned(), false);
                    if let Some(core) = core {
                        refresh.after_action(core);
                    }
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.local_agent_starting = false);
                    push_error_detailed(&app, ("Couldn't start Plugged-In Agent".into(), err));
                    if let Some(core) = core {
                        refresh.after_action(core);
                    }
                }
            },
            DeviceTask::ScreenStart {
                core,
                peer,
                peer_label,
                attempt,
            } => {
                attempt.worker_started();
                if attempt.cancelled() {
                    attempt.finish("cancelled", None);
                    continue;
                }
                let result = if urgent
                    .retirement
                    .worker
                    .as_ref()
                    .is_none_or(JoinHandle::is_finished)
                {
                    Err("Local viewer retirement worker unavailable".into())
                } else {
                    ActivePinnedViewer::start(
                        &core,
                        &socket_path,
                        &app,
                        surface.clone(),
                        peer,
                        peer_label.clone(),
                        Arc::clone(&attempt),
                        |sid| urgent.granted(&attempt, sid),
                    )
                };
                match result {
                    Ok(viewer) => {
                        let wake = wake_tx.clone();
                        attempt.set_reconcile_wake(Arc::new(move || {
                            if let Some(tx) = wake.upgrade() {
                                drop(tx.send(DeviceTask::ReconcileCursor));
                            }
                        }));
                        let viewer = Arc::new(viewer);
                        active_viewer = Arc::downgrade(&viewer);
                        active_attempt = Some(attempt.clone());
                        watchdog.arm(attempt.clone(), now_monotonic());
                        urgent.install(ActiveView::new(attempt.clone(), viewer));
                        app.update(move |s, _tx| {
                            if s.devices.screen_viewer.owns(&attempt) {
                                s.devices.screen_busy = false;
                                s.set_toast(format!("Screen viewer connecting to {peer_label}"));
                            }
                        });
                    }
                    Err(err) => {
                        attempt.finish(
                            if attempt.cancelled() {
                                "cancelled"
                            } else {
                                "start_failed"
                            },
                            None,
                        );
                        app.update(move |s, tx| {
                            if s.devices.screen_viewer.owns(&attempt) {
                                s.devices.screen_busy = false;
                                s.devices.screen_viewer.reset(Some(err.clone()));
                                s.sync_screen_window_transparency(tx);
                                s.set_error(format!("Screen sharing failed: {err}"));
                            }
                        });
                    }
                }
                refresh.after_action(core);
            }
            DeviceTask::ScreenForceKeyframe => {
                if let Some(viewer) = active_viewer.upgrade() {
                    viewer.force_keyframe();
                    push_notice(&app, "Requested fresh video keyframe".into(), false);
                }
            }
            DeviceTask::ScreenStress(directive) => {
                let sent = active_viewer
                    .upgrade()
                    .is_some_and(|view| view.send_stress(directive));
                if !sent {
                    app.update(|s, _tx| {
                        let _directive = s.devices.screen_viewer.waterfall.stop_stress();
                    });
                    push_notice(
                        &app,
                        "Stress needs a live screen session with its control channel up".into(),
                        true,
                    );
                }
            }
            DeviceTask::ScreenExportFlightBundle => {
                export_flight_bundle(&app, active_viewer.upgrade().as_deref());
            }
            DeviceTask::ReconcileCursor => {}
            DeviceTask::Presleep {
                core,
                action,
                reason,
            } => presleep_sync(&core, &app, action, reason),
            DeviceTask::Shutdown => break,
        }
    }
}

/// Writes the live viewer's flight-recorder bundle next to the system temp files.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): user-requested diagnostics export of a flight-recorder JSON bundle to the temp dir"
)]
fn export_flight_bundle(app: &AppHandle<AppState>, viewer: Option<&ActivePinnedViewer>) {
    let note = match viewer.map(ActivePinnedViewer::export_flight_bundle_json) {
        None => "Flight-recorder export needs a live screen session".to_owned(),
        Some(json) => {
            let path = std::env::temp_dir().join(format!(
                "somewhere-flight-{}.json",
                viewer.map_or("session", ActivePinnedViewer::session_id)
            ));
            match std::fs::write(&path, json) {
                Ok(()) => format!("Flight-recorder bundle saved to {}", path.display()),
                Err(e) => format!("Couldn't save the flight-recorder bundle: {e}"),
            }
        }
    };
    let toast = note.clone();
    app.update(move |s, _tx| s.devices.screen_viewer.waterfall.last_export = Some(note));
    push_notice(app, toast, false);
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

/// Best-effort presleep: an offline or older `swd` (no `/v1/devices/presleep`) is ignored, so
/// app start and quit never surface an error for it.
fn presleep_sync(core: &Core, app: &AppHandle<AppState>, action: String, reason: Option<String>) {
    let Ok(raw) = core.devices_presleep(action.clone(), reason) else {
        return;
    };
    let draining = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| v.get("draining").and_then(serde_json::Value::as_bool))
        .unwrap_or_else(|| action.eq_ignore_ascii_case("sleep"));
    app.update(move |s, _tx| s.devices.local_draining = draining);
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    use super::super::devices_urgent::{MAX_URGENT_IN_FLIGHT, Request, UrgentPool};
    use super::*;
    use crate::backend::make_core_config;
    use crate::plugged_in::{DevicesState, PeerNetworkPath};

    use crate::backend::{BackendCommand, BackendHandle, SeatCommand, WorkerOwner};
    use crate::screen_input::ScreenInputSink;

    fn test_backend() -> (BackendHandle, mpsc::Receiver<BackendCommand>) {
        let app = rune::App::new(rune::AppSpec::new(
            "test",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let (tx, rx) = mpsc::channel();
        let owner = WorkerOwner {
            urgent: Arc::new(Urgent::new(app.handle())),
            tx: tx.clone(),
            thread: Mutex::new(None),
            done_rx: Mutex::new(None),
        };
        (
            BackendHandle {
                tx,
                _owner: Arc::new(owner),
            },
            rx,
        )
    }

    fn fake_view(control: &Urgent, sid: &str) -> (Arc<Attempt>, ScreenInputSink) {
        let attempt = Arc::new(Attempt::new("display".into(), true));
        let sink = ScreenInputSink::new();
        let release = sink.clone();
        control.install(ActiveView {
            attempt: attempt.clone(),
            peer: "peer".into(),
            sid: sid.into(),
            shutdown: Box::new(move |_, _| release.release_all_now()),
        });
        (attempt, sink)
    }

    #[cfg(unix)]
    use std::os::unix::net::{UnixListener, UnixStream};

    #[cfg(unix)]
    fn request(listener: &UnixListener, deadline: Instant) -> (UnixStream, String) {
        use std::io::{BufRead, BufReader};
        loop {
            assert!(
                now_monotonic() < deadline,
                "daemon request missed its deadline"
            );
            match listener.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(deadline.saturating_duration_since(now_monotonic())))
                        .unwrap();
                    let mut line = String::new();
                    BufReader::new(&socket).read_line(&mut line).unwrap();
                    return (socket, line);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
                Err(e) => panic!("accept: {e}"),
            }
        }
    }

    #[cfg(unix)]
    fn hung_backend() -> (tempfile::TempDir, UnixListener, BackendHandle) {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let core = Core::new(make_core_config(
            socket.display().to_string(),
            &dir.path().join("db"),
        ))
        .unwrap();
        let (backend, _) = test_backend();
        assert!(backend._owner.urgent.core.set(core).is_ok());
        (dir, listener, backend)
    }

    #[test]
    fn deadline_delivers_once_and_keeps_blocked_socket_in_flight() {
        let pool = UrgentPool::new();
        let (release, wait) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        pool.submit(
            Request::Keyboard,
            move || {
                wait.recv().unwrap();
                Ok(String::new())
            },
            move |answer| tx.send(answer).unwrap(),
        );
        pool.flights
            .lock()
            .unwrap()
            .get_mut(&Request::Keyboard)
            .unwrap()
            .deadline = now_monotonic();
        let _wake = pool.wake.try_send(());
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        assert!(
            pool.flights
                .lock()
                .unwrap()
                .contains_key(&Request::Keyboard)
        );
        let (tx, duplicate) = mpsc::channel();
        pool.submit(
            Request::Keyboard,
            || panic!("duplicate RPC"),
            move |r| tx.send(r).unwrap(),
        );
        assert!(
            duplicate
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("still running")
        );
        release.send(()).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_urgent_burst_is_bounded_and_coalesces_duplicate_calls() {
        let (_dir, listener, backend) = hung_backend();
        let urgent = &backend._owner.urgent;
        let gate = std::sync::Barrier::new(32);
        std::thread::scope(|scope| {
            for i in 0..32 {
                let backend = &backend;
                let gate = &gate;
                scope.spawn(move || {
                    let command = if i % 2 == 0 {
                        BackendCommand::DeviceSeat(SeatCommand::Lockdown { locked: true })
                    } else {
                        BackendCommand::DeviceScreenStop {
                            peer: None,
                            session_id: Some("same".into()),
                        }
                    };
                    gate.wait();
                    let start = now_monotonic();
                    assert!(backend.send(command));
                    assert!(start.elapsed() < Duration::from_millis(50));
                });
            }
        });
        let deadline = now_monotonic() + Duration::from_secs(2);
        let mut held: Vec<_> = (0..4).map(|_| request(&listener, deadline)).collect();
        assert_eq!(urgent.pool.flights.lock().unwrap().len(), 4);
        for i in 0..32 {
            let start = now_monotonic();
            urgent.stop(None, Some(format!("unique-{i}")));
            assert!(start.elapsed() < Duration::from_millis(50));
        }
        held.extend((4..MAX_URGENT_IN_FLIGHT).map(|_| request(&listener, deadline)));
        assert_eq!(
            urgent.pool.flights.lock().unwrap().len(),
            MAX_URGENT_IN_FLIGHT
        );
        assert_eq!(urgent.pool.workers.len(), MAX_URGENT_IN_FLIGHT);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let (tx, rx) = mpsc::channel();
        urgent.pool.submit(
            Request::Screen(Some("overflow".into())),
            || panic!("overloaded"),
            move |r| tx.send(r).unwrap(),
        );
        assert!(rx.try_recv().unwrap().unwrap_err().contains("not sent"));
    }

    #[cfg(unix)]
    #[test]
    fn stop_between_grant_and_install_retires_once_and_preserves_successor() {
        let (_dir, listener, backend) = hung_backend();
        let urgent = &backend._owner.urgent;
        let attempt = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &attempt);
        urgent.granted(&attempt, "s1");
        urgent.stop(Some("peer".into()), Some("s1".into()));
        assert!(attempt.cancelled());
        let (socket, line) = request(&listener, now_monotonic() + Duration::from_secs(2));
        assert!(line.starts_with("POST /v1/devices/screen/stop "));
        drop(socket);
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        let next = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &next);
        let sink = ScreenInputSink::new();
        let release = sink.clone();
        urgent.install(ActiveView {
            attempt,
            peer: "peer".into(),
            sid: "s1".into(),
            shutdown: Box::new(move |_, _| release.release_all_now()),
        });
        assert_eq!(sink.release_all_count(), 1);
        assert!(urgent.slots().active.is_none());
        assert!(
            urgent
                .slots()
                .pending
                .as_ref()
                .unwrap()
                .1
                .ptr_eq(&Arc::downgrade(&next))
        );
        assert!(urgent.pool.flights.lock().unwrap().is_empty());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn host_stop_completion_clears_busy_during_reverse_connection() {
        let (backend, _) = test_backend();
        let urgent = &backend._owner.urgent;
        let mut state = AppState::scene_devices_starting();
        assert!(state.devices.screen_viewer.connecting && state.devices.screen_busy);
        urgent.stop(None, Some("sid-host".into()));
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        Urgent::finish_stop(&mut state, &urgent.slots);
        assert!(!state.devices.screen_busy);
        assert!(state.devices.screen_viewer.connecting);
        let owner = state.devices.screen_viewer.attempt.clone().unwrap();
        urgent.register("peer".into(), &owner);
        state.devices.screen_busy = true;
        Urgent::finish_stop(&mut state, &urgent.slots);
        assert!(state.devices.screen_busy);
    }

    #[test]
    fn retirement_worker_owns_final_drop_after_transient_upgrade() {
        struct Probe(mpsc::Sender<String>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0
                    .send(std::thread::current().name().unwrap_or_default().into())
                    .unwrap();
            }
        }
        let (backend, _) = test_backend();
        let urgent = &backend._owner.urgent;
        let (tx, rx) = mpsc::channel();
        let viewer = Arc::new(Probe(tx));
        let weak = Arc::downgrade(&viewer);
        urgent.install(ActiveView {
            attempt: Arc::new(Attempt::new("display".into(), true)),
            peer: "peer".into(),
            sid: "s1".into(),
            shutdown: Box::new(move |retirement, drain| {
                retirement.enqueue(viewer, |_| true, drain)
            }),
        });
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let transient = weak.upgrade().unwrap();
                barrier.wait();
                barrier.wait();
                drop(transient);
            });
            barrier.wait();
            urgent.stop(None, Some("s1".into()));
            barrier.wait();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "somewhere-viewer-retirement"
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_lockdown_still_stops_hosted_screen_without_local_viewer() {
        use std::io::Write;
        let (_dir, listener, backend) = hung_backend();
        assert!(
            backend.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
                locked: true
            }))
        );
        let deadline = now_monotonic() + Duration::from_secs(2);
        let mut lines = Vec::new();
        for _ in 0..3 {
            let (mut socket, line) = request(&listener, deadline);
            socket
                .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            lines.push(line);
        }
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("POST /v1/devices/seat/lockdown "))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("POST /v1/devices/screen/stop "))
        );
    }

    #[test]
    fn closing_backend_cancels_pending_and_rejects_late_starts() {
        let (backend, queue) = test_backend();
        let start = |attempt| BackendCommand::DeviceScreenStart {
            peer: "peer".into(),
            peer_label: "Peer".into(),
            attempt,
        };
        let pending = Arc::new(Attempt::new("display".into(), false));
        assert!(backend.send(start(pending.clone())));
        backend.shutdown_bounded();
        assert!(pending.cancelled());
        let late = Arc::new(Attempt::new("display".into(), false));
        assert!(!backend.send(start(late.clone())));
        assert!(late.cancelled());
        assert_eq!(late.outcome(), Some("cancelled"));
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::DeviceScreenStart { .. })
        ));
        assert!(matches!(queue.try_recv(), Ok(BackendCommand::Shutdown)));
        assert!(queue.try_recv().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn warm_screen_start_bypasses_blocked_backend_and_device_poll() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let core = Core::new(make_core_config(
            socket.display().to_string(),
            &dir.path().join("db"),
        ))
        .unwrap();
        let (backend, queue) = test_backend();
        let urgent = &backend._owner.urgent;
        assert!(urgent.core.set(core.clone()).is_ok());
        let devices = DeviceWorker::start(
            urgent.app.clone(),
            None,
            urgent.clone(),
            socket.display().to_string(),
        );
        devices.enqueue_refresh(core.clone());
        let (blocked, line) = request(&listener, now_monotonic() + Duration::from_secs(3));
        assert!(line.starts_with("GET /v1/devices/seats "));
        for _ in 0..50 {
            devices.enqueue_refresh(core.clone());
        }
        let attempt = Arc::new(Attempt::new("display".into(), false));
        // No GPU surface. Reaching the ordinary failure path proves the
        // connection worker ran without the held socket being answered.
        assert!(urgent.screens.set(devices.screen_queue()).is_ok());
        assert!(backend.send(BackendCommand::ProbeAndRefresh));
        assert!(backend.send(BackendCommand::DeviceScreenStart {
            peer: "peer".into(),
            peer_label: "Peer".into(),
            attempt: attempt.clone(),
        }));
        let deadline = now_monotonic() + Duration::from_secs(2);
        while attempt.outcome().is_none() && now_monotonic() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(attempt.outcome(), Some("start_failed"));
        assert!(attempt.milestones().worker_us.is_some());
        assert!(attempt.milestones().request_us.is_none());
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::ProbeAndRefresh)
        ));
        assert!(queue.try_recv().is_err());

        // Conversely a queued revocation must run first, even on a warm core.
        assert!(
            backend.send(BackendCommand::DeviceSeat(SeatCommand::Revoke {
                grant_id: "grant".into(),
            }))
        );
        let pending = Arc::new(Attempt::new("display".into(), false));
        assert!(backend.send(BackendCommand::DeviceScreenStart {
            peer: "peer".into(),
            peer_label: "Peer".into(),
            attempt: pending.clone(),
        }));
        assert!(backend.send(BackendCommand::DeviceScreenCancel(pending.clone())));
        assert!(pending.cancelled());
        assert!(pending.milestones().queued_us.is_none());
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::DeviceSeat(_))
        ));
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::DeviceScreenStart { .. })
        ));
        drop(blocked);
    }

    #[cfg(unix)]
    #[test]
    fn b08_urgent_commands_bypass_blocked_refresh_and_backend_queue() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let core = Core::new(make_core_config(
            socket.display().to_string(),
            &dir.path().join("db"),
        ))
        .unwrap();
        let (backend, queue) = test_backend();
        let urgent = &backend._owner.urgent;
        assert!(urgent.core.set(core.clone()).is_ok());
        let devices = DeviceWorker::start(
            urgent.app.clone(),
            None,
            urgent.clone(),
            socket.display().to_string(),
        );
        devices.enqueue_refresh(core);
        // Keep the snapshot socket open. Nobody drains the main queue.
        let (blocked, line) = request(&listener, now_monotonic() + Duration::from_secs(3));
        assert!(line.starts_with("GET /v1/devices/seats "));
        let pending = Arc::new(Attempt::new("display".into(), true));
        assert!(backend.send(BackendCommand::DeviceScreenStart {
            peer: "peer".into(),
            peer_label: "Peer".into(),
            attempt: pending.clone()
        }));
        let deadline = now_monotonic() + Duration::from_millis(250);
        assert!(backend.send(BackendCommand::DeviceScreenCancel(pending.clone())));
        assert!(pending.cancelled());
        let (cancelled, input) = fake_view(urgent, "cancelled");
        assert!(backend.send(BackendCommand::DeviceScreenCancel(cancelled.clone())));
        assert!(cancelled.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (first, input) = fake_view(urgent, "first");
        assert!(backend.send(BackendCommand::DeviceScreenStop {
            peer: Some("peer".into()),
            session_id: Some("first".into())
        }));
        assert!(first.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (second, input) = fake_view(urgent, "second");
        let blocked_start = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &blocked_start);
        assert!(
            backend.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
                locked: true
            }))
        );
        assert!(second.cancelled());
        assert!(blocked_start.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let requests: Vec<_> = (0..6).map(|_| request(&listener, deadline)).collect();
        assert!(now_monotonic() < deadline);
        assert_eq!(
            requests
                .iter()
                .filter(|(_, l)| l.starts_with("POST /v1/devices/screen/stop "))
                .count(),
            4
        );
        assert!(
            requests
                .iter()
                .any(|(_, l)| l.starts_with("POST /v1/devices/seat/lockdown "))
        );
        assert!(
            requests
                .iter()
                .any(|(_, l)| l.starts_with("POST /v1/devices/stop "))
        );
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::DeviceScreenStart { .. })
        ));
        assert!(queue.try_recv().is_err());
        drop(devices);
        drop(blocked);
    }

    #[test]
    fn stop_and_disconnect_claim_once_and_leave_successor_live() {
        let (backend, _queue) = test_backend();
        let urgent = &backend._owner.urgent;
        let (old, input) = fake_view(urgent, "old");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                backend.send(BackendCommand::DeviceScreenCancel(old.clone()));
            });
            barrier.wait();
            backend.send(BackendCommand::DeviceScreenStop {
                peer: Some("peer".into()),
                session_id: Some("old".into()),
            });
        });
        assert!(old.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (new, next_input) = fake_view(urgent, "new");
        backend.send(BackendCommand::DeviceScreenCancel(old));
        backend.send(BackendCommand::DeviceScreenStop {
            peer: Some("peer".into()),
            session_id: Some("old".into()),
        });
        assert!(!new.cancelled());
        assert_eq!(next_input.release_all_count(), 0);
    }

    #[test]
    fn offline_clears_peers_and_reconnect_queues_one_seat_refresh() {
        let (backend, queue) = test_backend();
        let mut state = AppState::scene_devices();
        state.backend = Some(backend);
        assert!(!state.devices.federated_peers.is_empty());
        state
            .devices
            .clear_on_refresh_error("Invalid seats response".into());
        assert!(!state.devices.federated_peers.is_empty());
        crate::backend::daemon_offline(&mut state);
        assert!(state.devices.federated_peers.is_empty());
        crate::backend::daemon_connected(&mut state);
        crate::backend::daemon_connected(&mut state);
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::RefreshDeviceSeats)
        ));
        assert!(queue.try_recv().is_err());
    }

    #[test]
    fn fake_daemon_status_and_presleep_round_trip_into_devices_state() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-dev-status-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let desk = "dmn_00000000000000000000000002";
        let travel = "dmn_00000000000000000000000003";
        let seats = serde_json::json!({
            "local": { "agent_running": false },
            "peers": [
                { "daemon": desk, "display_name": "Desk", "reachable": true, "readiness": "ready" },
                { "daemon": travel, "display_name": "Travel", "reachable": true, "readiness": "needs_consent" }
            ]
        })
        .to_string();
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(&seats);
        st.local_draining = true;

        let status = core.devices_status_json().expect("fake devices status");
        st.apply_daemon_status_json(&status);
        assert!(!st.local_draining, "fake local.draining is false");
        let find = |d: &str| {
            st.federated_peers
                .iter()
                .find(|p| p.daemon == d)
                .expect("peer")
                .clone()
        };
        let desk_row = find(desk);
        assert_eq!(desk_row.network_path, PeerNetworkPath::DirectLan);
        assert!(!desk_row.draining);
        assert!(desk_row.remediation_hints.is_empty());
        let travel_row = find(travel);
        assert_eq!(
            travel_row.network_path,
            PeerNetworkPath::TailscaleDerp {
                region: "fra".into()
            }
        );
        assert!(travel_row.draining);
        assert_eq!(travel_row.remediation_hints.len(), 1);
        assert!(
            travel_row.remediation_hints[0]
                .title
                .contains("going to sleep")
        );

        for (action, draining) in [("sleep", true), ("wake", false)] {
            let raw = core
                .devices_presleep(action.into(), Some("desktop-test".into()))
                .expect("fake presleep");
            let v: serde_json::Value = serde_json::from_str(&raw).expect("presleep json");
            assert_eq!(v["action"], action);
            assert_eq!(v["draining"], draining);
        }
        assert!(
            core.devices_presleep("nap".into(), None).is_err(),
            "invalid action refused client-side"
        );
        drop(fake);
    }

    #[test]
    fn c08_occluded_stream_receiving_media_for_45s_suspends_timeout_blocks_input_and_restores_live()
    {
        let mut sv = crate::screen_viewer::ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        sv.width = 1920;
        sv.height = 1080;
        sv.error = Some("Direct LAN probe timed out; retrying Tailscale".into());

        let t0 = now_monotonic();
        let mut watchdog = StartupWatchdog::default();
        watchdog.arm(Arc::clone(&attempt), t0);
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(1), true),
            WatchdogAction::WaitUntil(at) if at == t0 + FIRST_MEDIA_TIMEOUT
        ));

        // Window is occluded while media frames arrive and decode for 45 s with zero compositor
        // presentation callbacks.
        assert!(!attempt.set_occluded(true));
        let media_t0 = plugged_in_media::now_monotonic_us();
        assert!(attempt.decoded());
        assert!(attempt.submitted(media_t0));
        assert!(!attempt.record_media_progress(media_t0 + 45_000_000));

        assert!(matches!(
            watchdog.poll(t0 + FIRST_MEDIA_TIMEOUT, true),
            WatchdogAction::Suspended
        ));
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(45), true),
            WatchdogAction::Suspended
        ));
        assert!(!attempt.cancelled());
        assert!(!attempt.has_presented());
        assert!(!sv.first_visible_frame_presented());
        assert!(
            !sv.can_send_input(),
            "remote interactive input must stay disabled while occluded with zero visible frames"
        );

        // Restoring the window presents a visible frame, transitions cleanly to live with zero
        // stale error notices, unlocks interactive input, and disarms the startup watchdog.
        assert!(attempt.present(2_701, media_t0 + 45_016_000));
        sv.mark_visible_frame_presented();
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(46), true),
            WatchdogAction::Idle
        ));
        assert!(!attempt.is_occluded());
        assert!(sv.first_visible_frame_presented());
        assert!(!sv.connecting);
        assert_eq!(sv.status_label, "Live");
        assert_eq!(sv.error, None);
        assert_eq!(sv.waiting_hint, None);
        assert!(sv.can_send_input());
    }

    #[test]
    fn c08_dead_stream_with_zero_media_triggers_35s_first_media_watchdog() {
        for occluded in [false, true] {
            let attempt = Arc::new(Attempt::new("display".into(), true));
            if occluded {
                let _prev = attempt.set_occluded(true);
            }
            let t0 = now_monotonic();
            let mut watchdog = StartupWatchdog::default();
            watchdog.arm(Arc::clone(&attempt), t0);

            assert!(matches!(
                watchdog.poll(t0 + Duration::from_secs(34), true),
                WatchdogAction::WaitUntil(at) if at == t0 + FIRST_MEDIA_TIMEOUT
            ));
            let action = watchdog.poll(t0 + FIRST_MEDIA_TIMEOUT, true);
            match action {
                WatchdogAction::TimedOut(timed_out) => {
                    assert!(Arc::ptr_eq(&timed_out, &attempt));
                }
                other => panic!("expected TimedOut for dead 0-media stream, got {other:?}"),
            }
            assert!(matches!(
                watchdog.poll(t0 + Duration::from_secs(36), true),
                WatchdogAction::Idle
            ));
        }
    }

    #[test]
    fn c08_visible_stream_occluded_for_45s_and_restored_continues_without_timeout() {
        let mut sv = crate::screen_viewer::ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        sv.width = 1920;
        sv.height = 1080;

        let t0 = now_monotonic();
        let mut watchdog = StartupWatchdog::default();
        watchdog.arm(Arc::clone(&attempt), t0);

        // Starts visible and presents frame 1.
        let media_t0 = plugged_in_media::now_monotonic_us();
        assert!(attempt.decoded());
        assert!(attempt.submitted(media_t0));
        assert!(attempt.present(1, media_t0 + 8_000));
        sv.mark_visible_frame_presented();
        assert!(sv.can_send_input());
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(1), true),
            WatchdogAction::Idle
        ));

        // Window becomes occluded for 45 s while media keeps arriving.
        assert!(!attempt.set_occluded(true));
        assert!(!attempt.record_media_progress(media_t0 + 46_000_000));
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(47), true),
            WatchdogAction::Idle
        ));
        assert!(!attempt.cancelled());
        assert!(attempt.has_presented());

        // Restoring clears occlusion cleanly with zero disconnect or error.
        assert!(attempt.set_occluded(false));
        sv.mark_visible_frame_presented();
        assert!(!attempt.is_occluded());
        assert!(sv.can_send_input());
        assert_eq!(sv.error, None);
    }

    #[test]
    fn c08_decoded_without_accepted_submission_still_times_out_at_35s() {
        let attempt = Arc::new(Attempt::new("display".into(), true));
        let t0 = now_monotonic();
        let mut watchdog = StartupWatchdog::default();
        watchdog.arm(Arc::clone(&attempt), t0);

        // Decoded frames whose `bridge.push_frame` fails never call `submitted` or
        // `record_media_progress`, so startup must stay bounded at 35 s.
        assert!(attempt.decoded());
        assert!(!attempt.has_submitted());
        assert!(!attempt.has_media_progress());
        assert!(attempt.waiting_message().contains("submit"));
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(34), true),
            WatchdogAction::WaitUntil(at) if at == t0 + FIRST_MEDIA_TIMEOUT
        ));
        assert!(matches!(
            watchdog.poll(t0 + FIRST_MEDIA_TIMEOUT, true),
            WatchdogAction::TimedOut(timed_out) if Arc::ptr_eq(&timed_out, &attempt)
        ));
    }

    #[test]
    fn c08_worker_cursor_reconciler_wakes_and_reconciles_idle_pointer_without_on_stats() {
        use plugged_in_protocol::CursorOwner;

        let setup_visible_viewer =
            |sv: &mut crate::screen_viewer::ScreenViewerState, peer: &str, host_pos: (f32, f32)| {
                let attempt = sv.begin_connecting(peer.into(), peer.into(), "display".into(), true);
                let t_present = plugged_in_media::now_monotonic_us();
                assert!(attempt.submitted(t_present));
                assert!(attempt.present(1, t_present + 5));
                let _cleared = sv.mark_visible_frame_presented();
                sv.width = 1920;
                sv.height = 1080;
                sv.cursor_visible = true;
                sv.cursor_owner = CursorOwner::PicrOverlay;
                sv.cursor_x = host_pos.0;
                sv.cursor_y = host_pos.1;
                let _mounted = sv.set_viewport_size([800.0, 450.0]);
                let _synced = sv.sync_cursor_offset();
                attempt
            };

        let real_app = rune::App::new(rune::AppSpec::new(
            "c08-cursor-test",
            (800.0, 600.0),
            AppState::scene_devices,
            crate::ui::view,
        ));
        let real_handle = real_app.handle();

        let mut rt = rune::Runtime::new(
            AppState::scene_devices(),
            crate::ui::view,
            (800.0, 600.0),
            rune::Env::new(true, 1.0),
        );
        let attempt =
            setup_visible_viewer(&mut rt.state.devices.screen_viewer, "maybe", (0.2, 0.3));
        let host_origin = rt.state.devices.screen_viewer.cursor_overlay_origin();
        assert_eq!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            host_origin
        );

        let (tx, rx) = mpsc::channel::<DeviceTask>();
        let tx = Arc::new(tx);
        let wake_tx = Arc::downgrade(&tx);
        attempt.set_reconcile_wake(Arc::new(move || {
            if let Some(sender) = wake_tx.upgrade() {
                drop(sender.send(DeviceTask::ReconcileCursor));
            }
        }));

        // First move arms the deadline and wakes the worker once; extending sends zero extra wakes.
        let base_us = plugged_in_media::now_monotonic_us() + 1_000_000;
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.8, 0.7, base_us);
        let d1 = attempt.cursor_reconcile_deadline_us().unwrap();
        assert_eq!(d1, base_us + 150_000);
        assert!(matches!(rx.try_recv(), Ok(DeviceTask::ReconcileCursor)));
        assert!(rx.try_recv().is_err());
        assert_ne!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            host_origin
        );

        let t0 = now_monotonic();
        let mut active = Some(Arc::clone(&attempt));
        let mut posted: Vec<AppUpdateFn> = Vec::new();
        let before = poll_cursor_reconcile_with(
            &mut active,
            true,
            t0,
            d1 - 10_000,
            |_| panic!("unexpired deadline must not attempt claim"),
            |u| posted.push(u),
        );
        assert_eq!(before, Some(t0 + Duration::from_micros(10_000)));
        assert!(posted.is_empty());

        // Deterministic Blocker 1 race: between reading expired D1 and CAS claim, a new pointer
        // move extends the deadline to future D2 (with zero new wakeups since prev == D1 != 0).
        // `poll_cursor_reconcile_with` must re-read D2 and schedule it instead of returning None.
        let mut extended = false;
        let rescheduled = poll_cursor_reconcile_with(
            &mut active,
            true,
            t0,
            d1,
            |seen| {
                assert_eq!(seen, d1);
                if !extended {
                    extended = true;
                    rt.state
                        .devices
                        .screen_viewer
                        .predict_pointer(0.85, 0.75, d1 + 10_000);
                }
            },
            |u| posted.push(u),
        );
        let d2 = attempt.cursor_reconcile_deadline_us().unwrap();
        assert_eq!(d2, d1 + 160_000);
        assert_eq!(rescheduled, Some(t0 + Duration::from_micros(d2 - d1)));
        assert!(posted.is_empty());
        assert!(
            rx.try_recv().is_err(),
            "extending an already-armed deadline must not require an extra wake message"
        );

        let drain_updates = |rt: &mut rune::Runtime<AppState>, posted: &mut Vec<AppUpdateFn>| {
            let mut any_rebuilt = false;
            for update in posted.drain(..) {
                let mut rebuilt = false;
                let _stale = rt.update_if(|s, tx| {
                    rebuilt = update(s, tx);
                    rebuilt
                });
                any_rebuilt |= rebuilt;
            }
            any_rebuilt
        };

        // Once D2 elapses (zero on_stats, zero video callbacks, zero extra messages), the worker
        // claims D2 and drains into the real Rune Runtime to reconcile cursor position & Live offset.
        let after =
            poll_cursor_reconcile_with(&mut active, true, t0, d2, |_| {}, |u| posted.push(u));
        assert_eq!(after, None);
        assert_eq!(attempt.cursor_reconcile_deadline_us(), None);
        assert_eq!(posted.len(), 1);
        assert!(
            !drain_updates(&mut rt, &mut posted),
            "position-only idle reconciliation must update Live offset without rebuilding view"
        );
        assert_eq!(
            (
                rt.state.devices.screen_viewer.cursor_x,
                rt.state.devices.screen_viewer.cursor_y,
            ),
            (0.2, 0.3)
        );
        assert_eq!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            host_origin
        );

        // Cancellation before callback delivery: queued closure must be a no-op once cancelled.
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.9, 0.8, d2 + 10_000);
        let d3 = attempt.cursor_reconcile_deadline_us().unwrap();
        let predicted_origin = rt.state.devices.screen_viewer.cursor_offset.get();
        let after_d3 =
            poll_cursor_reconcile_with(&mut active, true, t0, d3, |_| {}, |u| posted.push(u));
        assert_eq!(after_d3, None);
        assert_eq!(posted.len(), 1);
        attempt.cancel();
        assert!(!drain_updates(&mut rt, &mut posted));
        assert_eq!(
            (
                rt.state.devices.screen_viewer.cursor_x,
                rt.state.devices.screen_viewer.cursor_y,
            ),
            (0.9, 0.8),
            "cancelled attempt callback must not mutate viewer state after cancellation"
        );
        assert_eq!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            predicted_origin
        );
        assert_eq!(
            poll_cursor_reconcile(&real_handle, &mut active, true, t0, d3 + 1_000),
            None
        );
        assert!(active.is_none());

        // Replacement attempt ownership: a stale queued closure from `first` must not touch
        // `second`'s cursor state, while `second` reconciles cleanly on its own deadline.
        let first =
            setup_visible_viewer(&mut rt.state.devices.screen_viewer, "peer1", (0.15, 0.25));
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.75, 0.65, d3 + 20_000);
        let d4 = first.cursor_reconcile_deadline_us().unwrap();
        let mut active_first = Some(Arc::clone(&first));
        assert_eq!(
            poll_cursor_reconcile_with(
                &mut active_first,
                true,
                t0,
                d4,
                |_| {},
                |u| {
                    posted.push(u);
                }
            ),
            None
        );
        assert_eq!(posted.len(), 1);

        let second = setup_visible_viewer(&mut rt.state.devices.screen_viewer, "peer2", (0.4, 0.4));
        let second_host_origin = rt.state.devices.screen_viewer.cursor_overlay_origin();
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.6, 0.6, d4 + 10_000);
        let second_pred_origin = rt.state.devices.screen_viewer.cursor_offset.get();
        let d5 = second.cursor_reconcile_deadline_us().unwrap();

        // Drain the stale `first` closure while `second` owns the UI: must be ignored.
        assert!(!drain_updates(&mut rt, &mut posted));
        assert_eq!(
            (
                rt.state.devices.screen_viewer.cursor_x,
                rt.state.devices.screen_viewer.cursor_y,
            ),
            (0.6, 0.6)
        );
        assert_eq!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            second_pred_origin
        );

        // Now `second`'s own deadline reconciles cleanly.
        let mut active_second = Some(Arc::clone(&second));
        assert_eq!(
            poll_cursor_reconcile_with(
                &mut active_second,
                true,
                t0,
                d5,
                |_| {},
                |u| {
                    posted.push(u);
                }
            ),
            None
        );
        assert_eq!(posted.len(), 1);
        assert!(!drain_updates(&mut rt, &mut posted));
        assert_eq!(
            (
                rt.state.devices.screen_viewer.cursor_x,
                rt.state.devices.screen_viewer.cursor_y,
            ),
            (0.4, 0.4)
        );
        assert_eq!(
            rt.state.devices.screen_viewer.cursor_offset.get(),
            second_host_origin
        );

        // Real `poll_cursor_reconcile(&real_handle, ...)` smoke check and Weak sender disconnect.
        second.arm_cursor_reconcile(d5 + 50_000);
        assert_eq!(
            poll_cursor_reconcile(&real_handle, &mut active_second, true, t0, d5 + 50_000),
            None
        );
        assert_eq!(second.cursor_reconcile_deadline_us(), None);

        // Weak wake sender never retains the channel once the strong sender is dropped.
        let (weak_tx, weak_rx) = mpsc::channel::<DeviceTask>();
        let weak_tx = Arc::new(weak_tx);
        let weak_handle = Arc::downgrade(&weak_tx);
        second.set_reconcile_wake(Arc::new(move || {
            if let Some(sender) = weak_handle.upgrade() {
                drop(sender.send(DeviceTask::ReconcileCursor));
            }
        }));
        drop(weak_tx);
        second.arm_cursor_reconcile(d5 + 90_000);
        assert!(matches!(
            weak_rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        drop(tx);
        while rx.try_recv().is_ok() {}
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn late_stop_success_disarms_retry_after_timeout_and_reopen() {
        use crate::screen_viewer::attempt::StopConfirmation;
        use std::io::Write as _;
        let (_dir, listener, backend) = hung_backend();
        let urgent = &backend._owner.urgent;
        let (old, _) = fake_view(urgent, "slow-stop");
        let stop = || urgent.stop(Some("peer".into()), Some("slow-stop".into()));
        let key = Request::Screen(Some("slow-stop".into()));
        stop();
        let (mut socket, line) = request(&listener, now_monotonic() + Duration::from_secs(2));
        assert!(line.starts_with("POST /v1/devices/screen/stop "));
        urgent
            .pool
            .flights
            .lock()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .deadline = now_monotonic();
        let _wake = urgent.pool.wake.try_send(());
        urgent.drain_until(now_monotonic() + Duration::from_secs(2));
        assert_eq!(old.cleanup_state().stop.is_acknowledged(), Some(false));
        let (new, _) = fake_view(urgent, "new-session");
        let body = serde_json::json!({"contract_version":sw_client_core::session::CONTRACT_VERSION, "message":"Screen sharing stopped cleanly"}).to_string();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        drop(socket);
        let deadline = now_monotonic() + Duration::from_secs(2);
        while urgent.pool.flights.lock().unwrap().contains_key(&key) {
            assert!(now_monotonic() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(old.cleanup_state().stop, StopConfirmation::Confirmed);
        stop();
        assert_eq!(old.cleanup_state().attempts, 1);
        assert!(!urgent.pool.flights.lock().unwrap().contains_key(&key));
        assert!(!new.cancelled());
    }

    #[test]
    fn exact_retries_survive_reopen_and_never_cancel_the_successor() {
        let (backend, _queue) = test_backend();
        let urgent = &backend._owner.urgent;
        let mut failed = Vec::new();
        for sid in ["old-a", "old-b"] {
            let (attempt, _) = fake_view(urgent, sid);
            urgent.stop(Some("peer".into()), Some(sid.into()));
            urgent.drain_until(now_monotonic() + Duration::from_secs(3));
            assert_eq!(attempt.cleanup_state().attempts, 1);
            failed.push((sid, attempt));
        }
        let (next, _input) = fake_view(urgent, "current");
        for (sid, old) in failed {
            urgent.stop(Some("peer".into()), Some(sid.into()));
            urgent.drain_until(now_monotonic() + Duration::from_secs(3));
            assert_eq!(old.cleanup_state().attempts, 2);
            assert!(!next.cancelled());
            assert_eq!(next.cleanup_state().attempts, 0);
        }
    }

    #[test]
    fn failed_stop_owner_history_is_bounded() {
        let (backend, _queue) = test_backend();
        let urgent = &backend._owner.urgent;
        let mut owners = Vec::new();
        for index in 0..=MAX_URGENT_IN_FLIGHT {
            let sid = format!("failed-{index}");
            let (attempt, _) = fake_view(urgent, &sid);
            urgent.stop(Some("peer".into()), Some(sid));
            urgent.drain_until(now_monotonic() + Duration::from_secs(3));
            owners.push(attempt);
        }
        // UI callbacks can also hold Arc references. Check the actual owner
        // selected by a retry, independent of when Rune drains its queue.
        for index in [0, 1, MAX_URGENT_IN_FLIGHT] {
            urgent.stop(Some("peer".into()), Some(format!("failed-{index}")));
            urgent.drain_until(now_monotonic() + Duration::from_secs(3));
            assert_eq!(
                owners[index].cleanup_state().attempts,
                if index == 0 { 1 } else { 2 }
            );
        }
    }

    #[test]
    fn failed_stop_retains_attempt_owner_for_subsequent_exact_session_retry() {
        let (backend, _queue) = test_backend();
        let urgent = &backend._owner.urgent;
        let (attempt, _input) = fake_view(urgent, "sid-retry");

        // First Stop consumes `slots.active` and fails offline, saving `retryable_attempt`.
        urgent.stop(Some("peer".into()), Some("sid-retry".into()));
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        assert_eq!(attempt.cleanup_state().attempts, 1);
        assert_eq!(
            attempt.cleanup_state().stop,
            crate::screen_viewer::attempt::StopConfirmation::Failed(
                crate::screen_viewer::attempt::StopFailureKind::DaemonOffline
            )
        );

        // Retry with the same session ID must still locate the original Attempt owner.
        urgent.stop(Some("peer".into()), Some("sid-retry".into()));
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        assert_eq!(attempt.cleanup_state().attempts, 2);
        assert_eq!(
            attempt.cleanup_state().stop,
            crate::screen_viewer::attempt::StopConfirmation::Failed(
                crate::screen_viewer::attempt::StopFailureKind::DaemonOffline
            )
        );
    }
}

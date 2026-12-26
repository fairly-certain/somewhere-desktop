//! Dedicated single-owner background thread talking to the local `io-fabric daemon` Unix socket.
//!
//! Keeps 3-second Unix socket timeouts completely off both the Rune UI thread and the primary
//! `somewhere-core-worker` / `DeviceWorker` queues. Spawns lazily on demand and exits after idle.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use plugged_in_desktop_io_fabric::{
    FabricClient, IoFabricAction, UnixFabricClient, default_socket_path, execute_action,
};
use rune::AppHandle;

use crate::backend::idle_worker::{IdleWorker, IdleWorkerConfig, WorkerHandle};
use crate::state::AppState;

const IDLE_EXIT: Duration = Duration::from_secs(15);

enum IoFabricTask {
    Poll,
    Action(IoFabricAction),
}

enum IoFabricRunner {
    Live(AppHandle<AppState>),
    #[cfg(test)]
    Test {
        poll: Arc<dyn Fn() + Send + Sync>,
        action: Arc<dyn Fn(IoFabricAction) + Send + Sync>,
    },
}

const ABORT_ACTION: u8 = 1;
const ABORT_FOCUS: u8 = 2;

#[derive(Default)]
struct IoFabricQueue {
    queue: VecDeque<IoFabricTask>,
    pending_poll: bool,
    in_flight_action: bool,
    in_flight_focus: bool,
    abort_bits: Arc<AtomicU8>,
}

fn take_next_task(state: &mut IoFabricQueue, closed: bool) -> Option<IoFabricTask> {
    // Drain any accepted actions before exiting on shutdown; drop polls once closed.
    while closed && matches!(state.queue.front(), Some(IoFabricTask::Poll)) {
        drop(state.queue.pop_front());
        state.pending_poll = false;
    }
    let mut task = state.queue.pop_front()?;
    // Coalesce consecutive queued FocusPeer actions to the latest target (bounded and stopping at
    // the first non-focus task so ordering with Poll / ConnectTrusted / DisconnectPeer is preserved).
    if matches!(task, IoFabricTask::Action(IoFabricAction::FocusPeer(_))) {
        for _ in 0..64 {
            if matches!(
                state.queue.front(),
                Some(IoFabricTask::Action(IoFabricAction::FocusPeer(_)))
            ) {
                if let Some(IoFabricTask::Action(IoFabricAction::FocusPeer(peer))) =
                    state.queue.pop_front()
                {
                    task = IoFabricTask::Action(IoFabricAction::FocusPeer(peer));
                }
            } else {
                break;
            }
        }
    }
    match &task {
        IoFabricTask::Poll => {
            state.in_flight_action = false;
            state.in_flight_focus = false;
        }
        IoFabricTask::Action(act) => {
            state.in_flight_action = true;
            state.in_flight_focus = matches!(act, IoFabricAction::FocusPeer(_));
        }
    }
    Some(task)
}

fn close_queue(state: &mut IoFabricQueue) {
    // Preserve already-accepted actions in FIFO order on shutdown while dropping
    // pending status polls and keeping Drop non-blocking.
    state.queue.retain(|t| matches!(t, IoFabricTask::Action(_)));
    state.pending_poll = false;
}

fn abort_queue(state: &mut IoFabricQueue) {
    let mut bits = 0u8;
    if state.in_flight_action {
        bits |= ABORT_ACTION;
    }
    if state.in_flight_focus {
        bits |= ABORT_FOCUS;
    }
    for task in state.queue.drain(..) {
        if let IoFabricTask::Action(act) = task {
            bits |= ABORT_ACTION;
            if matches!(act, IoFabricAction::FocusPeer(_)) {
                bits |= ABORT_FOCUS;
            }
        }
    }
    state.pending_poll = false;
    state.in_flight_action = false;
    state.in_flight_focus = false;
    if bits != 0 {
        state.abort_bits.fetch_or(bits, Ordering::AcqRel);
    }
}

/// Owned background worker polling and dispatching commands to the local `io-fabric` daemon.
pub(super) struct IoFabricWorker {
    worker: IdleWorker<IoFabricQueue, IoFabricTask>,
    live_app: Option<AppHandle<AppState>>,
}

impl fmt::Debug for IoFabricWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoFabricWorker").finish_non_exhaustive()
    }
}

impl IoFabricWorker {
    #[must_use]
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        let live_app = Some(app.clone());
        Self::start_inner(IDLE_EXIT, IoFabricRunner::Live(app), live_app)
    }

    fn start_inner(
        idle_exit: Duration,
        runner: IoFabricRunner,
        live_app: Option<AppHandle<AppState>>,
    ) -> Self {
        let runner = Arc::new(runner);
        let abort_bits = Arc::new(AtomicU8::new(0));
        let initial_queue = IoFabricQueue {
            abort_bits: Arc::clone(&abort_bits),
            ..IoFabricQueue::default()
        };
        let mut worker = IdleWorker::new(
            initial_queue,
            IdleWorkerConfig {
                name: "io-fabric-worker",
                idle_exit,
                take_next: take_next_task,
                on_close: close_queue,
                on_abort: abort_queue,
            },
            move |task, handle| run_task(&runner, task, handle),
        );
        if let Some(app) = live_app.clone() {
            worker = worker.with_after_abort(move || {
                let bits = abort_bits.swap(0, Ordering::AcqRel);
                if bits & ABORT_ACTION != 0 {
                    let clear_focus = bits & ABORT_FOCUS != 0;
                    app.update_if(move |s, _tx| {
                        let routing = &mut s.devices.io_routing;
                        routing.panel.busy = false;
                        if clear_focus {
                            routing.clear_kvm_focus();
                        }
                        routing.panel.error = Some(
                            "I/O routing worker failed unexpectedly; please retry.".to_owned(),
                        );
                        true
                    });
                }
            });
        }
        Self { worker, live_app }
    }

    /// Enqueues a coalesced status poll; no-ops if a poll is already queued or running.
    pub(super) fn enqueue_poll(&self) {
        drop(self.worker.enqueue_with(
            |state| {
                if !state.pending_poll {
                    state.pending_poll = true;
                    state.queue.push_back(IoFabricTask::Poll);
                    true
                } else {
                    false
                }
            },
            |state, added_poll| {
                if added_poll {
                    if let Some(pos) = state
                        .queue
                        .iter()
                        .rposition(|t| matches!(t, IoFabricTask::Poll))
                    {
                        state.queue.remove(pos);
                    }
                    state.pending_poll = false;
                }
            },
        ));
    }

    /// Enqueues an explicit user action against the local `io-fabric` daemon.
    pub(super) fn enqueue_action(&self, action: IoFabricAction) {
        let was_focus = matches!(action, IoFabricAction::FocusPeer(_));
        let outcome = self.worker.enqueue_with(
            |state| {
                state.queue.push_back(IoFabricTask::Action(action));
            },
            |state, ()| {
                // Roll back the unstarted action so it cannot strand the UI busy or replay
                // later behind an unrelated poll.
                drop(state.queue.pop_back());
            },
        );
        if let Err(err) = outcome
            && let Some(app) = &self.live_app
        {
            let msg = format!("Cannot start io-fabric worker: {err}");
            app.update_if(move |s, _tx| {
                let routing = &mut s.devices.io_routing;
                routing.panel.busy = false;
                if was_focus {
                    routing.clear_kvm_focus();
                }
                routing.panel.error = Some(msg);
                true
            });
        }
    }

    #[cfg(test)]
    fn is_running(&self) -> bool {
        self.worker.is_running()
    }

    #[cfg(test)]
    fn spawn_count(&self) -> u64 {
        self.worker.spawn_count()
    }

    #[cfg(test)]
    fn wait_until_idle(&self, timeout: Duration) -> bool {
        self.worker.wait_until_idle(timeout)
    }
}

fn run_task(
    runner: &IoFabricRunner,
    task: IoFabricTask,
    handle: &WorkerHandle<IoFabricQueue, IoFabricTask>,
) {
    match task {
        IoFabricTask::Poll => match runner {
            IoFabricRunner::Live(app) => {
                let client = UnixFabricClient::default_user();
                let label = default_socket_path()
                    .map_or_else(|| "io-fabric.sock".to_owned(), |p| p.display().to_string());
                let res = match client {
                    Some(c) => c.status().map_err(|e| e.to_string()),
                    None => Err("Cannot resolve user io-fabric.sock path".to_owned()),
                };
                let _ = handle.with_state(|q, _| {
                    q.pending_poll = false;
                });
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
            #[cfg(test)]
            IoFabricRunner::Test { poll, .. } => {
                poll();
                let _ = handle.with_state(|q, _| {
                    q.pending_poll = false;
                });
            }
        },
        IoFabricTask::Action(action) => match runner {
            IoFabricRunner::Live(app) => {
                let client = UnixFabricClient::default_user();
                let label = default_socket_path()
                    .map_or_else(|| "io-fabric.sock".to_owned(), |p| p.display().to_string());
                let was_focus = matches!(action, IoFabricAction::FocusPeer(_));
                let outcome = match client {
                    Some(c) => execute_action(&c, &action),
                    None => Err("Cannot resolve user io-fabric.sock path".to_owned()),
                };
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
                let _ = handle.with_state(|q, _| {
                    q.in_flight_action = false;
                    q.in_flight_focus = false;
                });
            }
            #[cfg(test)]
            IoFabricRunner::Test { action: f, .. } => {
                f(action);
                let _ = handle.with_state(|q, _| {
                    q.in_flight_action = false;
                    q.in_flight_focus = false;
                });
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugged_in_desktop_io_fabric::PeerId;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn peer(name: &str) -> PeerId {
        PeerId::new(name).expect("valid peer id")
    }

    #[test]
    fn io_fabric_starts_lazy_exits_idle_and_respawns() {
        let polls = Arc::new(AtomicUsize::new(0));
        let polls_run = Arc::clone(&polls);
        let actions = Arc::new(Mutex::new(Vec::<String>::new()));
        let actions_run = Arc::clone(&actions);
        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(25),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    polls_run.fetch_add(1, Ordering::AcqRel);
                }),
                action: Arc::new(move |act| {
                    if let IoFabricAction::FocusPeer(peer) = act {
                        actions_run.lock().expect("lock").push(peer.to_string());
                    }
                }),
            },
            None,
        );

        assert_eq!(worker.spawn_count(), 0);
        assert!(!worker.is_running());

        worker.enqueue_poll();
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 1);
        assert_eq!(polls.load(Ordering::Acquire), 1);

        // Respawn cleanly after idle exit and execute action.
        worker.enqueue_action(IoFabricAction::FocusPeer(peer("peer-b")));
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 2);
        assert_eq!(*actions.lock().expect("lock"), vec!["peer-b".to_owned()]);
    }

    #[test]
    fn io_fabric_coalesces_focus_peers_without_reordering_other_tasks() {
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log_poll = Arc::clone(&log);
        let log_action = Arc::clone(&log);
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let gate_rx = Arc::new(Mutex::new(gate_rx));
        let first_action = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(25),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    log_poll.lock().expect("lock").push("poll".into());
                }),
                action: Arc::new(move |act| {
                    if first_action.swap(false, Ordering::AcqRel) {
                        entered_tx.send(()).expect("signal entered");
                        gate_rx.lock().expect("lock").recv().expect("gate release");
                    }
                    match act {
                        IoFabricAction::FocusPeer(peer) => {
                            log_action
                                .lock()
                                .expect("lock")
                                .push(format!("focus:{peer}"));
                        }
                        IoFabricAction::DisconnectPeer(peer) => {
                            log_action
                                .lock()
                                .expect("lock")
                                .push(format!("disconnect:{peer}"));
                        }
                        other => {
                            log_action
                                .lock()
                                .expect("lock")
                                .push(format!("other:{other:?}"));
                        }
                    }
                }),
            },
            None,
        );

        // Block the worker on an initial action so subsequent tasks queue with pending_poll == false.
        worker.enqueue_action(IoFabricAction::DisconnectPeer(peer("init")));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("entered");

        worker.enqueue_action(IoFabricAction::FocusPeer(peer("a")));
        worker.enqueue_action(IoFabricAction::FocusPeer(peer("b")));
        worker.enqueue_poll();
        worker.enqueue_poll(); // coalesced while first poll is queued
        worker.enqueue_action(IoFabricAction::FocusPeer(peer("c")));
        worker.enqueue_action(IoFabricAction::DisconnectPeer(peer("end")));

        gate_tx.send(()).expect("release gate");
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(
            *log.lock().expect("lock"),
            vec![
                "disconnect:init",
                "focus:b",
                "poll",
                "focus:c",
                "disconnect:end"
            ]
        );
    }

    #[test]
    fn io_fabric_concurrent_submissions_across_idle_exit_never_lose_actions() {
        let count = Arc::new(AtomicUsize::new(0));
        let count_run = Arc::clone(&count);
        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(10),
            IoFabricRunner::Test {
                poll: Arc::new(|| {}),
                action: Arc::new(move |_act| {
                    count_run.fetch_add(1, Ordering::AcqRel);
                }),
            },
            None,
        );

        std::thread::scope(|s| {
            for _ in 0..4 {
                let w = &worker;
                s.spawn(move || {
                    for _ in 0..20 {
                        w.enqueue_action(IoFabricAction::DisconnectPeer(peer("p")));
                    }
                });
            }
        });
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(count.load(Ordering::Acquire), 80);

        for expected in 81..=85 {
            worker.enqueue_action(IoFabricAction::DisconnectPeer(peer("p")));
            assert!(worker.wait_until_idle(Duration::from_secs(2)));
            assert_eq!(count.load(Ordering::Acquire), expected);
        }
        assert!(worker.spawn_count() >= 5);
    }

    #[test]
    fn io_fabric_drop_wakes_parked_worker_without_blocking() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let worker = IoFabricWorker::start_inner(
            Duration::from_secs(60),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    entered_tx.send(()).expect("signal entered");
                }),
                action: Arc::new(|_| {}),
            },
            None,
        );
        let obs = worker.worker.weak_observer();
        worker.enqueue_poll();
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("started");
        drop(worker);
        obs.wait_closed_and_idle(Duration::from_secs(2));
    }

    #[test]
    fn io_fabric_drop_drains_accepted_actions_and_skips_queued_polls() {
        let (poll_entered_tx, poll_entered_rx) = std::sync::mpsc::channel();
        let (release_poll_tx, release_poll_rx) = std::sync::mpsc::channel();
        let release_poll_rx = Arc::new(Mutex::new(release_poll_rx));
        let poll_count = Arc::new(AtomicUsize::new(0));
        let poll_count_run = Arc::clone(&poll_count);
        let ran_actions = Arc::new(Mutex::new(Vec::<String>::new()));
        let ran_actions_run = Arc::clone(&ran_actions);

        let worker = IoFabricWorker::start_inner(
            Duration::from_secs(60),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    if poll_count_run.fetch_add(1, Ordering::AcqRel) == 0 {
                        poll_entered_tx.send(()).expect("signal poll entered");
                        release_poll_rx
                            .lock()
                            .expect("lock")
                            .recv_timeout(Duration::from_secs(2))
                            .expect("release poll");
                    }
                }),
                action: Arc::new(move |act| {
                    let label = match act {
                        IoFabricAction::DisconnectPeer(p) => format!("disconnect:{p}"),
                        other => format!("{other:?}"),
                    };
                    ran_actions_run.lock().expect("lock").push(label);
                }),
            },
            None,
        );
        let obs = worker.worker.weak_observer();

        worker.enqueue_poll();
        poll_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("poll running");
        worker.enqueue_action(IoFabricAction::DisconnectPeer(peer("final-peer")));
        // Drop while poll is in flight: Drop returns immediately without blocking,
        // and the worker drains the already-accepted action before exiting.
        drop(worker);
        release_poll_tx.send(()).expect("release");

        obs.wait_closed_and_idle(Duration::from_secs(2));
        assert_eq!(
            *ran_actions.lock().expect("lock"),
            vec!["disconnect:final-peer"]
        );
        assert_eq!(poll_count.load(Ordering::Acquire), 1);
    }

    #[test]
    fn io_fabric_recovers_and_respawns_after_worker_panic() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_run = Arc::clone(&calls);
        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(25),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    if calls_run.fetch_add(1, Ordering::AcqRel) == 0 {
                        panic!("simulated io-fabric panic");
                    }
                }),
                action: Arc::new(|_| {}),
            },
            None,
        );

        worker.enqueue_poll();
        assert!(
            worker.wait_until_idle(Duration::from_secs(2)),
            "panic guard must clear running flag and pending_poll"
        );
        assert_eq!(worker.spawn_count(), 1);

        worker.enqueue_poll();
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 2);
        assert_eq!(calls.load(Ordering::Acquire), 2);
    }

    #[test]
    fn io_fabric_panic_during_poll_with_queued_focus_clears_ui_busy_and_focus_dedup() {
        let app = rune::App::new(rune::AppSpec::new(
            "test-io-panic-queued",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let handle = app.handle();
        let (poll_entered_tx, poll_entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let actions_ran = Arc::new(Mutex::new(Vec::<String>::new()));
        let actions_ran_cb = Arc::clone(&actions_ran);

        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(25),
            IoFabricRunner::Test {
                poll: Arc::new(move || {
                    poll_entered_tx.send(()).expect("poll entered");
                    release_rx
                        .lock()
                        .expect("lock")
                        .recv_timeout(Duration::from_secs(2))
                        .expect("release");
                    panic!("simulated poll panic with queued action");
                }),
                action: Arc::new(move |act| {
                    if let IoFabricAction::FocusPeer(p) = act {
                        actions_ran_cb.lock().expect("lock").push(p.to_string());
                    }
                }),
            },
            Some(handle.clone()),
        );

        let mut rt = app.headless_runtime((800.0, 600.0), rune::Env::new(true, 1.0));
        handle.update(|s, _tx| {
            s.devices.io_routing.panel.busy = true;
            s.devices.io_routing.last_kvm_focus = Some((true, "dmn_mac".to_owned()));
        });
        rt.frame(0.0);
        assert!(rt.state.devices.io_routing.panel.busy);
        assert!(rt.state.devices.io_routing.last_kvm_focus.is_some());

        worker.enqueue_poll();
        poll_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("poll blocked");
        worker.enqueue_action(IoFabricAction::FocusPeer(peer("mac")));
        release_tx.send(()).expect("release poll to panic");

        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        let deadline = crate::backend::worker::now_monotonic() + Duration::from_secs(2);
        while rt.state.devices.io_routing.panel.error.is_none()
            && crate::backend::worker::now_monotonic() < deadline
        {
            rt.frame(0.0);
            std::thread::yield_now();
        }
        assert!(!rt.state.devices.io_routing.panel.busy);
        assert_eq!(rt.state.devices.io_routing.last_kvm_focus, None);
        assert!(
            rt.state
                .devices
                .io_routing
                .panel
                .error
                .as_deref()
                .is_some_and(|e| !e.is_empty()),
            "panic recovery must surface an error notice"
        );
        assert!(
            actions_ran.lock().expect("lock").is_empty(),
            "queued focus action discarded on abort must not have run"
        );

        // Subsequent action executes cleanly after panic recovery.
        worker.enqueue_action(IoFabricAction::FocusPeer(peer("mac")));
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(*actions_ran.lock().expect("lock"), vec!["mac".to_owned()]);
    }

    #[test]
    fn io_fabric_panic_during_in_flight_action_clears_ui_busy_and_focus_dedup() {
        let app = rune::App::new(rune::AppSpec::new(
            "test-io-panic-inflight",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let handle = app.handle();
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let ran = Arc::new(Mutex::new(Vec::<String>::new()));
        let ran_cb = Arc::clone(&ran);

        let worker = IoFabricWorker::start_inner(
            Duration::from_millis(25),
            IoFabricRunner::Test {
                poll: Arc::new(|| {}),
                action: Arc::new(move |act| {
                    if first.swap(false, Ordering::AcqRel) {
                        panic!("simulated in-flight action panic");
                    }
                    if let IoFabricAction::FocusPeer(p) = act {
                        ran_cb.lock().expect("lock").push(p.to_string());
                    }
                }),
            },
            Some(handle.clone()),
        );

        let mut rt = app.headless_runtime((800.0, 600.0), rune::Env::new(true, 1.0));
        handle.update(|s, _tx| {
            s.devices.io_routing.panel.busy = true;
            s.devices.io_routing.last_kvm_focus = Some((true, "dmn_mac".to_owned()));
        });
        rt.frame(0.0);

        worker.enqueue_action(IoFabricAction::FocusPeer(peer("mac")));
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        let deadline = crate::backend::worker::now_monotonic() + Duration::from_secs(2);
        while rt.state.devices.io_routing.panel.error.is_none()
            && crate::backend::worker::now_monotonic() < deadline
        {
            rt.frame(0.0);
            std::thread::yield_now();
        }
        assert!(!rt.state.devices.io_routing.panel.busy);
        assert_eq!(rt.state.devices.io_routing.last_kvm_focus, None);
        assert!(rt.state.devices.io_routing.panel.error.is_some());

        worker.enqueue_action(IoFabricAction::FocusPeer(peer("linux")));
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(*ran.lock().expect("lock"), vec!["linux".to_owned()]);
    }
}

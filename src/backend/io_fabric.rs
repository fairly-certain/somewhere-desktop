//! Dedicated single-owner background thread talking to the local `io-fabric daemon` Unix socket.
//!
//! Keeps 3-second Unix socket timeouts completely off both the Rune UI thread and the primary
//! `somewhere-core-worker` / `DeviceWorker` queues. Spawns lazily on demand and exits after idle.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use plugged_in_desktop_io_fabric::{
    FabricClient, IoFabricAction, UnixFabricClient, default_socket_path, execute_action,
};
use rune::AppHandle;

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

#[derive(Default)]
struct IoFabricState {
    queue: VecDeque<IoFabricTask>,
    pending_poll: bool,
    running: bool,
    closed: bool,
    handle: Option<JoinHandle<()>>,
    #[cfg(test)]
    spawn_count: u64,
}

struct IoFabricShared {
    state: Mutex<IoFabricState>,
    wake: Condvar,
    idle_exit: Duration,
    runner: IoFabricRunner,
}

/// Owned background worker polling and dispatching commands to the local `io-fabric` daemon.
pub(super) struct IoFabricWorker {
    shared: Arc<IoFabricShared>,
}

impl fmt::Debug for IoFabricWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoFabricWorker").finish_non_exhaustive()
    }
}

impl Drop for IoFabricWorker {
    fn drop(&mut self) {
        let handle = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            // Preserve already-accepted actions in FIFO order on shutdown while dropping
            // pending status polls and keeping Drop non-blocking.
            state.queue.retain(|t| matches!(t, IoFabricTask::Action(_)));
            state.pending_poll = false;
            self.shared.wake.notify_all();
            state.handle.take()
        };
        if let Some(handle) = handle
            && handle.is_finished()
        {
            drop(handle.join());
        }
    }
}

impl IoFabricWorker {
    #[must_use]
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        Self::start_inner(IDLE_EXIT, IoFabricRunner::Live(app))
    }

    fn start_inner(idle_exit: Duration, runner: IoFabricRunner) -> Self {
        Self {
            shared: Arc::new(IoFabricShared {
                state: Mutex::new(IoFabricState::default()),
                wake: Condvar::new(),
                idle_exit,
                runner,
            }),
        }
    }

    fn ensure_worker_locked(
        shared: &Arc<IoFabricShared>,
        state: &mut IoFabricState,
    ) -> Result<Option<JoinHandle<()>>, std::io::Error> {
        if state.running {
            shared.wake.notify_one();
            return Ok(None);
        }
        state.running = true;
        let prev = state.handle.take();
        let worker_shared = Arc::clone(shared);
        #[expect(
            clippy::disallowed_methods,
            reason = "home(spawn): IoFabricWorker owns its local io-fabric.sock polling thread and stops it on Drop"
        )]
        let spawned = std::thread::Builder::new()
            .name("io-fabric-worker".into())
            .spawn(move || run_loop(worker_shared));
        match spawned {
            Ok(handle) => {
                state.handle = Some(handle);
                #[cfg(test)]
                {
                    state.spawn_count += 1;
                }
                Ok(prev)
            }
            Err(err) => {
                state.running = false;
                state.handle = prev;
                Err(err)
            }
        }
    }

    /// Enqueues a coalesced status poll; no-ops if a poll is already queued or running.
    pub(super) fn enqueue_poll(&self) {
        let prev = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            let added_poll = if !state.pending_poll {
                state.pending_poll = true;
                state.queue.push_back(IoFabricTask::Poll);
                true
            } else {
                false
            };
            match Self::ensure_worker_locked(&self.shared, &mut state) {
                Ok(prev) => prev,
                Err(_) => {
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
                    None
                }
            }
        };
        if let Some(prev) = prev
            && prev.is_finished()
        {
            drop(prev.join());
        }
    }

    /// Enqueues an explicit user action against the local `io-fabric` daemon.
    pub(super) fn enqueue_action(&self, action: IoFabricAction) {
        let was_focus = matches!(action, IoFabricAction::FocusPeer(_));
        let outcome = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            state.queue.push_back(IoFabricTask::Action(action));
            match Self::ensure_worker_locked(&self.shared, &mut state) {
                Ok(prev) => Ok(prev),
                Err(err) => {
                    // Roll back the unstarted action so it cannot strand the UI busy or replay
                    // later behind an unrelated poll.
                    drop(state.queue.pop_back());
                    Err(err)
                }
            }
        };
        match outcome {
            Ok(Some(prev)) if prev.is_finished() => {
                drop(prev.join());
            }
            Ok(_) => {}
            Err(err) => match &self.shared.runner {
                IoFabricRunner::Live(app) => {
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
                #[cfg(test)]
                IoFabricRunner::Test { .. } => {}
            },
        }
    }

    #[cfg(test)]
    fn is_running(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running
    }

    #[cfg(test)]
    fn spawn_count(&self) -> u64 {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spawn_count
    }

    #[cfg(test)]
    fn wait_until_idle(&self, timeout: Duration) -> bool {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while state.running {
            let (next, wait) = self
                .shared
                .wake
                .wait_timeout(state, timeout)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            if wait.timed_out() {
                break;
            }
        }
        !state.running
    }
}

fn pop_next_task(state: &mut IoFabricState) -> Option<IoFabricTask> {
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
    Some(task)
}

struct RunningGuard {
    shared: Arc<IoFabricShared>,
    active: bool,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.running = false;
        state.pending_poll = false;
        state.queue.clear();
        self.shared.wake.notify_all();
    }
}

fn run_loop(shared: Arc<IoFabricShared>) {
    let mut guard = RunningGuard {
        shared: Arc::clone(&shared),
        active: true,
    };
    let live_client = match &shared.runner {
        IoFabricRunner::Live(_) => {
            let client = UnixFabricClient::default_user();
            let socket_label = default_socket_path()
                .map_or_else(|| "io-fabric.sock".to_owned(), |p| p.display().to_string());
            Some((client, socket_label))
        }
        #[cfg(test)]
        IoFabricRunner::Test { .. } => None,
    };

    loop {
        let task = {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            // Drain any accepted actions before exiting on shutdown; drop polls once closed.
            while state.closed && matches!(state.queue.front(), Some(IoFabricTask::Poll)) {
                drop(state.queue.pop_front());
                state.pending_poll = false;
            }
            if let Some(task) = pop_next_task(&mut state) {
                task
            } else if state.closed {
                state.running = false;
                guard.active = false;
                #[cfg(test)]
                shared.wake.notify_all();
                break;
            } else {
                let (mut state, wait) = shared
                    .wake
                    .wait_timeout(state, shared.idle_exit)
                    .unwrap_or_else(PoisonError::into_inner);
                while state.closed && matches!(state.queue.front(), Some(IoFabricTask::Poll)) {
                    drop(state.queue.pop_front());
                    state.pending_poll = false;
                }
                if let Some(task) = pop_next_task(&mut state) {
                    task
                } else if state.closed || wait.timed_out() {
                    state.running = false;
                    guard.active = false;
                    #[cfg(test)]
                    shared.wake.notify_all();
                    break;
                } else {
                    continue;
                }
            }
        };

        match task {
            IoFabricTask::Poll => match &shared.runner {
                IoFabricRunner::Live(app) => {
                    let (client, socket_label) = live_client
                        .as_ref()
                        .expect("live client initialized for Live runner");
                    let res = match client {
                        Some(c) => c.status().map_err(|e| e.to_string()),
                        None => Err("Cannot resolve user io-fabric.sock path".to_owned()),
                    };
                    shared
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pending_poll = false;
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
                #[cfg(test)]
                IoFabricRunner::Test { poll, .. } => {
                    poll();
                    shared
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pending_poll = false;
                }
            },
            IoFabricTask::Action(action) => match &shared.runner {
                IoFabricRunner::Live(app) => {
                    let (client, socket_label) = live_client
                        .as_ref()
                        .expect("live client initialized for Live runner");
                    let was_focus = matches!(action, IoFabricAction::FocusPeer(_));
                    let outcome = match client {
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
                #[cfg(test)]
                IoFabricRunner::Test { action: f, .. } => {
                    f(action);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugged_in_desktop_io_fabric::PeerId;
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
        );
        let weak_shared = Arc::downgrade(&worker.shared);
        worker.enqueue_poll();
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("started");
        drop(worker);
        if let Some(shared) = weak_shared.upgrade() {
            let mut state = shared.state.lock().expect("lock");
            assert!(state.closed);
            while state.running {
                let (next, wait) = shared
                    .wake
                    .wait_timeout(state, Duration::from_secs(2))
                    .expect("wait");
                state = next;
                assert!(!wait.timed_out(), "worker failed to exit after Drop");
            }
        }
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
        );
        let weak_shared = Arc::downgrade(&worker.shared);

        worker.enqueue_poll();
        poll_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("poll running");
        worker.enqueue_action(IoFabricAction::DisconnectPeer(peer("final-peer")));
        // Drop while poll is in flight: Drop returns immediately without blocking,
        // and the worker drains the already-accepted action before exiting.
        drop(worker);
        release_poll_tx.send(()).expect("release");

        if let Some(shared) = weak_shared.upgrade() {
            let mut state = shared.state.lock().expect("lock");
            while state.running {
                let (next, wait) = shared
                    .wake
                    .wait_timeout(state, Duration::from_secs(2))
                    .expect("wait");
                state = next;
                assert!(!wait.timed_out(), "worker failed to exit after drain");
            }
        }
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
}

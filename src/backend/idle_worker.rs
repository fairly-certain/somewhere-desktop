//! Reusable single-`Mutex` + `Condvar` lazy-spawn background worker with idle exit,
//! RAII panic recovery, spawn-failure rollback, and non-blocking `Drop`.

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

/// Lifecycle policy for a single-threaded idle-exiting worker.
pub(crate) struct IdleWorkerConfig<Q, W> {
    pub(crate) name: &'static str,
    pub(crate) idle_exit: Duration,
    /// Removes the next work item to execute, given whether shutdown has started.
    ///
    /// Returning `None` when `closed` is `true` exits the worker immediately.
    /// Returning `None` when `closed` is `false` parks until wakeup or `idle_exit`.
    pub(crate) take_next: fn(&mut Q, bool) -> Option<W>,
    /// Mutates the queue when `Drop` initiates shutdown (e.g., discard polls, keep actions).
    pub(crate) on_close: fn(&mut Q),
    /// Resets in-flight/queued flags if the worker unwinds via panic.
    pub(crate) on_abort: fn(&mut Q),
}

struct WorkerState<Q> {
    queue: Q,
    running: bool,
    closed: bool,
    handle: Option<JoinHandle<()>>,
    #[cfg(test)]
    spawn_count: u64,
    #[cfg(test)]
    fail_next_spawn: bool,
}

type WorkerRunner<Q, W> = Box<dyn Fn(W, &WorkerHandle<Q, W>) + Send + Sync>;

struct WorkerShared<Q, W> {
    state: Mutex<WorkerState<Q>>,
    wake: Condvar,
    config: IdleWorkerConfig<Q, W>,
    runner: WorkerRunner<Q, W>,
    after_abort: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Weak handle handed to the worker callback so it can inspect or update queue state
/// (for example, checking cancellation generations or clearing an in-flight poll flag)
/// without extending the owning worker's lifetime.
pub(crate) struct WorkerHandle<Q, W> {
    shared: Weak<WorkerShared<Q, W>>,
}

impl<Q, W> Clone for WorkerHandle<Q, W> {
    fn clone(&self) -> Self {
        Self {
            shared: Weak::clone(&self.shared),
        }
    }
}

impl<Q, W> WorkerHandle<Q, W> {
    /// Runs `f` against `(queue, closed)` if the owning worker is still alive.
    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&mut Q, bool) -> R) -> Option<R> {
        let shared = self.shared.upgrade()?;
        let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        let closed = state.closed;
        Some(f(&mut state.queue, closed))
    }
}

/// Lazy background worker that spawns a named thread on demand, exits after `idle_exit`
/// with no pending work, recovers from panics, and never blocks `Drop`.
#[must_use = "dropping IdleWorker immediately closes its background worker"]
pub(crate) struct IdleWorker<Q: Send + 'static, W: Send + 'static> {
    shared: Arc<WorkerShared<Q, W>>,
}

impl<Q: Send + 'static, W: Send + 'static> fmt::Debug for IdleWorker<Q, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdleWorker")
            .field("name", &self.shared.config.name)
            .finish_non_exhaustive()
    }
}

impl<Q: Send + 'static, W: Send + 'static> IdleWorker<Q, W> {
    pub(crate) fn new(
        initial_queue: Q,
        config: IdleWorkerConfig<Q, W>,
        runner: impl Fn(W, &WorkerHandle<Q, W>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState {
                    queue: initial_queue,
                    running: false,
                    closed: false,
                    handle: None,
                    #[cfg(test)]
                    spawn_count: 0,
                    #[cfg(test)]
                    fail_next_spawn: false,
                }),
                wake: Condvar::new(),
                config,
                runner: Box::new(runner),
                after_abort: None,
            }),
        }
    }

    /// Registers a callback invoked after `on_abort` completes and the queue mutex is released.
    pub(crate) fn with_after_abort(mut self, f: impl Fn() + Send + Sync + 'static) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.after_abort = Some(Arc::new(f));
        }
        self
    }

    /// Runs `f` under the queue mutex without waking or spawning the worker.
    pub(crate) fn with_queue<R>(&self, f: impl FnOnce(&mut Q) -> R) -> R {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f(&mut state.queue)
    }

    /// Stages work under the queue mutex and ensures the worker thread is running.
    ///
    /// Returns `Ok(false)` if the worker is already closed (`prepare` is not called).
    /// On OS thread-spawn failure, `rollback` runs under the same mutex before returning `Err`.
    /// Any finished previous thread handle is joined outside the lock; unfinished handles are
    /// detached so callers never block on OS teardown.
    pub(crate) fn enqueue_with<R>(
        &self,
        prepare: impl FnOnce(&mut Q) -> R,
        rollback: impl FnOnce(&mut Q, R),
    ) -> Result<bool, std::io::Error> {
        let result = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return Ok(false);
            }
            let token = prepare(&mut state.queue);
            if state.running {
                self.shared.wake.notify_one();
                return Ok(true);
            }
            state.running = true;
            let prev = state.handle.take();
            let worker_shared = Arc::clone(&self.shared);
            #[cfg(test)]
            let injected_err = if state.fail_next_spawn {
                state.fail_next_spawn = false;
                Some(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "injected thread spawn failure",
                ))
            } else {
                None
            };
            #[cfg(not(test))]
            let injected_err: Option<std::io::Error> = None;
            let spawned = match injected_err {
                Some(err) => Err(err),
                None =>
                {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "home(spawn): IdleWorker owns its lazy background thread and stops it on Drop"
                    )]
                    std::thread::Builder::new()
                        .name(self.shared.config.name.into())
                        .spawn(move || run_loop(worker_shared))
                }
            };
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
                    rollback(&mut state.queue, token);
                    Err(err)
                }
            }
        };
        match result {
            Ok(Some(prev)) if prev.is_finished() => {
                drop(prev.join());
                Ok(true)
            }
            Ok(_) => Ok(true),
            Err(err) => Err(err),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running
    }

    #[cfg(test)]
    pub(crate) fn spawn_count(&self) -> u64 {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spawn_count
    }

    #[cfg(test)]
    pub(crate) fn inject_next_spawn_failure(&self) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fail_next_spawn = true;
    }

    #[cfg(test)]
    pub(crate) fn weak_observer(&self) -> WorkerObserver<Q, W> {
        WorkerObserver {
            shared: Arc::downgrade(&self.shared),
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_until_idle(&self, timeout: Duration) -> bool {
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

#[cfg(test)]
pub(crate) struct WorkerObserver<Q, W> {
    shared: Weak<WorkerShared<Q, W>>,
}

#[cfg(test)]
impl<Q, W> WorkerObserver<Q, W> {
    pub(crate) fn wait_closed_and_idle(&self, timeout: Duration) {
        if let Some(shared) = self.shared.upgrade() {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(state.closed);
            while state.running {
                let (next, wait) = shared
                    .wake
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next;
                assert!(!wait.timed_out(), "worker failed to exit after Drop");
            }
        }
    }
}

impl<Q: Send + 'static, W: Send + 'static> Drop for IdleWorker<Q, W> {
    fn drop(&mut self) {
        let handle = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            (self.shared.config.on_close)(&mut state.queue);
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

#[must_use]
struct RunningGuard<Q, W> {
    shared: Arc<WorkerShared<Q, W>>,
    active: bool,
}

impl<Q, W> Drop for RunningGuard<Q, W> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let after_abort = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.running = false;
            (self.shared.config.on_abort)(&mut state.queue);
            self.shared.wake.notify_all();
            self.shared.after_abort.as_ref().map(Arc::clone)
        };
        if let Some(f) = after_abort {
            f();
        }
    }
}

fn run_loop<Q, W>(shared: Arc<WorkerShared<Q, W>>) {
    let mut guard = RunningGuard {
        shared: Arc::clone(&shared),
        active: true,
    };
    let handle = WorkerHandle {
        shared: Arc::downgrade(&shared),
    };
    loop {
        let work = {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            let closed = state.closed;
            if let Some(item) = (shared.config.take_next)(&mut state.queue, closed) {
                item
            } else if closed {
                state.running = false;
                guard.active = false;
                shared.wake.notify_all();
                break;
            } else {
                let (mut state, wait) = shared
                    .wake
                    .wait_timeout(state, shared.config.idle_exit)
                    .unwrap_or_else(PoisonError::into_inner);
                let closed = state.closed;
                if let Some(item) = (shared.config.take_next)(&mut state.queue, closed) {
                    item
                } else if closed || wait.timed_out() {
                    state.running = false;
                    guard.active = false;
                    shared.wake.notify_all();
                    break;
                } else {
                    continue;
                }
            }
        };
        (shared.runner)(work, &handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct DrainQueue {
        items: VecDeque<(&'static str, bool)>, // (label, is_poll)
        pending_poll: bool,
        aborted: bool,
    }

    fn take_drain(q: &mut DrainQueue, closed: bool) -> Option<&'static str> {
        while closed && matches!(q.items.front(), Some((_, true))) {
            let _ = q.items.pop_front();
            q.pending_poll = false;
        }
        let (label, _) = q.items.pop_front()?;
        Some(label)
    }

    fn close_drain(q: &mut DrainQueue) {
        q.items.retain(|(_, is_poll)| !*is_poll);
        q.pending_poll = false;
    }

    fn abort_drain(q: &mut DrainQueue) {
        q.items.clear();
        q.pending_poll = false;
        q.aborted = true;
    }

    #[test]
    fn idle_worker_exits_after_idle_and_respawns_lazily() {
        let seen = Arc::new(Mutex::new(Vec::<u32>::new()));
        let seen_run = Arc::clone(&seen);
        let worker = IdleWorker::new(
            VecDeque::<u32>::new(),
            IdleWorkerConfig {
                name: "test-idle-lazy",
                idle_exit: Duration::from_millis(25),
                take_next: |q, closed| if closed { None } else { q.pop_front() },
                on_close: VecDeque::clear,
                on_abort: VecDeque::clear,
            },
            move |item, _| {
                seen_run.lock().expect("lock").push(item);
            },
        );

        assert_eq!(worker.spawn_count(), 0);
        assert!(!worker.is_running());

        assert_eq!(
            worker.enqueue_with(|q| q.push_back(1), |_, _| {}).ok(),
            Some(true)
        );
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 1);
        assert!(!worker.is_running());

        assert_eq!(
            worker.enqueue_with(|q| q.push_back(2), |_, _| {}).ok(),
            Some(true)
        );
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 2);
        assert_eq!(*seen.lock().expect("lock"), vec![1, 2]);
    }

    #[test]
    fn idle_worker_spawn_failure_rolls_back_and_allows_subsequent_work() {
        let seen = Arc::new(Mutex::new(Vec::<u32>::new()));
        let seen_run = Arc::clone(&seen);
        let rolled_back = Arc::new(AtomicUsize::new(0));
        let rolled_back_cb = Arc::clone(&rolled_back);

        let worker = IdleWorker::new(
            VecDeque::<u32>::new(),
            IdleWorkerConfig {
                name: "test-idle-spawn-fail",
                idle_exit: Duration::from_millis(25),
                take_next: |q, closed| if closed { None } else { q.pop_front() },
                on_close: VecDeque::clear,
                on_abort: VecDeque::clear,
            },
            move |item, _| {
                seen_run.lock().expect("lock").push(item);
            },
        );

        worker.inject_next_spawn_failure();
        let err = worker
            .enqueue_with(
                |q| q.push_back(99),
                |q, ()| {
                    let _ = q.pop_back();
                    rolled_back_cb.fetch_add(1, Ordering::AcqRel);
                },
            )
            .expect_err("injected spawn failure must return Err");
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(rolled_back.load(Ordering::Acquire), 1);
        assert!(!worker.is_running());
        assert_eq!(worker.spawn_count(), 0);
        assert!(worker.with_queue(|q| q.is_empty()));

        assert_eq!(
            worker.enqueue_with(|q| q.push_back(7), |_, _| {}).ok(),
            Some(true)
        );
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 1);
        assert_eq!(*seen.lock().expect("lock"), vec![7]);
    }

    #[test]
    fn idle_worker_panic_recovery_runs_on_abort_and_subsequent_work_succeeds() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_run = Arc::clone(&calls);
        let worker = IdleWorker::new(
            DrainQueue::default(),
            IdleWorkerConfig {
                name: "test-idle-panic",
                idle_exit: Duration::from_millis(25),
                take_next: take_drain,
                on_close: close_drain,
                on_abort: abort_drain,
            },
            move |label, _| {
                if calls_run.fetch_add(1, Ordering::AcqRel) == 0 && label == "boom" {
                    panic!("simulated idle worker panic");
                }
            },
        );

        assert_eq!(
            worker
                .enqueue_with(
                    |q| {
                        q.pending_poll = true;
                        q.items.push_back(("boom", true));
                        q.items.push_back(("queued-dropped", true));
                    },
                    |_, _| {},
                )
                .ok(),
            Some(true)
        );
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 1);
        assert!(worker.with_queue(|q| q.aborted && !q.pending_poll && q.items.is_empty()));

        assert_eq!(
            worker
                .enqueue_with(|q| q.items.push_back(("recover", false)), |_, _| {})
                .ok(),
            Some(true)
        );
        assert!(worker.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(worker.spawn_count(), 2);
        assert_eq!(calls.load(Ordering::Acquire), 2);
    }

    #[test]
    fn idle_worker_drop_drain_policy_keeps_actions_and_skips_polls() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let first = Arc::new(AtomicBool::new(true));
        let ran = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let ran_cb = Arc::clone(&ran);

        let worker = IdleWorker::new(
            DrainQueue::default(),
            IdleWorkerConfig {
                name: "test-idle-drain",
                idle_exit: Duration::from_secs(60),
                take_next: take_drain,
                on_close: close_drain,
                on_abort: abort_drain,
            },
            move |label, _| {
                if first.swap(false, Ordering::AcqRel) {
                    entered_tx.send(()).expect("entered");
                    release_rx
                        .lock()
                        .expect("lock")
                        .recv_timeout(Duration::from_secs(2))
                        .expect("release");
                }
                ran_cb.lock().expect("lock").push(label);
            },
        );
        let obs = worker.weak_observer();

        worker
            .enqueue_with(|q| q.items.push_back(("first-poll", true)), |_, _| {})
            .expect("enqueue first");
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first started");
        worker
            .enqueue_with(|q| q.items.push_back(("skipped-poll", true)), |_, _| {})
            .expect("enqueue poll");
        worker
            .enqueue_with(|q| q.items.push_back(("kept-action", false)), |_, _| {})
            .expect("enqueue action");

        // Drop returns immediately without blocking on first-poll.
        drop(worker);
        release_tx.send(()).expect("release");
        obs.wait_closed_and_idle(Duration::from_secs(2));

        assert_eq!(
            *ran.lock().expect("lock"),
            vec!["first-poll", "kept-action"]
        );
    }
}

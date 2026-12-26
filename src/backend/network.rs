//! A single background reader for owner-only Tailscale observations. A slow
//! LocalAPI must never queue behind, or hold up, focus changes or Stop.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::Core;

use crate::network_setup::Snapshot;
use crate::state::AppState;

const IDLE_EXIT: Duration = Duration::from_secs(15);

enum ObserverRunner {
    Live(AppHandle<AppState>),
    #[cfg(test)]
    Test(Arc<dyn Fn(Arc<Core>) + Send + Sync>),
}

impl ObserverRunner {
    fn run(&self, core: Arc<Core>) {
        match self {
            Self::Live(app) => {
                let setup = core
                    .host_tailscale_status_json()
                    .ok()
                    .and_then(|raw| Snapshot::decode(&raw));
                app.update_if(move |s, _| s.network_setup.observe_changed(setup));
            }
            #[cfg(test)]
            Self::Test(f) => f(core),
        }
    }
}

#[derive(Default)]
struct ObserverState {
    pending: Option<Arc<Core>>,
    running: bool,
    closed: bool,
    handle: Option<JoinHandle<()>>,
    #[cfg(test)]
    spawn_count: u64,
}

struct ObserverShared {
    state: Mutex<ObserverState>,
    wake: Condvar,
    idle_exit: Duration,
    runner: ObserverRunner,
}

pub(super) struct Observer {
    shared: Arc<ObserverShared>,
}

impl Observer {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        Self::start_inner(IDLE_EXIT, ObserverRunner::Live(app))
    }

    fn start_inner(idle_exit: Duration, runner: ObserverRunner) -> Self {
        Self {
            shared: Arc::new(ObserverShared {
                state: Mutex::new(ObserverState::default()),
                wake: Condvar::new(),
                idle_exit,
                runner,
            }),
        }
    }

    pub(super) fn check(&self, core: &Arc<Core>) {
        // At most one in flight plus one pending. Results are delivered in
        // order. A click revalidates the plan with a fresh read before submit.
        let prev = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            state.pending = Some(Arc::clone(core));
            if state.running {
                self.shared.wake.notify_one();
                return;
            }
            state.running = true;
            let prev = state.handle.take();
            let shared = Arc::clone(&self.shared);
            #[expect(clippy::disallowed_methods, reason = "owned and joined by Observer")]
            let spawned = std::thread::Builder::new()
                .name("somewhere-network-setup".into())
                .spawn(move || run_loop(shared));
            match spawned {
                Ok(handle) => {
                    state.handle = Some(handle);
                    #[cfg(test)]
                    {
                        state.spawn_count += 1;
                    }
                }
                Err(_) => {
                    state.running = false;
                    state.pending = None;
                }
            }
            prev
        };
        if let Some(thread) = prev
            && thread.is_finished()
        {
            drop(thread.join());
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

struct RunningGuard {
    shared: Arc<ObserverShared>,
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
        state.pending = None;
        self.shared.wake.notify_all();
    }
}

fn run_loop(shared: Arc<ObserverShared>) {
    let mut guard = RunningGuard {
        shared: Arc::clone(&shared),
        active: true,
    };
    loop {
        let core = {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                state.running = false;
                guard.active = false;
                #[cfg(test)]
                shared.wake.notify_all();
                break;
            }
            if let Some(core) = state.pending.take() {
                core
            } else {
                let (mut state, wait) = shared
                    .wake
                    .wait_timeout(state, shared.idle_exit)
                    .unwrap_or_else(PoisonError::into_inner);
                if state.closed {
                    state.running = false;
                    guard.active = false;
                    #[cfg(test)]
                    shared.wake.notify_all();
                    break;
                }
                if let Some(core) = state.pending.take() {
                    core
                } else if wait.timed_out() {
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
        shared.runner.run(core);
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let handle = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.pending = None;
            self.shared.wake.notify_all();
            state.handle.take()
        };
        if let Some(thread) = handle {
            drop(thread.join());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_core(name: &str) -> (tempfile::TempDir, Arc<Core>) {
        let dir = tempfile::Builder::new()
            .prefix(name)
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("missing.sock");
        let store = dir.path().join("desktop-core.db");
        let core = Core::new(crate::backend::make_core_config(
            sock.display().to_string(),
            &store,
        ))
        .expect("open core");
        (dir, core)
    }

    #[test]
    fn observer_starts_lazy_exits_idle_and_respawns() {
        let (_dir, core) = test_core("sw-obs-");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_run = Arc::clone(&hits);
        let observer = Observer::start_inner(
            Duration::from_millis(25),
            ObserverRunner::Test(Arc::new(move |_| {
                hits_run.fetch_add(1, Ordering::AcqRel);
            })),
        );

        assert_eq!(observer.spawn_count(), 0);
        assert!(!observer.is_running());

        observer.check(&core);
        assert!(observer.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(observer.spawn_count(), 1);
        assert_eq!(hits.load(Ordering::Acquire), 1);

        // Respawn cleanly after idle exit.
        observer.check(&core);
        assert!(observer.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(observer.spawn_count(), 2);
        assert_eq!(hits.load(Ordering::Acquire), 2);
    }

    #[test]
    fn observer_concurrent_checks_across_idle_exit_never_lose_final_work() {
        let (_dir, core) = test_core("sw-obs-conc-");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_run = Arc::clone(&hits);
        let observer = Observer::start_inner(
            Duration::from_millis(10),
            ObserverRunner::Test(Arc::new(move |_| {
                hits_run.fetch_add(1, Ordering::AcqRel);
            })),
        );

        std::thread::scope(|s| {
            for _ in 0..4 {
                let obs = &observer;
                let core = &core;
                s.spawn(move || {
                    for _ in 0..20 {
                        obs.check(core);
                    }
                });
            }
        });
        assert!(observer.wait_until_idle(Duration::from_secs(2)));
        let after_burst = hits.load(Ordering::Acquire);
        assert!(after_burst >= 1, "expected at least one check to run");

        // Every post-idle submission must execute with zero lost wakeups.
        for expected in 1..=5 {
            observer.check(&core);
            assert!(observer.wait_until_idle(Duration::from_secs(2)));
            assert_eq!(hits.load(Ordering::Acquire), after_burst + expected);
        }
        assert!(observer.spawn_count() >= 5);
    }

    #[test]
    fn observer_drop_stops_parked_and_blocked_workers_cleanly() {
        let (_dir, core) = test_core("sw-obs-drop-");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let observer = Observer::start_inner(
            Duration::from_secs(60),
            ObserverRunner::Test(Arc::new(move |_| {
                entered_tx.send(()).expect("signal entered");
            })),
        );

        // Worker runs once, then parks inside 60s idle wait; Drop must wake and join immediately.
        observer.check(&core);
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("started");
        drop(observer);
    }

    #[test]
    fn observer_recovers_and_respawns_after_worker_panic() {
        let (_dir, core) = test_core("sw-obs-panic-");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_run = Arc::clone(&calls);
        let observer = Observer::start_inner(
            Duration::from_millis(25),
            ObserverRunner::Test(Arc::new(move |_| {
                if calls_run.fetch_add(1, Ordering::AcqRel) == 0 {
                    panic!("simulated observer panic");
                }
            })),
        );

        observer.check(&core);
        assert!(
            observer.wait_until_idle(Duration::from_secs(2)),
            "panic guard must clear running flag"
        );
        assert_eq!(observer.spawn_count(), 1);

        observer.check(&core);
        assert!(observer.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(observer.spawn_count(), 2);
        assert_eq!(calls.load(Ordering::Acquire), 2);
    }
}

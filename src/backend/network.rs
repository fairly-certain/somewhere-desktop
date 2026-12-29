//! A single background reader for owner-only Tailscale observations. A slow
//! LocalAPI must never queue behind, or hold up, focus changes or Stop.

use std::sync::Arc;
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::Core;

use crate::backend::idle_worker::{IdleWorker, IdleWorkerConfig};
use crate::network_setup::Snapshot;
use crate::state::AppState;

const IDLE_EXIT: Duration = Duration::from_secs(15);

fn take_next(pending: &mut Option<Arc<Core>>, closed: bool) -> Option<Arc<Core>> {
    if closed { None } else { pending.take() }
}

fn clear_pending(pending: &mut Option<Arc<Core>>) {
    *pending = None;
}

pub(super) struct Observer {
    worker: IdleWorker<Option<Arc<Core>>, Arc<Core>>,
}

fn decode_local_tailscale_peer(raw: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let state = val.get("backend_state")?.as_str()?;
    if !state.eq_ignore_ascii_case("Running") {
        return None;
    }
    let dns_name = val.get("dns_name")?.as_str()?.trim().trim_end_matches('.');
    let first_label = dns_name.split('.').next()?;
    let sanitized = crate::ingress::sanitize_dns_label(first_label);
    (!sanitized.is_empty()).then_some(sanitized)
}

impl Observer {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        Self::start_inner(IDLE_EXIT, move |core| {
            let raw = core.host_tailscale_status_json().ok();
            let setup = raw.as_deref().and_then(Snapshot::decode);
            let local_peer = raw.as_deref().and_then(decode_local_tailscale_peer);
            app.update_if(move |s, _| {
                let mut changed = s.network_setup.observe_changed(setup);
                if s.local_tailscale_peer != local_peer {
                    s.local_tailscale_peer = local_peer;
                    changed = true;
                }
                changed
            });
        })
    }

    fn start_inner(idle_exit: Duration, run: impl Fn(Arc<Core>) + Send + Sync + 'static) -> Self {
        Self {
            worker: IdleWorker::new(
                None,
                IdleWorkerConfig {
                    name: "somewhere-network-setup",
                    idle_exit,
                    take_next,
                    on_close: clear_pending,
                    on_abort: clear_pending,
                },
                move |core, _| run(core),
            ),
        }
    }

    pub(super) fn check(&self, core: &Arc<Core>) {
        // At most one in flight plus one pending. Results are delivered in
        // order. A click revalidates the plan with a fresh read before submit.
        drop(self.worker.enqueue_with(
            |pending| {
                *pending = Some(Arc::clone(core));
            },
            |pending, ()| {
                *pending = None;
            },
        ));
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
        let observer = Observer::start_inner(Duration::from_millis(25), move |_| {
            hits_run.fetch_add(1, Ordering::AcqRel);
        });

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
        let observer = Observer::start_inner(Duration::from_millis(10), move |_| {
            hits_run.fetch_add(1, Ordering::AcqRel);
        });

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
        let observer = Observer::start_inner(Duration::from_secs(60), move |_| {
            entered_tx.send(()).expect("signal entered");
        });
        let obs = observer.worker.weak_observer();

        // Worker runs once, then parks inside 60s idle wait; Drop must wake without blocking.
        observer.check(&core);
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("started");
        drop(observer);
        obs.wait_closed_and_idle(Duration::from_secs(2));
    }

    #[test]
    fn observer_recovers_and_respawns_after_worker_panic() {
        let (_dir, core) = test_core("sw-obs-panic-");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_run = Arc::clone(&calls);
        let observer = Observer::start_inner(Duration::from_millis(25), move |_| {
            if calls_run.fetch_add(1, Ordering::AcqRel) == 0 {
                panic!("simulated observer panic");
            }
        });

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

    #[test]
    fn decode_local_tailscale_peer_requires_running_and_ignores_auth_url() {
        let running = r#"{
            "backend_state": "Running",
            "dns_name": "ActuallyMaybe-Linux.taile1200.ts.net.",
            "auth_url": "https://login.tailscale.com/a/secret"
        }"#;
        assert_eq!(
            decode_local_tailscale_peer(running).as_deref(),
            Some("actuallymaybe-linux")
        );

        let needs_login = r#"{
            "backend_state": "NeedsLogin",
            "dns_name": "actuallymaybe-linux.taile1200.ts.net."
        }"#;
        assert_eq!(decode_local_tailscale_peer(needs_login), None);
        assert_eq!(
            decode_local_tailscale_peer(r#"{"backend_state":"Running","dns_name":""}"#),
            None
        );
    }
}

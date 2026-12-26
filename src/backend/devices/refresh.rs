//! Serialise read-only device snapshots independently of viewer commands.
use super::{AppHandle, AppState, Arc, Core};
use crate::backend::idle_worker::{IdleWorker, IdleWorkerConfig, WorkerHandle};
use std::time::Duration;

const IDLE_EXIT: Duration = Duration::from_secs(15);

#[derive(Debug, Default)]
struct RefreshState {
    generation: u64,
    pending_force_gen: u64,
    pending: Option<Arc<Core>>,
}

impl RefreshState {
    fn record_action(&mut self, force: bool) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.generation = 1;
        }
        if force {
            self.pending_force_gen = self.generation;
        }
    }

    fn begin_wakeup(&mut self) -> (u64, bool) {
        let version = self.generation;
        let force = self.pending_force_gen != 0 && self.pending_force_gen == version;
        if force {
            self.pending_force_gen = 0;
        }
        (version, force)
    }

    fn is_current(&self, version: u64) -> bool {
        self.generation == version
    }
}

type RefreshJob = (Arc<Core>, u64, bool);

fn take_next_refresh(state: &mut RefreshState, closed: bool) -> Option<RefreshJob> {
    if closed {
        return None;
    }
    let core = state.pending.take()?;
    let (version, force) = state.begin_wakeup();
    Some((core, version, force))
}

fn clear_pending_refresh(state: &mut RefreshState) {
    state.pending = None;
}

// A seats snapshot can wait on several remote peers. Keep at most one
// in flight and one queued, independently of screen startup and watchdogs.
#[derive(Clone)]
pub(super) struct Refresh {
    worker: Arc<IdleWorker<RefreshState, RefreshJob>>,
}

impl Refresh {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        Self::start_inner(IDLE_EXIT, move |core, force, handle, version| {
            let check = handle.clone();
            refresh_sync(&core, &app, force, move || {
                check
                    .with_state(|st, closed| !closed && st.is_current(version))
                    .unwrap_or(false)
            });
        })
    }

    fn start_inner(
        idle_exit: Duration,
        runner: impl Fn(Arc<Core>, bool, &WorkerHandle<RefreshState, RefreshJob>, u64)
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            worker: Arc::new(IdleWorker::new(
                RefreshState::default(),
                IdleWorkerConfig {
                    name: "somewhere-device-snapshots",
                    idle_exit,
                    take_next: take_next_refresh,
                    on_close: clear_pending_refresh,
                    on_abort: clear_pending_refresh,
                },
                move |(core, version, force), handle| runner(core, force, handle, version),
            )),
        }
    }

    fn submit(&self, core: Arc<Core>, action_force: Option<bool>) {
        if let Err(err) = self.worker.enqueue_with(
            |state| {
                if let Some(force) = action_force {
                    state.record_action(force);
                }
                // A pending refresh will read the latest generation and force flag when it starts.
                state.pending = Some(core);
            },
            |state, ()| {
                state.pending = None;
            },
        ) {
            eprintln!("Cannot start device snapshot worker: {err}");
        }
    }

    pub(super) fn request(&self, core: Arc<Core>) {
        self.submit(core, None);
    }

    pub(super) fn after_action(&self, core: Arc<Core>) {
        self.after_action_with_refresh(core, true);
    }

    pub(super) fn after_action_with_refresh(&self, core: Arc<Core>, force: bool) {
        self.submit(core, Some(force));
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

/// Returns `true` only when `err` indicates an older `swd` that does not recognise
/// the `?refresh=1` query or route on `GET /v1/devices/seats`.
fn should_fallback_refresh_query(err: &sw_client_core::CoreError) -> bool {
    let sw_client_core::CoreError::Refused {
        status,
        reason,
        message,
        ..
    } = err
    else {
        return false;
    };
    if *status == 404
        || matches!(
            reason.as_deref(),
            Some("SW_UNKNOWN_ROUTE" | "SW_REQUEST_ROUTE_UNKNOWN" | "SW_REQUEST_QUERY")
        )
    {
        return true;
    }
    if *status == 400 {
        let lower = message.to_ascii_lowercase();
        return lower.contains("query") || lower.contains("refresh");
    }
    false
}

fn fetch_seats_json(core: &Core, refresh: bool) -> Result<String, Box<sw_client_core::CoreError>> {
    if refresh {
        match core.devices_seats_refresh_json() {
            Ok(raw) => Ok(raw),
            Err(err) if should_fallback_refresh_query(&err) => {
                core.devices_seats_json().map_err(Box::new)
            }
            Err(err) => Err(Box::new(err)),
        }
    } else {
        core.devices_seats_json().map_err(Box::new)
    }
}

fn refresh_sync(
    core: &Core,
    app: &AppHandle<AppState>,
    refresh: bool,
    current: impl Fn() -> bool + Send + Sync + 'static,
) {
    match fetch_seats_json(core, refresh) {
        Ok(raw) => {
            // `GET /v1/devices/status` is newer than seats: an older `swd` that refuses it
            // leaves the seats refresh intact and the route fields at their last value.
            if !current() {
                return;
            }
            let status = core
                .devices_status_json()
                .ok()
                .and_then(|s| crate::plugged_in::decode_daemon_status_json(&s));
            // `GET /v1/devices/seat/list` is Wave 6: an older `swd` keeps the last grants.
            if !current() {
                return;
            }
            let seat_list = core
                .devices_seat_list_json()
                .ok()
                .and_then(|s| crate::seat_custody::decode_seat_list_json(&s).ok());
            // Decode seats JSON (including SeatDescriptor) off the UI thread.
            let seats = crate::plugged_in::decode_daemon_seats_json(&raw);
            app.update_if(move |s, _tx| {
                if !current() {
                    return false;
                }
                if matches!(s.daemon_status, crate::model::DaemonStatus::Offline) {
                    return false;
                }
                let mut changed = s.devices.apply_daemon_poll_decoded(seats, status);
                if let Some(list) = seat_list {
                    changed |= s.devices.custody.apply_seat_list_decoded(list);
                }
                changed
            });
        }
        Err(err) => {
            let msg = err.to_string();
            let unreachable = matches!(*err, sw_client_core::CoreError::Unreachable { .. });
            app.update_if(move |s, _tx| {
                if !current() {
                    return false;
                }
                if unreachable {
                    s.devices.clear_on_daemon_offline_changed(msg)
                } else {
                    s.devices.clear_on_refresh_error_changed(msg)
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unchanged_decoded_device_polls_report_false() {
        let mut devices = crate::plugged_in::DevicesState::default();
        let seats_raw = r#"{
            "local": { "agent_running": false },
            "peers": [{ "daemon": "dmn_1", "display_name": "mac", "reachable": true, "os": "macos" }]
        }"#;
        let status_raw = r#"{
            "local": { "draining": false },
            "peers": [{ "daemon": "dmn_1", "draining": false, "network_path": { "kind": "direct_lan" } }]
        }"#;
        let list_raw = r#"{ "locked": false, "grants": [] }"#;

        let seats = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats");
        assert!(devices.apply_daemon_seats_decoded(seats.clone()));
        assert!(
            !devices.apply_daemon_seats_decoded(seats),
            "identical seats poll must not trigger UI rebuild"
        );

        let status = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status");
        assert!(devices.apply_daemon_status_decoded(status.clone()));
        assert!(
            !devices.apply_daemon_status_decoded(status),
            "identical status poll must not trigger UI rebuild"
        );

        let list = crate::seat_custody::decode_seat_list_json(list_raw).expect("list");
        assert!(
            !devices.custody.apply_seat_list_decoded(list),
            "identical seat list poll must not trigger UI rebuild"
        );
    }

    #[test]
    fn repeated_combined_seats_status_polls_and_malformed_descriptors_report_false() {
        let mut devices = crate::plugged_in::DevicesState::default();
        // Repeated combined poll where seats carries error=null/roles=[] and status overrides them.
        let seats_raw = r#"{
            "local": { "agent_running": true, "descriptor": { "bad": true } },
            "peers": [{ "daemon": "dmn_1", "display_name": "mac", "reachable": true, "roles": [], "os": "macos" }]
        }"#;
        let status_raw = r#"{
            "local": { "draining": false },
            "peers": [{
                "daemon": "dmn_1",
                "reachable": true,
                "roles": ["screen_source"],
                "error": "degraded link",
                "network_path": { "kind": "tailscale_derp", "region": "fra" }
            }]
        }"#;

        let seats1 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats1");
        let status1 = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status1");
        assert!(
            devices.apply_daemon_poll_decoded(Ok(seats1), Some(status1)),
            "first combined poll must report changed"
        );
        let seats2 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats2");
        let status2 = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status2");
        assert!(
            !devices.apply_daemon_poll_decoded(Ok(seats2), Some(status2)),
            "identical repeated combined seats+status poll must not trigger UI rebuild"
        );

        // Repeated malformed descriptor alone (standalone seats apply) must also report false.
        let seats3 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats3");
        let mut isolated = crate::plugged_in::DevicesState::default();
        assert!(isolated.apply_daemon_seats_decoded(seats3.clone()));
        assert!(
            !isolated.apply_daemon_seats_decoded(seats3),
            "repeated malformed descriptor must not trigger UI rebuild"
        );
    }

    #[test]
    fn fetch_seats_json_uses_refresh_query_when_requested() {
        use std::path::Path;
        use std::sync::Arc;
        use sw_client_core::fake::FakeDaemon;
        use sw_client_core::fixture::load_client_fixture;
        use sw_client_core::{Core, SystemClock};

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-refresh-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let _fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core = Core::new(crate::backend::make_core_config(
            sock.display().to_string(),
            &store,
        ))
        .expect("open core");

        let normal: serde_json::Value =
            serde_json::from_str(&super::fetch_seats_json(&core, false).expect("normal"))
                .expect("json");
        assert_eq!(normal["refreshed"], false);

        let fresh: serde_json::Value =
            serde_json::from_str(&super::fetch_seats_json(&core, true).expect("fresh"))
                .expect("json");
        assert_eq!(fresh["refreshed"], true);
    }

    #[test]
    fn obsolete_worker_generation_never_consumes_newer_force_refresh() {
        let mut state = super::RefreshState::default();
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);

        // Initial periodic wakeup starts on generation 0 (non-forced).
        tx.try_send(()).expect("enqueue initial");
        rx.recv().expect("dequeue initial");
        let (v0, f0) = state.begin_wakeup();
        assert_eq!((v0, f0), (0, false));
        assert!(state.is_current(v0));

        // While worker v0 is in flight, a periodic request fills sync_channel(1).
        tx.try_send(()).expect("fill channel with periodic request");

        // Then a user action arrives requesting a forced refresh; try_send drops because full.
        state.record_action(true);
        assert!(tx.try_send(()).is_err());

        // Obsolete worker v0 notices it is stale and never clears pending_force_gen.
        assert!(!state.is_current(v0));
        assert_eq!(state.pending_force_gen, 1);

        // Next wakeup dequeues the already-queued channel item and still runs forced refresh.
        rx.recv().expect("dequeue coalesced item");
        let (v1, f1) = state.begin_wakeup();
        assert_eq!((v1, f1), (1, true));
        assert!(state.is_current(v1));
        assert_eq!(state.pending_force_gen, 0);

        // A later periodic wakeup on generation 1 must not force refresh again.
        let (v1_again, f1_again) = state.begin_wakeup();
        assert_eq!((v1_again, f1_again), (1, false));

        // A newer non-forced action supersedes an unconsumed older forced action.
        state.record_action(true);
        state.record_action(false);
        let (v3, f3) = state.begin_wakeup();
        assert_eq!((v3, f3), (3, false));
    }

    #[test]
    fn fallback_classifier_only_matches_unknown_route_or_refresh_query_errors() {
        use sw_client_core::CoreError;

        let refused =
            |status: u16, code: &str, reason: Option<&str>, message: &str| CoreError::Refused {
                status,
                code: code.to_owned(),
                reason: reason.map(str::to_owned),
                message: message.to_owned(),
                hint: None,
                body: "{}".to_owned(),
            };

        // Older daemon route/query rejections fall back cleanly.
        assert!(super::should_fallback_refresh_query(&refused(
            404,
            "failed",
            Some("SW_REQUEST_ROUTE_UNKNOWN"),
            "unknown route",
        )));
        assert!(super::should_fallback_refresh_query(&refused(
            404,
            "not_found",
            Some("SW_UNKNOWN_ROUTE"),
            "not found",
        )));
        assert!(super::should_fallback_refresh_query(&refused(
            404,
            "failed",
            None,
            "swd answered 404",
        )));
        assert!(super::should_fallback_refresh_query(&refused(
            400,
            "failed",
            Some("SW_REQUEST_QUERY"),
            "unexpected query",
        )));
        assert!(super::should_fallback_refresh_query(&refused(
            400,
            "failed",
            None,
            "invalid query parameter: refresh",
        )));

        // Unreachable, auth/permission refusals, timeouts, and server errors must NOT fall back.
        assert!(!super::should_fallback_refresh_query(
            &CoreError::Unreachable {
                socket: "/tmp/sw.sock".into(),
                detail: "connection refused".into(),
            }
        ));
        assert!(!super::should_fallback_refresh_query(
            &CoreError::Protocol {
                detail: "bad json".into(),
            }
        ));
        assert!(!super::should_fallback_refresh_query(&refused(
            401,
            "unauthorized",
            Some("SW_AUTH_REQUIRED"),
            "authentication required",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            403,
            "forbidden",
            Some("SW_PERMISSION_DENIED"),
            "permission denied",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            400,
            "failed",
            Some("SW_REQUEST_DELEGATION"),
            "delegated call refused",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            408,
            "timeout",
            None,
            "request timed out",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            500,
            "failed",
            Some("SW_DAEMON_ERROR"),
            "internal error",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            501,
            "failed",
            Some("SW_DEVICE_SEAT_UNSUPPORTED"),
            "not configured",
        )));
        assert!(!super::should_fallback_refresh_query(&refused(
            503,
            "unavailable",
            None,
            "service unavailable",
        )));
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test: local Unix socket mock thread is joined before returning"
    )]
    fn fetch_seats_json_fallback_respects_error_kind() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::net::UnixListener;
        use sw_client_core::{Core, CoreError};

        fn run_case(
            responses: Vec<(u16, &'static str, String)>,
        ) -> (Result<String, Box<CoreError>>, Vec<String>) {
            let dir = tempfile::Builder::new()
                .prefix("sw-fb-")
                .tempdir_in("/tmp")
                .expect("tempdir");
            let sock = dir.path().join("sw.sock");
            let store = dir.path().join("desktop-core.db");
            let listener = UnixListener::bind(&sock).expect("bind");
            let server = std::thread::spawn(move || {
                let mut seen = Vec::new();
                for (status, reason_phrase, body) in responses {
                    let (mut stream, _) = listener.accept().expect("accept");
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let mut request_line = String::new();
                    reader.read_line(&mut request_line).expect("request line");
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).expect("header");
                        if line.trim().is_empty() {
                            break;
                        }
                    }
                    seen.push(request_line);
                    let resp = format!(
                        "HTTP/1.1 {status} {reason_phrase}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).expect("write");
                    stream.flush().expect("flush");
                }
                seen
            });
            let core = Core::new(crate::backend::make_core_config(
                sock.display().to_string(),
                &store,
            ))
            .expect("open core");
            let result = super::fetch_seats_json(&core, true);
            let seen = server.join().expect("server thread");
            (result, seen)
        }

        let ver = sw_client_core::session::CONTRACT_VERSION;
        let ok_body = serde_json::json!({
            "contract_version": ver,
            "local": { "agent_running": true },
            "peers": [],
        })
        .to_string();
        let unknown_route_body = serde_json::json!({
            "contract_version": ver,
            "error": {
                "code": "failed",
                "reason": "SW_UNKNOWN_ROUTE",
                "message": "route not found",
            }
        })
        .to_string();
        let bad_query_body = serde_json::json!({
            "contract_version": ver,
            "error": {
                "code": "failed",
                "reason": "SW_REQUEST_QUERY",
                "message": "unknown query parameter refresh",
            }
        })
        .to_string();
        let forbidden_body = serde_json::json!({
            "contract_version": ver,
            "error": {
                "code": "forbidden",
                "reason": "SW_PERMISSION_DENIED",
                "message": "permission denied",
            }
        })
        .to_string();
        let server_error_body = serde_json::json!({
            "contract_version": ver,
            "error": {
                "code": "failed",
                "reason": "SW_DAEMON_ERROR",
                "message": "peer probe failed",
            }
        })
        .to_string();

        // 1. 404 unknown route falls back to plain /v1/devices/seats.
        let (res, seen) = run_case(vec![
            (404, "Not Found", unknown_route_body),
            (200, "OK", ok_body.clone()),
        ]);
        assert!(res.is_ok(), "404 unknown route should fall back: {res:?}");
        assert_eq!(seen.len(), 2);
        assert!(seen[0].starts_with("GET /v1/devices/seats?refresh=1 "));
        assert!(seen[1].starts_with("GET /v1/devices/seats "));

        // 2. 400 SW_REQUEST_QUERY falls back to plain /v1/devices/seats.
        let (res, seen) = run_case(vec![
            (400, "Bad Request", bad_query_body),
            (200, "OK", ok_body),
        ]);
        assert!(
            res.is_ok(),
            "400 SW_REQUEST_QUERY should fall back: {res:?}"
        );
        assert_eq!(seen.len(), 2);
        assert!(seen[0].starts_with("GET /v1/devices/seats?refresh=1 "));
        assert!(seen[1].starts_with("GET /v1/devices/seats "));

        // 3. 403 permission refusal is NOT masked by fallback.
        let (res, seen) = run_case(vec![(403, "Forbidden", forbidden_body)]);
        assert!(
            matches!(
                res.as_ref().err().map(Box::as_ref),
                Some(CoreError::Refused { status: 403, .. })
            ),
            "403 must propagate without fallback, got {res:?}"
        );
        assert_eq!(seen.len(), 1);

        // 4. 500 server error is NOT masked by fallback.
        let (res, seen) = run_case(vec![(500, "Internal Server Error", server_error_body)]);
        assert!(
            matches!(
                res.as_ref().err().map(Box::as_ref),
                Some(CoreError::Refused { status: 500, .. })
            ),
            "500 must propagate without fallback, got {res:?}"
        );
        assert_eq!(seen.len(), 1);

        // 5. Unreachable socket is NOT masked by fallback.
        let dir = tempfile::Builder::new()
            .prefix("sw-unreach-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let missing_sock = dir.path().join("missing.sock");
        let store = dir.path().join("desktop-core.db");
        let core = Core::new(crate::backend::make_core_config(
            missing_sock.display().to_string(),
            &store,
        ))
        .expect("open core");
        let res = super::fetch_seats_json(&core, true);
        assert!(
            matches!(
                res.as_ref().err().map(Box::as_ref),
                Some(CoreError::Unreachable { .. })
            ),
            "unreachable must propagate, got {res:?}"
        );
    }

    fn test_core(name: &str) -> (tempfile::TempDir, std::sync::Arc<sw_client_core::Core>) {
        let dir = tempfile::Builder::new()
            .prefix(name)
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("missing.sock");
        let store = dir.path().join("desktop-core.db");
        let core = sw_client_core::Core::new(crate::backend::make_core_config(
            sock.display().to_string(),
            &store,
        ))
        .expect("open core");
        (dir, core)
    }

    #[test]
    fn refresh_starts_lazy_exits_idle_and_respawns_preserving_force() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let (_dir, core) = test_core("sw-refresh-lazy-");
        let seen = Arc::new(Mutex::new(Vec::<(u64, bool)>::new()));
        let seen_run = Arc::clone(&seen);
        let refresh = super::Refresh::start_inner(
            Duration::from_millis(25),
            move |_core, force, _handle, version| {
                seen_run.lock().expect("lock").push((version, force));
            },
        );

        assert_eq!(refresh.spawn_count(), 0);
        assert!(!refresh.is_running());

        refresh.request(Arc::clone(&core));
        assert!(refresh.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(refresh.spawn_count(), 1);
        assert_eq!(*seen.lock().expect("lock"), vec![(0, false)]);

        // Clone shares the exact same idle-exiting worker and respawns cleanly.
        let cloned = refresh.clone();
        cloned.after_action_with_refresh(Arc::clone(&core), true);
        assert!(refresh.wait_until_idle(Duration::from_secs(2)));
        assert_eq!(refresh.spawn_count(), 2);
        assert_eq!(*seen.lock().expect("lock"), vec![(0, false), (1, true)]);
    }

    #[test]
    fn refresh_concurrent_requests_across_idle_exit_never_lose_work() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let (_dir, core) = test_core("sw-refresh-conc-");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_run = Arc::clone(&hits);
        let refresh = super::Refresh::start_inner(
            Duration::from_millis(10),
            move |_core, _force, _handle, _version| {
                hits_run.fetch_add(1, Ordering::AcqRel);
            },
        );

        std::thread::scope(|s| {
            for i in 0..4 {
                let r = refresh.clone();
                let core = Arc::clone(&core);
                s.spawn(move || {
                    for j in 0..20 {
                        if (i + j) % 3 == 0 {
                            r.after_action(Arc::clone(&core));
                        } else {
                            r.request(Arc::clone(&core));
                        }
                    }
                });
            }
        });
        assert!(refresh.wait_until_idle(Duration::from_secs(2)));
        let after_burst = hits.load(Ordering::Acquire);
        assert!(after_burst >= 1, "expected at least one refresh to run");

        for expected in 1..=5 {
            refresh.request(Arc::clone(&core));
            assert!(refresh.wait_until_idle(Duration::from_secs(2)));
            assert_eq!(hits.load(Ordering::Acquire), after_burst + expected);
        }
        assert!(refresh.spawn_count() >= 5);
    }

    #[test]
    fn refresh_drop_wakes_parked_worker_without_blocking() {
        use std::time::Duration;

        let (_dir, core) = test_core("sw-refresh-drop-");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let refresh = super::Refresh::start_inner(
            Duration::from_secs(60),
            move |_core, _force, _handle, _version| {
                entered_tx.send(()).expect("signal entered");
            },
        );
        let obs = refresh.worker.weak_observer();
        refresh.request(core);
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("started");
        drop(refresh);
        obs.wait_closed_and_idle(Duration::from_secs(2));
    }
}

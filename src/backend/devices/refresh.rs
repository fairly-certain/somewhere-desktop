//! Serialise read-only device snapshots independently of viewer commands.
use super::{AppHandle, AppState, Arc, Core, mpsc};
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Default)]
struct RefreshState {
    generation: u64,
    pending_force_gen: u64,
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

// A seats snapshot can wait on several remote peers. Keep at most one
// in flight and one queued, independently of screen startup and watchdogs.
#[derive(Clone)]
pub(super) struct Refresh {
    tx: mpsc::SyncSender<Arc<Core>>,
    state: Arc<Mutex<RefreshState>>,
}

impl Refresh {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Arc<Core>>(1);
        let state = Arc::new(Mutex::new(RefreshState::default()));
        let current = Arc::downgrade(&state);
        #[expect(
            clippy::disallowed_methods,
            reason = "Device snapshots may outlive shutdown while waiting on a daemon RPC"
        )]
        let worker = std::thread::Builder::new()
            .name("somewhere-device-snapshots".into())
            .spawn(move || {
                while let Ok(core) = rx.recv() {
                    let Some((version, force)) = current.upgrade().map(|s| {
                        s.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .begin_wakeup()
                    }) else {
                        break;
                    };
                    let token = current.clone();
                    refresh_sync(&core, &app, force, move || {
                        token.upgrade().is_some_and(|s| {
                            s.lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .is_current(version)
                        })
                    });
                }
            });
        if let Err(err) = worker {
            eprintln!("Cannot start device snapshot worker: {err}");
        }
        Self { tx, state }
    }

    pub(super) fn request(&self, core: Arc<Core>) {
        // A pending refresh will read the latest generation and force flag when it starts.
        drop(self.tx.try_send(core));
    }

    pub(super) fn after_action(&self, core: Arc<Core>) {
        self.after_action_with_refresh(core, true);
    }

    pub(super) fn after_action_with_refresh(&self, core: Arc<Core>, force: bool) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record_action(force);
        self.request(core);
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
}

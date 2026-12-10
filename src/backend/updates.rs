//! Worker side of desktop update presence: registers this desktop with `swd`
//! (`updates.client.register.v1`), asks for a release check (`updates.check.v1`), and folds the
//! `updates` View into [`crate::updates::UpdatesState`], noticing `client.reload_requested`.
//!
//! An older `swd` that has no `updates` View or refuses either capability is tolerated quietly:
//! registration is marked unsupported and no error toast is raised.

use std::path::Path;
use std::sync::Arc;

use rune::AppHandle;
use sw_client_core::{Core, CoreError, Outcome, ViewPage};

use super::updates_actions::{SubmitCx, UpdateCommand, submit};
use super::updates_worker::UpdateWorker;
use crate::backend::{apply_view_page, push_notice, views};
use crate::state::AppState;
use crate::updates::{
    Presence, UPDATES_VIEW, client_id_path, load_or_create_client_id, presence_input,
};

/// What [`handle`] needs from the main worker.
pub(super) struct HandleCx<'a> {
    pub(super) core: Option<Arc<Core>>,
    pub(super) app: &'a AppHandle<AppState>,
    pub(super) worker_tx: &'a std::sync::mpsc::Sender<crate::backend::BackendCommand>,
    pub(super) op_subs: &'a mut Vec<Arc<sw_client_core::Subscription>>,
    pub(super) store_path: &'a str,
    pub(super) updater: &'a UpdateWorker,
}

/// Runs one [`UpdateCommand`] on the worker thread (staging and the coupled flow are handed
/// to the owned [`UpdateWorker`]).
pub(super) fn handle(cmd: UpdateCommand, cx: HandleCx<'_>) {
    let HandleCx {
        core,
        app,
        worker_tx,
        op_subs,
        store_path,
        updater,
    } = cx;
    match cmd {
        UpdateCommand::StageDesktopUpdate(update) => return updater.stage(update),
        UpdateCommand::RestartToApplyDesktopUpdate(staged) => return updater.apply(staged),
        _ => {}
    }
    let Some(core) = core else {
        let coupled = match &cmd {
            UpdateCommand::StartCoupledHostAndDesktopUpdate { request_id, .. } => Some(*request_id),
            _ => None,
        };
        app.update(move |s, _tx| {
            s.updates.checking = false;
            s.fleet.form.dry_run_pending = false;
            if let Some(id) = coupled {
                s.updates.self_update.coupled_event(
                    id,
                    crate::updater::CoupledEvent::Abort("The daemon is not connected.".into()),
                );
            }
        });
        return;
    };
    match cmd {
        UpdateCommand::RegisterUpdateClient => {
            register_and_refresh(&core, app, Path::new(store_path));
        }
        UpdateCommand::CheckUpdates => {
            let result = check(&core);
            app.update(|s, _tx| s.updates.checking = false);
            match result {
                Ok(()) => push_notice(app, "Checking for updates…".into(), false),
                Err(msg) => push_notice(app, msg, true),
            }
            refresh(&core, app);
        }
        UpdateCommand::StartCoupledHostAndDesktopUpdate {
            request_id,
            target_version,
            channel,
            manifest_digest,
        } => {
            let request = sw_client_core::HostUpgradeRequest {
                channel,
                manifest_digest,
                ..sw_client_core::HostUpgradeRequest::new(target_version)
            };
            if !updater.coupled(Arc::clone(&core), request, request_id) {
                app.update(move |s, _tx| {
                    s.updates.self_update.coupled_event(
                        request_id,
                        crate::updater::CoupledEvent::Abort(
                            "The updater thread has stopped. Restart Somewhere Desktop.".into(),
                        ),
                    );
                });
            }
        }
        other => {
            let mut sub_cx = SubmitCx {
                core: &core,
                app,
                worker_tx,
                op_subs,
            };
            if submit(&other, &mut sub_cx) {
                refresh(&core, app);
            }
        }
    }
}

/// Folds a complete `updates` View page into the state, toasting a newly raised reload request.
pub(crate) fn apply_page(s: &mut AppState, page: &ViewPage) {
    if s.updates.apply_page(page) != Ok(true) {
        return;
    }
    let target = s
        .updates
        .reload
        .as_ref()
        .and_then(|r| r.target_version.as_deref())
        .map(|v| format!(" for version {v}"))
        .unwrap_or_default();
    s.set_toast(format!(
        "The host asked Somewhere Desktop to reload{target}. Restart it when you're ready."
    ));
}

fn register_and_refresh(core: &Core, app: &AppHandle<AppState>, store_path: &Path) {
    // Probe first so `sw-client-core` refreshes the daemon epoch and capability registry after
    // a daemon upgrade (avoiding stale `UnknownCapability` responses).
    if let Ok(info) = core.probe() {
        let id = info.id;
        let build = info.build.unwrap_or_else(|| "unknown".into());
        let epoch = info.epoch.unwrap_or(0);
        let api_max = info.api_max.unwrap_or(8);
        let api_min = info.api_min.unwrap_or(api_max);
        app.update(move |s, _tx| {
            s.daemon_info = Some(crate::model::DaemonInfoView {
                id,
                build,
                epoch,
                api_min,
                api_max,
                cached: false,
                age_ms: 0,
            });
        });
    }
    let (client_id, presence) = match load_or_create_client_id(&client_id_path(store_path)) {
        Ok(id) => {
            let presence = register(core, &id);
            (id, presence)
        }
        Err(err) => (String::new(), Presence::Failed(err)),
    };
    app.update(move |s, _tx| {
        if !client_id.is_empty() {
            s.updates.my_client_id = client_id;
        }
        s.updates.presence = presence;
    });
    refresh(core, app);
}

/// Registers `client_id` with `swd` and waits briefly for the registration Operation to settle
/// so any prior run's `reload_requested` row is cleared before subsequent View refreshes run.
/// Refusals and unknown capabilities mean an older daemon.
pub(super) fn register(core: &Core, client_id: &str) -> Presence {
    let arguments = match serde_json::to_string(&presence_input(client_id)) {
        Ok(json) => json,
        Err(err) => return Presence::Failed(err.to_string()),
    };
    match core.submit(sw_names::UPDATES_CLIENT_REGISTER_V1.into(), arguments, None) {
        Ok(sub) if sub.outcome == Outcome::Accepted => {
            if let Some(op) = sub.operation {
                return wait_for_registration(core, op);
            }
            Presence::Registered
        }
        Ok(sub) if sub.refusal.is_some() || sub.outcome == Outcome::Refused => {
            Presence::Unsupported
        }
        Ok(sub) => Presence::Failed(format!("Registration ended with {:?}", sub.outcome)),
        Err(err) if is_older_daemon(&err) => Presence::Unsupported,
        Err(err) => Presence::Failed(err.to_string()),
    }
}

fn wait_for_registration(core: &Core, op: sw_client_core::OperationRecord) -> Presence {
    if op.terminal {
        return settled_presence(&op.state);
    }
    struct SettleSignal(std::sync::mpsc::Sender<()>);
    impl sw_client_core::StreamListener for SettleSignal {
        fn on_frame(&self, _frame: sw_client_core::Frame) {
            if self.0.send(()).is_err() {}
        }
        fn on_snapshot(&self, _page: ViewPage) {}
        fn on_operation(&self, _record: sw_client_core::OperationRecord) {
            if self.0.send(()).is_err() {}
        }
        fn on_state(&self, state: sw_client_core::StreamState) {
            if matches!(state, sw_client_core::StreamState::Ended { .. })
                && self.0.send(()).is_err()
            {}
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let sub = core.events(op.id.clone(), op.cursor.clone(), Arc::new(SettleSignal(tx)));
    let mut outcome = Presence::Registered;
    for _ in 0..5 {
        if let Ok(cur) = core.operation(op.id.clone())
            && cur.terminal
        {
            outcome = settled_presence(&cur.state);
            break;
        }
        if rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err()
        {
            break;
        }
    }
    sub.cancel();
    outcome
}

fn settled_presence(state: &str) -> Presence {
    if state.eq_ignore_ascii_case("succeeded") {
        Presence::Registered
    } else {
        Presence::Failed(format!("Registration operation ended with {state}"))
    }
}

/// Encodes the arguments for `updates.check.v1` (`{}` for the daemon's default channel, or
/// `{"channel": "<c>"}` when a specific channel is requested).
pub(super) fn check_arguments(channel: Option<&str>) -> String {
    match channel.map(str::trim).filter(|c| !c.is_empty()) {
        Some(ch) => serde_json::json!({ "channel": ch }).to_string(),
        None => "{}".into(),
    }
}

/// Asks `swd` to check its default release channel now.
pub(super) fn check(core: &Core) -> Result<(), String> {
    check_channel(core, None)
}

/// Asks `swd` to check `channel` (or its default channel when `None`) now.
pub(super) fn check_channel(core: &Core, channel: Option<&str>) -> Result<(), String> {
    let args = check_arguments(channel);
    match core.submit(sw_names::UPDATES_CHECK_V1.into(), args, None) {
        Ok(sub) if sub.outcome == Outcome::Accepted => Ok(()),
        Ok(sub) => Err(sub.refusal.map_or_else(
            || format!("Update check ended with {:?}", sub.outcome),
            |r| r.message,
        )),
        Err(err) if is_older_daemon(&err) => {
            Err("This host's swd can't check for updates yet.".into())
        }
        Err(err) => Err(format!("Update check failed: {err}")),
    }
}

/// Re-reads every page of the `updates` View. An older `swd` without it is skipped silently.
pub(super) fn refresh(core: &Core, app: &AppHandle<AppState>) {
    if let Ok(page) = views::read_full_view(core, UPDATES_VIEW, None) {
        apply_view_page(app, UPDATES_VIEW, None, page);
    }
}

fn is_older_daemon(err: &CoreError) -> bool {
    matches!(
        err,
        CoreError::UnknownCapability { .. }
            | CoreError::Refused { .. }
            | CoreError::SchemaMismatch { .. }
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use serde_json::{Value, json};
    use sw_client_core::SystemClock;
    use sw_client_core::fake::{FakeDaemon, open_schema};
    use sw_client_core::fixture::load_client_fixture;

    use super::*;
    use crate::backend::make_core_config;
    use crate::updates::{CLIENT_KIND, current_desktop_version};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    const SAMPLES: &str = "contract/samples";

    /// The input schema `swd` registers for `updates.client.register.v1`.
    fn register_schema() -> Value {
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": format!("sw:{}/in", sw_names::UPDATES_CLIENT_REGISTER_V1),
            "type": "object", "additionalProperties": false,
            "required": ["client_id", "client_kind", "version", "platform", "update_driver"],
            "properties": {
                "client_id": {"type": "string"}, "client_kind": {"type": "string"},
                "version": {"type": "string"}, "platform": {"type": "string"},
                "update_driver": {"type": "string"}, "api_version": {"type": "integer"}
            }
        })
    }

    fn digest_of(schema: &Value) -> String {
        sw_client_core::json_digest(schema.to_string()).unwrap()
    }

    /// Copies the client fixture samples into `root`, adding a registry row per capability
    /// that names its schema's digest.
    fn fixture_root(root: &Path, capabilities: &[(&str, Value)]) {
        let samples = root.join(SAMPLES);
        std::fs::create_dir_all(&samples).unwrap();
        for entry in std::fs::read_dir(Path::new(FIXTURES).join(SAMPLES)).unwrap() {
            let entry = entry.unwrap();
            let mut text = std::fs::read_to_string(entry.path()).unwrap();
            if entry.file_name() == "kernel-view-registry.json" {
                let mut registry: Value = serde_json::from_str(&text).unwrap();
                let rows = registry["rows"].as_array_mut().unwrap();
                let template = rows[0].clone();
                for (cap, schema) in capabilities {
                    let mut row = template.clone();
                    row["capability"] = json!(cap);
                    row["schema_in"] = json!(digest_of(schema));
                    rows.push(row);
                }
                text = registry.to_string();
            }
            write_fixture(&samples.join(entry.file_name()), &text);
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "debt(files): test fixture staging"
    )]
    fn write_fixture(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    /// A proxy in front of the fake daemon that serves `/v1/schemas/{digest}` for schemas the
    /// fake does not know (it only builds open schemas for unknown capabilities).
    struct SchemaProxy {
        sock: PathBuf,
        stop: Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl SchemaProxy {
        #[expect(
            clippy::disallowed_methods,
            reason = "test proxy thread serves schema documents in front of FakeDaemon and is joined on drop"
        )]
        fn start(real: PathBuf, sock: PathBuf, schemas: Vec<Value>) -> Self {
            use std::io::{BufRead, BufReader, Read, Write};
            use std::os::unix::net::{UnixListener, UnixStream};
            use std::sync::atomic::Ordering;

            let docs: Vec<(String, Value)> =
                schemas.into_iter().map(|s| (digest_of(&s), s)).collect();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let listener = UnixListener::bind(&sock).unwrap();
            let stop_flag = stop.clone();
            let handle = std::thread::Builder::new()
                .name("updates-schema-proxy".into())
                .spawn(move || {
                    for incoming in listener.incoming() {
                        if stop_flag.load(Ordering::Acquire) {
                            break;
                        }
                        let Ok(mut client) = incoming else { break };
                        let mut reader = BufReader::new(&client);
                        let (mut request, mut first, mut len) = (Vec::new(), String::new(), 0usize);
                        if reader.read_line(&mut first).unwrap_or(0) == 0 {
                            continue;
                        }
                        request.extend_from_slice(first.as_bytes());
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                len = v.trim().parse().unwrap_or(0);
                            }
                            request.extend_from_slice(line.as_bytes());
                            if line == "\r\n" || line == "\n" {
                                break;
                            }
                        }
                        let mut body = vec![0u8; len];
                        if reader.read_exact(&mut body).is_ok() {
                            request.extend_from_slice(&body);
                        }
                        drop(reader);
                        if let Some((digest, schema)) =
                            docs.iter().find(|(d, _)| first.contains(&format!("/v1/schemas/{}", d.replace(':', "%3A")))
                                || first.contains(&format!("/v1/schemas/{d}")))
                        {
                            let doc = json!({
                                "contract_version": sw_client_core::session::CONTRACT_VERSION,
                                "digest": digest, "schema": schema,
                                "dialect": "https://json-schema.org/draft/2020-12/schema",
                                "limits": {"max_bytes": 65536, "max_depth": 32, "max_validate_ms": 100, "remote_refs": false}
                            })
                            .to_string();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}",
                                doc.len()
                            );
                            drop(client.write_all(resp.as_bytes()));
                        } else if let Ok(mut upstream) = UnixStream::connect(&real) {
                            drop(upstream.write_all(&request));
                            drop(std::io::copy(&mut upstream, &mut client));
                        }
                    }
                })
                .unwrap();
            Self {
                sock,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for SchemaProxy {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            drop(std::os::unix::net::UnixStream::connect(&self.sock));
            if let Some(handle) = self.handle.take() {
                drop(handle.join());
            }
        }
    }

    pub(crate) struct Harness {
        pub(crate) core: Arc<Core>,
        _proxy: SchemaProxy,
        pub(crate) fake: Arc<FakeDaemon>,
        pub(crate) store: PathBuf,
        _dir: tempfile::TempDir,
    }

    pub(crate) fn start(prefix: &str, capabilities: &[(&str, Value)]) -> Harness {
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in("/tmp")
            .unwrap();
        fixture_root(dir.path(), capabilities);
        let fixture = load_client_fixture(
            Path::new(FIXTURES)
                .join("client-s1.yaml")
                .display()
                .to_string(),
        )
        .unwrap();
        let real = dir.path().join("real.sock");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            real.display().to_string(),
            dir.path().display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .unwrap();
        let schemas = capabilities.iter().map(|(_, s)| s.clone()).collect();
        let proxy = SchemaProxy::start(real, sock.clone(), schemas);
        let core = Core::new(make_core_config(sock.display().to_string(), &store)).unwrap();
        Harness {
            core,
            _proxy: proxy,
            fake,
            store,
            _dir: dir,
        }
    }

    fn updates_body(client_id: &str, reload: bool, extra_clients: usize) -> String {
        let mut rows = vec![
            json!({ "key": "host", "current": { "key": "host", "kind": "release", "channel": "stable",
                "current_version": "0.44.0", "available_version": "0.45.0", "update_available": true,
                "state": "available", "pending_privileged": true } }),
            json!({ "key": format!("client:{client_id}"), "current": {
                "key": format!("client:{client_id}"), "kind": "client", "client_id": client_id,
                "client_kind": CLIENT_KIND, "version": current_desktop_version(),
                "platform": crate::updates::daemon_platform_label(), "update_driver": "source",
                "compatible": true, "reload_requested": reload,
                "reload_reason": if reload { json!("Host updated to 0.45.0") } else { Value::Null },
                "reload_target_version": if reload { json!("0.3.0") } else { Value::Null },
                "last_seen": "2026-12-10T12:00:00Z" } }),
        ];
        rows.extend((0..extra_clients).map(|i| {
            json!({ "key": format!("client:web_{i}"), "current": {
            "key": format!("client:web_{i}"), "kind": "client", "client_id": format!("web_{i}"),
            "client_kind": "web", "version": "1.0.0", "platform": "web", "update_driver": "browser",
            "compatible": true, "reload_requested": false, "last_seen": "2026-12-10T12:00:00Z" } })
        }));
        json!({
            "contract_version": sw_client_core::session::CONTRACT_VERSION,
            "view": "updates", "cursor": "dmn_01mac:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000042",
            "arguments": {}, "budget": { "bytes": 16384, "rows": 100 }, "contradictions": [],
            "coverage": [], "rows": rows, "omissions": { "rows": 0 }
        })
        .to_string()
    }

    #[test]
    fn registers_presence_reads_a_paged_view_and_propagates_reload() {
        let caps = [
            (sw_names::UPDATES_CLIENT_REGISTER_V1, register_schema()),
            (
                sw_names::UPDATES_CHECK_V1,
                open_schema(sw_names::UPDATES_CHECK_V1),
            ),
        ];
        let Harness {
            core, fake, store, ..
        } = &start("sw-updates-", &caps);
        let (core, fake) = (core.as_ref(), fake.as_ref());
        let client_id = load_or_create_client_id(&client_id_path(store)).unwrap();

        assert_eq!(register(core, &client_id), Presence::Registered);
        assert_eq!(check(core), Ok(()));
        // The fake admitted both root Intents as Operations carrying this desktop's arguments.
        let sent = core.intents().unwrap();
        let admitted = |cap: &str| {
            let intent = sent
                .iter()
                .find(|i| i.capability == cap)
                .expect("intent sent");
            let op = core
                .operation(intent.operation.clone().expect("admitted"))
                .unwrap();
            assert_eq!(op.capability.as_deref(), Some(cap));
            intent.clone()
        };
        let reg = admitted(sw_names::UPDATES_CLIENT_REGISTER_V1);
        admitted(sw_names::UPDATES_CHECK_V1);
        let args: Value = serde_json::from_str(&reg.arguments).unwrap();
        assert_eq!(args["client_id"], client_id.as_str());
        assert_eq!(args["client_kind"], "somewhere-desktop");
        assert_eq!(args["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(args["platform"], crate::updates::daemon_platform_label());
        assert_eq!(
            args["api_version"],
            sw_client_core::session::CONTRACT_VERSION
        );
        assert!(
            args["update_driver"]
                .as_str()
                .is_some_and(|d| !d.is_empty())
        );
        assert_eq!(fake.counters().intents_posted, 2);

        let mut state = AppState::default();
        state.updates.my_client_id = client_id.clone();
        state.updates.presence = Presence::Registered;

        // Five rows over two-row pages: the reader follows continuations to the full View.
        fake.serve_view(
            UPDATES_VIEW.into(),
            None,
            updates_body(&client_id, false, 3),
        )
        .unwrap();
        let first = core.view(UPDATES_VIEW.into(), None, Some(2), None).unwrap();
        assert!(first.continuation.is_some(), "the View spans several pages");
        let page = views::read_full_view_paged(core, UPDATES_VIEW, None, Some(2), None).unwrap();
        apply_page(&mut state, &page);
        assert!(state.updates.loaded);
        assert_eq!(state.updates.snapshot.clients.len(), 4);
        assert_eq!(state.updates.host_update_available(), Some("0.45.0"));
        assert!(state.updates.pending_privileged.is_some());
        assert_eq!(state.updates.reload, None);
        assert_eq!(state.toast, None);

        fake.serve_view(UPDATES_VIEW.into(), None, updates_body(&client_id, true, 3))
            .unwrap();
        let page = views::read_full_view_paged(core, UPDATES_VIEW, None, Some(2), None).unwrap();
        apply_page(&mut state, &page);
        let reload = state.updates.reload.clone().expect("reload propagated");
        assert_eq!(reload.target_version.as_deref(), Some("0.3.0"));
        assert!(
            state
                .toast
                .as_deref()
                .is_some_and(|t| t.contains("reload for version 0.3.0"))
        );

        // The same request on the next refresh raises no second toast.
        state.toast = None;
        let page = views::read_full_view(core, UPDATES_VIEW, None).unwrap();
        apply_page(&mut state, &page);
        assert!(state.updates.reload.is_some());
        assert_eq!(state.toast, None);
    }

    #[test]
    fn an_older_daemon_without_presence_is_unsupported_not_an_error() {
        let Harness { core, fake, .. } = &start("sw-updates-old-", &[]);
        assert_eq!(
            register(core, "desk_00000000000000000000000000000001"),
            Presence::Unsupported
        );
        assert!(check(core).is_err_and(|m| m.contains("can't check")));
        assert_eq!(fake.counters().intents_posted, 0);
        // Without the View, the probe read errors and is skipped; state stays unloaded.
        let mut state = AppState::default();
        if let Ok(page) = views::read_full_view(core, UPDATES_VIEW, None) {
            apply_page(&mut state, &page);
        }
        assert!(!state.updates.loaded || state.updates.snapshot.host.is_none());
        assert_eq!(state.toast, None);
        assert_eq!(state.last_error, None);
    }
}

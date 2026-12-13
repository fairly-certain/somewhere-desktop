//! Live `forge-client-core` background worker bridged into Rune via `AppHandle::update`.
//!
//! All socket I/O, View SSE subscriptions, Operation journal streams, and raw log streams
//! execute off the UI thread. The UI thread never blocks on I/O and never polls.

mod custody;
pub(crate) mod decode;
pub(crate) mod decode_ingress;
mod devices;
mod emulator;
mod emulator_stream;
mod listeners;
mod network;
pub(crate) mod repair;
pub(crate) mod updates;
mod updates_actions;
mod updates_coupled;
mod updates_worker;
pub(crate) mod views;
mod worker;
mod worker_submit;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use rune::{AppHandle, NativeSurface};
use sw_client_core::{Core, CoreConfig, OperationRecord, ViewPage, default_config};

pub(crate) use custody::SeatCommand;
pub(crate) use updates_actions::UpdateCommand;

use crate::model::{DaemonStatus, ProxyStatusView, ResolvedPreview};
use crate::prefs::DesktopPrefs;
use crate::state::AppState;

/// Commands dispatched from UI handlers to the background `forge-client-core` worker.
#[derive(Debug, Clone)]
pub(crate) enum BackendCommand {
    ProbeAndRefresh,
    RefreshAuxiliaryViews,
    RepairDaemon,
    RefreshDecisions,
    RefreshReadiness {
        subject: String,
        instance: Option<String>,
    },
    ScheduleToastExpiry {
        seq: u64,
    },
    ScheduleCopiedExpiry {
        seq: u64,
    },
    SavePrefs {
        path: PathBuf,
        prefs: DesktopPrefs,
    },
    LoadHostConfig,
    SaveHostConfig {
        values: crate::host_config::HostConfigValues,
        restart_daemon: bool,
    },
    SaveApprovals {
        rules: Vec<crate::host_config::SavedApprovalRule>,
    },
    EnableLocalRuntime {
        kind: String,
    },
    StreamEmulator(Box<crate::emulator_stream::Request>),
    ViewEmulator(Box<crate::emulator_viewer::Request>),
    SubmitIntent {
        capability: String,
        arguments_json: String,
        summary: String,
        machine: Option<String>,
        context: Option<String>,
        forward_port: Option<u16>,
        open_when_ready: bool,
    },
    AnswerDecision {
        operation: String,
        attempt: String,
        arguments_json: String,
        is_auto: bool,
    },
    CancelOperation {
        operation: String,
    },
    UndoOperation {
        operation: String,
    },
    StartLogs {
        machine_key: String,
        machine: String,
        components: Vec<String>,
        filter: Option<String>,
        follow: bool,
    },
    StopLogs,
    ResolvePreviewUrl {
        machine_key: String,
        machine: String,
        port: u16,
        instance: Option<String>,
        open_in_browser: bool,
    },
    ReauthTailscale,
    ConnectDevice(crate::network_setup::Enrollment, String),
    RefreshDeviceSeats,
    DeviceShare {
        peer: String,
        edge: String,
    },
    DeviceStop {
        peer: Option<String>,
        session_id: Option<String>,
    },
    DeviceFocus {
        remote: bool,
    },
    DevicePermission {
        kind: String,
    },
    DeviceScreenStart {
        peer: String,
        peer_label: String,
        attempt: Arc<crate::screen_viewer::attempt::Attempt>,
    },
    DeviceScreenCancel(Arc<crate::screen_viewer::attempt::Attempt>),
    DeviceScreenStop {
        peer: Option<String>,
        session_id: Option<String>,
    },
    DeviceScreenForceKeyframe,
    /// Best-effort `POST /v1/devices/presleep` (`action` is `sleep` or `wake`).
    DevicePresleep {
        action: String,
        reason: Option<String>,
    },
    /// Zero-trust seat custody and live stress commands (ADR-006, Wave 6).
    DeviceSeat(SeatCommand),
    /// Desktop self-update, host upgrade and fleet-convergence commands.
    Update(UpdateCommand),
    Shutdown,
}

/// Cloneable UI-to-worker handle held inside `AppState`.
///
/// The worker thread is owned by `WorkerOwner` (kept alive until the last handle drops, when
/// sending `Shutdown` lets the worker cancel all subscriptions and exit cleanly).
#[derive(Clone)]
pub(crate) struct BackendHandle {
    tx: mpsc::Sender<BackendCommand>,
    _owner: Arc<WorkerOwner>,
}

struct WorkerOwner {
    urgent: Arc<devices::Urgent>,
    tx: mpsc::Sender<BackendCommand>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    done_rx: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Drop for WorkerOwner {
    fn drop(&mut self) {
        self.urgent.stop(None, None);
        drop(self.tx.send(BackendCommand::Shutdown));
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take()
            && handle.is_finished()
        {
            drop(handle.join());
        }
    }
}

impl fmt::Debug for BackendHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackendHandle").finish_non_exhaustive()
    }
}

impl BackendHandle {
    /// Sends `cmd` to the worker; `false` when the worker has stopped.
    pub(crate) fn send(&self, cmd: BackendCommand) -> bool {
        let urgent = &self._owner.urgent;
        match cmd {
            BackendCommand::DeviceScreenCancel(attempt) => urgent.cancel(&attempt, "cancelled"),
            BackendCommand::DeviceScreenStop { peer, session_id } => urgent.stop(peer, session_id),
            BackendCommand::DeviceSeat(SeatCommand::Lockdown { locked }) => urgent.lockdown(locked),
            cmd => {
                if let BackendCommand::DeviceScreenStart { peer, attempt, .. } = &cmd {
                    urgent.register(peer.clone(), attempt);
                }
                if let Err(mpsc::SendError(failed)) = self.tx.send(cmd) {
                    match failed {
                        BackendCommand::DeviceScreenStart { attempt, .. } => {
                            worker::start_unavailable(&urgent.app, attempt)
                        }
                        BackendCommand::DeviceShare { .. } | BackendCommand::DeviceStop { .. } => {
                            urgent.app.update(|s, _| s.devices.sharing_busy = false)
                        }
                        BackendCommand::DeviceSeat(
                            SeatCommand::Pair { .. } | SeatCommand::Redeem { .. },
                        ) => urgent.app.update(|s, _| {
                            s.devices.custody.pairing.busy = false;
                            s.devices.custody.pairing.error =
                                Some("Backend worker unavailable".into());
                        }),
                        BackendCommand::DeviceSeat(SeatCommand::Stress(_)) => {
                            urgent.app.update(|s, _| {
                                let _directive = s.devices.screen_viewer.waterfall.stop_stress();
                            })
                        }
                        _ => {}
                    }
                    return false;
                }
            }
        }
        true
    }

    /// Signals shutdown and waits up to 800 ms for the worker & active screen viewer to flush
    /// `ReleaseAll` + `CONNECTION_CLOSE` cleanly before process exit.
    pub(crate) fn shutdown_bounded(&self) {
        let deadline = worker::now_monotonic() + std::time::Duration::from_millis(800);
        self._owner.urgent.stop(None, None);
        drop(self.tx.send(BackendCommand::Shutdown));
        if let Some(done_rx) = self
            ._owner
            .done_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ok = done_rx
                .recv_timeout(deadline.saturating_duration_since(worker::now_monotonic()))
                .is_ok();
        }
        self._owner.urgent.drain_until(deadline);
    }
}

/// Builds a `CoreConfig` for `somewhere-desktop`, creating parent store directories if needed.
#[must_use]
pub(crate) fn make_core_config(socket_path: String, store_path: &Path) -> CoreConfig {
    if let Some(parent) = store_path.parent() {
        drop(std::fs::create_dir_all(parent));
    }
    default_config(
        socket_path,
        store_path.to_string_lossy().into_owned(),
        "somewhere-desktop".into(),
    )
}

/// Spawns the live background worker thread and returns a handle for `AppState`.
#[must_use]
pub(crate) fn spawn(
    config: CoreConfig,
    app: AppHandle<AppState>,
    screen_surface: Option<NativeSurface>,
) -> BackendHandle {
    let (tx, rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let urgent = Arc::new(devices::Urgent::new(app.clone()));
    let control = urgent.clone();
    let worker_tx = tx.clone();
    let owner_tx = tx.clone();
    #[expect(
        clippy::disallowed_methods,
        reason = "WorkerOwner waits for bounded shutdown and detaches a stalled worker"
    )]
    let handle = std::thread::Builder::new()
        .name("somewhere-core-worker".into())
        .spawn(move || {
            worker::run_worker(config, app, rx, worker_tx, screen_surface, control);
            let _ok = done_tx.send(()).is_ok();
        })
        .ok();
    BackendHandle {
        tx,
        _owner: Arc::new(WorkerOwner {
            urgent,
            tx: owner_tx,
            thread: Mutex::new(handle),
            done_rx: Mutex::new(Some(done_rx)),
        }),
    }
}

pub(crate) fn push_notice(app: &AppHandle<AppState>, msg: String, is_error: bool) {
    app.update(move |s, _tx| {
        if is_error {
            s.set_error(msg);
        } else {
            s.set_toast(msg);
        }
    });
}

pub(crate) fn push_error_detailed(app: &AppHandle<AppState>, (human, raw): (String, String)) {
    app.update(move |s, _tx| {
        s.set_error_detailed(human, raw);
    });
}

fn daemon_offline(s: &mut AppState) {
    s.daemon_status = DaemonStatus::Offline;
    s.devices
        .clear_on_daemon_offline("Local daemon is offline".into());
}

fn daemon_connected(s: &mut AppState) {
    let reconnect = !s.is_live();
    s.daemon_status = DaemonStatus::Connected;
    if reconnect && let Some(worker) = &s.backend {
        worker.send(BackendCommand::RefreshDeviceSeats);
    }
}

pub(crate) fn apply_view_page(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    page: ViewPage,
) {
    apply_view_page_scoped(app, view_name, subject, None, page);
}

pub(crate) fn apply_view_page_scoped(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    instance: Option<&str>,
    page: ViewPage,
) {
    let view = view_name.to_owned();
    let subj = subject.map(str::to_owned);
    let inst = instance.map(str::to_owned);
    app.update(move |s, _tx| {
        if !page.cached {
            daemon_connected(s);
            s.initial_load_pending = false;
        }
        match view.as_str() {
            "daemon" => {
                s.initial_load_pending = false;
                if let Some(info) = decode::decode_daemon(&page) {
                    s.daemon_info = Some(info);
                }
            }
            "machines" => {
                s.initial_load_pending = false;
                let machines = decode::decode_machines(&page);
                let warnings = decode::decode_machines_coverage(&page);
                s.replace_machines(machines);
                s.machines_coverage_warnings = warnings;
                s.machines_cached = page.cached;
                s.machines_age_ms = page.age_ms;
            }
            "vpn" => apply_vpn_view_snapshot(s, &page),
            "secrets_providers" => {
                s.secrets.providers = crate::secrets::decode_secret_providers(&page);
            }
            "secrets_bindings" => {
                s.secrets.bindings = crate::secrets::decode_secret_bindings(&page);
            }
            "decisions" => {
                s.decisions = decode::decode_decisions(&page);
                s.deliver_pending_oauth_secret();
                s.apply_desktop_auto_approve();
            }
            "issues" => s.issues = decode::decode_issues(&page),
            "providers" => s.providers = decode::decode_providers(&page),
            "endpoints" => s.ingress_endpoints = decode_ingress::decode_endpoints(&page),
            "shares" => s.ingress_shares = decode_ingress::decode_shares(&page),
            "grants" => s.ingress_grants = decode_ingress::decode_grants(&page),
            "personas" => s.ingress_personas = decode_ingress::decode_personas(&page),
            "updates" => updates::apply_page(s, &page),
            "peers" => {
                s.peer_labels = decode_ingress::decode_peer_labels(&page);
                let peers = decode_ingress::decode_peers(&page);
                s.peer_names = decode_ingress::peer_names_map(&peers);
                s.peer_reachable = decode_ingress::peer_reachable_map(&peers);
                s.fleet.peers = crate::fleet::decode_peer_releases(&page);
            }
            "contexts" => {
                if let Some(active) = decode::decode_active_context(&page) {
                    s.context_name = active;
                    s.context_from_view = true;
                }
            }
            "readiness" => {
                let steps = decode::decode_readiness(&page);
                match subj.as_deref() {
                    Some("vpn") => s.vpn_readiness = steps,
                    Some("machine") => {
                        if let Some(key) = inst {
                            let scoped_key = if key.contains(':') {
                                key
                            } else {
                                let owner = s.self_daemon_id().unwrap_or("local");
                                format!("{owner}:{key}")
                            };
                            s.machine_readiness_by_instance.insert(scoped_key, steps);
                        } else {
                            s.machine_readiness = steps;
                        }
                    }
                    Some("daemon") => s.daemon_readiness = steps,
                    _ => {}
                }
            }
            _ => {}
        }
        s.check_emulator();
    });
}

pub(crate) fn update_operation_record(app: &AppHandle<AppState>, record: &OperationRecord) {
    let (error_info, forward_listen, proxy_update) = decode::decode_operation_details(record);
    let formatted_error = error_info
        .as_ref()
        .map(|(msg, reason)| crate::errors::format_human_error(msg, reason.as_deref()));
    let ingress_update = decode_ingress::decode_ingress_operation(record);
    let vpn_profiles_update = crate::vpn_profiles::decode_vpn_profiles_operation(record);
    let vpn_discover_update = crate::vpn_discover::decode_vpn_discover_operation(record);
    let vpn_gateway_update = crate::vpn_gateway::decode_vpn_gateway_operation(record);
    let secrets_update = crate::secrets::decode_secrets_operation(record);
    let privileged_update = crate::updates::decode_operation_pending_privileged(record);
    let op_id = record.id.clone();
    let capability = record.capability.clone().unwrap_or_default();
    let state = record.state.clone();
    let terminal = record.terminal;
    let cancel_requested = record.cancel_requested;
    app.update(move |s, tx| {
        let mut launch_url: Option<(String, u16, String)> = None;
        let mut was_terminal = false;
        if let Some(op) = s.operations.iter_mut().find(|o| o.id == op_id) {
            was_terminal = op.terminal;
            op.state = state.clone();
            op.terminal = terminal;
            op.cancel_requested = cancel_requested;
            if let Some(ref err) = formatted_error {
                op.error = Some(err.clone());
            }
            if let Some(listen) = forward_listen {
                if op.open_when_ready && crate::ingress::is_http_or_https_url(&listen) {
                    op.open_when_ready = false;
                    if let Some(machine) = op.machine.clone() {
                        launch_url = Some((machine, op.forward_port.unwrap_or(0), listen.clone()));
                    }
                }
                op.forward_listen = Some(listen);
            }
        }
        // Always release loading spinners when an async read/discovery op settles (even on failure).
        if terminal {
            if capability == sw_names::UPDATES_CLIENT_REGISTER_V1 {
                s.updates.settle_registration(&op_id, &state);
            } else if capability == crate::secrets::CAP_SECRETS_PROVIDER_ITEMS {
                s.secrets.discovery.loading = false;
            } else if capability == crate::vpn_gateway_setup::CAP_SECRETS_STORE
                && !state.eq_ignore_ascii_case("succeeded")
            {
                s.vpn_gateway.setup.clear_pending_store();
            } else if capability == sw_names::VPN_PROFILES_DISCOVER_V1 {
                s.vpn_discover.scanning = false;
            } else if capability.starts_with("vpn.") {
                s.pending_vpn_submit = None;
            }
            if !was_terminal
                && (state.eq_ignore_ascii_case("failed") || state.eq_ignore_ascii_case("faulted"))
                && let Some(err) = formatted_error
            {
                s.set_error(err);
            }
        }
        if let Some((machine_key, port, listen)) = launch_url {
            let wire_machine = s
                .machines
                .iter()
                .find(|m| m.unique_key() == machine_key)
                .map_or_else(|| machine_key.clone(), |m| m.machine.clone());
            s.resolved_preview = Some(ResolvedPreview {
                machine_key,
                machine: wire_machine,
                instance: None,
                port,
                url: listen.clone(),
                access: "forward".into(),
            });
            if crate::ingress::open_validated_url(s, tx, &listen) {
                s.set_toast(format!("Opened {listen}"));
            }
        }
        if let Some((running, detail)) = proxy_update {
            s.proxy_status = ProxyStatusView {
                checked: true,
                running,
                detail,
            };
        }
        apply_vpn_operation_updates(s, vpn_profiles_update, vpn_discover_update);
        apply_vpn_gateway_operation_update(s, vpn_gateway_update);
        apply_secrets_operation_update(s, secrets_update);
        apply_ingress_operation_update(s, ingress_update);
        s.updates
            .apply_operation_pending_privileged(privileged_update);
    });
}

pub(crate) fn apply_vpn_operation_updates(
    s: &mut AppState,
    profiles: Option<Vec<crate::vpn_profiles::VpnProfileItem>>,
    discovered: Option<(Vec<crate::vpn_discover::DiscoveredVpnItem>, Vec<String>)>,
) {
    if let Some(profiles) = profiles {
        s.vpn_profiles = profiles;
    }
    if let Some((items, scanned)) = discovered {
        s.vpn_discover.items = items;
        s.vpn_discover.scanned_locations = scanned;
        s.vpn_discover.scanning = false;
        s.vpn_discover.open = true;
    }
}

fn merge_vpn_gateway_state(s: &mut AppState, mut gw: crate::vpn_gateway::VpnGatewaySplitDnsState) {
    let prev_oauth = s.vpn_gateway.oauth_binding_input.clone();
    let prev_test = s.vpn_gateway.oauth_test.clone();
    let prev_adv = s.vpn_gateway.show_advanced;
    let mut prev_setup = s.vpn_gateway.setup.clone();
    let identity_changed = s.vpn_gateway.placement != gw.placement
        || s.vpn_gateway.active_gateway_ip != gw.active_gateway_ip
        || s.vpn_gateway.bridge_tailnet_ip != gw.bridge_tailnet_ip;
    let current_gateway_ip = gw
        .active_gateway_ip
        .as_deref()
        .or(gw.bridge_tailnet_ip.as_deref());
    let report_ip_mismatch = prev_setup
        .verify_report
        .as_ref()
        .and_then(|r| r.gateway_ip.as_deref())
        .is_some_and(|report_ip| current_gateway_ip != Some(report_ip));
    if identity_changed {
        prev_setup.on_gateway_identity_changed();
    } else if report_ip_mismatch {
        prev_setup.verify_report = None;
    }
    if !prev_oauth.text.trim().is_empty() {
        gw.oauth_binding_input = prev_oauth;
    }
    if gw.oauth_test.is_none() {
        gw.oauth_test = prev_test;
    }
    gw.show_advanced = prev_adv;
    gw.setup = prev_setup;
    s.vpn_gateway = gw;
}

pub(crate) fn apply_vpn_gateway_operation_update(
    s: &mut AppState,
    update: crate::vpn_gateway::VpnGatewayOperationUpdate,
) {
    if let Some(gw) = update.gateway_split_dns {
        merge_vpn_gateway_state(s, gw);
    }
    if let Some(packs) = update.packs {
        s.vpn_packs = packs;
    }
    if let Some(report) = update.verify_report {
        let current_gateway_ip = s
            .vpn_gateway
            .active_gateway_ip
            .as_deref()
            .or(s.vpn_gateway.bridge_tailnet_ip.as_deref())
            .map(str::to_owned);
        let placement = s.vpn_gateway.placement.clone();
        s.vpn_gateway.setup.apply_verify_report(
            update.verify_op_id.as_deref(),
            &placement,
            current_gateway_ip.as_deref(),
            report,
        );
    }
    if update.oauth_secret_stored && s.vpn_gateway.setup.verify_after_store {
        s.vpn_gateway.setup.clear_pending_store();
        s.vpn_gateway.setup.wizard_open = false;
        s.submit_vpn_gateway_verify();
    }
}

pub(crate) fn apply_secrets_operation_update(
    s: &mut AppState,
    update: crate::secrets::SecretsOperationUpdate,
) {
    if let Some(providers) = update.providers {
        s.secrets.providers = providers;
    }
    if let Some(bindings) = update.bindings {
        s.secrets.bindings = bindings;
    }
    if let Some((provider, items)) = update.discovered_items {
        s.secrets.discovery.provider = provider;
        s.secrets.discovery.items = items;
        s.secrets.discovery.loading = false;
        s.secrets.discovery.open = true;
    }
    if let Some((name, badge)) = update.test_result {
        s.secrets.test_results.insert(name, badge);
    }
}

pub(crate) fn apply_ingress_operation_update(
    s: &mut AppState,
    update: decode_ingress::IngressOperationUpdate,
) {
    if let Some(info) = update.runtime_info {
        let detail = match info.mux_port {
            Some(mp) => format!("*.sw.localhost · mux :{mp}"),
            None => "*.sw.localhost".into(),
        };
        s.proxy_status = ProxyStatusView {
            checked: true,
            running: info.serving,
            detail,
        };
        s.ingress_runtime = info;
    }
    if let Some(catalog) = update.persona_catalog {
        s.ingress_persona_catalog = catalog;
    }
    if let Some(url) = update.shared_url {
        s.set_toast(format!("Shared at {url}"));
    }
}

fn refresh_readiness_all(core: &Core, app: &AppHandle<AppState>) {
    for subject in ["vpn", "machine", "daemon"] {
        if let Ok(page) = views::read_full_view(core, "readiness", Some(subject)) {
            apply_view_page(app, "readiness", Some(subject), page);
        }
    }
}

pub(crate) fn probe_and_refresh(core: &Core, app: &AppHandle<AppState>) {
    match core.probe() {
        Ok(info) => {
            let id = info.id;
            let build = info.build.unwrap_or_else(|| "unknown".into());
            let epoch = info.epoch.unwrap_or(0);
            let api_max = info.api_max.unwrap_or(8);
            app.update(move |s, _tx| {
                daemon_connected(s);
                s.initial_load_pending = false;
                s.last_error = None;
                if s.daemon_info.is_none() {
                    s.daemon_info = Some(crate::model::DaemonInfoView {
                        id,
                        build,
                        epoch,
                        api_min: api_max,
                        api_max,
                        cached: false,
                        age_ms: 0,
                    });
                }
            });
        }
        Err(err) => {
            let msg = err.to_string();
            app.update(move |s, _tx| {
                daemon_offline(s);
                s.initial_load_pending = false;
                s.set_error(msg);
            });
        }
    }
    for view_name in views::LIVE_VIEW_NAMES {
        if let Ok(page) = views::read_full_view(core, view_name, None) {
            apply_view_page(app, view_name, None, page);
        }
    }
    refresh_readiness_all(core, app);
    app.update(|s, _tx| {
        s.refreshing = false;
    });
}

fn apply_vpn_view_snapshot(s: &mut AppState, page: &ViewPage) {
    s.vpn_age_ms = page.age_ms;
    s.vpn_profiles = crate::vpn_profiles::decode_vpn_profiles(page);
    if let Some(gw) = crate::vpn_gateway::decode_vpn_gateway_split_dns(page) {
        merge_vpn_gateway_state(s, gw);
    }
    s.vpn_packs = crate::vpn_gateway::decode_vpn_packs(page);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_vpn_view_snapshot_clears_deleted_profiles_and_packs() {
        let mut state = AppState::default();
        let populated = ViewPage {
            name: "vpn".into(),
            cursor: Some("c1".into()),
            cached: false,
            age_ms: 0,
            fold: None,
            continuation: None,
            body: serde_json::json!({
                "rows": [
                    {
                        "current": {
                            "kind": "profile:work",
                            "profile": {
                                "id": "work",
                                "driver": "openvpn",
                                "state": "connected",
                                "enabled": true,
                                "default": true,
                                "domains": ["corp.example"]
                            }
                        }
                    },
                    {
                        "current": {
                            "kind": "vpn_pack:corp-vpn",
                            "vpn_pack": {
                                "bundle": "corp-vpn",
                                "rules": [{"pattern": "corp.example", "mode": "vpn", "kind": "domain"}]
                            }
                        }
                    }
                ]
            })
            .to_string(),
        };
        apply_vpn_view_snapshot(&mut state, &populated);
        assert_eq!(state.vpn_profiles.len(), 1);
        assert_eq!(state.vpn_packs.len(), 1);

        let cleared = ViewPage {
            name: "vpn".into(),
            cursor: Some("c2".into()),
            cached: false,
            age_ms: 0,
            fold: None,
            continuation: None,
            body: serde_json::json!({
                "rows": [
                    {
                        "current": {
                            "kind": "placement",
                            "placement": {"mode": "managed", "profiles_count": 0}
                        }
                    }
                ]
            })
            .to_string(),
        };
        apply_vpn_view_snapshot(&mut state, &cleared);
        assert!(state.vpn_profiles.is_empty());
        assert!(state.vpn_packs.is_empty());
    }
    use sw_client_core::Outcome;
    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    #[test]
    fn merge_vpn_gateway_state_invalidates_stale_verify_report_on_identity_change() {
        use crate::vpn_gateway::VpnGatewaySplitDnsState;
        use crate::vpn_gateway_setup::GatewayVerifyReportItem;

        let make_report = |ip: Option<&str>| GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: ip.map(str::to_owned),
            advertised_prefix: Some("198.18.0.0/16".into()),
            vantage_point: Some("local-macos".into()),
            checked_at: Some("2026-12-06T18:30:00Z".into()),
            setup_verdict: "ok".into(),
            local_reachability: "ok".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        };

        let make_gw = |placement: &str, active_ip: Option<&str>, bridge_ip: Option<&str>| {
            VpnGatewaySplitDnsState {
                loaded: true,
                placement: placement.into(),
                healthy: true,
                active_gateway_ip: active_ip.map(str::to_owned),
                active_gateway_online: active_ip.is_some(),
                bridge_running: bridge_ip.is_some(),
                bridge_tailnet_ip: bridge_ip.map(str::to_owned),
                ..VpnGatewaySplitDnsState::default()
            }
        };

        // Preserves verify_report when placement, active_gateway_ip, and bridge_tailnet_ip are unchanged.
        let mut state = AppState::scene_vpn();
        state.vpn_gateway = make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42"));
        state.vpn_gateway.setup.verify_report = Some(make_report(Some("100.64.0.42")));
        merge_vpn_gateway_state(
            &mut state,
            make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42")),
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_some(),
            "unchanged gateway identity should preserve verify_report"
        );

        // Invalidates verify_report when placement changes.
        merge_vpn_gateway_state(
            &mut state,
            make_gw("remote", Some("100.64.0.42"), Some("100.64.0.42")),
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_none(),
            "placement change must invalidate stale verify_report"
        );

        // Invalidates verify_report when active_gateway_ip changes.
        state.vpn_gateway = make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42"));
        state.vpn_gateway.setup.verify_report = Some(make_report(Some("100.64.0.42")));
        merge_vpn_gateway_state(
            &mut state,
            make_gw("local-macos", Some("100.64.0.99"), Some("100.64.0.42")),
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_none(),
            "active_gateway_ip change must invalidate stale verify_report"
        );

        // Invalidates verify_report when bridge_tailnet_ip changes.
        state.vpn_gateway = make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42"));
        state.vpn_gateway.setup.verify_report = Some(make_report(Some("100.64.0.42")));
        merge_vpn_gateway_state(
            &mut state,
            make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.77")),
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_none(),
            "bridge_tailnet_ip change must invalidate stale verify_report"
        );

        // Invalidates verify_report when report.gateway_ip no longer matches current gateway IP.
        state.vpn_gateway = make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42"));
        state.vpn_gateway.setup.verify_report = Some(make_report(Some("100.64.0.10")));
        merge_vpn_gateway_state(
            &mut state,
            make_gw("local-macos", Some("100.64.0.42"), Some("100.64.0.42")),
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_none(),
            "mismatched verify_report.gateway_ip must invalidate stale verify_report"
        );
    }

    #[test]
    fn fake_daemon_views_machine_start_and_code_entry_round_trip() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture_path = fixture_root.join("client-s1.yaml");
        let fixture = load_client_fixture(fixture_path.display().to_string())
            .expect("load client-s1 fixture");

        let dir = tempfile::Builder::new()
            .prefix("sw-desk-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");

        let vpn_sample = serde_json::json!({
            "contract_version": 9,
            "view": "vpn",
            "cursor": "dmn_01mac:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000020",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 10 },
            "contradictions": [],
            "coverage": [],
            "rows": [
                {
                    "key": "profile:work",
                    "current": {
                        "kind": "profile:work",
                        "profile": {
                            "id": "work",
                            "driver": "openvpn",
                            "placement": "userspace",
                            "default": true,
                            "state": "connected",
                            "domains": ["corp.example"],
                            "routes": ["10.0.0.0/8"],
                            "has_config_file": true
                        }
                    }
                },
                {
                    "key": "gateway_split_dns",
                    "current": {
                        "kind": "gateway_split_dns",
                        "gateway_split_dns": {
                            "placement": "local-linux",
                            "healthy": true,
                            "active_gateway_ip": "100.64.0.42",
                            "active_gateway_online": true,
                            "stale_domains": [],
                            "findings": []
                        }
                    }
                }
            ],
            "omissions": { "rows": 0 }
        })
        .to_string();
        fake.serve_view("vpn".into(), None, vpn_sample)
            .expect("serve vpn view");

        let cfg = make_core_config(sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");

        let machines_page = core
            .view("machines".into(), None, None, None)
            .expect("read machines view");
        let machines = decode::decode_machines(&machines_page);
        assert_eq!(machines.len(), 2);
        assert_eq!(machines[0].machine, "apple/int-9299");

        let vpn_page = core
            .view("vpn".into(), None, None, None)
            .expect("read vpn view");
        let profiles = crate::vpn_profiles::decode_vpn_profiles(&vpn_page);
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].is_connected());
        let gw = crate::vpn_gateway::decode_vpn_gateway_split_dns(&vpn_page)
            .expect("decode gateway_split_dns");
        assert_eq!(gw.placement, "local-linux");

        let sub = core
            .submit(
                sw_names::MACHINE_START_V1.into(),
                serde_json::json!({ "machine": "apple/int-9299" }).to_string(),
                None,
            )
            .expect("submit machine.start.v1");
        assert_eq!(sub.outcome, Outcome::Accepted);
        let op = sub.operation.expect("operation returned");

        let code_row = serde_json::json!({
            "operation": op.id,
            "tree_root": op.id,
            "subject": "vpn:work",
            "summary": "Enter VPN MFA code",
            "asked_at": "2026-11-27T15:30:00Z",
            "deadline": "2026-11-27T15:35:00Z",
            "answer_key": "attempt-1",
            "action": sw_names::VPN_PROFILE_CONNECT_V1,
            "replies": [],
            "on_expiry": "fail",
            "interaction": {
                "kind": "code_entry",
                "subject": "vpn:work",
                "account": "vpn",
                "purpose": "Enter MFA code",
                "attempt": "attempt-1",
                "place": "app",
                "secret_path": "stdin_once"
            }
        });
        fake.raise(op.id.clone(), code_row.to_string())
            .expect("raise code_entry decision");

        let dec_page = core
            .view("decisions".into(), None, None, None)
            .expect("read decisions view");
        let decisions = decode::decode_decisions(&dec_page);
        assert_eq!(decisions.len(), 1);
        assert!(decisions[0].is_code_entry());

        let ans = core
            .answer(
                op.id,
                decisions[0].attempt_key().to_owned(),
                serde_json::json!({ "code": "123456" }).to_string(),
            )
            .expect("answer code_entry");
        assert_eq!(ans.outcome, Outcome::Accepted);
        assert!(
            !ans.intent.arguments.contains("123456"),
            "one-shot code must not be stored in SQLite"
        );
        drop(fake);
    }

    #[test]
    #[ignore = "requires a live forged daemon socket on the host"]
    fn live_daemon_socket_views_decode() {
        let sock = crate::platform::resolve_socket_path();
        assert!(
            Path::new(&sock).exists(),
            "expected live daemon socket at {sock}"
        );
        let dir = tempfile::Builder::new()
            .prefix("sw-live-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let store = dir.path().join("live-check.db");
        let cfg = make_core_config(sock, &store);
        let core = Core::new(cfg).expect("open core");

        let info = core.probe().expect("probe live forged daemon");
        assert!(!info.id.is_empty());

        let daemon_page = core
            .view("daemon".into(), None, None, None)
            .expect("daemon view");
        let daemon = decode::decode_daemon(&daemon_page).expect("decode live daemon view");
        assert_eq!(daemon.id, info.id);

        for name in [
            "machines",
            "decisions",
            "providers",
            "endpoints",
            "shares",
            "grants",
            "personas",
        ] {
            let page = core
                .view(name.into(), None, None, None)
                .unwrap_or_else(|e| panic!("live view {name} failed: {e}"));
            match name {
                "machines" => drop(decode::decode_machines(&page)),
                "decisions" => drop(decode::decode_decisions(&page)),
                "providers" => drop(decode::decode_providers(&page)),
                "endpoints" => drop(decode_ingress::decode_endpoints(&page)),
                "shares" => drop(decode_ingress::decode_shares(&page)),
                "grants" => drop(decode_ingress::decode_grants(&page)),
                "personas" => drop(decode_ingress::decode_personas(&page)),
                _ => {}
            }
        }
        for optional in ["vpn", "peers"] {
            if let Ok(page) = core.view(optional.into(), None, None, None) {
                match optional {
                    "vpn" => {
                        drop(crate::vpn_profiles::decode_vpn_profiles(&page));
                        drop(crate::vpn_gateway::decode_vpn_gateway_split_dns(&page));
                        drop(crate::vpn_gateway::decode_vpn_packs(&page));
                    }
                    "peers" => drop(decode_ingress::decode_peer_labels(&page)),
                    _ => {}
                }
            }
        }
        let obs = core
            .submit(sw_names::VPN_PROFILES_OBSERVE_V1.into(), "{}".into(), None)
            .expect("submit vpn.profiles.observe.v1");
        assert_eq!(obs.outcome, Outcome::Accepted);
        if let Some(mut op) = obs.operation {
            if !op.terminal {
                struct DoneWaiter(mpsc::Sender<()>);
                impl sw_client_core::StreamListener for DoneWaiter {
                    fn on_frame(&self, _frame: sw_client_core::Frame) {
                        if self.0.send(()).is_err() {}
                    }
                    fn on_snapshot(&self, _page: ViewPage) {}
                    fn on_operation(&self, _record: OperationRecord) {
                        if self.0.send(()).is_err() {}
                    }
                    fn on_state(&self, state: sw_client_core::StreamState) {
                        if matches!(state, sw_client_core::StreamState::Ended { .. })
                            && self.0.send(()).is_err()
                        {}
                    }
                }
                let (tx, rx) = mpsc::channel();
                let sub = core.events(op.id.clone(), op.cursor.clone(), Arc::new(DoneWaiter(tx)));
                for _ in 0..10 {
                    if let Ok(updated) = core.operation(op.id.clone()) {
                        op = updated;
                        if op.terminal {
                            break;
                        }
                    }
                    if rx
                        .recv_timeout(std::time::Duration::from_millis(200))
                        .is_err()
                    {
                        break;
                    }
                }
                sub.cancel();
            }
            assert!(
                crate::vpn_profiles::decode_vpn_profiles_operation(&op).is_some(),
                "expected profiles list in vpn.profiles.observe.v1 result: {}",
                op.body
            );
        }
    }
}

//! Live `forge-client-core` background worker bridged into Rune via `AppHandle::update`.
//!
//! All socket I/O, View SSE subscriptions, Operation journal streams, and raw log streams
//! execute off the UI thread. The UI thread never blocks on I/O and never polls.

mod custody;
pub(crate) mod decode;
pub(crate) mod decode_ingress;
mod decode_op;
mod devices;
mod devices_urgent;
mod emulator;
mod emulator_stream;
mod idle_worker;
mod io_fabric;
mod listeners;
mod network;
mod operations;
pub(crate) mod repair;
mod retirement;
pub(crate) mod updates;
mod updates_actions;
mod updates_coupled;
mod updates_worker;
pub(crate) mod views;
mod worker;
mod worker_helpers;
mod worker_submit;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use rune::{AppHandle, NativeSurface};
use sw_client_core::{Core, CoreConfig, ViewPage, default_config};

pub(crate) use custody::SeatCommand;
#[cfg(test)]
use operations::merge_vpn_gateway_state;
use operations::merge_vpn_gateway_state_changed;
pub(crate) use operations::{
    apply_ingress_operation_update, apply_secrets_operation_update,
    apply_vpn_gateway_operation_update, apply_vpn_log_update, apply_vpn_operation_updates,
    collect_operation_invalidated_views, settle_vpn_operation, update_operation_record,
    update_operation_record_cached,
};
pub(crate) use updates_actions::UpdateCommand;

use crate::model::DaemonStatus;
use crate::prefs::DesktopPrefs;
use crate::state::AppState;

/// Commands dispatched from UI handlers to the background `forge-client-core` worker.
#[derive(Debug, Clone)]
pub(crate) enum BackendCommand {
    ProbeAndRefresh,
    RefreshView {
        view_name: String,
        attempt: u8,
    },
    ActivateSectionViews(crate::nav::Section),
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
    ScheduleLogFlush {
        buffer: Arc<listeners::LogBatchBuffer>,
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
    DeviceStartLocalAgent,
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
    /// Local `io-fabric` audio and peripheral routing action.
    IoRouting(crate::io_routing::IoFabricAction),
    /// Desktop self-update, host upgrade and fleet-convergence commands.
    Update(UpdateCommand),
    Shutdown,
}

impl BackendCommand {
    // These UI commands must retain FIFO order with View Screen. They are
    // submitted only by BackendHandle and released after worker dispatch.
    fn orders_screen_start(&self) -> bool {
        matches!(
            self,
            Self::DeviceSeat(_)
                | Self::DevicePresleep { .. }
                | Self::DeviceShare { .. }
                | Self::DeviceStop { .. }
                | Self::DeviceFocus { .. }
                | Self::DevicePermission { .. }
                | Self::SaveHostConfig { .. }
                | Self::SaveApprovals { .. }
                | Self::ConnectDevice(..)
                | Self::ReauthTailscale
        )
    }
}

/// Cloneable UI-to-worker handle held inside `AppState`.
///
/// The worker thread is owned by `WorkerOwner` (kept alive until the last handle drops, when
/// sending `Shutdown` lets the worker cancel all subscriptions and exit cleanly).
#[must_use = "dropping the last BackendHandle shuts down the background worker"]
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
        self.urgent.close();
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
    #[cfg(test)]
    pub(crate) fn test_channel() -> (Self, mpsc::Receiver<BackendCommand>) {
        let app = rune::App::new(rune::AppSpec::new(
            "test",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let (tx, rx) = mpsc::channel();
        let owner_tx = tx.clone();
        let urgent = Arc::new(devices::Urgent::new(app.handle()));
        (
            Self {
                tx,
                _owner: Arc::new(WorkerOwner {
                    urgent,
                    tx: owner_tx,
                    thread: Mutex::new(None),
                    done_rx: Mutex::new(None),
                }),
            },
            rx,
        )
    }

    /// Sends `cmd` to the worker; `false` when the worker has stopped.
    pub(crate) fn send(&self, cmd: BackendCommand) -> bool {
        let urgent = &self._owner.urgent;
        match cmd {
            BackendCommand::DeviceScreenCancel(attempt) => urgent.cancel(&attempt, "cancelled"),
            BackendCommand::DeviceScreenStop { peer, session_id } => urgent.stop(peer, session_id),
            BackendCommand::DeviceSeat(SeatCommand::Lockdown { locked }) => urgent.lockdown(locked),
            cmd => {
                use std::sync::atomic::Ordering;
                if let BackendCommand::DeviceScreenStart {
                    peer,
                    peer_label,
                    attempt,
                } = &cmd
                {
                    if !urgent.register(peer.clone(), attempt) {
                        worker::start_unavailable(&urgent.app, attempt.clone());
                        return false;
                    }
                    if let (Some(queue), Some(core)) = (urgent.screens.get(), urgent.core.get())
                        && urgent.screen_barriers.load(Ordering::Acquire) == 0
                    {
                        return queue.send(
                            urgent,
                            core.clone(),
                            peer.clone(),
                            peer_label.clone(),
                            attempt.clone(),
                        );
                    }
                }
                if cmd.orders_screen_start() {
                    urgent.screen_barriers.fetch_add(1, Ordering::Release);
                }
                if let Err(mpsc::SendError(failed)) = self.tx.send(cmd) {
                    if failed.orders_screen_start() {
                        urgent.screen_barriers.fetch_sub(1, Ordering::Release);
                    }
                    match failed {
                        BackendCommand::DeviceScreenStart { attempt, .. } => {
                            worker::start_unavailable(&urgent.app, attempt)
                        }
                        BackendCommand::DeviceShare { .. } | BackendCommand::DeviceStop { .. } => {
                            urgent.app.update_if(|s, _| {
                                std::mem::replace(&mut s.devices.sharing_busy, false)
                            });
                        }
                        BackendCommand::DeviceSeat(
                            SeatCommand::Pair { .. } | SeatCommand::Redeem { .. },
                        ) => {
                            // ast-grep-ignore: no-unconditional-ui-update -- worker failure clears pairing busy and surfaces error
                            urgent.app.update(|s, _| {
                                s.devices.custody.pairing.busy = false;
                                s.devices.custody.pairing.error =
                                    Some("Backend worker unavailable".into());
                            });
                        }
                        BackendCommand::DeviceSeat(SeatCommand::Stress(_)) => {
                            // ast-grep-ignore: no-unconditional-ui-update -- stop_stress clears stress state on worker failure
                            urgent.app.update(|s, _| {
                                let _directive = s.devices.screen_viewer.waterfall.stop_stress();
                            });
                        }
                        BackendCommand::IoRouting(_) => {
                            urgent.app.update_if(|s, _| {
                                std::mem::replace(&mut s.devices.io_routing.panel.busy, false)
                            });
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
        self._owner.urgent.close();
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
    // ast-grep-ignore: no-bare-thread-spawn-backend -- home(primary backend command worker owned by WorkerOwner)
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
    // ast-grep-ignore: no-unconditional-ui-update -- surfaces a one-shot toast or error notification
    app.update(move |s, _tx| {
        if is_error {
            s.set_error(msg);
        } else {
            s.set_toast(msg);
        }
    });
}

pub(crate) fn push_error_detailed(app: &AppHandle<AppState>, (human, raw): (String, String)) {
    // ast-grep-ignore: no-unconditional-ui-update -- surfaces a one-shot detailed error notification
    app.update(move |s, _tx| {
        s.set_error_detailed(human, raw);
    });
}

fn daemon_offline(s: &mut AppState) {
    s.daemon_status = DaemonStatus::Offline;
    s.devices
        .clear_on_daemon_offline("Local daemon is offline".into());
}

/// Pre-decoded View payload computed off the UI thread so `app.update_if` never parses JSON.
#[derive(Debug)]
enum DecodedViewPayload {
    Daemon(Option<crate::model::DaemonInfoView>),
    Machines {
        machines: Vec<crate::model::MachineInfo>,
        warnings: Vec<crate::model::MachineCoverageWarning>,
    },
    Vpn {
        profiles: Vec<crate::vpn_profiles::VpnProfileItem>,
        gateway: Option<Box<crate::vpn_gateway::VpnGatewaySplitDnsState>>,
        packs: Vec<crate::vpn_gateway::VpnPackItem>,
    },
    SecretsProviders(Vec<crate::secrets::SecretProviderItem>),
    SecretsBindings(Vec<crate::secrets::SecretBindingItem>),
    Decisions(Vec<crate::model::DecisionItem>),
    Issues(Vec<crate::model::IssueItem>),
    Providers(Vec<crate::model::ProviderItem>),
    Endpoints(Vec<crate::ingress::IngressEndpointRow>),
    Shares(Vec<crate::ingress::IngressShareRow>),
    Grants(Vec<crate::ingress::IngressGrantRow>),
    Personas(Vec<crate::ingress::IngressPersonaBinding>),
    Updates(Box<Result<crate::updates::DecodedUpdatesPage, String>>),
    Peers {
        labels: std::collections::BTreeMap<String, String>,
        peers: Vec<crate::model::PeerSummary>,
        fleet_peers: Vec<crate::fleet::FleetPeer>,
    },
    Contexts(Option<String>),
    Readiness {
        subject: Option<String>,
        instance: Option<String>,
        steps: Vec<crate::model::ReadinessStep>,
    },
    Unknown,
}

fn decode_merged_view(
    view_name: &str,
    subject: Option<&str>,
    instance: Option<&str>,
    merged: &views::MergedViewPage,
) -> DecodedViewPayload {
    let root = &merged.value;
    match view_name {
        "daemon" => DecodedViewPayload::Daemon(decode::decode_daemon_from_value(
            root,
            merged.meta.cached,
            merged.meta.age_ms,
        )),
        "machines" => DecodedViewPayload::Machines {
            machines: decode::decode_machines_from_value(root),
            warnings: decode::decode_machines_coverage_from_value(root),
        },
        "vpn" => DecodedViewPayload::Vpn {
            profiles: crate::vpn_profiles::decode_vpn_profiles_from_value(root),
            gateway: crate::vpn_gateway::decode_vpn_gateway_split_dns_from_value(root)
                .map(Box::new),
            packs: crate::vpn_gateway::decode_vpn_packs_from_value(root),
        },
        "secrets_providers" => DecodedViewPayload::SecretsProviders(
            crate::secrets::decode_secret_providers_from_value(root),
        ),
        "secrets_bindings" => DecodedViewPayload::SecretsBindings(
            crate::secrets::decode_secret_bindings_from_value(root),
        ),
        "decisions" => DecodedViewPayload::Decisions(decode::decode_decisions_from_value(root)),
        "issues" => DecodedViewPayload::Issues(decode::decode_issues_from_value(root)),
        "providers" => DecodedViewPayload::Providers(decode::decode_providers_from_value(root)),
        "endpoints" => {
            DecodedViewPayload::Endpoints(decode_ingress::decode_endpoints_from_value(root))
        }
        "shares" => DecodedViewPayload::Shares(decode_ingress::decode_shares_from_value(root)),
        "grants" => DecodedViewPayload::Grants(decode_ingress::decode_grants_from_value(root)),
        "personas" => {
            DecodedViewPayload::Personas(decode_ingress::decode_personas_from_value(root))
        }
        "updates" => {
            let page = merged.to_view_page();
            DecodedViewPayload::Updates(Box::new(crate::updates::decode_updates_page(&page)))
        }
        "peers" => DecodedViewPayload::Peers {
            labels: decode_ingress::decode_peer_labels_from_value(root),
            peers: decode_ingress::decode_peers_from_value(root),
            fleet_peers: crate::fleet::decode_peer_releases_from_value(root),
        },
        "contexts" => DecodedViewPayload::Contexts(decode::decode_active_context_from_value(root)),
        "readiness" => DecodedViewPayload::Readiness {
            subject: subject.map(str::to_owned),
            instance: instance.map(str::to_owned),
            steps: decode::decode_readiness_from_value(root),
        },
        _ => DecodedViewPayload::Unknown,
    }
}

#[cfg(test)]
fn daemon_connected(s: &mut AppState) {
    let _ = daemon_connected_changed(s);
}

fn daemon_connected_changed(s: &mut AppState) -> bool {
    let was_live = s.is_live();
    let changed = s.daemon_status != DaemonStatus::Connected;
    s.daemon_status = DaemonStatus::Connected;
    if !was_live && let Some(worker) = &s.backend {
        worker.send(BackendCommand::RefreshDeviceSeats);
    }
    changed
}

fn apply_decoded_view(
    app: &AppHandle<AppState>,
    cached: bool,
    age_ms: u64,
    payload: DecodedViewPayload,
    claim: Option<(Arc<views::ViewSnapshotCache>, views::SnapshotClaim)>,
) {
    apply_decoded_view_guarded(app, cached, age_ms, payload, claim, None);
}

fn apply_decoded_view_guarded(
    app: &AppHandle<AppState>,
    cached: bool,
    age_ms: u64,
    payload: DecodedViewPayload,
    claim: Option<(Arc<views::ViewSnapshotCache>, views::SnapshotClaim)>,
    guard: Option<views::ApplyGuard>,
) {
    app.update_if(move |s, _tx| {
        if let Some(ref g) = guard
            && !g.is_current()
        {
            return false;
        }
        if let Some((ref cache, ref tok)) = claim
            && !cache.try_commit(tok)
        {
            return false;
        }
        let mut changed = false;
        if !cached {
            changed |= daemon_connected_changed(s);
            if s.machines_age_observed_at.take().is_some()
                | s.vpn_age_observed_at.take().is_some()
                | s.daemon_age_observed_at.take().is_some()
            {
                changed = true;
            }
        }
        match payload {
            DecodedViewPayload::Daemon(info) => {
                if let Some(info) = info {
                    if cached {
                        s.daemon_age_observed_at = Some(worker::now_monotonic());
                    }
                    if s.daemon_info.as_ref() != Some(&info) {
                        if cached
                            && s.daemon_info
                                .as_ref()
                                .is_some_and(|prev| prev.id != info.id)
                            && let Some((ref cache, _)) = claim
                        {
                            cache.invalidate_all_except("daemon");
                        }
                        s.daemon_info = Some(info);
                        changed = true;
                    }
                }
            }
            DecodedViewPayload::Machines { machines, warnings } => {
                changed |= worker_helpers::settle_initial_view(s, "machines");
                if s.machines != machines {
                    s.replace_machines(machines);
                    changed = true;
                }
                if s.machines_coverage_warnings != warnings {
                    s.machines_coverage_warnings = warnings;
                    changed = true;
                }
                if s.machines_cached != cached {
                    s.machines_cached = cached;
                    changed = true;
                }
                if cached {
                    s.machines_age_observed_at = Some(worker::now_monotonic());
                    if s.machines_age_ms / 1000 != age_ms / 1000 {
                        changed = true;
                    }
                }
                s.machines_age_ms = age_ms;
            }
            DecodedViewPayload::Vpn {
                profiles,
                gateway,
                packs,
            } => {
                if cached {
                    s.vpn_age_observed_at = Some(worker::now_monotonic());
                    if s.vpn_age_ms / 1000 != age_ms / 1000 {
                        changed = true;
                    }
                }
                s.vpn_age_ms = age_ms;
                if s.vpn_profiles != profiles {
                    s.vpn_profiles = profiles;
                    changed = true;
                }
                if let Some(gw) = gateway {
                    changed |= merge_vpn_gateway_state_changed(s, *gw);
                }
                if s.vpn_packs != packs {
                    s.vpn_packs = packs;
                    changed = true;
                }
            }
            DecodedViewPayload::SecretsProviders(providers) => {
                if s.secrets.providers != providers {
                    s.secrets.providers = providers;
                    changed = true;
                }
            }
            DecodedViewPayload::SecretsBindings(bindings) => {
                if s.secrets.bindings != bindings {
                    s.secrets.bindings = bindings;
                    changed = true;
                }
            }
            DecodedViewPayload::Decisions(decisions) => {
                if s.decisions != decisions {
                    s.decisions = decisions;
                    changed = true;
                }
                prune_stale_decision_state(s);
                s.deliver_pending_oauth_secret();
                s.apply_desktop_auto_approve();
            }
            DecodedViewPayload::Issues(issues) => {
                if s.issues != issues {
                    s.issues = issues;
                    changed = true;
                }
            }
            DecodedViewPayload::Providers(providers) => {
                changed |= worker_helpers::settle_initial_view(s, "providers");
                if s.providers != providers {
                    s.providers = providers;
                    changed = true;
                }
            }
            DecodedViewPayload::Endpoints(endpoints) => {
                if s.ingress_endpoints != endpoints {
                    s.ingress_endpoints = endpoints;
                    changed = true;
                }
            }
            DecodedViewPayload::Shares(shares) => {
                if s.ingress_shares != shares {
                    s.ingress_shares = shares;
                    changed = true;
                }
            }
            DecodedViewPayload::Grants(grants) => {
                if s.ingress_grants != grants {
                    s.ingress_grants = grants;
                    changed = true;
                }
            }
            DecodedViewPayload::Personas(personas) => {
                if s.ingress_personas != personas {
                    s.ingress_personas = personas;
                    changed = true;
                }
            }
            DecodedViewPayload::Updates(decoded) => {
                changed |= updates::apply_decoded_page(s, *decoded);
            }
            DecodedViewPayload::Peers {
                labels,
                peers,
                fleet_peers,
            } => {
                if s.peer_labels != labels {
                    s.peer_labels = labels;
                    changed = true;
                }
                let peer_names = decode_ingress::peer_names_map(&peers);
                if s.peer_names != peer_names {
                    s.peer_names = peer_names;
                    changed = true;
                }
                let peer_reachable = decode_ingress::peer_reachable_map(&peers);
                if s.peer_reachable != peer_reachable {
                    s.peer_reachable = peer_reachable;
                    changed = true;
                }
                if s.fleet.peers != fleet_peers {
                    s.fleet.peers = fleet_peers;
                    changed = true;
                }
            }
            DecodedViewPayload::Contexts(active) => {
                if let Some(active) = active
                    && (s.context_name != active || !s.context_from_view)
                {
                    let ctx_changed = s.context_name != active;
                    s.context_name = active;
                    s.context_from_view = true;
                    if ctx_changed && let Some((ref cache, _)) = claim {
                        cache.invalidate_all_except("contexts");
                        if let Some(worker) = &s.backend {
                            worker.send(BackendCommand::ProbeAndRefresh);
                        }
                    }
                    changed = true;
                }
            }
            DecodedViewPayload::Readiness {
                subject,
                instance,
                steps,
            } => match subject.as_deref() {
                Some("vpn") => {
                    if s.vpn_readiness != steps {
                        s.vpn_readiness = steps;
                        changed = true;
                    }
                }
                Some("machine") => {
                    if let Some(key) = instance {
                        let scoped_key = if key.contains(':') {
                            key
                        } else {
                            let owner = s.self_daemon_id().unwrap_or("local");
                            format!("{owner}:{key}")
                        };
                        if s.machine_readiness_by_instance.get(&scoped_key) != Some(&steps) {
                            s.machine_readiness_by_instance.insert(scoped_key, steps);
                            changed = true;
                        }
                    } else if s.machine_readiness != steps {
                        s.machine_readiness = steps;
                        changed = true;
                    }
                }
                Some("daemon") if s.daemon_readiness != steps => {
                    s.daemon_readiness = steps;
                    changed = true;
                }
                _ => {}
            },
            DecodedViewPayload::Unknown => {}
        }
        let had_emu = s.embedded_emulator.is_some();
        s.check_emulator();
        if had_emu && s.embedded_emulator.is_none() {
            changed = true;
        }
        changed
    });
}

pub(crate) fn apply_merged_view_cached(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    instance: Option<&str>,
    merged: &views::MergedViewPage,
    view_cache: &Arc<views::ViewSnapshotCache>,
) {
    apply_merged_view_cached_guarded(app, view_name, subject, instance, merged, view_cache, None);
}

pub(crate) fn apply_merged_view_cached_at_epoch(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    instance: Option<&str>,
    merged: &views::MergedViewPage,
    view_cache: &Arc<views::ViewSnapshotCache>,
    expected_epoch: u64,
) {
    let Some(claim) = view_cache.claim_at_epoch(
        view_name,
        subject,
        instance,
        &merged.meta,
        merged.body_hash,
        expected_epoch,
    ) else {
        return;
    };
    let payload = decode_merged_view(view_name, subject, instance, merged);
    apply_decoded_view_guarded(
        app,
        merged.meta.cached,
        merged.meta.age_ms,
        payload,
        Some((Arc::clone(view_cache), claim)),
        None,
    );
}

pub(crate) fn apply_merged_view_cached_guarded(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    instance: Option<&str>,
    merged: &views::MergedViewPage,
    view_cache: &Arc<views::ViewSnapshotCache>,
    guard: Option<views::ApplyGuard>,
) {
    let claim = if let Some(ref g) = guard {
        if !g.is_current() {
            return;
        }
        view_cache.claim_at_epoch(
            view_name,
            subject,
            instance,
            &merged.meta,
            merged.body_hash,
            g.expected_epoch,
        )
    } else {
        view_cache.claim(view_name, subject, instance, &merged.meta, merged.body_hash)
    };
    let Some(claim) = claim else {
        return;
    };
    let payload = decode_merged_view(view_name, subject, instance, merged);
    apply_decoded_view_guarded(
        app,
        merged.meta.cached,
        merged.meta.age_ms,
        payload,
        Some((Arc::clone(view_cache), claim)),
        guard,
    );
}

pub(crate) fn apply_view_page_cached(
    app: &AppHandle<AppState>,
    view_name: &str,
    subject: Option<&str>,
    page: ViewPage,
    view_cache: &Arc<views::ViewSnapshotCache>,
) {
    let merged = views::MergedViewPage::from_single(page);
    apply_merged_view_cached(app, view_name, subject, None, &merged, view_cache);
}

pub(crate) fn refresh_readiness_all_cached(
    core: &Core,
    app: &AppHandle<AppState>,
    view_cache: Option<&Arc<views::ViewSnapshotCache>>,
) {
    for subject in ["vpn", "machine", "daemon"] {
        let guard = view_cache.map(|cache| cache.snapshot_guard());
        if let Ok(merged) = views::read_full_view_merged(core, "readiness", Some(subject)) {
            if let Some(cache) = view_cache {
                apply_merged_view_cached_guarded(
                    app,
                    "readiness",
                    Some(subject),
                    None,
                    &merged,
                    cache,
                    guard,
                );
            } else {
                let payload = decode_merged_view("readiness", Some(subject), None, &merged);
                apply_decoded_view(app, merged.meta.cached, merged.meta.age_ms, payload, None);
            }
        }
    }
}

pub(crate) fn probe_daemon_once(
    core: &Core,
    app: &AppHandle<AppState>,
    view_cache: Option<&Arc<views::ViewSnapshotCache>>,
) {
    match core.probe() {
        Ok(info) => {
            let id = info.id;
            let build = info.build.unwrap_or_else(|| "unknown".into());
            let epoch = info.epoch.unwrap_or(0);
            let api_max = info.api_max.unwrap_or(8);
            if let Some(cache) = view_cache {
                cache.sync_scope(Some(&id), core.context().as_deref());
            }
            app.update_if(move |s, _tx| {
                let mut changed = daemon_connected_changed(s);
                if s.machines_age_observed_at.take().is_some()
                    | s.vpn_age_observed_at.take().is_some()
                    | s.daemon_age_observed_at.take().is_some()
                {
                    changed = true;
                }
                if s.last_error.take().is_some() {
                    changed = true;
                }
                if s.daemon_info.as_ref().is_none_or(|cur| cur.id != id) {
                    s.daemon_info = Some(crate::model::DaemonInfoView {
                        id,
                        build,
                        epoch,
                        api_min: api_max,
                        api_max,
                        cached: false,
                        age_ms: 0,
                    });
                    changed = true;
                }
                changed
            });
        }
        Err(err) => {
            if let Some(cache) = view_cache {
                cache.clear();
            }
            let msg = err.to_string();
            // ast-grep-ignore: no-unconditional-ui-update -- probe failure transitions app to offline state
            app.update(move |s, _tx| {
                daemon_offline(s);
                s.initial_load_pending = false;
                let now = worker::now_monotonic();
                if s.machines_age_ms > 0 && s.machines_age_observed_at.is_none() {
                    s.machines_age_observed_at = Some(now);
                }
                if s.vpn_age_ms > 0 && s.vpn_age_observed_at.is_none() {
                    s.vpn_age_observed_at = Some(now);
                }
                if s.daemon_info.as_ref().is_some_and(|d| d.age_ms > 0)
                    && s.daemon_age_observed_at.is_none()
                {
                    s.daemon_age_observed_at = Some(now);
                }
                s.set_error(msg);
            });
        }
    }
}

pub(crate) fn probe_and_refresh_cached(
    core: &Core,
    app: &AppHandle<AppState>,
    view_cache: &Arc<views::ViewSnapshotCache>,
) {
    probe_and_refresh_inner(core, app, Some(view_cache));
}

fn probe_and_refresh_inner(
    core: &Core,
    app: &AppHandle<AppState>,
    view_cache: Option<&Arc<views::ViewSnapshotCache>>,
) {
    probe_daemon_once(core, app, view_cache);
    for view_name in views::LIVE_VIEW_NAMES {
        let guard = view_cache.map(|cache| cache.snapshot_guard());
        if let Ok(merged) = views::read_full_view_merged(core, view_name, None) {
            if let Some(cache) = view_cache {
                apply_merged_view_cached_guarded(app, view_name, None, None, &merged, cache, guard);
            } else {
                let payload = decode_merged_view(view_name, None, None, &merged);
                apply_decoded_view(app, merged.meta.cached, merged.meta.age_ms, payload, None);
            }
        }
    }
    refresh_readiness_all_cached(core, app, view_cache);
    app.update_if(|s, _tx| {
        if s.refreshing {
            s.refreshing = false;
            true
        } else {
            false
        }
    });
}

#[cfg(test)]
fn apply_vpn_view_snapshot(s: &mut AppState, page: &ViewPage) {
    s.vpn_age_ms = page.age_ms;
    s.vpn_profiles = crate::vpn_profiles::decode_vpn_profiles(page);
    if let Some(gw) = crate::vpn_gateway::decode_vpn_gateway_split_dns(page) {
        merge_vpn_gateway_state(s, gw);
    }
    s.vpn_packs = crate::vpn_gateway::decode_vpn_packs(page);
}

pub(crate) fn prune_stale_decision_state(s: &mut AppState) {
    let active: std::collections::BTreeSet<(&str, &str)> = s
        .decisions
        .iter()
        .map(|d| (d.operation.as_str(), d.attempt_key()))
        .collect();
    s.decision_errors
        .retain(|(op, att), _| active.contains(&(op.as_str(), att.as_str())));
    s.auto_failed_attempts
        .retain(|(op, att)| active.contains(&(op.as_str(), att.as_str())));
}

#[cfg(all(test, feature = "plugged-in-live"))]
pub(crate) use devices::{FIRST_MEDIA_TIMEOUT, StartupWatchdog, WatchdogAction};

#[cfg(all(test, feature = "plugged-in-live"))]
pub(crate) fn test_now_monotonic() -> std::time::Instant {
    worker::now_monotonic()
}

#[cfg(test)]
mod tests {
    use sw_client_core::OperationRecord;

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

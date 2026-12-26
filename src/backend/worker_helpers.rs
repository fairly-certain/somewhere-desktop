//! Offline hygiene and lazy `Core` initialisation helpers for the backend worker.

use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rune::AppHandle;
use sw_client_core::{Core, CoreConfig, Subscription};

use super::{
    BackendCommand, daemon_offline, probe_daemon_once, push_notice, refresh_readiness_all_cached,
    repair, views,
};
use crate::backend::listeners::LogBatchBuffer;
use crate::model::DaemonStatus;
use crate::state::AppState;

/// True when any visible UI element shows a relative countdown or offline cache age that
/// must keep advancing on the 2-second worker tick.
pub(super) fn has_visible_relative_time(s: &AppState) -> bool {
    let initial_connecting =
        s.initial_load_pending && matches!(s.daemon_status, DaemonStatus::Reconnecting);
    if !s.is_live()
        && !initial_connecting
        && (s.cached_age_ms() > 0 || s.has_cached_age_observation())
    {
        return true;
    }
    let decisions_visible = match s.section {
        crate::nav::Section::Operations => !s.decisions.is_empty(),
        crate::nav::Section::Vpn => s.pending_code_decision().is_some(),
        crate::nav::Section::Machines => s
            .current_machine()
            .is_some_and(|m| !s.decisions_for_machine(m).is_empty()),
        _ => false,
    };
    if decisions_visible {
        return true;
    }
    match s.section {
        crate::nav::Section::Sharing => {
            !s.ingress_shares.is_empty() || !s.ingress_grants.is_empty()
        }
        crate::nav::Section::Machines if s.machine_tab == crate::nav::MachineDetailTab::Access => {
            s.current_machine().is_some_and(|m| {
                s.ingress_shares_for(m)
                    .into_iter()
                    .any(|share| !share.expires_at.trim().is_empty())
                    || s.ingress_grants_for(m)
                        .into_iter()
                        .any(|grant| !grant.expires_at.trim().is_empty())
                    || s.active_persona_for(m)
                        .is_some_and(|binding| !binding.expires_at.trim().is_empty())
            })
        }
        _ => false,
    }
}

/// Marks initial `machines` or `providers` view loading complete (or exhausted) and clears
/// `initial_load_pending` once both have settled. Returns `true` if state changed.
pub(super) fn settle_initial_view(s: &mut AppState, view_name: &str) -> bool {
    match view_name {
        "machines" => s.initial_machines_loaded = true,
        "providers" => s.initial_providers_loaded = true,
        _ => return false,
    }
    if s.initial_load_pending && s.initial_machines_loaded && s.initial_providers_loaded {
        s.initial_load_pending = false;
        return true;
    }
    false
}

/// Schedules a log flush only when `buffer` matches the currently active stream buffer,
/// measuring the 30 ms deadline from the first buffered line rather than pop time.
pub(super) fn schedule_log_flush(
    active_buf: Option<&Arc<LogBatchBuffer>>,
    log_flush: &mut Option<(Instant, Arc<LogBatchBuffer>)>,
    buffer: Arc<LogBatchBuffer>,
    now: Instant,
) {
    let Some(active) = active_buf else {
        return;
    };
    if !Arc::ptr_eq(active, &buffer) {
        return;
    }
    let Some(first_at) = buffer.first_buffered_at() else {
        return;
    };
    if log_flush
        .as_ref()
        .is_some_and(|(_, existing)| Arc::ptr_eq(existing, active))
    {
        return;
    }
    let deadline = first_at + super::listeners::LOG_BATCH_FLUSH_INTERVAL;
    let _ = now;
    *log_flush = Some((deadline, buffer));
}

/// Bounded retry backoff for initial/live View pagination recovery (`250ms .. 2s`).
pub(super) const MAX_VIEW_RETRY_ATTEMPTS: u8 = 4;

pub(super) fn view_retry_backoff(attempt: u8) -> Duration {
    match attempt {
        0 => Duration::from_millis(250),
        1 => Duration::from_millis(500),
        2 => Duration::from_millis(1000),
        _ => Duration::from_millis(2000),
    }
}

pub(super) fn schedule_view_retry(
    retries: &mut std::collections::BTreeMap<String, (Instant, u8)>,
    view_name: String,
    attempt: u8,
    now: Instant,
) {
    if attempt >= MAX_VIEW_RETRY_ATTEMPTS || retries.contains_key(&view_name) {
        return;
    }
    retries.insert(view_name, (now + view_retry_backoff(attempt), attempt));
}

pub(super) fn run_periodic_tick(
    app: &AppHandle<AppState>,
    core_opt: Option<Arc<Core>>,
    device_worker: &Arc<super::devices::DeviceWorker>,
    io_fabric_worker: &Arc<super::io_fabric::IoFabricWorker>,
    vpn_changing: &Arc<std::sync::atomic::AtomicBool>,
) {
    let dw = Arc::downgrade(device_worker);
    let io_w = Arc::downgrade(io_fabric_worker);
    let vpn_changing = Arc::clone(vpn_changing);
    app.update_if(move |s, _tx| {
        vpn_changing.store(s.vpn_is_changing(), std::sync::atomic::Ordering::Relaxed);
        if let Some(io_w) = io_w.upgrade() {
            let needs_status_for_focus = s.devices.io_routing.panel.follow_mouse_focus
                && s.devices.active_session.is_some()
                && s.devices.io_routing.panel.status.is_none();
            if s.section == crate::nav::Section::Devices || needs_status_for_focus {
                io_w.enqueue_poll();
            }
            if !s.devices.scene_preview {
                if let Some(active) = s.devices.active_session.as_ref() {
                    let focus_remote = active.focus_remote;
                    let peer_label = active.peer_label.clone();
                    let peer_daemon_id = active.peer_daemon_id.clone();
                    if let Some(peer_id) = s.devices.io_routing.sync_kvm_focus_target(
                        focus_remote,
                        Some(peer_label.as_str()),
                        peer_daemon_id.as_deref(),
                    ) {
                        io_w.enqueue_action(crate::io_routing::IoFabricAction::FocusPeer(peer_id));
                    }
                } else {
                    s.devices.io_routing.clear_kvm_focus();
                }
            }
        }
        let had_emu = s.embedded_emulator.is_some();
        s.check_emulator();
        let emu_closed = had_emu && s.embedded_emulator.is_none();
        let relative_time = has_visible_relative_time(s);
        let (is_offline, swept) = sweep_offline_changed(s);
        if is_offline {
            return emu_closed || swept || relative_time;
        }
        let should_poll = s.section == crate::nav::Section::Devices
            || s.devices.active_session.is_some()
            || s.devices.active_screen_session.is_some()
            || s.devices.screen_viewer.active;
        if should_poll
            && let Some(core_c) = core_opt
            && let Some(dw) = dw.upgrade()
        {
            if s.section == crate::nav::Section::Devices {
                dw.network.check(&core_c);
            }
            dw.enqueue_refresh(core_c);
        }
        emu_closed || relative_time
    });
}

pub(super) fn run_due_view_retries(
    view_retries: &mut std::collections::BTreeMap<String, (Instant, u8)>,
    now: Instant,
    core_opt: Option<&Arc<Core>>,
    app: &AppHandle<AppState>,
    view_controller: &Arc<views::ViewRefreshController>,
    view_cache: &Arc<views::ViewSnapshotCache>,
) {
    let due_views: Vec<(String, u8)> = view_retries
        .iter()
        .filter(|(_, (deadline, _))| now >= *deadline)
        .map(|(name, (_, attempt))| (name.clone(), *attempt))
        .collect();
    for (view_name, attempt) in due_views {
        view_retries.remove(&view_name);
        let Some(core) = core_opt else {
            continue;
        };
        let guard = view_controller.guard(view_cache);
        match views::read_full_view_merged(core, &view_name, None) {
            Ok(merged) => {
                if guard.is_current() {
                    super::apply_merged_view_cached_guarded(
                        app,
                        &view_name,
                        None,
                        None,
                        &merged,
                        view_cache,
                        Some(guard),
                    );
                }
            }
            Err(_) if !guard.is_current() => {}
            Err(_) if attempt + 1 < MAX_VIEW_RETRY_ATTEMPTS => {
                schedule_view_retry(view_retries, view_name, attempt + 1, now);
            }
            Err(_) => {
                app.update_if(move |s, _tx| settle_initial_view(s, &view_name));
            }
        }
    }
}

pub(super) fn flush_due_log_buffer(
    active_logs: Option<&(Arc<sw_client_core::RawOutput>, Arc<LogBatchBuffer>)>,
    log_flush: &mut Option<(Instant, Arc<LogBatchBuffer>)>,
    now: Instant,
    app: &AppHandle<AppState>,
) {
    if let Some((deadline, _)) = log_flush
        && now >= *deadline
        && let Some((_, buffer)) = log_flush.take()
        && active_logs.is_some_and(|(_, active)| Arc::ptr_eq(active, &buffer))
    {
        buffer.flush_into(app);
    }
}

/// Sweeps stale device state while offline; returns `(is_offline, state_changed)`.
pub(super) fn sweep_offline_changed(s: &mut AppState) -> (bool, bool) {
    if !matches!(s.daemon_status, DaemonStatus::Offline) {
        return (false, false);
    }
    if !s.devices.federated_peers.is_empty()
        || s.devices.local_agent_running
        || s.devices.active_session.is_some()
        || s.devices.active_screen_session.is_some()
    {
        daemon_offline(s);
        return (true, true);
    }
    (true, false)
}

#[cfg(test)]
pub(super) fn sweep_offline(s: &mut AppState) -> bool {
    sweep_offline_changed(s).0
}

pub(super) fn ensure_core(
    config: &CoreConfig,
    core_slot: &OnceLock<Arc<Core>>,
    view_sub: &mut Option<Arc<Subscription>>,
    view_controller: &Arc<views::ViewRefreshController>,
    view_cache: &Arc<views::ViewSnapshotCache>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
) -> Option<Arc<Core>> {
    if let Some(existing) = core_slot.get() {
        views::attach_view_sub(
            existing,
            app,
            worker_tx,
            view_sub,
            view_cache,
            view_controller,
        );
        return Some(existing.clone());
    }
    match repair::open_core_with_recovery(config) {
        Ok((core, migrated)) => {
            let host_snap =
                crate::host_config::load_host_config_dir(&crate::host_config::resolve_config_dir());
            if !host_snap.active_context.is_empty() {
                drop(core.set_context(Some(host_snap.active_context)));
            }
            core.set_all_contexts(true);
            if migrated {
                push_notice(
                    app,
                    "Migrated legacy client cache database automatically.".into(),
                    false,
                );
            }
            drop(core_slot.set(core.clone()));
            // Probe once, attach the single multiplexed SSE subscription, read deferred
            // badge/metadata snapshots once, and fetch the 3 non-subscribed readiness views once.
            probe_daemon_once(&core, app, Some(view_cache));
            views::attach_view_sub(&core, app, worker_tx, view_sub, view_cache, view_controller);
            views::refresh_startup_snapshot_views(&core, app, view_controller, view_cache);
            view_cache.record_startup_snapshot(super::worker::now_monotonic());
            refresh_readiness_all_cached(&core, app, Some(view_cache));
            app.update_if(|s, _tx| {
                if s.refreshing {
                    s.refreshing = false;
                    true
                } else {
                    false
                }
            });
            Some(core)
        }
        Err(err) => {
            view_cache.clear();
            push_notice(app, format!("Client core init failed: {err}"), true);
            // ast-grep-ignore: no-unconditional-ui-update -- core init failure transitions app to offline state
            app.update(|s, _tx| {
                daemon_offline(s);
                s.initial_load_pending = false;
                s.refreshing = false;
            });
            None
        }
    }
}

pub(super) fn start_unavailable(
    app: &AppHandle<AppState>,
    attempt: Arc<crate::screen_viewer::attempt::Attempt>,
) {
    attempt.finish(
        if attempt.cancelled() {
            "cancelled"
        } else {
            "offline"
        },
        None,
    );
    app.update_if(move |s, tx| {
        let owns = s.devices.screen_viewer.owns(&attempt);
        reset_offline_start(s, tx, &attempt);
        owns
    });
}

pub(super) fn reset_offline_start(
    s: &mut AppState,
    tx: &mut rune::Tx,
    attempt: &Arc<crate::screen_viewer::attempt::Attempt>,
) {
    if s.devices.screen_viewer.owns(attempt) {
        s.devices.screen_busy = false;
        s.devices
            .screen_viewer
            .reset(Some("Local daemon is offline".into()));
        s.sync_screen_window_transparency(tx);
    }
}

//! Background `forge-client-core` worker event loop and auto-dismiss timer scheduling.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rune::{AppHandle, NativeSurface};
use sw_client_core::{CoreConfig, Outcome, OutputQuery, RawOutput, Subscription};

use crate::backend::listeners::{LogBatchBuffer, RawLogListener};
pub(super) use crate::backend::worker_helpers::start_unavailable;
use crate::backend::worker_helpers::{
    ensure_core, flush_due_log_buffer, run_due_view_retries, run_periodic_tick, schedule_log_flush,
    schedule_view_retry,
};
#[cfg(test)]
use crate::backend::worker_helpers::{has_visible_relative_time, sweep_offline_changed};
use crate::backend::worker_submit::{clear_pending_submit, handle_submit_intent};
use crate::backend::{
    BackendCommand, custody, probe_and_refresh_cached, push_notice, repair, views,
};
use crate::state::AppState;

#[expect(
    clippy::disallowed_methods,
    reason = "local desktop worker deadlines for notices and screen startup"
)]
pub(super) fn now_monotonic() -> Instant {
    Instant::now()
}

pub(super) fn run_worker(
    config: CoreConfig,
    app: AppHandle<AppState>,
    rx: mpsc::Receiver<BackendCommand>,
    worker_tx: mpsc::Sender<BackendCommand>,
    screen_surface: Option<NativeSurface>,
    urgent: Arc<super::devices::Urgent>,
) {
    let core_slot = &urgent.core;
    let mut view_sub: Option<Arc<Subscription>> = None;
    let view_cache = Arc::new(views::ViewSnapshotCache::default());
    let view_controller = Arc::new(views::ViewRefreshController::new(
        app.clone(),
        worker_tx.clone(),
        Arc::clone(&view_cache),
    ));
    macro_rules! ensure {
        () => {
            ensure_core(
                &config,
                core_slot,
                &mut view_sub,
                &view_controller,
                &view_cache,
                &app,
                &worker_tx,
            )
        };
    }
    repair::load_host_config_into(&app);
    let _ = ensure!();

    let mut op_subs: Vec<Arc<Subscription>> = Vec::new();
    let mut emulator_stream = super::emulator_stream::Worker::default();
    let mut active_logs: Option<(Arc<RawOutput>, Arc<LogBatchBuffer>)> = None;
    let mut log_flush: Option<(Instant, Arc<LogBatchBuffer>)> = None;
    let mut view_retries: std::collections::BTreeMap<String, (Instant, u8)> =
        std::collections::BTreeMap::new();
    let mut toast_expiry: Option<(u64, Instant)> = None;
    let mut copied_expiry: Option<(u64, Instant)> = None;
    let device_worker = Arc::new(super::devices::DeviceWorker::start(
        app.clone(),
        screen_surface,
        urgent.clone(),
        config.socket_path.clone(),
    ));
    let io_fabric_worker = Arc::new(super::io_fabric::IoFabricWorker::start(app.clone()));
    io_fabric_worker.enqueue_poll();
    let repair_worker = super::repair_worker::RepairWorker::new(app.clone());
    let update_worker = super::updates_worker::UpdateWorker::start(
        app.clone(),
        std::path::PathBuf::from(&config.store_path),
        Arc::clone(&view_cache),
    );
    const STARTUP_SNAPSHOT_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
    let mut devices_poll_at = now_monotonic() + Duration::from_secs(2);
    let mut snapshot_poll_at = now_monotonic() + STARTUP_SNAPSHOT_REFRESH_INTERVAL;
    // A connection moves in seconds, so its status is asked for every second while it does.
    let vpn_changing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut vpn_poll_at = now_monotonic();
    let mut presleep_woke = false;

    loop {
        // First connection to `swd`: clear a drain this host signalled before the desktop quit,
        // and warm-populate local device permissions + federated peers before opening Devices.
        if !presleep_woke && let Some(core) = core_slot.get() {
            presleep_woke = true;
            device_worker.enqueue_presleep(Arc::clone(core), "wake", "desktop-active");
            drop(urgent.screens.set(device_worker.screen_queue()));
            device_worker.enqueue_refresh(Arc::clone(core));
            device_worker.network.check(core);
        }
        let now = now_monotonic();
        if now >= devices_poll_at {
            devices_poll_at = now + Duration::from_secs(2);
            run_periodic_tick(
                &app,
                core_slot.get().cloned(),
                &device_worker,
                &io_fabric_worker,
                &vpn_changing,
            );
            if now >= snapshot_poll_at {
                if let Some(core) = core_slot.get()
                    && view_cache.is_daemon_connected()
                {
                    views::refresh_startup_snapshot_views(
                        core,
                        &app,
                        &view_controller,
                        &view_cache,
                    );
                    view_cache.record_startup_snapshot(now_monotonic());
                }
                snapshot_poll_at = now_monotonic() + STARTUP_SNAPSHOT_REFRESH_INTERVAL;
            }
        }
        let vpn_busy = vpn_changing.load(std::sync::atomic::Ordering::Relaxed);
        if vpn_busy && now >= vpn_poll_at {
            vpn_poll_at = now + Duration::from_secs(1);
            if let Some(core) = core_slot.get() {
                views::poll_vpn(core);
            }
        }
        if let Some(core) = core_slot.get()
            && view_sub.as_ref().is_none_or(|sub| !sub.is_active())
            && view_controller.can_attach_sub(now)
        {
            views::attach_view_sub(
                core,
                &app,
                &worker_tx,
                &mut view_sub,
                &view_cache,
                &view_controller,
            );
        }
        run_due_view_retries(
            &mut view_retries,
            now,
            core_slot.get(),
            &app,
            &view_controller,
            &view_cache,
        );
        flush_due_log_buffer(active_logs.as_ref(), &mut log_flush, now, &app);
        if let Some((seq, deadline)) = toast_expiry
            && now >= deadline
        {
            toast_expiry = None;
            app.update_if(move |s, _tx| s.toast_seq == seq && s.toast.take().is_some());
        }
        if let Some((seq, deadline)) = copied_expiry
            && now >= deadline
        {
            copied_expiry = None;
            app.update_if(move |s, _tx| {
                if s.copied_key
                    .as_ref()
                    .is_some_and(|(_, k_seq)| *k_seq == seq)
                {
                    s.copied_key = None;
                    true
                } else {
                    false
                }
            });
        }

        let sub_retry_at =
            if core_slot.get().is_some() && view_sub.as_ref().is_none_or(|sub| !sub.is_active()) {
                view_controller.sub_retry_deadline()
            } else {
                None
            };
        let next_deadline = [
            toast_expiry.map(|(_, d)| d),
            copied_expiry.map(|(_, d)| d),
            log_flush.as_ref().map(|(d, _)| *d),
            view_retries.values().map(|(d, _)| *d).min(),
            sub_retry_at,
            Some(devices_poll_at),
            vpn_busy.then_some(vpn_poll_at),
        ]
        .into_iter()
        .flatten()
        .min();
        let cmd = match next_deadline {
            Some(deadline) => {
                match rx.recv_timeout(deadline.saturating_duration_since(now_monotonic())) {
                    Ok(c) => c,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };

        op_subs.retain(|sub| sub.is_active());
        let barrier = cmd.orders_screen_start();
        match cmd {
            BackendCommand::ScheduleToastExpiry { seq } => {
                toast_expiry = Some((seq, now_monotonic() + Duration::from_millis(2500)));
            }
            BackendCommand::ScheduleCopiedExpiry { seq } => {
                copied_expiry = Some((seq, now_monotonic() + Duration::from_millis(1600)));
            }
            BackendCommand::SavePrefs { path, prefs } => {
                if let Err(err) = crate::prefs::save_prefs(&path, prefs) {
                    push_notice(
                        &app,
                        format!(
                            "Applied for this session only — could not save preferences: {err}"
                        ),
                        true,
                    );
                }
            }
            BackendCommand::LoadHostConfig => repair::load_host_config_into(&app),
            BackendCommand::SaveHostConfig {
                values,
                restart_daemon,
            } => repair::save_host_config_from_worker(&app, &values, restart_daemon, &worker_tx),
            BackendCommand::SaveApprovals { rules } => {
                repair::save_approvals_from_worker(&app, &rules);
            }
            BackendCommand::EnableLocalRuntime { kind } => {
                if let Some(core) = ensure!() {
                    repair::enable_local_runtime_from_worker(
                        &core,
                        &app,
                        &kind,
                        &worker_tx,
                        &view_cache,
                    );
                } else {
                    app.update_if(|s, _tx| s.enabling_runtime.take().is_some());
                }
            }
            BackendCommand::ProbeAndRefresh => {
                if let Some(core) = ensure!() {
                    probe_and_refresh_cached(&core, &app, &view_cache);
                }
            }
            BackendCommand::RefreshView { view_name, attempt } => {
                schedule_view_retry(&mut view_retries, view_name, attempt, now_monotonic());
            }
            BackendCommand::ActivateSectionViews(section) => {
                let needed = views::section_live_views(section);
                if !needed.is_empty() {
                    let core = ensure!();
                    // Insert before checking `is_daemon_connected` so a concurrent reconnect's
                    // `enqueue_active` cannot miss `needed` across the lock boundary.
                    let added = view_controller.activate_views(needed, None);
                    if !added.is_empty()
                        && view_cache.is_daemon_connected()
                        && let Some(core) = core.as_ref()
                    {
                        view_controller.enqueue_views(core, added);
                    }
                }
            }
            BackendCommand::RefreshAuxiliaryViews => {
                if let Some(core) = ensure!() {
                    // The machines listener sends this on every stream reconnect.
                    device_worker.enqueue_refresh(core.clone());
                    views::trigger_auxiliary_observes(&core);
                    if !view_cache
                        .startup_snapshot_is_recent(now_monotonic(), Duration::from_secs(2))
                    {
                        views::refresh_startup_snapshot_views(
                            &core,
                            &app,
                            &view_controller,
                            &view_cache,
                        );
                        view_cache.record_startup_snapshot(now_monotonic());
                    }
                    snapshot_poll_at = now_monotonic() + STARTUP_SNAPSHOT_REFRESH_INTERVAL;
                }
            }
            BackendCommand::RepairDaemon => {
                match repair::start_or_repair_daemon(&config.store_path) {
                    Ok(msg) => {
                        if let Some(sub) = view_sub.take() {
                            sub.cancel();
                        }
                        view_controller.reset_sub_backoff();
                        view_controller.clear_pending();
                        view_retries.clear();
                        view_cache.clear();
                        if let Some(core) = ensure!() {
                            probe_and_refresh_cached(&core, &app, &view_cache);
                            app.update_if(|s, _tx| {
                                std::mem::replace(&mut s.host_config.restart_recommended, false)
                            });
                            push_notice(&app, msg, false);
                        }
                    }
                    Err(err) => {
                        view_controller.clear_pending();
                        view_retries.clear();
                        view_cache.clear();
                        // ast-grep-ignore: no-unconditional-ui-update -- repair failure transitions app to offline state
                        app.update(|s, _tx| {
                            super::daemon_offline(s);
                            s.refreshing = false;
                        });
                        push_notice(&app, err, true);
                    }
                }
            }
            BackendCommand::RefreshDecisions => {
                let expected_epoch = view_cache.current_epoch();
                if let Some(core) = ensure!()
                    && let Ok(page) = views::read_full_view_merged(&core, "decisions", None)
                {
                    super::apply_merged_view_cached_at_epoch(
                        &app,
                        "decisions",
                        None,
                        None,
                        &page,
                        &view_cache,
                        expected_epoch,
                    );
                }
            }
            BackendCommand::RefreshReadiness { subject, instance } => {
                let expected_epoch = view_cache.current_epoch();
                if let Some(core) = ensure!()
                    && let Ok(page) =
                        views::read_full_view_merged(&core, "readiness", Some(&subject))
                {
                    super::apply_merged_view_cached_at_epoch(
                        &app,
                        "readiness",
                        Some(&subject),
                        instance.as_deref(),
                        &page,
                        &view_cache,
                        expected_epoch,
                    );
                }
            }
            BackendCommand::ConnectDevice(plan, summary) => {
                let core = ensure!();
                super::worker_submit::connect_device(
                    core.as_ref(),
                    &app,
                    &worker_tx,
                    &mut op_subs,
                    &view_cache,
                    plan,
                    summary,
                );
            }
            BackendCommand::StreamEmulator(request) => {
                let core = ensure!();
                emulator_stream.start(core, &app, &worker_tx, &mut op_subs, &view_cache, *request);
            }
            BackendCommand::ViewEmulator(request) => {
                let core = ensure!();
                super::emulator::start(core, &app, &worker_tx, &mut op_subs, &view_cache, *request);
            }
            BackendCommand::SubmitIntent {
                capability,
                arguments_json,
                summary,
                machine,
                context,
                forward_port,
                open_when_ready,
            } => {
                if capability == sw_names::VPN_PROFILE_CONNECT_V1 {
                    vpn_changing.store(true, std::sync::atomic::Ordering::Relaxed);
                    vpn_poll_at = now_monotonic() + Duration::from_millis(300);
                }
                if let Some(core) = ensure!() {
                    handle_submit_intent(
                        &core,
                        &app,
                        &worker_tx,
                        &mut op_subs,
                        &view_cache,
                        capability,
                        arguments_json,
                        summary,
                        machine,
                        context,
                        forward_port,
                        open_when_ready,
                        None,
                    );
                } else {
                    clear_pending_submit(&app, machine, &capability, None);
                }
            }
            BackendCommand::AnswerDecision {
                operation,
                attempt,
                arguments_json,
                is_auto,
            } => {
                let Some(core) = ensure!() else {
                    let op_fail = operation.clone();
                    let att_fail = attempt.clone();
                    let msg = "Daemon is offline; reply was not sent.".to_owned();
                    let msg_inline = msg.clone();
                    // ast-grep-ignore: no-unconditional-ui-update -- records offline decision answer failure inline
                    app.update(move |s, _tx| {
                        record_decision_answer_failure(s, op_fail, att_fail, is_auto, msg_inline);
                    });
                    push_notice(&app, msg, true);
                    continue;
                };
                let fail_answer = |msg: String| {
                    let op_fail = operation.clone();
                    let att_fail = attempt.clone();
                    let msg_inline = msg.clone();
                    // ast-grep-ignore: no-unconditional-ui-update -- records decision answer failure inline
                    app.update(move |s, _tx| {
                        record_decision_answer_failure(s, op_fail, att_fail, is_auto, msg_inline);
                    });
                    let expected_epoch = view_cache.current_epoch();
                    if let Ok(page) = views::read_full_view_merged(&core, "decisions", None) {
                        super::apply_merged_view_cached_at_epoch(
                            &app,
                            "decisions",
                            None,
                            None,
                            &page,
                            &view_cache,
                            expected_epoch,
                        );
                    }
                    push_notice(&app, msg, true);
                };
                match core.answer(operation.clone(), attempt.clone(), arguments_json) {
                    Ok(sub) if sub.outcome == Outcome::Accepted => {
                        let op_done = operation.clone();
                        let att_done = attempt.clone();
                        view_cache.invalidate_views(&["decisions"]);
                        // ast-grep-ignore: no-unconditional-ui-update -- accepted decision answer removes pending and decision rows
                        app.update(move |s, _tx| {
                            s.pending_decision_answers.remove(&op_done);
                            s.auto_in_flight_ops.remove(&op_done);
                            let key = (op_done.clone(), att_done);
                            s.decision_errors.remove(&key);
                            s.auto_failed_attempts.remove(&key);
                            if is_auto {
                                s.auto_answered_ops.insert(op_done.clone());
                            }
                            s.decisions.retain(|d| d.operation != op_done);
                        });
                        probe_and_refresh_cached(&core, &app, &view_cache);
                    }
                    Ok(sub) => {
                        let msg = sub
                            .refusal
                            .map(|r| r.message)
                            .unwrap_or_else(|| format!("Answer outcome: {:?}", sub.outcome));
                        fail_answer(msg);
                    }
                    Err(err) => fail_answer(format!("Reply failed: {err}")),
                }
            }
            BackendCommand::CancelOperation { operation } => {
                if let Some(core) = ensure!() {
                    super::worker_submit::cancel(&core, &app, &view_cache, operation);
                }
            }
            BackendCommand::UndoOperation { operation } => {
                if let Some(core) = ensure!() {
                    match core.undo(operation.clone()) {
                        Ok(sub) => {
                            if sub.outcome == Outcome::Accepted {
                                push_notice(&app, "Undo submitted".into(), false);
                                probe_and_refresh_cached(&core, &app, &view_cache);
                            } else {
                                let msg = sub
                                    .refusal
                                    .map(|r| r.message)
                                    .unwrap_or_else(|| "Undo refused".into());
                                push_notice(&app, msg, true);
                            }
                        }
                        Err(err) => push_notice(&app, format!("Undo failed: {err}"), true),
                    }
                }
            }
            BackendCommand::StartLogs {
                machine_key,
                machine,
                components,
                filter,
                follow,
            } => {
                let Some(core) = ensure!() else {
                    continue;
                };
                if let Some((prev, prev_buf)) = active_logs.take() {
                    prev.cancel();
                    prev_buf.flush_into(&app);
                }
                log_flush = None;
                let mk = machine_key.clone();
                // ast-grep-ignore: no-unconditional-ui-update -- starts live log stream and clears prior lines
                app.update(move |s, _tx| {
                    s.logs.machine = Some(mk);
                    s.logs.active = true;
                    s.logs.follow = follow;
                    s.logs.clear_lines();
                    s.logs.status_note = "Streaming live output…".into();
                });
                let query = OutputQuery {
                    components,
                    cursor: None,
                    filter: filter.filter(|f| !f.trim().is_empty()),
                    since: None,
                    follow,
                    delegation: None,
                };
                let buffer = Arc::new(LogBatchBuffer::new(machine_key));
                let listener = Arc::new(RawLogListener {
                    buffer: Arc::clone(&buffer),
                    app: app.clone(),
                    worker_tx: worker_tx.clone(),
                });
                match core.output(machine, query, listener) {
                    Ok(handle) => active_logs = Some((handle, buffer)),
                    Err(err) => {
                        let msg = err.to_string();
                        app.update_if(move |s, _tx| {
                            let active_changed = std::mem::replace(&mut s.logs.active, false);
                            let note = format!("Could not start logs: {msg}");
                            let note_changed = s.logs.status_note != note;
                            if note_changed {
                                s.logs.status_note = note;
                            }
                            active_changed || note_changed
                        });
                    }
                }
            }
            BackendCommand::ScheduleLogFlush { buffer } => {
                schedule_log_flush(
                    active_logs.as_ref().map(|(_, b)| b),
                    &mut log_flush,
                    buffer,
                    now_monotonic(),
                );
            }
            BackendCommand::StopLogs => {
                if let Some((prev, prev_buf)) = active_logs.take() {
                    prev.cancel();
                    prev_buf.flush_into(&app);
                }
                if let Some((_, pending_buf)) = log_flush.take() {
                    pending_buf.flush_into(&app);
                }
                app.update_if(|s, _tx| {
                    let active_changed = std::mem::replace(&mut s.logs.active, false);
                    let note_changed = s.logs.status_note != "Stopped";
                    if note_changed {
                        s.logs.status_note = "Stopped".into();
                    }
                    active_changed || note_changed
                });
            }
            BackendCommand::ResolvePreviewUrl {
                machine_key,
                machine,
                port,
                instance,
                open_in_browser,
            } => {
                if let Some(core) = ensure!() {
                    repair::handle_resolve_preview(
                        &core,
                        &app,
                        &worker_tx,
                        machine_key,
                        machine,
                        port,
                        instance,
                        open_in_browser,
                    );
                }
            }
            BackendCommand::ReauthTailscale => {
                if let Some(core) = ensure!() {
                    repair::handle_reauth_tailscale(&core, &app, &worker_tx);
                } else {
                    app.update_if(|s, _tx| std::mem::replace(&mut s.tailscale_reauth_busy, false));
                }
            }
            BackendCommand::StartAppleContainer { instance } => {
                if let Some(core) = ensure!() {
                    repair_worker.enqueue_start_apple_container(
                        core,
                        app.clone(),
                        worker_tx.clone(),
                        instance,
                    );
                } else {
                    app.update_if(|s, _tx| {
                        std::mem::replace(&mut s.apple_container_start_busy, false)
                    });
                }
            }
            BackendCommand::RefreshProviderHealth { instance } => {
                if let Some(core) = ensure!() {
                    super::refresh_provider_health_cached(
                        &core,
                        &app,
                        Some(&view_cache),
                        instance.as_deref(),
                    );
                } else {
                    app.update_if(|s, _tx| std::mem::replace(&mut s.refreshing, false));
                }
            }
            BackendCommand::RefreshDeviceSeats => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_refresh(Arc::clone(&core));
                    device_worker.network.check(&core);
                }
            }
            BackendCommand::DeviceShare { peer, edge } => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_share(Arc::clone(&core), peer, edge);
                } else {
                    app.update_if(|s, _tx| std::mem::replace(&mut s.devices.sharing_busy, false));
                }
            }
            BackendCommand::DeviceStop { peer, session_id } => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_stop(Arc::clone(&core), peer, session_id);
                } else {
                    app.update_if(|s, _tx| std::mem::replace(&mut s.devices.sharing_busy, false));
                }
            }
            BackendCommand::DeviceFocus { remote } => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_focus(Arc::clone(&core), remote);
                }
            }
            BackendCommand::DevicePermission { kind } => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_permission(Arc::clone(&core), kind);
                }
            }
            BackendCommand::DeviceStartLocalAgent => {
                device_worker.enqueue_start_local_agent(ensure!());
            }
            BackendCommand::DeviceScreenStart {
                peer,
                peer_label,
                attempt,
            } => {
                attempt.backend_received();
                if let Some(core) = ensure!() {
                    device_worker.screen_queue().send(
                        &urgent,
                        Arc::clone(&core),
                        peer,
                        peer_label,
                        attempt,
                    );
                } else {
                    start_unavailable(&app, attempt);
                }
            }
            BackendCommand::DeviceScreenCancel(attempt) => urgent.cancel(&attempt, "cancelled"),
            BackendCommand::DeviceScreenStop { peer, session_id } => urgent.stop(peer, session_id),
            BackendCommand::DeviceScreenForceKeyframe => {
                device_worker.enqueue_screen_force_keyframe();
            }
            BackendCommand::DevicePresleep { action, reason } => {
                if let Some(core) = ensure!() {
                    device_worker.enqueue_presleep_owned(core, action, reason);
                }
            }
            BackendCommand::DeviceSeat(cmd) => {
                let core = ensure!();
                custody::handle(cmd, &device_worker, core, &app, &config.store_path);
            }
            BackendCommand::IoRouting(action) => {
                io_fabric_worker.enqueue_action(action);
            }
            BackendCommand::Update(cmd) => {
                let core = ensure!();
                let cx = super::updates::HandleCx {
                    core,
                    app: &app,
                    worker_tx: &worker_tx,
                    op_subs: &mut op_subs,
                    store_path: &config.store_path,
                    updater: &update_worker,
                    view_cache: &view_cache,
                };
                super::updates::handle(cmd, cx);
            }
            BackendCommand::Shutdown => break,
        }
        if barrier {
            urgent
                .screen_barriers
                .fetch_sub(1, std::sync::atomic::Ordering::Release);
        }
    }

    // Note: quitting the desktop GUI client must NOT emit `presleep(sleep)`, because `swd`
    // continues running in the background and observes real OS sleep directly (`IORegisterForSystemPower`
    // on macOS / `login1` `PrepareForSleep` on Linux).

    if let Some((prev, prev_buf)) = active_logs.take() {
        prev.cancel();
        prev_buf.flush_into(&app);
    }
    if let Some(sub) = view_sub.take() {
        sub.cancel();
    }
    for sub in op_subs {
        sub.cancel();
    }
}

/// Clears in-flight answer state on failure and suppresses auto-approve retries for the
/// exact `(operation, attempt)` pair so a refused or errored decision cannot re-enter
/// `Sending…` in a hot loop while allowing a future escalated attempt to be evaluated fresh.
fn record_decision_answer_failure(
    s: &mut AppState,
    operation: String,
    attempt: String,
    is_auto: bool,
    message: String,
) {
    s.pending_decision_answers.remove(&operation);
    s.auto_in_flight_ops.remove(&operation);
    let key = (operation, attempt);
    if is_auto {
        s.auto_failed_attempts.insert(key.clone());
    }
    s.decision_errors.insert(key, message);
}

#[cfg(test)]
mod tests {
    use super::super::worker_helpers::{reset_offline_start, sweep_offline};
    use super::*;
    use crate::model::DaemonStatus;

    #[test]
    fn offline_sweep_clears_live_sessions_without_peers() {
        let mut s = AppState {
            daemon_status: DaemonStatus::Offline,
            ..AppState::default()
        };
        s.devices.federated_peers.clear();
        s.devices.local_agent_running = true;
        s.devices.active_screen_session = Some(Default::default());
        assert_eq!(sweep_offline_changed(&mut s), (true, true));
        assert!(sweep_offline(&mut s));
        // Second sweep on already-cleared offline state must report no change (zero rebuild).
        assert_eq!(sweep_offline_changed(&mut s), (true, false));
        assert!(!s.devices.local_agent_running);
        assert!(s.devices.active_session.is_none());
        assert!(s.devices.active_screen_session.is_none());
        assert!(s.devices.federated_peers.is_empty());
    }

    #[test]
    fn offline_screen_start_restores_focus_view_transparency() {
        let mut s = AppState {
            section: crate::nav::Section::Devices,
            ..AppState::default()
        };
        let attempt = s.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "Peer".into(),
            "display".into(),
            true,
        );
        s.devices.screen_busy = true;
        s.devices.screen_viewer.focus_view = true;
        s.sync_screen_window_transparency(&mut rune::Tx::default());
        assert!(!s.window_transparent);
        reset_offline_start(&mut s, &mut rune::Tx::default(), &attempt);
        assert!(s.window_transparent);
        assert!(!s.devices.screen_viewer.focus_view);
        assert!(!s.devices.screen_busy);
        assert!(!s.devices.screen_viewer.active);
        assert!(s.devices.screen_viewer.attempt.is_none());
    }

    #[test]
    fn refused_auto_answer_clears_sending_stops_loop_and_resets_on_escalated_attempt() {
        let mut s = AppState {
            daemon_status: DaemonStatus::Connected,
            auto_approve: crate::prefs::AutoApproveMode::All,
            ..AppState::default()
        };
        let op = "op_cross_host_delete".to_owned();
        let att1 = "attempt-1".to_owned();
        let key1 = (op.clone(), att1.clone());
        s.decisions = vec![crate::model::DecisionItem {
            operation: op.clone(),
            tree_root: op.clone(),
            action: sw_names::MACHINE_DELETE_V1.into(),
            subject: "machine:boat/d022-sw-verify-2".into(),
            summary: "machine.delete.v1: boat/d022-sw-verify-2.".into(),
            answer_key: att1.clone(),
            asked_at: "2026-12-14T19:34:22Z".into(),
            deadline: "2026-12-14T20:34:22Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "always".into(), "reject".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        }];
        s.pending_decision_answers.insert(op.clone());
        s.auto_in_flight_ops.insert(op.clone());

        record_decision_answer_failure(
            &mut s,
            op.clone(),
            att1.clone(),
            true,
            "micheal@micheals-macbook-pro may not deliver kernel.operation.answer.v1".into(),
        );
        assert!(!s.pending_decision_answers.contains(&op));
        assert!(!s.auto_in_flight_ops.contains(&op));
        assert!(s.auto_failed_attempts.contains(&key1));
        assert!(s.decision_errors.contains_key(&key1));

        // Subsequent refresh of attempt-1 must NOT re-trigger auto-approve or re-enter Sending.
        super::super::prune_stale_decision_state(&mut s);
        s.apply_desktop_auto_approve();
        assert!(!s.pending_decision_answers.contains(&op));
        assert!(!s.auto_in_flight_ops.contains(&op));
        assert_eq!(s.decisions.len(), 1);

        // Escalating the same operation to attempt-2 prunes attempt-1 failure and evaluates fresh.
        s.decisions[0].answer_key = "attempt-2".into();
        super::super::prune_stale_decision_state(&mut s);
        assert!(s.decision_errors.is_empty());
        assert!(s.auto_failed_attempts.is_empty());
        s.apply_desktop_auto_approve();
        assert!(s.auto_answered_ops.contains(&op));
    }

    #[test]
    fn principal_differs_detects_cross_host_and_ignores_missing_local_principal() {
        assert!(AppState::principal_differs(
            Some("micheal-reilly@actuallymaybe-linux"),
            Some("micheal@micheals-macbook-pro")
        ));
        assert!(!AppState::principal_differs(
            Some("Micheal@Micheals-MacBook-Pro"),
            Some("micheal@micheals-macbook-pro")
        ));
        assert!(!AppState::principal_differs(
            Some("micheal@micheals-macbook-pro"),
            None
        ));
        assert!(!AppState::principal_differs(
            None,
            Some("micheal@micheals-macbook-pro")
        ));
    }

    #[test]
    fn start_logs_replacement_ignores_stale_schedule_and_accepts_new_buffer_from_first_line() {
        use crate::backend::listeners::LOG_BATCH_FLUSH_INTERVAL;
        use crate::model::LogLine;

        let buf_a = Arc::new(LogBatchBuffer::new("machine-a".into()));
        let buf_b = Arc::new(LogBatchBuffer::new("machine-b".into()));
        let t0 = now_monotonic();
        let _ = buf_a.push_at(
            LogLine {
                timestamp: "2026-12-20T12:00:00Z".into(),
                component: "swd".into(),
                text: "old".into(),
            },
            t0,
        );
        let t_b_first = t0 + Duration::from_millis(5);
        let _ = buf_b.push_at(
            LogLine {
                timestamp: "2026-12-20T12:00:01Z".into(),
                component: "swd".into(),
                text: "new".into(),
            },
            t_b_first,
        );

        // Sequence: StartLogs(B) clears log_flush and sets active=B; then stale Schedule(A) pops;
        // then Schedule(B) pops 20 ms later.
        let active = Some(Arc::clone(&buf_b));
        let mut log_flush = None;
        let pop_time = t_b_first + Duration::from_millis(20);
        schedule_log_flush(
            active.as_ref(),
            &mut log_flush,
            Arc::clone(&buf_a),
            pop_time,
        );
        assert!(
            log_flush.is_none(),
            "stale ScheduleLogFlush(A) must be rejected after StartLogs(B)"
        );
        schedule_log_flush(
            active.as_ref(),
            &mut log_flush,
            Arc::clone(&buf_b),
            pop_time,
        );
        let (deadline, scheduled) = log_flush.expect("ScheduleLogFlush(B) must be accepted");
        assert!(Arc::ptr_eq(&scheduled, &buf_b));
        assert_eq!(
            deadline,
            t_b_first + LOG_BATCH_FLUSH_INTERVAL,
            "30 ms deadline must be measured from B's first buffered line, not pop time"
        );
    }

    #[test]
    fn relative_time_helper_keeps_deadlines_and_offline_ages_ticking() {
        let mut s = AppState::default();
        assert!(!has_visible_relative_time(&s));

        s.daemon_status = DaemonStatus::Offline;
        s.initial_load_pending = false;
        s.machines_age_ms = 5_000;
        assert!(has_visible_relative_time(&s));

        s.daemon_status = DaemonStatus::Connected;
        assert!(!has_visible_relative_time(&s));

        s.decisions.push(crate::model::DecisionItem {
            operation: "op_1".into(),
            tree_root: "op_1".into(),
            action: sw_names::MACHINE_START_V1.into(),
            subject: "machine:a".into(),
            summary: "start".into(),
            answer_key: "att_1".into(),
            asked_at: "2026-12-20T12:00:00Z".into(),
            deadline: "2026-12-20T12:05:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        });
        // Overview and Settings render no decision countdowns, so idle ticks must stay quiet.
        s.section = crate::nav::Section::Overview;
        assert!(!has_visible_relative_time(&s));
        s.section = crate::nav::Section::Settings;
        assert!(!has_visible_relative_time(&s));
        s.section = crate::nav::Section::Vpn;
        assert!(!has_visible_relative_time(&s));
        s.section = crate::nav::Section::Machines;
        assert!(!has_visible_relative_time(&s));

        // Operations always renders decision cards with deadlines.
        s.section = crate::nav::Section::Operations;
        assert!(has_visible_relative_time(&s));

        // Machines ticks only when the selected machine actually owns a visible decision card.
        s.machines.push(crate::model::MachineInfo {
            key: "local:machine:a".into(),
            source: "local".into(),
            owner: "local".into(),
            owner_freshness: "live".into(),
            machine: "machine:a".into(),
            name: "a".into(),
            provider: "firecracker".into(),
            provider_instance: "local".into(),
            host: "host".into(),
            context: None,
            platform: "linux".into(),
            observed: "running".into(),
            reachable: true,
            last_seen: String::new(),
            generation: 1,
            can_wake: false,
            can_sleep: false,
            ticket: None,
            frontend_url: None,
            mis_url: None,
            endpoints: Vec::new(),
            emulators: Vec::new(),
            preview_capable: false,
            folder_root: None,
            folder_mode: None,
        });
        s.selected_machine = Some("local:machine:a".into());
        s.section = crate::nav::Section::Machines;
        assert!(has_visible_relative_time(&s));

        // Ingress share/grant/persona countdowns on Machines tick only on the selected machine's
        // Access tab, and only when an expiring deadline is present.
        s.decisions.clear();
        s.machine_tab = crate::nav::MachineDetailTab::Controls;
        s.ingress_shares.push(crate::ingress::IngressShareRow {
            key: "sh_1".into(),
            share_id: "sh_1".into(),
            authority: "local".into(),
            machine: "a".into(),
            machine_generation: None,
            service: "web".into(),
            port: 3000,
            provider: "tailscale".into(),
            scope: "tailnet".into(),
            url: "https://a.ts.net".into(),
            https_port: None,
            created_at: "2026-12-20T12:00:00Z".into(),
            expires_at: "2026-12-20T13:00:00Z".into(),
            block_dev_paths: true,
            stale: false,
        });
        assert!(!has_visible_relative_time(&s));
        s.machine_tab = crate::nav::MachineDetailTab::Access;
        assert!(has_visible_relative_time(&s));

        // A share belonging to another machine must not trigger rebuilds for the selected one.
        s.ingress_shares[0].machine = "other".into();
        assert!(!has_visible_relative_time(&s));

        // Sharing tab still ticks for any active share.
        s.section = crate::nav::Section::Sharing;
        assert!(has_visible_relative_time(&s));

        // A share with no expiry on the selected machine's Access tab does not tick.
        s.section = crate::nav::Section::Machines;
        s.ingress_shares[0].machine = "a".into();
        s.ingress_shares[0].expires_at.clear();
        assert!(!has_visible_relative_time(&s));
    }
}

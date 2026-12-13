//! Background `forge-client-core` worker event loop and auto-dismiss timer scheduling.

use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rune::{AppHandle, NativeSurface};
use sw_client_core::{Core, CoreConfig, Outcome, OutputQuery, RawOutput, Subscription};

use crate::backend::listeners::RawLogListener;
use crate::backend::worker_submit::{clear_pending_submit, handle_submit_intent};
use crate::backend::{
    BackendCommand, apply_view_page, apply_view_page_scoped, custody, probe_and_refresh,
    push_notice, repair, views,
};
use crate::model::DaemonStatus;
use crate::state::AppState;

#[expect(
    clippy::disallowed_methods,
    reason = "local desktop worker deadlines for notices and screen startup"
)]
pub(super) fn now_monotonic() -> Instant {
    Instant::now()
}

fn sweep_offline(s: &mut AppState) -> bool {
    if !matches!(s.daemon_status, DaemonStatus::Offline) {
        return false;
    }
    if !s.devices.federated_peers.is_empty()
        || s.devices.local_agent_running
        || s.devices.active_session.is_some()
        || s.devices.active_screen_session.is_some()
    {
        super::daemon_offline(s);
    }
    true
}

fn ensure_core(
    config: &CoreConfig,
    core_slot: &OnceLock<Arc<Core>>,
    view_subs: &mut Vec<(&'static str, Arc<Subscription>)>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
) -> Option<Arc<Core>> {
    if let Some(existing) = core_slot.get() {
        views::attach_view_subs(existing, app, worker_tx, view_subs);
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
            probe_and_refresh(&core, app);
            views::attach_view_subs(&core, app, worker_tx, view_subs);
            Some(core)
        }
        Err(err) => {
            push_notice(app, format!("Client core init failed: {err}"), true);
            app.update(|s, _tx| {
                super::daemon_offline(s);
                s.initial_load_pending = false;
                s.refreshing = false;
            });
            None
        }
    }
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
    let mut view_subs: Vec<(&'static str, Arc<Subscription>)> = Vec::new();
    repair::load_host_config_into(&app);
    let _ = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);

    let mut op_subs: Vec<Arc<Subscription>> = Vec::new();
    let mut emulator_stream = super::emulator_stream::Worker::default();
    let mut active_logs: Option<Arc<RawOutput>> = None;
    let mut toast_expiry: Option<(u64, Instant)> = None;
    let mut copied_expiry: Option<(u64, Instant)> = None;
    let device_worker = Arc::new(super::devices::DeviceWorker::start(
        app.clone(),
        screen_surface,
        urgent.clone(),
    ));
    let update_worker = super::updates_worker::UpdateWorker::start(
        app.clone(),
        std::path::PathBuf::from(&config.store_path),
    );
    let mut devices_poll_at = now_monotonic() + Duration::from_secs(2);
    let mut presleep_woke = false;

    loop {
        // First connection to `swd`: clear a drain this host signalled before the desktop quit,
        // and warm-populate local device permissions + federated peers before opening Devices.
        if !presleep_woke && let Some(core) = core_slot.get() {
            presleep_woke = true;
            device_worker.enqueue_presleep(Arc::clone(core), "wake", "desktop-active");
            device_worker.enqueue_refresh(Arc::clone(core));
            device_worker.network.check(core);
        }
        let now = now_monotonic();
        if now >= devices_poll_at {
            devices_poll_at = now + Duration::from_secs(2);
            if let Some(core) = core_slot.get() {
                let core_c = Arc::clone(core);
                let dw = Arc::downgrade(&device_worker);
                app.update(move |s, _tx| {
                    s.check_emulator();
                    // The machines stream also reports Ended independently of probes.
                    if sweep_offline(s) {
                        return;
                    }
                    let should_poll = s.section == crate::nav::Section::Devices
                        || s.devices.active_session.is_some()
                        || s.devices.active_screen_session.is_some()
                        || s.devices.screen_viewer.active;
                    if should_poll && let Some(dw) = dw.upgrade() {
                        if s.section == crate::nav::Section::Devices {
                            dw.network.check(&core_c);
                        }
                        dw.enqueue_refresh(core_c);
                    }
                });
            }
        }
        if let Some((seq, deadline)) = toast_expiry
            && now >= deadline
        {
            toast_expiry = None;
            app.update(move |s, _tx| {
                if s.toast_seq == seq {
                    s.toast = None;
                }
            });
        }
        if let Some((seq, deadline)) = copied_expiry
            && now >= deadline
        {
            copied_expiry = None;
            app.update(move |s, _tx| {
                if s.copied_key
                    .as_ref()
                    .is_some_and(|(_, k_seq)| *k_seq == seq)
                {
                    s.copied_key = None;
                }
            });
        }

        let next_deadline = [
            toast_expiry.map(|(_, d)| d),
            copied_expiry.map(|(_, d)| d),
            Some(devices_poll_at),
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
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    repair::enable_local_runtime_from_worker(&core, &app, &kind, &worker_tx);
                } else {
                    app.update(|s, _tx| s.enabling_runtime = None);
                }
            }
            BackendCommand::ProbeAndRefresh => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    probe_and_refresh(&core, &app);
                }
            }
            BackendCommand::RefreshAuxiliaryViews => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    // The machines listener sends this on every stream reconnect.
                    device_worker.enqueue_refresh(core.clone());
                    views::trigger_auxiliary_observes(&core);
                }
            }
            BackendCommand::RepairDaemon => {
                match repair::start_or_repair_daemon(&config.store_path) {
                    Ok(msg) => {
                        for (_, sub) in view_subs.drain(..) {
                            sub.cancel();
                        }
                        if let Some(core) =
                            ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                        {
                            probe_and_refresh(&core, &app);
                            app.update(|s, _tx| {
                                s.host_config.restart_recommended = false;
                            });
                            push_notice(&app, msg, false);
                        }
                    }
                    Err(err) => {
                        app.update(|s, _tx| {
                            super::daemon_offline(s);
                            s.refreshing = false;
                        });
                        push_notice(&app, err, true);
                    }
                }
            }
            BackendCommand::RefreshDecisions => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                    && let Ok(page) = views::read_full_view(&core, "decisions", None)
                {
                    apply_view_page(&app, "decisions", None, page);
                }
            }
            BackendCommand::RefreshReadiness { subject, instance } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                    && let Ok(page) = views::read_full_view(&core, "readiness", Some(&subject))
                {
                    apply_view_page_scoped(
                        &app,
                        "readiness",
                        Some(&subject),
                        instance.as_deref(),
                        page,
                    );
                }
            }
            BackendCommand::ConnectDevice(plan, summary) => {
                let core = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);
                super::worker_submit::connect_device(
                    core.as_ref(),
                    &app,
                    &worker_tx,
                    &mut op_subs,
                    plan,
                    summary,
                );
            }
            BackendCommand::StreamEmulator(request) => {
                let core = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);
                emulator_stream.start(core, &app, &worker_tx, &mut op_subs, *request);
            }
            BackendCommand::ViewEmulator(request) => {
                let core = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);
                super::emulator::start(core, &app, &worker_tx, &mut op_subs, *request);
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
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    handle_submit_intent(
                        &core,
                        &app,
                        &worker_tx,
                        &mut op_subs,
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
                let Some(core) = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                else {
                    continue;
                };
                match core.answer(operation.clone(), attempt, arguments_json) {
                    Ok(sub) => {
                        if sub.outcome == Outcome::Accepted {
                            let op_done = operation.clone();
                            app.update(move |s, _tx| {
                                s.pending_decision_answers.remove(&op_done);
                                s.auto_in_flight_ops.remove(&op_done);
                                s.decision_errors.remove(&op_done);
                                if is_auto {
                                    s.auto_answered_ops.insert(op_done.clone());
                                }
                                s.decisions.retain(|d| d.operation != op_done);
                            });
                            probe_and_refresh(&core, &app);
                        } else {
                            let msg = sub
                                .refusal
                                .map(|r| r.message)
                                .unwrap_or_else(|| format!("Answer outcome: {:?}", sub.outcome));
                            let op_fail = operation.clone();
                            let msg_inline = msg.clone();
                            app.update(move |s, _tx| {
                                s.pending_decision_answers.remove(&op_fail);
                                s.auto_in_flight_ops.remove(&op_fail);
                                s.decision_errors.insert(op_fail, msg_inline);
                            });
                            if let Ok(page) = views::read_full_view(&core, "decisions", None) {
                                apply_view_page(&app, "decisions", None, page);
                            }
                            push_notice(&app, msg, true);
                        }
                    }
                    Err(err) => {
                        let msg = format!("Reply failed: {err}");
                        let op_fail = operation.clone();
                        let msg_inline = msg.clone();
                        app.update(move |s, _tx| {
                            s.pending_decision_answers.remove(&op_fail);
                            s.auto_in_flight_ops.remove(&op_fail);
                            s.decision_errors.insert(op_fail, msg_inline);
                        });
                        if let Ok(page) = views::read_full_view(&core, "decisions", None) {
                            apply_view_page(&app, "decisions", None, page);
                        }
                        push_notice(&app, msg, true);
                    }
                }
            }
            BackendCommand::CancelOperation { operation } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    super::worker_submit::cancel(&core, &app, operation);
                }
            }
            BackendCommand::UndoOperation { operation } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    match core.undo(operation.clone()) {
                        Ok(sub) => {
                            if sub.outcome == Outcome::Accepted {
                                push_notice(&app, "Undo submitted".into(), false);
                                probe_and_refresh(&core, &app);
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
                let Some(core) = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                else {
                    continue;
                };
                if let Some(prev) = active_logs.take() {
                    prev.cancel();
                }
                let mk = machine_key.clone();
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
                let listener = Arc::new(RawLogListener {
                    machine_key,
                    app: app.clone(),
                });
                match core.output(machine, query, listener) {
                    Ok(handle) => active_logs = Some(handle),
                    Err(err) => {
                        let msg = err.to_string();
                        app.update(move |s, _tx| {
                            s.logs.active = false;
                            s.logs.status_note = format!("Could not start logs: {msg}");
                        });
                    }
                }
            }
            BackendCommand::StopLogs => {
                if let Some(prev) = active_logs.take() {
                    prev.cancel();
                }
                app.update(|s, _tx| {
                    s.logs.active = false;
                    s.logs.status_note = "Stopped".into();
                });
            }
            BackendCommand::ResolvePreviewUrl {
                machine_key,
                machine,
                port,
                instance,
                open_in_browser,
            } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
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
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    repair::handle_reauth_tailscale(&core, &app, &worker_tx);
                } else {
                    app.update(|s, _tx| s.tailscale_reauth_busy = false);
                }
            }
            BackendCommand::RefreshDeviceSeats => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_refresh(Arc::clone(&core));
                    device_worker.network.check(&core);
                }
            }
            BackendCommand::DeviceShare { peer, edge } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_share(Arc::clone(&core), peer, edge);
                } else {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                }
            }
            BackendCommand::DeviceStop { peer, session_id } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_stop(Arc::clone(&core), peer, session_id);
                } else {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                }
            }
            BackendCommand::DeviceFocus { remote } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_focus(Arc::clone(&core), remote);
                }
            }
            BackendCommand::DevicePermission { kind } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_permission(Arc::clone(&core), kind);
                }
            }
            BackendCommand::DeviceScreenStart {
                peer,
                peer_label,
                attempt,
            } => {
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_screen_start(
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
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
                    device_worker.enqueue_presleep_owned(core, action, reason);
                }
            }
            BackendCommand::DeviceSeat(cmd) => {
                let core = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);
                custody::handle(cmd, &device_worker, core, &app, &config.store_path);
            }
            BackendCommand::Update(cmd) => {
                let core = ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx);
                let cx = super::updates::HandleCx {
                    core,
                    app: &app,
                    worker_tx: &worker_tx,
                    op_subs: &mut op_subs,
                    store_path: &config.store_path,
                    updater: &update_worker,
                };
                super::updates::handle(cmd, cx);
            }
            BackendCommand::Shutdown => break,
        }
    }

    // Note: quitting the desktop GUI client must NOT emit `presleep(sleep)`, because `swd`
    // continues running in the background and observes real OS sleep directly (`IORegisterForSystemPower`
    // on macOS / `login1` `PrepareForSleep` on Linux).

    if let Some(prev) = active_logs.take() {
        prev.cancel();
    }
    for (_, sub) in view_subs {
        sub.cancel();
    }
    for sub in op_subs {
        sub.cancel();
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
    app.update(move |s, tx| reset_offline_start(s, tx, &attempt));
}

fn reset_offline_start(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_sweep_clears_live_sessions_without_peers() {
        let mut s = AppState {
            daemon_status: DaemonStatus::Offline,
            ..AppState::default()
        };
        s.devices.federated_peers.clear();
        s.devices.local_agent_running = true;
        s.devices.active_screen_session = Some(Default::default());
        assert!(sweep_offline(&mut s));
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
}

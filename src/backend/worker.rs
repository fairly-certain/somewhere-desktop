//! Background `forge-client-core` worker event loop and auto-dismiss timer scheduling.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rune::{AppHandle, NativeSurface};
use sw_client_core::{CoreConfig, Outcome, OutputQuery, RawOutput, Subscription};

use crate::backend::listeners::RawLogListener;
pub(super) use crate::backend::worker_helpers::start_unavailable;
use crate::backend::worker_helpers::{ensure_core, sweep_offline};
use crate::backend::worker_submit::{clear_pending_submit, handle_submit_intent};
use crate::backend::{
    BackendCommand, apply_view_page, apply_view_page_scoped, custody, probe_and_refresh,
    push_notice, repair, views,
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
        config.socket_path.clone(),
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
            drop(urgent.screens.set(device_worker.screen_queue()));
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
                    let op_fail = operation.clone();
                    let att_fail = attempt.clone();
                    let msg = "Daemon is offline; reply was not sent.".to_owned();
                    let msg_inline = msg.clone();
                    app.update(move |s, _tx| {
                        record_decision_answer_failure(s, op_fail, att_fail, is_auto, msg_inline);
                    });
                    push_notice(&app, msg, true);
                    continue;
                };
                match core.answer(operation.clone(), attempt.clone(), arguments_json) {
                    Ok(sub) => {
                        if sub.outcome == Outcome::Accepted {
                            let op_done = operation.clone();
                            let att_done = attempt.clone();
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
                            probe_and_refresh(&core, &app);
                        } else {
                            let msg = sub
                                .refusal
                                .map(|r| r.message)
                                .unwrap_or_else(|| format!("Answer outcome: {:?}", sub.outcome));
                            let op_fail = operation.clone();
                            let att_fail = attempt.clone();
                            let msg_inline = msg.clone();
                            app.update(move |s, _tx| {
                                record_decision_answer_failure(
                                    s, op_fail, att_fail, is_auto, msg_inline,
                                );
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
                        let att_fail = attempt.clone();
                        let msg_inline = msg.clone();
                        app.update(move |s, _tx| {
                            record_decision_answer_failure(
                                s, op_fail, att_fail, is_auto, msg_inline,
                            );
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
                attempt.backend_received();
                if let Some(core) =
                    ensure_core(&config, core_slot, &mut view_subs, &app, &worker_tx)
                {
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
        if barrier {
            urgent
                .screen_barriers
                .fetch_sub(1, std::sync::atomic::Ordering::Release);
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
    use super::super::worker_helpers::reset_offline_start;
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
}

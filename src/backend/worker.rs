//! Background `forge-client-core` worker event loop and auto-dismiss timer scheduling.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rune::AppHandle;
use sw_client_core::{Core, CoreConfig, Outcome, OutputQuery, RawOutput, Subscription};

use crate::backend::listeners::{OpListener, RawLogListener, ViewListener};
use crate::backend::repair;
use crate::backend::{
    BackendCommand, apply_ingress_operation_update, apply_view_page, apply_view_page_scoped,
    apply_vpn_operation_updates, decode, decode_ingress, probe_and_refresh, push_notice,
    update_operation_record,
};
use crate::model::{DaemonStatus, MAX_OPERATIONS, OperationItem, ProxyStatusView};
use crate::state::AppState;

#[expect(
    clippy::disallowed_methods,
    reason = "local UI toast and copied-indicator auto-dismiss deadlines in desktop client worker"
)]
fn now_monotonic() -> Instant {
    Instant::now()
}

fn attach_view_subs(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    view_subs: &mut Vec<Arc<Subscription>>,
) {
    if !view_subs.is_empty() {
        return;
    }
    for view_name in [
        "daemon",
        "machines",
        "vpn",
        "rules",
        "decisions",
        "providers",
        "endpoints",
        "shares",
        "grants",
        "personas",
        "peers",
    ] {
        let listener = Arc::new(ViewListener {
            view_name: view_name.into(),
            core: core.clone(),
            app: app.clone(),
            refresh_guard: Mutex::new(()),
        });
        view_subs.push(core.subscribe(view_name.into(), None, listener));
    }
    // Trigger one initial multi-VPN profiles observation after ViewListener is subscribed so
    // profiles populate even on hosts where legacy vpn.observe.v1 is not scheduled.
    drop(core.submit(sw_names::VPN_PROFILES_OBSERVE_V1.into(), "{}".into(), None));
}

fn ensure_core(
    config: &CoreConfig,
    core_slot: &mut Option<Arc<Core>>,
    view_subs: &mut Vec<Arc<Subscription>>,
    app: &AppHandle<AppState>,
) -> Option<Arc<Core>> {
    if let Some(existing) = core_slot.as_ref() {
        attach_view_subs(existing, app, view_subs);
        return Some(existing.clone());
    }
    match repair::open_core_with_recovery(config) {
        Ok((core, migrated)) => {
            if migrated {
                push_notice(
                    app,
                    "Migrated legacy client cache database automatically.".into(),
                    false,
                );
            }
            probe_and_refresh(&core, app);
            attach_view_subs(&core, app, view_subs);
            *core_slot = Some(core.clone());
            Some(core)
        }
        Err(err) => {
            push_notice(app, format!("Client core init failed: {err}"), true);
            app.update(|s, _tx| {
                s.daemon_status = DaemonStatus::Offline;
                s.initial_load_pending = false;
                s.refreshing = false;
            });
            None
        }
    }
}

pub(crate) fn run_worker(
    config: CoreConfig,
    app: AppHandle<AppState>,
    rx: mpsc::Receiver<BackendCommand>,
    worker_tx: mpsc::Sender<BackendCommand>,
) {
    let mut core_slot: Option<Arc<Core>> = None;
    let mut view_subs: Vec<Arc<Subscription>> = Vec::new();
    let _ = ensure_core(&config, &mut core_slot, &mut view_subs, &app);

    let mut op_subs: Vec<Arc<Subscription>> = Vec::new();
    let mut active_logs: Option<Arc<RawOutput>> = None;
    let mut toast_expiry: Option<(u64, Instant)> = None;
    let mut copied_expiry: Option<(u64, Instant)> = None;

    loop {
        let now = now_monotonic();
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

        let next_deadline = [toast_expiry.map(|(_, d)| d), copied_expiry.map(|(_, d)| d)]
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
                toast_expiry = Some((seq, now_monotonic() + Duration::from_secs(4)));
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
            BackendCommand::ProbeAndRefresh => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) {
                    probe_and_refresh(&core, &app);
                }
            }
            BackendCommand::RepairDaemon => {
                match repair::start_or_repair_daemon(&config.store_path) {
                    Ok(msg) => {
                        for sub in view_subs.drain(..) {
                            sub.cancel();
                        }
                        if let Some(core) =
                            ensure_core(&config, &mut core_slot, &mut view_subs, &app)
                        {
                            probe_and_refresh(&core, &app);
                            push_notice(&app, msg, false);
                        }
                    }
                    Err(err) => {
                        app.update(|s, _tx| {
                            s.daemon_status = DaemonStatus::Offline;
                            s.refreshing = false;
                        });
                        push_notice(&app, err, true);
                    }
                }
            }
            BackendCommand::RefreshDecisions => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app)
                    && let Ok(page) = core.view("decisions".into(), None, None, None)
                {
                    apply_view_page(&app, "decisions", None, page);
                }
            }
            BackendCommand::RefreshReadiness { subject, instance } => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app)
                    && let Ok(page) =
                        core.view_of("readiness".into(), subject.clone(), None, None, None)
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
            BackendCommand::SubmitIntent {
                capability,
                arguments_json,
                summary,
                machine,
                forward_port,
                open_when_ready,
            } => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) {
                    handle_submit_intent(
                        &core,
                        &app,
                        &worker_tx,
                        &mut op_subs,
                        capability,
                        arguments_json,
                        summary,
                        machine,
                        forward_port,
                        open_when_ready,
                    );
                } else {
                    clear_pending_submit(&app, machine, capability.starts_with("vpn."));
                }
            }
            BackendCommand::AnswerDecision {
                operation,
                attempt,
                arguments_json,
                is_auto,
            } => {
                let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) else {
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
                            if let Ok(page) = core.view("decisions".into(), None, None, None) {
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
                        if let Ok(page) = core.view("decisions".into(), None, None, None) {
                            apply_view_page(&app, "decisions", None, page);
                        }
                        push_notice(&app, msg, true);
                    }
                }
            }
            BackendCommand::CancelOperation { operation } => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) {
                    match core.cancel(operation.clone()) {
                        Ok(status) => {
                            if let Some(op) = status.operation {
                                update_operation_record(&app, &op);
                            }
                            push_notice(&app, "Cancel requested".into(), false);
                        }
                        Err(err) => push_notice(&app, format!("Cancel failed: {err}"), true),
                    }
                }
            }
            BackendCommand::UndoOperation { operation } => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) {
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
                machine,
                components,
                filter,
                follow,
            } => {
                let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) else {
                    continue;
                };
                if let Some(prev) = active_logs.take() {
                    prev.cancel();
                }
                let m = machine.clone();
                app.update(move |s, _tx| {
                    s.logs.machine = Some(m);
                    s.logs.active = true;
                    s.logs.follow = follow;
                    s.logs.lines.clear();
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
                    machine: machine.clone(),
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
                machine,
                port,
                instance,
                open_in_browser,
            } => {
                if let Some(core) = ensure_core(&config, &mut core_slot, &mut view_subs, &app) {
                    handle_resolve_preview(
                        &core,
                        &app,
                        &worker_tx,
                        machine,
                        port,
                        instance,
                        open_in_browser,
                    );
                }
            }
            BackendCommand::Shutdown => break,
        }
    }

    if let Some(prev) = active_logs.take() {
        prev.cancel();
    }
    for sub in view_subs {
        sub.cancel();
    }
    for sub in op_subs {
        sub.cancel();
    }
}

#[expect(clippy::too_many_arguments, reason = "internal worker dispatch helper")]
fn handle_submit_intent(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    op_subs: &mut Vec<Arc<Subscription>>,
    capability: String,
    arguments_json: String,
    summary: String,
    machine: Option<String>,
    forward_port: Option<u16>,
    open_when_ready: bool,
) {
    let clear_machine = machine.clone();
    let is_vpn = capability.starts_with("vpn.");
    match core.submit(capability.clone(), arguments_json, None) {
        Ok(sub) => match sub.outcome {
            Outcome::Accepted => {
                if let Some(op) = sub.operation {
                    let (error, forward_listen, proxy_update) =
                        decode::decode_operation_details(&op);
                    let ingress_update = decode_ingress::decode_ingress_operation(&op);
                    let vpn_profiles_update =
                        crate::vpn_profiles::decode_vpn_profiles_operation(&op);
                    let vpn_discover_update =
                        crate::vpn_discover::decode_vpn_discover_operation(&op);
                    let launch_now = open_when_ready
                        .then(|| forward_listen.clone())
                        .flatten()
                        .filter(|l| l.starts_with("http://"));
                    let item = OperationItem {
                        id: op.id.clone(),
                        capability: capability.clone(),
                        state: op.state.clone(),
                        terminal: op.terminal,
                        cancel_requested: op.cancel_requested,
                        summary: summary.clone(),
                        stages: vec![op.state.clone()],
                        error,
                        machine: machine.clone(),
                        forward_port,
                        forward_listen,
                        open_when_ready: open_when_ready && launch_now.is_none(),
                    };
                    let toast_msg = format!("Submitted {summary}");
                    let cm = clear_machine.clone();
                    app.update(move |s, tx| {
                        if let Some(target) = cm {
                            s.pending_machine_submits.remove(&target);
                        }
                        if is_vpn {
                            s.pending_vpn_submit = None;
                        }
                        s.operations.insert(0, item);
                        s.operations.truncate(MAX_OPERATIONS);
                        if let Some(url) = launch_now {
                            if let Some(m) = machine {
                                s.resolved_preview = Some((
                                    m,
                                    forward_port.unwrap_or(0),
                                    url.clone(),
                                    "forward".into(),
                                ));
                            }
                            if let Err(err) = tx.open_url(&url) {
                                s.set_error(format!("Open URL failed: {err}"));
                            } else {
                                s.set_toast(format!("Opened {url}"));
                            }
                        } else {
                            s.set_toast(toast_msg);
                        }
                        if let Some((running, detail)) = proxy_update {
                            s.proxy_status = ProxyStatusView {
                                checked: true,
                                running,
                                detail,
                            };
                        }
                        apply_vpn_operation_updates(s, vpn_profiles_update, vpn_discover_update);
                        apply_ingress_operation_update(s, ingress_update);
                    });
                    if !op.terminal {
                        let listener = Arc::new(OpListener {
                            op_id: op.id.clone(),
                            app: app.clone(),
                            worker_tx: worker_tx.clone(),
                        });
                        op_subs.push(core.events(op.id, op.cursor, listener));
                        if let Ok(page) = core.view("decisions".into(), None, None, None) {
                            apply_view_page(app, "decisions", None, page);
                        }
                    } else {
                        probe_and_refresh(core, app);
                    }
                } else {
                    clear_pending_submit(app, clear_machine, is_vpn);
                }
            }
            Outcome::Refused => {
                clear_pending_submit(app, clear_machine, is_vpn);
                let detail = sub
                    .refusal
                    .map(|r| r.message)
                    .unwrap_or_else(|| "Daemon refused request".into());
                push_notice(app, format!("{summary} refused: {detail}"), true);
            }
            other => {
                clear_pending_submit(app, clear_machine, is_vpn);
                push_notice(
                    app,
                    format!("{summary}: unexpected outcome ({other:?})"),
                    true,
                );
            }
        },
        Err(err) => {
            clear_pending_submit(app, clear_machine, is_vpn);
            push_notice(app, format!("{summary} failed: {err}"), true);
        }
    }
}

fn clear_pending_submit(app: &AppHandle<AppState>, target: Option<String>, is_vpn: bool) {
    app.update(move |s, _tx| {
        if let Some(t) = target {
            s.pending_machine_submits.remove(&t);
        }
        if is_vpn {
            s.pending_vpn_submit = None;
        }
    });
}

fn handle_resolve_preview(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    machine: String,
    port: u16,
    instance: Option<String>,
    open_in_browser: bool,
) {
    match core.preview_url(machine.clone(), port, instance.clone()) {
        Ok(preview) => {
            if preview.requires_forward {
                let mut fwd_args = serde_json::json!({
                    "machine": machine,
                    "guest_port": port,
                    "listen_port": 0,
                });
                if let Some(inst) = instance {
                    fwd_args["instance"] = serde_json::Value::String(inst);
                }
                let clean = preview.url.clone();
                let m_clone = machine.clone();
                app.update(move |s, _tx| {
                    s.resolved_preview = Some((m_clone, port, clean, "forward".into()));
                    s.set_toast(format!("Starting loopback proxy for :{port}…"));
                });
                drop(worker_tx.send(BackendCommand::SubmitIntent {
                    capability: sw_names::MACHINE_FORWARD_V1.into(),
                    arguments_json: fwd_args.to_string(),
                    summary: format!("Forward {machine} :{port}"),
                    machine: Some(machine),
                    forward_port: Some(port),
                    open_when_ready: open_in_browser,
                }));
            } else {
                let clean = preview.url.clone();
                let access = preview.access.clone();
                let target_open = preview.launch_url.unwrap_or_else(|| clean.clone());
                let m_clone = machine.clone();
                app.update(move |s, tx| {
                    s.resolved_preview = Some((m_clone, port, clean.clone(), access));
                    if open_in_browser {
                        if let Err(err) = tx.open_url(&target_open) {
                            s.set_error(format!("Open URL failed: {err}"));
                        } else {
                            s.set_toast(format!("Opened {clean}"));
                        }
                    } else {
                        s.set_toast(format!("Resolved {clean}"));
                    }
                });
            }
        }
        Err(err) => {
            push_notice(app, format!("Could not open {machine}:{port}: {err}"), true);
        }
    }
}

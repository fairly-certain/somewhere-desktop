//! Intent submission, instant-terminal decoding, and in-flight spinner cleanup for the background worker.

use std::sync::{Arc, mpsc};

use rune::AppHandle;
use sw_client_core::{Core, Outcome, Subscription};

use crate::backend::listeners::OpListener;
use crate::backend::{
    BackendCommand, OperationInvalidations, apply_ingress_operation_update,
    apply_secrets_operation_update, apply_view_page_cached, apply_vpn_gateway_operation_update,
    apply_vpn_log_update, apply_vpn_operation_updates, collect_operation_invalidated_views, decode,
    decode_ingress, probe_and_refresh_cached, push_notice, settle_vpn_operation, views,
};
use crate::model::{MAX_OPERATIONS, OperationItem, ProxyStatusView, ResolvedPreview};
use crate::state::AppState;

pub(super) fn connect_device(
    core: Option<&Arc<Core>>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    op_subs: &mut Vec<Arc<Subscription>>,
    view_cache: &Arc<views::ViewSnapshotCache>,
    plan: crate::network_setup::Enrollment,
    summary: String,
) {
    if let Some(core) = core
        && let Some(key) = core
            .host_tailscale_status_json()
            .ok()
            .and_then(|raw| crate::network_setup::Snapshot::decode(&raw))
            .and_then(|setup| setup.refreshed_key(&plan))
    {
        handle_submit_intent(
            core,
            app,
            worker_tx,
            op_subs,
            view_cache,
            crate::network_setup::ENROLL.into(),
            plan.arguments.to_string(),
            summary,
            None,
            None,
            None,
            false,
            Some((plan.key, key)),
        );
    } else {
        app.update_if(move |s, _| {
            if s.network_setup.submitting.as_ref() == Some(&plan.key) {
                s.network_setup.submitting = None;
                s.set_error(
                    "Device details changed or are unavailable. Review the connection again.",
                );
                true
            } else {
                false
            }
        });
        drop(worker_tx.send(BackendCommand::RefreshDeviceSeats));
    }
}

#[expect(clippy::too_many_arguments, reason = "internal worker dispatch helper")]
pub(super) fn handle_submit_intent(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    op_subs: &mut Vec<Arc<Subscription>>,
    view_cache: &Arc<views::ViewSnapshotCache>,
    capability: String,
    arguments_json: String,
    summary: String,
    machine: Option<String>,
    context: Option<String>,
    forward_port: Option<u16>,
    open_when_ready: bool,
    enrollment_keys: Option<(String, String)>,
) -> Option<(String, bool)> {
    let clear_machine = machine.clone();
    let is_vpn = capability.starts_with("vpn.");
    match core.submit_in_context(
        capability.clone(),
        arguments_json,
        enrollment_keys.as_ref().map(|(_, current)| current.clone()),
        context.clone(),
    ) {
        Ok(sub) => match sub.outcome {
            Outcome::Accepted => {
                if let Some(op) = sub.operation {
                    let (error_info, forward_listen, proxy_update) =
                        decode::decode_operation_details(&op);
                    let error = error_info
                        .map(|(m, r)| crate::errors::format_human_error(&m, r.as_deref()));
                    let ingress_update = decode_ingress::decode_ingress_operation(&op);
                    let vpn_profiles_update =
                        crate::vpn_profiles::decode_vpn_profiles_operation(&op);
                    let vpn_discover_update =
                        crate::vpn_discover::decode_vpn_discover_operation(&op);
                    let vpn_gateway_update = crate::vpn_gateway::decode_vpn_gateway_operation(&op);
                    let vpn_log_update = crate::vpn_profiles::decode_vpn_log_operation(&op);
                    let settled = op.terminal.then(|| (op.state.clone(), error.clone()));
                    let secrets_update = crate::secrets::decode_secrets_operation(&op);
                    let invalidated = collect_operation_invalidated_views(OperationInvalidations {
                        vpn_profiles: vpn_profiles_update.is_some(),
                        vpn_gateway: vpn_gateway_update.gateway_split_dns.is_some(),
                        vpn_packs: vpn_gateway_update.packs.is_some(),
                        secrets_providers: secrets_update.providers.is_some(),
                        secrets_bindings: secrets_update.bindings.is_some(),
                        ingress_update: ingress_update.runtime_info.is_some()
                            || ingress_update.persona_catalog.is_some()
                            || ingress_update.shared_url.is_some(),
                        bindings_update: ingress_update.bindings_changed,
                        machines_update: ingress_update.machines_changed,
                        privileged_update: false,
                    });
                    view_cache.invalidate_views(&invalidated);
                    let launch_now = open_when_ready
                        .then(|| forward_listen.clone())
                        .flatten()
                        .filter(|l| crate::ingress::is_http_or_https_url(l));
                    let item = OperationItem {
                        id: op.id.clone(),
                        capability: capability.clone(),
                        state: op.state.clone(),
                        terminal: op.terminal,
                        cancel_requested: op.cancel_requested,
                        summary: summary.clone(),
                        stages: vec![op.state.clone()],
                        error: error.clone(),
                        machine: machine.clone(),
                        context,
                        owner_label: None,
                        forward_port,
                        forward_listen,
                        open_when_ready: open_when_ready && launch_now.is_none(),
                    };
                    // A VPN shows its own progress and result where the person pressed the button.
                    let quiet_op = capability.ends_with(".observe.v1")
                        || crate::vpn_status::shows_its_own_progress(&capability)
                        || capability == crate::secrets::CAP_SECRETS_PROVIDER_ITEMS
                        || capability.starts_with("readiness.check.");
                    let toast_msg = (!quiet_op).then(|| format!("Submitted {summary}"));
                    let op_failed_err = if op.terminal
                        && (op.state.eq_ignore_ascii_case("failed")
                            || op.state.eq_ignore_ascii_case("faulted"))
                    {
                        error
                    } else {
                        None
                    };
                    let cm = clear_machine.clone();
                    // ast-grep-ignore: no-unconditional-ui-update -- accepted intent inserts operation row and updates pending state
                    app.update(move |s, tx| {
                        let mut item = item;
                        if let Some(m_key) = item.machine.as_deref()
                            && let Some(row) = s.machines.iter().find(|r| r.unique_key() == m_key)
                        {
                            item.context = Some(row.context_label().to_owned());
                            let owner = if row.is_local_owner(s.self_daemon_id()) {
                                row.host.clone()
                            } else {
                                s.peer_display_name(&row.owner)
                            };
                            item.owner_label = Some(owner);
                        } else if !s.context_name.is_empty() {
                            item.context = Some(s.context_name.clone());
                        }
                        if let Some(target) = cm {
                            s.pending_machine_submits.remove(&target);
                        }
                        if is_vpn {
                            s.pending_vpn_submit = None;
                        }
                        let triggered_id = item.id.clone();
                        if let Some((key, _)) = &enrollment_keys {
                            s.network_setup.bind_operation(key, triggered_id.clone());
                        }
                        let is_secrets_store =
                            capability == crate::vpn_gateway_setup::CAP_SECRETS_STORE;
                        if is_secrets_store && s.vpn_gateway.setup.pending_oauth_secret.is_some() {
                            s.vpn_gateway.setup.pending_store_op_id = Some(triggered_id.clone());
                        }
                        if capability == crate::vpn_gateway_setup::CAP_VPN_GATEWAY_VERIFY {
                            s.vpn_gateway.setup.bind_verify_op(triggered_id.clone());
                        }
                        s.triggered_operations.insert(triggered_id);
                        s.operations.insert(0, item);
                        s.operations.truncate(MAX_OPERATIONS);
                        if is_secrets_store && op_failed_err.is_some() {
                            s.vpn_gateway.setup.clear_pending_store();
                        } else if is_secrets_store {
                            s.deliver_pending_oauth_secret();
                        }
                        s.apply_desktop_auto_approve();
                        if let Some(url) = launch_now {
                            if let Some(m_key) = machine {
                                let wire_machine = s
                                    .machines
                                    .iter()
                                    .find(|row| row.unique_key() == m_key)
                                    .map_or_else(|| m_key.clone(), |row| row.machine.clone());
                                s.resolved_preview = Some(ResolvedPreview {
                                    machine_key: m_key,
                                    machine: wire_machine,
                                    instance: None,
                                    port: forward_port.unwrap_or(0),
                                    url: url.clone(),
                                    access: "forward".into(),
                                });
                            }
                            if crate::ingress::open_validated_url(s, tx, &url) {
                                s.set_toast(format!("Opened {url}"));
                            }
                        } else if let Some(err) = op_failed_err
                            && capability != sw_names::VPN_PROFILE_CONNECT_V1
                        {
                            s.set_error(err);
                        } else if let Some(msg) = toast_msg {
                            s.set_toast(msg);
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
                        apply_vpn_log_update(s, vpn_log_update);
                        if let Some((state, error)) = settled {
                            settle_vpn_operation(s, &capability, &state, error.as_deref());
                        }
                        apply_secrets_operation_update(s, secrets_update);
                        apply_ingress_operation_update(s, ingress_update);
                    });
                    if !op.terminal {
                        let accepted = (op.id.clone(), sub.new_operation);
                        let listener = Arc::new(OpListener::new(
                            op.id.clone(),
                            app.clone(),
                            worker_tx.clone(),
                            Some(Arc::clone(view_cache)),
                        ));
                        op_subs.push(core.events(op.id, op.cursor, listener));
                        if let Ok(page) = views::read_full_view(core, "decisions", None) {
                            apply_view_page_cached(app, "decisions", None, page, view_cache);
                        }
                        return Some(accepted);
                    } else {
                        probe_and_refresh_cached(core, app, view_cache);
                    }
                } else {
                    clear_pending_submit(app, clear_machine, &capability, enrollment_keys);
                }
            }
            Outcome::Refused => {
                clear_pending_submit(app, clear_machine, &capability, enrollment_keys);
                let detail = sub
                    .refusal
                    .map(|r| crate::errors::format_human_error(&r.message, r.reason.as_deref()))
                    .unwrap_or_else(|| "Daemon refused request".into());
                push_notice(app, detail, true);
            }
            other => {
                clear_pending_submit(app, clear_machine, &capability, enrollment_keys);
                push_notice(
                    app,
                    format!("{summary}: unexpected outcome ({other:?})"),
                    true,
                );
            }
        },
        Err(err) => {
            clear_pending_submit(app, clear_machine, &capability, enrollment_keys);
            push_notice(
                app,
                crate::errors::format_human_error(&format!("{summary} failed: {err}"), None),
                true,
            );
        }
    }
    None
}

pub(super) fn clear_pending_submit(
    app: &AppHandle<AppState>,
    target: Option<String>,
    capability: &str,
    enrollment_keys: Option<(String, String)>,
) {
    let is_vpn = capability.starts_with("vpn.");
    let is_secret_items = capability == crate::secrets::CAP_SECRETS_PROVIDER_ITEMS;
    let is_vpn_discover = capability == sw_names::VPN_PROFILES_DISCOVER_V1;
    let is_vpn_verify = capability == crate::vpn_gateway_setup::CAP_VPN_GATEWAY_VERIFY;
    let is_vpn_connect = capability == sw_names::VPN_PROFILE_CONNECT_V1;
    let is_vpn_sharing = capability == crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE;
    app.update_if(move |s, _tx| {
        let mut changed = false;
        if let Some((key, _)) = enrollment_keys
            && s.network_setup.submitting.as_ref() == Some(&key)
        {
            s.network_setup.submitting = None;
            changed = true;
        }
        if let Some(t) = target {
            changed |= s.pending_machine_submits.remove(&t).is_some();
        }
        if is_vpn {
            changed |= s.pending_vpn_submit.take().is_some();
        }
        if is_vpn_connect {
            let had = s.vpn_ui.connecting.is_some();
            s.settle_vpn_connect(Some(
                "Somewhere couldn't start the connection. Try again.".into(),
            ));
            changed |= had;
        }
        if is_vpn_sharing {
            changed |= s.vpn_ui.sharing_pending.take().is_some();
        }
        if is_vpn_verify {
            s.vpn_gateway.setup.drop_queued_verify_request();
            changed = true;
        }
        if is_secret_items {
            changed |= std::mem::replace(&mut s.secrets.discovery.loading, false);
        }
        if is_vpn_discover {
            changed |= std::mem::replace(&mut s.vpn_discover.scanning, false);
        }
        changed
    });
}

pub(super) fn cancel(
    core: &Core,
    app: &AppHandle<AppState>,
    view_cache: &Arc<views::ViewSnapshotCache>,
    operation: String,
) {
    match core.cancel(operation) {
        Ok(status) => {
            if let Some(op) = status.operation {
                super::update_operation_record_cached(app, &op, Some(Arc::clone(view_cache)));
            }
            push_notice(app, "Cancel requested".into(), false);
        }
        Err(err) => push_notice(app, format!("Cancel failed: {err}"), true),
    }
}

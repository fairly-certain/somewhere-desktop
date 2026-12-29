//! Operation record decoding and state projection into [`AppState`].

use rune::AppHandle;
use sw_client_core::OperationRecord;

use super::{decode, decode_ingress};
use crate::model::{ProxyStatusView, ResolvedPreview};
use crate::state::AppState;

pub(crate) fn update_operation_record(app: &AppHandle<AppState>, record: &OperationRecord) {
    update_operation_record_cached(app, record, None);
}

/// Flags describing which cached Views an Operation result invalidates.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OperationInvalidations {
    pub(crate) vpn_profiles: bool,
    pub(crate) vpn_gateway: bool,
    pub(crate) vpn_packs: bool,
    pub(crate) secrets_providers: bool,
    pub(crate) secrets_bindings: bool,
    pub(crate) ingress_update: bool,
    pub(crate) bindings_update: bool,
    pub(crate) machines_update: bool,
    pub(crate) privileged_update: bool,
}

pub(crate) fn collect_operation_invalidated_views(
    flags: OperationInvalidations,
) -> Vec<&'static str> {
    let mut views = Vec::new();
    if flags.vpn_profiles || flags.vpn_gateway || flags.vpn_packs {
        views.push("vpn");
    }
    if flags.secrets_providers {
        views.push("secrets_providers");
    }
    if flags.secrets_bindings {
        views.push("secrets_bindings");
    }
    if flags.ingress_update {
        views.extend_from_slice(&["endpoints", "shares", "grants", "personas", "bindings"]);
    } else if flags.bindings_update {
        views.push("bindings");
    }
    if flags.machines_update {
        for view in ["machines", "endpoints"] {
            if !views.contains(&view) {
                views.push(view);
            }
        }
    }
    if flags.privileged_update {
        views.push("updates");
    }
    views
}

pub(crate) fn update_operation_record_cached(
    app: &AppHandle<AppState>,
    record: &OperationRecord,
    view_cache: Option<std::sync::Arc<super::views::ViewSnapshotCache>>,
) {
    let (error_info, forward_listen, proxy_update) = decode::decode_operation_details(record);
    let formatted_error = error_info
        .as_ref()
        .map(|(msg, reason)| crate::errors::format_human_error(msg, reason.as_deref()));
    let ingress_update = decode_ingress::decode_ingress_operation(record);
    let vpn_profiles_update = crate::vpn_profiles::decode_vpn_profiles_operation(record);
    let vpn_discover_update = crate::vpn_discover::decode_vpn_discover_operation(record);
    let vpn_gateway_update = crate::vpn_gateway::decode_vpn_gateway_operation(record);
    let vpn_log_update = crate::vpn_profiles::decode_vpn_log_operation(record);
    let secrets_update = crate::secrets::decode_secrets_operation(record);
    let privileged_update = crate::updates::decode_operation_pending_privileged(record);
    let mutated = collect_operation_invalidated_views(OperationInvalidations {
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
        privileged_update: privileged_update.is_some(),
    });
    let op_id = record.id.clone();
    let capability = record.capability.clone().unwrap_or_default();
    let state = record.state.clone();
    let terminal = record.terminal;
    let cancel_requested = record.cancel_requested;
    // ast-grep-ignore: no-unconditional-ui-update -- operation record update mutates op state, settles spinners, and applies domain updates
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
            } else if capability == sw_names::INGRESS_LISTENERS_OBSERVE_V1 {
                s.lane_forms.attach_port.scanning = false;
            } else if capability.starts_with("vpn.") {
                s.pending_vpn_submit = None;
            }
            settle_vpn_operation(s, &capability, &state, formatted_error.as_deref());
            if !was_terminal
                && (state.eq_ignore_ascii_case("failed") || state.eq_ignore_ascii_case("faulted"))
                && let Some(err) = formatted_error
                && capability != sw_names::VPN_PROFILE_CONNECT_V1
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
        apply_vpn_log_update(s, vpn_log_update);
        apply_secrets_operation_update(s, secrets_update);
        apply_ingress_operation_update(s, ingress_update);
        s.updates
            .apply_operation_pending_privileged(privileged_update);
        if let Some(ref cache) = view_cache {
            cache.invalidate_views(&mutated);
        }
    });
}

/// Ends what the screen shows as in progress once the Operation behind it has settled. A connection
/// shows its failure on the VPN itself, where the person is looking.
pub(crate) fn settle_vpn_operation(
    s: &mut AppState,
    capability: &str,
    state: &str,
    error: Option<&str>,
) {
    let failed = state.eq_ignore_ascii_case("failed") || state.eq_ignore_ascii_case("faulted");
    if capability == sw_names::VPN_PROFILE_CONNECT_V1 {
        s.settle_vpn_connect(error.filter(|_| failed).map(str::to_owned));
    } else if capability == crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE {
        s.vpn_ui.sharing_pending = None;
    } else if capability == crate::vpn_profiles::CAP_VPN_PROFILE_LOG
        && failed
        && let Some((_, lines @ None)) = &mut s.vpn_ui.log
    {
        *lines = Some(Vec::new());
    }
}

pub(crate) fn apply_vpn_log_update(
    s: &mut AppState,
    update: Option<(String, Vec<crate::vpn_profiles::VpnLogLine>)>,
) {
    if let Some((id, lines)) = update
        && let Some((open, shown)) = &mut s.vpn_ui.log
        && *open == id
    {
        *shown = Some(lines);
    }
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

pub(super) fn merge_vpn_gateway_state(
    s: &mut AppState,
    gw: crate::vpn_gateway::VpnGatewaySplitDnsState,
) {
    let _ = merge_vpn_gateway_state_changed(s, gw);
}

pub(super) fn merge_vpn_gateway_state_changed(
    s: &mut AppState,
    mut gw: crate::vpn_gateway::VpnGatewaySplitDnsState,
) -> bool {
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
    let mut setup_changed = false;
    if identity_changed {
        setup_changed = prev_setup.verify_report.is_some();
        prev_setup.on_gateway_identity_changed();
    } else if report_ip_mismatch {
        setup_changed = prev_setup.verify_report.is_some();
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
    let changed = setup_changed || !s.vpn_gateway.projected_eq(&gw);
    s.vpn_gateway = gw;
    changed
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
    if let Some(witness) = update.witness_result {
        let label = crate::bindings::witness_status_label(&witness);
        if let Some(ref binding_id) = witness.binding_id {
            s.binding_witnesses.insert(binding_id.clone(), witness);
        }
        s.set_toast(format!("Check result: {label}"));
    }
    if let Some(listeners) = update.local_listeners {
        s.lane_forms.attach_port.discovered = listeners;
        s.lane_forms.attach_port.scanning = false;
        s.lane_forms.attach_port.scanned_once = true;
    }
}

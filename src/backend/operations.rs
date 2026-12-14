//! Operation record decoding and state projection into [`AppState`].

use rune::AppHandle;
use sw_client_core::OperationRecord;

use super::{decode, decode_ingress};
use crate::model::{ProxyStatusView, ResolvedPreview};
use crate::state::AppState;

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

pub(super) fn merge_vpn_gateway_state(
    s: &mut AppState,
    mut gw: crate::vpn_gateway::VpnGatewaySplitDnsState,
) {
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

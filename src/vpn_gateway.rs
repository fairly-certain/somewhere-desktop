//! Optional Tailscale Split-Tunnel Gateway state, Split-DNS drift audit findings,
//! and Context-scoped BP2 VPN pack summaries decoded from `sw://views/vpn` and Operations.

use rune::TextEdit;
use serde_json::Value;
use sw_client_core::OperationRecord;
#[cfg(test)]
use sw_client_core::ViewPage;

use crate::state::AppState;
use crate::vpn_gateway_setup::{
    CAP_SECRETS_STORE, CAP_VPN_GATEWAY_VERIFY, GatewayVerifyReportItem, VpnGatewaySetupState,
    decode_gateway_verify_result,
};

/// Canonical capability names re-exported from `sw-names`.
pub(crate) const CAP_VPN_GATEWAY_RECONCILE: &str = sw_names::VPN_GATEWAY_RECONCILE_V1;
pub(crate) const CAP_VPN_PACKS_OBSERVE: &str = sw_names::VPN_PACKS_OBSERVE_V1;

pub(crate) const GATEWAY_PLACEMENTS: &[(&str, &str)] = &[
    ("off", "Off"),
    ("local-linux", "Local Linux"),
    ("local-macos", "Local macOS"),
    ("remote", "Remote"),
];

/// One typed Split-DNS or route-isolation drift finding from `vpn.gateway.reconcile.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SplitDnsFindingItem {
    pub(crate) reason: String,
    pub(crate) domain: Option<String>,
    pub(crate) target: Option<String>,
    pub(crate) message: String,
}

/// Result of testing a Tailscale OAuth secret binding against the Tailscale API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GatewayOAuthTestItem {
    pub(crate) ok: bool,
    pub(crate) binding: String,
    pub(crate) message: String,
    pub(crate) split_dns_domains: Option<usize>,
}

/// Optional Tailscale Split-Tunnel Gateway status and drift audit state.
#[derive(Debug, Clone)]
pub(crate) struct VpnGatewaySplitDnsState {
    pub(crate) loaded: bool,
    pub(crate) placement: String,
    pub(crate) healthy: bool,
    pub(crate) active_gateway_ip: Option<String>,
    pub(crate) active_gateway_online: bool,
    pub(crate) stale_domains: Vec<String>,
    pub(crate) findings: Vec<SplitDnsFindingItem>,
    pub(crate) bridge_running: bool,
    pub(crate) bridge_tailnet_ip: Option<String>,
    pub(crate) bridge_auth_url: Option<String>,
    pub(crate) bridge_error: Option<String>,
    pub(crate) oauth_test: Option<GatewayOAuthTestItem>,
    pub(crate) target_ip_input: TextEdit,
    pub(crate) oauth_binding_input: TextEdit,
    pub(crate) show_advanced: bool,
    pub(crate) setup: VpnGatewaySetupState,
}

impl Default for VpnGatewaySplitDnsState {
    fn default() -> Self {
        Self {
            loaded: false,
            placement: "off".into(),
            healthy: true,
            active_gateway_ip: None,
            active_gateway_online: false,
            stale_domains: Vec::new(),
            findings: Vec::new(),
            bridge_running: false,
            bridge_tailnet_ip: None,
            bridge_auth_url: None,
            bridge_error: None,
            oauth_test: None,
            target_ip_input: TextEdit::default(),
            oauth_binding_input: TextEdit::default(),
            show_advanced: false,
            setup: VpnGatewaySetupState::default(),
        }
    }
}

impl VpnGatewaySplitDnsState {
    /// Returns true when the server-projected gateway fields match `other`.
    #[must_use]
    pub(crate) fn projected_eq(&self, other: &Self) -> bool {
        self.loaded == other.loaded
            && self.placement == other.placement
            && self.healthy == other.healthy
            && self.active_gateway_ip == other.active_gateway_ip
            && self.active_gateway_online == other.active_gateway_online
            && self.stale_domains == other.stale_domains
            && self.findings == other.findings
            && self.bridge_running == other.bridge_running
            && self.bridge_tailnet_ip == other.bridge_tailnet_ip
            && self.bridge_auth_url == other.bridge_auth_url
            && self.bridge_error == other.bridge_error
            && self.oauth_test == other.oauth_test
            && self.target_ip_input.text == other.target_ip_input.text
            && self.oauth_binding_input.text == other.oauth_binding_input.text
            && self.show_advanced == other.show_advanced
    }

    #[must_use]
    pub(crate) fn placement_label(&self) -> &str {
        GATEWAY_PLACEMENTS
            .iter()
            .find(|(slug, _)| *slug == self.placement)
            .map_or(self.placement.as_str(), |(_, label)| *label)
    }
}

/// One domain rule supplied by an enrolled Context-scoped BP2 VPN pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnPackRuleItem {
    pub(crate) domain: String,
    pub(crate) action: String,
    pub(crate) reason: Option<String>,
}

/// One profile template supplied by an enrolled Context-scoped BP2 VPN pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnPackProfileItem {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) driver: String,
    pub(crate) routing_mode: Option<String>,
    pub(crate) otp_binding: Option<String>,
    pub(crate) password_binding: Option<String>,
    pub(crate) domains: Vec<String>,
}

/// Non-secret status of one recommended secret binding declared by a BP2 VPN pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnPackBindingItem {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) purpose: String,
    pub(crate) configured: bool,
}

/// One enrolled BP2 VPN pack observed in the active Context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnPackItem {
    pub(crate) bundle: String,
    pub(crate) rules: Vec<VpnPackRuleItem>,
    pub(crate) profiles: Vec<VpnPackProfileItem>,
    pub(crate) recommended_bindings: Vec<VpnPackBindingItem>,
}

/// Decoded updates from completed `vpn.gateway.reconcile.v1` or `vpn.packs.observe.v1` Operations.
#[derive(Debug, Default)]
pub(crate) struct VpnGatewayOperationUpdate {
    pub(crate) gateway_split_dns: Option<VpnGatewaySplitDnsState>,
    pub(crate) packs: Option<Vec<VpnPackItem>>,
    pub(crate) verify_op_id: Option<String>,
    pub(crate) verify_report: Option<GatewayVerifyReportItem>,
    pub(crate) oauth_secret_stored: bool,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_vec_field(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn decode_findings(arr: Option<&Vec<Value>>) -> Vec<SplitDnsFindingItem> {
    arr.map(|list| {
        list.iter()
            .filter_map(|f| {
                Some(SplitDnsFindingItem {
                    reason: str_field(f, "reason")?,
                    domain: str_field(f, "domain"),
                    target: str_field(f, "target"),
                    message: str_field(f, "message").unwrap_or_default(),
                })
            })
            .collect()
    })
    .unwrap_or_default()
}

fn decode_oauth_test(v: Option<&Value>) -> Option<GatewayOAuthTestItem> {
    let obj = v?.as_object()?;
    Some(GatewayOAuthTestItem {
        ok: obj.get("ok").and_then(Value::as_bool).unwrap_or(false),
        binding: obj
            .get("binding")
            .and_then(Value::as_str)
            .unwrap_or("tailscale-dns-oauth")
            .to_owned(),
        message: obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        split_dns_domains: obj
            .get("split_dns_domains")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()),
    })
}

fn decode_gateway_row(obj: &Value) -> VpnGatewaySplitDnsState {
    let active_gateway_ip = str_field(obj, "active_gateway_ip");
    let bridge_tailnet_ip = str_field(obj, "bridge_tailnet_ip");
    let mut target_ip_input = TextEdit::default();
    if let Some(ip) = active_gateway_ip.as_ref().or(bridge_tailnet_ip.as_ref()) {
        target_ip_input.text = ip.clone();
    }
    VpnGatewaySplitDnsState {
        loaded: true,
        placement: str_field(obj, "placement").unwrap_or_else(|| "off".into()),
        healthy: obj.get("healthy").and_then(Value::as_bool).unwrap_or(true),
        active_gateway_ip,
        active_gateway_online: obj
            .get("active_gateway_online")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        stale_domains: str_vec_field(obj, "stale_domains"),
        findings: decode_findings(obj.get("findings").and_then(Value::as_array)),
        bridge_running: obj
            .get("bridge_running")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        bridge_tailnet_ip,
        bridge_auth_url: str_field(obj, "bridge_auth_url"),
        bridge_error: str_field(obj, "bridge_error"),
        oauth_test: decode_oauth_test(obj.get("oauth_test")),
        target_ip_input,
        oauth_binding_input: TextEdit::default(),
        show_advanced: false,
        setup: VpnGatewaySetupState::default(),
    }
}

fn decode_pack_object(obj: &Value) -> Option<VpnPackItem> {
    let bundle = str_field(obj, "bundle")?;
    let rules = obj
        .get("rules")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    Some(VpnPackRuleItem {
                        domain: str_field(r, "domain")?,
                        action: str_field(r, "action").unwrap_or_else(|| "proxy".into()),
                        reason: str_field(r, "reason"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let profiles = obj
        .get("profiles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let id = str_field(p, "id")?;
                    Some(VpnPackProfileItem {
                        label: str_field(p, "label").unwrap_or_else(|| id.clone()),
                        id,
                        driver: str_field(p, "driver").unwrap_or_else(|| "openvpn".into()),
                        routing_mode: str_field(p, "routing_mode"),
                        otp_binding: str_field(p, "otp_binding"),
                        password_binding: str_field(p, "password_binding"),
                        domains: str_vec_field(p, "domains"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let recommended_bindings = obj
        .get("recommended_bindings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    Some(VpnPackBindingItem {
                        name: str_field(b, "name")?,
                        kind: str_field(b, "kind").unwrap_or_else(|| "secret".into()),
                        purpose: str_field(b, "purpose").unwrap_or_default(),
                        configured: b
                            .get("configured")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(VpnPackItem {
        bundle,
        rules,
        profiles,
        recommended_bindings,
    })
}

/// Decodes the optional `kind: "gateway_split_dns"` row from a `vpn` View page.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_vpn_gateway_split_dns(page: &ViewPage) -> Option<VpnGatewaySplitDnsState> {
    let root: Value = serde_json::from_str(&page.body).ok()?;
    decode_vpn_gateway_split_dns_from_value(&root)
}

/// Decodes the optional `kind: "gateway_split_dns"` row from an already-parsed `vpn` JSON document.
#[must_use]
pub(crate) fn decode_vpn_gateway_split_dns_from_value(
    root: &Value,
) -> Option<VpnGatewaySplitDnsState> {
    let rows = root.get("rows")?.as_array()?;
    let row = rows.iter().find(|r| {
        r.get("current")
            .and_then(|c| str_field(c, "kind"))
            .as_deref()
            == Some("gateway_split_dns")
    })?;
    let obj = row.get("current")?.get("gateway_split_dns")?;
    Some(decode_gateway_row(obj))
}

/// Decodes all `kind: "vpn_pack:<bundle>"` rows from a `vpn` View page.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_vpn_packs(page: &ViewPage) -> Vec<VpnPackItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_vpn_packs_from_value(&root)
}

/// Decodes all `kind: "vpn_pack:<bundle>"` rows from an already-parsed `vpn` JSON document.
#[must_use]
pub(crate) fn decode_vpn_packs_from_value(root: &Value) -> Vec<VpnPackItem> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let cur = row.get("current")?;
            let is_pack = cur
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.starts_with("vpn_pack:"));
            if !is_pack {
                return None;
            }
            cur.get("vpn_pack").and_then(decode_pack_object)
        })
        .collect();
    out.sort_by(|a, b| a.bundle.cmp(&b.bundle));
    out
}

/// Decodes results from completed `vpn.gateway.reconcile.v1` or `vpn.packs.observe.v1` Operations.
#[must_use]
pub(crate) fn decode_vpn_gateway_operation(op: &OperationRecord) -> VpnGatewayOperationUpdate {
    let mut update = VpnGatewayOperationUpdate::default();
    let Some(cap) = op.capability.as_deref() else {
        return update;
    };
    let Ok(val) = serde_json::from_str::<Value>(&op.body) else {
        return update;
    };
    let Some(res) = val.get("result") else {
        return update;
    };
    match cap {
        CAP_VPN_GATEWAY_RECONCILE => {
            if let Some(audit) = res.get("audit") {
                let placement = str_field(res, "placement").unwrap_or_else(|| "off".into());
                let active_gateway_ip = str_field(audit, "active_gateway_ip");
                let bridge = res.get("bridge");
                let bridge_tailnet_ip = bridge.and_then(|b| str_field(b, "tailnet_ip"));
                let mut target_ip_input = TextEdit::default();
                if let Some(ip) = active_gateway_ip.as_ref().or(bridge_tailnet_ip.as_ref()) {
                    target_ip_input.text = ip.clone();
                }
                update.gateway_split_dns = Some(VpnGatewaySplitDnsState {
                    loaded: true,
                    placement,
                    healthy: audit
                        .get("healthy")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    active_gateway_ip,
                    active_gateway_online: audit
                        .get("active_gateway_online")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    stale_domains: str_vec_field(audit, "stale_domains"),
                    findings: decode_findings(audit.get("findings").and_then(Value::as_array)),
                    bridge_running: bridge
                        .and_then(|b| b.get("running"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    bridge_tailnet_ip,
                    bridge_auth_url: bridge.and_then(|b| str_field(b, "auth_url")),
                    bridge_error: bridge.and_then(|b| str_field(b, "last_error")),
                    oauth_test: decode_oauth_test(res.get("oauth_test")),
                    target_ip_input,
                    oauth_binding_input: TextEdit::default(),
                    show_advanced: false,
                    setup: VpnGatewaySetupState::default(),
                });
            }
        }
        CAP_VPN_GATEWAY_VERIFY => {
            update.verify_op_id = Some(op.id.clone());
            update.verify_report = decode_gateway_verify_result(res);
        }
        CAP_SECRETS_STORE => {
            update.oauth_secret_stored = true;
        }
        CAP_VPN_PACKS_OBSERVE => {
            if let Some(arr) = res.get("packs").and_then(Value::as_array) {
                let mut packs: Vec<_> = arr.iter().filter_map(decode_pack_object).collect();
                packs.sort_by(|a, b| a.bundle.cmp(&b.bundle));
                update.packs = Some(packs);
            }
        }
        _ => {}
    }
    update
}

impl AppState {
    fn collect_gateway_domains(&self) -> Vec<String> {
        let mut domains: Vec<String> = self.vpn_gateway.stale_domains.clone();
        for pack in &self.vpn_packs {
            for rule in &pack.rules {
                if rule.action.eq_ignore_ascii_case("proxy") {
                    domains.push(rule.domain.clone());
                }
            }
        }
        for prof in &self.vpn_profiles {
            domains.extend(prof.domains.iter().cloned());
        }
        domains.sort();
        domains.dedup();
        domains
    }

    pub(crate) fn submit_vpn_gateway_test_oauth(&mut self) {
        let mut payload = serde_json::json!({
            "dry_run": true,
            "test_oauth": true,
        });
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        self.submit_intent(
            CAP_VPN_GATEWAY_RECONCILE,
            payload.to_string(),
            "Test Tailscale OAuth & DNS",
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_gateway_audit(&mut self) {
        let domains = self.collect_gateway_domains();
        let payload = serde_json::json!({
            "dry_run": true,
            "domains": domains,
        });
        self.submit_intent(
            CAP_VPN_GATEWAY_RECONCILE,
            payload.to_string(),
            "Audit Tailscale Split DNS",
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_gateway_placement(&mut self, placement: &str) {
        if self.vpn_gateway.placement == placement {
            return;
        }
        let mut payload = serde_json::json!({
            "placement": placement,
        });
        let ip = self.vpn_gateway.target_ip_input.text.trim();
        if !ip.is_empty() && placement != "off" {
            payload["target_ip"] = Value::String(ip.to_owned());
        }
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        self.submit_intent(
            CAP_VPN_GATEWAY_RECONCILE,
            payload.to_string(),
            format!("Switch Split-Tunnel Gateway to {placement}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_gateway_reconcile(&mut self, clear: bool) {
        let domains = if clear && !self.vpn_gateway.stale_domains.is_empty() {
            self.vpn_gateway.stale_domains.clone()
        } else {
            self.collect_gateway_domains()
        };
        let mut payload = serde_json::json!({
            "placement": self.vpn_gateway.placement,
            "domains": domains,
            "clear": clear,
        });
        let ip = self.vpn_gateway.target_ip_input.text.trim();
        if !ip.is_empty() && !clear {
            payload["target_ip"] = Value::String(ip.to_owned());
        }
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        let summary = if clear {
            "Clear stale Tailscale Split DNS"
        } else {
            "Reconcile Tailscale Split DNS"
        };
        self.submit_intent(
            CAP_VPN_GATEWAY_RECONCILE,
            payload.to_string(),
            summary,
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_packs_observe(&mut self) {
        self.submit_intent(
            CAP_VPN_PACKS_OBSERVE,
            "{}".into(),
            "Refresh enrolled VPN packs",
            None,
            None,
        );
    }
}

/// Deterministic org-neutral Split-Tunnel Gateway fixture with a realistic drift finding.
#[must_use]
pub(crate) fn sample_vpn_gateway_split_dns() -> VpnGatewaySplitDnsState {
    let mut target_ip_input = TextEdit::default();
    target_ip_input.text = "100.64.0.42".into();
    let mut oauth_binding_input = TextEdit::default();
    oauth_binding_input.text = "tailscale-dns-oauth".into();
    VpnGatewaySplitDnsState {
        loaded: true,
        placement: "local-linux".into(),
        healthy: false,
        active_gateway_ip: Some("100.64.0.42".into()),
        active_gateway_online: true,
        stale_domains: vec!["corp.example".into()],
        findings: vec![SplitDnsFindingItem {
            reason: "SW_VPN_SPLIT_DNS_STALE".into(),
            domain: Some("corp.example".into()),
            target: Some("100.64.0.9".into()),
            message: "Split DNS for corp.example points to 100.64.0.9 (offline tailnet node old-gw) instead of active gateway 100.64.0.42".into(),
        }],
        target_ip_input,
        oauth_binding_input,
        show_advanced: false,
        ..VpnGatewaySplitDnsState::default()
    }
}

/// Deterministic org-neutral BP2 VPN pack fixture.
#[must_use]
pub(crate) fn sample_vpn_packs() -> Vec<VpnPackItem> {
    vec![VpnPackItem {
        bundle: "corp-workpack".into(),
        rules: vec![
            VpnPackRuleItem {
                domain: "corp.example".into(),
                action: "proxy".into(),
                reason: Some("Internal apps and Git".into()),
            },
            VpnPackRuleItem {
                domain: "www.corp.example".into(),
                action: "direct".into(),
                reason: Some("Public website".into()),
            },
        ],
        profiles: vec![VpnPackProfileItem {
            id: "work".into(),
            label: "Corp OpenVPN".into(),
            driver: "openvpn".into(),
            routing_mode: Some("split_gateway".into()),
            otp_binding: Some("work-vpn-otp".into()),
            password_binding: None,
            domains: vec!["corp.example".into()],
        }],
        recommended_bindings: vec![
            VpnPackBindingItem {
                name: "work-vpn-otp".into(),
                kind: "otp".into(),
                purpose: "Automatic OpenVPN 2FA code".into(),
                configured: true,
            },
            VpnPackBindingItem {
                name: "corp-vpn-password".into(),
                kind: "secret".into(),
                purpose: "Ephemeral VPN password (never saved to disk)".into(),
                configured: false,
            },
        ],
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_gateway_split_dns_and_vpn_pack_rows() {
        let page = ViewPage {
            name: "vpn".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "key": "gateway_split_dns",
                        "current": {
                            "kind": "gateway_split_dns",
                            "gateway_split_dns": {
                                "placement": "local-linux",
                                "healthy": false,
                                "active_gateway_ip": "100.64.0.42",
                                "active_gateway_online": true,
                                "stale_domains": ["corp.example"],
                                "findings": [
                                    {
                                        "reason": "SW_VPN_SPLIT_DNS_STALE",
                                        "domain": "corp.example",
                                        "target": "100.64.0.9",
                                        "message": "Split DNS stale"
                                    }
                                ]
                            }
                        }
                    },
                    {
                        "key": "vpn_pack:corp-workpack",
                        "current": {
                            "kind": "vpn_pack:corp-workpack",
                            "vpn_pack": {
                                "bundle": "corp-workpack",
                                "rules": [
                                    { "domain": "corp.example", "action": "proxy" }
                                ],
                                "recommended_bindings": [
                                    {
                                        "name": "work-vpn-otp",
                                        "kind": "otp",
                                        "purpose": "OpenVPN OTP",
                                        "configured": true
                                    }
                                ]
                            }
                        }
                    }
                ]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let gw = decode_vpn_gateway_split_dns(&page).expect("gateway_split_dns");
        assert_eq!(gw.placement, "local-linux");
        assert!(!gw.healthy);
        assert_eq!(gw.findings.len(), 1);
        assert_eq!(gw.findings[0].reason, "SW_VPN_SPLIT_DNS_STALE");

        let packs = decode_vpn_packs(&page);
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].bundle, "corp-workpack");
        assert!(packs[0].recommended_bindings[0].configured);
    }
}

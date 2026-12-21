//! Viscosity-style multi-VPN profile models, decoders, form state, and Intent dispatch.
//!
//! All `.ovpn` / WireGuard `.conf` files, passwords, and passphrases are sent once over
//! the local `swd` Unix socket to `vpn.profile.upsert.v1`, cleared immediately from UI
//! buffers, and never persisted to desktop prefs or echoed in Views.

use rune::TextEdit;
use serde_json::Value;
use sw_client_core::OperationRecord;
#[cfg(test)]
use sw_client_core::ViewPage;

use crate::state::AppState;

mod otp;
pub(crate) use otp::{OtpSource, VpnOtpGuide};

pub(crate) const VPN_DRIVERS: &[(&str, &str)] = &[
    ("openvpn", "OpenVPN"),
    ("wireguard", "WireGuard"),
    ("openconnect", "OpenConnect"),
    ("tailscale", "Tailscale"),
];

pub(crate) const VPN_MFA_MODES: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("none", "None"),
    ("otp_prompt", "Prompt OTP"),
    ("static_challenge", "2FA Challenge"),
];

pub(crate) const VPN_ROUTING_MODES: &[(&str, &str)] = &[
    ("split_gateway", "Split gateway"),
    ("proxy_only", "Proxy only"),
    ("full_tunnel", "Full tunnel"),
];

/// One named multi-VPN profile decoded from `sw://views/vpn` (`kind: "profile:<id>"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnProfileItem {
    pub(crate) id: String,
    pub(crate) driver: String,
    pub(crate) placement: String,
    pub(crate) default: bool,
    pub(crate) state: String,
    pub(crate) switched_off: bool,
    pub(crate) enabled: bool,
    pub(crate) remote: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) domains: Vec<String>,
    pub(crate) routes: Vec<String>,
    pub(crate) dns: Vec<String>,
    pub(crate) synthetic_prefix: Option<String>,
    pub(crate) socks_addr: Option<String>,
    pub(crate) http_addr: Option<String>,
    pub(crate) mfa_mode: String,
    pub(crate) routing_mode: String,
    pub(crate) otp_binding: Option<String>,
    pub(crate) password_binding: Option<String>,
    pub(crate) has_config_file: bool,
    pub(crate) has_credentials: bool,
    pub(crate) username: Option<String>,
    pub(crate) attempt_id: Option<String>,
    pub(crate) challenge_prompt: Option<String>,
    pub(crate) problem: Option<String>,
    pub(crate) local_routing_state: Option<String>,
    pub(crate) local_routing_problem: Option<String>,
}

impl VpnProfileItem {
    #[must_use]
    pub(crate) fn is_connected(&self) -> bool {
        self.state.eq_ignore_ascii_case("connected")
    }

    #[must_use]
    pub(crate) fn is_connecting(&self) -> bool {
        self.state.eq_ignore_ascii_case("connecting")
    }

    #[must_use]
    pub(crate) fn is_attaching(&self) -> bool {
        self.is_connected() && self.local_routing_state.as_deref() == Some("attaching")
    }

    #[must_use]
    pub(crate) fn is_captive_portal(&self) -> bool {
        self.is_connected() && self.local_routing_state.as_deref() == Some("captive_portal")
    }

    #[must_use]
    pub(crate) fn is_recovering(&self) -> bool {
        self.is_connected() && self.local_routing_state.as_deref() == Some("recovering")
    }

    #[must_use]
    pub(crate) fn needs_code(&self) -> bool {
        self.state.eq_ignore_ascii_case("needs_code")
    }

    #[must_use]
    pub(crate) fn is_split_gateway(&self) -> bool {
        matches!(
            self.routing_mode.as_str(),
            "split_gateway" | "split-gateway"
        )
    }

    #[must_use]
    pub(crate) fn has_empty_split_targets(&self) -> bool {
        self.is_split_gateway() && self.domains.is_empty() && self.routes.is_empty()
    }

    #[must_use]
    pub(crate) fn needs_attention(&self) -> bool {
        self.is_connected()
            && (matches!(
                self.local_routing_state.as_deref(),
                Some("degraded" | "inactive" | "captive_portal")
            ) || self.has_empty_split_targets())
    }

    #[must_use]
    pub(crate) fn attention_message(&self) -> Option<String> {
        if let Some(problem) = &self.local_routing_problem {
            return Some(problem.clone());
        }
        if self.is_connected() && self.local_routing_state.as_deref() == Some("captive_portal") {
            return Some("Wi-Fi captive portal detected. Sign in to Wi-Fi, then reconnect.".into());
        }
        if self.is_connected() && self.local_routing_state.as_deref() == Some("inactive") {
            return Some("Local split-DNS routing is inactive for this VPN.".into());
        }
        if self.is_connected() && self.has_empty_split_targets() {
            return Some(
                "Connected, but no work domains are configured to route through this VPN.".into(),
            );
        }
        None
    }

    #[must_use]
    pub(crate) fn uses_layer1_cidr_routing(&self) -> bool {
        matches!(self.driver.as_str(), "wireguard" | "openconnect" | "proxy")
            && !self.routes.is_empty()
    }

    #[must_use]
    pub(crate) fn reachability_note(&self) -> Option<&'static str> {
        if !self.is_connected() || self.needs_attention() {
            return None;
        }
        match self.local_routing_state.as_deref() {
            Some("ready") => {
                if !self.domains.is_empty() && self.uses_layer1_cidr_routing() {
                    Some("Local split-DNS and CIDR routing ready")
                } else if self.domains.is_empty() && self.uses_layer1_cidr_routing() {
                    Some("Local CIDR routing ready")
                } else {
                    Some("Local split-DNS routing ready")
                }
            }
            Some("proxy_only") => Some("Connected in proxy mode (local SOCKS5/HTTP proxy)"),
            Some("attaching") => {
                if self.domains.is_empty() && self.uses_layer1_cidr_routing() {
                    Some("Attaching local CIDR routing...")
                } else {
                    Some("Attaching local split-DNS routing...")
                }
            }
            Some("recovering") => Some("Reconnecting after network change…"),
            _ => None,
        }
    }

    #[must_use]
    pub(crate) fn driver_label(&self) -> &str {
        match self.driver.as_str() {
            "openvpn" => "OpenVPN",
            "wireguard" => "WireGuard",
            "openconnect" => "OpenConnect",
            "tailscale" => "Tailscale",
            "host-interface" => "Host interface",
            other => other,
        }
    }
    #[must_use]
    pub(crate) fn routing_mode_label(&self) -> &str {
        match self.routing_mode.as_str() {
            "proxy_only" | "proxy-only" => "Proxy only",
            "full_tunnel" | "full-tunnel" => "Full tunnel",
            _ => "Split gateway",
        }
    }
}

/// Interactive form state for importing or editing a VPN profile in Somewhere Desktop.
#[derive(Debug, Clone, Default)]
pub(crate) struct VpnProfileForm {
    pub(crate) open: bool,
    pub(crate) editing_id: Option<String>,
    pub(crate) driver_idx: usize,
    pub(crate) routing_mode_idx: usize,
    pub(crate) mfa_idx: usize,
    pub(crate) id_input: TextEdit,
    pub(crate) config_file_input: TextEdit,
    pub(crate) config_content_input: TextEdit,
    pub(crate) target_input: TextEdit,
    pub(crate) protocol_input: TextEdit,
    pub(crate) username_input: TextEdit,
    pub(crate) password_input: TextEdit,
    pub(crate) passphrase_input: TextEdit,
    pub(crate) otp_binding_input: TextEdit,
    pub(crate) otp_guide: Option<VpnOtpGuide>,
    pub(crate) otp_vault: TextEdit,
    pub(crate) otp_item: TextEdit,
    pub(crate) password_binding_input: TextEdit,
    pub(crate) had_otp_binding: bool,
    pub(crate) had_password_binding: bool,
    pub(crate) domains_input: TextEdit,
    pub(crate) routes_input: TextEdit,
    pub(crate) dns_input: TextEdit,
    pub(crate) make_default: bool,
    pub(crate) show_advanced: bool,
}

impl VpnProfileForm {
    pub(crate) fn clear_secrets(&mut self) {
        self.config_content_input = TextEdit::default();
        self.password_input = TextEdit::default();
        self.passphrase_input = TextEdit::default();
    }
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

fn decode_profile_object(prof: &Value) -> Option<VpnProfileItem> {
    let id = str_field(prof, "id")?;
    Some(VpnProfileItem {
        id,
        driver: str_field(prof, "driver").unwrap_or_else(|| "openvpn".into()),
        placement: str_field(prof, "placement").unwrap_or_else(|| "userspace".into()),
        default: prof
            .get("default")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        state: str_field(prof, "state").unwrap_or_else(|| "disconnected".into()),
        switched_off: prof
            .get("switched_off")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        enabled: prof.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        remote: str_field(prof, "remote"),
        protocol: str_field(prof, "protocol"),
        domains: str_vec_field(prof, "domains"),
        routes: str_vec_field(prof, "routes"),
        dns: str_vec_field(prof, "dns"),
        synthetic_prefix: str_field(prof, "synthetic_prefix"),
        socks_addr: str_field(prof, "socks_addr"),
        http_addr: str_field(prof, "http_addr"),
        mfa_mode: str_field(prof, "mfa_mode").unwrap_or_else(|| "auto".into()),
        routing_mode: str_field(prof, "routing_mode").unwrap_or_else(|| "split_gateway".into()),
        otp_binding: str_field(prof, "otp_binding"),
        password_binding: str_field(prof, "password_binding"),
        has_config_file: prof
            .get("has_config_file")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        has_credentials: prof
            .get("has_credentials")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        username: str_field(prof, "username"),
        attempt_id: str_field(prof, "attempt_id"),
        challenge_prompt: str_field(prof, "challenge_prompt"),
        problem: str_field(prof, "problem"),
        local_routing_state: str_field(prof, "local_routing_state"),
        local_routing_problem: str_field(prof, "local_routing_problem"),
    })
}

/// Decodes all `kind: "profile:<id>"` rows from a `vpn` View page.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_vpn_profiles(page: &ViewPage) -> Vec<VpnProfileItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_vpn_profiles_from_value(&root)
}

/// Decodes all `kind: "profile:<id>"` rows from an already-parsed `vpn` JSON document.
#[must_use]
pub(crate) fn decode_vpn_profiles_from_value(root: &Value) -> Vec<VpnProfileItem> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let is_profile = cur
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k.starts_with("profile:"));
        if !is_profile {
            continue;
        }
        if let Some(prof) = cur.get("profile").and_then(decode_profile_object) {
            out.push(prof);
        }
    }
    out.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Decodes updated profile lists from completed `vpn.profile.*` or `vpn.profiles.observe.v1` Operations.
#[must_use]
pub(crate) fn decode_vpn_profiles_operation(op: &OperationRecord) -> Option<Vec<VpnProfileItem>> {
    let cap = op.capability.as_deref()?;
    if !matches!(
        cap,
        sw_names::VPN_PROFILES_OBSERVE_V1
            | sw_names::VPN_PROFILE_UPSERT_V1
            | sw_names::VPN_PROFILE_DELETE_V1
            | sw_names::VPN_PROFILE_CONNECT_V1
            | sw_names::VPN_PROFILE_DISCONNECT_V1
            | sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1
    ) {
        return None;
    }
    let val: Value = serde_json::from_str(&op.body).ok()?;
    let arr = val.get("result")?.get("profiles")?.as_array()?;
    let mut out: Vec<VpnProfileItem> = arr.iter().filter_map(decode_profile_object).collect();
    out.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.id.cmp(&b.id)));
    Some(out)
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn driver_index(driver: &str) -> usize {
    VPN_DRIVERS
        .iter()
        .position(|(slug, _)| *slug == driver)
        .unwrap_or(0)
}

fn mfa_index(mfa: &str) -> usize {
    VPN_MFA_MODES
        .iter()
        .position(|(slug, _)| *slug == mfa)
        .unwrap_or(0)
}

fn routing_mode_index(mode: &str) -> usize {
    let norm = mode.trim().replace('-', "_");
    VPN_ROUTING_MODES
        .iter()
        .position(|(slug, _)| *slug == norm)
        .unwrap_or(0)
}

impl AppState {
    pub(crate) fn open_new_vpn_profile_form(&mut self) {
        self.vpn_profile_form = VpnProfileForm {
            open: true,
            make_default: self.vpn_profiles.is_empty(),
            ..VpnProfileForm::default()
        };
    }

    pub(crate) fn open_edit_vpn_profile_form(&mut self, prof: &VpnProfileItem) {
        let mut form = VpnProfileForm {
            open: true,
            editing_id: Some(prof.id.clone()),
            driver_idx: driver_index(&prof.driver),
            routing_mode_idx: routing_mode_index(&prof.routing_mode),
            mfa_idx: mfa_index(&prof.mfa_mode),
            had_otp_binding: prof.otp_binding.is_some(),
            had_password_binding: prof.password_binding.is_some(),
            make_default: prof.default,
            ..VpnProfileForm::default()
        };
        form.id_input.text = prof.id.clone();
        if let Some(remote) = &prof.remote {
            form.target_input.text = remote.clone();
        }
        if let Some(proto) = &prof.protocol {
            form.protocol_input.text = proto.clone();
        }
        if let Some(user) = &prof.username {
            form.username_input.text = user.clone();
        }
        if let Some(otp) = &prof.otp_binding {
            form.otp_binding_input.text = otp.clone();
        }
        if let Some(pw) = &prof.password_binding {
            form.password_binding_input.text = pw.clone();
        }
        form.domains_input.text = prof.domains.join(", ");
        form.routes_input.text = prof.routes.join(", ");
        form.dns_input.text = prof.dns.join(", ");
        self.vpn_profile_form = form;
    }

    pub(crate) fn close_vpn_profile_form(&mut self) {
        self.vpn_profile_form.clear_secrets();
        self.vpn_profile_form.open = false;
        self.vpn_profile_form.editing_id = None;
        self.clear_error();
    }

    pub(crate) fn submit_vpn_profile_upsert(&mut self, connect_after: bool) {
        if !self.vpn_otp_ready() {
            self.set_error("Verify the 1Password item or choose manual entry before saving.");
            return;
        }
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot save VPN profile.");
            return;
        }
        let id = self
            .vpn_profile_form
            .editing_id
            .clone()
            .unwrap_or_else(|| self.vpn_profile_form.id_input.text.trim().to_owned())
            .to_ascii_lowercase();
        if id.is_empty()
            || id.len() > 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || id.starts_with('-')
        {
            self.set_error("Profile name must use lowercase letters, digits, or hyphens (e.g. work, client-a).");
            return;
        }
        let driver = VPN_DRIVERS
            .get(self.vpn_profile_form.driver_idx)
            .map_or("openvpn", |(slug, _)| *slug);
        let routing_mode = VPN_ROUTING_MODES
            .get(self.vpn_profile_form.routing_mode_idx)
            .map_or("split_gateway", |(slug, _)| *slug);
        let mfa_mode = VPN_MFA_MODES
            .get(self.vpn_profile_form.mfa_idx)
            .map_or("auto", |(slug, _)| *slug);

        let mut payload = serde_json::json!({
            "id": id,
            "driver": driver,
            "routing_mode": routing_mode,
            "mfa_mode": mfa_mode,
            "domains": split_csv(&self.vpn_profile_form.domains_input.text),
            "routes": split_csv(&self.vpn_profile_form.routes_input.text),
            "dns": split_csv(&self.vpn_profile_form.dns_input.text),
            "enabled": true,
            "make_default": self.vpn_profile_form.make_default,
        });
        let otp_binding = self
            .vpn_profile_form
            .otp_guide
            .as_ref()
            .and_then(|guide| guide.binding.as_deref())
            .unwrap_or(self.vpn_profile_form.otp_binding_input.text.trim());
        if !otp_binding.is_empty() {
            payload["otp_binding"] = Value::String(otp_binding.to_owned());
        } else if self.vpn_profile_form.had_otp_binding {
            payload["clear_otp_binding"] = Value::Bool(true);
        }
        let pw_binding = self.vpn_profile_form.password_binding_input.text.trim();
        if !pw_binding.is_empty() {
            payload["password_binding"] = Value::String(pw_binding.to_owned());
        } else if self.vpn_profile_form.had_password_binding {
            payload["clear_password_binding"] = Value::Bool(true);
        }
        let set_opt = |map: &mut Value, key: &str, raw: &str| {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                map[key] = Value::String(trimmed.to_owned());
            }
        };
        set_opt(
            &mut payload,
            "config_file",
            &self.vpn_profile_form.config_file_input.text,
        );
        set_opt(
            &mut payload,
            "target",
            &self.vpn_profile_form.target_input.text,
        );
        set_opt(
            &mut payload,
            "protocol",
            &self.vpn_profile_form.protocol_input.text,
        );
        set_opt(
            &mut payload,
            "username",
            &self.vpn_profile_form.username_input.text,
        );
        if !self
            .vpn_profile_form
            .config_content_input
            .text
            .trim()
            .is_empty()
        {
            let ext = if driver == "openvpn" { "ovpn" } else { "conf" };
            if self.backend.is_some() {
                if let Some(staged) = crate::private_staging::stage_private_config(
                    &id,
                    ext,
                    &self.vpn_profile_form.config_content_input.text,
                ) {
                    payload["config_file"] = Value::String(staged);
                } else {
                    self.set_error(
                        "Failed to stage private VPN config securely on disk; refusing to persist raw config in intent store.",
                    );
                    return;
                }
            } else {
                payload["config_content"] =
                    Value::String(self.vpn_profile_form.config_content_input.text.clone());
            }
        }
        if !self.vpn_profile_form.password_input.text.is_empty() {
            payload["password"] = Value::String(self.vpn_profile_form.password_input.text.clone());
        }
        if !self.vpn_profile_form.passphrase_input.text.is_empty() {
            payload["passphrase"] =
                Value::String(self.vpn_profile_form.passphrase_input.text.clone());
        }

        // Clear secret buffers immediately before sending.
        self.vpn_profile_form.clear_secrets();
        self.vpn_profile_form.open = false;
        self.vpn_profile_form.editing_id = None;

        self.submit_intent(
            sw_names::VPN_PROFILE_UPSERT_V1,
            payload.to_string(),
            format!("Save VPN {id} ({driver})"),
            None,
            None,
        );
        if connect_after {
            self.submit_vpn_profile_connect(&id);
        }
    }

    pub(crate) fn submit_vpn_profile_connect(&mut self, id: &str) {
        let args = serde_json::json!({ "id": id }).to_string();
        self.submit_intent(
            sw_names::VPN_PROFILE_CONNECT_V1,
            args,
            format!("Connect VPN {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_profile_disconnect(&mut self, id: &str) {
        let args = serde_json::json!({ "id": id }).to_string();
        self.submit_intent(
            sw_names::VPN_PROFILE_DISCONNECT_V1,
            args,
            format!("Disconnect VPN {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_profile_switch_default(&mut self, id: &str) {
        let args = serde_json::json!({ "id": id }).to_string();
        self.submit_intent(
            sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1,
            args,
            format!("Set default VPN to {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_profile_delete(&mut self, id: &str) {
        let args = serde_json::json!({ "id": id }).to_string();
        self.submit_intent(
            sw_names::VPN_PROFILE_DELETE_V1,
            args,
            format!("Delete VPN {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_profiles_observe(&mut self) {
        self.submit_intent(
            sw_names::VPN_PROFILES_OBSERVE_V1,
            "{}".into(),
            "Refresh VPN profiles",
            None,
            None,
        );
        self.submit_vpn_packs_observe();
    }
}

/// Deterministic sample VPN profiles for headless desktop fixture scenes and UI tests.
#[must_use]
pub(crate) fn sample_vpn_profiles() -> Vec<VpnProfileItem> {
    vec![
        VpnProfileItem {
            id: "work".into(),
            driver: "openvpn".into(),
            placement: "userspace".into(),
            default: true,
            state: "connected".into(),
            switched_off: false,
            enabled: true,
            remote: Some("vpn.corp.example:1194".into()),
            protocol: Some("udp".into()),
            domains: vec!["corp.example".into()],
            routes: vec!["10.0.0.0/8".into()],
            dns: vec!["10.0.0.2".into()],
            synthetic_prefix: Some("198.18.0.0/16".into()),
            socks_addr: Some("127.0.0.1:1080".into()),
            http_addr: None,
            mfa_mode: "static_challenge".into(),
            routing_mode: "split_gateway".into(),
            otp_binding: Some("work-vpn-otp".into()),
            password_binding: None,
            has_config_file: true,
            has_credentials: true,
            username: Some("alice".into()),
            attempt_id: None,
            challenge_prompt: None,
            problem: None,
            local_routing_state: None,
            local_routing_problem: None,
        },
        VpnProfileItem {
            id: "client-b".into(),
            driver: "wireguard".into(),
            placement: "userspace".into(),
            default: false,
            state: "disconnected".into(),
            switched_off: false,
            enabled: true,
            remote: Some("wg.client-b.example:51820".into()),
            protocol: None,
            domains: vec!["client-b.internal".into()],
            routes: vec!["10.50.0.0/16".into()],
            dns: Vec::new(),
            synthetic_prefix: Some("198.19.0.0/16".into()),
            socks_addr: Some("127.0.0.1:1081".into()),
            http_addr: None,
            mfa_mode: "none".into(),
            routing_mode: "proxy_only".into(),
            otp_binding: None,
            password_binding: None,
            has_config_file: true,
            has_credentials: false,
            username: None,
            attempt_id: None,
            challenge_prompt: None,
            problem: None,
            local_routing_state: None,
            local_routing_problem: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_multi_vpn_profile_rows_sorted_default_first() {
        let page = ViewPage {
            name: "vpn".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "key": "placement",
                        "current": { "kind": "placement", "placement": { "mode": "none" } }
                    },
                    {
                        "key": "profile:client-b",
                        "current": {
                            "kind": "profile:client-b",
                            "profile": {
                                "id": "client-b",
                                "driver": "wireguard",
                                "placement": "userspace",
                                "default": false,
                                "state": "disconnected",
                                "domains": ["client-b.internal"],
                                "routes": ["10.50.0.0/16"],
                                "has_config_file": true
                            }
                        }
                    },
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
                                "remote": "vpn.corp.example:1194",
                                "mfa_mode": "static_challenge",
                                "domains": ["corp.example"],
                                "has_config_file": true,
                                "has_credentials": true,
                                "username": "alice"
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
        let profiles = decode_vpn_profiles(&page);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].id, "work");
        assert!(profiles[0].default);
        assert!(profiles[0].is_connected());
        assert_eq!(profiles[0].mfa_mode, "static_challenge");
        assert_eq!(profiles[1].id, "client-b");
        assert_eq!(profiles[1].driver, "wireguard");
        assert_eq!(profiles[0].local_routing_state, None);
        assert_eq!(profiles[0].local_routing_problem, None);
    }

    fn connected_work() -> VpnProfileItem {
        let mut p = sample_vpn_profiles().remove(0);
        p.state = "connected".into();
        p.routing_mode = "split_gateway".into();
        p.domains = vec!["corp.example".into()];
        p.routes = vec!["10.0.0.0/8".into()];
        p.local_routing_state = None;
        p.local_routing_problem = None;
        p
    }

    #[test]
    fn decodes_local_routing_fields_from_view_and_operation() {
        let page = ViewPage {
            name: "vpn".into(),
            body: serde_json::json!({
                "rows": [{
                    "key": "profile:work",
                    "current": {
                        "kind": "profile:work",
                        "profile": {
                            "id": "work",
                            "state": "connected",
                            "domains": ["corp.example"],
                            "local_routing_state": "degraded",
                            "local_routing_problem": "Local DNS listener failed to bind"
                        }
                    }
                }]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let from_view = decode_vpn_profiles(&page);
        assert_eq!(
            from_view[0].local_routing_state.as_deref(),
            Some("degraded")
        );
        assert_eq!(
            from_view[0].local_routing_problem.as_deref(),
            Some("Local DNS listener failed to bind")
        );

        let op = OperationRecord {
            id: "op_1".into(),
            capability: Some(sw_names::VPN_PROFILE_CONNECT_V1.into()),
            state: "succeeded".into(),
            terminal: true,
            cancel_requested: false,
            cursor: None,
            authority: None,
            epoch: None,
            body: serde_json::json!({
                "result": {
                    "profiles": [{
                        "id": "work",
                        "state": "connected",
                        "domains": ["corp.example"],
                        "local_routing_state": "ready"
                    }]
                }
            })
            .to_string(),
        };
        let from_op = decode_vpn_profiles_operation(&op).expect("profiles decoded");
        assert_eq!(from_op[0].local_routing_state.as_deref(), Some("ready"));
        assert_eq!(from_op[0].local_routing_problem, None);
    }

    #[test]
    fn health_helpers_cover_ready_degraded_empty_domains_proxy_and_legacy() {
        let mut ready = connected_work();
        ready.local_routing_state = Some("ready".into());
        assert!(!ready.needs_attention());
        assert_eq!(ready.attention_message(), None);
        // OpenVPN routes are kernel-managed, not Layer 1 CIDR routes.
        assert_eq!(
            ready.reachability_note(),
            Some("Local split-DNS routing ready")
        );

        let mut ready_wg_both = connected_work();
        ready_wg_both.driver = "wireguard".into();
        ready_wg_both.local_routing_state = Some("ready".into());
        assert_eq!(
            ready_wg_both.reachability_note(),
            Some("Local split-DNS and CIDR routing ready")
        );

        let mut ready_domains_only = connected_work();
        ready_domains_only.routes.clear();
        ready_domains_only.local_routing_state = Some("ready".into());
        assert_eq!(
            ready_domains_only.reachability_note(),
            Some("Local split-DNS routing ready")
        );

        let mut ready_routes_only = connected_work();
        ready_routes_only.driver = "wireguard".into();
        ready_routes_only.domains.clear();
        ready_routes_only.local_routing_state = Some("ready".into());
        assert_eq!(
            ready_routes_only.reachability_note(),
            Some("Local CIDR routing ready")
        );

        let mut degraded_routes_only = connected_work();
        degraded_routes_only.driver = "wireguard".into();
        degraded_routes_only.domains.clear();
        degraded_routes_only.local_routing_state = Some("degraded".into());
        degraded_routes_only.local_routing_problem = Some(
            "Configured route(s) 10.0.0.0/8 were rejected or conflict with another route.".into(),
        );
        assert!(degraded_routes_only.needs_attention());
        assert_eq!(degraded_routes_only.reachability_note(), None);
        assert_eq!(
            degraded_routes_only.attention_message().as_deref(),
            Some("Configured route(s) 10.0.0.0/8 were rejected or conflict with another route.")
        );

        let mut inactive = connected_work();
        inactive.local_routing_state = Some("inactive".into());
        assert!(inactive.needs_attention());
        assert_eq!(
            inactive.attention_message().as_deref(),
            Some("Local split-DNS routing is inactive for this VPN.")
        );
        assert_eq!(inactive.reachability_note(), None);

        let mut routes_only = connected_work();
        routes_only.domains.clear();
        assert!(!routes_only.needs_attention());
        assert_eq!(routes_only.attention_message(), None);

        let mut degraded = connected_work();
        degraded.local_routing_state = Some("degraded".into());
        degraded.local_routing_problem = Some("DNS probe timed out".into());
        assert!(degraded.needs_attention());
        assert_eq!(
            degraded.attention_message().as_deref(),
            Some("DNS probe timed out")
        );
        assert_eq!(degraded.reachability_note(), None);

        let mut empty_split = connected_work();
        empty_split.domains.clear();
        empty_split.routes.clear();
        assert!(empty_split.needs_attention());
        assert_eq!(
            empty_split.attention_message().as_deref(),
            Some("Connected, but no work domains are configured to route through this VPN.")
        );
        assert_eq!(empty_split.reachability_note(), None);

        empty_split.routing_mode = "split-gateway".into();
        assert!(empty_split.needs_attention());

        let mut proxy = connected_work();
        proxy.local_routing_state = Some("proxy_only".into());
        assert!(!proxy.needs_attention());
        assert_eq!(
            proxy.reachability_note(),
            Some("Connected in proxy mode (local SOCKS5/HTTP proxy)")
        );

        let mut attaching = connected_work();
        attaching.local_routing_state = Some("attaching".into());
        assert!(!attaching.needs_attention());
        assert_eq!(attaching.attention_message(), None);
        assert_eq!(
            attaching.reachability_note(),
            Some("Attaching local split-DNS routing...")
        );

        let mut attaching_routes_only = connected_work();
        attaching_routes_only.driver = "wireguard".into();
        attaching_routes_only.domains.clear();
        attaching_routes_only.local_routing_state = Some("attaching".into());
        assert_eq!(
            attaching_routes_only.reachability_note(),
            Some("Attaching local CIDR routing...")
        );

        let mut recovering = connected_work();
        recovering.local_routing_state = Some("recovering".into());
        assert!(recovering.is_recovering());
        assert!(!recovering.is_captive_portal());
        assert!(!recovering.needs_attention());
        assert_eq!(recovering.attention_message(), None);
        assert_eq!(
            recovering.reachability_note(),
            Some("Reconnecting after network change…")
        );

        let mut captive = connected_work();
        captive.local_routing_state = Some("captive_portal".into());
        assert!(captive.is_captive_portal());
        assert!(!captive.is_recovering());
        assert!(captive.needs_attention());
        assert_eq!(
            captive.attention_message().as_deref(),
            Some("Wi-Fi captive portal detected. Sign in to Wi-Fi, then reconnect.")
        );
        assert_eq!(captive.reachability_note(), None);

        captive.local_routing_problem = Some("Hotel Wi-Fi intercepted DNS".into());
        assert_eq!(
            captive.attention_message().as_deref(),
            Some("Hotel Wi-Fi intercepted DNS")
        );

        let legacy = connected_work();
        assert!(!legacy.needs_attention());
        assert_eq!(legacy.attention_message(), None);
        assert_eq!(legacy.reachability_note(), None);

        let mut disconnected_empty = empty_split;
        disconnected_empty.state = "disconnected".into();
        assert!(!disconnected_empty.needs_attention());
        assert_eq!(disconnected_empty.attention_message(), None);
    }

    #[test]
    fn simultaneous_connected_profiles_with_overlapping_routes_stay_healthy() {
        let mut alpha = connected_work();
        alpha.id = "alpha".into();
        alpha.driver = "wireguard".into();
        alpha.domains = vec!["alpha.internal".into()];
        alpha.routes = vec!["10.0.0.0/8".into()];
        alpha.local_routing_state = Some("ready".into());

        let mut beta = connected_work();
        beta.id = "beta".into();
        beta.default = false;
        beta.driver = "wireguard".into();
        beta.domains.clear();
        beta.routes = vec!["10.10.0.0/16".into()];
        beta.local_routing_state = Some("ready".into());

        for p in [&alpha, &beta] {
            assert!(p.is_connected());
            assert!(!p.needs_attention());
            assert_eq!(p.attention_message(), None);
        }
        assert_eq!(
            alpha.reachability_note(),
            Some("Local split-DNS and CIDR routing ready")
        );
        assert_eq!(beta.reachability_note(), Some("Local CIDR routing ready"));
    }
}

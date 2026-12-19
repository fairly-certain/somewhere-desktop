//! Decoders and AppState helpers for `vpn.profiles.discover.v1` (Viscosity, Tunnelblick,
//! OpenVPN Connect, OpenVPN, WireGuard, and Downloads discovery).

use serde_json::Value;
use sw_client_core::OperationRecord;

use crate::state::AppState;
use crate::vpn_profiles::{VPN_DRIVERS, VPN_MFA_MODES, VpnProfileForm};

/// One discovered VPN config returned by `vpn.profiles.discover.v1` (wire-safe metadata only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredVpnItem {
    pub(crate) source: String,
    pub(crate) display_name: String,
    pub(crate) suggested_id: String,
    pub(crate) driver: String,
    pub(crate) config_path: String,
    pub(crate) remote: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) mfa_mode: String,
    pub(crate) needs_auth: bool,
    pub(crate) has_external_files: bool,
    pub(crate) domains: Vec<String>,
    pub(crate) routes: Vec<String>,
    pub(crate) dns: Vec<String>,
    pub(crate) already_imported: bool,
}

impl DiscoveredVpnItem {
    #[must_use]
    pub(crate) fn source_label(&self) -> &str {
        match self.source.as_str() {
            "viscosity" => "Viscosity",
            "tunnelblick" => "Tunnelblick",
            "openvpn-connect" => "OpenVPN Connect",
            "openvpn" => "OpenVPN",
            "wireguard" => "WireGuard",
            "somewhere" => "Somewhere",
            "downloads" => "Downloads",
            other => other,
        }
    }

    #[must_use]
    pub(crate) fn driver_label(&self) -> &str {
        match self.driver.as_str() {
            "openvpn" => "OpenVPN",
            "wireguard" => "WireGuard",
            "openconnect" => "OpenConnect",
            "tailscale" => "Tailscale",
            other => other,
        }
    }
}

/// UI state for the inline "Scan existing VPNs" discovery panel.
#[derive(Debug, Clone, Default)]
pub(crate) struct VpnDiscoverState {
    pub(crate) open: bool,
    pub(crate) scanning: bool,
    pub(crate) items: Vec<DiscoveredVpnItem>,
    pub(crate) scanned_locations: Vec<String>,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn decode_item(v: &Value) -> Option<DiscoveredVpnItem> {
    Some(DiscoveredVpnItem {
        source: str_field(v, "source").unwrap_or_else(|| "openvpn".into()),
        display_name: str_field(v, "display_name")?,
        suggested_id: str_field(v, "suggested_id")?,
        driver: str_field(v, "driver").unwrap_or_else(|| "openvpn".into()),
        config_path: str_field(v, "config_path")?,
        remote: str_field(v, "remote"),
        protocol: str_field(v, "protocol"),
        mfa_mode: str_field(v, "mfa_mode").unwrap_or_else(|| "auto".into()),
        needs_auth: v
            .get("needs_auth")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        has_external_files: v
            .get("has_external_files")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        domains: str_vec(v, "domains"),
        routes: str_vec(v, "routes"),
        dns: str_vec(v, "dns"),
        already_imported: v
            .get("already_imported")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Decodes a completed `vpn.profiles.discover.v1` Operation's discovered list and scanned paths.
#[must_use]
pub(crate) fn decode_vpn_discover_operation(
    op: &OperationRecord,
) -> Option<(Vec<DiscoveredVpnItem>, Vec<String>)> {
    if op.capability.as_deref() != Some(sw_names::VPN_PROFILES_DISCOVER_V1) {
        return None;
    }
    let val: Value = serde_json::from_str(&op.body).ok()?;
    let result = val.get("result")?;
    let arr = result.get("discovered")?.as_array()?;
    let items: Vec<DiscoveredVpnItem> = arr.iter().filter_map(decode_item).collect();
    let scanned = str_vec(result, "scanned_locations");
    Some((items, scanned))
}

fn driver_idx(driver: &str) -> usize {
    VPN_DRIVERS
        .iter()
        .position(|(slug, _)| *slug == driver)
        .unwrap_or(0)
}

fn mfa_idx(mfa: &str) -> usize {
    VPN_MFA_MODES
        .iter()
        .position(|(slug, _)| *slug == mfa)
        .unwrap_or(0)
}

impl AppState {
    /// Scans Viscosity, Tunnelblick, OpenVPN Connect, OpenVPN, WireGuard, and Downloads via `swd`.
    pub(crate) fn submit_vpn_profiles_discover(&mut self) {
        self.vpn_discover.open = true;
        self.vpn_discover.scanning = true;
        self.submit_intent(
            sw_names::VPN_PROFILES_DISCOVER_V1,
            "{}".into(),
            "Scan existing VPN configs",
            None,
            None,
        );
    }

    /// Closes the inline discovered-VPNs panel.
    pub(crate) fn close_vpn_discover_panel(&mut self) {
        self.vpn_discover.open = false;
        self.vpn_discover.scanning = false;
        self.clear_error();
    }

    /// Imports one discovered VPN directly (if no credentials required and `edit_first == false`)
    /// or opens the pre-filled Import/Edit form so the user can enter username/password or tweak fields.
    pub(crate) fn import_discovered_vpn(&mut self, item: &DiscoveredVpnItem, edit_first: bool) {
        if edit_first || item.needs_auth {
            let mut form = VpnProfileForm {
                open: true,
                editing_id: None,
                driver_idx: driver_idx(&item.driver),
                mfa_idx: mfa_idx(&item.mfa_mode),
                make_default: self.vpn_profiles.is_empty(),
                ..VpnProfileForm::default()
            };
            form.id_input.text = item.suggested_id.clone();
            form.config_file_input.text = item.config_path.clone();
            if let Some(remote) = &item.remote {
                form.target_input.text = remote.clone();
            }
            if let Some(proto) = &item.protocol {
                form.protocol_input.text = proto.clone();
            }
            form.domains_input.text = item.domains.join(", ");
            form.routes_input.text = item.routes.join(", ");
            form.dns_input.text = item.dns.join(", ");
            self.vpn_profile_form = form;
            if item.needs_auth {
                self.set_toast(format!(
                    "Loaded {} — enter username/password if required, then click Save",
                    item.display_name
                ));
            }
            return;
        }

        let mut payload = serde_json::json!({
            "id": item.suggested_id,
            "driver": item.driver,
            "config_file": item.config_path,
            "mfa_mode": item.mfa_mode,
            "domains": item.domains,
            "routes": item.routes,
            "dns": item.dns,
            "enabled": true,
            "make_default": self.vpn_profiles.is_empty(),
        });
        if let Some(remote) = &item.remote {
            payload["target"] = Value::String(remote.clone());
        }
        if let Some(proto) = &item.protocol {
            payload["protocol"] = Value::String(proto.clone());
        }
        for row in &mut self.vpn_discover.items {
            if row.config_path == item.config_path {
                row.already_imported = true;
            }
        }
        self.submit_intent(
            sw_names::VPN_PROFILE_UPSERT_V1,
            payload.to_string(),
            format!("Import VPN {} ({})", item.suggested_id, item.source_label()),
            None,
            None,
        );
    }
}

/// Deterministic sample discovered VPN configs for headless fixture scenes.
#[must_use]
pub(crate) fn sample_discovered_vpns() -> Vec<DiscoveredVpnItem> {
    vec![
        DiscoveredVpnItem {
            source: "viscosity".into(),
            display_name: "Work Prod VPN".into(),
            suggested_id: "work-prod-vpn".into(),
            driver: "openvpn".into(),
            config_path: "~/Library/Application Support/Viscosity/OpenVPN/1/config.conf".into(),
            remote: Some("vpn.corp.example:1194".into()),
            protocol: Some("udp".into()),
            mfa_mode: "static_challenge".into(),
            needs_auth: true,
            has_external_files: true,
            domains: vec!["corp.example".into()],
            routes: Vec::new(),
            dns: vec!["10.0.0.2".into()],
            already_imported: false,
        },
        DiscoveredVpnItem {
            source: "wireguard".into(),
            display_name: "Home Lab WireGuard".into(),
            suggested_id: "home-lab-wg".into(),
            driver: "wireguard".into(),
            config_path: "~/.config/wireguard/home-lab.conf".into(),
            remote: Some("wg.home.example:51820".into()),
            protocol: None,
            mfa_mode: "none".into(),
            needs_auth: false,
            has_external_files: false,
            domains: Vec::new(),
            routes: vec!["10.6.0.0/24".into()],
            dns: vec!["10.6.0.1".into()],
            already_imported: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_discovered_viscosity_and_wireguard_operation() {
        let op = OperationRecord {
            id: "op_disc_1".into(),
            capability: Some(sw_names::VPN_PROFILES_DISCOVER_V1.into()),
            state: "succeeded".into(),
            terminal: true,
            cancel_requested: false,
            cursor: Some("dmn:1:1".into()),
            authority: Some("dmn".into()),
            epoch: Some(1),
            body: serde_json::json!({
                "result": {
                    "scanned_locations": ["/Users/m/Library/Application Support/Viscosity/OpenVPN"],
                    "discovered": [
                        {
                            "source": "viscosity",
                            "display_name": "Work Prod VPN",
                            "suggested_id": "work-prod-vpn",
                            "driver": "openvpn",
                            "config_path": "/Users/m/Library/Application Support/Viscosity/OpenVPN/1/config.conf",
                            "remote": "vpn.corp.example:1194",
                            "protocol": "udp",
                            "mfa_mode": "static_challenge",
                            "needs_auth": true,
                            "has_external_files": true,
                            "domains": ["corp.example"],
                            "routes": [],
                            "dns": ["10.0.0.2"],
                            "already_imported": false
                        }
                    ]
                }
            })
            .to_string(),
        };
        let (items, scanned) = decode_vpn_discover_operation(&op).expect("decode discover");
        assert_eq!(scanned.len(), 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_label(), "Viscosity");
        assert_eq!(items[0].suggested_id, "work-prod-vpn");
        assert!(items[0].has_external_files);
        assert!(items[0].needs_auth);
    }
}

//! Tolerant JSON decoders for Unified Ingress Views (`endpoints`, `shares`, `grants`,
//! `personas`, `peers`) and ingress Operation results.

use std::collections::BTreeMap;

use serde_json::Value;
use sw_client_core::OperationRecord;
#[cfg(test)]
use sw_client_core::ViewPage;

use crate::ingress::{
    IngressEndpointRow, IngressGrantRow, IngressPersonaBinding, IngressPersonaSpec,
    IngressRuntimeInfo, IngressShareRow, sanitize_dns_label,
};
use crate::model::PeerSummary;

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn bool_at(val: &Value, path: &[&str]) -> Option<bool> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_bool()
}

fn u64_at(val: &Value, path: &[&str]) -> Option<u64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_u64()
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Side-effect updates decoded from completed ingress Operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct IngressOperationUpdate {
    pub(crate) runtime_info: Option<IngressRuntimeInfo>,
    pub(crate) persona_catalog: Option<Vec<IngressPersonaSpec>>,
    pub(crate) shared_url: Option<String>,
    pub(crate) witness_result: Option<crate::bindings::ServiceWitnessView>,
    pub(crate) local_listeners: Option<Vec<crate::bindings::LocalListenerItem>>,
    pub(crate) bindings_changed: bool,
    pub(crate) machines_changed: bool,
}

/// Decodes the `endpoints` View into sorted `IngressEndpointRow` items.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_endpoints(page: &ViewPage) -> Vec<IngressEndpointRow> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_endpoints_from_value(&root)
}

/// Decodes the `endpoints` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_endpoints_from_value(root: &Value) -> Vec<IngressEndpointRow> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let machine = str_at(cur, &["machine"]).unwrap_or_default().to_owned();
        let service = str_at(cur, &["service"]).unwrap_or_default().to_owned();
        let Some(port) = u64_at(cur, &["port"]).and_then(|p| u16::try_from(p).ok()) else {
            continue;
        };
        if machine.is_empty() || service.is_empty() || port == 0 {
            continue;
        }
        let authority = str_at(cur, &["authority"])
            .or_else(|| str_at(row, &["owner"]))
            .unwrap_or("local")
            .to_owned();
        let key = str_at(cur, &["key"])
            .or_else(|| str_at(row, &["key"]))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{authority}/{machine}/{service}"));
        let provider_instance = str_at(cur, &["provider_instance"]).unwrap_or("").to_owned();
        let observed = bool_at(cur, &["observed"]).unwrap_or(false)
            || provider_instance.eq_ignore_ascii_case("_observed");
        let incarnation = str_at(cur, &["incarnation"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mux_port = u64_at(cur, &["mux_port"])
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p > 0);
        out.push(IngressEndpointRow {
            key,
            source: str_at(row, &["source"]).unwrap_or("local").to_owned(),
            authority,
            provider_instance,
            machine,
            machine_generation: str_at(cur, &["machine_generation"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            realm: str_at(cur, &["realm"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            service,
            port,
            protocol: str_at(cur, &["protocol"]).unwrap_or("http").to_owned(),
            host_rewrite: str_at(cur, &["host_rewrite"])
                .unwrap_or("preserve")
                .to_owned(),
            state: str_at(cur, &["state"]).unwrap_or("running").to_owned(),
            pinned_localhost: bool_at(cur, &["pinned_localhost"]).unwrap_or(false),
            exposure: str_at(cur, &["exposure"])
                .unwrap_or("local-only")
                .to_owned(),
            observed,
            incarnation,
            mux_port,
        });
    }
    out.sort_by(|a, b| {
        a.machine
            .cmp(&b.machine)
            .then_with(|| a.service.cmp(&b.service))
            .then_with(|| a.port.cmp(&b.port))
    });
    out
}

/// Decodes the `shares` View into active HTTPS shares sorted by expiry.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_shares(page: &ViewPage) -> Vec<IngressShareRow> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_shares_from_value(&root)
}

/// Decodes the `shares` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_shares_from_value(root: &Value) -> Vec<IngressShareRow> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let share_id = str_at(cur, &["share_id"]).unwrap_or_default().to_owned();
        let url = str_at(cur, &["url"]).unwrap_or_default().to_owned();
        if share_id.is_empty() || url.is_empty() {
            continue;
        }
        let authority = str_at(cur, &["authority"])
            .or_else(|| str_at(row, &["owner"]))
            .unwrap_or("local")
            .to_owned();
        out.push(IngressShareRow {
            key: str_at(cur, &["key"])
                .or_else(|| str_at(row, &["key"]))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{authority}/{share_id}")),
            share_id,
            authority,
            machine: str_at(cur, &["machine"]).unwrap_or_default().to_owned(),
            machine_generation: str_at(cur, &["machine_generation"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            service: str_at(cur, &["service"]).unwrap_or("web").to_owned(),
            port: u64_at(cur, &["port"])
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0),
            provider: str_at(cur, &["provider"])
                .unwrap_or("tailscale-serve")
                .to_owned(),
            scope: str_at(cur, &["scope"]).unwrap_or("tailnet").to_owned(),
            url,
            https_port: u64_at(cur, &["https_port"]).and_then(|p| u16::try_from(p).ok()),
            created_at: str_at(cur, &["created_at"]).unwrap_or("-").to_owned(),
            expires_at: str_at(cur, &["expires_at"]).unwrap_or("-").to_owned(),
            block_dev_paths: bool_at(cur, &["block_dev_paths"]).unwrap_or(true),
            stale: bool_at(cur, &["stale"]).unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.expires_at.cmp(&b.expires_at));
    out
}

/// Decodes the `grants` View into active scoped agent browser grants sorted by expiry.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_grants(page: &ViewPage) -> Vec<IngressGrantRow> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_grants_from_value(&root)
}

/// Decodes the `grants` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_grants_from_value(root: &Value) -> Vec<IngressGrantRow> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let grant_id = str_at(cur, &["grant_id"]).unwrap_or_default().to_owned();
        if grant_id.is_empty() {
            continue;
        }
        let authority = str_at(cur, &["authority"])
            .or_else(|| str_at(row, &["owner"]))
            .unwrap_or("local")
            .to_owned();
        out.push(IngressGrantRow {
            key: str_at(cur, &["key"])
                .or_else(|| str_at(row, &["key"]))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{authority}/{grant_id}")),
            grant_id,
            authority,
            machine: str_at(cur, &["machine"]).unwrap_or_default().to_owned(),
            machine_generation: str_at(cur, &["machine_generation"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            service: str_at(cur, &["service"]).unwrap_or("web").to_owned(),
            port: u64_at(cur, &["port"])
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0),
            agent_principal: str_at(cur, &["agent_principal"])
                .unwrap_or("agent")
                .to_owned(),
            methods: string_vec(cur.get("methods")),
            path_prefixes: string_vec(cur.get("path_prefixes")),
            persona: str_at(cur, &["persona"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            token_sha256: str_at(cur, &["token_sha256"]).unwrap_or("").to_owned(),
            created_at: str_at(cur, &["created_at"]).unwrap_or("-").to_owned(),
            expires_at: str_at(cur, &["expires_at"]).unwrap_or("-").to_owned(),
            stale: bool_at(cur, &["stale"]).unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.expires_at.cmp(&b.expires_at));
    out
}

/// Decodes the `personas` View into active machine dev SSO persona bindings.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_personas(page: &ViewPage) -> Vec<IngressPersonaBinding> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_personas_from_value(&root)
}

/// Decodes the `personas` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_personas_from_value(root: &Value) -> Vec<IngressPersonaBinding> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let machine = str_at(cur, &["machine"]).unwrap_or_default().to_owned();
        let persona = str_at(cur, &["persona"]).unwrap_or_default().to_owned();
        if machine.is_empty() || persona.is_empty() {
            continue;
        }
        let authority = str_at(cur, &["authority"])
            .or_else(|| str_at(row, &["owner"]))
            .unwrap_or("local")
            .to_owned();
        out.push(IngressPersonaBinding {
            key: str_at(cur, &["key"])
                .or_else(|| str_at(row, &["key"]))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{authority}/{machine}")),
            authority,
            machine,
            machine_generation: str_at(cur, &["machine_generation"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            persona,
            sub: str_at(cur, &["sub"]).unwrap_or("-").to_owned(),
            email: str_at(cur, &["email"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            roles: string_vec(cur.get("roles")),
            acting_principal: str_at(cur, &["acting_principal"]).unwrap_or("-").to_owned(),
            created_at: str_at(cur, &["created_at"]).unwrap_or("-").to_owned(),
            expires_at: str_at(cur, &["expires_at"]).unwrap_or("-").to_owned(),
            stale: bool_at(cur, &["stale"]).unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.machine.cmp(&b.machine));
    out
}

/// Decodes the `peers` View into structured `PeerSummary` rows (daemon ULID -> friendly
/// `display_name` / short host label, `self`, and `reachable`), skipping revoked/quarantined peers.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_peers(page: &ViewPage) -> Vec<PeerSummary> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_peers_from_value(&root)
}

/// Decodes the `peers` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_peers_from_value(root: &Value) -> Vec<PeerSummary> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows {
        let cur = row.get("current").unwrap_or(row);
        let peer = cur.get("peer").filter(|v| v.is_object()).unwrap_or(cur);
        if peer.get("quarantined").is_some_and(|v| !v.is_null())
            || peer.get("revoked_at").is_some_and(|v| !v.is_null())
            || str_at(peer, &["state"]).is_some_and(|s| s.eq_ignore_ascii_case("revoked"))
        {
            continue;
        }
        let daemon = str_at(peer, &["daemon"])
            .or_else(|| str_at(cur, &["key"]))
            .or_else(|| str_at(row, &["key"]))
            .unwrap_or("")
            .trim()
            .to_owned();
        if daemon.is_empty() {
            continue;
        }
        let display = str_at(peer, &["display_name"]).unwrap_or("").trim();
        let address_short = str_at(peer, &["address"])
            .unwrap_or("")
            .trim()
            .split('.')
            .next()
            .unwrap_or("");
        let node_short = str_at(peer, &["node"])
            .unwrap_or("")
            .trim()
            .split('.')
            .next()
            .unwrap_or("");
        let display_name = [display, address_short, node_short, daemon.as_str()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(&daemon)
            .to_owned();
        let is_self = bool_at(peer, &["self"]).unwrap_or(false);
        let freshness = str_at(row, &["owner_freshness"])
            .or_else(|| str_at(row, &["freshness"]))
            .unwrap_or("current");
        let reachable = is_self
            || (bool_at(row, &["reachable"])
                .or_else(|| bool_at(peer, &["reachable"]))
                .unwrap_or(true)
                && !freshness.eq_ignore_ascii_case("unavailable")
                && !freshness.eq_ignore_ascii_case("unreachable"));
        out.push(PeerSummary {
            daemon,
            display_name,
            is_self,
            reachable,
        });
    }
    out
}

/// Maps peer daemon ULIDs to friendly display names from `decode_peers`.
#[must_use]
pub(crate) fn peer_names_map(peers: &[PeerSummary]) -> BTreeMap<String, String> {
    peers
        .iter()
        .map(|p| (p.daemon.clone(), p.display_name.clone()))
        .collect()
}

/// Maps peer daemon ULIDs to reachability from `decode_peers`.
#[must_use]
pub(crate) fn peer_reachable_map(peers: &[PeerSummary]) -> BTreeMap<String, bool> {
    peers
        .iter()
        .map(|p| (p.daemon.clone(), p.reachable))
        .collect()
}

/// Decodes the `peers` View into an authority/node-alias -> normalized DNS label lookup table
/// for Phase 2 cross-peer `<machine>.<peer>.sw.localhost` projection.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_peer_labels(page: &ViewPage) -> BTreeMap<String, String> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return BTreeMap::new();
    };
    decode_peer_labels_from_value(&root)
}

/// Decodes peer DNS labels from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_peer_labels_from_value(root: &Value) -> BTreeMap<String, String> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for row in rows {
        let cur = row.get("current").unwrap_or(row);
        let peer = cur.get("peer").filter(|v| v.is_object()).unwrap_or(cur);
        let state = str_at(peer, &["state"]).unwrap_or("");
        if state.eq_ignore_ascii_case("revoked") {
            continue;
        }
        let daemon_id = str_at(peer, &["daemon"])
            .or_else(|| str_at(cur, &["key"]))
            .unwrap_or("");
        let node = str_at(peer, &["node"]).unwrap_or("");
        let address = str_at(peer, &["address"]).unwrap_or("");
        let display = str_at(peer, &["display_name"]).unwrap_or("");
        let address_short = address.trim().split('.').next().unwrap_or("");
        let node_short = node.trim().split('.').next().unwrap_or("");
        let label = [display, address_short, node_short, daemon_id]
            .into_iter()
            .map(sanitize_dns_label)
            .find(|s| !s.is_empty());
        let Some(label) = label else {
            continue;
        };
        for alias in [
            daemon_id,
            address,
            address_short,
            node,
            node_short,
            display,
            label.as_str(),
        ] {
            let key = alias.trim().to_ascii_lowercase();
            if !key.is_empty() {
                out.insert(key, label.clone());
            }
        }
    }
    out
}

/// Extracts ingress runtime status, dev persona catalog, or newly created share URL from an Operation.
#[must_use]
pub(crate) fn decode_ingress_operation(op: &OperationRecord) -> IngressOperationUpdate {
    let Ok(val) = serde_json::from_str::<Value>(&op.body) else {
        return IngressOperationUpdate::default();
    };
    let Some(res) = val.get("result").filter(|r| r.is_object()) else {
        return IngressOperationUpdate::default();
    };
    let mut update = IngressOperationUpdate::default();
    match op.capability.as_deref() {
        Some(sw_names::INGRESS_OBSERVE_V1) => {
            let conflicts = res
                .get("conflicts")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let bound_ports = res
                .get("ports")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_u64)
                        .filter_map(|p| u16::try_from(p).ok())
                        .collect()
                })
                .unwrap_or_default();
            update.runtime_info = Some(IngressRuntimeInfo {
                observed: true,
                serving: bool_at(res, &["serving"]).unwrap_or(false),
                bound_ports,
                mux_port: u64_at(res, &["mux_port"]).and_then(|p| u16::try_from(p).ok()),
                mux_conflict: str_at(res, &["mux_conflict"])
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                conflict_count: conflicts,
            });
        }
        Some(sw_names::INGRESS_PERSONAS_OBSERVE_V1) => {
            if let Some(arr) = res.get("catalog").and_then(Value::as_array) {
                let mut specs = Vec::with_capacity(arr.len());
                for item in arr {
                    let name = str_at(item, &["name"]).unwrap_or_default().to_owned();
                    if name.is_empty() {
                        continue;
                    }
                    specs.push(IngressPersonaSpec {
                        name,
                        sub: str_at(item, &["sub"]).unwrap_or("-").to_owned(),
                        email: str_at(item, &["email"])
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        display_name: str_at(item, &["display_name"])
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        roles: string_vec(item.get("roles")),
                        agent_allowed: bool_at(item, &["agent_allowed"]).unwrap_or(true),
                    });
                }
                specs.sort_by(|a, b| a.name.cmp(&b.name));
                update.persona_catalog = Some(specs);
            }
        }
        Some(sw_names::INGRESS_SHARE_V1 | sw_names::INGRESS_FORK_SHARE_V1) => {
            update.shared_url = str_at(res, &["share", "url"])
                .or_else(|| str_at(res, &["url"]))
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        Some(sw_names::INGRESS_WITNESS_V1) => {
            update.witness_result = super::decode_bindings::decode_witness_result(res);
        }
        Some(sw_names::INGRESS_LISTENERS_OBSERVE_V1) => {
            update.local_listeners =
                Some(super::decode_bindings::decode_local_listeners_result(res));
        }
        Some(
            sw_names::INGRESS_BIND_V1
            | sw_names::INGRESS_REBIND_V1
            | sw_names::INGRESS_UNBIND_V1
            | sw_names::INGRESS_BINDINGS_OBSERVE_V1,
        ) => {
            update.bindings_changed = true;
        }
        Some(
            sw_names::MACHINE_ENROLL_V1
            | sw_names::MACHINE_DETACH_V1
            | sw_names::INGRESS_ATTACH_V1
            | sw_names::INGRESS_DETACH_V1,
        ) => {
            update.machines_changed = true;
        }
        _ => {}
    }
    update
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, body: Value) -> ViewPage {
        ViewPage {
            name: name.into(),
            body: body.to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        }
    }

    #[test]
    fn decodes_endpoints_shares_grants_personas_and_peers_views() {
        let ep_page = page(
            "endpoints",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/int-9709/frontend",
                    "source": "local",
                    "owner": "dmn_1",
                    "current": {
                        "key": "dmn_1/int-9709/frontend",
                        "authority": "dmn_1",
                        "provider_instance": "local",
                        "machine": "int-9709",
                        "machine_generation": "gen_1",
                        "service": "frontend",
                        "port": 30000,
                        "protocol": "http",
                        "state": "running",
                        "pinned_localhost": true,
                        "exposure": "local-only"
                    }
                }]
            }),
        );
        let endpoints = decode_endpoints(&ep_page);
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0].service, "frontend");
        assert_eq!(endpoints[0].provider_instance, "local");
        assert!(endpoints[0].pinned_localhost);

        // Missing provider_instance must default to "" (never fabricate "local").
        let missing_inst_page = page(
            "endpoints",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/app/web",
                    "source": "ingress",
                    "owner": "dmn_1",
                    "current": {
                        "authority": "dmn_1",
                        "machine": "app",
                        "service": "web",
                        "port": 3000
                    }
                }]
            }),
        );
        let decoded_missing = decode_endpoints(&missing_inst_page);
        assert_eq!(decoded_missing.len(), 1);
        assert_eq!(decoded_missing[0].provider_instance, "");

        let shares_page = page(
            "shares",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/shr_01",
                    "current": {
                        "share_id": "shr_01",
                        "authority": "dmn_1",
                        "machine": "int-9709",
                        "service": "frontend",
                        "port": 30000,
                        "provider": "tailscale-serve",
                        "scope": "tailnet",
                        "url": "https://actuallymaybe-linux.taile1200.ts.net:8444/",
                        "https_port": 8444,
                        "created_at": "2026-12-02T16:00:00Z",
                        "expires_at": "2026-12-02T17:00:00Z",
                        "block_dev_paths": true
                    }
                }]
            }),
        );
        let shares = decode_shares(&shares_page);
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].share_id, "shr_01");
        assert_eq!(shares[0].scope, "tailnet");

        let grants_page = page(
            "grants",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/grt_01",
                    "current": {
                        "grant_id": "grt_01",
                        "authority": "dmn_1",
                        "machine": "int-9709",
                        "service": "frontend",
                        "port": 30000,
                        "agent_principal": "agent:claude/session-1",
                        "methods": ["GET", "HEAD"],
                        "path_prefixes": ["/"],
                        "persona": "readonly",
                        "token_sha256": "sha256:abc",
                        "created_at": "2026-12-02T16:00:00Z",
                        "expires_at": "2026-12-02T16:15:00Z"
                    }
                }]
            }),
        );
        let grants = decode_grants(&grants_page);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].persona.as_deref(), Some("readonly"));

        let personas_page = page(
            "personas",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/int-9709",
                    "current": {
                        "authority": "dmn_1",
                        "machine": "int-9709",
                        "persona": "admin",
                        "sub": "dev-admin-1",
                        "email": "admin@dev.local",
                        "roles": ["admin", "staff"],
                        "acting_principal": "micheal@host",
                        "created_at": "2026-12-02T16:00:00Z",
                        "expires_at": "2026-12-02T20:00:00Z"
                    }
                }]
            }),
        );
        let personas = decode_personas(&personas_page);
        assert_eq!(personas.len(), 1);
        assert_eq!(personas[0].persona, "admin");
        assert_eq!(personas[0].roles, vec!["admin", "staff"]);

        let peers_page = page(
            "peers",
            serde_json::json!({
                "rows": [
                    {
                        "reachable": true,
                        "current": {
                            "daemon": "dmn_linux",
                            "node": "actuallymaybe-linux.taile1200.ts.net",
                            "display_name": "Linux Dev",
                            "self": true,
                            "state": "enrolled"
                        }
                    },
                    {
                        "reachable": false,
                        "owner_freshness": "unavailable",
                        "current": {
                            "key": "dmn_mac",
                            "peer": {
                                "daemon": "dmn_mac",
                                "node": "n_1234",
                                "address": "michels-macbook-pro.taile1200.ts.net",
                                "display_name": "michels-macbook-pro"
                            }
                        }
                    }
                ]
            }),
        );
        let labels = decode_peer_labels(&peers_page);
        assert_eq!(
            labels.get("dmn_linux").map(String::as_str),
            Some("linux-dev")
        );
        let peers = decode_peers(&peers_page);
        assert_eq!(peers.len(), 2);
        assert!(peers[0].is_self);
        assert!(peers[0].reachable);
        assert_eq!(peers[1].display_name, "michels-macbook-pro");
        assert!(!peers[1].reachable);
        let names = peer_names_map(&peers);
        assert_eq!(
            names.get("dmn_mac").map(String::as_str),
            Some("michels-macbook-pro")
        );
    }

    #[test]
    fn decodes_observed_incarnation_and_mux_port_on_endpoints() {
        let ep_page = page(
            "endpoints",
            serde_json::json!({
                "rows": [{
                    "key": "dmn_1/fe-9758/web",
                    "source": "ingress",
                    "owner": "dmn_1",
                    "current": {
                        "authority": "dmn_1",
                        "provider_instance": "_observed",
                        "machine": "fe-9758",
                        "service": "web",
                        "port": 5173,
                        "mux_port": 7480,
                        "incarnation": " boot:pid:12:34 "
                    }
                }]
            }),
        );
        let endpoints = decode_endpoints(&ep_page);
        assert_eq!(endpoints.len(), 1);
        assert!(endpoints[0].observed);
        assert_eq!(endpoints[0].incarnation.as_deref(), Some("boot:pid:12:34"));
        assert_eq!(endpoints[0].mux_port, Some(7480));
    }
}

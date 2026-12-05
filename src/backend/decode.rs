//! Tolerant JSON decoders for `forge-client-core` Views, Operations, and raw-output frames.
//!
//! Decoders read contract fields defensively so forward-compatible fields added by newer
//! daemon builds never break decoding and unknown interaction kinds stay safely read-only.

use std::collections::BTreeMap;

use serde_json::Value;
use sw_client_core::{OperationRecord, ViewPage};

use crate::model::{
    DaemonInfoView, DecisionInteraction, DecisionItem, InteractionKindView, LogLine,
    MachineCoverageWarning, MachineEndpointInfo, MachineInfo, ProviderItem, ReadinessFix,
    ReadinessStep, VpnRule, VpnRuleKind, VpnView,
};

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

fn i64_at(val: &Value, path: &[&str]) -> Option<i64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_i64()
}

/// Decodes a `daemon` View page.
#[must_use]
pub(crate) fn decode_daemon(page: &ViewPage) -> Option<DaemonInfoView> {
    let root: Value = serde_json::from_str(&page.body).ok()?;
    let row = root.get("rows")?.as_array()?.first()?;
    let current = row.get("current")?;
    Some(DaemonInfoView {
        id: str_at(current, &["daemon"]).unwrap_or("unknown").to_owned(),
        build: str_at(current, &["build"]).unwrap_or("unknown").to_owned(),
        epoch: i64_at(current, &["epoch"]).unwrap_or(0),
        api_min: u64_at(current, &["api", "min"])
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(8),
        api_max: u64_at(current, &["api", "max"])
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(8),
        cached: page.cached,
        age_ms: page.age_ms,
    })
}

/// Decodes a `machines` View page into sorted `MachineInfo` rows.
#[must_use]
pub(crate) fn decode_machines(page: &ViewPage) -> Vec<MachineInfo> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(current) = row.get("current") else {
            continue;
        };
        let machine = str_at(current, &["machine"])
            .or_else(|| str_at(row, &["key"]))
            .unwrap_or_default()
            .to_owned();
        if machine.is_empty() {
            continue;
        }
        let fleet_name = str_at(current, &["fleet", "name"]);
        let name = fleet_name.map(str::to_owned).unwrap_or_else(|| {
            machine
                .split('/')
                .next_back()
                .unwrap_or(&machine)
                .to_owned()
        });
        let provider = str_at(current, &["fleet", "provider"])
            .or_else(|| machine.split('/').next())
            .unwrap_or("unknown")
            .to_owned();
        let observed = str_at(current, &["observed"])
            .or_else(|| str_at(current, &["fleet", "state"]))
            .unwrap_or("unknown")
            .to_owned();

        out.push(MachineInfo {
            key: str_at(row, &["key"]).unwrap_or(&machine).to_owned(),
            source: str_at(row, &["source"]).unwrap_or("local").to_owned(),
            machine,
            name,
            provider,
            provider_instance: str_at(current, &["provider_instance"])
                .unwrap_or("local")
                .to_owned(),
            host: str_at(current, &["host"]).unwrap_or("local").to_owned(),
            platform: str_at(current, &["platform"]).unwrap_or("-").to_owned(),
            observed,
            owner: str_at(row, &["owner"]).unwrap_or("local").to_owned(),
            owner_freshness: str_at(row, &["owner_freshness"])
                .or_else(|| str_at(row, &["freshness"]))
                .unwrap_or("unknown")
                .to_owned(),
            reachable: bool_at(row, &["reachable"]).unwrap_or(true),
            last_seen: str_at(row, &["last_seen"])
                .or_else(|| str_at(row, &["observed_at"]))
                .unwrap_or("-")
                .to_owned(),
            generation: u64_at(current, &["resource", "generation"]).unwrap_or(0),
            can_wake: bool_at(current, &["can_wake"]).unwrap_or(false),
            can_sleep: bool_at(current, &["can_sleep"]).unwrap_or(false),
            ticket: str_at(current, &["fleet", "ticket"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            frontend_url: str_at(current, &["fleet", "frontend_url"])
                .or_else(|| str_at(current, &["frontend_url"]))
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            mis_url: str_at(current, &["fleet", "mis_url"])
                .or_else(|| str_at(current, &["mis_url"]))
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            endpoints: current
                .get("endpoints")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|ep| {
                            let url = str_at(ep, &["url"])?.to_owned();
                            if url.is_empty() {
                                return None;
                            }
                            let port = u64_at(ep, &["port"])
                                .and_then(|p| u16::try_from(p).ok())
                                .unwrap_or(443);
                            Some(MachineEndpointInfo {
                                label: str_at(ep, &["label"]).unwrap_or("preview").to_owned(),
                                port,
                                url,
                                access: str_at(ep, &["access"]).unwrap_or("direct").to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            preview_capable: bool_at(current, &["preview_capable"]).unwrap_or(false),
        });
    }
    out.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.machine.cmp(&b.machine))
            .then_with(|| a.owner.cmp(&b.owner))
    });
    out
}

/// Decodes stale or unavailable `coverage[]` warnings from a `machines` View page.
#[must_use]
pub(crate) fn decode_machines_coverage(page: &ViewPage) -> Vec<MachineCoverageWarning> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(entries) = root.get("coverage").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for entry in entries {
        let source = str_at(entry, &["source"]).unwrap_or_default();
        if source.is_empty() {
            continue;
        }
        let status = str_at(entry, &["status"]).unwrap_or("unknown");
        let freshness = str_at(entry, &["freshness"]).unwrap_or("unknown");
        if status.eq_ignore_ascii_case("checked") && freshness.eq_ignore_ascii_case("current") {
            continue;
        }
        let detail = str_at(entry, &["detail"])
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("source is {status} ({freshness})"));
        warnings.push(MachineCoverageWarning {
            source: source.to_owned(),
            status: status.to_owned(),
            freshness: freshness.to_owned(),
            detail,
        });
    }
    warnings
}

/// Decodes a `vpn` View page.
#[must_use]
pub(crate) fn decode_vpn(page: &ViewPage) -> VpnView {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return VpnView::default();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return VpnView::default();
    };
    let Some(row) = rows
        .iter()
        .find(|r| str_at(r, &["current", "kind"]) == Some("placement"))
        .or_else(|| rows.first())
    else {
        return VpnView {
            loaded: true,
            placement: "unconfigured".into(),
            state: "unconfigured".into(),
            freshness: "current".into(),
            cached: page.cached,
            age_ms: page.age_ms,
            ..VpnView::default()
        };
    };

    let placement = row
        .get("current")
        .and_then(|c| c.get("placement"))
        .unwrap_or(&Value::Null);
    let problems = placement
        .get("health")
        .and_then(|h| h.get("problems"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut services = BTreeMap::new();
    if let Some(obj) = placement
        .get("health")
        .and_then(|h| h.get("services"))
        .and_then(Value::as_object)
    {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                services.insert(k.clone(), s.to_owned());
            }
        }
    }

    VpnView {
        loaded: true,
        placement: str_at(placement, &["placement"])
            .unwrap_or("unknown")
            .to_owned(),
        gateway_running: bool_at(placement, &["gateway_running"]).unwrap_or(false),
        state: str_at(placement, &["vpn", "state"])
            .unwrap_or("unknown")
            .to_owned(),
        desired_connected: bool_at(placement, &["vpn", "desired_connected"]).unwrap_or(false),
        health_ok: bool_at(placement, &["health", "ok"]).unwrap_or(false),
        vpn_dns: str_at(placement, &["health", "vpn_dns"])
            .unwrap_or("-")
            .to_owned(),
        problems,
        services,
        freshness: str_at(row, &["freshness"]).unwrap_or("unknown").to_owned(),
        cached: page.cached,
        age_ms: page.age_ms,
    }
}

/// Decodes a `rules` View page.
#[must_use]
pub(crate) fn decode_rules(page: &ViewPage) -> Vec<VpnRule> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(current) = row.get("current") else {
            continue;
        };
        let kind = VpnRuleKind::from_wire(str_at(current, &["kind"]).unwrap_or("other"));
        let name = str_at(current, &["name"])
            .or_else(|| str_at(row, &["key"]))
            .unwrap_or_default()
            .to_owned();
        if name.is_empty() {
            continue;
        }
        let detail = if kind == VpnRuleKind::Gateway {
            let dns = str_at(current, &["dns_address"]).unwrap_or("-");
            let prefix = str_at(current, &["synthetic_prefix"]).unwrap_or("-");
            Some(format!("DNS {dns} · prefix {prefix}"))
        } else {
            None
        };
        rules.push(VpnRule {
            key: str_at(row, &["key"]).unwrap_or(&name).to_owned(),
            kind,
            name,
            detail,
            freshness: str_at(row, &["freshness"]).unwrap_or("current").to_owned(),
        });
    }
    rules
}

/// Decodes a `decisions` View page, sorted by deadline (most urgent first).
#[must_use]
pub(crate) fn decode_decisions(page: &ViewPage) -> Vec<DecisionItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let operation = str_at(row, &["operation"]).unwrap_or_default().to_owned();
        if operation.is_empty() {
            continue;
        }
        let replies = row
            .get("replies")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let interaction =
            row.get("interaction")
                .filter(|v| v.is_object())
                .map(|i| DecisionInteraction {
                    kind: InteractionKindView::from_wire(str_at(i, &["kind"]).unwrap_or("unknown")),
                    place: str_at(i, &["place"]).unwrap_or("unknown").to_owned(),
                    account: str_at(i, &["account"]).unwrap_or("-").to_owned(),
                    purpose: str_at(i, &["purpose"]).unwrap_or_default().to_owned(),
                    attempt: str_at(i, &["attempt"]).unwrap_or("attempt-1").to_owned(),
                    secret_path: str_at(i, &["secret_path"]).map(str::to_owned),
                });

        let tree_root = str_at(row, &["tree_root"])
            .filter(|s| !s.is_empty())
            .unwrap_or(&operation)
            .to_owned();
        out.push(DecisionItem {
            operation,
            tree_root,
            action: str_at(row, &["action"]).unwrap_or("unknown").to_owned(),
            subject: str_at(row, &["subject"]).unwrap_or("-").to_owned(),
            summary: str_at(row, &["summary"]).unwrap_or_default().to_owned(),
            answer_key: str_at(row, &["answer_key"])
                .unwrap_or("attempt-1")
                .to_owned(),
            asked_at: str_at(row, &["asked_at"]).unwrap_or("-").to_owned(),
            deadline: str_at(row, &["deadline"]).unwrap_or("-").to_owned(),
            on_expiry: str_at(row, &["on_expiry"]).unwrap_or("fail").to_owned(),
            replies,
            save_pattern: str_at(row, &["save_pattern"]).map(str::to_owned),
            interaction,
        });
    }
    out.sort_by(|a, b| a.deadline.cmp(&b.deadline));
    out
}

/// Decodes a `readiness` View page (`subject=vpn|machine|daemon`).
#[must_use]
pub(crate) fn decode_readiness(page: &ViewPage) -> Vec<ReadinessStep> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let step = str_at(row, &["step"]).unwrap_or_default().to_owned();
        if step.is_empty() {
            continue;
        }
        let fix = row.get("fix").filter(|v| v.is_object()).map(|f| {
            let args = f
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            ReadinessFix {
                kind: str_at(f, &["kind"]).unwrap_or("copy").to_owned(),
                title: str_at(f, &["title"]).unwrap_or("Fix").to_owned(),
                args,
            }
        });
        out.push(ReadinessStep {
            step,
            subject: str_at(row, &["subject"]).unwrap_or("-").to_owned(),
            holds: bool_at(row, &["holds"]).unwrap_or(false),
            detail: str_at(row, &["detail"]).unwrap_or("-").to_owned(),
            freshness: str_at(row, &["freshness"]).unwrap_or("current").to_owned(),
            checked_at: str_at(row, &["checked_at"]).unwrap_or("-").to_owned(),
            fix,
        });
    }
    out
}

fn format_data_locality(current: &Value) -> Option<String> {
    let loc = current
        .get("data_locality")
        .or_else(|| {
            current
                .get("economics")
                .and_then(|e| e.get("data_locality"))
        })
        .filter(|v| v.is_object())?;
    let residency = str_at(loc, &["residency"])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let region = str_at(loc, &["region"])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let jurisdiction = str_at(loc, &["jurisdiction"])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let norm = |s: &str| {
        if s.len() <= 2 && s.chars().all(|c| c.is_ascii_alphabetic()) {
            s.to_ascii_uppercase()
        } else {
            s.to_owned()
        }
    };
    match (residency, region) {
        (Some(res), Some(reg)) if !res.eq_ignore_ascii_case(reg) => {
            Some(format!("{} · {}", norm(res), reg))
        }
        (Some(res), _) => Some(norm(res)),
        (None, Some(reg)) => Some(reg.to_owned()),
        (None, None) => jurisdiction.map(norm),
    }
}

/// Decodes a `providers` View page, preserving federated owner, source, reachability, and locality.
#[must_use]
pub(crate) fn decode_providers(page: &ViewPage) -> Vec<ProviderItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(current) = row.get("current") else {
            continue;
        };
        let instance = str_at(current, &["instance"])
            .or_else(|| str_at(row, &["key"]))
            .unwrap_or_default()
            .to_owned();
        if instance.is_empty() {
            continue;
        }
        let owner = str_at(row, &["owner"])
            .or_else(|| str_at(row, &["origin"]))
            .filter(|s| !s.is_empty())
            .unwrap_or("local")
            .to_owned();
        let source = str_at(row, &["source"])
            .filter(|s| !s.is_empty())
            .unwrap_or("providers")
            .to_owned();
        let owner_freshness = str_at(row, &["owner_freshness"])
            .or_else(|| str_at(row, &["freshness"]))
            .unwrap_or("current");
        let reachable = bool_at(row, &["reachable"]).unwrap_or(true)
            && !owner_freshness.eq_ignore_ascii_case("unavailable")
            && !owner_freshness.eq_ignore_ascii_case("unreachable");
        let locality = format_data_locality(current);
        let key = format!("{owner}:{instance}");
        let cap_known = bool_at(current, &["capacity", "known"]).unwrap_or(false);
        let mem = u64_at(current, &["capacity", "memory_mib"]).unwrap_or(0);
        let res = u64_at(current, &["capacity", "reserved_mib"]).unwrap_or(0);
        let memory_label = if cap_known {
            format!("{res} / {mem} MiB")
        } else {
            "host managed".into()
        };
        let cost_label = if let Some(cost) = current.get("cost").filter(|v| v.is_object()) {
            let cur = str_at(cost, &["currency"]).unwrap_or("USD");
            let rate = cost.get("per_hour").and_then(Value::as_f64).unwrap_or(0.0);
            format!("{cur} {rate:.3}/h")
        } else {
            "local".into()
        };
        out.push(ProviderItem {
            key,
            owner,
            source,
            reachable,
            locality,
            instance,
            kind: str_at(current, &["kind"]).unwrap_or("unknown").to_owned(),
            health: str_at(current, &["health"]).unwrap_or("unknown").to_owned(),
            primary: bool_at(current, &["primary"]).unwrap_or(false),
            resources: u64_at(current, &["resources"]).unwrap_or(0),
            memory_label,
            cost_label,
        });
    }
    out
}

/// Decodes the active workspace context name from a `contexts` View page.
#[must_use]
pub(crate) fn decode_active_context(page: &ViewPage) -> Option<String> {
    let root: Value = serde_json::from_str(&page.body).ok()?;
    if let Some(rows) = root.get("rows").and_then(Value::as_array) {
        for row in rows {
            let cur = row.get("current").unwrap_or(row);
            if bool_at(cur, &["active"]).unwrap_or(false)
                && let Some(name) = str_at(cur, &["name"])
                    .or_else(|| str_at(row, &["key"]))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(name.to_owned());
            }
        }
    }
    str_at(&root, &["active"])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Decodes a `line` frame from `GET /v1/output/{machine}`.
#[must_use]
pub(crate) fn decode_output_line(frame_json: &str) -> Option<LogLine> {
    let val: Value = serde_json::from_str(frame_json).ok()?;
    let text = str_at(&val, &["line"])
        .or_else(|| str_at(&val, &["text"]))
        .unwrap_or_default()
        .to_owned();
    let component = str_at(&val, &["component"]).unwrap_or("log").to_owned();
    let timestamp = str_at(&val, &["at"])
        .or_else(|| str_at(&val, &["timestamp"]))
        .unwrap_or("")
        .to_owned();
    Some(LogLine {
        component,
        timestamp,
        text,
    })
}

/// Decoded error, forward listen URL, and proxy status from an Operation record body.
pub(crate) type OperationDetails = (
    Option<(String, Option<String>)>,
    Option<String>,
    Option<(bool, String)>,
);

/// Extracts an optional `(error_message, error_reason)`, listen endpoint, and proxy update from an Operation record body.
#[must_use]
pub(crate) fn decode_operation_details(op: &OperationRecord) -> OperationDetails {
    let Ok(val) = serde_json::from_str::<Value>(&op.body) else {
        return (None, None, None);
    };
    let error_msg = str_at(&val, &["result", "error", "message"])
        .or_else(|| str_at(&val, &["error", "message"]))
        .or_else(|| str_at(&val, &["failure", "message"]))
        .map(str::to_owned);
    let error_reason = str_at(&val, &["result", "error", "reason"])
        .or_else(|| str_at(&val, &["error", "reason"]))
        .or_else(|| str_at(&val, &["failure", "reason"]))
        .map(str::to_owned);
    let error = error_msg.map(|m| (m, error_reason));
    let forward_listen = match (
        str_at(&val, &["result", "listen_host"]),
        u64_at(&val, &["result", "listen_port"]),
    ) {
        (Some(host), Some(port)) => Some(format!("http://{host}:{port}/")),
        _ => None,
    };
    let proxy = val.get("result").filter(|r| r.is_object()).and_then(|r| {
        if op.capability.as_deref() != Some(sw_names::MACHINE_PROXY_STATUS_V1) {
            return None;
        }
        let running = bool_at(r, &["running"])
            .or_else(|| bool_at(r, &["active"]))
            .unwrap_or(op.state == "succeeded");
        let detail = str_at(r, &["listen"])
            .or_else(|| str_at(r, &["address"]))
            .or_else(|| str_at(r, &["output"]))
            .unwrap_or("web proxy checked")
            .to_owned();
        Some((running, detail))
    });
    (error, forward_listen, proxy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_page(name: &str, file: &str) -> ViewPage {
        let path = format!(
            "{}/tests/fixtures/contract/samples/{file}",
            env!("CARGO_MANIFEST_DIR")
        );
        let body =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("missing sample {path}: {e}"));
        ViewPage {
            name: name.to_owned(),
            body,
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        }
    }

    #[test]
    fn decodes_contract_sample_views_faithfully() {
        let daemon = decode_daemon(&sample_page("daemon", "kernel-view-daemon.json"))
            .expect("daemon sample");
        assert_eq!(daemon.api_max, 9);
        assert_eq!(daemon.epoch, 1);

        let machines = decode_machines(&sample_page("machines", "kernel-view-machines.json"));
        assert_eq!(machines.len(), 2);
        assert_eq!(machines[0].name, "int-9299");
        assert!(machines[0].can_sleep);
        assert_eq!(machines[1].ticket.as_deref(), Some("INT-9313"));

        // Verify decoding server-advertised remote preview endpoints on machines View.
        let edge_page = ViewPage {
            name: "machines".into(),
            body: serde_json::json!({
                "rows": [{
                    "key": "res_boat_sbx",
                    "owner": "dmn_1",
                    "owner_freshness": "current",
                    "reachable": true,
                    "current": {
                        "machine": "boat/sbx",
                        "observed": "running",
                        "host": "cloud",
                        "provider_instance": "boat-dev",
                        "preview_capable": true,
                        "endpoints": [{
                            "label": "preview",
                            "port": 3000,
                            "url": "https://sbx-3000.boat.dev",
                            "access": "resolve"
                        }],
                        "fleet": { "name": "sbx", "provider": "boat", "state": "running" }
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
        let edge = decode_machines(&edge_page);
        assert_eq!(edge.len(), 1);
        assert!(edge[0].preview_capable);
        assert_eq!(edge[0].endpoints.len(), 1);
        assert_eq!(edge[0].endpoints[0].url, "https://sbx-3000.boat.dev");
        assert_eq!(edge[0].endpoints[0].access, "resolve");

        // Verify coverage warning decoding and off-host .localhost stripping.
        let remote_page = ViewPage {
            name: "machines".into(),
            body: serde_json::json!({
                "coverage": [
                    {"source": "local", "status": "checked", "freshness": "current"},
                    {
                        "source": "dmn_02linux",
                        "status": "unavailable",
                        "freshness": "stale",
                        "detail": "No heartbeat for 600 s; showing last known rows."
                    }
                ],
                "rows": [{
                    "key": "res_firecracker_int-9322",
                    "source": "dmn_02linux/local",
                    "owner": "dmn_02linux",
                    "owner_freshness": "unavailable",
                    "reachable": false,
                    "current": {
                        "machine": "firecracker/int-9322",
                        "observed": "running",
                        "host": "maybe",
                        "provider_instance": "local",
                        "fleet": {
                            "name": "int-9322",
                            "provider": "firecracker",
                            "state": "running",
                            "frontend_url": "http://int-9322.localhost:30000/"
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
        let remote_rows = decode_machines(&remote_page);
        let remote_warns = decode_machines_coverage(&remote_page);
        assert_eq!(remote_warns.len(), 1);
        assert_eq!(remote_warns[0].source, "dmn_02linux");
        assert!(!remote_rows[0].is_local_owner(Some("dmn_01mac")));
        assert!(
            remote_rows[0]
                .access_endpoints(Some("dmn_01mac"))
                .is_empty(),
            "off-host .localhost links must be stripped and never fabricated"
        );

        let vpn = decode_vpn(&sample_page("vpn", "kernel-view-vpn.json"));
        assert!(vpn.loaded);
        assert!(vpn.is_connected());
        assert!(vpn.health_ok);
        assert_eq!(vpn.placement, "native");

        let rules = decode_rules(&sample_page("rules", "kernel-view-rules.json"));
        assert_eq!(rules.len(), 5);
        assert_eq!(rules[0].kind, VpnRuleKind::Rule);
        assert_eq!(rules[2].kind, VpnRuleKind::Exception);

        let decisions = decode_decisions(&sample_page("decisions", "kernel-view-decisions.json"));
        assert_eq!(decisions.len(), 1);
        assert!(decisions[0].is_code_entry());
        assert_eq!(decisions[0].attempt_key(), "attempt-1");

        let readiness = decode_readiness(&sample_page("readiness", "kernel-view-readiness.json"));
        assert_eq!(readiness.len(), 2);
        assert!(readiness[0].holds);
        assert!(!readiness[1].holds);
        assert!(readiness[1].fix.is_some());

        let providers = decode_providers(&sample_page("providers", "kernel-view-providers.json"));
        assert_eq!(providers.len(), 2);
        assert!(providers[0].primary);
        assert_eq!(providers[0].key, "dmn_00000000000000000000000001:local");
        assert!(providers[0].reachable);
        assert_eq!(providers[1].cost_label, "EUR 0.120/h");

        // Federated providers with same instance name ("local") across two peers stay distinct
        // and unreachable peer providers never report healthy.
        let fed_providers = ViewPage {
            name: "providers".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "key": "local",
                        "owner": "dmn_01linux",
                        "source": "providers",
                        "reachable": true,
                        "current": {
                            "instance": "local",
                            "kind": "firecracker",
                            "health": "ok",
                            "primary": true,
                            "resources": 2,
                            "data_locality": { "residency": "local" }
                        }
                    },
                    {
                        "key": "local",
                        "owner": "dmn_02mac",
                        "source": "dmn_02mac/providers",
                        "reachable": false,
                        "owner_freshness": "unavailable",
                        "current": {
                            "instance": "local",
                            "kind": "apple",
                            "health": "ok",
                            "primary": false,
                            "resources": 1,
                            "data_locality": { "residency": "eu", "region": "fra" }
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
        let fed = decode_providers(&fed_providers);
        assert_eq!(fed.len(), 2);
        assert_eq!(fed[0].key, "dmn_01linux:local");
        assert_eq!(fed[1].key, "dmn_02mac:local");
        assert!(fed[0].is_healthy());
        assert!(!fed[1].reachable);
        assert!(!fed[1].is_healthy());
        assert_eq!(fed[1].locality.as_deref(), Some("EU · fra"));

        // Active workspace context decoding from `contexts` View.
        let ctx_page = ViewPage {
            name: "contexts".into(),
            body: serde_json::json!({
                "rows": [
                    { "key": "default", "current": { "name": "default", "active": false } },
                    { "key": "work", "current": { "name": "work", "active": true } }
                ]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        assert_eq!(decode_active_context(&ctx_page).as_deref(), Some("work"));
    }

    #[test]
    fn unknown_interaction_kind_stays_unknown_and_non_code_entry() {
        let page = ViewPage {
            name: "decisions".into(),
            body: serde_json::json!({
                "rows": [{
                    "operation": "op_future",
                    "action": "future.action.v1",
                    "subject": "s",
                    "summary": "Future prompt",
                    "answer_key": "attempt-1",
                    "deadline": "2026-11-03T15:09:05Z",
                    "interaction": {
                        "kind": "biometric_hardware_key",
                        "place": "yubikey",
                        "account": "work",
                        "purpose": "Tap security key",
                        "attempt": "attempt-1"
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
        let items = decode_decisions(&page);
        assert_eq!(items.len(), 1);
        assert!(!items[0].is_code_entry());
        assert_eq!(
            items[0].interaction.as_ref().map(|i| &i.kind),
            Some(&InteractionKindView::Unknown(
                "biometric_hardware_key".into()
            ))
        );
    }
}

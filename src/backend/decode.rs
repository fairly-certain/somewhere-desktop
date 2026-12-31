//! Tolerant JSON decoders for `forge-client-core` Views, Operations, and raw-output frames.
//!
//! Decoders read contract fields defensively so forward-compatible fields added by newer
//! daemon builds never break decoding and unknown interaction kinds stay safely read-only.

use serde_json::Value;
#[cfg(test)]
use sw_client_core::ViewPage;

pub(crate) use super::decode_op::{decode_operation_details, decode_output_line};

use crate::model::{
    DaemonInfoView, DecisionInteraction, DecisionItem, InteractionKindView, IssueItem,
    MachineCoverageWarning, MachineEmulatorInfo, MachineEndpointInfo, MachineInfo, ProviderItem,
    ReadinessFix, ReadinessStep,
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
#[cfg(test)]
#[must_use]
pub(crate) fn decode_daemon(page: &ViewPage) -> Option<DaemonInfoView> {
    let root: Value = serde_json::from_str(&page.body).ok()?;
    decode_daemon_from_value(&root, page.cached, page.age_ms)
}

/// Decodes a `daemon` View payload from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_daemon_from_value(
    root: &Value,
    cached: bool,
    age_ms: u64,
) -> Option<DaemonInfoView> {
    let row = root.get("rows")?.as_array()?.first()?;
    let current = row.get("current")?;
    Some(DaemonInfoView {
        id: str_at(current, &["daemon"]).unwrap_or("unknown").to_owned(),
        build: str_at(current, &["build"]).unwrap_or("unknown").to_owned(),
        epoch: i64_at(current, &["epoch"]).unwrap_or(0),
        api_min: u64_at(current, &["api", "min"]).and_then(|v| u32::try_from(v).ok()),
        api_max: u64_at(current, &["api", "max"]).and_then(|v| u32::try_from(v).ok()),
        cached,
        age_ms,
    })
}

fn opt_nonzero_u16(value: Option<&Value>) -> Option<Option<std::num::NonZeroU16>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(v) => {
            let raw = u16::try_from(v.as_u64()?).ok()?;
            Some(Some(std::num::NonZeroU16::new(raw)?))
        }
    }
}

fn non_empty_trimmed(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn opt_str_field<'a>(value: &'a Value, key: &str) -> Option<Option<&'a str>> {
    match value.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => Some(Some(v.as_str()?)),
    }
}

fn decode_emulator(value: &Value) -> Option<MachineEmulatorInfo> {
    // Read borrowed fields and validate before allocating so rejected entries allocate nothing.
    let id = value.get("id")?.as_str()?;
    let platform = value.get("platform")?.as_str()?;
    let serial = value.get("serial")?.as_str()?;
    let boot_id = match value.get("boot_id") {
        None => "",
        Some(v) => v.as_str()?,
    };
    let state = value.get("state")?.as_str()?;
    // Keep Simulators without a boot ID visible but unviewable. Android requires
    // the field even when booting, since its ADB fallback can run before boot.
    if platform == "android"
        && (value.get("boot_id").is_none() || (state == "ready" && boot_id.is_empty()))
    {
        return None;
    }
    let headless = value.get("headless")?.as_bool()?;
    let controller = value.get("controller")?.as_str()?;
    let adb_port = opt_nonzero_u16(value.get("adb_port"))?;
    let stream_port = opt_nonzero_u16(value.get("stream_port"))?;
    let app_package = opt_str_field(value, "app_package")?.and_then(non_empty_trimmed);
    let apk_sha256 = opt_str_field(value, "apk_sha256")?.and_then(non_empty_trimmed);
    let js_revision = opt_str_field(value, "js_revision")?.and_then(non_empty_trimmed);
    let updated_at = opt_str_field(value, "updated_at")?.and_then(non_empty_trimmed);
    let valid_id = |s: &str| {
        s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
    };
    let labels = [app_package, apk_sha256, js_revision, updated_at];
    if id.is_empty()
        || !valid_id(id)
        || serial.is_empty()
        || !valid_id(serial)
        || !valid_id(boot_id)
        || !labels
            .into_iter()
            .flatten()
            .all(|s| s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic()))
        || !matches!(platform, "android" | "ios")
        || !matches!(controller, "agent" | "human" | "idle")
        || !matches!(
            state,
            "booting" | "adb_ready" | "ready" | "degraded" | "stopped"
        )
    {
        return None;
    }
    Some(MachineEmulatorInfo {
        id: id.to_owned(),
        platform: platform.to_owned(),
        serial: serial.to_owned(),
        boot_id: boot_id.to_owned(),
        state: state.to_owned(),
        headless,
        controller: controller.to_owned(),
        adb_port,
        stream_port,
        app_package: app_package.map(str::to_owned),
        apk_sha256: apk_sha256.map(str::to_owned),
        js_revision: js_revision.map(str::to_owned),
        updated_at: updated_at.map(str::to_owned),
    })
}

/// Decodes a `machines` View page into sorted `MachineInfo` rows.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_machines(page: &ViewPage) -> Vec<MachineInfo> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_machines_from_value(&root)
}

/// Decodes a `machines` View payload from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_machines_from_value(root: &Value) -> Vec<MachineInfo> {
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
            .unwrap_or_default();
        if machine.is_empty() {
            continue;
        }
        let fleet_name = str_at(current, &["fleet", "name"]);
        let name = fleet_name
            .map(str::to_owned)
            .unwrap_or_else(|| machine.split('/').next_back().unwrap_or(machine).to_owned());
        let provider = str_at(current, &["fleet", "provider"])
            .or_else(|| machine.split('/').next())
            .unwrap_or("unknown")
            .to_owned();
        let observed = str_at(current, &["observed"])
            .or_else(|| str_at(current, &["fleet", "state"]))
            .unwrap_or("unknown")
            .to_owned();

        out.push(MachineInfo {
            key: str_at(row, &["key"]).unwrap_or(machine).to_owned(),
            source: str_at(row, &["source"]).unwrap_or("local").to_owned(),
            machine: machine.to_owned(),
            name,
            provider,
            provider_instance: str_at(current, &["provider_instance"])
                .unwrap_or("local")
                .to_owned(),
            host: str_at(current, &["host"]).unwrap_or("local").to_owned(),
            context: str_at(current, &["context"])
                .or_else(|| str_at(row, &["context"]))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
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
            emulators: current
                .get("emulators")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(32)
                .filter_map(decode_emulator)
                .collect(),
            preview_capable: bool_at(current, &["preview_capable"]).unwrap_or(false),
            folder_root: str_at(current, &["metadata", "root"])
                .or_else(|| str_at(current, &["fleet", "metadata", "root"]))
                .or_else(|| str_at(current, &["root"]))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            folder_mode: str_at(current, &["metadata", "mode"])
                .or_else(|| str_at(current, &["fleet", "metadata", "mode"]))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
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
#[cfg(test)]
#[must_use]
pub(crate) fn decode_machines_coverage(page: &ViewPage) -> Vec<MachineCoverageWarning> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_machines_coverage_from_value(&root)
}

/// Decodes stale or unavailable `coverage[]` warnings from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_machines_coverage_from_value(root: &Value) -> Vec<MachineCoverageWarning> {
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

/// Decodes a `decisions` View page, sorted by deadline (most urgent first).
#[cfg(test)]
#[must_use]
pub(crate) fn decode_decisions(page: &ViewPage) -> Vec<DecisionItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_decisions_from_value(&root)
}

/// Decodes a `decisions` View payload from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_decisions_from_value(root: &Value) -> Vec<DecisionItem> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let operation = str_at(row, &["operation"]).unwrap_or_default();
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
            .unwrap_or(operation)
            .to_owned();
        out.push(DecisionItem {
            operation: operation.to_owned(),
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
            addressed_to: str_at(row, &["to"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            interaction,
        });
    }
    out.sort_by(|a, b| a.deadline.cmp(&b.deadline));
    out
}

/// Decodes a `readiness` View page (`subject=vpn|machine|daemon`).
#[cfg(test)]
#[must_use]
pub(crate) fn decode_readiness(page: &ViewPage) -> Vec<ReadinessStep> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_readiness_from_value(&root)
}

/// Decodes a `readiness` View payload from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_readiness_from_value(root: &Value) -> Vec<ReadinessStep> {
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
#[cfg(test)]
#[must_use]
pub(crate) fn decode_providers(page: &ViewPage) -> Vec<ProviderItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_providers_from_value(&root)
}

/// Decodes a `providers` View payload from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_providers_from_value(root: &Value) -> Vec<ProviderItem> {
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

/// Decodes deduplicated attention rows from `swd`'s common `issues` View.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_issues(page: &ViewPage) -> Vec<IssueItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_issues_from_value(&root)
}

/// Decodes deduplicated attention rows from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_issues_from_value(root: &Value) -> Vec<IssueItem> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let cur = row.get("current").unwrap_or(row);
        let id = str_at(cur, &["id"]).unwrap_or("").trim();
        let title = str_at(cur, &["title"]).unwrap_or("").trim();
        if id.is_empty() && title.is_empty() {
            continue;
        }
        let category = str_at(cur, &["category"])
            .unwrap_or("diagnostic")
            .trim()
            .to_owned();
        let severity = str_at(cur, &["severity"])
            .unwrap_or("warn")
            .trim()
            .to_owned();
        let host = str_at(cur, &["host"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let instance = str_at(cur, &["instance"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let machine = str_at(cur, &["machine"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let context = str_at(cur, &["context"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let detail = str_at(cur, &["detail"]).unwrap_or("").trim().to_owned();
        let hint = str_at(cur, &["hint"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let remediation = str_at(cur, &["remediation"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let technical_detail = str_at(cur, &["technical_detail"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let stale = bool_at(cur, &["stale"]).unwrap_or(false);
        out.push(IssueItem {
            id: id.to_owned(),
            category,
            severity,
            host,
            instance,
            machine,
            context,
            title: title.to_owned(),
            detail,
            hint,
            remediation,
            technical_detail,
            stale,
        });
    }
    out
}

/// Decodes the active workspace context name from a `contexts` View page.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_active_context(page: &ViewPage) -> Option<String> {
    let root: Value = serde_json::from_str(&page.body).ok()?;
    decode_active_context_from_value(&root)
}

/// Decodes the active workspace context name from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_active_context_from_value(root: &Value) -> Option<String> {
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
    str_at(root, &["active"])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emulator_decode_preserves_federated_ios_simulator_stream() {
        let mut page = sample_page("machines", "kernel-view-machines.json");
        page.body = serde_json::json!({"rows": [{
            "owner": "dmn_02mac", "source": "dmn_02mac/local",
            "current": {
                "machine": "apple/ios-sim-01", "platform": "darwin-arm64",
                "emulators": [{
                    "id": "ios-sim-01", "platform": "ios",
                    "serial": "A1B2C3D4-1111-4222-8333-444455556666",
                    "boot_id": "boot-1", "state": "ready", "headless": true,
                    "controller": "agent", "adb_port": null, "stream_port": 27183,
                    "app_package": "com.example.ios"
                }, {
                    "id": "ios-sim-02", "platform": "ios",
                    "serial": "A1B2C3D4-1111-4222-8333-444455556667",
                    "state": "booting", "headless": true, "controller": "idle"
                }]
            }
        }]})
        .to_string();
        let machines = decode_machines(&page);
        assert_eq!(machines[0].unique_key(), "dmn_02mac:apple/ios-sim-01");
        assert_eq!(machines[0].provider, "apple");
        let device = &machines[0].emulators[0];
        assert_eq!(device.platform, "ios");
        assert_eq!(device.serial, "A1B2C3D4-1111-4222-8333-444455556666");
        assert_eq!(device.adb_port, None);
        assert_eq!(device.stream_port.map(u16::from), Some(27183));
        assert_eq!(device.app_package.as_deref(), Some("com.example.ios"));

        let booting = &machines[0].emulators[1];
        assert_eq!(booting.state, "booting");
        assert!(booting.boot_id.is_empty());
    }

    #[test]
    fn emulator_decode_is_per_entry_and_optional() {
        use serde_json::json;
        let mut page = sample_page("machines", "kernel-view-machines.json");
        assert!(
            decode_machines(&page)
                .iter()
                .all(|m| m.emulators.is_empty())
        );
        let valid = json!({"id":"emu-1","platform":"android","serial":"emulator-5554",
            "boot_id":"abc","state":"ready","headless":true,"controller":"agent","adb_port":5555,
            "app_package":"com.example.app","future":42,"stream_port":null});
        for (field, bad) in [
            ("serial", json!("bad\nserial")),
            ("adb_port", json!(0)),
            ("adb_port", json!(65536)),
            ("state", json!("maybe")),
            ("controller", json!("root")),
            ("platform", json!("other")),
            ("boot_id", json!("")),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = bad;
            page.body = json!({"rows":[{"current":{"machine":"boat/a", "emulators":[invalid, null, {}, valid]}},
                {"current":{"machine":"boat/b", "emulators":"bad"}}]}).to_string();
            let machines = decode_machines(&page);
            assert_eq!(machines.len(), 2);
            assert_eq!(machines[0].emulators.len(), 1);
            let device = &machines[0].emulators[0];
            assert_eq!(device.adb_port.map(u16::from), Some(5555));
            assert_eq!(device.app_package.as_deref(), Some("com.example.app"));
            assert!(machines[1].emulators.is_empty());
        }
        let booting = json!({"id":"emu-5554","platform":"android","serial":"emulator-5554",
            "boot_id":"","state":"booting","headless":true,"controller":"idle","adb_port":5555,
            "stream_port":null,"app_package":"","apk_sha256":"","js_revision":"",
            "updated_at":"2026-12-13T02:00:00Z"});
        page.body =
            json!({"rows":[{"current":{"machine":"boat/c","emulators":[booting]}}]}).to_string();
        let machines = decode_machines(&page);
        assert_eq!(machines[0].emulators.len(), 1);
        let device = &machines[0].emulators[0];
        assert_eq!(device.state, "booting");
        assert!(device.boot_id.is_empty());
        assert_eq!(device.app_package, None);
        assert_eq!(device.apk_sha256, None);
        assert_eq!(device.js_revision, None);
    }

    #[test]
    fn emulator_decode_preserves_optional_field_strictness_and_defaults() {
        use serde_json::json;
        let mut page = sample_page("machines", "kernel-view-machines.json");
        let valid = json!({"id":"emu-1","platform":"ios","serial":"serial-1",
            "state":"ready","headless":true,"controller":"idle",
            "adb_port":null,"stream_port":null,"app_package":null,"apk_sha256":null,
            "js_revision":null,"updated_at":null});
        let mut with_boot = valid.clone();
        with_boot["boot_id"] = json!("boot-1");
        for bad in [
            {
                let mut v = valid.clone();
                v["app_package"] = json!(42);
                v
            },
            {
                let mut v = valid.clone();
                v["boot_id"] = json!(null);
                v
            },
            {
                let mut v = valid.clone();
                v["adb_port"] = json!(0);
                v
            },
            {
                let mut v = valid.clone();
                v["stream_port"] = json!("27183");
                v
            },
            {
                let mut v = valid.clone();
                v["headless"] = json!("yes");
                v
            },
        ] {
            page.body = json!({"rows":[{"current":{"machine":"boat/a",
                "emulators":[bad, with_boot]}}]})
            .to_string();
            let machines = decode_machines(&page);
            assert_eq!(machines[0].emulators.len(), 1);
            let device = &machines[0].emulators[0];
            assert_eq!(device.id, "emu-1");
            assert_eq!(device.boot_id, "boot-1");
            assert_eq!(device.adb_port, None);
            assert_eq!(device.stream_port, None);
            assert_eq!(device.app_package, None);
        }
    }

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
        assert_eq!(daemon.api_max, Some(9));
        assert_eq!(daemon.epoch, 1);

        let missing_api = serde_json::json!({
            "rows": [{ "current": { "daemon": "dmn_no_api", "build": "0.1.0", "epoch": 1 } }]
        });
        let unknown = decode_daemon_from_value(&missing_api, false, 0).expect("daemon row");
        assert_eq!(unknown.api_min, None);
        assert_eq!(unknown.api_max, None);
        assert_eq!(unknown.contract_label(), "unknown API (epoch 1)");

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

    #[test]
    fn decodes_common_issues_view_rows() {
        let page = ViewPage {
            name: "issues".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "id": "readiness:daemon:clock sync",
                        "category": "diagnostic",
                        "severity": "warn",
                        "title": "host: clock sync",
                        "detail": "System clock offset is 2.400s (chrony).",
                        "hint": "sudo timedatectl set-ntp true",
                        "stale": false
                    },
                    {
                        "id": "machine:host-a:firecracker/dev:stuck",
                        "category": "machine",
                        "severity": "critical",
                        "host": "host-a",
                        "machine": "firecracker/dev",
                        "title": "firecracker/dev: stuck",
                        "detail": "stuck in starting state",
                        "stale": true
                    },
                    {}
                ]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let items = decode_issues(&page);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "readiness:daemon:clock sync");
        assert_eq!(items[0].category, "diagnostic");
        assert_eq!(items[0].severity, "warn");
        assert_eq!(
            items[0].hint.as_deref(),
            Some("sudo timedatectl set-ntp true")
        );
        assert!(!items[0].stale);
        assert_eq!(items[1].machine.as_deref(), Some("firecracker/dev"));
        assert_eq!(items[1].host.as_deref(), Some("host-a"));
        assert!(items[1].stale);
        assert_eq!(items[0].instance, None);
        assert_eq!(items[0].remediation, None);
        assert_eq!(items[0].technical_detail, None);
        assert_eq!(items[1].instance, None);
        assert_eq!(items[1].remediation, None);
        assert_eq!(items[1].technical_detail, None);
    }

    #[test]
    fn decodes_issues_structured_remediation_fields_and_ignores_blank_values() {
        let page = ViewPage {
            name: "issues".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "id": "provider:apple:unhealthy",
                        "category": "provider",
                        "severity": "warn",
                        "instance": "apple",
                        "title": "Apple containers are turned off",
                        "detail": "Start the container service on this Mac to launch local machines.",
                        "hint": "/usr/local/bin/container system start",
                        "remediation": "start_apple_container",
                        "technical_detail": "SW_PROVIDER_UNHEALTHY capability=machine.list.v1 consecutive_failures=3",
                        "stale": false
                    },
                    {
                        "id": "provider:modal:404",
                        "category": "provider",
                        "severity": "warn",
                        "host": "linux-box",
                        "instance": "  ",
                        "title": "Modal returned HTTP 404",
                        "detail": "Check your Modal configuration in Compute settings.",
                        "remediation": "   ",
                        "technical_detail": "",
                        "stale": false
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
        let items = decode_issues(&page);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].instance.as_deref(), Some("apple"));
        assert_eq!(
            items[0].remediation.as_deref(),
            Some("start_apple_container")
        );
        assert_eq!(
            items[0].technical_detail.as_deref(),
            Some("SW_PROVIDER_UNHEALTHY capability=machine.list.v1 consecutive_failures=3")
        );
        assert_eq!(items[1].instance, None);
        assert_eq!(items[1].remediation, None);
        assert_eq!(items[1].technical_detail, None);
    }

    #[test]
    fn decode_decisions_parses_addressed_to_principal() {
        let page = ViewPage {
            name: "decisions".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "operation": "op_remote",
                        "action": "machine.delete.v1",
                        "subject": "machine:boat/d022-sw-verify-2",
                        "summary": "machine.delete.v1: boat/d022-sw-verify-2.",
                        "answer_key": "attempt-1",
                        "asked_at": "2026-12-14T19:34:22Z",
                        "deadline": "2026-12-14T20:34:22Z",
                        "on_expiry": "deny",
                        "replies": ["once", "always", "reject"],
                        "to": "micheal-reilly@actuallymaybe-linux"
                    },
                    {
                        "operation": "op_legacy",
                        "action": "machine.start.v1",
                        "subject": "machine:local/dev",
                        "summary": "start?",
                        "deadline": "2026-12-14T20:35:00Z"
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
        let items = decode_decisions(&page);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].operation, "op_remote");
        assert_eq!(
            items[0].addressed_to.as_deref(),
            Some("micheal-reilly@actuallymaybe-linux")
        );
        assert_eq!(items[1].operation, "op_legacy");
        assert_eq!(items[1].addressed_to, None);
    }

    #[test]
    fn decodes_hostdir_metadata_root_and_mode() {
        let page = ViewPage {
            name: "machines".into(),
            body: serde_json::json!({
                "rows": [{
                    "key": "res_hostdir_fe",
                    "owner": "dmn_01linux",
                    "source": "local",
                    "current": {
                        "machine": "hostdir/fe-9758",
                        "provider_instance": "hostdir",
                        "observed": "running",
                        "metadata": {
                            "mode": "enrolled",
                            "root": "/home/dev/fe-9758"
                        },
                        "fleet": { "name": "fe-9758", "provider": "hostdir", "state": "running" }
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
        let machines = decode_machines(&page);
        assert_eq!(machines.len(), 1);
        assert!(machines[0].is_folder());
        assert_eq!(
            machines[0].folder_root.as_deref(),
            Some("/home/dev/fe-9758")
        );
        assert_eq!(machines[0].folder_mode.as_deref(), Some("enrolled"));
    }
}

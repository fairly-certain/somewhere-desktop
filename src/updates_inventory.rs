//! Decoding and status types for `dev_override` leases and installed component receipts
//! carried additively on `swd`'s `updates` View.
//!
//! `dev_override` is strictly a calm, neutral status badge forever — it never increments
//! warning or attention counts.

use std::collections::BTreeMap;

use serde_json::Value;

/// Active local-override lease reported on the `host` row of the `updates` View.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct DevOverrideInfo {
    pub(crate) active: bool,
    pub(crate) version: Option<String>,
    pub(crate) commit: String,
    pub(crate) dirty: bool,
    pub(crate) installed_at: String,
    pub(crate) return_channel: Option<String>,
}

/// Exact signed release target offered when returning from an active `dev_override` lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReturnToChannelTarget {
    pub(crate) channel: String,
    pub(crate) version: String,
    pub(crate) manifest_digest: String,
}

/// Returns true only for signed release channels (`stable`, `beta`, `canary`).
#[must_use]
pub(crate) fn is_signed_release_channel(channel: &str) -> bool {
    matches!(channel.trim(), "stable" | "beta" | "canary")
}

/// Returns true for local `dev-` build versions that must never be submitted as a return target.
#[must_use]
pub(crate) fn is_dev_local_version(version: &str) -> bool {
    let v = version.trim().to_ascii_lowercase();
    v.starts_with("dev-") || v.starts_with("vdev-")
}

/// Validates all four prerequisites for returning from an active `dev_override` lease to a
/// signed release channel, returning `None` unless every condition holds.
#[must_use]
pub(crate) fn resolve_return_channel_target(
    dev_override: Option<&DevOverrideInfo>,
    available: bool,
    version: Option<&str>,
    manifest_digest: Option<&str>,
) -> Option<ReturnToChannelTarget> {
    let ov = dev_override.filter(|d| d.active)?;
    let channel = ov
        .return_channel
        .as_deref()
        .map(str::trim)
        .filter(|c| is_signed_release_channel(c))?;
    if !available {
        return None;
    }
    let version = version
        .map(str::trim)
        .filter(|v| !v.is_empty() && !is_dev_local_version(v))?;
    let manifest_digest = manifest_digest
        .map(str::trim)
        .filter(|d| !d.is_empty())?
        .to_owned();
    Some(ReturnToChannelTarget {
        channel: channel.to_owned(),
        version: version.to_owned(),
        manifest_digest,
    })
}

/// Classification of an installed component in the `updates` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComponentState {
    Ok,
    /// Intentional local override: calm neutral badge, never a warning.
    DevOverride,
    RestartPending,
    PathShadow,
    Other(String),
}

impl ComponentState {
    #[must_use]
    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ok" | "current" | "up_to_date" => Self::Ok,
            "dev_override" => Self::DevOverride,
            "restart_pending" | "restart_needed" | "stale_running" => Self::RestartPending,
            "path_shadow" | "shadowed" => Self::PathShadow,
            other => Self::Other(if other.is_empty() {
                "unknown".to_owned()
            } else {
                other.to_owned()
            }),
        }
    }

    #[must_use]
    pub(crate) const fn is_warning(&self) -> bool {
        matches!(self, Self::RestartPending | Self::PathShadow)
    }

    #[must_use]
    pub(crate) fn badge_label(&self) -> &str {
        match self {
            Self::Ok => "OK",
            Self::DevOverride => "Dev override",
            Self::RestartPending => "Restart needed",
            Self::PathShadow => "PATH shadow",
            Self::Other(label) => label.as_str(),
        }
    }
}

/// One `component:*` row from the `updates` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledComponentRow {
    /// Owning remote host/peer identifier, or `None` for the local host.
    pub(crate) host: Option<String>,
    pub(crate) component: String,
    pub(crate) version: String,
    pub(crate) commit: String,
    pub(crate) channel: String,
    pub(crate) dev_override: bool,
    pub(crate) state: ComponentState,
    pub(crate) installed_path: String,
    pub(crate) shadow_path: Option<String>,
    pub(crate) service_unit: Option<String>,
    pub(crate) detail: Option<String>,
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn row_owner(row: &Value, cur: &Value) -> Option<String> {
    non_empty_str(row.get("owner"))
        .or_else(|| non_empty_str(row.get("origin")))
        .or_else(|| non_empty_str(cur.get("host")))
        .or_else(|| non_empty_str(cur.get("owner")))
        .or_else(|| non_empty_str(cur.get("origin")))
        .or_else(|| non_empty_str(row.get("host")))
}

/// True when `row` belongs to the local daemon (no owner/origin/host label, `"local"`, or
/// matching `local_authority` from the `updates` View cursor).
#[must_use]
pub(crate) fn is_local_row(row: &Value, cur: &Value, local_authority: Option<&str>) -> bool {
    match row_owner(row, cur) {
        None => true,
        Some(owner) => {
            owner.eq_ignore_ascii_case("local") || local_authority.is_some_and(|auth| owner == auth)
        }
    }
}

/// Returns the last local `kind == "release"` row in the `updates` View body, ignoring any
/// replicated peer rows.
#[must_use]
pub(crate) fn local_release_row<'a>(
    body: &'a Value,
    local_authority: Option<&str>,
) -> Option<&'a Value> {
    body.get("rows")?.as_array()?.iter().rev().find_map(|row| {
        let cur = row.get("current").unwrap_or(row);
        (cur.get("kind").and_then(Value::as_str) == Some("release")
            && is_local_row(row, cur, local_authority))
        .then_some(cur)
    })
}

/// Returns the last local host row (`kind == "release"` or `key == "host"`), ignoring any
/// replicated peer rows.
#[must_use]
pub(crate) fn local_host_row<'a>(
    body: &'a Value,
    local_authority: Option<&str>,
) -> Option<&'a Value> {
    body.get("rows")?.as_array()?.iter().rev().find_map(|row| {
        let cur = row.get("current").unwrap_or(row);
        let is_host = cur.get("kind").and_then(Value::as_str) == Some("release")
            || cur.get("key").and_then(Value::as_str) == Some("host");
        (is_host && is_local_row(row, cur, local_authority)).then_some(cur)
    })
}

/// Local host inventory metadata decoded strictly from the local `host` row (ignoring any
/// replicated peer rows in merged catalogue views).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LocalHostInventory {
    pub(crate) dev_override: Option<DevOverrideInfo>,
    pub(crate) return_to_channel_available: bool,
    pub(crate) return_to_channel_version: Option<String>,
    pub(crate) return_to_channel_manifest_digest: Option<String>,
    pub(crate) desktop_release_channel: Option<String>,
}

/// Extracts the daemon authority prefix from an `updates` View cursor (`<authority>:<epoch>:<seq>`).
#[must_use]
pub(crate) fn parse_cursor_authority(cursor: &str) -> Option<&str> {
    cursor.split(':').next().filter(|a| !a.is_empty())
}

/// Decodes all local-only inventory fields from the local `host` row.
#[must_use]
pub(crate) fn decode_local_host_inventory(
    body: &Value,
    local_authority: Option<&str>,
) -> LocalHostInventory {
    LocalHostInventory {
        dev_override: decode_dev_override(body, local_authority),
        return_to_channel_available: decode_return_to_channel_available(body, local_authority),
        return_to_channel_version: decode_return_to_channel_version(body, local_authority),
        return_to_channel_manifest_digest: decode_return_to_channel_manifest_digest(
            body,
            local_authority,
        ),
        desktop_release_channel: decode_desktop_release_channel(body, local_authority),
    }
}

/// Reads `pending_privileged` from the local host release row when explicitly present
/// (`Some(Some(cmd))` for true, `Some(None)` for explicit false, `None` when omitted).
#[must_use]
pub(crate) fn decode_pending_privileged(
    body: &Value,
    local_authority: Option<&str>,
    default_cmd: &str,
) -> Option<Option<String>> {
    let host = local_release_row(body, local_authority)?;
    let flag = host.get("pending_privileged")?.as_bool()?;
    if !flag {
        return Some(None);
    }
    let hint = host
        .get("privileged_hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|h| !h.is_empty());
    Some(Some(hint.unwrap_or(default_cmd).to_owned()))
}

/// Resolves the release channel to record in the desktop component receipt:
/// 1. Explicit signed channel from the local `clients["somewhere-desktop"]["channel"]`,
///    `manifest_channel`, or `catalog_channel` field (when reported by `swd`).
/// 2. Confirmed return manifest channel: active `dev_override.return_channel` (when it is a
///    signed release channel) and `return_to_channel_available == true`, since `swd` confirms
///    the accepted manifest matches `return_channel`.
/// 3. `host_channel` when it is already a signed release channel (`stable`, `beta`, `canary`).
/// 4. Active `dev_override.return_channel` when `host_channel` is not a signed channel
///    (e.g. `"local"`).
/// 5. Fallback to `host_channel` (normalized by `stage.rs` to `"stable"` when empty).
#[must_use]
pub(crate) fn resolve_desktop_channel(
    desktop_release_channel: Option<&str>,
    host_channel: &str,
    dev_override: Option<&DevOverrideInfo>,
    return_to_channel_available: bool,
) -> String {
    if let Some(ch) = desktop_release_channel
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| is_signed_release_channel(c))
    {
        return ch;
    }
    let active_return_channel = dev_override
        .filter(|ov| ov.active)
        .and_then(|ov| ov.return_channel.as_deref())
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| is_signed_release_channel(c));
    if return_to_channel_available && let Some(rc) = active_return_channel.clone() {
        return rc;
    }
    let host_ch = host_channel.trim().to_ascii_lowercase();
    if is_signed_release_channel(&host_ch) {
        return host_ch;
    }
    if let Some(rc) = active_return_channel {
        return rc;
    }
    host_ch
}

/// Decodes an explicit signed release channel for the desktop package from the local host row:
/// `clients["somewhere-desktop"]["channel"]`, then `manifest_channel`, then `catalog_channel`.
#[must_use]
pub(crate) fn decode_desktop_release_channel(
    body: &Value,
    local_authority: Option<&str>,
) -> Option<String> {
    let host = local_host_row(body, local_authority)?;
    let entry_channel = host
        .get("clients")
        .and_then(|c| c.get(crate::updates::CLIENT_KIND))
        .and_then(|e| e.get("channel"));
    [
        entry_channel,
        host.get("manifest_channel"),
        host.get("catalog_channel"),
    ]
    .into_iter()
    .find_map(|val| {
        non_empty_str(val)
            .map(|c| c.to_ascii_lowercase())
            .filter(|c| is_signed_release_channel(c))
    })
}

/// Decodes `dev_override` from the local `host` row when present.
#[must_use]
pub(crate) fn decode_dev_override(
    body: &Value,
    local_authority: Option<&str>,
) -> Option<DevOverrideInfo> {
    let host = local_host_row(body, local_authority)?;
    let obj = host.get("dev_override")?.as_object()?;
    Some(DevOverrideInfo {
        active: obj.get("active").and_then(Value::as_bool).unwrap_or(false),
        version: non_empty_str(obj.get("version")),
        commit: non_empty_str(obj.get("commit")).unwrap_or_default(),
        dirty: obj.get("dirty").and_then(Value::as_bool).unwrap_or(false),
        installed_at: non_empty_str(obj.get("installed_at")).unwrap_or_default(),
        return_channel: non_empty_str(obj.get("return_channel")),
    })
}

/// Decodes `return_to_channel_available` from the local `host` row.
#[must_use]
pub(crate) fn decode_return_to_channel_available(
    body: &Value,
    local_authority: Option<&str>,
) -> bool {
    local_host_row(body, local_authority)
        .and_then(|host| host.get("return_to_channel_available"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Decodes `return_to_channel_version` from the local `host` row.
#[must_use]
pub(crate) fn decode_return_to_channel_version(
    body: &Value,
    local_authority: Option<&str>,
) -> Option<String> {
    local_host_row(body, local_authority)
        .and_then(|host| non_empty_str(host.get("return_to_channel_version")))
}

/// Decodes `return_to_channel_manifest_digest` from the local `host` row.
#[must_use]
pub(crate) fn decode_return_to_channel_manifest_digest(
    body: &Value,
    local_authority: Option<&str>,
) -> Option<String> {
    local_host_row(body, local_authority)
        .and_then(|host| non_empty_str(host.get("return_to_channel_manifest_digest")))
}

/// Decodes all `component:*` rows from the `updates` View body, keeping the latest entry per
/// `(host, component)` sorted deterministically (local host first, then remote hosts).
#[must_use]
pub(crate) fn decode_components(
    body: &Value,
    local_authority: Option<&str>,
) -> Vec<InstalledComponentRow> {
    let Some(rows) = body.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut by_key = BTreeMap::new();
    for row in rows {
        let cur = row.get("current").unwrap_or(row);
        let key = cur.get("key").and_then(Value::as_str);
        let kind = cur.get("kind").and_then(Value::as_str);
        let is_component =
            kind == Some("component") || key.is_some_and(|k| k.starts_with("component:"));
        if !is_component {
            continue;
        }
        let component = non_empty_str(cur.get("component"))
            .or_else(|| {
                key.and_then(|k| k.strip_prefix("component:"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        if component.is_empty() {
            continue;
        }
        let host = row_owner(row, cur).filter(|h| {
            !h.eq_ignore_ascii_case("local") && local_authority.is_none_or(|auth| h != auth)
        });
        let dev_override = cur
            .get("dev_override")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = match non_empty_str(cur.get("state")) {
            Some(raw) => ComponentState::from_wire(&raw),
            None if dev_override => ComponentState::DevOverride,
            None => ComponentState::Ok,
        };
        by_key.insert(
            (host.clone(), component.clone()),
            InstalledComponentRow {
                host,
                component,
                version: non_empty_str(cur.get("version")).unwrap_or_default(),
                commit: non_empty_str(cur.get("commit")).unwrap_or_default(),
                channel: non_empty_str(cur.get("channel")).unwrap_or_default(),
                dev_override,
                state,
                installed_path: non_empty_str(cur.get("installed_path")).unwrap_or_default(),
                shadow_path: non_empty_str(cur.get("shadow_path")),
                service_unit: non_empty_str(cur.get("service_unit")),
                detail: non_empty_str(cur.get("detail")),
            },
        );
    }
    by_key.into_values().collect()
}

/// Counts actionable component warnings (`restart_pending` and `path_shadow`).
/// `dev_override` and `ok` are intentionally excluded.
#[must_use]
pub(crate) fn warning_count(components: &[InstalledComponentRow]) -> usize {
    components.iter().filter(|c| c.state.is_warning()).count()
}

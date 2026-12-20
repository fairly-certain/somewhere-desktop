//! Human-readable display formatters, capability titles, and status normalization.

/// Maps a machine lifecycle capability name to `(short_pill, title_gerund)` in Sentence case.
#[must_use]
pub(crate) fn machine_transition_verb(capability: &str) -> (&'static str, &'static str) {
    match capability {
        sw_names::MACHINE_START_V1 => ("Starting…", "Starting"),
        sw_names::MACHINE_STOP_V1 => ("Stopping…", "Stopping"),
        sw_names::MACHINE_REFRESH_V1 => ("Refreshing…", "Refreshing"),
        sw_names::MACHINE_PROVISION_V1 => ("Provisioning…", "Provisioning"),
        sw_names::MACHINE_CHECKPOINT_V1 => ("Checkpointing…", "Checkpointing"),
        sw_names::MACHINE_REVERT_V1 => ("Reverting…", "Reverting"),
        sw_names::MACHINE_DELETE_V1 => ("Deleting…", "Deleting"),
        sw_names::MACHINE_CREATE_V1 => ("Creating…", "Creating"),
        _ => ("Working…", "Running"),
    }
}

/// Maps a VPN capability name to `(short_pill, title_gerund)` in Sentence case.
#[must_use]
pub(crate) fn vpn_transition_verb(capability: &str) -> (&'static str, &'static str) {
    match capability {
        sw_names::VPN_PROFILE_CONNECT_V1 => ("Connecting…", "Connecting VPN profile"),
        sw_names::VPN_PROFILE_DISCONNECT_V1 => ("Disconnecting…", "Disconnecting VPN profile"),
        sw_names::VPN_PROFILE_UPSERT_V1 => ("Saving…", "Saving VPN profile"),
        sw_names::VPN_PROFILE_DELETE_V1 => ("Deleting…", "Deleting VPN profile"),
        sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1 => ("Switching…", "Switching default VPN"),
        sw_names::VPN_PROFILES_OBSERVE_V1 => ("Refreshing…", "Refreshing VPN profiles"),
        sw_names::VPN_PROFILES_DISCOVER_V1 => ("Scanning…", "Scanning existing VPN configs"),
        sw_names::VPN_GATEWAY_RECONCILE_V1 => ("Reconciling…", "Reconciling Tailscale Split DNS"),
        crate::vpn_gateway_setup::CAP_VPN_GATEWAY_VERIFY => {
            ("Verifying…", "Verifying Split-Tunnel Gateway")
        }
        sw_names::VPN_PACKS_OBSERVE_V1 => ("Refreshing…", "Refreshing VPN packs"),
        _ => ("Working…", "Running VPN action"),
    }
}

/// Returns a plain-language heading for a capability slug (never leaking raw `.v1` to primary titles).
#[must_use]
pub(crate) fn human_capability_title(capability: &str) -> &'static str {
    match capability {
        sw_names::KERNEL_DAEMON_ENROLL_V1 => "Device connection",
        sw_names::UPDATES_CLIENT_REGISTER_V1 => "Update notifications",
        sw_names::MACHINE_START_V1 => "Start machine",
        sw_names::MACHINE_STOP_V1 => "Stop machine",
        sw_names::MACHINE_REFRESH_V1 => "Refresh machine",
        sw_names::MACHINE_PROVISION_V1 => "Provision machine",
        sw_names::MACHINE_CHECKPOINT_V1 => "Checkpoint machine",
        sw_names::MACHINE_REVERT_V1 => "Revert machine",
        sw_names::MACHINE_DELETE_V1 => "Delete machine",
        sw_names::MACHINE_CREATE_V1 => "Create machine",
        sw_names::MACHINE_FORWARD_V1 => "Forward port",
        sw_names::MACHINE_PROXY_STATUS_V1 => "Check web proxy",
        sw_names::INGRESS_OBSERVE_V1 => "Refresh ingress endpoints",
        sw_names::INGRESS_PIN_V1 => "Pin localhost port",
        sw_names::INGRESS_UNPIN_V1 => "Unpin localhost port",
        sw_names::INGRESS_SHARE_V1 => "Share service over HTTPS",
        sw_names::INGRESS_FORK_SHARE_V1 => "Fork and share service",
        sw_names::INGRESS_REVOKE_V1 => "Revoke HTTPS share",
        sw_names::INGRESS_GRANT_V1 => "Issue agent browser grant",
        sw_names::INGRESS_GRANT_REVOKE_V1 => "Revoke agent browser grant",
        sw_names::INGRESS_PERSONAS_OBSERVE_V1 => "Refresh dev SSO personas",
        sw_names::INGRESS_PERSONA_SET_V1 => "Set dev SSO persona",
        sw_names::INGRESS_PERSONA_CLEAR_V1 => "Clear dev SSO persona",
        sw_names::INVENTORY_OBSERVE_V1 => "Refresh fleet inventory",
        sw_names::VPN_PROFILE_CONNECT_V1 => "Connect VPN profile",
        sw_names::VPN_PROFILE_DISCONNECT_V1 => "Disconnect VPN profile",
        sw_names::VPN_PROFILE_UPSERT_V1 => "Save VPN profile",
        sw_names::VPN_PROFILE_DELETE_V1 => "Delete VPN profile",
        sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1 => "Switch default VPN",
        sw_names::VPN_PROFILES_OBSERVE_V1 => "Refresh VPN profiles",
        sw_names::VPN_PROFILES_DISCOVER_V1 => "Scan existing VPN configs",
        sw_names::VPN_GATEWAY_RECONCILE_V1 => "Reconcile Split DNS",
        crate::vpn_gateway_setup::CAP_VPN_GATEWAY_VERIFY => "Verify Split-Tunnel Gateway",
        sw_names::VPN_PACKS_OBSERVE_V1 => "Refresh VPN packs",
        sw_names::READINESS_CHECK_DAEMON_V1 => "Check daemon readiness",
        sw_names::READINESS_CHECK_MACHINE_V1 => "Check machine readiness",
        _ => "Daemon action",
    }
}

/// True when a capability is destructive or high-impact and warrants danger styling / extra caution.
#[must_use]
pub(crate) fn is_destructive_capability(capability: &str) -> bool {
    capability.contains(".delete.")
        || capability.contains(".revert.")
        || capability.contains(".revoke.")
}

/// True when an Operation capability supports meaningful daemon Undo in the Operations view.
#[must_use]
pub(crate) fn is_undoable_capability(capability: &str) -> bool {
    matches!(
        capability,
        sw_names::MACHINE_START_V1 | sw_names::MACHINE_STOP_V1
    )
}

/// Formats a raw wire status string into consistent Sentence case for pills.
#[must_use]
pub(crate) fn format_status_pill(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "running" => "Running".into(),
        "stopped" => "Stopped".into(),
        "succeeded" => "Succeeded".into(),
        "failed" => "Failed".into(),
        "faulted" => "Faulted".into(),
        "accepted" => "Accepted".into(),
        "waiting" => "Waiting".into(),
        "completing" => "Completing".into(),
        "cancelled" => "Cancelled".into(),
        "outcome_unknown" => "Unknown outcome".into(),
        "ok" => "OK".into(),
        "connected" => "Connected".into(),
        "disconnected" => "Disconnected".into(),
        "off" => "Off".into(),
        "" => "Unknown".into(),
        _ => {
            let mut chars = raw.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Unknown".into(),
            }
        }
    }
}

/// Formats singular/plural count labels cleanly (`"1 resource"` vs `"2 resources"`).
#[must_use]
pub(crate) fn format_count(count: u64, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

/// Rounds a finite RTT value (ms) to tenths using the same convention as [`format_rtt_ms`].
#[must_use]
pub(crate) fn quantise_rtt_tenths(rtt_ms: f64) -> Option<i64> {
    rtt_ms.is_finite().then(|| (rtt_ms * 10.0).round() as i64)
}

/// Formats round-trip latency in milliseconds from [`quantise_rtt_tenths`] so displayed
/// text and `TelemetryDigest` equality agree on every halfway value (e.g. `2.25` vs `2.26`).
#[must_use]
pub(crate) fn format_rtt_ms(rtt_ms: f64) -> String {
    quantise_rtt_tenths(rtt_ms).map_or_else(
        || "—".into(),
        |tenths| {
            let sign = if tenths < 0 { "-" } else { "" };
            let abs = tenths.unsigned_abs();
            format!("{sign}{}.{} ms", abs / 10, abs % 10)
        },
    )
}

/// Formats a byte count with binary units (`"512 B"`, `"1.5 MiB"`).
#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = UNITS[0];
    for next in &UNITS[1..] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

/// Formats cache age in human-readable form for the offline read-only banner.
#[must_use]
pub(crate) fn format_age_ms(age_ms: u64) -> String {
    let secs = age_ms / 1000;
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m {}s ago", secs / 60, secs % 60)
    } else {
        format!("{}h {}m ago", secs / 3600, (secs % 3600) / 60)
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "display-only relative deadline formatting in desktop UI"
)]
fn now_utc_secs() -> Option<i64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// Formats an ISO-8601 UTC deadline (`YYYY-MM-DDTHH:MM:SSZ`) into `(label, is_expired)`.
///
/// In live daemon sessions (`live_mode = true`), any elapsed deadline is explicitly labelled
/// `"Expired"` rather than falling back to the original window duration.
#[must_use]
pub(crate) fn format_deadline_label(
    deadline: &str,
    asked_at: &str,
    live_mode: bool,
) -> (String, bool) {
    let parsed_deadline = parse_iso8601_utc(deadline);
    let now_secs = now_utc_secs();

    if let (Some(dl), Some(now)) = (parsed_deadline, now_secs) {
        let diff = dl - now;
        if diff <= 0 && live_mode {
            return ("Expired".into(), true);
        }
        if diff > 0 && diff < 86_400 {
            return (
                format!("Expires in {}", format_duration_secs(diff as u64)),
                false,
            );
        }
        if let Some(asked) = parse_iso8601_utc(asked_at) {
            let window = dl - asked;
            if window > 0 && window < 86_400 {
                return (
                    format!("{} window", format_duration_secs(window as u64)),
                    false,
                );
            }
        }
    }
    if let Some((_, time_part)) = deadline.split_once('T') {
        return (
            format!("Deadline {}", time_part.trim_end_matches('Z')),
            false,
        );
    }
    (format!("Deadline {deadline}"), false)
}

/// Formats a daemon build stamp for display, removing a trailing duplicate short commit hash
/// when the version already ends with `-<commit>` (e.g.
/// `swd dev-20261218T235130Z-37fd0e26 37fd0e26` -> `swd dev-20261218T235130Z-37fd0e26`).
#[must_use]
pub(crate) fn format_daemon_build_display(raw: &str) -> String {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() == 3 {
        let (bin, version, commit) = (parts[0], parts[1], parts[2]);
        if !commit.is_empty() && version.ends_with(&format!("-{commit}")) {
            return format!("{bin} {version}");
        }
    }
    trimmed.to_owned()
}

/// Maps a single raw operation lifecycle stage to a concise human-readable label.
#[must_use]
pub(crate) fn format_operation_stage(raw: &str) -> Option<String> {
    let label = match raw.trim().to_ascii_lowercase().as_str() {
        "" | "note" | "resnapshot" => return None,
        "accepted" => "Accepted",
        "intent" | "queued" => "Queued",
        "waiting" => "Awaiting approval",
        "admitted" => "Scheduled",
        "effect_begun" | "running" => "Running",
        "completing" => "Finishing",
        "receipt" => "Confirmed",
        "result" => "Result ready",
        "published" => "Published",
        "settled" => "Done",
        "succeeded" => "Succeeded",
        "failed" => "Failed",
        "faulted" => "Faulted",
        "cancelled" => "Cancelled",
        "outcome_unknown" => "Unknown outcome",
        other => {
            let clean = other.replace('_', " ");
            let mut chars = clean.chars();
            return chars
                .next()
                .map(|first| format!("{}{}", first.to_uppercase(), chars.as_str()));
        }
    };
    Some(label.into())
}

/// Formats an operation's lifecycle stages for Activity display, hiding internal journal
/// plumbing (`admitted`, `receipt`, `result`, `published`, `note`, `resnapshot`) whenever
/// user-facing stages are present, and deduplicating consecutive identical labels.
#[must_use]
pub(crate) fn format_operation_stages(stages: &[String]) -> String {
    let has_user_stage = stages.iter().any(|s| {
        !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "" | "admitted" | "receipt" | "result" | "published" | "note" | "resnapshot"
        )
    });
    let mut out: Vec<String> = Vec::new();
    for raw in stages {
        let lower = raw.trim().to_ascii_lowercase();
        if has_user_stage
            && matches!(
                lower.as_str(),
                "admitted" | "receipt" | "result" | "published"
            )
        {
            continue;
        }
        if let Some(label) = format_operation_stage(raw)
            && out.last() != Some(&label)
        {
            out.push(label);
        }
    }
    out.join(" → ")
}

#[must_use]
fn format_duration_secs(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[must_use]
fn parse_iso8601_utc(raw: &str) -> Option<i64> {
    let trimmed = raw.trim().strip_suffix('Z')?;
    let (date, time) = trimmed.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time_main = time.split('.').next()?;
    let mut t = time_main.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::{format_daemon_build_display, format_operation_stages};

    #[test]
    fn daemon_build_display_deduplicates_matching_commit_suffix() {
        assert_eq!(
            format_daemon_build_display("swd dev-20261218T235130Z-37fd0e26 37fd0e26"),
            "swd dev-20261218T235130Z-37fd0e26"
        );
        assert_eq!(
            format_daemon_build_display("swd 0.1.0 abc1234"),
            "swd 0.1.0 abc1234"
        );
        assert_eq!(format_daemon_build_display("unknown"), "unknown");
    }

    #[test]
    fn operation_stages_hide_internal_journal_plumbing_and_deduplicate() {
        let raw: Vec<String> = [
            "waiting",
            "admitted",
            "effect_begun",
            "receipt",
            "result",
            "published",
            "settled",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            format_operation_stages(&raw),
            "Awaiting approval → Running → Done"
        );

        let only_internal = vec!["admitted".to_owned()];
        assert_eq!(format_operation_stages(&only_internal), "Scheduled");

        let repeated = vec![
            "accepted".to_owned(),
            "running".to_owned(),
            "effect_begun".to_owned(),
        ];
        assert_eq!(format_operation_stages(&repeated), "Accepted → Running");
    }
}

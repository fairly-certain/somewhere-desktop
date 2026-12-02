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
        sw_names::VPN_CONNECT_V1 => ("Connecting…", "Connecting to work VPN"),
        sw_names::VPN_PROFILE_CONNECT_V1 => ("Connecting…", "Connecting VPN profile"),
        sw_names::VPN_PROFILE_DISCONNECT_V1 => ("Disconnecting…", "Disconnecting VPN profile"),
        sw_names::VPN_PROFILE_UPSERT_V1 => ("Saving…", "Saving VPN profile"),
        sw_names::VPN_PROFILE_DELETE_V1 => ("Deleting…", "Deleting VPN profile"),
        sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1 => ("Switching…", "Switching default VPN"),
        sw_names::VPN_PROFILES_OBSERVE_V1 => ("Refreshing…", "Refreshing VPN profiles"),
        sw_names::VPN_PROFILES_DISCOVER_V1 => ("Scanning…", "Scanning existing VPN configs"),
        sw_names::VPN_DISCONNECT_V1 => ("Disconnecting…", "Disconnecting work VPN"),
        sw_names::VPN_ON_V1 => ("Enabling…", "Enabling host VPN routing"),
        sw_names::VPN_OFF_V1 => ("Pausing…", "Pausing host VPN routing"),
        sw_names::VPN_OBSERVE_V1 => ("Refreshing…", "Checking VPN status"),
        sw_names::VPN_SETUP_V1 => ("Setting up…", "Running VPN setup"),
        sw_names::VPN_GATEWAY_STATUS_V1 => ("Checking…", "Checking gateway status"),
        sw_names::VPN_USE_V1 => ("Switching…", "Switching VPN placement"),
        sw_names::VPN_CLIENT_GUARD_V1 => ("Verifying…", "Verifying host resolver guard"),
        sw_names::VPN_RULE_CHANGE_V1 => ("Updating…", "Updating VPN rule"),
        _ => ("Working…", "Running VPN action"),
    }
}

/// Returns a plain-language heading for a capability slug (never leaking raw `.v1` to primary titles).
#[must_use]
pub(crate) fn human_capability_title(capability: &str) -> &'static str {
    match capability {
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
        sw_names::VPN_CONNECT_V1 => "Connect work VPN",
        sw_names::VPN_PROFILE_CONNECT_V1 => "Connect VPN profile",
        sw_names::VPN_PROFILE_DISCONNECT_V1 => "Disconnect VPN profile",
        sw_names::VPN_PROFILE_UPSERT_V1 => "Save VPN profile",
        sw_names::VPN_PROFILE_DELETE_V1 => "Delete VPN profile",
        sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1 => "Switch default VPN",
        sw_names::VPN_PROFILES_OBSERVE_V1 => "Refresh VPN profiles",
        sw_names::VPN_PROFILES_DISCOVER_V1 => "Scan existing VPN configs",
        sw_names::VPN_DISCONNECT_V1 => "Disconnect work VPN",
        sw_names::VPN_ON_V1 => "Enable host VPN routing",
        sw_names::VPN_OFF_V1 => "Pause host VPN routing",
        sw_names::VPN_OBSERVE_V1 => "Refresh VPN status",
        sw_names::VPN_RULE_CHANGE_V1 => "Update VPN hostname rule",
        sw_names::VPN_SETUP_V1 => "Run VPN setup",
        sw_names::VPN_GATEWAY_STATUS_V1 => "Check VPN gateway",
        sw_names::VPN_USE_V1 => "Switch VPN placement",
        sw_names::VPN_CLIENT_GUARD_V1 => "Verify host resolver",
        sw_names::READINESS_CHECK_DAEMON_V1 => "Check daemon readiness",
        sw_names::READINESS_CHECK_MACHINE_V1 => "Check machine readiness",
        sw_names::READINESS_CHECK_VPN_V1 => "Check VPN readiness",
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
        sw_names::VPN_RULE_CHANGE_V1
            | sw_names::VPN_ON_V1
            | sw_names::VPN_OFF_V1
            | sw_names::VPN_USE_V1
            | sw_names::MACHINE_START_V1
            | sw_names::MACHINE_STOP_V1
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

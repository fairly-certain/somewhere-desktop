//! Human-friendly error formatting and recovery hints for daemon/CLI failures.
//!
//! Translates raw daemon messages, JSON error bodies, and CLI log lines into
//! calm, actionable copy so humans never have to parse `[ERROR]` timestamps or
//! HTTP 502 JSON payloads.

/// Strips `[ERROR] YYYY/MM/DD HH:MM:SS ` prefixes emitted by Go CLIs (such as `op`).
#[must_use]
pub(crate) fn strip_cli_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(rest) = trimmed
        .strip_prefix("[ERROR]")
        .or_else(|| trimmed.strip_prefix("[WARN]"))
    else {
        return trimmed.to_owned();
    };
    let rest = rest.trim_start();
    let bytes = rest.as_bytes();
    if bytes.len() >= 20
        && bytes[4] == b'/'
        && bytes[7] == b'/'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes[16] == b':'
    {
        return rest[19..].trim_start().to_owned();
    }
    rest.to_owned()
}

/// Unwraps raw `multi-vpn up failed (502): {"error":"..."}` payloads from older daemons.
#[must_use]
fn unwrap_embedded_json_error(raw: &str) -> String {
    let stripped = raw
        .trim()
        .strip_prefix("The VPN gateway refused:")
        .map_or(raw.trim(), str::trim);
    if let Some(brace) = stripped.find('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&stripped[brace..])
        && let Some(msg) = val
            .get("error")
            .and_then(|e| {
                e.as_str()
                    .or_else(|| e.get("message").and_then(serde_json::Value::as_str))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return msg.to_owned();
    }
    stripped.to_owned()
}

/// Formats any daemon/operation failure into clear human-readable text with a recovery hint.
#[must_use]
pub(crate) fn format_human_error(raw: &str, reason: Option<&str>) -> String {
    let clean = strip_cli_prefix(&unwrap_embedded_json_error(raw));
    let lower = clean.to_ascii_lowercase();

    if lower.contains("openvpn") && lower.contains("not found") {
        return "OpenVPN was not found by the VPN helper. Install OpenVPN (`brew install openvpn`) and refresh the helper (`sw admin vpn multi-helper install`).".into();
    }
    if lower.contains("no accounts configured for use with 1password")
        || lower.contains("no account found for filter")
        || lower.contains("account is not signed in")
    {
        return "1Password CLI isn't authorized yet. Open 1Password → Settings → Developer → enable \"Integrate with 1Password CLI\" (restart 1Password if an update is pending), then retry.".into();
    }
    if lower.contains("did not start: an account names an environment variable")
        || (lower.contains("tailscale-dns-oauth") && lower.contains("not configured"))
        || reason == Some("SW_SECRET_BINDING_NOT_FOUND")
    {
        return "A required secret binding isn't set up yet. Open Secrets to connect a vault and bind the secret, then retry.".into();
    }
    if lower.contains("is still referenced by one or more bindings") {
        return "This vault is still used by saved secrets. Unbind those secrets first, then remove the vault.".into();
    }
    if lower.contains("stop it first, or delete it with force") {
        return "This machine is still running. Stop it first or confirm Stop & Delete.".into();
    }
    if reason == Some("SW_VPN_HELPER_UPGRADE_REQUIRED")
        || lower.contains("sw_vpn_helper_upgrade_required")
    {
        return "Your privileged VPN helper needs a one-time upgrade to v2. Run in Terminal: sw admin vpn multi-helper install".into();
    }
    if reason == Some("SW_VPN_SPLIT_DNS_CONFLICT") {
        return format!(
            "Tailscale Split DNS conflict: {clean}. Inspect Tailscale DNS or explicitly adopt the domain before overwriting."
        );
    }
    if reason == Some("SW_VPN_BRIDGE_NOT_READY") {
        return "The local Split-Tunnel Gateway bridge doesn't have a Tailscale IP yet. Finish Tailscale OAuth setup (or wait a few seconds) and retry.".into();
    }
    if reason == Some("SW_VPN_INVALID_DOMAIN") {
        return format!("Invalid Split DNS domain: {clean}");
    }
    if reason == Some("SW_VPN_ROUTE_UNAPPROVED") {
        return "The gateway's synthetic subnet (198.18.0.0/16) isn't approved in Tailscale yet. Add the 2-line ACL snippet or approve the route in Tailscale Admin.".into();
    }
    if reason == Some("SW_VPN_OS_DNS_HIJACKED") || lower.contains("sw_vpn_os_dns_hijacked") {
        return "Your OS DNS resolver has a higher-priority non-Tailscale entry overriding Tailscale Split DNS. Remove the conflicting DNS resolver or VPN override, then re-run Verify.".into();
    }
    if reason == Some("SW_VPN_DNS_BYPASSED") || lower.contains("sw_vpn_dns_bypassed") {
        return "Native OS DNS resolved a work domain to a public IP instead of the gateway's synthetic prefix (198.18.0.0/16). Reconcile Split DNS and ensure Tailscale DNS is enabled.".into();
    }
    if reason == Some("SW_VPN_TUNNEL_BLACKHOLE") || lower.contains("sw_vpn_tunnel_blackhole") {
        return "The work domain resolved to the gateway, but the TLS connection through the VPN tunnel timed out. Reconnect the work VPN profile and re-run Verify.".into();
    }
    if reason == Some("SW_VPN_UNBOUND_EGRESS") || lower.contains("sw_vpn_unbound_egress") {
        return "The VPN is connected, but its tunnel interface or scoped route is missing. Protected traffic was refused to prevent a leak — reconnect the VPN profile and retry.".into();
    }
    if reason == Some("SW_VPN_PROFILE_UNAVAILABLE") || lower.contains("sw_vpn_profile_unavailable")
    {
        return "The VPN profile owning that work domain is disconnected. Somewhere refused to fail over to another profile — reconnect that VPN profile and retry.".into();
    }
    if lower.contains("sw_vpn_ovpn_directive_denied") {
        return format!(
            "This .ovpn file contains a directive blocked by the root VPN helper allowlist: {clean}"
        );
    }
    if reason == Some("SW_INTERACTIVE_ONLY") {
        return "Storing a secret requires a direct interactive action from you in Somewhere Desktop or `sw secrets store`.".into();
    }
    if reason == Some("SW_INGRESS_PORT_PINNED") {
        return "Another machine already holds that localhost port. Unpin the other machine first or use the *.sw.localhost URL.".into();
    }
    if reason == Some("SW_DEVICE_SCREEN_STOP_PARTIAL")
        || lower.contains("remote screen-sharing stop failed for")
    {
        let inner = clean
            .rfind("): ")
            .map(|i| clean[i + 3..].trim())
            .filter(|s| !s.is_empty());
        if let Some(detail) = inner {
            let dl = detail.to_ascii_lowercase();
            if dl.contains("does not own active screen-sharing session")
                || dl.contains("already inactive")
            {
                return "The other device had already ended the screen-sharing session.".into();
            }
            return format!(
                "The other device didn't confirm it stopped sharing ({detail}). It may already have ended. Retry, or stop sharing on that device."
            );
        }
        return "The other device didn't confirm it stopped sharing. It may already have ended. Retry, or stop sharing on that device.".into();
    }
    if clean.is_empty() {
        return match reason {
            Some(r) => format!("Operation failed ({r}). Open Activity for details."),
            None => "Operation failed. Open Activity for details.".into(),
        };
    }
    clean
}

/// Formats a `sw_client_core::CoreError` into `(human_message, raw_detail)` so alerts show calm,
/// jargon-free copy while the Copy button retains full wire diagnostics (`code`, `reason`, IDs).
#[must_use]
pub(crate) fn format_core_error(action: &str, err: &sw_client_core::CoreError) -> (String, String) {
    let raw = format!("{action}: {err}");
    match err {
        sw_client_core::CoreError::Refused {
            reason, message, ..
        } => {
            let human = format_human_error(message, reason.as_deref());
            (format!("{action}: {human}"), raw)
        }
        _ => (raw.clone(), raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_op_log_prefix_and_unwraps_502_json() {
        assert_eq!(
            strip_cli_prefix("[ERROR] 2026/12/04 10:52:33 no account found for filter"),
            "no account found for filter"
        );
        let vpn_err = format_human_error(
            r#"The VPN gateway refused: multi-vpn up failed (502): {"error":"vpn \"work\": openvpn binary not found on PATH"}"#,
            Some("SW_VPN_CONTROL"),
        );
        assert!(vpn_err.contains("OpenVPN"));
        assert!(!vpn_err.contains("502"));
        assert!(!vpn_err.contains("{\"error\""));

        let op_err = format_human_error(
            "[ERROR] 2026/12/04 10:52:33 no account found for filter",
            Some("SW_SECRET_PROVIDER_UNAVAILABLE"),
        );
        assert!(op_err.contains("Integrate with 1Password CLI"));
        assert!(!op_err.contains("[ERROR]"));

        let helper_err = format_human_error(
            "SW_VPN_HELPER_UPGRADE_REQUIRED: legacy v1",
            Some("SW_VPN_HELPER_UPGRADE_REQUIRED"),
        );
        assert!(helper_err.contains("sw admin vpn multi-helper install"));
        assert!(!helper_err.contains("sudo sw "));

        let bridge_err = format_human_error("no ip", Some("SW_VPN_BRIDGE_NOT_READY"));
        assert!(bridge_err.contains("Tailscale IP"));

        let hijacked = format_human_error("dns order", Some("SW_VPN_OS_DNS_HIJACKED"));
        assert!(hijacked.contains("non-Tailscale"));

        let bypassed = format_human_error("public ip", Some("SW_VPN_DNS_BYPASSED"));
        assert!(bypassed.contains("public IP"));

        let blackhole = format_human_error("tls timeout", Some("SW_VPN_TUNNEL_BLACKHOLE"));
        assert!(blackhole.contains("TLS connection"));

        let unbound = format_human_error("no utun", Some("SW_VPN_UNBOUND_EGRESS"));
        assert!(unbound.contains("prevent a leak"));

        let unavailable = format_human_error("down", Some("SW_VPN_PROFILE_UNAVAILABLE"));
        assert!(unavailable.contains("fail over"));
    }

    #[test]
    fn humanises_screen_stop_partial_without_leaking_wire_codes_or_ids() {
        let hex64 = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let uuid = "screen-550e8400-e29b-41d4-a716-446655440000";
        let raw_msg = format!(
            "remote screen-sharing stop failed for {hex64} ({uuid}): Nobody answered the ask before its deadline, so it is denied."
        );
        let core_err = sw_client_core::CoreError::Refused {
            status: 403,
            code: "decision-denied".into(),
            reason: Some("SW_DEVICE_SCREEN_STOP_PARTIAL".into()),
            message: raw_msg.clone(),
            hint: None,
            body: String::new(),
        };
        let (human, raw) = format_core_error("Couldn't stop screen sharing", &core_err);
        assert!(
            !human.contains("decision-denied"),
            "must strip wire code: {human}"
        );
        assert!(!human.contains(hex64), "must strip daemon/hex ID: {human}");
        assert!(!human.contains(uuid), "must strip session UUID: {human}");
        assert!(
            human.matches("failed").count() <= 1,
            "must not repeat 'failed': {human}"
        );
        assert!(
            human.contains("Nobody answered the ask before its deadline"),
            "must preserve inner reason: {human}"
        );
        assert!(raw.contains("decision-denied") && raw.contains(hex64) && raw.contains(uuid));
    }
}

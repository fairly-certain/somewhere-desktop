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
        return "OpenVPN was not found by the VPN helper. Install OpenVPN (`brew install openvpn`) and refresh the helper (`sudo sw admin vpn multi-helper install`).".into();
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
    if reason == Some("SW_INGRESS_PORT_PINNED") {
        return "Another machine already holds that localhost port. Unpin the other machine first or use the *.sw.localhost URL.".into();
    }
    if clean.is_empty() {
        return match reason {
            Some(r) => format!("Operation failed ({r}). Open Activity for details."),
            None => "Operation failed. Open Activity for details.".into(),
        };
    }
    clean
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
    }
}

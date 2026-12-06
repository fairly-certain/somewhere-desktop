//! Single-paste Tailscale OAuth setup state (`secrets.store.v1`), live capability
//! verification (`vpn.gateway.verify.v1`), and tagged gateway re-authentication.

use std::fmt;

use rune::TextEdit;
use serde_json::Value;

use crate::backend::BackendCommand;
use crate::state::AppState;

pub(crate) const CAP_VPN_GATEWAY_VERIFY: &str = "vpn.gateway.verify.v1";
pub(crate) const CAP_SECRETS_STORE: &str = "secrets.store.v1";

/// Wrapper that keeps an ephemeral in-memory pasted secret out of `Debug` output.
#[derive(Clone, Default)]
pub(crate) struct RedactedSecret(Option<String>);

impl RedactedSecret {
    pub(crate) fn set(&mut self, value: String) {
        self.0 = Some(value);
    }

    pub(crate) fn take(&mut self) -> Option<String> {
        self.0.take()
    }

    #[must_use]
    pub(crate) fn is_some(&self) -> bool {
        self.0.is_some()
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_some() {
            f.write_str("RedactedSecret([REDACTED])")
        } else {
            f.write_str("RedactedSecret(None)")
        }
    }
}

/// One capability check row returned by `vpn.gateway.verify.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GatewayCapabilityCheckItem {
    pub(crate) capability: String,
    pub(crate) state: String,
    pub(crate) detail: String,
    pub(crate) fix: Option<String>,
}

/// Live verification report decoded from `vpn.gateway.verify.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GatewayVerifyReportItem {
    pub(crate) ok: bool,
    pub(crate) helper_protocol: u32,
    pub(crate) helper_warning: Option<String>,
    pub(crate) gateway_ip: Option<String>,
    pub(crate) advertised_prefix: Option<String>,
    pub(crate) capabilities: Vec<GatewayCapabilityCheckItem>,
    pub(crate) next_action: Option<String>,
}

/// Local UI state for the 2-step Tailscale OAuth setup wizard and live verify checklist.
#[derive(Debug, Clone, Default)]
pub(crate) struct VpnGatewaySetupState {
    /// `0` = Step 1 of 2 (ACL Tags), `1` = Step 2 of 2 (Paste OAuth Secret).
    pub(crate) wizard_step: u8,
    pub(crate) wizard_open: bool,
    pub(crate) oauth_paste_input: TextEdit,
    pub(crate) oauth_paste_error: Option<String>,
    pub(crate) pending_oauth_secret: RedactedSecret,
    pub(crate) pending_store_op_id: Option<String>,
    pub(crate) pending_store_binding: Option<String>,
    pub(crate) verify_after_store: bool,
    pub(crate) verify_report: Option<GatewayVerifyReportItem>,
}

impl VpnGatewaySetupState {
    /// Clears any staged secret and pending store correlation on terminal settlement or error.
    pub(crate) fn clear_pending_store(&mut self) {
        let _ = self.pending_oauth_secret.take();
        self.pending_store_op_id = None;
        self.pending_store_binding = None;
        self.verify_after_store = false;
    }
}

/// Validates a pasted Tailscale OAuth secret locally before sending it to `swd`, giving
/// immediate actionable guidance if the user pasted a `tskey-api-` or `tskey-auth-` key.
pub(crate) fn validate_tailscale_oauth_paste(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Paste your Tailscale OAuth client secret (`tskey-client-...`).".into());
    }
    if trimmed == "[REDACTED]" {
        return Err("Refusing to store literal '[REDACTED]'.".into());
    }
    if trimmed.starts_with("tskey-api-") {
        return Err(
            "That looks like a personal Tailscale API key (`tskey-api-`), which expires in 90 days. Create an OAuth client in Tailscale Admin → Settings → Trust credentials instead (`tskey-client-...`)."
                .into(),
        );
    }
    if trimmed.starts_with("tskey-auth-") {
        return Err(
            "That looks like a single-use Tailscale auth key (`tskey-auth-`), not an OAuth client secret (`tskey-client-...`)."
                .into(),
        );
    }
    if let Some((cid, csec)) = trimmed.split_once(':')
        && !cid.trim().is_empty()
        && !csec.trim().is_empty()
    {
        return Ok(trimmed.to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("tskey-client-")
        && let Some((id_part, sec_part)) = rest.split_once('-')
        && !id_part.is_empty()
        && !sec_part.is_empty()
    {
        return Ok(trimmed.to_owned());
    }
    Err(
        "Expected a Tailscale OAuth client secret starting with `tskey-client-` (or `client_id:client_secret`)."
            .into(),
    )
}

#[must_use]
pub(crate) fn decode_gateway_verify_result(res: &Value) -> Option<GatewayVerifyReportItem> {
    let str_opt = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let capabilities = res
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    Some(GatewayCapabilityCheckItem {
                        capability: str_opt(c, "capability")?,
                        state: str_opt(c, "state").unwrap_or_else(|| "warn".into()),
                        detail: str_opt(c, "detail").unwrap_or_default(),
                        fix: str_opt(c, "fix"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(GatewayVerifyReportItem {
        ok: res.get("ok").and_then(Value::as_bool).unwrap_or(false),
        helper_protocol: res
            .get("helper_protocol")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        helper_warning: str_opt(res, "helper_warning"),
        gateway_ip: str_opt(res, "gateway_ip"),
        advertised_prefix: str_opt(res, "advertised_prefix"),
        capabilities,
        next_action: str_opt(res, "next_action"),
    })
}

impl AppState {
    pub(crate) fn submit_vpn_gateway_verify(&mut self) {
        let mut payload = serde_json::json!({});
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        self.submit_intent(
            CAP_VPN_GATEWAY_VERIFY,
            payload.to_string(),
            "Verify Split-Tunnel Gateway",
            None,
            None,
        );
    }

    pub(crate) fn submit_vpn_gateway_reauth_tagged(&mut self) {
        let mut payload = serde_json::json!({
            "placement": self.vpn_gateway.placement,
            "reauthenticate_tagged": true,
        });
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        self.submit_intent(
            crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE,
            payload.to_string(),
            "Convert gateway node to tag:sw-vpn-gw",
            None,
            None,
        );
    }

    /// Validates the pasted `tskey-client-...` secret, clears the input immediately, submits
    /// `secrets.store.v1`, and stages the secret in memory solely to answer the one-shot
    /// `CodeEntry` ask from `swd`.
    pub(crate) fn submit_oauth_paste_and_store(&mut self) {
        let raw = self.vpn_gateway.setup.oauth_paste_input.text.clone();
        match validate_tailscale_oauth_paste(&raw) {
            Ok(valid) => {
                self.vpn_gateway.setup.oauth_paste_error = None;
                self.vpn_gateway.setup.oauth_paste_input = TextEdit::default();
                self.vpn_gateway.setup.pending_oauth_secret.set(valid);
                self.vpn_gateway.setup.pending_store_op_id = None;
                self.vpn_gateway.setup.verify_after_store = true;
                let binding_name = {
                    let typed = self.vpn_gateway.oauth_binding_input.text.trim();
                    if typed.is_empty() {
                        "tailscale-dns-oauth".to_owned()
                    } else {
                        typed.to_owned()
                    }
                };
                self.vpn_gateway.setup.pending_store_binding = Some(binding_name.clone());
                let payload = serde_json::json!({
                    "name": binding_name,
                    "format": "tailscale_oauth",
                    "policy": "allow",
                });
                self.submit_intent(
                    CAP_SECRETS_STORE,
                    payload.to_string(),
                    "Save Tailscale OAuth secret",
                    None,
                    None,
                );
            }
            Err(msg) => {
                self.vpn_gateway.setup.oauth_paste_error = Some(msg);
            }
        }
    }

    /// Delivers the ephemeral pasted OAuth secret once when `swd` pauses `secrets.store.v1`
    /// on its `CodeEntry` interaction, clearing it from memory immediately.
    pub(crate) fn deliver_pending_oauth_secret(&mut self) {
        if !self.vpn_gateway.setup.pending_oauth_secret.is_some() || !self.is_live() {
            return;
        }
        let expected_op = self.vpn_gateway.setup.pending_store_op_id.as_deref();
        let expected_binding = self.vpn_gateway.setup.pending_store_binding.as_deref();
        let target = self
            .decisions
            .iter()
            .find(|d| {
                if !d.is_code_entry()
                    || d.action != CAP_SECRETS_STORE
                    || self.pending_decision_answers.contains(&d.operation)
                    || !self.triggered_operations.contains(&d.operation)
                {
                    return false;
                }
                if let Some(op_id) = expected_op
                    && d.operation != op_id
                {
                    return false;
                }
                if let Some(binding) = expected_binding {
                    let purpose_matches = d
                        .interaction
                        .as_ref()
                        .is_some_and(|i| i.purpose.contains(binding));
                    let subj_matches = d.subject == format!("secret:{binding}")
                        || d.subject.ends_with(&format!("/{binding}"))
                        || d.subject == binding;
                    if !purpose_matches && !subj_matches {
                        return false;
                    }
                }
                true
            })
            .map(|d| (d.operation.clone(), d.attempt_key().to_owned()));
        let Some((op_id, attempt)) = target else {
            return;
        };
        let Some(secret) = self.vpn_gateway.setup.pending_oauth_secret.take() else {
            return;
        };
        let arguments_json = serde_json::json!({ "code": secret }).to_string();
        if let Some(backend) = &self.backend {
            self.pending_decision_answers.insert(op_id.clone());
            backend.send(BackendCommand::AnswerDecision {
                operation: op_id,
                attempt,
                arguments_json,
                is_auto: false,
            });
            self.set_toast("Saving Tailscale OAuth secret securely…");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_single_paste_oauth_and_redacts_debug() {
        assert!(validate_tailscale_oauth_paste("tskey-client-kABC123-secXYZ").is_ok());
        assert!(validate_tailscale_oauth_paste("kABC123:tskey-client-kABC123-secXYZ").is_ok());
        assert!(
            validate_tailscale_oauth_paste("tskey-api-abc-123")
                .unwrap_err()
                .contains("personal Tailscale API key")
        );
        assert!(
            validate_tailscale_oauth_paste("tskey-auth-abc-123")
                .unwrap_err()
                .contains("single-use Tailscale auth key")
        );

        let mut sec = RedactedSecret::default();
        sec.set("tskey-client-top-secret-value".into());
        let dbg = format!("{sec:?}");
        assert!(!dbg.contains("top-secret-value"));
        assert!(dbg.contains("REDACTED"));
    }
}

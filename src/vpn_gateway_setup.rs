//! Single-paste Tailscale OAuth setup state (`secrets.store.v1`), live capability
//! verification (`vpn.gateway.verify.v1`), and tagged gateway re-authentication.

use std::collections::{HashMap, VecDeque};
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
    pub(crate) vantage_point: Option<String>,
    pub(crate) checked_at: Option<String>,
    pub(crate) setup_verdict: String,
    pub(crate) local_reachability: String,
    pub(crate) peer_reachability: String,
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
    pub(crate) identity_epoch: u64,
    pub(crate) verify_seq: u64,
    pub(crate) latest_verify_seq: u64,
    pub(crate) queued_verify_requests: VecDeque<(u64, u64)>,
    pub(crate) verify_op_meta: HashMap<String, (u64, u64)>,
    pub(crate) latest_verify_op_id: Option<String>,
    pub(crate) verify_report: Option<GatewayVerifyReportItem>,
    pub(crate) check_target_input: TextEdit,
    pub(crate) check_target_error: Option<String>,
    pub(crate) last_check_target: Option<String>,
}

impl VpnGatewaySetupState {
    /// Clears any staged secret and pending store correlation on terminal settlement or error.
    pub(crate) fn clear_pending_store(&mut self) {
        let _ = self.pending_oauth_secret.take();
        self.pending_store_op_id = None;
        self.pending_store_binding = None;
        self.verify_after_store = false;
    }

    /// Invalidates any displayed or in-flight Verify report when gateway identity changes.
    pub(crate) fn on_gateway_identity_changed(&mut self) {
        self.identity_epoch = self.identity_epoch.wrapping_add(1);
        self.verify_seq = self.verify_seq.wrapping_add(1);
        self.latest_verify_seq = self.verify_seq;
        self.verify_report = None;
        self.latest_verify_op_id = None;
    }

    /// Captures a new monotonic Verify sequence and current gateway identity epoch when
    /// enqueueing a Verify operation, immediately superseding any earlier in-flight Verify.
    pub(crate) fn begin_verify_request(&mut self) {
        self.verify_seq = self.verify_seq.wrapping_add(1);
        self.latest_verify_seq = self.verify_seq;
        self.latest_verify_op_id = None;
        self.queued_verify_requests
            .push_back((self.verify_seq, self.identity_epoch));
    }

    /// Binds a newly submitted `vpn.gateway.verify.v1` operation ID to the sequence and
    /// gateway identity epoch captured when the user triggered Verify.
    pub(crate) fn bind_verify_op(&mut self, op_id: String) {
        let Some((seq, epoch)) = self.queued_verify_requests.pop_front() else {
            return;
        };
        self.verify_op_meta.insert(op_id.clone(), (seq, epoch));
        if seq == self.latest_verify_seq && epoch == self.identity_epoch {
            self.latest_verify_op_id = Some(op_id);
        }
    }

    /// Drops a queued verify request if submission failed before creating a daemon operation.
    pub(crate) fn drop_queued_verify_request(&mut self) {
        let _ = self.queued_verify_requests.pop_front();
    }

    /// Applies a completed Verify report only if its originating operation is the latest
    /// bound Verify request for the current gateway identity epoch and IP.
    pub(crate) fn apply_verify_report(
        &mut self,
        op_id: Option<&str>,
        placement: &str,
        current_gateway_ip: Option<&str>,
        report: GatewayVerifyReportItem,
    ) {
        let Some(id) = op_id else {
            return;
        };
        let Some((seq, recorded_epoch)) = self.verify_op_meta.remove(id) else {
            return;
        };
        if seq != self.latest_verify_seq
            || recorded_epoch != self.identity_epoch
            || self.latest_verify_op_id.as_deref() != Some(id)
        {
            return;
        }
        let ip_mismatch = report
            .gateway_ip
            .as_deref()
            .is_some_and(|rip| placement == "off" || current_gateway_ip != Some(rip));
        if ip_mismatch {
            return;
        }
        self.verify_report = Some(report);
    }
}

/// Strips URL scheme, `user:pass@`, path, `?query`, `#fragment`, and `:port`, lowercases,
/// trims trailing `.`, and rejects empty, whitespace, or invalid hostnames so pasted URLs
/// carrying secrets or tokens never leave the desktop UI buffer or travel over IPC.
#[must_use]
pub(crate) fn sanitize_check_target(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((_, rest)) = s.split_once("://") {
        s = rest;
    }
    if let Some(idx) = s.find(['/', '?', '#']) {
        s = &s[..idx];
    }
    if let Some((_, host_port)) = s.rsplit_once('@') {
        s = host_port;
    }
    if s.starts_with('[') {
        return None;
    }
    let host = if let Some((h, port)) = s.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        h
    } else {
        s
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.contains("..") {
        return None;
    }
    let valid = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && host
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'));
    valid.then_some(host)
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
    let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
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
        ok,
        helper_protocol: res
            .get("helper_protocol")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        helper_warning: str_opt(res, "helper_warning"),
        gateway_ip: str_opt(res, "gateway_ip"),
        advertised_prefix: str_opt(res, "advertised_prefix"),
        vantage_point: str_opt(res, "vantage_point"),
        checked_at: str_opt(res, "checked_at"),
        setup_verdict: str_opt(res, "setup_verdict")
            .unwrap_or_else(|| if ok { "ok" } else { "fail" }.into()),
        local_reachability: str_opt(res, "local_reachability")
            .unwrap_or_else(|| "unverified".into()),
        peer_reachability: str_opt(res, "peer_reachability").unwrap_or_else(|| "unverified".into()),
        capabilities,
        next_action: str_opt(res, "next_action"),
    })
}

impl AppState {
    pub(crate) fn submit_vpn_gateway_verify(&mut self) {
        self.submit_vpn_gateway_verify_with_host(None);
    }

    pub(crate) fn submit_vpn_connection_check(&mut self) {
        self.vpn_gateway.setup.verify_report = None;
        let raw = self.vpn_gateway.setup.check_target_input.text.clone();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.vpn_gateway.setup.check_target_error = None;
            self.vpn_gateway.setup.last_check_target = None;
            self.vpn_gateway.setup.check_target_input = TextEdit::default();
            self.submit_vpn_gateway_verify_with_host(None);
            return;
        }
        match sanitize_check_target(trimmed) {
            Some(host) => {
                // Immediately overwrite the input buffer so credentials, paths, and query
                // strings never remain in UI state or travel over IPC.
                self.vpn_gateway.setup.check_target_error = None;
                self.vpn_gateway.setup.check_target_input.text = host.clone();
                self.vpn_gateway.setup.last_check_target = Some(host.clone());
                self.submit_vpn_gateway_verify_with_host(Some(&host));
            }
            None => {
                // Clear invalid input too so pasted secrets do not linger in memory.
                self.vpn_gateway.setup.check_target_input = TextEdit::default();
                self.vpn_gateway.setup.check_target_error =
                    Some("Enter a valid hostname or URL, for example git.corp.example.".into());
            }
        }
    }

    pub(crate) fn submit_vpn_gateway_verify_with_host(&mut self, canary_host: Option<&str>) {
        self.vpn_gateway.setup.verify_report = None;
        if self.is_live() && self.backend.is_some() {
            self.vpn_gateway.setup.begin_verify_request();
        }
        let mut payload = serde_json::json!({});
        let oauth = self.vpn_gateway.oauth_binding_input.text.trim();
        if !oauth.is_empty() {
            payload["oauth_binding"] = Value::String(oauth.to_owned());
        }
        if let Some(host) = canary_host
            && let Some(clean) = sanitize_check_target(host)
        {
            payload["canary_host"] = Value::String(clean);
        }
        let summary = if canary_host.is_some() {
            "Check VPN connection"
        } else {
            "Verify Split-Tunnel Gateway"
        };
        self.submit_intent(
            CAP_VPN_GATEWAY_VERIFY,
            payload.to_string(),
            summary,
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
            if backend.send(BackendCommand::AnswerDecision {
                operation: op_id.clone(),
                attempt: attempt.clone(),
                arguments_json,
                is_auto: false,
            }) {
                self.pending_decision_answers.insert(op_id);
                self.set_toast("Saving Tailscale OAuth secret securely…");
            } else {
                let msg = "Daemon worker stopped; Tailscale OAuth secret was not sent.".to_owned();
                self.decision_errors.insert((op_id, attempt), msg.clone());
                self.set_error(msg);
            }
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

    #[test]
    fn decodes_typed_verdicts_and_legacy_verify_payloads() {
        let full = serde_json::json!({
            "ok": false,
            "helper_protocol": 2,
            "gateway_ip": "100.64.0.42",
            "advertised_prefix": "198.18.0.0/16",
            "vantage_point": "local-macos",
            "checked_at": "2026-12-06T18:30:00Z",
            "setup_verdict": "ok",
            "local_reachability": "fail",
            "peer_reachability": "unverified",
            "capabilities": [
                {
                    "capability": "os_dns_resolution",
                    "state": "fail",
                    "detail": "Resolved corp.example to public IP",
                    "fix": "Reconcile Split DNS"
                }
            ]
        });
        let report = decode_gateway_verify_result(&full).expect("full verify report");
        assert!(!report.ok);
        assert_eq!(report.helper_protocol, 2);
        assert_eq!(report.vantage_point.as_deref(), Some("local-macos"));
        assert_eq!(report.checked_at.as_deref(), Some("2026-12-06T18:30:00Z"));
        assert_eq!(report.setup_verdict, "ok");
        assert_eq!(report.local_reachability, "fail");
        assert_eq!(report.peer_reachability, "unverified");
        assert_eq!(report.capabilities.len(), 1);

        let legacy_ok = serde_json::json!({
            "ok": true,
            "helper_protocol": 2,
            "capabilities": []
        });
        let legacy_ok_report =
            decode_gateway_verify_result(&legacy_ok).expect("legacy ok verify report");
        assert_eq!(legacy_ok_report.setup_verdict, "ok");
        assert_eq!(legacy_ok_report.local_reachability, "unverified");
        assert_eq!(legacy_ok_report.peer_reachability, "unverified");
        assert_eq!(legacy_ok_report.vantage_point, None);
        assert_eq!(legacy_ok_report.checked_at, None);

        let legacy_fail = serde_json::json!({
            "ok": false,
            "helper_protocol": 1,
            "capabilities": []
        });
        let legacy_fail_report =
            decode_gateway_verify_result(&legacy_fail).expect("legacy fail verify report");
        assert_eq!(legacy_fail_report.setup_verdict, "fail");
        assert_eq!(legacy_fail_report.local_reachability, "unverified");
        assert_eq!(legacy_fail_report.peer_reachability, "unverified");
        assert_eq!(legacy_fail_report.vantage_point, None);
        assert_eq!(legacy_fail_report.checked_at, None);
    }

    #[test]
    fn discards_late_or_mismatched_verify_reports_after_identity_change() {
        let mut state = crate::state::AppState::default();
        state.vpn_gateway.placement = "local-macos".into();
        state.vpn_gateway.active_gateway_ip = Some("100.64.0.10".into());

        // Start Verify op-1 against 100.64.0.10, then switch placement to remote (sharing the
        // same IP or changing IP) AND start Verify op-2 before op-1 finishes.
        state.vpn_gateway.setup.begin_verify_request();
        state.vpn_gateway.setup.bind_verify_op("op-1".into());

        let mut next = state.vpn_gateway.clone();
        next.placement = "remote".into();
        next.active_gateway_ip = Some("100.64.0.10".into());
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                gateway_split_dns: Some(next),
                ..Default::default()
            },
        );

        state.vpn_gateway.setup.begin_verify_request();
        state.vpn_gateway.setup.bind_verify_op("op-2".into());

        // Late completion of op-1 (even with matching IP or gateway_ip: None) must be discarded.
        let stale_report = GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: Some("100.64.0.10".into()),
            advertised_prefix: Some("198.18.0.0/20".into()),
            vantage_point: Some("local-macos".into()),
            checked_at: Some("2026-12-06T18:30:00Z".into()),
            setup_verdict: "ok".into(),
            local_reachability: "ok".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        };
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                verify_op_id: Some("op-1".into()),
                verify_report: Some(stale_report),
                ..Default::default()
            },
        );
        assert!(
            state.vpn_gateway.setup.verify_report.is_none(),
            "late op-1 report must be discarded even after op-2 was submitted"
        );

        // Fresh completion of op-2 matching the new epoch and identity is accepted.
        let fresh_report = GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: Some("100.64.0.10".into()),
            advertised_prefix: Some("198.18.16.0/20".into()),
            vantage_point: Some("remote".into()),
            checked_at: Some("2026-12-06T18:32:00Z".into()),
            setup_verdict: "ok".into(),
            local_reachability: "unverified".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        };
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                verify_op_id: Some("op-2".into()),
                verify_report: Some(fresh_report),
                ..Default::default()
            },
        );
        assert_eq!(
            state
                .vpn_gateway
                .setup
                .verify_report
                .as_ref()
                .and_then(|r| r.vantage_point.as_deref()),
            Some("remote")
        );

        // Same gateway identity: queuing Verify B immediately supersedes A before B even gets its op ID.
        state.vpn_gateway.setup.begin_verify_request();
        state.vpn_gateway.setup.bind_verify_op("op-a".into());
        state.vpn_gateway.setup.begin_verify_request(); // Verify B queued (not yet bound)

        let report_a = GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: Some("100.64.0.10".into()),
            advertised_prefix: Some("198.18.16.0/20".into()),
            vantage_point: Some("stale-a".into()),
            checked_at: Some("2026-12-06T18:33:00Z".into()),
            setup_verdict: "ok".into(),
            local_reachability: "unverified".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        };
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                verify_op_id: Some("op-a".into()),
                verify_report: Some(report_a.clone()),
                ..Default::default()
            },
        );
        assert_ne!(
            state
                .vpn_gateway
                .setup
                .verify_report
                .as_ref()
                .and_then(|r| r.vantage_point.as_deref()),
            Some("stale-a"),
            "op-a must be rejected once Verify B is queued even before B receives an op ID"
        );

        // Bind and complete B, then replay A after both settled: B must NOT be overwritten.
        state.vpn_gateway.setup.bind_verify_op("op-b".into());
        let report_b = GatewayVerifyReportItem {
            vantage_point: Some("fresh-b".into()),
            ..report_a.clone()
        };
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                verify_op_id: Some("op-b".into()),
                verify_report: Some(report_b),
                ..Default::default()
            },
        );
        assert_eq!(
            state
                .vpn_gateway
                .setup
                .verify_report
                .as_ref()
                .and_then(|r| r.vantage_point.as_deref()),
            Some("fresh-b")
        );
        crate::backend::apply_vpn_gateway_operation_update(
            &mut state,
            crate::vpn_gateway::VpnGatewayOperationUpdate {
                verify_op_id: Some("op-a".into()),
                verify_report: Some(report_a),
                ..Default::default()
            },
        );
        assert_eq!(
            state
                .vpn_gateway
                .setup
                .verify_report
                .as_ref()
                .and_then(|r| r.vantage_point.as_deref()),
            Some("fresh-b"),
            "replay of settled op-a must never overwrite op-b"
        );

        // Offline submit_vpn_gateway_verify must NOT leave an orphaned entry in
        // queued_verify_requests that would later poison the next live Verify.
        let queued_before = state.vpn_gateway.setup.queued_verify_requests.len();
        state.submit_vpn_gateway_verify();
        assert_eq!(
            state.vpn_gateway.setup.queued_verify_requests.len(),
            queued_before,
            "offline verify submission must not enqueue a stale sequence entry"
        );
    }

    #[test]
    fn sanitize_check_target_strips_secrets_and_rejects_invalid_hosts() {
        assert_eq!(
            sanitize_check_target(
                "  https://alice:topsecret@Git.Corp.Example:8443/repo/path?token=xyz#section  "
            )
            .as_deref(),
            Some("git.corp.example")
        );
        assert_eq!(
            sanitize_check_target("api.corp.example.").as_deref(),
            Some("api.corp.example")
        );
        assert_eq!(
            sanitize_check_target("http://10.0.0.5:8080/health").as_deref(),
            Some("10.0.0.5")
        );
        for bad in [
            "",
            "   ",
            "https://?token=secret",
            "https://user:pass@",
            "bad host.example",
            "corp.example:notaport",
            "corp.example:",
            "-bad.example",
            "bad-.example",
            "bad..example",
            "https://[fd00::1]:8443/path",
            "corp.example$bad",
        ] {
            assert_eq!(sanitize_check_target(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn submit_vpn_connection_check_clears_secrets_before_storing_or_sending() {
        let mut state = AppState::scene_vpn();
        state.vpn_gateway.setup.check_target_input.text =
            "https://alice:pw@Git.Corp.Example:8443/secret/path?api_key=123#frag".into();
        state.submit_vpn_connection_check();
        assert_eq!(
            state.vpn_gateway.setup.check_target_input.text,
            "git.corp.example"
        );
        assert_eq!(
            state.vpn_gateway.setup.last_check_target.as_deref(),
            Some("git.corp.example")
        );
        assert_eq!(state.vpn_gateway.setup.check_target_error, None);

        state.vpn_gateway.setup.check_target_input.text = "https://bad host/secret?tok=999".into();
        state.submit_vpn_connection_check();
        assert!(state.vpn_gateway.setup.check_target_input.text.is_empty());
        assert!(state.vpn_gateway.setup.check_target_error.is_some());
    }

    #[test]
    fn starting_new_check_clears_previous_verify_report_immediately() {
        let mut state = AppState::scene_vpn();
        state.vpn_gateway.setup.verify_report = Some(GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: None,
            advertised_prefix: None,
            vantage_point: None,
            checked_at: None,
            setup_verdict: "ok".into(),
            local_reachability: "ok".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        });
        state.vpn_gateway.setup.check_target_input.text = "jira.corp.example".into();
        state.submit_vpn_connection_check();
        assert!(state.vpn_gateway.setup.verify_report.is_none());

        state.vpn_gateway.setup.verify_report = Some(GatewayVerifyReportItem {
            ok: true,
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: None,
            advertised_prefix: None,
            vantage_point: None,
            checked_at: None,
            setup_verdict: "ok".into(),
            local_reachability: "ok".into(),
            peer_reachability: "unverified".into(),
            capabilities: Vec::new(),
            next_action: None,
        });
        state.submit_vpn_gateway_verify_with_host(Some("wiki.corp.example"));
        assert!(state.vpn_gateway.setup.verify_report.is_none());
    }
}

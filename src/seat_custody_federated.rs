//! Federated seat custody wire types and request JSON builders (re-exported by `seat_custody`).

use serde_json::{Value, json};

/// Derives the `XXXX-XXXX` Crockford Base32 verification code for a base64-encoded SPKI DER key.
#[must_use]
pub(crate) fn verification_code_for_spki(spki_b64: &str) -> String {
    sw_client_core::seat_auth::controller_short_code(spki_b64).unwrap_or_default()
}

fn decode_verification_code(row: &Value, controller_spki_b64: &str) -> String {
    row.get("verification_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || verification_code_for_spki(controller_spki_b64),
            str::to_owned,
        )
}

/// One pending seat access request waiting for local approval on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingAccessRequest {
    pub(crate) controller_key_id: String,
    pub(crate) controller_spki_b64: String,
    pub(crate) label: String,
    pub(crate) requested_by_daemon: String,
    pub(crate) requested_by_label: String,
    pub(crate) requested_at_unix_s: i64,
    pub(crate) expires_at_unix_s: i64,
    pub(crate) controller_signed: bool,
    pub(crate) verification_code: String,
}

impl PendingAccessRequest {
    pub(crate) fn from_row(row: &Value) -> Option<Self> {
        let controller_key_id = row
            .get("controller_key_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let controller_spki_b64 = row
            .get("controller_spki_b64")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let label = row
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let requested_by_daemon = row
            .get("requested_by_daemon")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let requested_by_label = row
            .get("requested_by_label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&requested_by_daemon)
            .to_owned();
        let controller_signed = row
            .get("controller_signed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let verification_code = decode_verification_code(row, &controller_spki_b64);
        Some(Self {
            controller_key_id,
            controller_spki_b64,
            label,
            requested_by_daemon,
            requested_by_label,
            requested_at_unix_s: row
                .get("requested_at_unix_s")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            expires_at_unix_s: row
                .get("expires_at_unix_s")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            controller_signed,
            verification_code,
        })
    }
}

/// One paired controller device advertised by a federated peer (`known_controllers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KnownPeerController {
    pub(crate) controller_key_id: String,
    pub(crate) controller_spki_b64: String,
    pub(crate) label: String,
    pub(crate) lease_expires_at_unix_s: Option<u64>,
    pub(crate) verification_code: String,
}

impl KnownPeerController {
    pub(crate) fn from_row(row: &Value) -> Option<Self> {
        let controller_key_id = row
            .get("controller_key_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let controller_spki_b64 = row
            .get("controller_spki_b64")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let label = row
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let lease_expires_at_unix_s = row.get("lease_expires_at_unix_s").and_then(Value::as_u64);
        let verification_code = decode_verification_code(row, &controller_spki_b64);
        Some(Self {
            controller_key_id,
            controller_spki_b64,
            label,
            lease_expires_at_unix_s,
            verification_code,
        })
    }
}

/// Body of `POST /v1/devices/seat/grant` for granting a paired controller device access on this host.
#[must_use]
pub(crate) fn grant_device_request_json(
    controller_key_id: &str,
    controller_spki_b64: &str,
    label: &str,
    caps_preset: &str,
) -> String {
    json!({
        "principal_kind": "device",
        "principal_id": controller_key_id,
        "principal_spki_b64": controller_spki_b64,
        "label": label,
        "target_seat": "host",
        "caps_preset": caps_preset,
        "presence": "standing_unattended",
        "context_kind": "personal",
    })
    .to_string()
}

/// Body of `POST /v1/devices/seat/access-request` to ask a federated peer for access.
#[must_use]
pub(crate) fn access_request_submit_json(peer: &str, controller_key_id: &str) -> String {
    json!({
        "peer": peer,
        "controller_key_id": controller_key_id,
    })
    .to_string()
}

/// Body of `POST /v1/devices/seat/access-request/dismiss` for dismissing one pending request.
#[must_use]
pub(crate) fn dismiss_access_request_json(controller_key_id: &str) -> String {
    json!({ "controller_key_id": controller_key_id }).to_string()
}

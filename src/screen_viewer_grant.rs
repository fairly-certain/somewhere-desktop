//! Seat Wire Protocol v2 `/v1/devices/screen/start` grant decoding, fail-closed validation,
//! and `DirectLan`-first candidate ordering for `Somewhere.app`.

use plugged_in_protocol::{
    CandidateAddr, CandidateKind, PifsCapabilities, SEAT_PROTOCOL_VERSION, ScreenDialDirection,
    ScreenPermission, ScreenShareAnswer, ViewerSessionGrant, is_valid_session_binding_token,
};
use serde_json::Value;

fn validate_pin_hex(hex_str: &str) -> Result<(), String> {
    let s = hex_str.trim();
    if s.len() != 64 {
        return Err(format!("expected 64 hex chars, got {}", s.len()));
    }
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected a hexadecimal pin".into());
    }
    Ok(())
}

fn sort_lan_before_tailscale(candidates: &[CandidateAddr]) -> Vec<CandidateAddr> {
    let mut lan = Vec::with_capacity(candidates.len());
    let mut tailscale = Vec::new();
    for cand in candidates {
        if cand.addr.port() == 0 {
            continue;
        }
        match cand.kind {
            CandidateKind::DirectLan => lan.push(cand.clone()),
            CandidateKind::Tailscale => tailscale.push(cand.clone()),
        }
    }
    lan.extend(tailscale);
    lan
}

/// Decoded and validated Seat v2 `/v1/devices/screen/start` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedScreenStart {
    pub(crate) session_id: String,
    pub(crate) peer_daemon: String,
    pub(crate) peer_label: String,
    pub(crate) source_mode: String,
    pub(crate) allow_input: bool,
    pub(crate) viewer_grant: ViewerSessionGrant,
    /// Optional negotiated `PIFS` v1 capabilities from `ScreenShareAnswer`.
    /// `None` preserves default-allowed behaviour on direct/unnegotiated sessions.
    pub(crate) pifs_capabilities: Option<PifsCapabilities>,
}

/// Parses and validates `{ session_id, peer, peer_label, answer, viewer_grant }` from
/// `POST /v1/devices/screen/start` under Seat Wire Protocol v2 (ADR-004).
///
/// Fails closed on legacy `protocol_version < 2`, missing/mismatched `viewer_grant`, invalid
/// 32-hex `session_binding_token`, or no route for `ViewerDialsHost`. Orders
/// both `control_candidates` and `media_candidates` with `DirectLan` before `Tailscale`, and
/// clamps `viewer_grant.permissions` against requested and host-authoritative interaction flags.
pub(crate) fn parse_screen_start_response(
    raw: &str,
    fallback_peer: &str,
    fallback_label: &str,
    requested_allow_input: bool,
) -> Result<ParsedScreenStart, (Option<String>, Option<String>, String)> {
    let root = serde_json::from_str::<Value>(raw).map_err(|e| {
        (
            None,
            None,
            format!("invalid /v1/devices/screen/start response JSON: {e}"),
        )
    })?;

    let session_id = root
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let peer_daemon = root
        .get("peer")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_peer)
        .to_owned();
    let peer_label = root
        .get("peer_label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_label)
        .to_owned();
    let cleanup_peer = Some(peer_daemon.clone());

    let Some(answer_val) = root.get("answer") else {
        return Err((
            cleanup_peer,
            session_id,
            "screen start response missing `answer` payload".into(),
        ));
    };
    let answer = serde_json::from_value::<ScreenShareAnswer>(answer_val.clone()).map_err(|e| {
        (
            cleanup_peer.clone(),
            session_id.clone(),
            format!("failed to decode ScreenShareAnswer: {e}"),
        )
    })?;
    let resolved_session_id = session_id.unwrap_or_else(|| answer.session_id.clone());
    if resolved_session_id.trim().is_empty() {
        return Err((
            cleanup_peer,
            None,
            "screen start response missing non-empty session_id".into(),
        ));
    }
    let cleanup_sid = Some(resolved_session_id.clone());

    if answer.session_id != resolved_session_id {
        return Err((
            cleanup_peer,
            cleanup_sid,
            "answer session_id mismatch".into(),
        ));
    }

    if answer.protocol_version < SEAT_PROTOCOL_VERSION {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!(
                "peer {peer_label} returned unsupported Seat protocol_version {} (expected >= {SEAT_PROTOCOL_VERSION})",
                answer.protocol_version
            ),
        ));
    }

    let Some(grant_val) = root.get("viewer_grant") else {
        return Err((
            cleanup_peer,
            cleanup_sid,
            "screen start response missing Seat v2 `viewer_grant` payload".into(),
        ));
    };
    let mut grant =
        serde_json::from_value::<ViewerSessionGrant>(grant_val.clone()).map_err(|e| {
            (
                cleanup_peer.clone(),
                cleanup_sid.clone(),
                format!("failed to decode ViewerSessionGrant: {e}"),
            )
        })?;

    if grant.session_id.trim() != resolved_session_id {
        return Err((
            cleanup_peer,
            cleanup_sid,
            format!(
                "viewer_grant session_id {:?} does not match response session_id {:?}",
                grant.session_id, resolved_session_id
            ),
        ));
    }
    validate_pin_hex(&grant.host_node_id).map_err(|e| {
        (
            cleanup_peer.clone(),
            cleanup_sid.clone(),
            format!("invalid host_node_id in ViewerSessionGrant: {e}"),
        )
    })?;
    if let Some(ref media_pin) = grant.host_media_node_id {
        validate_pin_hex(media_pin).map_err(|e| {
            (
                cleanup_peer.clone(),
                cleanup_sid.clone(),
                format!("invalid host_media_node_id in ViewerSessionGrant: {e}"),
            )
        })?;
    }
    if !is_valid_session_binding_token(&grant.session_binding_token) {
        return Err((
            cleanup_peer,
            cleanup_sid,
            "viewer_grant session_binding_token must be 32 lowercase hex chars".into(),
        ));
    }

    grant.control_candidates = sort_lan_before_tailscale(&grant.control_candidates);
    grant.media_candidates = sort_lan_before_tailscale(&grant.media_candidates);
    if grant.direction == ScreenDialDirection::ViewerDialsHost {
        // The daemon may legitimately strip every direct address. Use the same
        // dialability rules as PinnedViewerConfig, including descriptor fallback.
        if let Some(endpoints) = grant.iroh.as_ref() {
            let relay = grant.relay.as_ref();
            if relay.is_some_and(|r| r.validate().is_err())
                || endpoints
                    .clone()
                    .with_relay_fallback(relay)
                    .validate_dialable()
                    .is_err()
            {
                return Err((
                    cleanup_peer,
                    cleanup_sid,
                    "Invalid iroh screen route".into(),
                ));
            }
        } else if grant.control_candidates.is_empty() || grant.media_candidates.is_empty() {
            return Err((
                cleanup_peer,
                cleanup_sid,
                format!(
                    "peer {peer_label} returned incomplete dual-channel (VO+VI) QUIC candidates for screen sharing"
                ),
            ));
        }
    }

    let effective_interactive = requested_allow_input
        && answer.allow_input
        && answer.permissions == ScreenPermission::Interactive
        && grant.permissions == ScreenPermission::Interactive;
    grant.permissions = if effective_interactive {
        ScreenPermission::Interactive
    } else {
        ScreenPermission::ViewOnly
    };

    Ok(ParsedScreenStart {
        session_id: resolved_session_id,
        peer_daemon,
        peer_label,
        source_mode: answer.source_mode,
        allow_input: effective_interactive,
        viewer_grant: grant,
        pifs_capabilities: answer.pifs_capabilities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use sw_client_core::Core;

    fn sample_v2_response(
        protocol_version: u32,
        include_grant: bool,
        ctrl_candidates: serde_json::Value,
        media_candidates: serde_json::Value,
    ) -> String {
        let host_ctrl = "a".repeat(64);
        let host_media = "b".repeat(64);
        let token = "0123456789abcdef0123456789abcdef";
        let mut root = serde_json::json!({
            "session_id": "screen-42",
            "peer": "01MAYBEPEER",
            "peer_label": "maybe",
            "answer": {
                "protocol_version": protocol_version,
                "session_id": "screen-42",
                "pin_scheme": "spki_der_sha256_v2",
                "direction": "viewer_dials_host",
                "host_node_id": host_ctrl,
                "host_media_node_id": host_media,
                "host_label": "maybe",
                "source_mode": "virtual",
                "permissions": "interactive",
                "allow_input": true,
                "control_candidates": ctrl_candidates,
                "media_candidates": media_candidates,
                "topology": { "generation": 1, "displays": [] },
                "readiness": "ready",
                "os_permissions": {
                    "os_label": "Linux",
                    "responsible_app": "plugged-in-agent",
                    "entries": []
                }
            }
        });
        if include_grant {
            root["viewer_grant"] = serde_json::json!({
                "session_id": "screen-42",
                "host_label": "maybe",
                "host_node_id": "a".repeat(64),
                "host_media_node_id": "b".repeat(64),
                "pin_scheme": "spki_der_sha256_v2",
                "direction": "viewer_dials_host",
                "permissions": "interactive",
                "control_candidates": ctrl_candidates,
                "media_candidates": media_candidates,
                "session_binding_token": token,
                "expires_at_unix_s": 0
            });
        }
        root.to_string()
    }

    #[test]
    fn parse_screen_start_orders_direct_lan_before_tailscale_and_clamps_permissions() {
        let ctrl = serde_json::json!([
            { "addr": "100.64.0.10:51000", "kind": "tailscale" },
            { "addr": "192.168.0.65:51000", "kind": "direct_lan" }
        ]);
        let media = serde_json::json!([
            { "addr": "100.64.0.10:51001", "kind": "tailscale" },
            { "addr": "192.168.0.65:51001", "kind": "direct_lan" }
        ]);
        let raw = sample_v2_response(2, true, ctrl, media);

        let parsed = parse_screen_start_response(&raw, "fallback", "fallback-label", false)
            .expect("parse v2 ok");
        assert_eq!(parsed.session_id, "screen-42");
        assert_eq!(parsed.peer_daemon, "01MAYBEPEER");
        assert_eq!(parsed.peer_label, "maybe");
        assert_eq!(parsed.source_mode, "virtual");
        assert!(!parsed.allow_input);
        assert_eq!(parsed.viewer_grant.permissions, ScreenPermission::ViewOnly);
        assert_eq!(parsed.pifs_capabilities, None);
        assert_eq!(
            parsed.viewer_grant.control_candidates[0].addr,
            "192.168.0.65:51000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.control_candidates[1].addr,
            "100.64.0.10:51000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.media_candidates[0].addr,
            "192.168.0.65:51001".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parsed.viewer_grant.media_candidates[1].addr,
            "100.64.0.10:51001".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn parse_screen_start_rejects_v1_missing_grant_and_incomplete_legs_with_cleanup_ids() {
        let cands = serde_json::json!([{ "addr": "192.168.0.65:51000", "kind": "direct_lan" }]);

        let v1_raw = sample_v2_response(1, true, cands.clone(), cands.clone());
        let v1_err =
            parse_screen_start_response(&v1_raw, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(v1_err.0.as_deref(), Some("01MAYBEPEER"));
        assert_eq!(v1_err.1.as_deref(), Some("screen-42"));
        assert!(v1_err.2.contains("unsupported Seat protocol_version 1"));

        let no_grant = sample_v2_response(2, false, cands.clone(), cands.clone());
        let ng_err =
            parse_screen_start_response(&no_grant, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(ng_err.1.as_deref(), Some("screen-42"));
        assert!(ng_err.2.contains("viewer_grant"));

        let no_media = sample_v2_response(2, true, cands, serde_json::json!([]));
        let nm_err =
            parse_screen_start_response(&no_media, "01MAYBEPEER", "maybe", false).unwrap_err();
        assert_eq!(nm_err.1.as_deref(), Some("screen-42"));
        assert!(nm_err.2.contains("incomplete dual-channel"));
    }

    #[test]
    fn relay_grants_require_a_dialable_pair_and_keep_view_only_scope() {
        let empty = serde_json::json!([]);
        let mut raw: Value =
            serde_json::from_str(&sample_v2_response(2, true, empty.clone(), empty)).unwrap();
        raw["viewer_grant"]["iroh"] = serde_json::json!({
            "vo_endpoint_id": "c".repeat(64), "vi_endpoint_id": "d".repeat(64),
            "relay_urls": ["https://relay.example.org"]
        });
        let parse = |v: &Value| parse_screen_start_response(&v.to_string(), "peer", "label", false);
        let parsed = parse(&raw).expect("iroh is a complete route");
        assert_eq!(parsed.viewer_grant.permissions, ScreenPermission::ViewOnly);
        assert!(!parsed.allow_input);
        raw["viewer_grant"]["iroh"]["relay_urls"] = serde_json::json!([]);
        assert!(parse(&raw).is_err());
        let direct = serde_json::json!([{"addr":"192.168.1.1:5001", "kind":"direct_lan"}]);
        raw["viewer_grant"]["control_candidates"] = direct.clone();
        raw["viewer_grant"]["media_candidates"] = direct;
        raw["viewer_grant"]["iroh"]["relay_urls"] =
            serde_json::json!(["https://relay.example.org"]);
        assert!(parse(&raw).is_ok());
        raw["viewer_grant"]["iroh"]["vi_endpoint_id"] = Value::String("c".repeat(64));
        let (_, cleanup, reason) = parse(&raw).unwrap_err();
        assert_eq!(cleanup.as_deref(), Some("screen-42"));
        assert!(reason.contains("iroh"));
        raw["answer"]["session_id"] = Value::String("another-attempt".into());
        assert!(parse(&raw).unwrap_err().2.contains("session_id mismatch"));
    }

    #[test]
    fn parse_screen_start_propagates_optional_pifs_capabilities() {
        let ctrl = serde_json::json!([
            { "addr": "192.168.0.65:51000", "kind": "direct_lan" }
        ]);
        let media = serde_json::json!([
            { "addr": "192.168.0.65:51001", "kind": "direct_lan" }
        ]);
        let mut raw: Value =
            serde_json::from_str(&sample_v2_response(2, true, ctrl, media)).unwrap();
        let none_parsed = parse_screen_start_response(&raw.to_string(), "peer", "maybe", true)
            .expect("parse without pifs_capabilities");
        assert_eq!(none_parsed.pifs_capabilities, None);

        raw["answer"]["pifs_capabilities"] = serde_json::json!({
            "eager": true,
            "lazy_mount": false
        });
        let some_parsed = parse_screen_start_response(&raw.to_string(), "peer", "maybe", true)
            .expect("parse with pifs_capabilities");
        assert_eq!(
            some_parsed.pifs_capabilities,
            Some(PifsCapabilities {
                eager: true,
                lazy_mount: false,
            })
        );
    }

    #[test]
    fn cross_repo_contract_decodes_sw_client_core_fake_daemon_v2_response() {
        use crate::backend::make_core_config;
        use std::path::Path;
        use std::sync::Arc;
        use sw_client_core::SystemClock;
        use sw_client_core::fake::FakeDaemon;
        use sw_client_core::fixture::load_client_fixture;

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-screen-v2-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let raw = core
            .devices_screen_start_v2(
                "maybe".into(),
                "virtual".into(),
                true,
                Some("1".repeat(64)),
                Some("2".repeat(64)),
                Some("spki_der_sha256_v2".into()),
                Some("viewer_dials_host".into()),
            )
            .expect("fake devices_screen_start_v2");
        let parsed =
            parse_screen_start_response(&raw, "maybe", "maybe", true).expect("v2 contract ok");
        assert_eq!(parsed.session_id, "screen-fake-01");
        assert_eq!(parsed.source_mode, "virtual");
        assert!(parsed.allow_input);
        assert_eq!(
            parsed.viewer_grant.permissions,
            ScreenPermission::Interactive
        );
        assert_eq!(parsed.viewer_grant.control_candidates.len(), 1);
        assert_eq!(parsed.viewer_grant.media_candidates.len(), 1);
        fake.stop();
    }
}

//! HTTP-over-Unix-socket RPC transport and fail-closed answer validation for
//! `POST /v1/devices/screen/replace` (`D-022`).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use plugged_in_protocol::{
    CandidateAddr, CandidateKind, PinScheme, ScreenDialDirection, ScreenReplaceAnswer,
};
use plugged_in_session::RecoveryError;
use plugged_in_transport::{NodeId, PathKind, normalize_wire_candidate_addr};
use serde_json::Value;

/// Maximum JSON response body accepted from `POST /v1/devices/screen/replace` (256 KiB).
#[cfg(unix)]
const MAX_REPLACE_RESPONSE_BYTES: usize = 256 * 1024;

/// Transport error returned by [`ScreenReplaceTransport::post_replace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplaceRpcError {
    Transient(String),
    Terminal(String),
}

impl From<ReplaceRpcError> for RecoveryError {
    fn from(err: ReplaceRpcError) -> Self {
        match err {
            ReplaceRpcError::Transient(msg) => Self::Transient(msg),
            ReplaceRpcError::Terminal(msg) => Self::Terminal(msg),
        }
    }
}

/// Signaling transport seam for `POST /v1/devices/screen/replace` so unit tests can exercise
/// replacement, rejection mapping, and cancellation deterministically without a live daemon.
pub(crate) trait ScreenReplaceTransport: Send + Sync + 'static {
    fn post_replace(
        &self,
        payload: Value,
        deadline: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>>;
}

/// Async Unix-socket HTTP/1.1 client for `POST /v1/devices/screen/replace` on local `swd`.
#[derive(Debug, Clone)]
pub(crate) struct SwdUnixReplaceTransport {
    socket_path: String,
    context: Option<String>,
}

impl SwdUnixReplaceTransport {
    pub(crate) fn new(socket_path: String, context: Option<String>) -> Self {
        Self {
            socket_path,
            context,
        }
    }
}

impl ScreenReplaceTransport for SwdUnixReplaceTransport {
    fn post_replace(
        &self,
        payload: Value,
        deadline: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>> {
        Box::pin(async move {
            #[cfg(unix)]
            {
                post_replace_unix(
                    &self.socket_path,
                    self.context.as_deref(),
                    payload,
                    deadline,
                )
                .await
            }
            #[cfg(not(unix))]
            {
                let _ = (payload, deadline);
                Err(ReplaceRpcError::Terminal(
                    "screen replacement signaling over Unix socket is unsupported on this OS"
                        .into(),
                ))
            }
        })
    }
}

/// Classifies an HTTP status + optional `swd` JSON refusal body into `Terminal` vs `Transient`
/// using strictly fixed diagnostic strings so untrusted broker text can never echo a secret
/// (such as `session_binding_token`) into UI state or summaries.
pub(crate) fn classify_replace_http_error(status: u16, body: &str) -> ReplaceRpcError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let error_obj = parsed.as_ref().and_then(|v| v.get("error"));
    let reason = error_obj
        .and_then(|e| e.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = error_obj
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw_message = error_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let terminal = is_terminal_replace_reason(status, code, reason, raw_message);
    let diagnostic = fixed_replace_http_diagnostic(status, code, reason, terminal);
    if terminal {
        ReplaceRpcError::Terminal(diagnostic.into())
    } else {
        ReplaceRpcError::Transient(diagnostic.into())
    }
}

fn fixed_replace_http_diagnostic(
    status: u16,
    code: &str,
    reason: &str,
    terminal: bool,
) -> &'static str {
    match reason {
        "SW_DEVICE_REPLACE_FORBIDDEN" => "screen replacement refused: not authorised",
        "SW_DEVICE_SESSION_NOT_FOUND" => "screen replacement refused: session no longer active",
        "SW_DEVICE_STOP_FORBIDDEN" => "screen replacement refused: session ownership mismatch",
        "SW_DEVICE_SEAT_PROTOCOL" => "screen replacement failed: seat protocol error",
        "SW_CLIENT_DEVICE_FORBIDDEN" => "screen replacement refused: client device forbidden",
        "SW_SEAT_LOCKDOWN_ACTIVE" => "screen replacement refused: lockdown active",
        "SW_SEAT_GRANT_REQUIRED" => "screen replacement refused: seat grant required",
        "SW_SEAT_GRANT_REVOKED" => "screen replacement refused: seat grant revoked",
        "SW_SEAT_REQUEST_REQUIRED" => "screen replacement refused: seat request required",
        "SW_SEAT_REQUEST_INVALID" => "screen replacement refused: invalid seat request",
        "SW_DEVICE_SEAT_UNSUPPORTED" | "SW_UNSUPPORTED" => {
            "screen replacement unsupported by remote host"
        }
        "SW_DEVICE_PERMISSION_REQUIRED" => "screen replacement refused: permission required",
        "SW_DEVICE_DELEGATION_FORBIDDEN" => "screen replacement refused: delegation forbidden",
        "SW_INTENT_ARGUMENTS" => "screen replacement refused: invalid arguments",
        "SW_PEER_UNKNOWN" => "screen replacement refused: peer unknown",
        "SW_PEER_IDENTITY" => "screen replacement refused: peer identity mismatch",
        "SW_PEER_UNREACHABLE" => "screen replacement paused: peer unreachable",
        "SW_TAILNET_HOST_UNAVAILABLE" => "screen replacement paused: tailnet host unavailable",
        "SW_DEVICE_AGENT_TIMEOUT" => "screen replacement paused: remote seat agent timed out",
        "SW_DEVICE_AGENT_UNAVAILABLE" => "screen replacement paused: remote seat agent unavailable",
        "SW_DEVICE_SEAT_NO_CANDIDATES" => "screen replacement paused: no host candidates",
        "SW_DEVICE_SEAT_ERROR" if terminal => "screen replacement refused: inactive or invalid",
        "SW_DEVICE_SEAT_ERROR" => "screen replacement paused: temporary seat error",
        _ if matches!(code, "timeout") => "screen replacement paused: broker timeout",
        _ if matches!(code, "authority_unavailable") => {
            "screen replacement paused: broker unavailable"
        }
        _ if terminal => match status {
            400 => "screen replacement refused: bad request",
            401 | 403 => "screen replacement refused: forbidden",
            404 => "screen replacement refused: session not found",
            409 => "screen replacement refused: session conflict",
            405 | 501 => "screen replacement unsupported",
            _ => "screen replacement refused",
        },
        _ => "screen replacement paused: temporary broker error",
    }
}

fn is_terminal_replace_reason(status: u16, code: &str, reason: &str, message: &str) -> bool {
    if matches!(
        reason,
        "SW_DEVICE_REPLACE_FORBIDDEN"
            | "SW_DEVICE_SESSION_NOT_FOUND"
            | "SW_DEVICE_STOP_FORBIDDEN"
            | "SW_DEVICE_SEAT_PROTOCOL"
            | "SW_CLIENT_DEVICE_FORBIDDEN"
            | "SW_SEAT_LOCKDOWN_ACTIVE"
            | "SW_SEAT_GRANT_REQUIRED"
            | "SW_SEAT_GRANT_REVOKED"
            | "SW_SEAT_REQUEST_REQUIRED"
            | "SW_SEAT_REQUEST_INVALID"
            | "SW_DEVICE_SEAT_UNSUPPORTED"
            | "SW_UNSUPPORTED"
            | "SW_DEVICE_PERMISSION_REQUIRED"
            | "SW_DEVICE_DELEGATION_FORBIDDEN"
            | "SW_INTENT_ARGUMENTS"
            | "SW_PEER_UNKNOWN"
            | "SW_PEER_IDENTITY"
    ) {
        return true;
    }
    if reason == "SW_DEVICE_SEAT_ERROR" {
        let lower = message.to_ascii_lowercase();
        if lower.contains("invalid_replacement")
            || lower.contains("invalid or inactive screen replacement")
            || lower.contains("revoked")
            || lower.contains("not active")
            || lower.contains("no active")
        {
            return true;
        }
    }
    if matches!(
        reason,
        "SW_PEER_UNREACHABLE"
            | "SW_TAILNET_HOST_UNAVAILABLE"
            | "SW_DEVICE_AGENT_TIMEOUT"
            | "SW_DEVICE_AGENT_UNAVAILABLE"
            | "SW_DEVICE_SEAT_NO_CANDIDATES"
    ) || matches!(code, "timeout" | "authority_unavailable")
    {
        return false;
    }
    matches!(status, 400 | 401 | 403 | 404 | 405 | 409 | 501)
}

#[cfg(unix)]
async fn post_replace_unix(
    socket_path: &str,
    context: Option<&str>,
    payload: Value,
    deadline: Duration,
) -> Result<String, ReplaceRpcError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    if socket_path.trim().is_empty() {
        return Err(ReplaceRpcError::Terminal("swd socket path is empty".into()));
    }
    let body = serde_json::to_vec(&payload)
        .map_err(|_| ReplaceRpcError::Terminal("failed to encode screen replace request".into()))?;
    let mut head = format!(
        "POST /v1/devices/screen/replace HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(ctx) = context
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| b.is_ascii_control()))
    {
        head.push_str(&format!("X-Sw-Context: {ctx}\r\n"));
    }
    head.push_str("\r\n");

    let exchange = async {
        let mut stream = UnixStream::connect(socket_path).await.map_err(|_| {
            ReplaceRpcError::Transient("could not reach swd socket for replacement".into())
        })?;
        stream
            .write_all(head.as_bytes())
            .await
            .map_err(|_| ReplaceRpcError::Transient("swd write failed".into()))?;
        stream
            .write_all(&body)
            .await
            .map_err(|_| ReplaceRpcError::Transient("swd body write failed".into()))?;
        stream
            .flush()
            .await
            .map_err(|_| ReplaceRpcError::Transient("swd flush failed".into()))?;

        let mut raw = Vec::new();
        let mut limited = stream.take((MAX_REPLACE_RESPONSE_BYTES + 4096) as u64);
        limited
            .read_to_end(&mut raw)
            .await
            .map_err(|_| ReplaceRpcError::Transient("swd read failed".into()))?;
        parse_http_response(&raw)
    };

    tokio::time::timeout(deadline, exchange)
        .await
        .map_err(|_| ReplaceRpcError::Transient("swd screen replacement timed out".into()))?
}

#[cfg(unix)]
fn parse_http_response(raw: &[u8]) -> Result<String, ReplaceRpcError> {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(ReplaceRpcError::Transient(
            "incomplete HTTP response from swd".into(),
        ));
    };
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| {
        ReplaceRpcError::Transient("non-UTF-8 HTTP response header from swd".into())
    })?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ReplaceRpcError::Transient("malformed HTTP status line from swd".into()))?;
    let mut chunked = false;
    for line in lines {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("transfer-encoding")
            && val.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let body_bytes = if chunked {
        decode_chunked(&raw[split + 4..])?
    } else {
        raw[split + 4..].to_vec()
    };
    if body_bytes.len() > MAX_REPLACE_RESPONSE_BYTES {
        return Err(ReplaceRpcError::Terminal(
            "swd screen replace response exceeded size limit".into(),
        ));
    }
    let body = String::from_utf8(body_bytes).map_err(|_| {
        ReplaceRpcError::Terminal("swd screen replace response was not valid UTF-8".into())
    })?;
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(classify_replace_http_error(status, &body))
    }
}

#[cfg(unix)]
fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, ReplaceRpcError> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err(ReplaceRpcError::Transient(
                "truncated chunked swd response".into(),
            ));
        };
        let size_str = std::str::from_utf8(&input[..pos])
            .map_err(|_| ReplaceRpcError::Transient("invalid chunk size encoding".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| ReplaceRpcError::Transient("malformed chunk size".into()))?;
        input = &input[pos + 2..];
        if size == 0 {
            break;
        }
        if out.len().saturating_add(size) > MAX_REPLACE_RESPONSE_BYTES {
            return Err(ReplaceRpcError::Terminal(
                "swd screen replace chunked response exceeded size limit".into(),
            ));
        }
        if input.len() < size + 2 || &input[size..size + 2] != b"\r\n" {
            return Err(ReplaceRpcError::Transient(
                "truncated chunk payload in swd response".into(),
            ));
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
    Ok(out)
}

#[derive(Debug)]
pub(crate) struct ParsedReplaceAnswer {
    pub(crate) host_control: NodeId,
    pub(crate) host_media: NodeId,
    pub(crate) control_candidates: Vec<(SocketAddr, PathKind)>,
    pub(crate) media_candidates: Vec<(SocketAddr, PathKind)>,
}

fn convert_candidates(list: &[CandidateAddr]) -> Vec<(SocketAddr, PathKind)> {
    let mut lan = Vec::new();
    let mut ts = Vec::new();
    for cand in list {
        if cand.addr.port() == 0 {
            continue;
        }
        let addr = normalize_wire_candidate_addr(cand.addr);
        match cand.kind {
            CandidateKind::DirectLan => lan.push((addr, PathKind::DirectLan)),
            CandidateKind::Tailscale => ts.push((addr, PathKind::Tailscale)),
        }
    }
    lan.extend(ts);
    lan
}

/// Validates a `POST /v1/devices/screen/replace` response JSON strictly against the requested
/// session, generation, pin scheme, and dial direction.
pub(crate) fn parse_replace_answer(
    raw: &str,
    expected_session_id: &str,
    expected_generation: u64,
    expected_pin_scheme: PinScheme,
) -> Result<ParsedReplaceAnswer, RecoveryError> {
    let root = serde_json::from_str::<Value>(raw)
        .map_err(|_| RecoveryError::Terminal("invalid screen replace response JSON".into()))?;
    let answer_val = root.get("answer").ok_or_else(|| {
        RecoveryError::Terminal("screen replace response missing answer payload".into())
    })?;
    if !answer_val
        .get("session_binding_token")
        .is_none_or(Value::is_null)
    {
        return Err(RecoveryError::Terminal(
            "screen replace answer echoed binding token".into(),
        ));
    }
    let answer = serde_json::from_value::<ScreenReplaceAnswer>(answer_val.clone())
        .map_err(|_| RecoveryError::Terminal("failed to decode screen replace answer".into()))?;
    if answer.session_id != expected_session_id {
        return Err(RecoveryError::Terminal(
            "replacement answer session mismatch".into(),
        ));
    }
    if answer.pair_generation != expected_generation {
        return Err(RecoveryError::Terminal(
            "replacement answer generation mismatch".into(),
        ));
    }
    if answer.pin_scheme != expected_pin_scheme {
        return Err(RecoveryError::Terminal(
            "replacement answer pin scheme mismatch".into(),
        ));
    }
    if answer.direction != ScreenDialDirection::ViewerDialsHost {
        return Err(RecoveryError::Terminal(
            "replacement answer dial direction mismatch".into(),
        ));
    }
    let host_control = NodeId::from_hex(&answer.host_node_id)
        .map_err(|_| RecoveryError::Terminal("invalid replacement host control pin".into()))?;
    let host_media = NodeId::from_hex(&answer.host_media_node_id)
        .map_err(|_| RecoveryError::Terminal("invalid replacement host media pin".into()))?;
    if host_control == host_media {
        return Err(RecoveryError::Terminal(
            "replacement host_node_id and host_media_node_id must be distinct".into(),
        ));
    }
    let control_candidates = convert_candidates(&answer.control_candidates);
    let media_candidates = convert_candidates(&answer.media_candidates);
    if control_candidates.is_empty() || media_candidates.is_empty() {
        return Err(RecoveryError::Transient(
            "replacement answer returned no dialable control/media candidates".into(),
        ));
    }
    Ok(ParsedReplaceAnswer {
        host_control,
        host_media,
        control_candidates,
        media_candidates,
    })
}

//! Tolerant JSON decoders for raw-output log lines and Operation record details.

use serde_json::Value;
use sw_client_core::OperationRecord;

use crate::model::LogLine;

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn bool_at(val: &Value, path: &[&str]) -> Option<bool> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_bool()
}

fn u64_at(val: &Value, path: &[&str]) -> Option<u64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_u64()
}

/// Decodes a `line` frame from `GET /v1/output/{machine}`.
#[must_use]
pub(crate) fn decode_output_line(frame_json: &str) -> Option<LogLine> {
    let val: Value = serde_json::from_str(frame_json).ok()?;
    let text = str_at(&val, &["line"])
        .or_else(|| str_at(&val, &["text"]))
        .unwrap_or_default()
        .to_owned();
    let component = str_at(&val, &["component"]).unwrap_or("log").to_owned();
    let timestamp = str_at(&val, &["at"])
        .or_else(|| str_at(&val, &["timestamp"]))
        .unwrap_or("")
        .to_owned();
    Some(LogLine {
        component,
        timestamp,
        text,
    })
}

/// Decoded error, forward listen URL, and proxy status from an Operation record body.
pub(crate) type OperationDetails = (
    Option<(String, Option<String>)>,
    Option<String>,
    Option<(bool, String)>,
);

/// Extracts an optional `(error_message, error_reason)`, listen endpoint, and proxy update from an Operation record body.
#[must_use]
pub(crate) fn decode_operation_details(op: &OperationRecord) -> OperationDetails {
    let Ok(val) = serde_json::from_str::<Value>(&op.body) else {
        return (None, None, None);
    };
    let error_msg = str_at(&val, &["result", "error", "message"])
        .or_else(|| str_at(&val, &["error", "message"]))
        .or_else(|| str_at(&val, &["failure", "message"]))
        .map(str::to_owned);
    let error_reason = str_at(&val, &["result", "error", "reason"])
        .or_else(|| str_at(&val, &["error", "reason"]))
        .or_else(|| str_at(&val, &["failure", "reason"]))
        .map(str::to_owned);
    let error = error_msg.map(|m| (m, error_reason));
    let forward_listen = match (
        str_at(&val, &["result", "listen_host"]),
        u64_at(&val, &["result", "listen_port"]),
    ) {
        (Some(host), Some(port)) if val["result"]["raw_tcp"] == true => {
            Some(format!("{host}:{port}"))
        }
        (Some(host), Some(port)) => Some(format!("http://{host}:{port}/")),
        _ => None,
    };
    let proxy = val.get("result").filter(|r| r.is_object()).and_then(|r| {
        if op.capability.as_deref() != Some(sw_names::MACHINE_PROXY_STATUS_V1) {
            return None;
        }
        let running = bool_at(r, &["running"])
            .or_else(|| bool_at(r, &["active"]))
            .unwrap_or(op.state == "succeeded");
        let detail = str_at(r, &["listen"])
            .or_else(|| str_at(r, &["address"]))
            .or_else(|| str_at(r, &["output"]))
            .unwrap_or("web proxy checked")
            .to_owned();
        Some((running, detail))
    });
    (error, forward_listen, proxy)
}

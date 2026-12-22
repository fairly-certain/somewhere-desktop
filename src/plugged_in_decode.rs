//! Off-UI-thread JSON decoders for `GET /v1/devices/seats` and `GET /v1/devices/status`.

use plugged_in_protocol::{Edge, SeatDescriptor, SeatSourceStatus};
use serde_json::Value;

use crate::plugged_in::{PeerNetworkPath, PeerRemediationHint, parse_edge_str};
use crate::seat_custody::KnownPeerController;

/// Decodes `remediation_hints` (structured objects, or bare strings from older fakes),
/// sorted by ascending priority.
fn decode_remediation_hints_unfiltered(row: &Value) -> Vec<PeerRemediationHint> {
    let Some(arr) = row.get("remediation_hints").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut hints: Vec<PeerRemediationHint> = arr
        .iter()
        .enumerate()
        .filter_map(|(idx, h)| {
            let fallback_priority = u8::try_from(idx + 1).unwrap_or(u8::MAX);
            if let Some(title) = h.as_str() {
                return Some(PeerRemediationHint {
                    id: format!("hint_{}", idx + 1),
                    priority: fallback_priority,
                    title: title.to_owned(),
                    detail: String::new(),
                });
            }
            let str_field = |k: &str| h.get(k).and_then(Value::as_str).map(str::to_owned);
            let title = str_field("title").or_else(|| str_field("detail"))?;
            Some(PeerRemediationHint {
                id: str_field("id").unwrap_or_else(|| format!("hint_{}", idx + 1)),
                priority: h
                    .get("priority")
                    .and_then(Value::as_u64)
                    .and_then(|v| u8::try_from(v).ok())
                    .unwrap_or(fallback_priority),
                detail: str_field("detail")
                    .filter(|d| *d != title)
                    .unwrap_or_default(),
                title,
            })
        })
        .collect();
    hints.sort_by_key(|h| h.priority);
    hints
}

/// Decodes `SeatDescriptor.sources` from a peer row (`sources`, or `descriptor.sources`),
/// skipping entries this build cannot read.
fn decode_seat_sources(row: &Value) -> Option<Vec<SeatSourceStatus>> {
    row.get("sources")
        .or_else(|| row.get("descriptor").and_then(|d| d.get("sources")))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect()
        })
}

/// Pre-decoded diagnostics for one peer row from `GET /v1/devices/status` or `seats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedPeerStatus {
    pub(crate) daemon: String,
    pub(crate) sources: Option<Vec<SeatSourceStatus>>,
    pub(crate) reachable: Option<bool>,
    pub(crate) agent_running: Option<bool>,
    pub(crate) roles: Option<Vec<String>>,
    pub(crate) readiness: Option<String>,
    pub(crate) os: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) has_reachable: bool,
    pub(crate) draining: Option<bool>,
    pub(crate) network_path: Option<PeerNetworkPath>,
    pub(crate) remediation_hints: Option<Vec<PeerRemediationHint>>,
}

impl DecodedPeerStatus {
    fn from_row(daemon: String, row: &Value) -> Self {
        let os = row
            .get("os")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != "unknown")
            .map(str::to_owned);
        let reachable = row.get("reachable").and_then(Value::as_bool);
        Self {
            daemon,
            sources: decode_seat_sources(row),
            reachable,
            has_reachable: row.get("reachable").is_some(),
            agent_running: row.get("agent_running").and_then(Value::as_bool),
            roles: row.get("roles").and_then(Value::as_array).map(|roles| {
                roles
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            }),
            readiness: row
                .get("readiness")
                .and_then(Value::as_str)
                .map(str::to_owned),
            os,
            error: row.get("error").and_then(Value::as_str).map(str::to_owned),
            draining: row.get("draining").and_then(Value::as_bool),
            network_path: PeerNetworkPath::from_row(row),
            remediation_hints: row
                .get("remediation_hints")
                .is_some()
                .then(|| decode_remediation_hints_unfiltered(row)),
        }
    }
}

/// Pre-decoded `GET /v1/devices/status` snapshot (parsed off the UI thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedDaemonStatus {
    pub(crate) local_draining: Option<bool>,
    pub(crate) peers: Vec<DecodedPeerStatus>,
}

/// Pre-decoded `local` section of `GET /v1/devices/seats`.
#[derive(Debug, Clone)]
pub(crate) struct DecodedLocalSeats {
    pub(crate) running: bool,
    pub(crate) error: Option<String>,
    pub(crate) descriptor: Option<Result<SeatDescriptor, String>>,
}

/// Pre-decoded peer row of `GET /v1/devices/seats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedPeerRow {
    pub(crate) daemon: String,
    pub(crate) display_name: String,
    pub(crate) remembered_edge: Edge,
    pub(crate) os: String,
    pub(crate) form_factor: String,
    pub(crate) error: Option<String>,
    pub(crate) status: DecodedPeerStatus,
    pub(crate) known_controllers: Vec<KnownPeerController>,
}

/// Pre-decoded `GET /v1/devices/seats` snapshot (parsed off the UI thread).
#[derive(Debug, Clone)]
pub(crate) struct DecodedDaemonSeats {
    pub(crate) local: Option<DecodedLocalSeats>,
    pub(crate) peers: Option<Vec<DecodedPeerRow>>,
}

/// Parses `GET /v1/devices/status` off the UI thread.
#[must_use]
pub(crate) fn decode_daemon_status_json(raw: &str) -> Option<DecodedDaemonStatus> {
    let root = serde_json::from_str::<Value>(raw).ok()?;
    let local_draining = root
        .get("local")
        .and_then(|l| l.get("draining"))
        .and_then(Value::as_bool);
    let peers = root
        .get("peers")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let daemon = row.get("daemon").and_then(Value::as_str)?;
                    Some(DecodedPeerStatus::from_row(daemon.to_owned(), row))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(DecodedDaemonStatus {
        local_draining,
        peers,
    })
}

/// Parses `GET /v1/devices/seats` (including `SeatDescriptor`) off the UI thread.
pub(crate) fn decode_daemon_seats_json(raw: &str) -> Result<DecodedDaemonSeats, String> {
    let root = serde_json::from_str::<Value>(raw)
        .map_err(|_| "failed to parse /v1/devices/seats JSON".to_owned())?;
    let local = root.get("local").map(|local| {
        let running = local
            .get("agent_running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let error = local
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let descriptor = if running {
            local.get("descriptor").map(|desc_val| {
                serde_json::from_value::<SeatDescriptor>(desc_val.clone())
                    .map_err(|e| format!("failed to decode seat descriptor: {e}"))
            })
        } else {
            None
        };
        DecodedLocalSeats {
            running,
            error,
            descriptor,
        }
    });
    let peers = root
        .get("peers")
        .and_then(Value::as_array)
        .map(|peers_arr| {
            peers_arr
                .iter()
                .filter_map(|row| {
                    let daemon = row.get("daemon").and_then(Value::as_str)?;
                    let display_name = row
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or(daemon)
                        .to_owned();
                    let remembered_edge = parse_edge_str(
                        row.get("remembered_edge")
                            .and_then(Value::as_str)
                            .unwrap_or("left"),
                    );
                    let known_controllers = row
                        .get("known_controllers")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(KnownPeerController::from_row)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(DecodedPeerRow {
                        daemon: daemon.to_owned(),
                        display_name,
                        remembered_edge,
                        os: row
                            .get("os")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned(),
                        form_factor: row
                            .get("form_factor")
                            .and_then(Value::as_str)
                            .unwrap_or("desktop")
                            .to_owned(),
                        error: row.get("error").and_then(Value::as_str).map(str::to_owned),
                        status: DecodedPeerStatus::from_row(daemon.to_owned(), row),
                        known_controllers,
                    })
                })
                .collect()
        });
    Ok(DecodedDaemonSeats { local, peers })
}

//! Fleet Convergence state: each enrolled host's running release (`PeerClaimV2.release` as the
//! `peers` View carries it), its drift from a target, the five convergence waves, and the
//! rollout, quarantine and snooze form buffers the Updates & Fleet panel edits.
//!
//! The daemon owns convergence policy (`fleet.converge.v1`); this module only shapes the
//! request a person builds and counts what each wave would touch.

use rune::TextEdit;
use serde_json::Value;
use sw_client_core::{FleetConvergeRequest, PeerRow, ViewPage};

use crate::updates::version_is_newer;

/// One enrolled host and the release it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct FleetPeer {
    pub(crate) daemon: String,
    pub(crate) name: String,
    pub(crate) is_self: bool,
    pub(crate) gateway: bool,
    pub(crate) version: Option<String>,
    pub(crate) channel: Option<String>,
    pub(crate) manifest_digest: Option<String>,
    pub(crate) platform: Option<String>,
    /// The peer's own convergence state (`available`, `staged`, `error`, ...).
    pub(crate) update_state: Option<String>,
    pub(crate) last_error: Option<String>,
    pub(crate) sandboxes: usize,
}

/// How a host's release compares with the rollout target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drift {
    Current,
    Behind,
    Ahead,
    Unknown,
}

impl Drift {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Current => "On target",
            Self::Behind => "Behind",
            Self::Ahead => "Ahead",
            Self::Unknown => "Unknown",
        }
    }
}

fn plain_version(v: &str) -> &str {
    v.trim().trim_start_matches('v')
}

/// `version` against `target` (a leading `v` is ignored on both).
#[must_use]
pub(crate) fn drift(version: Option<&str>, target: &str) -> Drift {
    let (Some(v), t) = (version.map(plain_version), plain_version(target)) else {
        return Drift::Unknown;
    };
    if v.is_empty() || t.is_empty() {
        Drift::Unknown
    } else if v == t {
        Drift::Current
    } else if version_is_newer(t, v) {
        Drift::Behind
    } else if version_is_newer(v, t) {
        Drift::Ahead
    } else {
        Drift::Unknown
    }
}

/// Decodes each live peer's release from the `peers` View (rows may nest the claim under
/// `peer`); revoked and identity-quarantined peers are left out.
#[must_use]
pub(crate) fn decode_peer_releases(page: &ViewPage) -> Vec<FleetPeer> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<FleetPeer> = rows
        .iter()
        .filter_map(|row| {
            let cur = row.get("current").unwrap_or(row);
            let peer = cur.get("peer").filter(|v| v.is_object()).unwrap_or(cur);
            let p: PeerRow = serde_json::from_value(peer.clone()).ok()?;
            if p.daemon.is_empty() || p.revoked_at.is_some() || p.quarantined.is_some() {
                return None;
            }
            let release = p.release.clone().unwrap_or_default();
            let name = p
                .display_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .or_else(|| (!p.node.is_empty()).then(|| p.node.clone()))
                .unwrap_or_else(|| p.daemon.clone());
            Some(FleetPeer {
                name,
                is_self: p.is_self,
                gateway: p.roles.iter().any(|r| r.eq_ignore_ascii_case("gateway")),
                version: Some(release.version)
                    .filter(|v| !v.is_empty())
                    .or_else(|| p.build.clone().filter(|b| !b.is_empty())),
                channel: release.channel.map(|c| c.as_str().to_owned()),
                manifest_digest: release.manifest_digest,
                platform: release.platform,
                update_state: p
                    .update_status
                    .as_ref()
                    .map(|u| u.state.as_str().to_owned()),
                last_error: p.update_status.and_then(|u| u.last_error),
                sandboxes: 0,
                daemon: p.daemon,
            })
        })
        .collect();
    out.sort_by(|a, b| b.is_self.cmp(&a.is_self).then_with(|| a.name.cmp(&b.name)));
    out
}

/// How many targets each convergence wave touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct WaveCounts {
    pub(crate) canary: usize,
    pub(crate) gateways: usize,
    pub(crate) hosts: usize,
    pub(crate) sandboxes: usize,
    pub(crate) clients: usize,
}

impl WaveCounts {
    /// `(label, count)` in rollout order.
    #[must_use]
    pub(crate) fn waves(self) -> [(&'static str, usize); 5] {
        [
            ("Wave 1 Canary", self.canary),
            ("Wave 2 Gateways", self.gateways),
            ("Wave 3 Hosts & Bundles", self.hosts),
            ("Wave 4 Sandboxes", self.sandboxes),
            ("Wave 5 Clients", self.clients),
        ]
    }
}

/// The channels `fleet.converge.v1` accepts, in picker order.
pub(crate) const CHANNELS: [&str; 4] = ["stable", "beta", "canary", "local"];

/// The rollout, quarantine and snooze form the Fleet panel edits.
#[derive(Debug, Clone, Default)]
pub(crate) struct FleetForm {
    pub(crate) target_version: TextEdit,
    pub(crate) channel_idx: usize,
    /// The canary host's daemon ID (`None` lets the daemon pick).
    pub(crate) canary: Option<String>,
    pub(crate) defer_offline: bool,
    pub(crate) batch_size: TextEdit,
    pub(crate) quarantine_version: TextEdit,
    pub(crate) quarantine_reason: TextEdit,
    /// A `fleet.converge.v1` dry run is in flight.
    pub(crate) dry_run_pending: bool,
}

/// The Fleet panel's state.
#[derive(Debug, Clone, Default)]
pub(crate) struct FleetState {
    pub(crate) peers: Vec<FleetPeer>,
    /// The Updates section shows Fleet Convergence instead of this desktop and host.
    pub(crate) show_fleet: bool,
    pub(crate) form: FleetForm,
}

impl FleetState {
    /// The version the rollout targets: the form's, else the host's available release.
    #[must_use]
    pub(crate) fn target(&self, host_available: Option<&str>) -> String {
        let typed = self.form.target_version.text.trim();
        if typed.is_empty() {
            host_available.unwrap_or_default().to_owned()
        } else {
            typed.to_owned()
        }
    }

    /// Peers not yet on `target`.
    #[must_use]
    pub(crate) fn drifting(&self, target: &str) -> usize {
        self.peers
            .iter()
            .filter(|p| drift(p.version.as_deref(), target) != Drift::Current)
            .count()
    }

    /// Whether the chosen canary is this host while later waves would follow it: a failed
    /// canary would then take down the machine running the rollout.
    #[must_use]
    pub(crate) fn local_canary_warning(&self) -> bool {
        let Some(canary) = &self.form.canary else {
            return false;
        };
        self.peers.iter().any(|p| &p.daemon == canary && p.is_self) && self.peers.len() > 1
    }

    /// What each wave would touch, given `sandboxes` known machines and `clients` presences.
    #[must_use]
    pub(crate) fn wave_counts(&self, sandboxes: usize, clients: usize) -> WaveCounts {
        let canary = self.form.canary.as_ref();
        let in_canary = |p: &FleetPeer| canary.is_some_and(|c| *c == p.daemon);
        WaveCounts {
            canary: usize::from(canary.is_some()),
            gateways: self
                .peers
                .iter()
                .filter(|p| p.gateway && !in_canary(p))
                .count(),
            hosts: self
                .peers
                .iter()
                .filter(|p| !p.gateway && !in_canary(p))
                .count(),
            sandboxes,
            clients,
        }
    }

    /// Builds the `fleet.converge.v1` request from the form.
    pub(crate) fn request(
        &self,
        host_available: Option<&str>,
    ) -> Result<FleetConvergeRequest, String> {
        let target = self.target(host_available);
        if target.is_empty() {
            return Err("Enter a target version first.".into());
        }
        let batch = self.form.batch_size.text.trim();
        let batch_size = if batch.is_empty() {
            None
        } else {
            Some(
                batch
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or("Batch size must be a whole number from 1 to 100.")?,
            )
        };
        let canary = self.form.canary.clone();
        let others = |gateway: bool| -> Vec<String> {
            self.peers
                .iter()
                .filter(|p| p.gateway == gateway && Some(&p.daemon) != canary.as_ref())
                .map(|p| p.daemon.clone())
                .collect()
        };
        Ok(FleetConvergeRequest {
            channel: CHANNELS.get(self.form.channel_idx).map(|c| (*c).to_owned()),
            canary_host: canary.clone(),
            gateways: others(true),
            hosts: others(false),
            batch_size,
            defer_offline: Some(self.form.defer_offline),
            ..FleetConvergeRequest::new(target)
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn page(rows: Value) -> ViewPage {
        ViewPage {
            name: "peers".into(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: json!({ "rows": rows }).to_string(),
        }
    }

    fn peers() -> Vec<FleetPeer> {
        decode_peer_releases(&page(json!([
            { "daemon": "dmn_self", "self": true, "display_name": "studio", "node": "studio", "epoch": 1, "enrolled_at": "x",
              "release": { "version": "0.44.0", "channel": "stable", "manifest_digest": "sha256:aa", "platform": "linux-amd64" } },
            { "current": { "peer": { "daemon": "dmn_gw", "node": "edge", "roles": ["gateway"], "epoch": 1, "enrolled_at": "x",
              "release": { "version": "v0.45.0", "channel": "beta" },
              "update_status": { "state": "error", "last_error": "disk full" } } } },
            { "daemon": "dmn_old", "node": "nas", "build": "0.43.2", "epoch": 1, "enrolled_at": "x" },
            { "daemon": "dmn_gone", "node": "gone", "revoked_at": "2026-12-01T00:00:00Z", "epoch": 1, "enrolled_at": "x" },
            { "daemon": "dmn_bad", "node": "bad", "quarantined": { "reason": "x" }, "epoch": 1, "enrolled_at": "x" },
            { "node": "no-daemon" }
        ])))
    }

    #[test]
    fn decodes_peer_releases_and_skips_revoked_or_quarantined() {
        let p = peers();
        assert_eq!(
            p.iter().map(|p| p.daemon.as_str()).collect::<Vec<_>>(),
            ["dmn_self", "dmn_gw", "dmn_old"]
        );
        assert_eq!(p[0].name, "studio");
        assert_eq!(p[0].channel.as_deref(), Some("stable"));
        assert_eq!(p[0].manifest_digest.as_deref(), Some("sha256:aa"));
        assert_eq!(p[0].platform.as_deref(), Some("linux-amd64"));
        assert!(p[1].gateway);
        assert_eq!(p[1].update_state.as_deref(), Some("error"));
        assert_eq!(p[1].last_error.as_deref(), Some("disk full"));
        assert_eq!(
            p[2].version.as_deref(),
            Some("0.43.2"),
            "falls back to build"
        );
        assert!(
            decode_peer_releases(&ViewPage {
                body: "nope".into(),
                ..page(json!([]))
            })
            .is_empty()
        );
    }

    #[test]
    fn drift_against_target() {
        assert_eq!(drift(Some("0.45.0"), "v0.45.0"), Drift::Current);
        assert_eq!(drift(Some("0.44.0"), "0.45.0"), Drift::Behind);
        assert_eq!(drift(Some("0.46.0"), "0.45.0"), Drift::Ahead);
        assert_eq!(drift(None, "0.45.0"), Drift::Unknown);
        assert_eq!(drift(Some("dev"), "0.45.0"), Drift::Unknown);
        let fleet = FleetState {
            peers: peers(),
            ..FleetState::default()
        };
        assert_eq!(fleet.drifting("0.45.0"), 2);
    }

    #[test]
    fn builds_waves_and_request_with_canary_and_validation() {
        let mut fleet = FleetState {
            peers: peers(),
            ..FleetState::default()
        };
        assert!(fleet.request(None).is_err_and(|e| e.contains("target")));
        assert_eq!(fleet.target(Some("0.45.0")), "0.45.0");

        fleet.form.canary = Some("dmn_old".into());
        fleet.form.defer_offline = true;
        fleet.form.channel_idx = 1;
        fleet.form.batch_size.text = "10".into();
        let counts = fleet.wave_counts(4, 2);
        assert_eq!(
            counts,
            WaveCounts {
                canary: 1,
                gateways: 1,
                hosts: 1,
                sandboxes: 4,
                clients: 2
            }
        );
        assert_eq!(counts.waves()[4], ("Wave 5 Clients", 2));
        let req = fleet.request(Some("0.45.0")).unwrap();
        assert_eq!(req.target_version, "0.45.0");
        assert_eq!(req.canary_host.as_deref(), Some("dmn_old"));
        assert_eq!(req.gateways, ["dmn_gw"]);
        assert_eq!(req.hosts, ["dmn_self"]);
        assert_eq!(req.channel.as_deref(), Some("beta"));
        assert_eq!(req.batch_size, Some(10));
        assert_eq!(req.defer_offline, Some(true));
        assert!(!fleet.local_canary_warning());

        fleet.form.canary = Some("dmn_self".into());
        assert!(fleet.local_canary_warning());
        fleet.form.batch_size.text = "500".into();
        assert!(
            fleet
                .request(Some("0.45.0"))
                .is_err_and(|e| e.contains("Batch"))
        );
    }
}

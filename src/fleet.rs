//! Fleet Convergence state: each enrolled host's running release (`PeerClaimV2.release` as the
//! `peers` View carries it), its drift from a target, the five convergence waves, and the
//! rollout, quarantine and snooze form buffers the Updates & Fleet panel edits.
//!
//! The daemon owns convergence policy (`fleet.converge.v1`); this module only shapes the
//! request a person builds. [`FleetState::plan`] is the single place that request is built:
//! the confirmation preview's wave counts and the submitted arrays both come from the same
//! [`FleetPlan`], so what a person confirms is exactly what is sent.

use rune::TextEdit;
use serde_json::Value;
#[cfg(test)]
use sw_client_core::ViewPage;
use sw_client_core::{FleetConvergeRequest, PeerRow};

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
#[cfg(test)]
#[must_use]
pub(crate) fn decode_peer_releases(page: &ViewPage) -> Vec<FleetPeer> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_peer_releases_from_value(&root)
}

/// Decodes each live peer's release from an already-parsed `peers` JSON document.
#[must_use]
pub(crate) fn decode_peer_releases_from_value(root: &Value) -> Vec<FleetPeer> {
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

/// Which host runs Wave 1.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum CanaryPick {
    /// The first eligible remote peer (none when there is no remote peer).
    #[default]
    Default,
    /// This daemon ID.
    Host(String),
    /// Skip Wave 1 (needs [`FleetForm::skip_canary_ack`]).
    Skip,
}

/// The rollout, quarantine and snooze form the Fleet panel edits.
#[derive(Debug, Clone, Default)]
pub(crate) struct FleetForm {
    pub(crate) target_version: TextEdit,
    pub(crate) channel_idx: usize,
    pub(crate) canary: CanaryPick,
    /// The person confirmed rolling out with no canary (Wave 1 skipped).
    pub(crate) skip_canary_ack: bool,
    pub(crate) defer_offline: bool,
    pub(crate) batch_size: TextEdit,
    pub(crate) quarantine_version: TextEdit,
    pub(crate) quarantine_reason: TextEdit,
    /// A local `host.upgrade.v1` dry run is in flight.
    pub(crate) dry_run_pending: bool,
}

/// A rollout ready to confirm: the exact request submitted, the workspace context its Wave 4
/// sandbox names were chosen from, plus the Wave 5 client count (the daemon reloads every
/// registered client, so the request names none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FleetPlan {
    request: FleetConvergeRequest,
    context: String,
    clients: usize,
}

impl FleetPlan {
    /// The `fleet.converge.v1` request this plan submits.
    #[must_use]
    pub(crate) fn to_request(&self) -> FleetConvergeRequest {
        self.request.clone()
    }

    /// The workspace context the Wave 4 sandbox names belong to; sent on the wire so preview
    /// and submission always resolve against the same context.
    #[must_use]
    pub(crate) fn context(&self) -> &str {
        &self.context
    }

    #[must_use]
    pub(crate) fn target(&self) -> &str {
        &self.request.target_version
    }

    /// What each wave touches, counted from the request's own arrays.
    #[must_use]
    pub(crate) fn wave_counts(&self) -> WaveCounts {
        let r = &self.request;
        WaveCounts {
            canary: usize::from(r.canary_host.is_some()),
            gateways: r.gateways.len(),
            hosts: r.hosts.len() + r.bundles.len(),
            sandboxes: r.sandboxes.len(),
            clients: self.clients,
        }
    }

    /// Whether any wave after the canary acts (the daemon's own rule).
    #[must_use]
    pub(crate) fn has_later_waves(&self) -> bool {
        let r = &self.request;
        !r.gateways.is_empty()
            || !r.hosts.is_empty()
            || !r.bundles.is_empty()
            || !r.sandboxes.is_empty()
            || self.clients > 0
    }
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
    /// The typed sandbox batch size: `None` when blank (auto), or why it is invalid.
    pub(crate) fn batch_size(&self) -> Result<Option<u32>, &'static str> {
        let batch = self.form.batch_size.text.trim();
        if batch.is_empty() {
            return Ok(None);
        }
        batch
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .map(Some)
            .ok_or("Batch size must be a whole number from 1 to 100.")
    }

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

    /// Remote peers, in picker order: the hosts that may run Wave 1.
    pub(crate) fn remote_peers(&self) -> impl Iterator<Item = &FleetPeer> {
        self.peers.iter().filter(|p| !p.is_self)
    }

    /// The canary daemon the form resolves to (`None` skips Wave 1).
    #[must_use]
    pub(crate) fn canary(&self) -> Option<&str> {
        match &self.form.canary {
            CanaryPick::Default => self.remote_peers().next().map(|p| p.daemon.as_str()),
            CanaryPick::Host(daemon) => Some(daemon),
            CanaryPick::Skip => None,
        }
    }

    /// Whether the resolved canary is this host.
    #[must_use]
    pub(crate) fn canary_is_local(&self) -> bool {
        self.canary()
            .is_some_and(|c| self.peers.iter().any(|p| p.daemon == c && p.is_self))
    }

    /// Builds the rollout from the form: `context` is the workspace context whose local
    /// running `sandboxes` are included, `clients` the registered client count. Refuses an
    /// invalid batch size, an unknown canary, a rollout with no canary the person has not
    /// acknowledged, and this host as canary while any later wave (including Wave 5 clients)
    /// would follow it.
    pub(crate) fn plan(
        &self,
        host_available: Option<&str>,
        context: &str,
        sandboxes: Vec<String>,
        clients: usize,
    ) -> Result<FleetPlan, String> {
        let target = self.target(host_available);
        if target.is_empty() {
            return Err("Enter a target version first.".into());
        }
        let batch_size = self.batch_size()?;
        let canary = self.canary().map(str::to_owned);
        if let Some(c) = &canary
            && !self.peers.iter().any(|p| &p.daemon == c)
        {
            return Err("The chosen canary host is no longer enrolled. Pick another.".into());
        }
        if canary.is_none() && !self.form.skip_canary_ack {
            return Err(
                "Pick a canary host, or choose \"No canary (skip Wave 1)\" and confirm it.".into(),
            );
        }
        let others = |gateway: bool| -> Vec<String> {
            self.peers
                .iter()
                .filter(|p| p.gateway == gateway && Some(&p.daemon) != canary.as_ref())
                .map(|p| p.daemon.clone())
                .collect()
        };
        let (gateways, hosts) = (others(true), others(false));
        let bound_context = Some(context.trim())
            .filter(|c| !c.is_empty())
            .unwrap_or("default")
            .to_owned();
        let plan = FleetPlan {
            request: FleetConvergeRequest {
                channel: CHANNELS.get(self.form.channel_idx).map(|c| (*c).to_owned()),
                canary_host: canary,
                gateways,
                hosts,
                sandboxes,
                batch_size,
                defer_offline: Some(self.form.defer_offline),
                ..FleetConvergeRequest::new(target)
            },
            context: bound_context,
            clients,
        };
        if self.canary_is_local() && plan.has_later_waves() {
            return Err("This host can't be the canary while later waves follow it (including Wave 5 clients such as this desktop): it only activates the release after the rollout returns. Pick a remote peer as canary.".into());
        }
        Ok(plan)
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

    fn sandboxes() -> Vec<String> {
        vec!["local/sbx-a".into(), "local/sbx-b".into()]
    }

    #[test]
    fn plan_preview_counts_match_the_submitted_request_exactly() {
        let mut fleet = FleetState {
            peers: peers(),
            ..FleetState::default()
        };
        assert!(
            fleet
                .plan(None, "default", vec![], 0)
                .is_err_and(|e| e.contains("target"))
        );
        assert_eq!(fleet.target(Some("0.45.0")), "0.45.0");

        fleet.form.canary = CanaryPick::Host("dmn_old".into());
        fleet.form.defer_offline = true;
        fleet.form.channel_idx = 1;
        fleet.form.batch_size.text = "10".into();
        let plan = fleet
            .plan(Some("0.45.0"), "vsware", sandboxes(), 2)
            .unwrap();
        assert_eq!(plan.context(), "vsware");
        let req = plan.to_request();
        assert_eq!(req.target_version, "0.45.0");
        assert_eq!(req.canary_host.as_deref(), Some("dmn_old"));
        assert_eq!(req.gateways, ["dmn_gw"]);
        assert_eq!(req.hosts, ["dmn_self"]);
        assert_eq!(req.sandboxes, sandboxes());
        assert_eq!(req.channel.as_deref(), Some("beta"));
        assert_eq!(req.batch_size, Some(10));
        assert_eq!(req.defer_offline, Some(true));
        let counts = plan.wave_counts();
        assert_eq!(
            counts,
            WaveCounts {
                canary: 1,
                gateways: req.gateways.len(),
                hosts: req.hosts.len() + req.bundles.len(),
                sandboxes: req.sandboxes.len(),
                clients: 2
            }
        );
        assert_eq!(counts.waves()[3], ("Wave 4 Sandboxes", 2));

        fleet.form.batch_size.text = "500".into();
        assert!(
            fleet
                .plan(Some("0.45.0"), "default", vec![], 0)
                .is_err_and(|e| e.contains("Batch"))
        );
    }

    #[test]
    fn default_canary_is_the_first_remote_peer_never_a_silent_skip() {
        let mut fleet = FleetState {
            peers: peers(),
            ..FleetState::default()
        };
        // Default: the first remote peer, so Wave 1 runs.
        let req = fleet
            .plan(Some("0.45.0"), "default", vec![], 1)
            .unwrap()
            .to_request();
        assert_eq!(req.canary_host.as_deref(), Some("dmn_gw"));
        assert_eq!(req.gateways, Vec::<String>::new());
        // Skipping Wave 1 needs an explicit acknowledgement.
        fleet.form.canary = CanaryPick::Skip;
        assert!(
            fleet
                .plan(Some("0.45.0"), "default", vec![], 1)
                .is_err_and(|e| e.contains("No canary"))
        );
        fleet.form.skip_canary_ack = true;
        let plan = fleet.plan(Some("0.45.0"), "", vec![], 1).unwrap();
        assert_eq!(plan.context(), "default");
        assert_eq!(plan.to_request().canary_host, None);
        assert_eq!(plan.wave_counts().canary, 0);
        // With no remote peer, the default resolves to no canary and needs the same ack.
        let alone = FleetState {
            peers: vec![peers().remove(0)],
            ..FleetState::default()
        };
        assert_eq!(alone.canary(), None);
        assert!(
            alone
                .plan(Some("0.45.0"), "default", vec![], 0)
                .is_err_and(|e| e.contains("No canary"))
        );
        // A canary that left the fleet is refused.
        fleet.form.canary = CanaryPick::Host("dmn_gone".into());
        assert!(
            fleet
                .plan(Some("0.45.0"), "default", vec![], 0)
                .is_err_and(|e| e.contains("enrolled"))
        );
    }

    #[test]
    fn local_canary_is_blocked_whenever_any_later_wave_exists() {
        let mut fleet = FleetState {
            peers: peers(),
            ..FleetState::default()
        };
        fleet.form.canary = CanaryPick::Host("dmn_self".into());
        assert!(fleet.canary_is_local());
        // Other hosts follow it.
        assert!(
            fleet
                .plan(Some("0.45.0"), "default", vec![], 0)
                .is_err_and(|e| e.contains("canary"))
        );
        // Only this host, but Wave 5 clients (this desktop) follow it.
        let mut alone = FleetState {
            peers: vec![peers().remove(0)],
            ..FleetState::default()
        };
        alone.form.canary = CanaryPick::Host("dmn_self".into());
        assert!(
            alone
                .plan(Some("0.45.0"), "default", vec![], 1)
                .is_err_and(|e| e.contains("Wave 5"))
        );
        // ...or sandboxes do.
        assert!(
            alone
                .plan(Some("0.45.0"), "default", sandboxes(), 0)
                .is_err()
        );
        // Nothing follows: this host alone may be its own canary.
        assert!(alone.plan(Some("0.45.0"), "default", vec![], 0).is_ok());
    }
}

//! Carrier tier badge, `Relayed · Low-Bandwidth` capped-recovery pill and the toggleable
//! 10 Hz Live Waterfall & Stress Suite HUD for the screen viewer (ADR-006).
//!
//! Built on the `plugged-in` 0.2.0 wire types: [`CarrierTier`], [`is_capped_recovery_relayed`],
//! [`StressPreset`] and [`StressDirective`]. Under `plugged-in-live` the samples also feed
//! `plugged-in-session`'s `WaterfallRecorder` and flight-recorder bundle export.
//!
//! Pure state only: no I/O, no clocks.

use std::collections::VecDeque;

use plugged_in_protocol::{
    ActiveScreenSession, NetworkPath, RELAYED_MAX_BITRATE_BPS, RELAYED_MAX_FPS, StressDirective,
    StressPreset, is_capped_recovery_relayed,
};
pub(crate) use plugged_in_protocol::{CarrierTier, RELAYED_LOW_BANDWIDTH_LABEL};

use crate::plugged_in::PeerNetworkPath;

/// `CappedRecovery` video bitrate ceiling while media is relayed.
pub(crate) const CAPPED_RECOVERY_MAX_MBPS: f64 = RELAYED_MAX_BITRATE_BPS as f64 / 1_000_000.0;
/// `CappedRecovery` frame-rate ceiling while media is relayed.
pub(crate) const CAPPED_RECOVERY_MAX_FPS: f64 = RELAYED_MAX_FPS as f64;
/// One waterfall bin per 100 ms (10 Hz).
pub(crate) const WATERFALL_SAMPLE_INTERVAL_MS: u64 = 100;
/// 5 s of history at 10 Hz.
pub(crate) const WATERFALL_CAPACITY: usize = 50;
const CAP_EPSILON: f64 = 0.05;

/// The built-in stress presets the HUD offers, in display order.
pub(crate) const STRESS_PRESETS: [StressPreset; 3] = [
    StressPreset::PathRoam,
    StressPreset::NetemLoss2Pct,
    StressPreset::AbrKeyframeSweep,
];

/// Wall-clock milliseconds used to bin live waterfall samples.
#[cfg(feature = "plugged-in-live")]
#[expect(
    clippy::disallowed_methods,
    reason = "debt(time): 100 ms waterfall bins for the live viewer HUD"
)]
#[must_use]
pub(crate) fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Carrier badge text. The capped-recovery flag never changes the tier name: the
/// `Relayed · Low-Bandwidth` pill says that separately.
#[must_use]
pub(crate) const fn carrier_label(tier: CarrierTier) -> &'static str {
    tier.with_capped_recovery(false).display_label()
}

/// Human label and HUD key for a stress preset.
#[must_use]
pub(crate) const fn stress_preset_label(preset: StressPreset) -> &'static str {
    match preset {
        StressPreset::PathRoam => "Path Roam",
        StressPreset::NetemLoss2Pct => "Netem 2% Loss",
        StressPreset::AbrKeyframeSweep => "ABR Keyframe Sweep",
    }
}

/// Map the canonical peer route onto the `plugged-in` `NetworkPath`.
#[must_use]
pub(crate) fn network_path_of(path: &PeerNetworkPath) -> NetworkPath {
    match path {
        PeerNetworkPath::DirectLan => NetworkPath::DirectLan,
        PeerNetworkPath::TailscaleDirect => NetworkPath::TailscaleDirect,
        PeerNetworkPath::TailscalePeerRelay => NetworkPath::TailscalePeerRelay,
        PeerNetworkPath::TailscaleDerp { region } => NetworkPath::TailscaleDerp {
            region: region.clone(),
        },
        PeerNetworkPath::Idle => NetworkPath::Idle,
        PeerNetworkPath::Unavailable => NetworkPath::Unavailable,
    }
}

/// Carrier tier plus whether media is relayed (DERP, peer relay or `iroh` relay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkRoute {
    pub(crate) tier: CarrierTier,
    pub(crate) relayed: bool,
}

impl Default for LinkRoute {
    fn default() -> Self {
        Self::new(CarrierTier::DirectLan, false)
    }
}

impl LinkRoute {
    /// A route on `tier`; `https_relayed` adds a relay the tier alone does not show.
    #[must_use]
    pub(crate) const fn new(tier: CarrierTier, https_relayed: bool) -> Self {
        let relayed = https_relayed || tier.is_relayed();
        Self {
            tier: tier.with_capped_recovery(relayed),
            relayed,
        }
    }

    /// The live route from the viewer's carrier tier and canonical network path
    /// (`is_capped_recovery_relayed`: sovereign `iroh-relay`, Tailscale DERP, or peer relay).
    #[must_use]
    pub(crate) const fn from_carrier(tier: CarrierTier, path: &NetworkPath) -> Self {
        Self::new(
            tier,
            tier.is_capped_recovery() || is_capped_recovery_relayed(tier, path),
        )
    }

    #[cfg_attr(
        not(any(test, feature = "plugged-in-live")),
        expect(
            dead_code,
            reason = "fed by the live viewer's transport discovery callback"
        )
    )]
    /// Map the viewer's transport label (`Direct LAN`, `Tailscale`, `Tailscale DERP`, `Iroh …`).
    #[must_use]
    pub(crate) fn from_transport_label(label: &str) -> Self {
        let lower = label.to_ascii_lowercase();
        if lower.contains("iroh") {
            let tier = if lower.contains("relay") {
                CarrierTier::IrohRelay {
                    capped_recovery: true,
                }
            } else {
                CarrierTier::IrohDirect
            };
            return Self::new(tier, false);
        }
        if lower.contains("tailscale") || lower.contains("tailnet") {
            let path = if lower.contains("derp") {
                NetworkPath::TailscaleDerp {
                    region: String::new(),
                }
            } else if lower.contains("relay") {
                NetworkPath::TailscalePeerRelay
            } else {
                NetworkPath::TailscaleDirect
            };
            return Self::from_carrier(CarrierTier::from_network_path(&path), &path);
        }
        Self::new(CarrierTier::DirectLan, false)
    }

    /// Map the canonical peer route. `Idle` / `Unavailable` carry no media.
    #[must_use]
    pub(crate) fn from_peer_path(path: &PeerNetworkPath) -> Option<Self> {
        let path = network_path_of(path);
        match CarrierTier::from_network_path(&path) {
            CarrierTier::Idle | CarrierTier::Unavailable => None,
            tier => Some(Self::from_carrier(tier, &path)),
        }
    }

    /// The route `swd` reports for a hosted or viewed session (`carrier_tier` and
    /// `is_relayed_low_bandwidth`). `None` before the session reports a carrier.
    #[must_use]
    pub(crate) fn from_active_session(session: &ActiveScreenSession) -> Option<Self> {
        match session.carrier_tier {
            CarrierTier::Idle | CarrierTier::Unavailable if !session.is_relayed_low_bandwidth => {
                None
            }
            tier => Some(Self::new(tier, session.is_relayed_low_bandwidth)),
        }
    }

    /// Carrier badge text.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        carrier_label(self.tier)
    }

    /// Default-on Tier 3B `CappedRecovery` applies whenever media is relayed.
    #[must_use]
    pub(crate) const fn capped_recovery(self) -> bool {
        self.relayed
    }

    /// Alias for [`Self::capped_recovery`], driving the relayed low-bandwidth cap banner (`F-20`).
    #[must_use]
    pub(crate) const fn is_capped_recovery(self) -> bool {
        self.capped_recovery()
    }

    #[must_use]
    pub(crate) const fn recovery_pill(self) -> Option<&'static str> {
        if self.capped_recovery() {
            Some(RELAYED_LOW_BANDWIDTH_LABEL)
        } else {
            None
        }
    }
}

/// One 100 ms waterfall bin.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct WaterfallSample {
    pub(crate) at_ms: u64,
    pub(crate) fps: f64,
    pub(crate) bitrate_mbps: f64,
    pub(crate) rtt_ms: Option<f64>,
    pub(crate) capped: bool,
}

impl WaterfallSample {
    #[must_use]
    pub(crate) fn breaches_cap(&self) -> bool {
        self.capped
            && (self.bitrate_mbps > CAPPED_RECOVERY_MAX_MBPS + CAP_EPSILON
                || self.fps > CAPPED_RECOVERY_MAX_FPS + CAP_EPSILON)
    }

    /// The `plugged-in-session` 10 Hz waterfall snapshot for this bin on `route`.
    #[cfg(feature = "plugged-in-live")]
    #[must_use]
    pub(crate) fn snapshot(self, route: LinkRoute) -> plugged_in_session::WaterfallSnapshot {
        plugged_in_session::WaterfallSnapshot {
            ts_us: self.at_ms.saturating_mul(1_000),
            wire_rtt_us: (self.rtt_ms.unwrap_or_default() * 1_000.0) as u32,
            bitrate_kbps: (self.bitrate_mbps * 1_000.0) as u32,
            fps: self.fps as f32,
            carrier_tier: route.tier,
            relayed_low_bandwidth: route.capped_recovery(),
            ..plugged_in_session::WaterfallSnapshot::default()
        }
    }
}

/// Aggregates over the current waterfall window.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct WaterfallSummary {
    pub(crate) samples: usize,
    pub(crate) fps_mean: f64,
    pub(crate) bitrate_peak_mbps: f64,
    pub(crate) rtt_p50_ms: Option<f64>,
    pub(crate) rtt_p99_ms: Option<f64>,
    pub(crate) cap_breaches: usize,
    pub(crate) idle_bins: usize,
}

/// Toggleable 10 Hz waterfall diagnostics and stress HUD.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaterfallHud {
    pub(crate) visible: bool,
    samples: VecDeque<WaterfallSample>,
    /// The stress preset this viewer asked the host to run, if any.
    pub(crate) stress: Option<StressPreset>,
    /// Where the last flight-recorder bundle went, or why it did not.
    pub(crate) last_export: Option<String>,
}

impl WaterfallHud {
    pub(crate) fn toggle(&mut self) {
        self.visible = !self.visible;
    }

    /// Record a sample, keeping at most one per 100 ms bin. Returns `true` when stored.
    pub(crate) fn record(&mut self, sample: WaterfallSample) -> bool {
        if let Some(last) = self.samples.back()
            && sample.at_ms < last.at_ms.saturating_add(WATERFALL_SAMPLE_INTERVAL_MS)
        {
            return false;
        }
        if self.samples.len() == WATERFALL_CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        true
    }

    /// Drop the history and any stress run (a new session starts clean).
    pub(crate) fn clear(&mut self) {
        self.samples.clear();
        self.stress = None;
        self.last_export = None;
    }

    pub(crate) fn samples(&self) -> impl Iterator<Item = &WaterfallSample> {
        self.samples.iter()
    }

    /// Mark `preset` as running and return the `STRS` directive that starts it.
    pub(crate) fn start_stress(&mut self, preset: StressPreset) -> StressDirective {
        self.stress = Some(preset);
        StressDirective::Start { preset }
    }

    /// Clear the running preset and return the `STRS` directive that stops it.
    pub(crate) fn stop_stress(&mut self) -> StressDirective {
        self.stress = None;
        StressDirective::Stop
    }

    #[must_use]
    pub(crate) fn summary(&self) -> WaterfallSummary {
        let n = self.samples.len();
        if n == 0 {
            return WaterfallSummary::default();
        }
        let mut rtts: Vec<f64> = self.samples.iter().filter_map(|s| s.rtt_ms).collect();
        rtts.sort_by(f64::total_cmp);
        let pct = |q: f64| {
            let n = rtts.len();
            if n == 0 {
                return None;
            }
            let idx = ((n - 1) as f64 * q).round() as usize;
            rtts.get(idx).copied()
        };
        WaterfallSummary {
            samples: n,
            fps_mean: self.samples.iter().map(|s| s.fps).sum::<f64>() / n as f64,
            bitrate_peak_mbps: self
                .samples
                .iter()
                .map(|s| s.bitrate_mbps)
                .fold(0.0, f64::max),
            rtt_p50_ms: pct(0.50),
            rtt_p99_ms: pct(0.99),
            cap_breaches: self.samples.iter().filter(|s| s.breaches_cap()).count(),
            idle_bins: self
                .samples
                .iter()
                .filter(|s| s.bitrate_mbps <= f64::EPSILON)
                .count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at_ms: u64, bitrate: f64, fps: f64, capped: bool) -> WaterfallSample {
        WaterfallSample {
            at_ms,
            fps,
            bitrate_mbps: bitrate,
            rtt_ms: Some(at_ms as f64 / 100.0),
            capped,
        }
    }

    const IROH_RELAY: CarrierTier = CarrierTier::IrohRelay {
        capped_recovery: true,
    };

    #[test]
    fn transport_labels_map_to_tiers_and_relay_flag() {
        let cases = [
            ("Direct LAN", CarrierTier::DirectLan, false),
            ("Tailscale", CarrierTier::TailscaleDirect, false),
            ("Tailscale DERP", CarrierTier::TailscaleRelay, true),
            ("Iroh Direct", CarrierTier::IrohDirect, false),
            ("Iroh Relay", IROH_RELAY, true),
            ("Negotiating", CarrierTier::DirectLan, false),
        ];
        for (label, tier, relayed) in cases {
            let route = LinkRoute::from_transport_label(label);
            assert_eq!(route.tier, tier, "{label}");
            assert_eq!(route.capped_recovery(), relayed, "{label}");
            assert_eq!(route.is_capped_recovery(), relayed, "{label}");
        }
        assert_eq!(
            LinkRoute::from_transport_label("Tailscale DERP").recovery_pill(),
            Some("Relayed · Low-Bandwidth")
        );
        assert_eq!(
            LinkRoute::from_transport_label("Direct LAN").recovery_pill(),
            None
        );
    }

    #[test]
    fn https_relayed_carriers_raise_the_pill() {
        let derp = NetworkPath::TailscaleDerp {
            region: "fra".into(),
        };
        assert!(LinkRoute::from_carrier(CarrierTier::TailscaleRelay, &derp).capped_recovery());
        let relay = LinkRoute::from_carrier(
            CarrierTier::IrohRelay {
                capped_recovery: false,
            },
            &NetworkPath::Unavailable,
        );
        assert_eq!(relay.tier, IROH_RELAY);
        assert_eq!(relay.recovery_pill(), Some(RELAYED_LOW_BANDWIDTH_LABEL));
        assert_eq!(relay.label(), "Iroh Relay");
        let direct = LinkRoute::from_carrier(CarrierTier::IrohDirect, &NetworkPath::DirectLan);
        assert_eq!(direct.recovery_pill(), None);
        assert_eq!(direct.label(), "Iroh Direct");
    }

    #[test]
    fn active_session_reports_carrier_and_low_bandwidth_flag() {
        let mut session = ActiveScreenSession::default();
        assert_eq!(LinkRoute::from_active_session(&session), None);
        session.carrier_tier = CarrierTier::TailscaleDirect;
        assert_eq!(
            LinkRoute::from_active_session(&session),
            Some(LinkRoute::new(CarrierTier::TailscaleDirect, false))
        );
        session.carrier_tier = CarrierTier::IrohRelay {
            capped_recovery: true,
        };
        session.is_relayed_low_bandwidth = true;
        let route = LinkRoute::from_active_session(&session).expect("relayed route");
        assert_eq!(route.recovery_pill(), Some(RELAYED_LOW_BANDWIDTH_LABEL));
    }

    #[test]
    fn peer_paths_map_to_carrier() {
        let derp = PeerNetworkPath::TailscaleDerp {
            region: "fra".into(),
        };
        assert!(LinkRoute::from_peer_path(&derp).is_some_and(LinkRoute::capped_recovery));
        assert!(
            LinkRoute::from_peer_path(&PeerNetworkPath::TailscalePeerRelay)
                .is_some_and(LinkRoute::capped_recovery)
        );
        assert_eq!(
            LinkRoute::from_peer_path(&PeerNetworkPath::TailscaleDirect),
            Some(LinkRoute::new(CarrierTier::TailscaleDirect, false))
        );
        assert_eq!(LinkRoute::from_peer_path(&PeerNetworkPath::Idle), None);
        assert_eq!(
            LinkRoute::from_peer_path(&PeerNetworkPath::Unavailable),
            None
        );
    }

    #[test]
    fn carrier_labels() {
        let labels: Vec<_> = [
            CarrierTier::DirectLan,
            CarrierTier::TailscaleDirect,
            CarrierTier::TailscaleRelay,
            CarrierTier::IrohDirect,
            IROH_RELAY,
        ]
        .into_iter()
        .map(carrier_label)
        .collect();
        assert_eq!(
            labels,
            [
                "Direct LAN",
                "Tailscale Direct",
                "Tailscale Relay",
                "Iroh Direct",
                "Iroh Relay"
            ]
        );
    }

    #[test]
    fn stress_presets_round_trip_their_wire_names() {
        let names: Vec<_> = STRESS_PRESETS.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            ["path_roam", "netem_loss_2pct", "abr_keyframe_sweep"]
        );
        let mut hud = WaterfallHud::default();
        assert_eq!(
            hud.start_stress(StressPreset::NetemLoss2Pct),
            StressDirective::Start {
                preset: StressPreset::NetemLoss2Pct
            }
        );
        assert_eq!(hud.stress, Some(StressPreset::NetemLoss2Pct));
        assert_eq!(stress_preset_label(StressPreset::PathRoam), "Path Roam");
        assert_eq!(hud.stop_stress(), StressDirective::Stop);
        assert_eq!(hud.stress, None);
    }

    #[test]
    fn missing_control_rtt_is_excluded_but_measured_zero_counts() {
        let mut hud = WaterfallHud::default();
        let mut missing = sample(0, 0.0, 0.0, false);
        missing.rtt_ms = None;
        hud.record(missing);
        assert_eq!(hud.summary().rtt_p50_ms, None);
        hud.record(sample(100, 0.0, 0.0, false));
        assert_eq!(hud.summary().rtt_p50_ms, Some(1.0));
        hud.record(WaterfallSample {
            at_ms: 200,
            rtt_ms: Some(0.0),
            ..missing
        });
        hud.record(WaterfallSample {
            at_ms: 300,
            rtt_ms: Some(0.0),
            ..missing
        });
        assert_eq!(hud.summary().rtt_p50_ms, Some(0.0));
    }

    #[test]
    fn waterfall_bins_history_and_summary() {
        let mut hud = WaterfallHud::default();
        assert!(hud.record(sample(0, 1.4, 30.0, true)));
        assert!(!hud.record(sample(50, 1.4, 30.0, true)));
        assert!(hud.record(sample(100, 2.4, 30.0, true)));
        assert!(hud.record(sample(200, 1.0, 60.0, true)));
        assert!(hud.record(sample(300, 0.0, 0.0, true)));
        let s = hud.summary();
        assert_eq!(s.samples, 4);
        assert_eq!(s.cap_breaches, 2);
        assert_eq!(s.idle_bins, 1);
        for i in 4..(WATERFALL_CAPACITY as u64 + 10) {
            hud.record(sample(i * 100, 1.0, 30.0, false));
        }
        assert_eq!(hud.samples().count(), WATERFALL_CAPACITY);
        let _directive = hud.start_stress(StressPreset::PathRoam);
        hud.clear();
        assert_eq!(hud.summary(), WaterfallSummary::default());
        assert_eq!(hud.stress, None);
        hud.toggle();
        assert!(hud.visible);
    }

    #[cfg(feature = "plugged-in-live")]
    #[test]
    fn samples_feed_the_session_waterfall_recorder_and_bundle() {
        use plugged_in_session::{
            FlightBundleInput, WaterfallRecorder, export_flight_recorder_bundle_json,
        };
        let route = LinkRoute::new(IROH_RELAY, true);
        let mut recorder = WaterfallRecorder::default();
        assert!(recorder.record(sample(0, 1.2, 30.0, true).snapshot(route)));
        assert!(!recorder.record(sample(50, 1.2, 30.0, true).snapshot(route)));
        assert!(recorder.record(sample(100, 1.3, 30.0, true).snapshot(route)));
        let snaps = recorder.to_vec();
        assert_eq!(snaps[1].bitrate_kbps, 1_300);
        assert!(snaps[1].relayed_low_bandwidth);
        let raw = export_flight_recorder_bundle_json(&FlightBundleInput {
            experiment_id: "desktop-test",
            role: "viewer",
            carrier_tier: route.tier,
            waterfall: &snaps,
            ..FlightBundleInput::default()
        });
        let v: serde_json::Value = serde_json::from_str(&raw).expect("bundle json");
        assert_eq!(v["schema_version"], 1);
    }
}

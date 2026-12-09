//! Carrier tier badge, `Relayed · Low-Bandwidth` capped-recovery pill and the toggleable
//! 10 Hz Live Waterfall & Stress Suite HUD for the screen viewer (ADR-006).
//!
//! Pure state only: no I/O, no clocks.

use std::collections::VecDeque;

use crate::plugged_in::PeerNetworkPath;

/// `CappedRecovery` video bitrate ceiling while media is relayed.
pub(crate) const CAPPED_RECOVERY_MAX_MBPS: f64 = 1.5;
/// `CappedRecovery` frame-rate ceiling while media is relayed.
pub(crate) const CAPPED_RECOVERY_MAX_FPS: f64 = 30.0;
/// Exact pill text every viewer shows while capped (U+00B7 middle dot).
pub(crate) const RELAYED_LOW_BANDWIDTH_LABEL: &str = "Relayed · Low-Bandwidth";
/// One waterfall bin per 100 ms (10 Hz).
pub(crate) const WATERFALL_SAMPLE_INTERVAL_MS: u64 = 100;
/// 5 s of history at 10 Hz.
pub(crate) const WATERFALL_CAPACITY: usize = 50;
const CAP_EPSILON: f64 = 0.05;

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

/// Media carrier tier. Additive to the frozen 6-state `NetworkPath`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CarrierTier {
    #[default]
    DirectLan,
    Tailnet,
    #[cfg_attr(
        not(any(test, feature = "plugged-in-live")),
        expect(
            dead_code,
            reason = "reported by the live viewer once an iroh carrier binds"
        )
    )]
    IrohDirect,
    #[cfg_attr(
        not(any(test, feature = "plugged-in-live")),
        expect(
            dead_code,
            reason = "reported by the live viewer once an iroh carrier binds"
        )
    )]
    IrohRelay,
}

impl CarrierTier {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::DirectLan => "Direct LAN",
            Self::Tailnet => "Tailnet",
            Self::IrohDirect => "Iroh P2P",
            Self::IrohRelay => "Iroh Relay",
        }
    }
}

/// Carrier tier plus whether media is relayed (DERP, peer relay or `iroh` relay).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LinkRoute {
    pub(crate) tier: CarrierTier,
    pub(crate) relayed: bool,
}

impl LinkRoute {
    #[must_use]
    pub(crate) const fn new(tier: CarrierTier, relayed: bool) -> Self {
        Self {
            tier,
            relayed: relayed || matches!(tier, CarrierTier::IrohRelay),
        }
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
                CarrierTier::IrohRelay
            } else {
                CarrierTier::IrohDirect
            };
            return Self::new(tier, false);
        }
        if lower.contains("tailscale") || lower.contains("tailnet") {
            let relayed = lower.contains("derp") || lower.contains("relay");
            return Self::new(CarrierTier::Tailnet, relayed);
        }
        Self::new(CarrierTier::DirectLan, false)
    }

    /// Map the canonical peer route. `Idle` / `Unavailable` carry no media.
    #[must_use]
    pub(crate) fn from_peer_path(path: &PeerNetworkPath) -> Option<Self> {
        match path {
            PeerNetworkPath::DirectLan => Some(Self::new(CarrierTier::DirectLan, false)),
            PeerNetworkPath::TailscaleDirect => Some(Self::new(CarrierTier::Tailnet, false)),
            PeerNetworkPath::TailscalePeerRelay | PeerNetworkPath::TailscaleDerp { .. } => {
                Some(Self::new(CarrierTier::Tailnet, true))
            }
            PeerNetworkPath::Idle | PeerNetworkPath::Unavailable => None,
        }
    }

    /// Default-on Tier 3B `CappedRecovery` applies whenever media is relayed.
    #[must_use]
    pub(crate) const fn capped_recovery(self) -> bool {
        self.relayed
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
    pub(crate) rtt_ms: f64,
    pub(crate) capped: bool,
}

impl WaterfallSample {
    #[must_use]
    pub(crate) fn breaches_cap(&self) -> bool {
        self.capped
            && (self.bitrate_mbps > CAPPED_RECOVERY_MAX_MBPS + CAP_EPSILON
                || self.fps > CAPPED_RECOVERY_MAX_FPS + CAP_EPSILON)
    }
}

/// Aggregates over the current waterfall window.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct WaterfallSummary {
    pub(crate) samples: usize,
    pub(crate) fps_mean: f64,
    pub(crate) bitrate_peak_mbps: f64,
    pub(crate) rtt_p50_ms: f64,
    pub(crate) rtt_p99_ms: f64,
    pub(crate) cap_breaches: usize,
    pub(crate) idle_bins: usize,
}

/// Toggleable 10 Hz waterfall diagnostics and stress HUD.
#[derive(Debug, Clone, Default)]
pub(crate) struct WaterfallHud {
    pub(crate) visible: bool,
    samples: VecDeque<WaterfallSample>,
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

    pub(crate) fn clear(&mut self) {
        self.samples.clear();
    }

    pub(crate) fn samples(&self) -> impl Iterator<Item = &WaterfallSample> {
        self.samples.iter()
    }

    #[must_use]
    pub(crate) fn summary(&self) -> WaterfallSummary {
        let n = self.samples.len();
        if n == 0 {
            return WaterfallSummary::default();
        }
        let mut rtts: Vec<f64> = self.samples.iter().map(|s| s.rtt_ms).collect();
        rtts.sort_by(f64::total_cmp);
        let pct = |q: f64| -> f64 {
            let idx = ((n - 1) as f64 * q).round() as usize;
            rtts[idx.min(n - 1)]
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
            rtt_ms: at_ms as f64 / 100.0,
            capped,
        }
    }

    #[test]
    fn transport_labels_map_to_tiers_and_relay_flag() {
        let cases = [
            ("Direct LAN", CarrierTier::DirectLan, false),
            ("Tailscale", CarrierTier::Tailnet, false),
            ("Tailscale DERP", CarrierTier::Tailnet, true),
            ("Iroh P2P", CarrierTier::IrohDirect, false),
            ("Iroh Relay", CarrierTier::IrohRelay, true),
            ("Negotiating", CarrierTier::DirectLan, false),
        ];
        for (label, tier, relayed) in cases {
            let route = LinkRoute::from_transport_label(label);
            assert_eq!(route.tier, tier, "{label}");
            assert_eq!(route.capped_recovery(), relayed, "{label}");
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
            Some(LinkRoute::new(CarrierTier::Tailnet, false))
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
            CarrierTier::Tailnet,
            CarrierTier::IrohDirect,
            CarrierTier::IrohRelay,
        ]
        .iter()
        .map(|t| t.label())
        .collect();
        assert_eq!(labels, ["Direct LAN", "Tailnet", "Iroh P2P", "Iroh Relay"]);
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
        hud.clear();
        assert_eq!(hud.summary(), WaterfallSummary::default());
        hud.toggle();
        assert!(hud.visible);
    }
}

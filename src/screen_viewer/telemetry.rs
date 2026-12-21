//! Track visible viewer changes so unchanged stats ticks can skip a rebuild.

use super::{LinkRoute, ScreenViewerPhase, ScreenViewerState, receiver};
use crate::nav::Section;
use crate::state::AppState;

impl AppState {
    /// True when the viewer's telemetry strip or diagnostics panel is currently mounted.
    /// Returns `false` off the Devices section or while live native fullscreen owns the window.
    #[must_use]
    pub(crate) fn telemetry_chrome_visible(&self) -> bool {
        if self.section != Section::Devices {
            return false;
        }
        let sv = &self.devices.screen_viewer;
        let immersive_live = sv.capture.in_native_fullscreen
            && sv.active
            && !sv.connecting
            && sv.first_visible_frame_presented()
            && sv.error.is_none()
            && matches!(sv.effective_phase(), ScreenViewerPhase::Live)
            && !self
                .devices
                .active_screen_session
                .as_ref()
                .is_some_and(|sess| sess.role == "host");
        !immersive_live
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaterfallReceiverDigest {
    gpu_confirmed: u64,
    session_submitted: Option<u64>,
    fec_recovered: Option<u64>,
    decode_thousandths: Option<i64>,
    gpu_thousandths: Option<i64>,
    drops_detail: [u64; 8],
}

/// Displayed telemetry snapshot used by `on_stats` to skip full UI rebuilds when no visible
/// header, telemetry-strip, or open waterfall metric changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TelemetryDigest {
    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        feature = "plugged-in-live"
    ))]
    sound: Option<plugged_in_session::audio::SoundState>,
    status_label: String,
    transport_label: String,
    route: LinkRoute,
    width: u32,
    height: u32,
    sampled: bool,
    fps_rounded: Option<i64>,
    bitrate_tenths: Option<i64>,
    rtt_tenths: Option<i64>,
    drops_total: Option<u64>,
    needs_keyframe: Option<bool>,
    renderer_pending: bool,
    zero_copy: bool,
    frames_nonzero: bool,
    waiting_hint: Option<String>,
    error: Option<String>,
    waterfall_visible: bool,
    waterfall_samples: usize,
    waterfall_receiver: Option<WaterfallReceiverDigest>,
}

use crate::format::quantise_rtt_tenths;

impl ScreenViewerState {
    fn compute_telemetry_digest(
        &self,
        receiver: Option<receiver::ReceiverHealth>,
    ) -> TelemetryDigest {
        let sampled = self.waterfall.samples().next().is_some();
        let quantise = |v: f64, scale: f64| v.is_finite().then(|| (v * scale).round() as i64);
        let fps_rounded = (sampled || self.fps > 0.0)
            .then(|| quantise(self.fps, 1.0))
            .flatten();
        let bitrate_tenths = (sampled || self.bitrate_mbps > 0.0)
            .then(|| quantise(self.bitrate_mbps, 10.0))
            .flatten();
        let rtt_tenths = receiver
            .and_then(|h| h.control_rtt_ms)
            .or(self.rtt_ms)
            .and_then(quantise_rtt_tenths);
        let renderer_pending = self.attempt.is_some()
            && receiver.is_none_or(|h| h.session_submitted.unwrap_or_default() == 0);
        let waterfall_receiver = self
            .waterfall
            .visible
            .then(|| {
                receiver.map(|h| {
                    let d = h.drops;
                    WaterfallReceiverDigest {
                        gpu_confirmed: h.gpu_confirmed,
                        session_submitted: h.session_submitted,
                        fec_recovered: h.fec_recovered,
                        decode_thousandths: h
                            .reassembly_to_decode_ms
                            .and_then(|v| quantise(v, 1000.0)),
                        gpu_thousandths: h.bridge_gpu_ms.and_then(|v| quantise(v, 1000.0)),
                        drops_detail: [
                            d.total,
                            d.incomplete,
                            d.lost,
                            d.suppressed,
                            d.queue_full,
                            d.decode_error,
                            d.surface,
                            d.other,
                        ],
                    }
                })
            })
            .flatten();
        TelemetryDigest {
            #[cfg(all(
                any(target_os = "macos", target_os = "linux"),
                feature = "plugged-in-live"
            ))]
            sound: self.input_sink.sound_handle().and_then(|h| h.sound_state()),
            status_label: self.status_label.clone(),
            transport_label: self.transport_label.clone(),
            route: self.route,
            width: self.width,
            height: self.height,
            sampled,
            fps_rounded,
            bitrate_tenths,
            rtt_tenths,
            drops_total: receiver.map(|h| h.drops.total),
            needs_keyframe: receiver.and_then(|h| h.needs_keyframe),
            renderer_pending,
            zero_copy: self.zero_copy,
            frames_nonzero: self.frames_rendered > 0,
            waiting_hint: self.waiting_hint.clone(),
            error: self.error.clone(),
            waterfall_visible: self.waterfall.visible,
            waterfall_samples: if self.waterfall.visible {
                self.waterfall.samples().count()
            } else {
                0
            },
            waterfall_receiver,
        }
    }

    /// Returns `true` when any telemetry metric displayed in the viewer header, telemetry strip,
    /// or (when open) waterfall HUD changed since the last rebuilt stats tick.
    pub(crate) fn should_rebuild_telemetry(
        &mut self,
        receiver: Option<receiver::ReceiverHealth>,
        waterfall_stored: bool,
    ) -> bool {
        let next = self.compute_telemetry_digest(receiver);
        let changed = self.telemetry_digest.as_ref() != Some(&next)
            || (self.waterfall.visible && waterfall_stored);
        if changed {
            self.telemetry_digest = Some(next);
        }
        changed
    }

    /// Evaluates telemetry rebuild eligibility for one stats tick. When telemetry chrome is
    /// hidden, clears the cached digest so returning to visible and seeing any real change
    /// (`A -> hidden B -> visible B -> A`) can never be suppressed.
    pub(crate) fn on_stats_telemetry_check(
        &mut self,
        visible: bool,
        receiver: Option<receiver::ReceiverHealth>,
        waterfall_stored: bool,
    ) -> bool {
        if visible {
            self.should_rebuild_telemetry(receiver, waterfall_stored)
        } else {
            self.telemetry_digest = None;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_telemetry_never_suppresses_next_real_metric_change() {
        let mut sv = ScreenViewerState {
            rtt_ms: Some(10.0),
            ..ScreenViewerState::default()
        };
        // Visible A -> rebuilds and records A.
        assert!(sv.on_stats_telemetry_check(true, None, false));
        // Unchanged visible A -> skips rebuild.
        assert!(!sv.on_stats_telemetry_check(true, None, false));

        // Hidden B -> skips rebuild and clears digest.
        sv.rtt_ms = Some(25.0);
        assert!(!sv.on_stats_telemetry_check(false, None, false));
        assert!(sv.telemetry_digest.is_none());

        // Visible B -> rebuilds and records B.
        assert!(sv.on_stats_telemetry_check(true, None, false));

        // Returning to A -> MUST rebuild (not suppressed as stale A == A).
        sv.rtt_ms = Some(10.0);
        assert!(sv.on_stats_telemetry_check(true, None, false));
    }

    #[test]
    fn rtt_rounding_matches_display_formatting_at_halfway_values() {
        use crate::format::format_rtt_ms;

        assert_eq!(quantise_rtt_tenths(2.25), Some(23));
        assert_eq!(format_rtt_ms(2.25), "2.3 ms");
        assert_eq!(quantise_rtt_tenths(2.26), Some(23));
        assert_eq!(format_rtt_ms(2.26), "2.3 ms");
        assert_eq!(quantise_rtt_tenths(2.35), Some(24));
        assert_eq!(format_rtt_ms(2.35), "2.4 ms");
        assert_eq!(quantise_rtt_tenths(0.0), Some(0));
        assert_eq!(format_rtt_ms(-0.0), "0.0 ms");
        assert_eq!(quantise_rtt_tenths(f64::NAN), None);
        assert_eq!(format_rtt_ms(f64::NAN), "—");
    }
}

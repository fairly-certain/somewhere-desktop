//! Track visible viewer changes so unchanged stats ticks can skip a rebuild.

use super::{LinkRoute, ScreenViewerState, receiver};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaterfallReceiverDigest {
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
    #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
    sound: Option<plugged_in_session::audio::SoundState>,
    status_label: String,
    transport_label: String,
    route: LinkRoute,
    width: u32,
    height: u32,
    sampled: bool,
    fps_rounded: Option<i64>,
    bitrate_tenths: Option<i64>,
    rtt_thousandths: Option<i64>,
    gpu_confirmed: u64,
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
        let rtt_thousandths = receiver
            .and_then(|h| h.control_rtt_ms)
            .or(self.rtt_ms)
            .and_then(|v| quantise(v, 1000.0));
        let gpu_confirmed = receiver
            .map(|h| h.gpu_confirmed)
            .unwrap_or(self.frames_rendered);
        let renderer_pending = self.attempt.is_some()
            && receiver.is_none_or(|h| h.session_submitted.unwrap_or_default() == 0);
        let waterfall_receiver = self
            .waterfall
            .visible
            .then(|| {
                receiver.map(|h| {
                    let d = h.drops;
                    WaterfallReceiverDigest {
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
            #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
            sound: self.input_sink.sound_handle().and_then(|h| h.sound_state()),
            status_label: self.status_label.clone(),
            transport_label: self.transport_label.clone(),
            route: self.route,
            width: self.width,
            height: self.height,
            sampled,
            fps_rounded,
            bitrate_tenths,
            rtt_thousandths,
            gpu_confirmed,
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
}

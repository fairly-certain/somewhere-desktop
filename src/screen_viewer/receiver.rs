//! Fixed-size per-attempt counters. Only copy the public measurements into diagnostics.
use serde::Serialize;

#[cfg(feature = "plugged-in-live")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodeErrorNotice {
    pub(crate) seq: u64,
    pub(crate) message: String,
    pub(crate) epoch: u64,
    pub(crate) after_seq: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Receiver {
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) frames: super::presentation::Presentations,
    #[cfg(feature = "plugged-in-live")]
    pub(crate) push_errors: super::push_errors::PushErrorTracker,
    #[cfg(feature = "plugged-in-live")]
    pub(crate) decode_error_notice: Option<DecodeErrorNotice>,
    #[cfg(feature = "plugged-in-live")]
    pub(crate) next_decode_error_seq: u64,
    pub(crate) health: Option<ReceiverHealth>,
}

impl Receiver {
    pub(crate) fn snapshot(&self) -> Option<ReceiverHealth> {
        #[cfg(any(test, feature = "plugged-in-live"))]
        {
            self.health.map(|health| ReceiverHealth {
                gpu_confirmed: self.frames.completed,
                ..health
            })
        }
        #[cfg(not(any(test, feature = "plugged-in-live")))]
        {
            self.health
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct ReceiverHealth {
    pub(crate) gpu_confirmed: u64,
    pub(crate) session_submitted: Option<u64>,
    pub(crate) fec_recovered: Option<u64>,
    pub(crate) needs_keyframe: Option<bool>,
    pub(crate) reassembly_to_decode_ms: Option<f64>,
    pub(crate) bridge_gpu_ms: Option<f64>,
    pub(crate) control_rtt_ms: Option<f64>,
    pub(crate) drops: DropEvents,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct DropEvents {
    pub(crate) total: u64,
    pub(crate) incomplete: u64,
    pub(crate) lost: u64,
    pub(crate) suppressed: u64,
    pub(crate) queue_full: u64,
    pub(crate) decode_error: u64,
    pub(crate) surface: u64,
    pub(crate) other: u64,
}

#[cfg(any(test, feature = "plugged-in-live"))]
impl ReceiverHealth {
    pub(crate) fn stats(
        &mut self,
        submitted: u64,
        fec: u64,
        needs_keyframe: bool,
        decode_ms: f64,
        gpu_ms: f64,
    ) {
        self.session_submitted = Some(submitted);
        self.fec_recovered = Some(fec);
        self.needs_keyframe = Some(needs_keyframe);
        // The pinned decoder initialises both durations to zero. The bridge also
        // returns zero when no GPU timing was supplied by this rendering path.
        let measured = |ms: f64| (ms.is_finite() && ms > 0.0).then_some(ms);
        self.reassembly_to_decode_ms = measured(decode_ms);
        self.bridge_gpu_ms = measured(gpu_ms);
    }

    pub(crate) fn record_drop(&mut self, stage: &str) {
        let d = &mut self.drops;
        d.total = d.total.saturating_add(1);
        let count = match stage {
            "wire_reasm_incomplete" => &mut d.incomplete,
            "wire_whole_frame_lost" => &mut d.lost,
            "viewer_keyframe_wait_suppressed" => &mut d.suppressed,
            "viewer_decode_queue_full" => &mut d.queue_full,
            "viewer_decode_err" => &mut d.decode_error,
            "viewer_surface_overwritten" => &mut d.surface,
            _ => &mut d.other,
        };
        *count = count.saturating_add(1);
    }
}

//! One bounded, redacted record per viewer attempt. No raw RPC, peer, input or frame data.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::CarrierTier;
use serde_json::{Value, json};
#[cfg(any(test, feature = "plugged-in-live"))]
use sha2::{Digest, Sha256};

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default)]
struct Route {
    media: Option<CarrierTier>,
    simulated: Option<CarrierTier>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FirstFrame {
    pub(crate) decoded_us: Option<u64>,
    pub(crate) submitted_us: Option<u64>,
    pub(crate) gpu_complete_us: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct Attempt {
    pub(crate) id: u64,
    cancelled: AtomicBool,
    start_us: u64,
    pub(crate) source: String,
    pub(crate) request_input: bool,
    grant: OnceLock<Value>,
    rollback: OnceLock<bool>,
    connected: OnceLock<u64>,
    decoded: OnceLock<u64>,
    submitted: OnceLock<u64>,
    presented: OnceLock<u64>,
    route: Mutex<Route>,
    receiver: Mutex<super::receiver::Receiver>,
    #[cfg(feature = "screen-benchmark")]
    pub(crate) benchmark: crate::screen_benchmark::Measurements,
}

impl Attempt {
    pub(crate) fn new(source: String, request_input: bool) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            id: NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed),
            start_us: now_monotonic_us(),
            source,
            request_input,
            grant: OnceLock::new(),
            rollback: OnceLock::new(),
            connected: OnceLock::new(),
            decoded: OnceLock::new(),
            submitted: OnceLock::new(),
            presented: OnceLock::new(),
            route: Mutex::default(),
            receiver: Mutex::default(),
            #[cfg(feature = "screen-benchmark")]
            benchmark: Default::default(),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// The start RPC cannot be interrupted. A late reply still owns an exact remote seat.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn check_grant(
        &self,
        peer: &str,
        session: &str,
        stop: impl FnOnce(&str, &str) -> bool,
    ) -> Result<(), String> {
        if self.cancelled() {
            self.rolled_back(stop(peer, session));
            return Err("Screen start cancelled".into());
        }
        Ok(())
    }

    fn elapsed(&self) -> u64 {
        now_monotonic_us().saturating_sub(self.start_us)
    }

    fn source_label(source: &str) -> &str {
        match source {
            "display" | "virtual" | "auto" | "synthetic" => source,
            _ => "unknown",
        }
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn granted(&self, session_id: &str, source: &str, input: bool) {
        self.grant.get_or_init(|| {
            json!({
                "at_us": self.elapsed(),
                "session_sha256": Sha256::digest(session_id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "source": Self::source_label(source),
                "input_allowed": input,
            })
        });
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn rolled_back(&self, acknowledged: bool) {
        self.rollback.get_or_init(|| acknowledged);
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn connected(&self) {
        self.connected.get_or_init(|| self.elapsed());
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn decoded(&self) -> bool {
        self.decoded.get().is_none() && self.decoded.set(self.elapsed()).is_ok()
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn submitted(&self, at_us: u64) -> bool {
        !self.cancelled()
            && self
                .submitted
                .set(at_us.saturating_sub(self.start_us))
                .is_ok()
    }

    pub(crate) fn has_submitted(&self) -> bool {
        self.submitted.get().is_some()
    }

    /// Frame zero is the decoder warm-up. Never let it authorise input.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn present(&self, frame_id: u32, ts_us: u64) -> bool {
        !self.cancelled()
            && frame_id != 0
            && self
                .submitted
                .get()
                .is_some_and(|t| ts_us >= self.start_us + t)
            && self.presented.set(ts_us - self.start_us).is_ok()
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn has_presented(&self) -> bool {
        self.presented.get().is_some()
    }

    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn route(&self, tier: Option<CarrierTier>, mask: Option<CarrierTier>) {
        let mut route = self
            .route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        route.simulated = mask;
        route.media = if mask.is_some() { None } else { tier };
    }

    pub(crate) fn first_frame(&self) -> FirstFrame {
        // Read from the last stage backwards so a concurrent write cannot
        // supply a completion without its preceding submission.
        FirstFrame {
            gpu_complete_us: self.presented.get().copied(),
            submitted_us: self.submitted.get().copied(),
            decoded_us: self.decoded.get().copied(),
        }
    }

    pub(crate) fn waiting_message(&self) -> &'static str {
        if self.has_submitted() {
            "Video was submitted but the GPU did not confirm rendering."
        } else if self.decoded.get().is_some() {
            "The viewer decoded video but could not submit it to the GPU."
        } else if self.connected.get().is_some() {
            "No video decoded. Check for a screen sharing prompt on the host."
        } else {
            "The viewer did not connect. Check the link to the host."
        }
    }

    pub(crate) fn receiver(&self) -> std::sync::MutexGuard<'_, super::receiver::Receiver> {
        self.receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn snapshot(&self) -> Value {
        let route = self
            .route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let receiver = self.receiver();
        let first = self.first_frame();
        json!({
            "schema": "screen_attempt.v1",
            "attempt": self.id,
            "elapsed_us": self.elapsed(),
            "source_requested": Self::source_label(&self.source),
            "input_requested": self.request_input,
            "grant": self.grant.get(),
            "connected_us": self.connected.get(),
            "first_decoded_us": first.decoded_us,
            "first_submitted_us": first.submitted_us,
            "first_gpu_complete_us": first.gpu_complete_us,
            "receiver": receiver.snapshot(),
            "media_carrier": route.media,
            "simulated_carrier": route.simulated,
        })
    }

    /// Only the worker that owns the RPC writes the terminal result.
    pub(crate) fn finish(&self, outcome: &'static str, stop_ack: Option<bool>) {
        #[cfg(feature = "screen-benchmark")]
        self.benchmark
            .finished
            .get_or_init(|| (outcome, stop_ack.or_else(|| self.rollback.get().copied())));
        if std::env::var("SW_SCREEN_TRACE").as_deref() == Ok("1") {
            let mut record = self.snapshot();
            record["outcome"] = json!(outcome);
            record["stop_acknowledged"] = json!(stop_ack.or_else(|| self.rollback.get().copied()));
            eprintln!("{record}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_grant_rolls_back_only_the_returned_session_and_blocks_presentation() {
        let a = Attempt::new("display".into(), true);
        a.granted("late-session", "display", false);
        a.check_grant("peer", "late-session", |_, _| panic!("still active"))
            .expect("active");
        assert!(a.submitted(now_monotonic_us()));
        a.cancel();
        let result = a.check_grant("peer", "late-session", |peer, sid| {
            assert_eq!((peer, sid), ("peer", "late-session"));
            false
        });
        assert!(result.is_err());
        assert_eq!(a.rollback.get(), Some(&false));
        assert!(!a.present(1, u64::MAX));
        assert!(a.snapshot()["first_gpu_complete_us"].is_null());
        assert!(!a.snapshot().to_string().contains("late-session"));
    }

    #[test]
    fn only_a_real_gpu_completion_opens_the_gate() {
        let mut a = Attempt::new("virtual".into(), true);
        a.start_us = 100;
        let t = a.start_us;
        assert!(!a.present(1, t));
        assert!(a.decoded());
        assert!(!a.decoded());
        assert!(!a.present(1, t + 10));
        assert!(a.waiting_message().contains("submit"));
        assert!(a.submitted(t + 20));
        assert_eq!(a.snapshot()["first_submitted_us"], 20);
        assert!(a.snapshot()["first_gpu_complete_us"].is_null());
        let completed = t + 120;
        assert!(a.waiting_message().contains("rendering"));
        assert!(!a.present(9, t - 1));
        assert!(!a.present(0, completed));
        assert!(!a.has_presented());
        assert!(a.present(9, completed));
        assert!(!a.present(10, completed + 20));
        let snapshot = a.snapshot();
        assert_eq!(snapshot["first_gpu_complete_us"], completed - t);
        assert_eq!(
            snapshot["first_decoded_us"].as_u64(),
            a.first_frame().decoded_us
        );
        assert!(Attempt::new("auto".into(), false).snapshot()["first_gpu_complete_us"].is_null());
    }

    #[test]
    fn redacts_the_grant_and_separates_simulated_paths() {
        let a = Attempt::new("unrecognised-secret".into(), true);
        a.rolled_back(false);
        assert_eq!(a.rollback.get(), Some(&false));
        a.granted("secret-id", "virtual", false);
        a.connected();
        a.route(Some(CarrierTier::DirectLan), None);
        assert_eq!(a.snapshot()["media_carrier"]["kind"], "direct_lan");
        let mask = CarrierTier::IrohRelay {
            capped_recovery: true,
        };
        a.route(Some(mask), Some(mask));
        let v = a.snapshot();
        assert!(v["media_carrier"].is_null());
        assert_eq!(v["simulated_carrier"]["kind"], "iroh_relay");
        assert_eq!(v["grant"]["input_allowed"], false);
        assert!(!v.to_string().contains("secret"));
    }
}

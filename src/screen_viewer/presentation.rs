//! Match Rune draw completions to video frames on the shared, reusable surface.
//!
//! Delegates pending-frame storage, epoch fencing, and confirmation accounting to
//! [`plugged_in_desktop_surface::presentation::PresentationLedger`].

use std::time::Instant;

pub(crate) use plugged_in_desktop_surface::presentation::CompletedPresentation as PresentedFrame;
use plugged_in_desktop_surface::presentation::PresentationLedger;

#[derive(Debug, Default)]
pub(crate) struct Presentations {
    ledger: PresentationLedger,
    pub(crate) completed: u64,
}

impl Presentations {
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn current_seq(&self) -> u64 {
        self.ledger.next_seq()
    }

    // Register before push_bytes wakes Rune. A static screen may only get one callback.
    #[cfg(test)]
    pub(crate) fn begin(&mut self, id: u32, start: Instant, start_us: u64) {
        self.begin_with_epoch(id, start, start_us, 0);
    }

    pub(crate) fn begin_with_epoch(&mut self, id: u32, start: Instant, start_us: u64, epoch: u64) {
        self.ledger.begin(id, start, start_us, epoch);
    }

    pub(crate) fn failed(&mut self, id: u32) {
        let _ = self.ledger.failed_unaccepted(id);
    }

    // Only the second of push success and render completion releases the timestamp.
    #[cfg(test)]
    pub(crate) fn accepted(&mut self, id: u32) -> Option<u64> {
        self.accepted_with_epoch(id).map(|p| p.at_us)
    }

    pub(crate) fn accepted_with_epoch(&mut self, id: u32) -> Option<PresentedFrame> {
        let presented = self.ledger.accepted(id)?;
        self.completed = self.ledger.completed();
        Some(presented)
    }

    #[cfg(test)]
    pub(crate) fn complete(&mut self, id: u32, drawn: Instant, completed: Instant) -> Option<u64> {
        self.complete_with_epoch(id, drawn, completed)
            .map(|p| p.at_us)
    }

    pub(crate) fn complete_with_epoch(
        &mut self,
        id: u32,
        drawn: Instant,
        completed: Instant,
    ) -> Option<PresentedFrame> {
        let presented = self.ledger.complete(id, drawn, completed)?;
        self.completed = self.ledger.completed();
        Some(presented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn retry_reusing_an_id_rejects_the_previous_draw_and_counts_static_video_once() {
        let old = Instant::now();
        let retry = old + Duration::from_secs(1);
        let mut frames = Presentations::default();
        frames.begin(0, retry, 100);
        frames.begin(7, retry, 100);
        assert_eq!(frames.accepted(7), None);
        assert_eq!(frames.complete(0, retry, retry), None);
        assert_eq!(frames.complete(7, old, retry), None);
        assert_eq!(frames.complete(7, retry, old), None);
        assert_eq!(frames.complete(8, retry, retry), None);
        assert_eq!(frames.completed, 0);
        assert_eq!(frames.complete(7, retry, retry), Some(100));
        assert_eq!(frames.complete(7, retry, retry), None);
        assert_eq!(frames.completed, 1);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn early_completion_needs_a_successful_push_and_keeps_the_first_timestamp() {
        let t = Instant::now();
        let mut frames = Presentations::default();
        for id in [1, 2] {
            frames.begin(id, t, 100);
            assert_eq!(frames.complete(id, t, t + Duration::from_micros(17)), None);
            assert_eq!(frames.complete(id, t, t + Duration::from_micros(23)), None);
            assert_eq!(frames.completed, 0);
            if id == 1 {
                frames.failed(id);
                assert_eq!(frames.complete(id, t, t), None);
            }
        }
        assert_eq!(
            frames.accepted_with_epoch(2),
            Some(PresentedFrame {
                id: 2,
                at_us: 117,
                epoch: 0,
                present_us: 17,
                seq: 2,
            })
        );
        assert_eq!(frames.complete(2, t, t), None);
        assert_eq!(frames.completed, 1);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn failed_retry_preserves_earlier_accepted_submission_with_same_id() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(8);
        let mut frames = Presentations::default();
        frames.begin(7, t0, 100);
        assert_eq!(frames.accepted(7), None);
        frames.begin(7, t1, 200);
        frames.failed(7);
        assert_eq!(
            frames.complete(7, t0, t0 + Duration::from_micros(5)),
            Some(105)
        );
        assert_eq!(frames.completed, 1);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn c08_occluded_45s_burst_stays_bounded_and_completes_cleanly_on_restore() {
        let mut frames = Presentations::default();
        let t0 = Instant::now();
        let base_us = 1_000_000_u64;
        for id in 1..=2_700_u32 {
            let offset_us = u64::from(id) * 16_667;
            let at = t0 + Duration::from_micros(offset_us);
            frames.begin(id, at, base_us + offset_us);
            assert_eq!(frames.accepted(id), None);
        }
        assert_eq!(frames.completed, 0);
        assert_eq!(frames.ledger.pending_len(), 128);

        let last_offset_us = 2_700_u64 * 16_667;
        let drawn = t0 + Duration::from_micros(last_offset_us + 2_000);
        let completed = t0 + Duration::from_micros(last_offset_us + 6_000);
        assert_eq!(
            frames.complete(2_700, drawn, completed),
            Some(base_us + last_offset_us + 6_000)
        );
        assert_eq!(frames.completed, 1);
    }
}

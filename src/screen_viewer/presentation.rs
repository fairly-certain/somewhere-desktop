//! Match Rune draw completions to video frames on the shared, reusable surface.
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PresentedFrame {
    pub(crate) at_us: u64,
    pub(crate) epoch: u64,
    pub(crate) present_us: u64,
    pub(crate) seq: u64,
}

#[derive(Debug)]
struct Pending {
    id: u32,
    seq: u64,
    start: Instant,
    start_us: u64,
    epoch: u64,
    accepted: bool,
    early: Option<PresentedFrame>,
}

#[derive(Debug, Default)]
pub(crate) struct Presentations {
    // Rune can skip intermediate frames. Bound memory even if the window stays hidden.
    pending: VecDeque<Pending>,
    next_seq: u64,
    pub(crate) completed: u64,
}

impl Presentations {
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn current_seq(&self) -> u64 {
        self.next_seq
    }

    // Register before push_bytes wakes Rune. A static screen may only get one callback.
    #[cfg(test)]
    pub(crate) fn begin(&mut self, id: u32, start: Instant, start_us: u64) {
        self.begin_with_epoch(id, start, start_us, 0);
    }

    pub(crate) fn begin_with_epoch(&mut self, id: u32, start: Instant, start_us: u64, epoch: u64) {
        if id == 0 {
            return;
        }
        if self.pending.len() == 128 {
            self.pending.pop_front();
        }
        self.next_seq = self.next_seq.saturating_add(1);
        self.pending.push_back(Pending {
            id,
            seq: self.next_seq,
            start,
            start_us,
            epoch,
            accepted: false,
            early: None,
        });
    }

    pub(crate) fn failed(&mut self, id: u32) {
        self.pending.retain(|pending| pending.id != id);
    }

    // Only the second of push success and render completion releases the timestamp.
    #[cfg(test)]
    pub(crate) fn accepted(&mut self, id: u32) -> Option<u64> {
        self.accepted_with_epoch(id).map(|p| p.at_us)
    }

    pub(crate) fn accepted_with_epoch(&mut self, id: u32) -> Option<PresentedFrame> {
        let index = self.pending.iter().rposition(|p| p.id == id)?;
        let pending = self.pending.get_mut(index)?;
        pending.accepted = true;
        let presented = pending.early?;
        self.pending.remove(index);
        self.completed += 1;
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
        // clear() cannot retract an in-flight draw from a previous attempt using this ID.
        let index = self
            .pending
            .iter()
            .rposition(|p| p.id == id && drawn >= p.start)?;
        let pending = self.pending.get_mut(index)?;
        if completed < drawn {
            return None;
        }
        // Anchor Rune's Instant to the media clock at push, independent of callback delay.
        let delta = u64::try_from(completed.duration_since(pending.start).as_micros()).ok()?;
        let at_us = pending.start_us.checked_add(delta)?;
        let present_us = u64::try_from(completed.saturating_duration_since(drawn).as_micros())
            .unwrap_or(u64::MAX);
        let presented = PresentedFrame {
            at_us,
            epoch: pending.epoch,
            present_us,
            seq: pending.seq,
        };
        if !pending.accepted {
            pending.early.get_or_insert(presented);
            return None;
        }
        self.pending.remove(index);
        self.completed += 1;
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
    fn skipped_pushes_do_not_block_later_frames() {
        let mut frames = Presentations::default();
        let t = Instant::now();
        for id in 1..=200 {
            frames.begin(id, t, 100);
            assert_eq!(frames.accepted(id), None);
        }
        assert_eq!(frames.complete(1, t, t), None);
        assert_eq!(frames.complete(199, t, t), Some(100));
        assert_eq!(frames.complete(198, t, t), Some(100));
        assert_eq!(frames.completed, 2);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn c08_occluded_45s_burst_stays_bounded_and_completes_cleanly_on_restore() {
        let mut frames = Presentations::default();
        let t0 = Instant::now();
        let base_us = 1_000_000_u64;
        // 45 seconds at 60 fps = 2,700 frames with zero compositor presentation callbacks.
        for id in 1..=2_700_u32 {
            let offset_us = u64::from(id) * 16_667;
            let at = t0 + Duration::from_micros(offset_us);
            frames.begin(id, at, base_us + offset_us);
            assert_eq!(frames.accepted(id), None);
        }
        assert_eq!(frames.completed, 0);
        assert_eq!(frames.pending.len(), 128);

        // Window restores after 45 s and compositor draws the latest surface frame (2,700).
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

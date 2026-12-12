//! Match Rune draw completions to video frames on the shared, reusable surface.
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Debug, Default)]
pub(crate) struct Presentations {
    // Rune can skip intermediate frames. Bound memory even if the window stays hidden.
    pending: VecDeque<(u32, Instant)>,
    pub(crate) completed: u64,
}

impl Presentations {
    // Register before push_bytes wakes Rune. A static screen may only get one callback,
    // and that callback can race the return from push_frame.
    pub(crate) fn begin(&mut self, id: u32, start: Instant) {
        if id == 0 {
            return;
        }
        if self.pending.len() == 128 {
            self.pending.pop_front();
        }
        self.pending.push_back((id, start));
    }

    pub(crate) fn failed(&mut self, id: u32) {
        self.pending.retain(|&(pending, _)| pending != id);
    }

    pub(crate) fn complete(&mut self, id: u32, drawn: Instant) -> bool {
        // clear() drops the latest image but cannot retract an in-flight draw.
        // Its completion can reach the new observer even when frame IDs restart.
        let Some(index) = self
            .pending
            .iter()
            .position(|&(pending, start)| pending == id && drawn >= start)
        else {
            return false;
        };
        self.pending.remove(index);
        self.completed += 1;
        true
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
        frames.begin(0, retry);
        frames.begin(7, retry);
        assert!(!frames.complete(0, retry));
        assert!(!frames.complete(7, old));
        assert!(!frames.complete(8, retry));
        assert_eq!(frames.completed, 0);
        assert!(frames.complete(7, retry));
        assert!(!frames.complete(7, retry + Duration::from_secs(1)));
        assert_eq!(frames.completed, 1);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn failed_and_skipped_pushes_do_not_count_or_block_later_frames() {
        let mut frames = Presentations::default();
        let t = Instant::now();
        for id in 1..=200 {
            frames.begin(id, t);
        }
        frames.failed(200);
        assert!(!frames.complete(200, t));
        assert!(!frames.complete(1, t));
        assert!(frames.complete(199, t));
        assert!(frames.complete(198, t));
        assert_eq!(frames.completed, 2);
    }
}

//! Reconcile the viewer's immediate pointer feedback with delayed host samples.
use super::ScreenViewerState;

// Match Plugged In Desktop until cursor packets acknowledge individual inputs.
const LOCAL_HOLD_US: u64 = 150_000;

#[derive(Clone, Debug, Default)]
pub(crate) struct CursorPrediction {
    until_us: u64,
    deferred: Option<[f32; 2]>,
}

impl ScreenViewerState {
    pub(crate) fn predict_pointer(&mut self, x: f32, y: f32, now_us: u64) {
        if !self.can_send_input()
            || !self.cursor_owner.picr_renders_overlay()
            || !self.cursor_visible
        {
            return;
        }
        // Duplicate pointer events must not extend an existing hold indefinitely.
        if self.cursor_x == x && self.cursor_y == y {
            self.reconcile_idle_pointer(now_us);
            return;
        }
        self.cursor_x = x;
        self.cursor_y = y;
        self.prediction = CursorPrediction {
            until_us: now_us.saturating_add(LOCAL_HOLD_US),
            deferred: None,
        };
    }

    /// The host only sends changes. The final correction may arrive during the hold.
    pub(crate) fn finish_prediction(&mut self) -> bool {
        let prediction = std::mem::take(&mut self.prediction);
        if let Some([x, y]) = prediction.deferred {
            self.cursor_x = x;
            self.cursor_y = y;
            return true;
        }
        false
    }

    pub(crate) fn reconcile_idle_pointer(&mut self, now_us: u64) {
        if now_us >= self.prediction.until_us {
            self.finish_prediction();
        }
    }

    // The pinned receiver already filters out-of-order datagrams before coalescing.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn apply_host_cursor(
        &mut self,
        c: plugged_in_session::CursorUpdate,
        now_us: u64,
    ) -> bool {
        let visible = c.visible
            && c.owner.picr_renders_overlay()
            && c.shape != plugged_in_protocol::CursorShape::Hidden;
        let scale = if c.scale.is_finite() && c.scale > 0.0 {
            c.scale
        } else {
            1.0
        };
        let x = c.norm_x.clamp(0.0, 1.0);
        let y = c.norm_y.clamp(0.0, 1.0);
        let mut changed = self.cursor_visible != visible
            || self.cursor_shape != c.shape
            || (self.cursor_hotspot_x - c.hotspot_x).abs() > 0.05
            || (self.cursor_hotspot_y - c.hotspot_y).abs() > 0.05
            || (self.cursor_scale - scale).abs() > 0.003
            || self.cursor_owner != c.owner;

        if visible && self.can_send_input() && now_us < self.prediction.until_us {
            self.prediction.deferred = Some([x, y]);
        } else {
            self.prediction = CursorPrediction::default();
            changed |= (self.cursor_x - x).abs() > 0.0005 || (self.cursor_y - y).abs() > 0.0005;
            self.cursor_x = x;
            self.cursor_y = y;
        }
        self.cursor_visible = visible;
        self.cursor_shape = c.shape;
        self.cursor_hotspot_x = c.hotspot_x;
        self.cursor_hotspot_y = c.hotspot_y;
        self.cursor_scale = scale;
        self.cursor_owner = c.owner;
        changed
    }
}

#[cfg(all(test, feature = "plugged-in-live"))]
mod tests {
    use super::*;
    use plugged_in_protocol::{CursorOwner, CursorShape};
    use plugged_in_session::CursorUpdate;

    fn sample(x: f32) -> CursorUpdate {
        CursorUpdate {
            visible: true,
            owner: CursorOwner::PicrOverlay,
            norm_x: x,
            norm_y: 0.25,
            ..CursorUpdate::default()
        }
    }

    fn viewer() -> ScreenViewerState {
        let mut sv = ScreenViewerState {
            active: true,
            allow_input: true,
            frames_rendered: 1,
            width: 800,
            height: 600,
            ..ScreenViewerState::default()
        };
        sv.apply_host_cursor(sample(0.1), 0);
        sv
    }

    #[test]
    fn delayed_echo_updates_glyph_immediately_but_only_latest_position_after_idle() {
        let mut sv = viewer();
        sv.predict_pointer(0.9, 0.8, 100);
        assert!(!sv.apply_host_cursor(sample(0.2), 200));
        assert!(sv.apply_host_cursor(
            CursorUpdate {
                shape: CursorShape::IBeam,
                hotspot_x: 3.0,
                scale: 2.0,
                ..sample(0.7)
            },
            300
        ));
        assert_eq!(
            (sv.cursor_shape, sv.cursor_hotspot_x, sv.cursor_scale),
            (CursorShape::IBeam, 3.0, 2.0)
        );
        sv.predict_pointer(0.9, 0.8, 400);
        sv.reconcile_idle_pointer(99 + LOCAL_HOLD_US);
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.9, 0.8));
        sv.reconcile_idle_pointer(100 + LOCAL_HOLD_US);
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.7, 0.25));
    }

    #[test]
    fn movement_renews_hold_and_fresh_sample_supersedes_deferred_position() {
        let mut sv = viewer();
        sv.predict_pointer(0.8, 0.6, 100);
        sv.apply_host_cursor(sample(0.3), 200);
        sv.predict_pointer(0.9, 0.6, 300);
        sv.apply_host_cursor(sample(0.5), 100 + LOCAL_HOLD_US);
        assert_eq!(sv.cursor_x, 0.9);
        sv.apply_host_cursor(sample(0.85), 300 + LOCAL_HOLD_US);
        sv.reconcile_idle_pointer(400 + LOCAL_HOLD_US);
        assert_eq!(sv.cursor_x, 0.85);
    }

    #[test]
    fn starting_another_session_discards_all_deferred_motion() {
        let mut sv = viewer();
        sv.predict_pointer(0.9, 0.8, 100);
        sv.apply_host_cursor(sample(0.2), 200);
        let _attempt = sv.begin_connecting("other".into(), "Peer".into(), "display".into(), false);
        assert!(!sv.finish_prediction());
        sv.apply_host_cursor(sample(0.6), 300);
        sv.predict_pointer(0.7, 0.2, 400);
        assert_eq!(sv.cursor_x, 0.6);
    }

    #[test]
    fn hiding_embedding_and_pausing_end_local_control() {
        for update in [
            CursorUpdate::embedded_in_video(0),
            CursorUpdate {
                visible: false,
                ..sample(0.2)
            },
        ] {
            let mut sv = viewer();
            sv.predict_pointer(0.9, 0.8, 100);
            sv.apply_host_cursor(sample(0.7), 120);
            sv.apply_host_cursor(update, 130);
            sv.predict_pointer(0.8, 0.9, 140);
            assert!(!sv.cursor_visible);
            assert!(!sv.finish_prediction());
            sv.apply_host_cursor(sample(0.4), 160);
            assert_eq!(sv.cursor_x, 0.4);
        }
        let mut sv = viewer();
        sv.predict_pointer(0.9, 0.8, 100);
        sv.apply_host_cursor(sample(0.4), 120);
        sv.set_input_paused(true);
        assert_eq!(sv.cursor_x, 0.4);
        sv.predict_pointer(0.8, 0.9, 140);
        sv.apply_host_cursor(sample(0.5), 160);
        assert_eq!(sv.cursor_x, 0.5);
    }
}

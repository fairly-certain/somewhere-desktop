//! Reconcile the viewer's immediate pointer feedback with delayed host samples.
use plugged_in_desktop_surface::cursor::{
    CanvasCursorKind, ViewerCursorDecision, ViewerCursorInputs, resolve_viewer_cursor,
};
use plugged_in_protocol::{CursorShape, cursor_overlay_top_left_px};

use super::ScreenViewerState;
use crate::screen_input::fit_rect;

// Match Plugged In Desktop until cursor packets acknowledge individual inputs.
const LOCAL_HOLD_US: u64 = 150_000;

/// Maps a shared [`CanvasCursorKind`] decision onto Rune's native [`rune::Cursor`].
#[must_use]
pub(crate) const fn canvas_cursor_to_rune(kind: CanvasCursorKind) -> rune::Cursor {
    match kind {
        CanvasCursorKind::Default | CanvasCursorKind::ContextMenu => rune::Cursor::Default,
        CanvasCursorKind::Text => rune::Cursor::Text,
        CanvasCursorKind::Pointer => rune::Cursor::Pointer,
        CanvasCursorKind::Grab => rune::Cursor::Grab,
        CanvasCursorKind::Grabbing => rune::Cursor::Grabbing,
        CanvasCursorKind::Crosshair => rune::Cursor::Crosshair,
        CanvasCursorKind::ResizeEw => rune::Cursor::ResizeEw,
        CanvasCursorKind::ResizeNs => rune::Cursor::ResizeNs,
        CanvasCursorKind::ResizeNwse => rune::Cursor::ResizeNwse,
        CanvasCursorKind::ResizeNesw => rune::Cursor::ResizeNesw,
        CanvasCursorKind::NotAllowed => rune::Cursor::NotAllowed,
        CanvasCursorKind::Wait => rune::Cursor::Wait,
        CanvasCursorKind::Copy => rune::Cursor::Copy,
        CanvasCursorKind::Alias => rune::Cursor::Alias,
        CanvasCursorKind::Hidden => rune::Cursor::Hidden,
    }
}

const fn fallback_hotspot(shape: CursorShape) -> (f32, f32) {
    match shape {
        CursorShape::Arrow => (1.0, 1.0),
        CursorShape::IBeam => (4.0, 9.0),
        CursorShape::ResizeLeftRight => (9.0, 4.0),
        CursorShape::ResizeUpDown => (4.0, 9.0),
        CursorShape::Crosshair => (7.5, 7.5),
        CursorShape::PointingHand | CursorShape::OpenHand | CursorShape::ClosedHand => (5.0, 2.0),
        _ => (7.0, 7.0),
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CursorPrediction {
    until_us: u64,
    deferred: Option<[f32; 2]>,
}

impl ScreenViewerState {
    /// Resolves the single-cursor decision (native canvas cursor + remote overlay mount flag).
    #[must_use]
    pub(crate) fn viewer_cursor_decision(&self) -> ViewerCursorDecision {
        let shape_code = u8::try_from(self.cursor_shape.as_u16()).unwrap_or(u8::MAX);
        resolve_viewer_cursor(ViewerCursorInputs {
            can_send_input: self.can_send_input(),
            pointer_locked: self.capture.is_pointer_locked(),
            pointer_in_video_rect: self.pointer_in_video_rect,
            picr_renders_overlay: self.cursor_owner.picr_renders_overlay(),
            host_visible: self.cursor_visible,
            host_shape_code: shape_code,
            host_cursor_takeover: self.host_takeover.is_takeover(),
        })
    }

    /// Coarse view-rebuild key for cursor rendering: changes only when the native canvas cursor,
    /// overlay mount state, or mounted overlay shape actually changes.
    #[must_use]
    pub(crate) fn viewer_cursor_render_key(&self) -> (ViewerCursorDecision, Option<CursorShape>) {
        let decision = self.viewer_cursor_decision();
        let overlay_shape = decision.mount_remote_overlay.then_some(self.cursor_shape);
        (decision, overlay_shape)
    }

    /// Returns `true` when `devices-screen-cursor` should be mounted in the view tree.
    #[must_use]
    pub(crate) fn cursor_overlay_mounted(&self) -> bool {
        if self.connecting || !self.viewer_cursor_decision().mount_remote_overlay {
            return false;
        }
        let fitted = fit_rect(
            self.viewport_size[0],
            self.viewport_size[1],
            self.width,
            self.height,
        );
        fitted.w > 0.0 && fitted.h > 0.0
    }

    /// Top-left of the cursor overlay inside `devices-screen-canvas`, in logical points.
    #[must_use]
    pub(crate) fn cursor_overlay_origin(&self) -> [f32; 2] {
        let fitted = fit_rect(
            self.viewport_size[0],
            self.viewport_size[1],
            self.width,
            self.height,
        );
        if fitted.w <= 0.0 || fitted.h <= 0.0 {
            return [0.0, 0.0];
        }
        let (hx, hy) = if self.cursor_hotspot_x.abs() > 0.01 || self.cursor_hotspot_y.abs() > 0.01 {
            (self.cursor_hotspot_x, self.cursor_hotspot_y)
        } else {
            fallback_hotspot(self.cursor_shape)
        };
        let (rel_x, rel_y) = cursor_overlay_top_left_px(
            self.cursor_x,
            self.cursor_y,
            hx,
            hy,
            self.cursor_scale,
            self.width as f32,
            self.height as f32,
            fitted.w,
            fitted.h,
        );
        [(fitted.x + rel_x).max(0.0), (fitted.y + rel_y).max(0.0)]
    }

    /// Publishes [`Self::cursor_overlay_origin`] to the `Live` offset binding without rebuilding
    /// the view. Returns `true` when the published offset changed.
    pub(crate) fn sync_cursor_offset(&self) -> bool {
        self.cursor_offset.set(self.cursor_overlay_origin())
    }

    /// Updates `viewport_size` when it moved by more than 0.5 pt, keeps `cursor_offset` in sync,
    /// and returns `true` only when `devices-screen-cursor` must mount or unmount in the view.
    pub(crate) fn set_viewport_size(&mut self, next: [f32; 2]) -> bool {
        let mounted_before = self.cursor_overlay_mounted();
        if (self.viewport_size[0] - next[0]).abs() > 0.5
            || (self.viewport_size[1] - next[1]).abs() > 0.5
        {
            self.viewport_size = next;
            let _moved = self.sync_cursor_offset();
        }
        self.cursor_overlay_mounted() != mounted_before
    }

    pub(crate) fn predict_pointer(&mut self, x: f32, y: f32, now_us: u64) {
        if !self.can_send_input()
            || !self.cursor_owner.picr_renders_overlay()
            || !self.cursor_visible
        {
            return;
        }
        // Duplicate pointer events must not extend an existing hold indefinitely.
        if self.cursor_x == x && self.cursor_y == y {
            let _rebuilt = self.reconcile_idle_pointer(now_us);
            return;
        }
        // Preserve the last host-authoritative anchor (or latest deferred host sample) so an
        // unacknowledged move or hold renewal still reconciles cleanly when the pointer goes idle.
        let deferred = self
            .prediction
            .deferred
            .or(Some([self.cursor_x, self.cursor_y]));
        self.cursor_x = x;
        self.cursor_y = y;
        let until_us = now_us.saturating_add(LOCAL_HOLD_US).max(1);
        self.prediction = CursorPrediction { until_us, deferred };
        if let Some(attempt) = &self.attempt {
            attempt.arm_cursor_reconcile(until_us);
        }
        let _moved = self.sync_cursor_offset();
    }

    /// The host only sends changes. The final correction may arrive during the hold.
    pub(crate) fn finish_prediction(&mut self) -> bool {
        let prediction = std::mem::take(&mut self.prediction);
        if let Some(attempt) = &self.attempt {
            attempt.clear_cursor_reconcile();
        }
        if let Some([x, y]) = prediction.deferred {
            self.cursor_x = x;
            self.cursor_y = y;
            let _moved = self.sync_cursor_offset();
            return true;
        }
        false
    }

    /// Reconciles expired (or no-longer-interactive) local cursor prediction back to the
    /// host-authoritative cursor state outside `on_stats`. Returns `true` only if the overlay
    /// mount state changed and needs a full UI rebuild; position-only updates publish through
    /// `cursor_offset` (`Live<[f32; 2]>`).
    pub(crate) fn reconcile_idle_pointer(&mut self, now_us: u64) -> bool {
        if self.prediction.until_us == 0 {
            return false;
        }
        if now_us >= self.prediction.until_us || !self.can_send_input() {
            let decision_before = self.viewer_cursor_decision();
            let mounted_before = self.cursor_overlay_mounted();
            let snapped = self.finish_prediction();
            let takeover_changed = if snapped && self.can_send_input() {
                self.host_takeover.on_host_sample(
                    self.cursor_x,
                    self.cursor_y,
                    self.cursor_visible,
                    now_us,
                )
            } else {
                false
            };
            return takeover_changed
                || self.cursor_overlay_mounted() != mounted_before
                || self.viewer_cursor_decision() != decision_before;
        }
        false
    }

    // The pinned receiver already filters out-of-order datagrams before coalescing.
    /// Applies a host `PICR` cursor update, publishing position/offset changes through
    /// `cursor_offset` (`Live<[f32; 2]>`) and returning `true` only when glyph shape, visibility,
    /// cursor owner, or host takeover state changed (requiring a full UI rebuild).
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn apply_host_cursor(
        &mut self,
        c: plugged_in_session::CursorUpdate,
        now_us: u64,
    ) -> bool {
        let decision_before = self.viewer_cursor_decision();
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
        let glyph_changed = self.cursor_visible != visible
            || self.cursor_owner != c.owner
            || (visible && self.cursor_shape != c.shape);
        let offset_params_changed = (self.cursor_hotspot_x - c.hotspot_x).abs() > 0.05
            || (self.cursor_hotspot_y - c.hotspot_y).abs() > 0.05
            || (self.cursor_scale - scale).abs() > 0.003
            || self.cursor_shape != c.shape;
        let takeover_changed = self
            .host_takeover
            .on_host_sample(c.norm_x, c.norm_y, visible, now_us);

        let mut pos_changed = false;
        if visible && self.can_send_input() && now_us < self.prediction.until_us {
            self.prediction.deferred = Some([x, y]);
            if let Some(attempt) = &self.attempt {
                attempt.arm_cursor_reconcile(self.prediction.until_us);
            }
        } else {
            self.prediction = CursorPrediction::default();
            if let Some(attempt) = &self.attempt {
                attempt.clear_cursor_reconcile();
            }
            pos_changed = (self.cursor_x - x).abs() > 0.0005 || (self.cursor_y - y).abs() > 0.0005;
            if pos_changed {
                self.cursor_x = x;
                self.cursor_y = y;
            }
        }
        self.cursor_visible = visible;
        self.cursor_shape = c.shape;
        self.cursor_hotspot_x = c.hotspot_x;
        self.cursor_hotspot_y = c.hotspot_y;
        self.cursor_scale = scale;
        self.cursor_owner = c.owner;
        if visible && (glyph_changed || offset_params_changed || pos_changed || takeover_changed) {
            let _moved = self.sync_cursor_offset();
        }
        glyph_changed || takeover_changed || self.viewer_cursor_decision() != decision_before
    }
}

#[cfg(test)]
mod live_offset_tests {
    use super::*;
    use plugged_in_protocol::{CursorOwner, CursorShape};

    #[test]
    fn canvas_cursor_to_rune_maps_all_variants() {
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Default),
            rune::Cursor::Default
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Text),
            rune::Cursor::Text
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Pointer),
            rune::Cursor::Pointer
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Grab),
            rune::Cursor::Grab
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Grabbing),
            rune::Cursor::Grabbing
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Crosshair),
            rune::Cursor::Crosshair
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::ResizeEw),
            rune::Cursor::ResizeEw
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::ResizeNs),
            rune::Cursor::ResizeNs
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::ResizeNwse),
            rune::Cursor::ResizeNwse
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::ResizeNesw),
            rune::Cursor::ResizeNesw
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::NotAllowed),
            rune::Cursor::NotAllowed
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Wait),
            rune::Cursor::Wait
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Copy),
            rune::Cursor::Copy
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Alias),
            rune::Cursor::Alias
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::ContextMenu),
            rune::Cursor::Default
        );
        assert_eq!(
            canvas_cursor_to_rune(CanvasCursorKind::Hidden),
            rune::Cursor::Hidden
        );
    }

    #[test]
    fn predict_pointer_and_viewport_resize_sync_live_cursor_offset() {
        let mut sv = ScreenViewerState {
            active: true,
            allow_input: true,
            frames_rendered: 1,
            width: 1920,
            height: 1080,
            cursor_visible: true,
            cursor_owner: CursorOwner::PicrOverlay,
            cursor_shape: CursorShape::IBeam,
            cursor_x: 0.5,
            cursor_y: 0.5,
            pointer_in_video_rect: true,
            ..ScreenViewerState::default()
        };

        // Single-cursor rule: active interactive control inside fit_rect uses the native OS
        // cursor shape and never mounts the remote overlay.
        assert!(!sv.cursor_overlay_mounted());
        let decision = sv.viewer_cursor_decision();
        assert_eq!(decision.canvas_cursor, CanvasCursorKind::Text);
        assert!(!decision.mount_remote_overlay);
        assert!(!sv.set_viewport_size([800.0, 450.0]));
        assert!(!sv.cursor_overlay_mounted());

        // Local prediction still keeps cursor_offset synced for takeover/pause transitions.
        let before = sv.cursor_offset.get();
        sv.predict_pointer(0.25, 0.75, 1_000);
        assert_ne!(sv.cursor_offset.get(), before);
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());

        // In View-Only / Control Paused mode, the remote overlay mounts once viewport_size > 0
        // and resizes update live offset without remounting.
        sv.viewport_size = [0.0, 0.0];
        sv.set_input_paused(true);
        assert!(!sv.cursor_overlay_mounted());
        assert!(
            sv.set_viewport_size([800.0, 450.0]),
            "transitioning from zero viewport to measured viewport mounts the cursor overlay when paused"
        );
        assert!(sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Default
        );
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());
        assert!(
            !sv.set_viewport_size([1200.0, 675.0]),
            "resizing an already-mounted viewport updates live offset without remounting"
        );
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());

        // Host takeover during active interactive control hides the local cursor and mounts the
        // remote overlay (still strictly one cursor).
        sv.set_input_paused(false);
        sv.pointer_in_video_rect = true;
        assert!(!sv.cursor_overlay_mounted());
        assert!(!sv.host_takeover.on_local_move(0.2, 0.2, 1_000));
        assert!(sv.host_takeover.on_host_sample(0.8, 0.8, true, 200_000));
        assert!(sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Hidden
        );

        // EmbeddedInVideo does not mount an overlay or move cursor_offset on local prediction,
        // and hides the local cursor inside fit_rect.
        sv.cursor_owner = CursorOwner::EmbeddedInVideo;
        sv.cursor_visible = false;
        let frozen = sv.cursor_offset.get();
        sv.predict_pointer(0.9, 0.1, 2_000);
        assert!(!sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Hidden
        );
        assert_eq!(sv.cursor_offset.get(), frozen);
    }

    #[test]
    fn c08_idle_prediction_arms_attempt_reconcile_once_and_snaps_back_without_on_stats() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut sv = ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 5));
        sv.mark_visible_frame_presented();
        sv.width = 1920;
        sv.height = 1080;
        sv.cursor_visible = true;
        sv.cursor_owner = CursorOwner::PicrOverlay;
        sv.cursor_x = 0.2;
        sv.cursor_y = 0.3;
        let _mounted = sv.set_viewport_size([800.0, 450.0]);

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_c = Arc::clone(&wakes);
        attempt.set_reconcile_wake(Arc::new(move || {
            wakes_c.fetch_add(1, Ordering::Relaxed);
        }));

        // First move arms the attempt deadline and wakes the reconciler once; subsequent moves
        // during the active hold extend the atomic deadline with zero extra wakeups.
        sv.predict_pointer(0.8, 0.7, 1_000);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(
            attempt.cursor_reconcile_deadline_us(),
            Some(1_000 + LOCAL_HOLD_US)
        );
        sv.predict_pointer(0.85, 0.75, 2_000);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(
            attempt.cursor_reconcile_deadline_us(),
            Some(2_000 + LOCAL_HOLD_US)
        );

        // Before expiry, claim returns false and predicted position stays held.
        assert!(!attempt.claim_due_cursor_reconcile(2_000 + LOCAL_HOLD_US - 1));
        assert!(!sv.reconcile_idle_pointer(2_000 + LOCAL_HOLD_US - 1));
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.85, 0.75));

        // After expiry (with zero on_stats ticks), exactly one caller claims the deadline and
        // reconciles the idle pointer back to the pre-prediction host anchor without a UI rebuild.
        assert!(attempt.claim_due_cursor_reconcile(2_000 + LOCAL_HOLD_US));
        assert!(!attempt.claim_due_cursor_reconcile(2_000 + LOCAL_HOLD_US));
        assert!(!sv.reconcile_idle_pointer(2_000 + LOCAL_HOLD_US));
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.2, 0.3));
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());
        assert_eq!(attempt.cursor_reconcile_deadline_us(), None);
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

    #[test]
    fn host_picr_position_only_updates_live_offset_without_rebuild_and_glyph_changes_rebuild() {
        let mut sv = viewer();
        let _mounted = sv.set_viewport_size([800.0, 600.0]);
        let start = sv.cursor_offset.get();

        // Position-only update mutates Live offset and returns false (no full UI rebuild).
        assert!(
            !sv.apply_host_cursor(
                CursorUpdate {
                    norm_x: 0.75,
                    norm_y: 0.60,
                    ..sample(0.75)
                },
                1_000,
            ),
            "position-only host PICR update must not trigger a full UI rebuild"
        );
        assert_ne!(sv.cursor_offset.get(), start);
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());

        // Sub-pixel jitter within 0.0005 does not publish a new Live offset or rebuild.
        let anchored = sv.cursor_offset.get();
        assert!(!sv.apply_host_cursor(
            CursorUpdate {
                norm_x: 0.7501,
                norm_y: 0.6001,
                ..sample(0.7501)
            },
            1_500,
        ));
        assert_eq!(sv.cursor_offset.get(), anchored);

        // Glyph shape change triggers a rebuild and updates fallback-hotspot offset.
        assert!(
            sv.apply_host_cursor(
                CursorUpdate {
                    shape: CursorShape::IBeam,
                    norm_x: 0.75,
                    norm_y: 0.60,
                    ..sample(0.75)
                },
                2_000,
            ),
            "cursor glyph shape change must trigger a UI rebuild"
        );
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());

        // Hiding triggers a rebuild; shape changes while hidden do not.
        assert!(
            sv.apply_host_cursor(
                CursorUpdate {
                    visible: false,
                    shape: CursorShape::IBeam,
                    ..sample(0.75)
                },
                3_000,
            ),
            "cursor visibility change must trigger a UI rebuild"
        );
        assert!(
            !sv.apply_host_cursor(
                CursorUpdate {
                    visible: false,
                    shape: CursorShape::Crosshair,
                    ..sample(0.75)
                },
                3_500,
            ),
            "shape change while hidden must not trigger a UI rebuild"
        );

        // Owner change triggers a rebuild.
        assert!(
            sv.apply_host_cursor(CursorUpdate::embedded_in_video(0), 4_000),
            "cursor owner transition must trigger a UI rebuild"
        );
        assert_eq!(sv.cursor_owner, CursorOwner::EmbeddedInVideo);
        assert!(
            sv.apply_host_cursor(sample(0.5), 4_500),
            "returning to PicrOverlay must trigger a UI rebuild"
        );
        assert_eq!(sv.cursor_owner, CursorOwner::PicrOverlay);
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());
    }

    #[test]
    fn c08_idle_cursor_reconciles_host_position_and_visibility_without_on_stats() {
        let mut sv = ScreenViewerState::default();
        let attempt = sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true);
        let t0 = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(t0));
        assert!(attempt.present(1, t0 + 5));
        sv.mark_visible_frame_presented();
        sv.width = 800;
        sv.height = 600;
        let _mounted = sv.set_viewport_size([800.0, 600.0]);
        assert!(sv.apply_host_cursor(sample(0.1), 0));

        // Predict locally, then host sends a deferred correction and goes silent (no on_stats).
        sv.predict_pointer(0.9, 0.8, 1_000);
        assert!(!sv.apply_host_cursor(sample(0.65), 1_200));
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.9, 0.8));
        assert_eq!(
            attempt.cursor_reconcile_deadline_us(),
            Some(1_000 + LOCAL_HOLD_US)
        );

        // Once the hold expires, the frame/worker reconciliation hook claims it and snaps to
        // (0.65, 0.25) via cursor_offset without triggering a full UI rebuild.
        assert!(attempt.claim_due_cursor_reconcile(1_000 + LOCAL_HOLD_US));
        assert!(
            !sv.reconcile_idle_pointer(1_000 + LOCAL_HOLD_US),
            "position-only idle reconciliation must not trigger a full UI rebuild"
        );
        assert_eq!((sv.cursor_x, sv.cursor_y), (0.65, 0.25));
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());

        // Host hiding the cursor during an active hold reconciles visibility immediately and
        // clears the pending reconciliation deadline.
        sv.predict_pointer(0.4, 0.4, 200_000);
        assert_eq!(
            attempt.cursor_reconcile_deadline_us(),
            Some(200_000 + LOCAL_HOLD_US)
        );
        assert!(sv.apply_host_cursor(
            CursorUpdate {
                visible: false,
                ..sample(0.65)
            },
            200_500,
        ));
        assert!(!sv.cursor_visible);
        assert!(!sv.cursor_overlay_mounted());
        assert_eq!(attempt.cursor_reconcile_deadline_us(), None);
    }

    #[test]
    fn host_takeover_in_apply_host_cursor_and_reconcile_idle_triggers_rebuild() {
        let mut sv = viewer();
        let _mounted = sv.set_viewport_size([800.0, 600.0]);
        sv.pointer_in_video_rect = true;
        assert!(!sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Default
        );

        // Local move records baseline; host sample inside 150 ms hold does not trigger takeover.
        assert!(!sv.host_takeover.on_local_move(0.2, 0.25, 1_000));
        sv.predict_pointer(0.2, 0.25, 1_000);
        assert!(!sv.apply_host_cursor(sample(0.8), 100_000));
        assert!(!sv.host_takeover.is_takeover());
        assert!(!sv.cursor_overlay_mounted());

        // Expiring the idle hold reconciles the deferred sample and activates host takeover.
        assert!(
            sv.reconcile_idle_pointer(1_000 + LOCAL_HOLD_US),
            "reconciling a distant deferred host cursor after idle must trigger takeover rebuild"
        );
        assert!(sv.host_takeover.is_takeover());
        assert!(sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Hidden
        );

        // Local pointer move reclaims control cleanly.
        assert!(sv.host_takeover.on_local_move(0.5, 0.25, 300_000));
        assert!(!sv.host_takeover.is_takeover());
        assert!(!sv.cursor_overlay_mounted());

        // Direct host sample past 150 ms idle also activates host takeover and requests rebuild.
        assert!(sv.apply_host_cursor(sample(0.9), 500_000));
        assert!(sv.host_takeover.is_takeover());
        assert!(sv.cursor_overlay_mounted());

        // Pausing input clears takeover and pointer_in_video_rect while preserving the paused overlay.
        sv.set_input_paused(true);
        assert!(!sv.host_takeover.is_takeover());
        assert!(!sv.pointer_in_video_rect);
        assert!(sv.cursor_overlay_mounted());
        assert_eq!(
            sv.viewer_cursor_decision().canvas_cursor,
            CanvasCursorKind::Default
        );
    }
}

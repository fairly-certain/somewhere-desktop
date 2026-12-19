//! Viewer-side OS file drag-and-drop handlers and tokenized hover overlay for
//! `devices-screen-canvas`.

use std::path::PathBuf;

use rune::{DropDescription, DropFeedback, El, LiveRegion, PointerEvent, Tx, col, el, text};

use crate::screen_input::fit_rect;
use crate::screen_viewer::ScreenViewerState;
use crate::screen_viewer::file_drop::{
    ScreenFileDropDecision, evaluate_screen_file_drop, sending_drop_toast,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};

/// Attaches fail-closed native file drag-and-drop handlers to `devices-screen-canvas`.
///
/// Always attaches whenever the viewer is active (including `ViewOnly`, `input_paused`,
/// `Reconnecting`, and `Lockdown`) so Wayland still binds `wl_data_device` and users receive
/// an explicit refusal reason instead of a silent drop failure.
#[must_use]
pub(crate) fn attach_canvas_file_drop_handlers(canvas: El, sv: &ScreenViewerState) -> El {
    if !sv.active {
        return canvas;
    }
    // A delayed native promise or queued drop step retained by Rune must never target a
    // replacement session.
    let owner = sv.attempt_id();
    let current = move |s: &AppState| s.devices.screen_viewer.attempt_id() == owner;
    canvas
        .drop_feedback(move |s: &AppState, info| {
            if !current(s) {
                return DropFeedback::none();
            }
            let point = info.point().map(|pt| (pt.x, pt.y));
            match evaluate_screen_file_drop(s, info.paths(), point) {
                ScreenFileDropDecision::Allowed { .. } => DropFeedback::copy(),
                ScreenFileDropDecision::Blocked(reason) => {
                    DropFeedback::none().description(DropDescription::none(reason))
                }
            }
        })
        .on_drop_hover(move |s: &mut AppState, over, tx: &mut Tx| {
            if !current(s) {
                tx.live_only();
                return;
            }
            if !over {
                if !s.devices.screen_viewer.file_drop.clear_hover() {
                    tx.live_only();
                }
                return;
            }
            let paths = tx.drag_paths().unwrap_or(&[]);
            let point = tx.drop_point().map(|pt| (pt.x, pt.y));
            let decision = evaluate_screen_file_drop(s, paths, point);
            if !s
                .devices
                .screen_viewer
                .file_drop
                .set_hover(paths.len(), decision)
            {
                tx.live_only();
            }
        })
        .on_drop_move(move |s: &mut AppState, pe: PointerEvent, tx: &mut Tx| {
            if !current(s) {
                tx.live_only();
                return;
            }
            let paths = tx.drag_paths().unwrap_or(&[]);
            let decision = evaluate_screen_file_drop(s, paths, Some((pe.x, pe.y)));
            if !s
                .devices
                .screen_viewer
                .file_drop
                .set_hover(paths.len(), decision)
            {
                tx.live_only();
            }
        })
        .on_drop_rejected_hover(move |s: &mut AppState, over, tx: &mut Tx| {
            if !current(s) {
                tx.live_only();
                return;
            }
            if !over && !s.devices.screen_viewer.file_drop.clear_hover() {
                tx.live_only();
            }
        })
        .on_drop_files(move |s: &mut AppState, paths: &[PathBuf], tx: &mut Tx| {
            if !current(s) {
                tx.live_only();
                return;
            }
            let _cleared = s.devices.screen_viewer.file_drop.clear_hover();
            let point = tx.drop_point().map(|pt| (pt.x, pt.y));
            match evaluate_screen_file_drop(s, paths, point) {
                ScreenFileDropDecision::Allowed { x_norm, y_norm } => {
                    let sv = &mut s.devices.screen_viewer;
                    if sv
                        .peer_daemon
                        .as_deref()
                        .is_none_or(|peer| peer.trim().is_empty())
                    {
                        s.set_toast("File drop refused: No connected remote screen peer");
                        return;
                    }
                    let peer_label = sv.peer_label.clone();
                    let Some(attempt_id) = sv.attempt_id() else {
                        let msg = sv.file_drop.record_unavailable();
                        s.set_toast(msg);
                        return;
                    };
                    match sv
                        .file_drop
                        .sink
                        .dispatch(attempt_id, paths.to_vec(), x_norm, y_norm)
                    {
                        Ok(()) => {
                            let msg = sending_drop_toast(paths, &peer_label);
                            sv.file_drop.record_sending(msg.clone());
                            s.set_toast(msg);
                        }
                        Err(_reason) => {
                            let msg = sv.file_drop.record_unavailable();
                            s.set_toast(msg);
                        }
                    }
                }
                ScreenFileDropDecision::Blocked(reason) => {
                    s.set_toast(format!("File drop refused: {reason}"));
                }
            }
        })
        .on_drop_rejected(move |s: &mut AppState, _paths: &[PathBuf], tx: &mut Tx| {
            if !current(s) {
                tx.live_only();
                return;
            }
            let _cleared = s.devices.screen_viewer.file_drop.clear_hover();
            s.set_toast("File drop refused: Unsupported drop payload");
        })
}

fn file_drop_message(sv: &ScreenViewerState) -> Option<String> {
    if !sv.file_drop.hover_active {
        return None;
    }
    if let Some(reason) = sv.file_drop.hover_blocked_reason {
        return Some(reason.to_owned());
    }
    let peer_title = if sv.peer_label.trim().is_empty() {
        "remote peer"
    } else {
        sv.peer_label.as_str()
    };
    Some(if sv.file_drop.hover_file_count > 1 {
        format!(
            "Drop {} files to send to {peer_title}",
            sv.file_drop.hover_file_count
        )
    } else {
        format!("Drop files to send to {peer_title}")
    })
}

/// Accessible live-region status node mounted as a sibling of `devices-screen-canvas` (outside
/// its `role="img"` leaf) so assistive tech announces drag acceptance, refusal reasons, and async
/// `PIFS` transfer status without intercepting pointer or drop hit-testing.
#[must_use]
pub(crate) fn file_drop_status(sv: &ScreenViewerState) -> Option<El> {
    let message = file_drop_message(sv).or_else(|| sv.file_drop.last_status.clone())?;
    Some(
        el().key("devices-screen-file-drop-status")
            .role("status")
            .live_region(LiveRegion::Polite)
            .label(message)
            .absolute(0.0, 0.0)
            .size(0.0, 0.0),
    )
}

/// Tokenized hover overlay mounted over the fitted video rectangle (`fit_rect`) while dragging
/// files over `devices-screen-canvas`.
#[must_use]
pub(crate) fn file_drop_overlay(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let message = file_drop_message(sv)?;
    let blocked = sv.file_drop.hover_blocked_reason;
    let fit = fit_rect(
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    );
    let (x, y, w, h) = if fit.w > 1.0 && fit.h > 1.0 {
        (fit.x, fit.y, fit.w, fit.h)
    } else if blocked.is_some() && sv.viewport_size[0] > 1.0 && sv.viewport_size[1] > 1.0 {
        (0.0, 0.0, sv.viewport_size[0], sv.viewport_size[1])
    } else {
        return None;
    };

    let tone = if blocked.is_some() {
        p.warning_colors()
    } else {
        p.info_colors()
    };

    Some(
        col()
            .key("devices-screen-file-drop-overlay")
            .inert()
            .absolute(x, y)
            .size(w, h)
            .items_center()
            .justify_center()
            .padding(METRICS.pad_card)
            .border(2.0, tone.border)
            .radius(p.k.radius.sm)
            .child(
                el().px(METRICS.gap_md)
                    .py(METRICS.gap_sm)
                    .radius(p.k.radius.sm)
                    .fill(tone.bg)
                    .border(1.0, tone.border)
                    .child(
                        text(message)
                            .key("devices-screen-file-drop-label")
                            .font(p.k.ty.small_medium)
                            .color(tone.fg)
                            .wrap(),
                    ),
            ),
    )
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::CarrierTier;
    use rune::{DragOperation, DragOperations, Env, Mods, Runtime};

    use super::*;
    use crate::link_hud::LinkRoute;
    use crate::screen_viewer::file_drop::{
        REASON_INPUT_PAUSED, REASON_LOCKDOWN_ACTIVE, REASON_OUTSIDE_VIDEO_RECT,
        REASON_POINTER_LOCKED, REASON_RECONNECTING, REASON_RELAYED_LINK, REASON_VIEW_ONLY,
        REASON_VIEWER_UNAVAILABLE,
    };
    use crate::ui::view;

    fn sample_files() -> Vec<PathBuf> {
        vec![PathBuf::from("/tmp/notes.txt")]
    }

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1600.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn canvas_center(rt: &Runtime<AppState>) -> (f32, f32) {
        rt.find("devices-screen-canvas")
            .expect("devices-screen-canvas mounted")
    }

    fn make_live_with_attempt(state: &mut AppState) -> u64 {
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let id = attempt.id;
        let now_us = plugged_in_media::now_monotonic_us();
        assert!(attempt.submitted(now_us));
        assert!(attempt.present(1, now_us + 10));
        let _err = state.devices.screen_viewer.mark_visible_frame_presented();
        state.devices.screen_viewer.width = 1920;
        state.devices.screen_viewer.height = 1080;
        state.devices.screen_viewer.frames_rendered = 10;
        state.devices.screen_viewer.zero_copy = true;
        id
    }

    #[test]
    fn drop_inside_fitted_video_rect_dispatches_normalized_coords_or_reports_unavailable() {
        let mut state = AppState::scene_devices_screen();
        let attempt_id = make_live_with_attempt(&mut state);
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let files = sample_files();

        rt.drag_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert!(rt.state.devices.screen_viewer.file_drop.hover_active);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .hover_blocked_reason,
            None
        );
        assert_eq!(rt.drop_feedback(), Some(&DropFeedback::copy()));
        assert!(rt.find("devices-screen-file-drop-overlay").is_some());
        assert!(rt.a11y_json().contains("Drop files to send to maybe"));

        rt.drop_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert!(!rt.state.devices.screen_viewer.file_drop.hover_active);
        assert!(rt.find("devices-screen-file-drop-overlay").is_none());

        let dispatched = rt.state.devices.screen_viewer.file_drop.sink.recorded();
        assert_eq!(dispatched.len(), 1);
        assert_eq!(dispatched[0].attempt_id, attempt_id);
        assert_eq!(dispatched[0].paths, files);
        assert!(
            dispatched[0].x_norm.abs_diff(32768) <= 500,
            "x={}",
            dispatched[0].x_norm
        );
        assert!(
            dispatched[0].y_norm.abs_diff(32768) <= 500,
            "y={}",
            dispatched[0].y_norm
        );
        // With no live PinnedViewerHandle attached, never claim "Queued".
        assert!(
            rt.state.toast.as_deref().is_some_and(
                |msg| msg.contains(REASON_VIEWER_UNAVAILABLE) && !msg.contains("Queued")
            )
        );
        assert!(rt.a11y_json().contains(REASON_VIEWER_UNAVAILABLE));
    }

    #[test]
    fn drop_during_seat_lockdown_is_rejected() {
        let mut state = AppState::scene_devices_screen();
        let _id = make_live_with_attempt(&mut state);
        state.devices.custody.lockdown.locked = true;
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let files = sample_files();

        rt.drag_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .hover_blocked_reason,
            Some(REASON_LOCKDOWN_ACTIVE)
        );
        assert_eq!(rt.drop_feedback().and_then(DropFeedback::operation), None);
        assert!(rt.a11y_json().contains(REASON_LOCKDOWN_ACTIVE));

        rt.drop_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );

        // Even with an OS-committed Copy operation, on_drop_files re-checks and refuses.
        rt.drop_files_with(
            files,
            Some((cx, cy)),
            Mods::default(),
            DragOperations::COPY,
            Some(DragOperation::Copy),
        );
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );
        assert!(
            rt.state
                .toast
                .as_deref()
                .is_some_and(|msg| msg.contains(REASON_LOCKDOWN_ACTIVE))
        );
    }

    #[test]
    fn drop_in_view_only_reconnecting_and_paused_is_rejected() {
        type ViewerMutation = fn(&mut ScreenViewerState);
        let cases: [(&str, ViewerMutation, &'static str); 3] = [
            ("view_only", |sv| sv.allow_input = false, REASON_VIEW_ONLY),
            (
                "reconnecting",
                |sv| sv.mark_reconnecting(1, 3, None, None),
                REASON_RECONNECTING,
            ),
            (
                "paused",
                |sv| sv.set_input_paused(true),
                REASON_INPUT_PAUSED,
            ),
        ];

        for (name, mutate, expected_reason) in cases {
            let mut state = AppState::scene_devices_screen();
            let _id = make_live_with_attempt(&mut state);
            mutate(&mut state.devices.screen_viewer);
            let mut rt = runtime(state);
            let (cx, cy) = canvas_center(&rt);
            let files = sample_files();

            rt.drag_files(files.clone(), Some((cx, cy)));
            rt.frame(0.016);
            assert_eq!(
                rt.state
                    .devices
                    .screen_viewer
                    .file_drop
                    .hover_blocked_reason,
                Some(expected_reason),
                "case {name}"
            );
            assert_eq!(
                rt.drop_feedback().and_then(DropFeedback::operation),
                None,
                "case {name}"
            );
            assert!(rt.a11y_json().contains(expected_reason), "case {name}");

            rt.drop_files(files, Some((cx, cy)));
            rt.frame(0.016);
            assert!(
                rt.state
                    .devices
                    .screen_viewer
                    .file_drop
                    .sink
                    .recorded()
                    .is_empty(),
                "case {name}"
            );
        }
    }

    #[test]
    fn drop_while_pointer_locked_is_rejected() {
        let mut state = AppState::scene_devices_screen();
        let _id = make_live_with_attempt(&mut state);
        let _tr = state
            .devices
            .screen_viewer
            .capture
            .capture
            .enter_pointer_lock(plugged_in_desktop_surface::capture::PointerLockReason::Manual);
        assert!(state.devices.screen_viewer.capture.is_pointer_locked());
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let files = sample_files();

        rt.drag_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .hover_blocked_reason,
            Some(REASON_POINTER_LOCKED)
        );
        assert_eq!(rt.drop_feedback().and_then(DropFeedback::operation), None);

        rt.drop_files(files, Some((cx, cy)));
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );
    }

    #[test]
    fn drop_on_capped_relayed_session_is_rejected() {
        let mut state = AppState::scene_devices_screen();
        let _id = make_live_with_attempt(&mut state);
        state.devices.screen_viewer.route = LinkRoute::new(
            CarrierTier::IrohRelay {
                capped_recovery: true,
            },
            false,
        );
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let files = sample_files();

        rt.drag_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .hover_blocked_reason,
            Some(REASON_RELAYED_LINK)
        );
        assert_eq!(rt.drop_feedback().and_then(DropFeedback::operation), None);
        assert!(rt.a11y_json().contains(REASON_RELAYED_LINK));

        rt.drop_files(files, Some((cx, cy)));
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );
    }

    #[test]
    fn drop_on_letterbox_margin_is_rejected() {
        let mut state = AppState::scene_devices_screen();
        let _id = make_live_with_attempt(&mut state);
        // Ultra-tall stream inside a 16:9 canvas produces guaranteed left/right pillarbox bars.
        state.devices.screen_viewer.width = 400;
        state.devices.screen_viewer.height = 1600;
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let [vw, _vh] = rt.state.devices.screen_viewer.viewport_size;
        assert!(vw > 200.0, "expected laid out viewport width, got {vw}");
        // Canvas left edge + 8 pt sits squarely in the pillarbox margin.
        let margin_point = (cx - vw * 0.5 + 8.0, cy);
        let files = sample_files();

        rt.drag_files(files.clone(), Some(margin_point));
        rt.frame(0.016);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .hover_blocked_reason,
            Some(REASON_OUTSIDE_VIDEO_RECT)
        );
        assert_eq!(rt.drop_feedback().and_then(DropFeedback::operation), None);

        rt.drop_files(files.clone(), Some(margin_point));
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );

        // Dropping at the center inside the fitted rect succeeds.
        rt.drop_files(files, Some((cx, cy)));
        rt.frame(0.016);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .len(),
            1
        );
    }

    #[test]
    fn stale_attempt_drop_is_silently_discarded() {
        let mut state = AppState::scene_devices_screen();
        let old_id = make_live_with_attempt(&mut state);
        let mut rt = runtime(state);
        let (cx, cy) = canvas_center(&rt);
        let files = sample_files();

        // Hover under old attempt, then swap in a replacement live attempt before the drop fires.
        rt.drag_files(files.clone(), Some((cx, cy)));
        rt.frame(0.016);
        assert!(rt.state.devices.screen_viewer.file_drop.hover_active);

        let new_id = make_live_with_attempt(&mut rt.state);
        assert_ne!(old_id, new_id);
        // Queue the drop BEFORE rebuilding so the old canvas handler closure (bound to old_id) runs.
        rt.drop_files(files, Some((cx, cy)));
        rt.frame(0.016);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .sink
                .recorded()
                .is_empty()
        );
        assert!(rt.state.toast.is_none());
    }
}

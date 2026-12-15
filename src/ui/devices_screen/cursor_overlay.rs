//! Remote `PICR` fallback cursor glyph overlay rendered only in `ViewOnly`, `Control Paused`,
//! or remote physical-mouse takeover states (strictly single-cursor invariant).

use plugged_in_protocol::CursorShape;
use rune::{El, el};

use crate::screen_viewer::ScreenViewerState;
use crate::theme::Paint;

pub(super) fn cursor_overlay(
    sv: &ScreenViewerState,
    mount_remote_overlay: bool,
    p: Paint,
) -> Option<El> {
    if !mount_remote_overlay || !sv.cursor_overlay_mounted() {
        return None;
    }
    let halo = p.bg_shell();
    let root = el()
        .key("devices-screen-cursor")
        .inert()
        .absolute(0.0, 0.0)
        .live_offset(&sv.cursor_offset);
    let glyph = match sv.cursor_shape {
        CursorShape::IBeam => {
            let fg = p.info_colors().fg;
            root.size(8.0, 18.0)
                .child(
                    el().absolute(0.0, 0.0)
                        .size(8.0, 3.0)
                        .radius(1.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(2.5, 2.0)
                        .size(3.0, 14.0)
                        .radius(1.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(0.0, 15.0)
                        .size(8.0, 3.0)
                        .radius(1.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
        }
        CursorShape::Crosshair => {
            let fg = p.success_colors().fg;
            root.size(15.0, 15.0)
                .child(
                    el().absolute(0.0, 6.0)
                        .size(15.0, 3.0)
                        .radius(1.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(6.0, 0.0)
                        .size(3.0, 15.0)
                        .radius(1.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(6.0, 6.0)
                        .size(3.0, 3.0)
                        .radius(1.5)
                        .fill(halo),
                )
        }
        CursorShape::ResizeLeftRight => {
            let fg = p.info_colors().fg;
            root.size(18.0, 8.0)
                .child(
                    el().absolute(0.0, 2.0)
                        .size(18.0, 4.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(0.0, 0.0)
                        .size(4.0, 8.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(14.0, 0.0)
                        .size(4.0, 8.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
        }
        CursorShape::ResizeUpDown => {
            let fg = p.info_colors().fg;
            root.size(8.0, 18.0)
                .child(
                    el().absolute(2.0, 0.0)
                        .size(4.0, 18.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(0.0, 0.0)
                        .size(8.0, 4.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
                .child(
                    el().absolute(0.0, 14.0)
                        .size(8.0, 4.0)
                        .radius(2.0)
                        .fill(fg)
                        .border(1.0, halo),
                )
        }
        CursorShape::ResizeDiagonalNwSe | CursorShape::ResizeDiagonalNeSw => {
            let fg = p.info_colors().fg;
            root.size(14.0, 14.0)
                .radius(3.0)
                .fill(fg)
                .border(2.0, halo)
                .child(
                    el().absolute(4.0, 4.0)
                        .size(6.0, 6.0)
                        .radius(1.5)
                        .fill(halo),
                )
        }
        CursorShape::NotAllowed => {
            let fg = p.danger_colors().fg;
            root.size(14.0, 14.0)
                .radius(7.0)
                .fill(halo)
                .border(2.5, fg)
                .child(el().absolute(3.5, 5.5).size(7.0, 3.0).radius(1.5).fill(fg))
        }
        CursorShape::Wait => {
            let fg = p.warning_colors().fg;
            root.size(14.0, 14.0)
                .radius(7.0)
                .fill(halo)
                .border(2.5, fg)
                .child(el().absolute(4.5, 4.5).size(5.0, 5.0).radius(2.5).fill(fg))
        }
        CursorShape::PointingHand | CursorShape::OpenHand | CursorShape::ClosedHand => {
            let fg = p.info_colors().fg;
            root.size(14.0, 14.0)
                .corners([2.5, 7.0, 7.0, 7.0])
                .fill(fg)
                .border(2.0, halo)
                .child(
                    el().absolute(4.5, 4.5)
                        .size(4.0, 4.0)
                        .radius(2.0)
                        .fill(halo),
                )
        }
        _ => {
            let fg = p.success_colors().fg;
            root.size(14.0, 14.0)
                .corners([1.5, 7.0, 7.0, 7.0])
                .fill(fg)
                .border(2.0, halo)
                .child(
                    el().absolute(3.0, 3.0)
                        .size(3.5, 3.5)
                        .radius(1.75)
                        .fill(halo),
                )
        }
    };
    Some(glyph)
}

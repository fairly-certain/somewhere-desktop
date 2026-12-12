//! Phase 3C screen-sharing UI components for the Devices pane:
//! - Prominent Host "Being Viewed By" banner with instant Stop Sharing Screen button
//! - Embedded zero-copy GPU `NativeSurface` live viewer card with telemetry & cursor overlay
//! - 1-click **View Screen** / **Sidecar Display** / **Stop Viewing** controls on peer cards

use plugged_in_protocol::{CursorShape, cursor_overlay_top_left_px};
use rune::{Cx, El, LiveRegion, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::link_hud::LinkRoute;
use crate::plugged_in::FederatedDevicePeer;
use crate::screen_input::fit_rect;
use crate::screen_viewer::attempt::FirstFrame;
use crate::screen_viewer::{ScreenViewerState, source_mode_label};
use crate::seat_custody::{ScreenDecision, ScreenOutcome, SourceMode};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_screen_hud::{
    carrier_badge, relayed_pill, waterfall_panel, waterfall_toggle,
};
use crate::ui::devices_screen_input::{
    attach_canvas_input_handlers, control_status_badge, dispatch_screen_start,
    screen_control_header_button, should_request_interactive,
};
use crate::ui::panes::CONTENT_SCROLL_KEY;
use crate::ui::shared::{card, neutral_badge, status_pill};

const MIN_VIEWER_CANVAS_H: f32 = 192.0;
const VIEWER_CHROME_KEY: &str = "devices-screen-chrome";

/// Prominent warning/active banner shown at the top of the Devices pane whenever this
/// machine is actively hosting a screen-sharing stream to another peer.
#[must_use]
pub(crate) fn host_screen_banner(state: &AppState, p: Paint) -> Option<El> {
    let sess = state.devices.active_screen_session.as_ref()?;
    if sess.role != "host" {
        return None;
    }

    let warn = p.warning_colors();
    let dims = if sess.width > 0 && sess.height > 0 {
        format!("{}x{}", sess.width, sess.height)
    } else {
        "negotiating".into()
    };
    let mbps = f64::from(sess.bitrate_kbps) / 1000.0;
    let input_scope = if sess.allow_input {
        "remote input"
    } else {
        "view-only"
    };
    let status_verb = if sess.connected {
        "Your screen is being viewed by"
    } else {
        "Screen sharing armed for"
    };
    let headline_text = format!(
        "{status_verb} {} ({} · {})",
        sess.peer_label,
        source_mode_label(&sess.source_mode),
        input_scope,
    );
    let route = LinkRoute::from_active_session(sess);
    let carrier = route.map_or(String::new(), |r| format!(" · {}", r.label()));
    let metrics_text = format!(
        "{dims} · {} frames · {mbps:.1} Mbps{carrier}",
        sess.frames_sent
    );

    let stop_sid = Some(sess.session_id.clone());

    Some(
        row()
            .key("devices-host-screen-banner")
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .padding(METRICS.gap_sm)
            .gap(METRICS.gap_sm)
            .radius(p.k.radius.md)
            .fill(warn.bg)
            .border(1.0, warn.border)
            .child(status_pill("Screen Shared", warn, p))
            .children(
                route
                    .and_then(|r| relayed_pill(r, p))
                    .map(|pill| pill.key("devices-host-relayed-pill")),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(220.0)
                    .gap(2.0)
                    .child(
                        text(headline_text)
                            .role("status")
                            .live_region(LiveRegion::Polite)
                            .font(p.k.ty.small_medium)
                            .color(warn.fg)
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        text(metrics_text)
                            .font(p.k.ty.small)
                            .color(warn.fg)
                            .wrap()
                            .w_full(),
                    ),
            )
            .child(
                Button::new("Stop Sharing Screen")
                    .variant(ButtonVariant::Danger)
                    .disabled(state.devices.screen_busy)
                    .on_press(move |s: &mut AppState| {
                        if let Some(worker) = &s.backend {
                            s.devices.screen_busy = true;
                            worker.send(BackendCommand::DeviceScreenStop {
                                peer: None,
                                session_id: stop_sid.clone(),
                            });
                            s.set_toast("Stopping screen sharing...");
                        } else if s.devices.scene_preview {
                            s.devices.active_screen_session = None;
                            s.set_toast("Stopped sharing screen (preview)");
                        }
                    })
                    .build(p.k)
                    .key("devices-host-screen-stop")
                    .label("Stop sharing your screen"),
            ),
    )
}

fn viewer_status_colors(sv: &ScreenViewerState, p: Paint) -> rune_kit::StateColors {
    match sv.status_label.as_str() {
        "Live" => p.success_colors(),
        "Connecting" | "Waiting for video" | "Video decoded" | "Waiting for GPU" | "Degraded"
        | "Disconnected" => p.warning_colors(),
        _ => p.info_colors(),
    }
}

fn first_frame_line(first: FirstFrame) -> String {
    let time = |us: Option<u64>| {
        us.map_or_else(
            || "—".into(),
            |us| format!("{}.{:03} ms", us / 1000, us % 1000),
        )
    };
    format!(
        "First frame from start · Decoded {} · Submitted {} · GPU render complete {}",
        time(first.decoded_us),
        time(first.submitted_us),
        time(first.gpu_complete_us),
    )
}

fn telemetry_item(label: &str, value: String, p: Paint) -> El {
    row()
        .items_center()
        .gap(METRICS.gap_xs)
        .px(METRICS.gap_sm)
        .py(METRICS.gap_xs)
        .radius(p.k.radius.sm)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(text(label).font(p.k.ty.small).color(p.muted()))
        .child(text(value).font(p.k.ty.mono).color(p.text()))
}

fn cursor_overlay(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    if !sv.cursor_visible
        || !sv.cursor_owner.picr_renders_overlay()
        || sv.cursor_shape == CursorShape::Hidden
        || sv.connecting
    {
        return None;
    }
    let fitted = fit_rect(
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    );
    if fitted.w <= 0.0 || fitted.h <= 0.0 {
        return None;
    }
    let (w, h, radius, accent, fallback_hx, fallback_hy) = match sv.cursor_shape {
        CursorShape::IBeam => (4.0, 16.0, 2.0, p.info_colors().fg, 2.0, 8.0),
        CursorShape::ResizeLeftRight => (16.0, 6.0, 3.0, p.info_colors().fg, 8.0, 3.0),
        CursorShape::ResizeUpDown => (6.0, 16.0, 3.0, p.info_colors().fg, 3.0, 8.0),
        CursorShape::Crosshair => (14.0, 14.0, 3.0, p.success_colors().fg, 7.0, 7.0),
        CursorShape::NotAllowed => (12.0, 12.0, 6.0, p.danger_colors().fg, 6.0, 6.0),
        CursorShape::Wait => (12.0, 12.0, 6.0, p.warning_colors().fg, 6.0, 6.0),
        CursorShape::PointingHand | CursorShape::OpenHand | CursorShape::ClosedHand => {
            (12.0, 12.0, 5.0, p.info_colors().fg, 5.0, 2.0)
        }
        _ => (12.0, 12.0, 6.0, p.success_colors().fg, 6.0, 6.0),
    };
    let (hx, hy) = if sv.cursor_hotspot_x.abs() > 0.01 || sv.cursor_hotspot_y.abs() > 0.01 {
        (sv.cursor_hotspot_x, sv.cursor_hotspot_y)
    } else {
        (fallback_hx, fallback_hy)
    };
    let (rel_x, rel_y) = cursor_overlay_top_left_px(
        sv.cursor_x,
        sv.cursor_y,
        hx,
        hy,
        sv.cursor_scale,
        sv.width as f32,
        sv.height as f32,
        fitted.w,
        fitted.h,
    );
    Some(
        el().key("devices-screen-cursor")
            .inert()
            .absolute((fitted.x + rel_x).max(0.0), (fitted.y + rel_y).max(0.0))
            .size(w, h)
            .radius(radius)
            .fill(accent)
            .border(2.0, p.bg_shell()),
    )
}

fn viewer_stop_button(state: &AppState, p: Paint, peer: Option<&FederatedDevicePeer>) -> El {
    let viewer = &state.devices.screen_viewer;
    let owner = viewer.attempt.clone();
    let session_id = viewer.session_id.clone();
    let peer_id = viewer.peer_daemon.clone();
    let cancelling = owner.is_some() && viewer.frames_rendered == 0;
    let (title, key, label) = match (cancelling, peer) {
        (true, None) => (
            "Cancel",
            "devices-screen-cancel".to_owned(),
            format!("Cancel screen start on {}", viewer.peer_label),
        ),
        (true, Some(peer)) => (
            "Cancel",
            format!("devices-peer-screen-cancel-{}", peer.daemon),
            format!("Cancel screen start on {}", peer.display_name),
        ),
        (false, None) => (
            "Stop Viewing",
            "devices-screen-stop-viewing".to_owned(),
            format!("Stop viewing {}", viewer.peer_label),
        ),
        (false, Some(peer)) => (
            "Stop Viewing",
            format!("devices-peer-screen-stop-{}", peer.daemon),
            format!("Stop Viewing {}", peer.display_name),
        ),
    };
    Button::new(title)
        .variant(ButtonVariant::Contrast)
        .disabled(!cancelling && state.devices.screen_busy)
        .on_press(move |s: &mut AppState| {
            let sv = &mut s.devices.screen_viewer;
            if owner.as_ref().is_some_and(|a| !sv.owns(a)) {
                return;
            }
            if cancelling && let Some(attempt) = &owner {
                attempt.cancel();
                sv.release_all_ungated();
                sv.reset(None);
                s.devices.screen_busy = false;
                if let Some(worker) = &s.backend {
                    worker.send(BackendCommand::DeviceScreenCancel(attempt.clone()));
                }
                s.set_toast("Screen start cancelled");
            } else if let Some(worker) = &s.backend {
                if session_id.is_none() || sv.session_id != session_id {
                    return;
                }
                sv.set_input_paused(true);
                s.devices.screen_busy = true;
                worker.send(BackendCommand::DeviceScreenStop {
                    peer: peer_id.clone(),
                    session_id: session_id.clone(),
                });
                s.set_toast("Stopping screen viewer...");
            } else if s.devices.scene_preview {
                sv.reset(None);
                s.set_toast("Stopped viewing screen (preview)");
            }
        })
        .build(p.k)
        .key(key)
        .label(label)
}

/// Embedded live zero-copy GPU screen viewer card rendered whenever a viewing session is active.
#[must_use]
pub(crate) fn screen_viewer_card(state: &AppState, cx: &Cx<AppState>, p: Paint) -> Option<El> {
    let sv = &state.devices.screen_viewer;
    if !sv.active && !sv.connecting {
        return None;
    }

    let peer_title = if sv.peer_label.is_empty() {
        "Remote Peer"
    } else {
        sv.peer_label.as_str()
    };
    let status_colors = viewer_status_colors(sv, p);

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(format!("Viewing {peer_title}"))
                .font(p.card_title())
                .color(p.text())
                .grow(1.0),
        )
        .child(neutral_badge(sv.source_badge_label(), p))
        .child(
            status_pill(&sv.status_label, status_colors, p)
                .role("status")
                .label(format!("Screen viewer status: {}", sv.status_label)),
        )
        .child(carrier_badge(sv, p))
        .children(relayed_pill(sv.route, p))
        .child(waterfall_toggle(sv, p))
        .child(screen_control_header_button(state, p))
        .child(
            Button::new("Refresh Keyframe")
                .variant(ButtonVariant::Neutral)
                .disabled(sv.connecting)
                .on_press(|s: &mut AppState| {
                    if let Some(worker) = &s.backend {
                        worker.send(BackendCommand::DeviceScreenForceKeyframe);
                        s.set_toast("Requested fresh video keyframe...");
                    } else if s.devices.scene_preview {
                        s.devices.screen_viewer.frames_rendered += 1;
                        s.set_toast("Keyframe refreshed (preview)");
                    }
                })
                .build(p.k)
                .key("devices-screen-force-keyframe")
                .label("Refresh video keyframe"),
        )
        .child(viewer_stop_button(state, p, None));

    let res_value = if sv.width > 0 && sv.height > 0 {
        format!("{}x{}", sv.width, sv.height)
    } else {
        "—".into()
    };
    let (receiver, first) = sv.attempt.as_ref().map_or((None, None), |a| {
        let receiver = a.receiver();
        (receiver.snapshot(), Some(a.first_frame()))
    });
    let sampled = sv.waterfall.samples().next().is_some();
    let confirmed = receiver
        .map(|h| h.gpu_confirmed)
        .or_else(|| sv.attempt.is_none().then_some(sv.frames_rendered));
    let fps_value = if sampled || sv.fps > 0.0 {
        format!("{:.0} fps", sv.fps)
    } else {
        "—".into()
    };
    let bitrate_value = if sampled || sv.bitrate_mbps > 0.0 {
        format!("{:.1} Mbps", sv.bitrate_mbps)
    } else {
        "—".into()
    };
    let rtt_value = if let Some(rtt) = receiver.and_then(|h| h.control_rtt_ms).or(sv.rtt_ms) {
        format!("{rtt:.3} ms")
    } else {
        "—".into()
    };

    let zero_copy_badge = if sv.attempt.is_some()
        && receiver.is_none_or(|h| h.session_submitted.unwrap_or_default() == 0)
    {
        neutral_badge("Renderer pending", p)
    } else if sv.zero_copy {
        status_pill("Zero-Copy", p.success_colors(), p)
    } else {
        neutral_badge("GPU Upload", p)
    };

    let telemetry_strip = row()
        .key("devices-screen-telemetry")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(telemetry_item("Resolution", res_value.clone(), p))
        .child(telemetry_item("Session FPS", fps_value.clone(), p))
        .child(telemetry_item("Bitrate", bitrate_value, p))
        .child(telemetry_item("Control RTT", rtt_value, p))
        .child(telemetry_item(
            "GPU confirmed",
            confirmed.map_or_else(|| "—".into(), |n| n.to_string()),
            p,
        ))
        .children(receiver.map(|h| telemetry_item("Drop events", h.drops.total.to_string(), p)))
        .children(
            receiver
                .filter(|h| h.needs_keyframe == Some(true))
                .map(|_| status_pill("Waiting for keyframe", p.warning_colors(), p)),
        )
        .child(zero_copy_badge)
        .child(control_status_badge(sv, p));

    let canvas = el()
        .key("devices-screen-canvas")
        .role("img")
        .label(format!("Remote screen from {}", sv.peer_label))
        .w_full()
        .h_full()
        .absolute(0.0, 0.0)
        .fill(p.bg_shell())
        .radius(p.k.radius.sm)
        .on_layout(|s: &mut AppState, rect: [f32; 4]| {
            let next = [rect[2], rect[3]];
            if (s.devices.screen_viewer.viewport_size[0] - next[0]).abs() > 0.5
                || (s.devices.screen_viewer.viewport_size[1] - next[1]).abs() > 0.5
            {
                s.devices.screen_viewer.viewport_size = next;
            }
        });
    let mut canvas = attach_canvas_input_handlers(canvas, sv, p);

    if let Some(ref surface) = sv.surface {
        canvas = canvas.child(
            el().key("devices-screen-native-surface")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .native_surface(surface, SurfaceFit::Fit),
        );
    } else {
        canvas = canvas.child(
            col()
                .key("devices-screen-preview-surface")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(METRICS.gap_xs)
                .padding(METRICS.pad_card)
                .child(
                    text(format!("{peer_title} · {}", sv.source_badge_label()))
                        .font(p.detail_title())
                        .color(p.text()),
                )
                .child(
                    text(format!(
                        "{res_value} · {fps_value} · Zero-Copy GPU NativeSurface"
                    ))
                    .font(p.k.ty.mono)
                    .color(p.muted()),
                ),
        );
    }

    if let Some(cursor) = cursor_overlay(sv, p) {
        canvas = canvas.child(cursor);
    }

    let aspect_ratio = if sv.width == 0 || sv.height == 0 {
        16.0 / 9.0
    } else {
        sv.width as f32 / sv.height as f32
    };
    let viewport_height = cx
        .layout_with(CONTENT_SCROLL_KEY, |rect| rect[3])
        .unwrap_or_default();
    let chrome_height = cx
        .layout_with(VIEWER_CHROME_KEY, |rect| rect[3])
        .unwrap_or_default();
    // Include the card insets and gap, then leave room at the scroll edge for the next card.
    let reserved_height = 2.0 * (METRICS.pad_card + 1.0 + METRICS.gap_md) + METRICS.gap_sm;
    let available_height =
        (viewport_height - chrome_height - reserved_height).max(MIN_VIEWER_CANVAS_H);
    let mut stage = el()
        .w_full()
        .aspect_ratio(aspect_ratio)
        .min_h(MIN_VIEWER_CANVAS_H)
        .max_h(available_height)
        .child(canvas);
    if sv.frames_rendered == 0 {
        let (title, hint) = if first.is_some_and(|f| f.submitted_us.is_some()) {
            (
                format!("Video received from {peer_title}"),
                "Waiting for the GPU to confirm rendering. Choose Cancel to stop waiting."
                    .to_owned(),
            )
        } else if first.is_some_and(|f| f.decoded_us.is_some()) {
            (
                format!("Video decoded from {peer_title}"),
                "Waiting for the viewer to submit the first frame. Choose Cancel to stop waiting."
                    .to_owned(),
            )
        } else {
            let linux_monitor = sv.source_mode == "display"
                && state.devices.federated_peers.iter().any(|peer| {
                    Some(&peer.daemon) == sv.peer_daemon.as_ref() && peer.os == "linux"
                });
            // The core's generic first-use notice can arrive after the overlay
            // opens. Keep host-specific guidance, but surface other notices.
            let hint = match sv.waiting_hint.as_deref() {
                Some(note) if !note.starts_with("Waiting for remote video stream — if sharing") => {
                    note.to_owned()
                }
                _ if linux_monitor => format!(
                    "On {peer_title}, check for a screen sharing prompt. If it appears, select the monitor and choose Share. A saved permission may need approval again."
                ),
                _ => format!(
                    "Check {peer_title} for a screen sharing prompt and approve it if shown."
                ),
            };
            (format!("Waiting for video stream from {peer_title}…"), hint)
        };
        stage = stage.child(
            col()
                .key("devices-screen-waiting-overlay")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(METRICS.gap_xs)
                .padding(METRICS.pad_card)
                .fill(p.bg_shell())
                .radius(p.k.radius.sm)
                .child(
                    text(title)
                        .role("status")
                        .live_region(LiveRegion::Polite)
                        .font(p.detail_title())
                        .color(p.text()),
                )
                .child(text(hint).font(p.k.ty.small).color(p.muted()).wrap()),
        );
    }

    let mut chrome = col()
        .key(VIEWER_CHROME_KEY)
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(header)
        .child(telemetry_strip)
        .children(first.map(|timing| {
            text(first_frame_line(timing))
                .key("devices-screen-first-frame")
                .font(p.k.ty.mono)
                .color(p.text())
                .wrap()
                .w_full()
        }));
    if let Some(hud) = waterfall_panel(sv, receiver, p) {
        chrome = chrome.child(hud);
    }

    if let Some(ref err) = sv.error {
        chrome = chrome.child(
            text(err)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    Some(
        card(p)
            .key("devices-screen-viewer-card")
            .child(chrome)
            .child(stage),
    )
}

/// 1-click **View Screen** / **Sidecar Display** (or **Stop Viewing**) buttons for one peer row.
#[must_use]
pub(crate) fn peer_screen_actions(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> El {
    let viewing_this = state.devices.screen_viewer.is_viewing_peer(&peer.daemon);
    if viewing_this {
        return row()
            .gap(METRICS.gap_xs)
            .items_center()
            .child(viewer_stop_button(state, p, Some(peer)));
    }

    let owner = state.devices.screen_viewer.attempt_id();
    let action = |mode, title: &'static str, key: &str, label: &str| {
        let decision = ScreenDecision::for_peer(
            peer,
            mode,
            &state.devices.custody,
            state.devices.screen_busy,
            should_request_interactive(state, peer),
        );
        let peer_id = peer.daemon.clone();
        let name = peer.display_name.clone();
        let blocked = decision.wire_source().is_none();
        let button = Button::new(title)
            .variant(ButtonVariant::Neutral)
            .disabled(blocked)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.devices.screen_viewer.attempt_id() != owner {
                    return;
                }
                if let Some(source) = decision.wire_source() {
                    dispatch_screen_start(s, &peer_id, &name, source, decision.request_input);
                    tx.scroll_to(CONTENT_SCROLL_KEY, 0.0, 0.0);
                }
            })
            .build(p.k)
            .key(format!("devices-peer-{key}-{}", peer.daemon))
            .label(format!("{label} on {}", peer.display_name));

        let reason = if decision.outcome == ScreenOutcome::SavedToken
            && peer.os == "linux"
            && decision
                .observed
                .is_some_and(|row| row.mode == plugged_in_protocol::SourceMode::Display)
        {
            "Saved permission. Linux may ask you to select the monitor and choose Share again."
        } else {
            decision.outcome.reason()
        };
        let detail = match mode {
            SourceMode::PhysicalDisplay => format!("Monitor · {reason}"),
            SourceMode::VirtualDisplay => format!("Sidecar · {reason}"),
            SourceMode::Auto => match decision.observed.map(|row| row.mode) {
                Some(plugged_in_protocol::SourceMode::Virtual) => {
                    format!("Auto (Sidecar) · {reason}")
                }
                Some(plugged_in_protocol::SourceMode::Display) => {
                    format!("Auto (Monitor) · {reason}")
                }
                _ => format!("Auto · {reason}"),
            },
        };
        col()
            .gap(METRICS.gap_xs)
            .min_w(160.0)
            .max_w(230.0)
            .child(button)
            .child(
                text(detail.clone())
                    .key(format!("devices-peer-{key}-reason-{}", peer.daemon))
                    .role("status")
                    .live_region(LiveRegion::Polite)
                    .label(format!("{title} on {}. {detail}", peer.display_name))
                    .font(p.k.ty.small)
                    .color(if blocked {
                        p.warning_colors().fg
                    } else {
                        p.muted()
                    })
                    .wrap()
                    .w_full(),
            )
    };
    row()
        .gap(METRICS.gap_sm)
        .flex_wrap()
        .child(action(
            state.devices.custody.source_mode,
            "View Screen",
            "view-screen",
            "View Screen",
        ))
        .child(action(
            SourceMode::VirtualDisplay,
            "Sidecar Display",
            "sidecar",
            "Open Sidecar Display",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_times_preserve_microseconds_and_distinguish_zero_from_pending() {
        assert_eq!(
            first_frame_line(FirstFrame {
                decoded_us: Some(0),
                submitted_us: Some(12_003),
                gpu_complete_us: None,
            }),
            "First frame from start · Decoded 0.000 ms · Submitted 12.003 ms · GPU render complete —"
        );
        assert!(
            first_frame_line(FirstFrame {
                gpu_complete_us: Some(1_234_567),
                ..FirstFrame::default()
            })
            .ends_with("GPU render complete 1234.567 ms")
        );
    }
}

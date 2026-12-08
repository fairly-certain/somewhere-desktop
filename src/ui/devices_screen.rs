//! Phase 3C screen-sharing UI components for the Devices pane:
//! - Prominent Host "Being Viewed By" banner with instant Stop Sharing Screen button
//! - Embedded zero-copy GPU `NativeSurface` live viewer card with telemetry & cursor overlay
//! - 1-click **View Screen** / **Sidecar Display** / **Stop Viewing** controls on peer cards

use plugged_in_protocol::{CursorShape, cursor_overlay_top_left_px};
use rune::{El, LiveRegion, SurfaceFit, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::FederatedDevicePeer;
use crate::screen_viewer::{ScreenViewerState, source_mode_label};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, neutral_badge, status_pill};

const VIEWER_CANVAS_H: f32 = 460.0;

/// Computes the fitted letterbox rectangle `(ox, oy, draw_w, draw_h)` inside `(viewport_w, viewport_h)`.
fn fitted_canvas_rect(
    viewport_w: f32,
    viewport_h: f32,
    stream_w: u32,
    stream_h: u32,
) -> (f32, f32, f32, f32) {
    let vw = if viewport_w > 1.0 { viewport_w } else { 820.0 };
    let vh = if viewport_h > 1.0 {
        viewport_h
    } else {
        VIEWER_CANVAS_H
    };
    if stream_w == 0 || stream_h == 0 {
        return (0.0, 0.0, vw, vh);
    }
    let sw = stream_w as f32;
    let sh = stream_h as f32;
    let scale = (vw / sw).min(vh / sh);
    let draw_w = sw * scale;
    let draw_h = sh * scale;
    ((vw - draw_w) * 0.5, (vh - draw_h) * 0.5, draw_w, draw_h)
}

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
    let metrics_text = format!("{dims} · {} frames · {mbps:.1} Mbps", sess.frames_sent);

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
        "Connecting" | "Degraded" | "Disconnected" => p.warning_colors(),
        _ => p.info_colors(),
    }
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
    let (ox, oy, draw_w, draw_h) = fitted_canvas_rect(
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    );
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
        draw_w,
        draw_h,
    );
    Some(
        el().key("devices-screen-cursor")
            .inert()
            .absolute((ox + rel_x).max(0.0), (oy + rel_y).max(0.0))
            .size(w, h)
            .radius(radius)
            .fill(accent)
            .border(2.0, p.bg_shell()),
    )
}

/// Embedded live zero-copy GPU screen viewer card rendered whenever a viewing session is active.
#[must_use]
pub(crate) fn screen_viewer_card(state: &AppState, p: Paint) -> Option<El> {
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
    let transport_colors = if sv.transport_label == "Direct LAN" {
        p.success_colors()
    } else if sv.transport_label.starts_with("Tailscale") {
        p.info_colors()
    } else {
        p.warning_colors()
    };

    let stop_peer = sv.peer_daemon.clone();
    let stop_sid = sv.session_id.clone();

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
        .child(
            status_pill(&sv.transport_label, transport_colors, p)
                .role("status")
                .label(format!("Transport: {}", sv.transport_label)),
        )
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
        .child(
            Button::new("Stop Viewing")
                .variant(ButtonVariant::Contrast)
                .disabled(state.devices.screen_busy)
                .on_press(move |s: &mut AppState| {
                    if let Some(worker) = &s.backend {
                        s.devices.screen_busy = true;
                        worker.send(BackendCommand::DeviceScreenStop {
                            peer: stop_peer.clone(),
                            session_id: stop_sid.clone(),
                        });
                        s.set_toast("Stopping screen viewer...");
                    } else if s.devices.scene_preview {
                        s.devices.screen_viewer.reset(None);
                        s.set_toast("Stopped viewing screen (preview)");
                    }
                })
                .build(p.k)
                .key("devices-screen-stop-viewing")
                .label(format!("Stop viewing {peer_title}")),
        );

    let res_value = if sv.width > 0 && sv.height > 0 {
        format!("{}x{}", sv.width, sv.height)
    } else {
        "—".into()
    };
    let fps_value = if sv.fps > 0.0 {
        format!("{:.0} fps", sv.fps)
    } else {
        "—".into()
    };
    let bitrate_value = if sv.bitrate_mbps > 0.0 {
        format!("{:.1} Mbps", sv.bitrate_mbps)
    } else {
        "—".into()
    };
    let rtt_value = if sv.rtt_ms > 0.0 {
        format!("{:.1} ms", sv.rtt_ms)
    } else {
        "—".into()
    };

    let zero_copy_badge = if sv.zero_copy {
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
        .child(telemetry_item("FPS", fps_value.clone(), p))
        .child(telemetry_item("Bitrate", bitrate_value, p))
        .child(telemetry_item("RTT", rtt_value, p))
        .child(telemetry_item("Frames", sv.frames_rendered.to_string(), p))
        .child(zero_copy_badge)
        .child(neutral_badge(
            if sv.allow_input {
                "Interactive"
            } else {
                "View-Only"
            },
            p,
        ));

    let mut canvas = el()
        .key("devices-screen-canvas")
        .role("img")
        .label(format!("Remote screen from {}", sv.peer_label))
        .w_full()
        .h(VIEWER_CANVAS_H)
        .fill(p.bg_shell())
        .border(1.0, p.border())
        .radius(p.k.radius.sm)
        .on_layout(|s: &mut AppState, rect: [f32; 4]| {
            let next = [rect[2], rect[3]];
            if (s.devices.screen_viewer.viewport_size[0] - next[0]).abs() > 0.5
                || (s.devices.screen_viewer.viewport_size[1] - next[1]).abs() > 0.5
            {
                s.devices.screen_viewer.viewport_size = next;
            }
        });

    if let Some(ref surface) = sv.surface {
        canvas = canvas.child(
            el().key("devices-screen-native-surface")
                .w_full()
                .h_full()
                .native_surface(surface, SurfaceFit::Fit),
        );
    } else {
        canvas = canvas.child(
            col()
                .key("devices-screen-preview-surface")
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

    let mut viewer_card = card(p)
        .key("devices-screen-viewer-card")
        .child(header)
        .child(telemetry_strip);

    if let Some(ref err) = sv.error {
        viewer_card = viewer_card.child(
            text(err)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    Some(viewer_card.child(canvas))
}

fn dispatch_screen_start(
    s: &mut AppState,
    peer_id: &str,
    peer_name: &str,
    source_mode: &str,
    allow_input: bool,
) {
    if let Some(worker) = &s.backend {
        s.devices.screen_busy = true;
        s.devices.screen_viewer.begin_connecting(
            peer_id.to_owned(),
            peer_name.to_owned(),
            source_mode.to_owned(),
            allow_input,
        );
        worker.send(BackendCommand::DeviceScreenStart {
            peer: peer_id.to_owned(),
            peer_label: peer_name.to_owned(),
            source_mode: source_mode.to_owned(),
            allow_input,
        });
        s.set_toast(format!(
            "Opening {} from {peer_name}...",
            source_mode_label(source_mode)
        ));
    } else if s.devices.scene_preview {
        let sv = &mut s.devices.screen_viewer;
        sv.active = true;
        sv.connecting = false;
        sv.session_id = Some(format!("screen-preview-{peer_id}"));
        sv.peer_daemon = Some(peer_id.to_owned());
        sv.peer_label = peer_name.to_owned();
        sv.source_mode = source_mode.to_owned();
        sv.allow_input = allow_input;
        sv.status_label = "Live".into();
        sv.transport_label = "Direct LAN".into();
        sv.width = 1920;
        sv.height = 1080;
        sv.fps = 60.0;
        sv.bitrate_mbps = 14.8;
        sv.rtt_ms = 1.4;
        sv.zero_copy = true;
        sv.frames_rendered = 60;
        sv.error = None;
        s.set_toast(format!(
            "Viewing {} on {peer_name} (preview)",
            source_mode_label(source_mode)
        ));
    }
}

/// 1-click **View Screen** / **Sidecar Display** (or **Stop Viewing**) buttons for one peer row.
#[must_use]
pub(crate) fn peer_screen_actions(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> El {
    let viewing_this = state.devices.screen_viewer.is_viewing_peer(&peer.daemon);
    let can_view = !state.devices.screen_busy
        && ((peer.reachable && peer.agent_running) || state.devices.scene_preview);

    if viewing_this {
        let stop_peer = Some(peer.daemon.clone());
        let stop_sid = state.devices.screen_viewer.session_id.clone();
        let label = format!("Stop Viewing {}", peer.display_name);
        return row().gap(METRICS.gap_xs).items_center().child(
            Button::new("Stop Viewing")
                .variant(ButtonVariant::Contrast)
                .disabled(state.devices.screen_busy)
                .on_press(move |s: &mut AppState| {
                    if let Some(worker) = &s.backend {
                        s.devices.screen_busy = true;
                        worker.send(BackendCommand::DeviceScreenStop {
                            peer: stop_peer.clone(),
                            session_id: stop_sid.clone(),
                        });
                        s.set_toast("Stopping screen viewer...");
                    } else if s.devices.scene_preview {
                        s.devices.screen_viewer.reset(None);
                        s.set_toast("Stopped viewing screen (preview)");
                    }
                })
                .build(p.k)
                .key(format!("devices-peer-screen-stop-{}", peer.daemon))
                .label(label),
        );
    }

    let p_view = peer.daemon.clone();
    let n_view = peer.display_name.clone();
    let view_btn = Button::new("View Screen")
        .variant(ButtonVariant::Neutral)
        .disabled(!can_view)
        .on_press(move |s: &mut AppState| {
            dispatch_screen_start(s, &p_view, &n_view, "display", false);
        })
        .build(p.k)
        .key(format!("devices-peer-view-screen-{}", peer.daemon))
        .label(format!("View Screen on {}", peer.display_name));

    let p_sidecar = peer.daemon.clone();
    let n_sidecar = peer.display_name.clone();
    let sidecar_btn = Button::new("Sidecar Display")
        .variant(ButtonVariant::Neutral)
        .disabled(!can_view)
        .on_press(move |s: &mut AppState| {
            dispatch_screen_start(s, &p_sidecar, &n_sidecar, "virtual", false);
        })
        .build(p.k)
        .key(format!("devices-peer-sidecar-{}", peer.daemon))
        .label(format!("Open Sidecar Display on {}", peer.display_name));

    let mut actions = row()
        .gap(METRICS.gap_xs)
        .items_center()
        .flex_wrap()
        .child(view_btn)
        .child(sidecar_btn);

    if peer.reachable && peer.agent_running && !peer.supports_screen_source() {
        actions = actions.child(
            text("Peer needs Screen Recording permission")
                .font(p.k.ty.small)
                .color(p.warning_colors().fg),
        );
    }

    actions
}

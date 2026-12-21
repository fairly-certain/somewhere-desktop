//! Screen-sharing UI for the Devices pane:
//! - Host banner while someone views this machine, with **Stop Sharing Screen**
//! - Embedded viewer card: an identity row that always ends in **Stop Viewing** (or
//!   **Cancel**), a connection row, a grouped toolbar, four core stats and an opt-in
//!   diagnostics panel for renderer, receiver and stress detail

use plugged_in_desktop_surface::capture::CaptureTier;
use plugged_in_media::now_monotonic_us;
use rune::{Cx, El, PointerMode, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::FederatedDevicePeer;
use crate::screen_viewer::attempt::FirstFrame;
use crate::screen_viewer::capture::ForcedCaptureExit;
use crate::screen_viewer::{ScreenViewerPhase, ScreenViewerState, canvas_cursor_to_rune};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_screen_drop::{
    attach_canvas_file_drop_handlers, file_drop_overlay, file_drop_status,
};
use crate::ui::devices_screen_drop_controls::file_drop_controls;
use crate::ui::devices_screen_hud::{
    carrier_badge, relayed_pill, waterfall_panel, waterfall_toggle,
};
use crate::ui::devices_screen_input::{
    attach_canvas_input_handlers, control_status_badge, screen_control_header_button,
};
use crate::ui::panes::CONTENT_SCROLL_KEY;
use crate::ui::shared::{card, neutral_badge, status_pill};

const MIN_VIEWER_CANVAS_H: f32 = 192.0;
const VIEWER_CHROME_KEY: &str = "devices-screen-chrome";

mod banners;
mod cursor_overlay;
mod host;
mod toolbar;
pub(crate) use banners::{last_attempt_card, terminal_reconnect_card};
use banners::{reconnecting_banner, relay_cap_banner, viewer_status_colors, waiting_overlay};
use cursor_overlay::cursor_overlay;
pub(crate) use host::host_screen_banner;
use toolbar::{
    capture_hud_pill, capture_keyboard_button, focus_view_toggle, grant_accessibility_button,
    keyboard_profile_button, pointer_lock_button, refresh_picture_button, send_super_button,
    toolbar_group,
};

#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    feature = "plugged-in-live"
))]
mod sound;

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

pub(super) fn viewer_stop_button(
    state: &AppState,
    p: Paint,
    peer: Option<&FederatedDevicePeer>,
) -> El {
    let viewer = &state.devices.screen_viewer;
    let owner = viewer.attempt.clone();
    let session_id = viewer.session_id.clone();
    let peer_id = viewer.peer_daemon.clone();
    let is_reconnecting = matches!(viewer.phase, ScreenViewerPhase::Reconnecting { .. });
    let cancelling = is_reconnecting || (owner.is_some() && viewer.frames_rendered == 0);
    let (title, key, label) = match (cancelling, peer) {
        (true, None) => (
            "Cancel",
            "devices-screen-cancel".to_owned(),
            format!("Cancel screen start on {}", viewer.peer_label),
        ),
        (true, Some(peer)) => (
            "Cancel",
            format!("devices-peer-screen-cancel-{}", peer.daemon),
            format!(
                "Cancel screen start on {} from the device list",
                peer.display_name
            ),
        ),
        (false, None) => (
            "Stop Viewing",
            "devices-screen-stop-viewing".to_owned(),
            format!("Stop viewing {}", viewer.peer_label),
        ),
        (false, Some(peer)) => (
            "Stop Viewing",
            format!("devices-peer-screen-stop-{}", peer.daemon),
            format!("Stop viewing {} from the device list", peer.display_name),
        ),
    };
    Button::new(title)
        .variant(ButtonVariant::Contrast)
        .disabled(!cancelling && state.devices.screen_busy)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if owner
                .as_ref()
                .is_some_and(|a| !s.devices.screen_viewer.owns(a))
            {
                return;
            }
            if cancelling {
                if let Some(attempt) = &owner {
                    attempt.cancel();
                }
                let _ = s
                    .devices
                    .screen_viewer
                    .exit_capture_forced(ForcedCaptureExit::Disconnect, Some(tx));
                s.devices.screen_viewer.reset(None);
                s.sync_screen_window_transparency(tx);
                tx.instant();
                s.devices.screen_busy = false;
                if let Some(attempt) = &owner
                    && let Some(worker) = &s.backend
                {
                    worker.send(BackendCommand::DeviceScreenCancel(attempt.clone()));
                }
                s.set_toast(if is_reconnecting {
                    "Reconnect cancelled"
                } else {
                    "Screen start cancelled"
                });
            } else if s.backend.is_some() {
                if session_id.is_none() || s.devices.screen_viewer.session_id != session_id {
                    return;
                }
                let _ = s
                    .devices
                    .screen_viewer
                    .exit_capture_forced(ForcedCaptureExit::Disconnect, Some(tx));
                s.devices.screen_viewer.input_paused = true;
                s.devices.screen_viewer.focus_view = false;
                s.devices.screen_viewer.error = None;
                s.devices.screen_viewer.last_reconnect_target = None;
                s.devices.screen_busy = true;
                if let Some(worker) = &s.backend {
                    worker.send(BackendCommand::DeviceScreenStop {
                        peer: peer_id.clone(),
                        session_id: session_id.clone(),
                    });
                }
                s.sync_screen_window_transparency(tx);
                s.set_toast("Stopping screen viewer...");
            } else if s.devices.scene_preview {
                let _ = s
                    .devices
                    .screen_viewer
                    .exit_capture_forced(ForcedCaptureExit::Disconnect, Some(tx));
                s.devices.screen_viewer.reset(None);
                s.sync_screen_window_transparency(tx);
                tx.set_pointer_mode(PointerMode::FREE);
                tx.instant();
                s.set_toast("Stopped viewing screen (preview)");
            }
        })
        .build(p.k)
        .key(key)
        .label(label)
}

// Follow the native window, independently of the user's windowed Focus View.
// Never cover host controls or a pending, failed or reconnecting session.
pub(super) fn fullscreen_viewer(state: &AppState, p: Paint) -> Option<El> {
    let sv = &state.devices.screen_viewer;
    if !state.can_screen_focus_view()
        || !sv.active
        || sv.connecting
        || !sv.first_visible_frame_presented()
        || sv.error.is_some()
        || !matches!(sv.effective_phase(), ScreenViewerPhase::Live)
        || state
            .devices
            .active_screen_session
            .as_ref()
            .is_some_and(|s| s.role == "host")
    {
        return None;
    }
    Some(
        el().w_full()
            .h_full()
            .absolute(0.0, 0.0)
            .child(viewer_canvas(sv, p, true))
            .children(file_drop_controls(sv, p))
            .children(file_drop_status(sv)),
    )
}

fn viewer_canvas(sv: &ScreenViewerState, p: Paint, immersive: bool) -> El {
    let decision = sv.viewer_cursor_decision();
    let radius = if immersive { 0.0 } else { p.k.radius.sm };
    let canvas = el()
        .key("devices-screen-canvas")
        .role("img")
        .label(format!("Remote screen from {}", sv.peer_label))
        .w_full()
        .h_full()
        .absolute(0.0, 0.0)
        .fill(if immersive {
            rune::Color::BLACK
        } else {
            p.bg_shell()
        })
        .radius(radius)
        .clip_rounded(radius)
        .cursor(canvas_cursor_to_rune(decision.canvas_cursor))
        .on_layout_tx(move |s: &mut AppState, rect: [f32; 4], tx: &mut Tx| {
            let sv = &mut s.devices.screen_viewer;
            let mut rebuild = sv.set_viewport_size([rect[2], rect[3]]);
            let was_fullscreen = sv.capture.in_native_fullscreen;
            sv.capture.in_native_fullscreen = immersive;
            if immersive
                && !was_fullscreen
                && sv.can_send_input()
                && sv.capture.tier() == CaptureTier::Uncaptured
                && !sv.capture.auto_lock.is_suppressed()
                && sv.enter_keyboard_capture(tx, now_monotonic_us())
            {
                rebuild = true;
            }
            if !rebuild {
                tx.live_only();
            }
        });
    let mut canvas = attach_canvas_input_handlers(canvas, sv, p, immersive);
    canvas = attach_canvas_file_drop_handlers(canvas, sv);

    if let Some(ref surface) = sv.surface {
        canvas = canvas.child(
            // The pending placeholder and negotiated video use different
            // NativeSurfaces. Do not retain an old draw when frame IDs restart.
            el().key(format!(
                "devices-screen-native-surface-{}-{}",
                sv.attempt_id().unwrap_or_default(),
                sv.session_id.is_some()
            ))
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
                    text(format!("{} · {}", sv.peer_label, sv.source_badge_label()))
                        .font(p.detail_title())
                        .color(p.text()),
                )
                .child(
                    text(format!(
                        "{}x{} · {:.0} fps · Zero-Copy GPU NativeSurface",
                        sv.width, sv.height, sv.fps
                    ))
                    .font(p.k.ty.mono)
                    .color(p.muted()),
                ),
        );
    }

    if let Some(cursor) = cursor_overlay(sv, decision.mount_remote_overlay, p) {
        canvas = canvas.child(cursor);
    }
    if let Some(hud_pill) = capture_hud_pill(sv, p) {
        canvas = canvas.child(hud_pill);
    }
    if let Some(drop_overlay) = file_drop_overlay(sv, p) {
        canvas = canvas.child(drop_overlay);
    }

    canvas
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

    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        feature = "plugged-in-live"
    ))]
    let (sound_button, sound_hint) = sound::sound_controls(state, p).unwrap_or_default();
    #[cfg(not(all(
        any(target_os = "macos", target_os = "linux"),
        feature = "plugged-in-live"
    )))]
    let (sound_button, sound_hint) = (None::<El>, None::<El>);
    // Row 1: who you are viewing, how it is going, and the way out. The exit never wraps
    // behind optional controls.
    let identity = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text(format!("Viewing {peer_title}"))
                .font(p.card_title())
                .color(p.text())
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            status_pill(&sv.status_label, status_colors, p)
                .role("status")
                .label(format!("Screen viewer status: {}", sv.status_label)),
        )
        .child(viewer_stop_button(state, p, None));

    // Row 2: what is shared, over which link, and whether you can control it.
    let connection = row()
        .key("devices-screen-connection")
        .role("group")
        .label("Connection")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(neutral_badge(sv.source_badge_label(), p))
        .child(carrier_badge(sv, p))
        .children(relayed_pill(sv.route, p))
        .child(control_status_badge(sv, p));

    // Row 3: actions, grouped so each cluster wraps as a unit on narrow windows.
    let toolbar = row()
        .key("devices-screen-toolbar")
        .role("toolbar")
        .label("Screen viewer controls")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            toolbar_group("Control")
                .child(screen_control_header_button(state, p))
                .children(sv.allow_input.then(|| capture_keyboard_button(sv, p)))
                .children(sv.allow_input.then(|| pointer_lock_button(sv, p)))
                .children(sv.allow_input.then(|| keyboard_profile_button(sv, p)))
                .children(sv.allow_input.then(|| send_super_button(sv, p)))
                .children(grant_accessibility_button(sv, p))
                .children(sound_button),
        )
        .child(
            toolbar_group("View")
                .child(focus_view_toggle(state, p))
                .child(refresh_picture_button(sv, p))
                .child(waterfall_toggle(sv, p)),
        );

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
    let rtt_value = receiver
        .and_then(|h| h.control_rtt_ms)
        .or(sv.rtt_ms)
        .map_or_else(|| "—".into(), crate::format::format_rtt_ms);

    let zero_copy_badge = if sv.attempt.is_some()
        && receiver.is_none_or(|h| h.session_submitted.unwrap_or_default() == 0)
    {
        neutral_badge("Renderer pending", p)
    } else if sv.zero_copy {
        status_pill("Zero-Copy", p.success_colors(), p)
    } else {
        neutral_badge("GPU Upload", p)
    };

    // Core stats stay visible. Renderer and receiver counters only matter when diagnosing,
    // so they open with the diagnostics panel.
    let telemetry_strip = row()
        .key("devices-screen-telemetry")
        .role("group")
        .label("Stream stats")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(telemetry_item("Resolution", res_value, p))
        .child(telemetry_item("Frame rate", fps_value, p))
        .child(telemetry_item("Bitrate", bitrate_value, p))
        .child(telemetry_item("Input round trip", rtt_value, p))
        .children(
            receiver
                .filter(|h| h.needs_keyframe == Some(true))
                .map(|_| status_pill("Waiting for keyframe", p.warning_colors(), p)),
        );
    let diagnostics_strip = sv.waterfall.visible.then(|| {
        row()
            .key("devices-screen-telemetry-detail")
            .role("group")
            .label("Renderer stats")
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_xs)
            .child(telemetry_item(
                "GPU confirmed",
                confirmed.map_or_else(|| "—".into(), |n| n.to_string()),
                p,
            ))
            .children(receiver.map(|h| telemetry_item("Drop events", h.drops.total.to_string(), p)))
            .child(zero_copy_badge)
    });

    let canvas = viewer_canvas(sv, p, false);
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
        .child(canvas)
        .children(file_drop_controls(sv, p))
        .children(file_drop_status(sv));
    if let Some(overlay) = waiting_overlay(state, sv, peer_title, first, p) {
        stage = stage.child(overlay);
    }

    // Start-up milestones help while waiting for the first frame. Once live they are
    // diagnostics, so they move behind the toggle.
    let show_first_frame = sv.frames_rendered == 0 || sv.waterfall.visible;
    let first_frame = first.filter(|_| show_first_frame).map(|timing| {
        text(first_frame_line(timing))
            .key("devices-screen-first-frame")
            .font(p.k.ty.mono)
            .color(p.muted())
            .wrap()
            .w_full()
    });

    // Problems first, then status, then detail.
    let mut chrome = col()
        .key(VIEWER_CHROME_KEY)
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(identity)
        .child(connection);
    if let Some(ref err) = sv.error {
        chrome = chrome.child(
            text(err)
                .role("alert")
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    chrome = chrome
        .children(reconnecting_banner(sv, p))
        .children(relay_cap_banner(sv, p))
        .child(toolbar)
        .children(sound_hint)
        .child(telemetry_strip)
        .children(first_frame)
        .children(diagnostics_strip)
        .children(waterfall_panel(sv, receiver, p));

    Some(
        card(p)
            .key("devices-screen-viewer-card")
            .child(chrome)
            .child(stage),
    )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    #[test]
    fn viewer_keeps_exit_on_top_and_discloses_diagnostics_on_demand() {
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            crate::ui::view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        for key in [
            "devices-screen-connection",
            "devices-screen-toolbar",
            "devices-screen-toolbar-control",
            "devices-screen-toolbar-view",
            "devices-screen-waterfall-toggle",
            "devices-screen-telemetry",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        let tree = rt.accessibility_tree();
        let stop_buttons = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("Stop viewing maybe"))
            .count();
        assert_eq!(
            stop_buttons, 1,
            "the viewer exit needs a unique accessible name"
        );
        let (_, stop_y) = rt.find("devices-screen-stop-viewing").expect("exit");
        let (_, toolbar_y) = rt.find("devices-screen-toolbar").expect("toolbar");
        assert!(stop_y < toolbar_y, "exit must sit above the toolbar");
        assert!(rt.find("devices-screen-telemetry-detail").is_none());
        assert!(!rt.a11y_json().contains("GPU confirmed"));

        let (x, y) = rt
            .find("devices-screen-waterfall-toggle")
            .expect("diagnostics toggle");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("devices-screen-telemetry-detail").is_some());
        assert!(rt.find("devices-screen-waterfall-hud").is_some());
        let a11y = rt.a11y_json();
        assert!(a11y.contains("GPU confirmed"), "{a11y}");
        assert!(a11y.contains("Hide connection diagnostics"), "{a11y}");
    }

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

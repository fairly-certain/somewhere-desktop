use rune::{El, LiveRegion, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::link_hud::LinkRoute;
use crate::screen_viewer::source_mode_label;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_screen_hud::relayed_pill;
use crate::ui::shared::status_pill;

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

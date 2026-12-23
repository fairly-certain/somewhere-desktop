use rune::{El, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::link_hud::{CAPPED_RECOVERY_MAX_FPS, CAPPED_RECOVERY_MAX_MBPS, LinkRoute};
use crate::screen_viewer::{ScreenViewerPhase, source_mode_label};
use crate::seat_custody::ScreenDecision;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_screen_hud::relayed_pill;
use crate::ui::devices_screen_input::dispatch_screen_start;
use crate::ui::panes::CONTENT_SCROLL_KEY;
use crate::ui::shared::status_pill;

// A hosted session identifies the viewer, but grants no access to its screen.
// Never infer a target from the display name or the mouse-sharing session.
fn reverse_view(state: &AppState, id: &str) -> Result<&'static str, &'static str> {
    let devices = &state.devices;
    let viewer = &devices.screen_viewer;
    if viewer.is_viewing_peer(id) {
        return Err(match viewer.effective_phase() {
            ScreenViewerPhase::Reconnecting { .. } => "Reconnecting to their screen below.",
            ScreenViewerPhase::Connecting | ScreenViewerPhase::AwaitingCapture => {
                "Opening their screen below."
            }
            _ => "You’re also viewing their screen. Stop Viewing ends only that direction.",
        });
    }
    if viewer.active || viewer.connecting {
        return Err("One viewer at a time. Stop or cancel the current view to open theirs here.");
    }
    if !state.capabilities.plugged_in
        || (!cfg!(feature = "plugged-in-live") && !devices.scene_preview)
    {
        return Err("Screen viewing is unavailable in this build.");
    }
    let peer = devices
        .federated_peers
        .iter()
        .find(|peer| !id.trim().is_empty() && peer.daemon == id)
        .ok_or("Cannot match this viewer to a federated device. Check the peer list below.")?;
    let decision = ScreenDecision::for_peer(
        peer,
        devices.custody.source_mode,
        &devices.custody,
        devices.screen_busy,
        false,
    );
    decision.wire_source().ok_or(decision.outcome.reason())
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
        "remote control"
    } else {
        "view-only"
    };
    let status_verb = if sess.connected {
        "Your screen is being viewed by"
    } else {
        "Ready to share your screen with"
    };
    let more = &state.devices.more_screen_sessions;
    let viewers = std::iter::once(sess)
        .chain(more)
        .map(|s| s.peer_label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let headline_text = format!(
        "{status_verb} {viewers} ({} · {})",
        source_mode_label(&sess.source_mode),
        input_scope,
    );
    let route = LinkRoute::from_active_session(sess);
    let carrier = route.map_or(String::new(), |r| {
        if r.is_capped_recovery() {
            format!(
                " · {} (capped {CAPPED_RECOVERY_MAX_MBPS:.1} Mbps / {CAPPED_RECOVERY_MAX_FPS:.0} fps)",
                r.label()
            )
        } else {
            format!(" · {}", r.label())
        }
    });
    let metrics_text = format!(
        "{dims} · {} frames · {mbps:.1} Mbps{carrier}",
        sess.frames_sent
    );

    let stop_sids: Vec<_> = std::iter::once(sess)
        .chain(more)
        .map(|s| s.session_id.clone())
        .collect();
    let id = sess.peer_daemon_id.as_deref().unwrap_or_default();
    let reverse = reverse_view(state, id);
    let detail = match reverse {
        Ok(source) => format!(
            "View their screen separately · {} · View-only",
            source_mode_label(source)
        ),
        Err(reason) if state.devices.screen_viewer.is_viewing_peer(id) => reason.to_owned(),
        Err(reason) => format!("View Screen unavailable here. {reason}"),
    };
    let mut direction = col().w_full().gap(METRICS.gap_xs).child(
        text(detail)
            .key("devices-host-view-status")
            .font(p.k.ty.small)
            .color(warn.fg)
            .wrap()
            .w_full(),
    );
    if reverse.is_ok() || state.devices.screen_viewer.is_viewing_peer(id) {
        direction = direction.child(
            text("If both viewers appear on the shared displays, the picture repeats. Move one viewer to an unshared display.")
                .key("devices-host-mirror-warning").font(p.k.ty.small).color(warn.fg).wrap().w_full()
        );
    }
    if let Ok(source) = reverse {
        let id = id.to_owned();
        let sid = sess.session_id.clone();
        direction = direction.child(
            Button::new("View Screen (View-Only)")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    let Some(host) = &s.devices.active_screen_session else {
                        return;
                    };
                    if host.role != "host"
                        || host.session_id != sid
                        || host.peer_daemon_id.as_deref() != Some(id.as_str())
                        || reverse_view(s, &id) != Ok(source)
                    {
                        return;
                    }
                    let name = host.peer_label.clone();
                    dispatch_screen_start(s, &id, &name, source, false);
                    tx.scroll_to(CONTENT_SCROLL_KEY, 0.0, 0.0);
                })
                .build(p.k)
                .key("devices-host-view-screen")
                .label(format!("View Screen on {} (view-only)", sess.peer_label)),
        );
    }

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
                            for session_id in &stop_sids {
                                worker.send(BackendCommand::DeviceScreenStop {
                                    peer: None,
                                    session_id: Some(session_id.clone()),
                                });
                            }
                            s.set_toast("Stopping screen sharing...");
                        } else if s.devices.scene_preview {
                            s.devices.active_screen_session = None;
                            s.devices.more_screen_sessions.clear();
                            s.set_toast("Stopped sharing screen (preview)");
                        }
                    })
                    .build(p.k)
                    .key("devices-host-screen-stop")
                    .label("Stop sharing your screen"),
            )
            .child(direction),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seat_custody::{ScreenOutcome, SourceMode};

    #[test]
    fn every_viewing_device_is_named() {
        let mut state = AppState::scene_devices_host_only();
        let mut second = state.devices.active_screen_session.clone().unwrap();
        second.session_id = "screen-ipad".into();
        second.peer_label = "Kitchen iPad".into();
        let first = state
            .devices
            .active_screen_session
            .as_ref()
            .unwrap()
            .peer_label
            .clone();
        state.devices.more_screen_sessions = vec![second];
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            rune::Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let shown = rt.a11y_json();
        assert!(shown.contains(&format!("{first}, Kitchen iPad")), "{shown}");
    }

    #[test]
    fn reverse_view_requires_a_known_peer_and_respects_screen_policy() {
        let mut state = AppState::scene_devices_host_only();
        let id = "01STUDIOMAC0000000000000000";
        state.devices.custody.source_mode = SourceMode::PhysicalDisplay;
        assert_eq!(reverse_view(&state, id), Ok("display"));
        assert!(reverse_view(&state, "").is_err());
        assert!(reverse_view(&state, "studio-mac").is_err());

        state.devices.screen_busy = true;
        assert_eq!(reverse_view(&state, id), Err(ScreenOutcome::Busy.reason()));
        state.devices.screen_busy = false;
        state.devices.custody.lockdown.locked = true;
        assert_eq!(
            reverse_view(&state, id),
            Err(ScreenOutcome::Lockdown.reason())
        );
        state.devices.custody.lockdown.locked = false;
        state
            .devices
            .federated_peers
            .iter_mut()
            .find(|peer| peer.daemon == id)
            .expect("Studio Mac fixture peer")
            .roles = vec!["screen_sink".into()];
        assert_eq!(
            reverse_view(&state, id),
            Err(ScreenOutcome::NoScreenRole.reason())
        );
    }
}

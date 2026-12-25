//! Screen viewer lifecycle banners and terminal one-click reconnect card (`F-20`):
//! - Bounded-recovery Reconnecting banner (`devices-screen-reconnecting-banner`) with attempt counter
//! - Relayed / Low-Bandwidth cap banner (`devices-screen-relay-banner`) when `is_capped_recovery()`
//! - Terminal disconnect/failure card (`devices-screen-last-error`) with one-click Reconnect & Dismiss

use rune::{El, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::link_hud::{
    CAPPED_RECOVERY_MAX_FPS, CAPPED_RECOVERY_MAX_MBPS, RELAYED_LOW_BANDWIDTH_LABEL,
};
use crate::screen_viewer::attempt::{FirstFrame, StopConfirmation};
use crate::screen_viewer::{
    ReconnectTarget, ScreenViewerPhase, ScreenViewerState, source_mode_label,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_screen_input::dispatch_screen_start;
use crate::ui::panes::CONTENT_SCROLL_KEY;
use crate::ui::shared::{card, status_pill};

/// Semantic colours for the screen viewer header status pill across all lifecycle phases.
#[must_use]
pub(super) fn viewer_status_colors(sv: &ScreenViewerState, p: Paint) -> rune_kit::StateColors {
    match sv.effective_phase() {
        ScreenViewerPhase::Live if sv.status_label == "Degraded" => p.warning_colors(),
        ScreenViewerPhase::Live => p.success_colors(),
        ScreenViewerPhase::Connecting
        | ScreenViewerPhase::AwaitingCapture
        | ScreenViewerPhase::Reconnecting { .. } => p.warning_colors(),
        ScreenViewerPhase::Terminal { .. } => p.danger_colors(),
        ScreenViewerPhase::Idle => p.info_colors(),
    }
}

/// Overlay rendered over the viewer stage while `sv.frames_rendered == 0`.
#[must_use]
pub(super) fn waiting_overlay(
    state: &AppState,
    sv: &ScreenViewerState,
    peer_title: &str,
    first: Option<FirstFrame>,
    p: Paint,
) -> Option<El> {
    if sv.frames_rendered != 0 {
        return None;
    }
    let (title, hint) = if matches!(sv.phase, ScreenViewerPhase::Reconnecting { .. }) {
        (
            format!("Reconnecting to {peer_title}…"),
            "Remote control is paused while reconnecting. Choose Cancel to stop waiting."
                .to_owned(),
        )
    } else if first.is_some_and(|f| f.submitted_us.is_some()) {
        (
            format!("Video received from {peer_title}"),
            "Waiting for the GPU to confirm rendering. Choose Cancel to stop waiting.".to_owned(),
        )
    } else if first.is_some_and(|f| f.decoded_us.is_some()) {
        (
            format!("Video decoded from {peer_title}"),
            "Waiting for the viewer to submit the first frame. Choose Cancel to stop waiting."
                .to_owned(),
        )
    } else {
        let linux_monitor =
            sv.source_mode == "display"
                && state.devices.federated_peers.iter().any(|peer| {
                    Some(&peer.daemon) == sv.peer_daemon.as_ref() && peer.os == "linux"
                });
        // The core's generic first-use notice can arrive after the overlay
        // opens. Keep host-specific guidance, but surface other notices.
        let hint = match sv.waiting_hint.as_deref() {
            Some(note)
                if !note.starts_with("Waiting for remote video stream — if sharing")
                    && note != "Waiting for video" =>
            {
                note.to_owned()
            }
            _ if linux_monitor => format!(
                "On {peer_title}, check for a screen sharing prompt. If it appears, select the monitor and choose Share. A saved permission may need approval again."
            ),
            _ => format!("Check {peer_title} for a screen sharing prompt and approve it if shown."),
        };
        (format!("Waiting for video stream from {peer_title}…"), hint)
    };
    Some(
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
    )
}

/// Prominent bounded-recovery banner rendered inside `screen_viewer_card` while
/// [`ScreenViewerPhase::Reconnecting`] is active (input locked; header Cancel stays enabled).
#[must_use]
pub(super) fn reconnecting_banner(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let ScreenViewerPhase::Reconnecting {
        attempt,
        max_attempts,
        reason,
        next_retry_ms,
    } = &sv.phase
    else {
        return None;
    };
    let warn = p.warning_colors();
    let mut parts = Vec::new();
    if *max_attempts > 0 {
        parts.push(format!("Attempt {attempt} of {max_attempts}"));
    } else if *attempt > 0 {
        parts.push(format!("Attempt {attempt}"));
    }
    if let Some(ms) = next_retry_ms {
        parts.push(format!("retrying in {:.1}s", *ms as f64 / 1000.0));
    }
    let headline = if parts.is_empty() {
        "Reconnecting to remote screen host…".to_owned()
    } else {
        format!("Reconnecting · {}", parts.join(" · "))
    };
    let detail = match reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(msg) => format!("{msg} · Remote control is paused until the picture returns."),
        None => "Remote control is paused until the picture returns.".to_owned(),
    };
    Some(
        row()
            .key("devices-screen-reconnecting-banner")
            .role("status")
            .live_region(LiveRegion::Polite)
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .padding(METRICS.gap_sm)
            .radius(p.k.radius.sm)
            .fill(warn.bg)
            .border(1.0, warn.border)
            .child(status_pill(&sv.status_label, warn, p))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(headline)
                            .font(p.k.ty.small_medium)
                            .color(warn.fg)
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        text(detail)
                            .font(p.k.ty.small)
                            .color(warn.fg)
                            .wrap()
                            .w_full(),
                    ),
            ),
    )
}

/// Relayed / Low-Bandwidth cap banner rendered inside `screen_viewer_card` whenever
/// `sv.route.is_capped_recovery()` holds (complementing the header `relayed_pill`).
#[must_use]
pub(super) fn relay_cap_banner(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    if !sv.route.is_capped_recovery() {
        return None;
    }
    let warn = p.warning_colors();
    let message = format!(
        "Connected through {}. Video is limited to {CAPPED_RECOVERY_MAX_MBPS:.1} Mbps / {CAPPED_RECOVERY_MAX_FPS:.0} fps and the clipboard paused until a direct link holds for 5 s.",
        sv.route.label()
    );
    Some(
        row()
            .key("devices-screen-relay-banner")
            .role("status")
            .live_region(LiveRegion::Polite)
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .padding(METRICS.gap_sm)
            .radius(p.k.radius.sm)
            .fill(warn.bg)
            .border(1.0, warn.border)
            .child(status_pill(RELAYED_LOW_BANDWIDTH_LABEL, warn, p))
            .child(
                text(message)
                    .font(p.k.ty.small)
                    .color(warn.fg)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            ),
    )
}

fn target_peer_title(target: &ReconnectTarget) -> &str {
    if target.peer_label.is_empty() {
        target.peer_daemon.as_str()
    } else {
        target.peer_label.as_str()
    }
}

fn find_target_peer<'a>(
    state: &'a AppState,
    peer_daemon: &str,
) -> Option<&'a crate::plugged_in::FederatedDevicePeer> {
    state
        .devices
        .federated_peers
        .iter()
        .find(|peer| peer.daemon == peer_daemon)
}

fn target_peer_unavailable_reason(state: &AppState, target: &ReconnectTarget) -> Option<String> {
    let peer_title = target_peer_title(target);
    let Some(peer) = find_target_peer(state, &target.peer_daemon) else {
        return Some(format!("{peer_title} is currently offline or unreachable."));
    };
    if !peer.reachable {
        Some(format!("{peer_title} is currently offline or unreachable."))
    } else if !peer.agent_running {
        if peer.readiness == "no_gui_session" {
            Some(format!("Sign in on {peer_title} to reconnect."))
        } else {
            Some(format!("The agent on {peer_title} is not running."))
        }
    } else if !peer.roles.is_empty() && !peer.supports_screen_source() {
        Some(format!(
            "{peer_title} does not currently advertise screen sharing."
        ))
    } else {
        None
    }
}

fn reconnect_allow_input(state: &AppState, target: &ReconnectTarget) -> bool {
    if !target.allow_input || !state.devices.screen_interactive_requested {
        return false;
    }
    if state.devices.scene_preview {
        return true;
    }
    find_target_peer(state, &target.peer_daemon).is_some_and(|peer| peer.supports_input_sink())
}

fn reconnect_disabled_reason(state: &AppState, target: &ReconnectTarget) -> Option<String> {
    let lockdown = &state.devices.custody.lockdown;
    if lockdown.locked {
        Some("Seat lockdown is active. Unlock before reconnecting.".into())
    } else if lockdown.busy {
        Some("Seat lockdown update is in progress.".into())
    } else if state.devices.screen_busy {
        Some("A screen session change is already in progress.".into())
    } else if !state.devices.scene_preview {
        target_peer_unavailable_reason(state, target)
    } else {
        None
    }
}

/// Failure / terminal disconnect card rendered when no active viewer card is mounted and the
/// last attempt terminated with an error. Preserves a one-click **Reconnect** button whenever
/// `last_reconnect_target` is present.
#[must_use]
pub(crate) fn terminal_reconnect_card(state: &AppState, p: Paint) -> Option<El> {
    let sv = &state.devices.screen_viewer;
    if sv.active || sv.connecting {
        return None;
    }
    let error = sv.terminal_error()?.to_owned();
    let previous = error.clone();

    let mut body = col().grow(1.0).min_w(220.0).gap(METRICS.gap_xs);
    let mut actions = row().items_center().gap(METRICS.gap_xs);

    if let Some(target) = &sv.last_reconnect_target {
        let peer_title = target_peer_title(target);
        body = body.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(status_pill("Disconnected", p.danger_colors(), p))
                .child(
                    text(format!(
                        "{peer_title} · {}",
                        source_mode_label(&target.source_mode)
                    ))
                    .font(p.k.ty.small_medium)
                    .color(p.text()),
                ),
        );

        let disabled_reason = reconnect_disabled_reason(state, target);
        let disabled = disabled_reason.is_some();
        let help_text = disabled_reason.unwrap_or_else(|| {
            format!(
                "Start a fresh screen session to {peer_title} ({})",
                source_mode_label(&target.source_mode)
            )
        });
        let target_on_press = target.clone();
        actions = actions.child(
            Button::new("Reconnect")
                .variant(ButtonVariant::Contrast)
                .disabled(disabled)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if reconnect_disabled_reason(s, &target_on_press).is_some() {
                        return;
                    }
                    let allow_input = reconnect_allow_input(s, &target_on_press);
                    dispatch_screen_start(
                        s,
                        &target_on_press.peer_daemon,
                        &target_on_press.peer_label,
                        &target_on_press.source_mode,
                        allow_input,
                    );
                    tx.instant();
                    tx.scroll_to(CONTENT_SCROLL_KEY, 0.0, 0.0);
                })
                .build(p.k)
                .key("devices-screen-reconnect")
                .label(format!("Reconnect screen viewer to {peer_title}"))
                .help(help_text),
        );
    }

    body = body.child(
        text(error.clone())
            .role("alert")
            .label(format!("Screen sharing stopped. {error}"))
            .font(p.k.ty.small)
            .color(p.warning_colors().fg)
            .min_w(0.0)
            .w_full()
            .wrap(),
    );
    let summary_copied = state.is_copied("devices-screen-copy-summary-terminal");
    let bound_attempt = sv.active_or_last_attempt().cloned();
    actions = actions
        .child(
            Button::new(if summary_copied {
                "Copied"
            } else {
                "Copy Summary"
            })
            .variant(ButtonVariant::Neutral)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let summary = s.redacted_screen_attempt_summary_for(bound_attempt.as_deref());
                tx.copy(summary);
                s.mark_copied("devices-screen-copy-summary-terminal");
                s.set_toast("Copied redacted screen attempt summary");
            })
            .build(p.k)
            .key("devices-screen-copy-summary-terminal")
            .label("Copy a redacted screen attempt summary"),
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState| {
                    s.devices.screen_viewer.dismiss_terminal_error(&previous);
                })
                .build(p.k)
                .key("devices-screen-dismiss-error")
                .label("Dismiss screen sharing error"),
        );

    Some(
        card(p).key("devices-screen-last-error").child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(body)
                .child(actions),
        ),
    )
}

/// Compact summary strip retained after intentional Stop Viewing, cancellation, or rollback when
/// no error/reconnect card is mounted. Keeps Copy Summary bound directly to the displayed attempt.
#[must_use]
pub(crate) fn last_attempt_card(state: &AppState, p: Paint) -> Option<El> {
    let sv = &state.devices.screen_viewer;
    if sv.active || sv.connecting || sv.terminal_error().is_some() {
        return None;
    }
    let attempt = sv.last_attempt.as_ref()?.clone();
    let cleanup = attempt.cleanup_state();
    let (pill_label, pill_colors, detail) = match cleanup.stop {
        StopConfirmation::Confirmed => (
            "Stop confirmed",
            p.success_colors(),
            "The session ended and the host confirmed it stopped sharing.",
        ),
        StopConfirmation::NoMatchingSession => (
            "No active session",
            p.info_colors(),
            "The host had no matching session left to stop.",
        ),
        StopConfirmation::Failed(_) => (
            "Stop unconfirmed",
            p.warning_colors(),
            "Stopping on the host failed or timed out. Check the host, or copy the summary.",
        ),
        StopConfirmation::Unknown => (
            "Stop pending",
            p.info_colors(),
            "Waiting for the host to confirm it stopped sharing.",
        ),
    };
    let copy_attempt = attempt.clone();
    let dismiss_attempt = attempt.clone();
    let copied = state.is_copied("devices-screen-copy-summary-last");
    Some(
        card(p).key("devices-screen-last-attempt").child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(220.0)
                        .gap(METRICS.gap_xs)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .items_center()
                                .flex_wrap()
                                .gap(METRICS.gap_xs)
                                .child(status_pill(pill_label, pill_colors, p))
                                .child(
                                    text(format!("Last screen attempt #{}", attempt.id))
                                        .font(p.k.ty.small_medium)
                                        .color(p.text()),
                                ),
                        )
                        .child(
                            text(detail)
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .w_full()
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .items_center()
                        .gap(METRICS.gap_xs)
                        .child(
                            Button::new(if copied { "Copied" } else { "Copy Summary" })
                                .variant(ButtonVariant::Neutral)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    let summary = s.redacted_screen_attempt_summary_for(Some(
                                        copy_attempt.as_ref(),
                                    ));
                                    tx.copy(summary);
                                    s.mark_copied("devices-screen-copy-summary-last");
                                    s.set_toast("Copied redacted screen attempt summary");
                                })
                                .build(p.k)
                                .key("devices-screen-copy-summary-last")
                                .label("Copy redacted summary for last screen attempt"),
                        )
                        .child(
                            Button::new("Dismiss")
                                .variant(ButtonVariant::Neutral)
                                .on_press(move |s: &mut AppState| {
                                    s.devices
                                        .screen_viewer
                                        .dismiss_last_attempt(&dismiss_attempt);
                                })
                                .build(p.k)
                                .key("devices-screen-dismiss-last-attempt")
                                .label("Dismiss last screen attempt summary"),
                        ),
                ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::{CarrierTier, NetworkPath};
    use rune::{Env, Runtime};

    use super::*;
    use crate::backend::BackendCommand;
    use crate::link_hud::LinkRoute;
    use crate::ui::devices_screen_input::dispatch_screen_start_live;
    use crate::ui::view;

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 2200.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected element key {key:?}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn reconnecting_banner_shows_attempt_counter_and_keeps_cancel_enabled() {
        let mut state = AppState::scene_devices_screen();
        state.devices.screen_busy = true;
        state.devices.screen_viewer.mark_reconnecting(
            2,
            5,
            Some("QUIC path lost".into()),
            Some(1500),
        );
        let mut rt = runtime(state);

        assert!(rt.find("devices-screen-viewer-card").is_some());
        assert!(rt.find("devices-screen-reconnecting-banner").is_some());
        assert!(rt.find("devices-screen-cancel").is_some());
        assert!(!rt.state.devices.screen_viewer.can_send_input());

        let a11y = rt.a11y_json();
        assert!(a11y.contains("Reconnecting (2/5)"), "{a11y}");
        assert!(a11y.contains("Attempt 2 of 5"), "{a11y}");
        assert!(a11y.contains("retrying in 1.5s"), "{a11y}");
        assert!(a11y.contains("QUIC path lost"), "{a11y}");
        assert!(a11y.contains("Input Locked (Reconnecting)"), "{a11y}");

        // Cancel stays enabled in Reconnecting even when screen_busy == true and frames_rendered > 0.
        click(&mut rt, "devices-screen-cancel");
        assert_eq!(
            rt.state.devices.screen_viewer.phase,
            ScreenViewerPhase::Idle
        );
        assert_eq!(rt.state.devices.screen_viewer.last_reconnect_target, None);
        assert!(!rt.state.devices.screen_busy);
        assert!(rt.find("devices-screen-viewer-card").is_none());
        assert!(rt.find("devices-screen-last-error").is_none());
    }

    #[test]
    fn relay_cap_banner_renders_iff_route_is_capped_recovery() {
        let relayed_routes = [
            LinkRoute::new(
                CarrierTier::IrohRelay {
                    capped_recovery: true,
                },
                false,
            ),
            LinkRoute::new(CarrierTier::TailscaleRelay, false),
            LinkRoute::from_carrier(
                CarrierTier::TailscaleRelay,
                &NetworkPath::TailscaleDerp {
                    region: "fra".into(),
                },
            ),
        ];
        for route in relayed_routes {
            assert!(route.is_capped_recovery(), "{route:?}");
            let mut state = AppState::scene_devices_screen();
            state.devices.screen_viewer.route = route;
            state.devices.screen_viewer.transport_label = route.label().to_owned();
            let rt = runtime(state);
            assert!(
                rt.find("devices-screen-relay-banner").is_some(),
                "expected relay banner for {route:?}"
            );
            let a11y = crate::ui::a11y_text(&rt.a11y_json());
            assert!(a11y.contains("1.5 Mbps / 30 fps"), "{a11y}");
            assert!(a11y.contains("clipboard paused"), "{a11y}");
            assert!(a11y.contains("5 s"), "{a11y}");
        }

        let direct_routes = [
            LinkRoute::new(CarrierTier::DirectLan, false),
            LinkRoute::new(CarrierTier::TailscaleDirect, false),
            LinkRoute::new(CarrierTier::IrohDirect, false),
        ];
        for route in direct_routes {
            assert!(!route.is_capped_recovery(), "{route:?}");
            let mut state = AppState::scene_devices_screen();
            state.devices.screen_viewer.route = route;
            state.devices.screen_viewer.transport_label = route.label().to_owned();
            let rt = runtime(state);
            assert!(
                rt.find("devices-screen-relay-banner").is_none(),
                "relay banner must hide on direct route {route:?}"
            );
        }
    }

    #[test]
    fn terminal_card_reconnect_button_guards_dispatches_and_dismisses_cleanly() {
        let mut state = AppState::scene_devices_screen();
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected from remote screen host".into()));
        let target = state
            .devices
            .screen_viewer
            .last_reconnect_target
            .clone()
            .expect("terminal reset preserves reconnect target");
        assert_eq!(target.peer_daemon, "01MAYBEPEER0000000000000000");
        assert_eq!(target.peer_label, "maybe");
        assert_eq!(target.source_mode, "display");
        assert!(target.allow_input);

        // Disabled guards: lockdown.locked, lockdown.busy, screen_busy, and offline peer (non-preview).
        assert_eq!(reconnect_disabled_reason(&state, &target), None);

        state.devices.custody.lockdown.locked = true;
        assert!(
            reconnect_disabled_reason(&state, &target)
                .expect("locked")
                .contains("lockdown")
        );
        let mut rt_locked = runtime(state.clone());
        assert!(rt_locked.find("devices-screen-last-error").is_some());
        assert!(rt_locked.find("devices-screen-reconnect").is_some());
        click(&mut rt_locked, "devices-screen-reconnect");
        assert!(
            !rt_locked.state.devices.screen_viewer.active,
            "disabled reconnect under lockdown must not start a session"
        );
        state.devices.custody.lockdown.locked = false;

        state.devices.custody.lockdown.busy = true;
        assert!(reconnect_disabled_reason(&state, &target).is_some());
        state.devices.custody.lockdown.busy = false;

        state.devices.screen_busy = true;
        assert!(reconnect_disabled_reason(&state, &target).is_some());
        let mut rt_busy = runtime(state.clone());
        click(&mut rt_busy, "devices-screen-reconnect");
        assert!(
            !rt_busy.state.devices.screen_viewer.active,
            "disabled reconnect while screen_busy must not start a session"
        );
        state.devices.screen_busy = false;

        state.devices.scene_preview = false;
        state.devices.federated_peers[0].reachable = false;
        assert!(
            reconnect_disabled_reason(&state, &target)
                .expect("offline")
                .contains("offline")
        );
        state.devices.federated_peers[0].reachable = true;
        assert_eq!(reconnect_disabled_reason(&state, &target), None);
        state.devices.scene_preview = true;

        // Live dispatch path sends a fresh BackendCommand::DeviceScreenStart with saved target.
        let mut live_state = state.clone();
        let mut commands = Vec::new();
        dispatch_screen_start_live(
            &mut live_state,
            &target.peer_daemon,
            &target.peer_label,
            &target.source_mode,
            target.allow_input,
            |cmd| commands.push(cmd),
        );
        assert_eq!(commands.len(), 1);
        match &commands[0] {
            BackendCommand::DeviceScreenStart {
                peer,
                peer_label,
                attempt,
            } => {
                assert_eq!(peer, &target.peer_daemon);
                assert_eq!(peer_label, &target.peer_label);
                assert_eq!(attempt.source, target.source_mode);
                assert_eq!(attempt.request_input, target.allow_input);
            }
            other => panic!("expected DeviceScreenStart, got {other:?}"),
        }
        assert_eq!(
            live_state.devices.screen_viewer.phase,
            ScreenViewerPhase::Connecting
        );
        assert_eq!(live_state.devices.screen_viewer.session_id, None);
        assert_eq!(live_state.devices.screen_viewer.last_reconnect_target, None);

        // Clicking Reconnect in the UI starts a fresh session and unmounts the terminal card.
        let mut rt_reconnect = runtime(state.clone());
        assert!(rt_reconnect.a11y_json().contains("maybe"));
        click(&mut rt_reconnect, "devices-screen-reconnect");
        assert!(rt_reconnect.state.devices.screen_viewer.active);
        assert_eq!(
            rt_reconnect.state.devices.screen_viewer.phase,
            ScreenViewerPhase::Live
        );
        assert_eq!(
            rt_reconnect
                .state
                .devices
                .screen_viewer
                .peer_daemon
                .as_deref(),
            Some("01MAYBEPEER0000000000000000")
        );
        assert_eq!(rt_reconnect.state.devices.screen_viewer.error, None);
        assert_eq!(
            rt_reconnect
                .state
                .devices
                .screen_viewer
                .last_reconnect_target,
            None
        );
        assert!(rt_reconnect.find("devices-screen-last-error").is_none());
        assert!(rt_reconnect.find("devices-screen-viewer-card").is_some());

        // Clicking Dismiss clears error, last_reconnect_target, and returns phase to Idle.
        let mut rt_dismiss = runtime(state);
        click(&mut rt_dismiss, "devices-screen-dismiss-error");
        assert_eq!(rt_dismiss.state.devices.screen_viewer.error, None);
        assert_eq!(
            rt_dismiss.state.devices.screen_viewer.last_reconnect_target,
            None
        );
        assert_eq!(
            rt_dismiss.state.devices.screen_viewer.phase,
            ScreenViewerPhase::Idle
        );
        assert!(rt_dismiss.find("devices-screen-last-error").is_none());
    }

    #[test]
    fn viewer_status_colors_match_each_lifecycle_phase() {
        let p = Paint::new(true);
        let mut sv = ScreenViewerState::default();
        assert_eq!(viewer_status_colors(&sv, p).fg, p.info_colors().fg);

        sv.phase = ScreenViewerPhase::Connecting;
        assert_eq!(viewer_status_colors(&sv, p).fg, p.warning_colors().fg);

        sv.phase = ScreenViewerPhase::AwaitingCapture;
        assert_eq!(viewer_status_colors(&sv, p).fg, p.warning_colors().fg);

        sv.phase = ScreenViewerPhase::Reconnecting {
            attempt: 1,
            max_attempts: 3,
            reason: None,
            next_retry_ms: None,
        };
        assert_eq!(viewer_status_colors(&sv, p).fg, p.warning_colors().fg);

        sv.phase = ScreenViewerPhase::Live;
        sv.status_label = "Live".into();
        assert_eq!(viewer_status_colors(&sv, p).fg, p.success_colors().fg);

        sv.status_label = "Degraded".into();
        assert_eq!(viewer_status_colors(&sv, p).fg, p.warning_colors().fg);

        sv.phase = ScreenViewerPhase::Terminal {
            reason: "dropped".into(),
        };
        assert_eq!(viewer_status_colors(&sv, p).fg, p.danger_colors().fg);
    }

    #[test]
    fn lockdown_with_live_backend_clears_terminal_reconnect_target() {
        let (backend, _rx) = crate::backend::BackendHandle::test_channel();
        let mut state = AppState::scene_devices_screen();
        state.devices.scene_preview = false;
        state.backend = Some(backend);
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected from remote screen host".into()));
        assert!(state.devices.screen_viewer.attempt.is_none());
        assert!(state.devices.screen_viewer.last_reconnect_target.is_some());

        crate::ui::devices_custody::dispatch_lockdown(&mut state);
        assert_eq!(state.devices.screen_viewer.phase, ScreenViewerPhase::Idle);
        assert_eq!(state.devices.screen_viewer.error, None);
        assert_eq!(state.devices.screen_viewer.last_reconnect_target, None);

        // Even after clearing Lockdown, the stale terminal reconnect card must stay gone.
        state.devices.custody.lockdown.locked = false;
        state.devices.custody.lockdown.busy = false;
        let rt_after = runtime(state);
        assert!(rt_after.find("devices-screen-last-error").is_none());
        assert!(rt_after.find("devices-screen-reconnect").is_none());
    }

    #[test]
    fn reconnect_respects_view_only_toggle_and_blocks_stopped_agent_or_missing_role() {
        let mut state = AppState::scene_devices_screen();
        state.devices.scene_preview = false;
        state.devices.screen_interactive_requested = true;
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected".into()));
        let target = state
            .devices
            .screen_viewer
            .last_reconnect_target
            .clone()
            .expect("interactive target preserved");
        assert!(target.allow_input);

        // Switching to View-Only after disconnect downgrades Reconnect to view-only.
        state.devices.screen_interactive_requested = false;
        assert!(!reconnect_allow_input(&state, &target));

        // An originally view-only target cannot silently upgrade when Interactive is toggled on.
        state.devices.screen_interactive_requested = true;
        let mut view_only_target = target.clone();
        view_only_target.allow_input = false;
        assert!(!reconnect_allow_input(&state, &view_only_target));

        // Reachable peer with stopped agent must disable Reconnect and dispatch nothing.
        state.devices.federated_peers[0].reachable = true;
        state.devices.federated_peers[0].agent_running = false;
        assert!(
            reconnect_disabled_reason(&state, &target)
                .expect("agent stopped")
                .contains("agent")
        );
        let mut rt_stopped = runtime(state.clone());
        let (backend, rx) = crate::backend::BackendHandle::test_channel();
        rt_stopped.state.backend = Some(backend);
        click(&mut rt_stopped, "devices-screen-reconnect");
        assert!(rx.try_recv().is_err());

        // Reachable peer with running agent but withdrawn screen_source role must disable Reconnect.
        state.devices.federated_peers[0].agent_running = true;
        state.devices.federated_peers[0].roles = vec!["input_sink".into()];
        assert!(
            reconnect_disabled_reason(&state, &target)
                .expect("no screen_source role")
                .contains("screen sharing")
        );
        let mut rt_no_role = runtime(state.clone());
        let (backend2, rx2) = crate::backend::BackendHandle::test_channel();
        rt_no_role.state.backend = Some(backend2);
        click(&mut rt_no_role, "devices-screen-reconnect");
        assert!(rx2.try_recv().is_err());
    }

    #[test]
    fn intentional_stop_retains_last_attempt_card_with_bound_copy_and_dismiss() {
        let mut state = AppState::scene_devices_screen();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            false,
        );
        attempt.finish_with_stop(
            "stop",
            Some(StopConfirmation::Failed(
                crate::screen_viewer::attempt::StopFailureKind::Timeout,
            )),
        );
        // Intentional Stop Viewing clears the live viewer and error banner back to Idle.
        state.devices.screen_viewer.reset(None);
        let mut rt = runtime(state);
        assert!(rt.find("devices-screen-last-error").is_none());
        assert!(rt.find("devices-screen-last-attempt").is_some());
        assert!(rt.find("devices-screen-copy-summary-last").is_some());

        click(&mut rt, "devices-screen-copy-summary-last");
        assert!(rt.state.is_copied("devices-screen-copy-summary-last"));

        // A later Stop retry updates the retained attempt in place.
        attempt.record_stop_result(StopConfirmation::Confirmed);
        let summary = rt
            .state
            .redacted_screen_attempt_summary_for(Some(attempt.as_ref()));
        assert!(summary.contains("Exact attempt Stop confirmed: yes (stop_attempts=2)"));

        click(&mut rt, "devices-screen-dismiss-last-attempt");
        assert!(rt.find("devices-screen-last-attempt").is_none());
        assert!(rt.state.devices.screen_viewer.last_attempt.is_none());
    }
}

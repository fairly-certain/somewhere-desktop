//! A computer and its screen, mouse and keyboard actions.
use crate::backend::BackendCommand;
use crate::plugged_in::{FederatedDevicePeer, edge_wire_name};
use crate::seat_custody::{ScreenDecision, ScreenOutcome, SourceMode};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_diagnostics::{draining_badge, peer_remediation_section, peer_route_badge};
use crate::ui::devices_screen::viewer_stop_button;
use crate::ui::devices_screen_input::{dispatch_screen_start, should_request_interactive};
use crate::ui::panes::CONTENT_SCROLL_KEY;
use crate::ui::shared::{neutral_badge, status_pill};
use plugged_in_protocol::Edge;
use rune::{El, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant};

/// Width bounds shared with the View Screen and Sidecar Display groups so every
/// peer action lines up as button-over-caption columns.
const ACTION_GROUP_MIN_W: f32 = 160.0;
const ACTION_GROUP_MAX_W: f32 = 230.0;
/// One peer action: its control on top and a one-line caption below, matching
/// the View Screen and Sidecar Display groups.
fn action_group(
    control: El,
    caption: String,
    key: String,
    label: &str,
    blocked: bool,
    p: Paint,
) -> El {
    col()
        .gap(METRICS.gap_xs)
        .w(ACTION_GROUP_MIN_W)
        .grow(1.0)
        .max_w(ACTION_GROUP_MAX_W)
        .child(control.w_full())
        .child(
            text(&caption)
                .label(format!("{label}. {caption}"))
                .key(key)
                .role("status")
                .live_region(LiveRegion::Polite)
                .font(p.k.ty.small)
                .color(if blocked {
                    p.warning_colors().fg
                } else {
                    p.muted()
                })
                .wrap()
                .w_full(),
        )
}

pub(crate) fn is_local_agent_rejected(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("closed connection")
        || lower.contains("code-signature")
        || lower.contains("unauthorized")
        || lower.contains("permission denied")
}

/// True when Plugged-In Agent appears stopped on this computer and can be launched from the UI.
#[must_use]
pub(crate) fn can_start_local_agent(state: &AppState) -> bool {
    state.capabilities.plugged_in
        && !state.devices.local_agent_running
        && !state
            .devices
            .local_agent_error
            .as_deref()
            .is_some_and(is_local_agent_rejected)
}

pub(crate) fn dispatch_start_local_agent(s: &mut AppState) {
    if let Some(worker) = &s.backend {
        s.devices.local_agent_starting = true;
        worker.send(BackendCommand::DeviceStartLocalAgent);
        s.set_toast("Starting Plugged-In Agent…");
    } else if s.devices.scene_preview {
        s.devices.local_agent_running = true;
        s.devices.local_agent_error = None;
        s.set_toast("Started Plugged-In Agent (preview)");
    }
}

/// Why Share Mouse is unavailable for this peer, or `None` when it can start.
fn share_block_reason(state: &AppState, peer: &FederatedDevicePeer) -> Option<&'static str> {
    if state.devices.scene_preview {
        return state
            .devices
            .sharing_busy
            .then_some("Another request is running");
    }
    if state.devices.sharing_busy {
        Some("Another request is running")
    } else if !state.devices.local_agent_running {
        if state
            .devices
            .local_agent_error
            .as_deref()
            .is_some_and(is_local_agent_rejected)
        {
            Some("Plugged-In Agent rejected local daemon")
        } else {
            Some("Start Plugged-In Agent on this computer first")
        }
    } else if !peer.reachable {
        Some("Computer is offline")
    } else if !peer.agent_running {
        if peer.readiness == "no_gui_session" {
            Some("Sign in on the other computer")
        } else {
            Some("Start Plugged-In Agent on the other computer")
        }
    } else if peer.readiness == "needs_consent" {
        Some("Permission needed on the other computer")
    } else if peer.readiness == "no_gui_session" {
        Some("Sign in on the other computer")
    } else if peer.readiness != "ready" {
        Some("Computer is not ready yet")
    } else {
        None
    }
}

/// Human status pill label and tone for one peer row.
fn peer_pill_label(
    state: &AppState,
    peer: &FederatedDevicePeer,
    is_active_peer: bool,
) -> &'static str {
    if is_active_peer && state.devices.is_connected() {
        "Sharing"
    } else if is_active_peer {
        "Connecting"
    } else if !peer.reachable {
        "Offline"
    } else if !peer.agent_running {
        if peer.readiness == "no_gui_session" {
            "Signed Out"
        } else {
            "Agent Stopped"
        }
    } else if peer.readiness == "ready" {
        "Ready"
    } else if peer.readiness == "needs_consent" {
        "Needs Permission"
    } else if peer.readiness == "no_gui_session" {
        "Signed Out"
    } else {
        "Not Ready"
    }
}

pub(super) fn peer_row(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> El {
    let selected_edge = state.devices.edge_for_peer(peer);
    let is_active_peer = state.devices.is_active_peer(peer);
    let active_edge = if is_active_peer {
        state.devices.active_session.as_ref().map(|s| s.edge)
    } else {
        None
    };
    let pill_label = peer_pill_label(state, peer, is_active_peer);
    let pill_colors = if matches!(pill_label, "Sharing" | "Ready") {
        p.success_colors()
    } else {
        p.warning_colors()
    };

    let mut edge_row = row().gap(METRICS.gap_xs).items_center().flex_wrap();
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        let peer_id = peer.daemon.clone();
        let edge_label = format!("Set {} edge to {edge:?}", peer.display_name);
        edge_row = edge_row.child(
            Button::new(format!("{edge:?}"))
                .variant(if selected_edge == edge {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .on_press(move |s: &mut AppState| {
                    s.devices.set_edge_for_peer(&peer_id, edge);
                })
                .build(p.k)
                .key(format!(
                    "devices-peer-edge-{}-{}",
                    peer.daemon,
                    edge_wire_name(edge)
                ))
                .label(edge_label),
        );
    }

    let share_block = if is_active_peer {
        None
    } else {
        share_block_reason(state, peer)
    };
    let offer_start_agent = !is_active_peer
        && share_block == Some("Start Plugged-In Agent on this computer first")
        && can_start_local_agent(state);

    let action_btn = if is_active_peer {
        let peer_id = peer.daemon.clone();
        let sess_id = state
            .devices
            .active_session
            .as_ref()
            .map(|s| s.session_id.clone());
        let label = format!("Stop Sharing with {}", peer.display_name);
        Button::new("Stop Sharing")
            .variant(ButtonVariant::Contrast)
            .disabled(state.devices.sharing_busy)
            .on_press(move |s: &mut AppState| {
                if let Some(worker) = &s.backend {
                    s.devices.sharing_busy = true;
                    worker.send(BackendCommand::DeviceStop {
                        peer: Some(peer_id.clone()),
                        session_id: sess_id.clone(),
                    });
                    s.set_toast("Stopping mouse & keyboard sharing...");
                } else if s.devices.scene_preview {
                    s.devices.active_session = None;
                    s.set_toast("Stopped mouse & keyboard sharing (preview)");
                }
            })
            .build(p.k)
            .key(format!("devices-peer-stop-{}", peer.daemon))
            .label(label)
    } else if offer_start_agent {
        let label = if state.devices.local_agent_starting {
            "Starting…"
        } else {
            "Start Plugged-In Agent"
        };
        Button::new(label)
            .variant(ButtonVariant::Contrast)
            .disabled(state.devices.local_agent_starting)
            .on_press(dispatch_start_local_agent)
            .build(p.k)
            .key(format!("devices-peer-start-agent-{}", peer.daemon))
            .label("Start Plugged-In Agent on this computer")
    } else {
        let peer_id = peer.daemon.clone();
        let peer_name = peer.display_name.clone();
        let btn_text = format!("Share Mouse with {}", peer.display_name);
        let can_share = share_block.is_none();
        Button::new("Share Mouse")
            .variant(ButtonVariant::Contrast)
            .disabled(!can_share)
            .on_press(move |s: &mut AppState| {
                let edge = s
                    .devices
                    .selected_edges
                    .get(&peer_id)
                    .copied()
                    .unwrap_or(Edge::Left);
                if let Some(worker) = &s.backend {
                    s.devices.sharing_busy = true;
                    worker.send(BackendCommand::DeviceShare {
                        peer: peer_id.clone(),
                        edge: edge_wire_name(edge).to_owned(),
                    });
                    s.set_toast(format!(
                        "Connecting to {peer_name} over Tailscale ({edge:?} edge)..."
                    ));
                } else if s.devices.scene_preview {
                    s.set_toast(format!("Shared mouse with {peer_name} (preview)"));
                }
            })
            .build(p.k)
            .key(format!("devices-peer-share-{}", peer.daemon))
            .label(btn_text)
    };

    let subtitle = match peer.error {
        Some(ref err) => format!("{} · {} · {err}", peer.os, peer.form_factor),
        None => format!("{} · {}", peer.os, peer.form_factor),
    };

    // Share Mouse mirrors the screen groups: button on top, state or block reason below.
    let share_caption = match (active_edge, share_block) {
        (Some(running), _) if running == selected_edge => {
            format!("Mouse & keyboard · Active on {running:?} edge")
        }
        (Some(running), _) => {
            format!("Mouse & keyboard · Active on {running:?} edge, next share {selected_edge:?}")
        }
        (None, Some(_)) if offer_start_agent => {
            "Mouse & keyboard · Plugged-In Agent is stopped on this computer".into()
        }
        (None, Some(reason)) => format!("Mouse & keyboard · {reason}"),
        (None, None) => format!("Mouse & keyboard · Cross the {selected_edge:?} edge to enter"),
    };
    let share_group = action_group(
        action_btn,
        share_caption,
        format!("devices-peer-share-reason-{}", peer.daemon),
        &format!("Mouse sharing with {}", peer.display_name),
        share_block.is_some(),
        p,
    );
    let edge_group = row()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Move the pointer across this edge to switch computers")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap(),
        )
        .child(edge_row);

    let mut title_row = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(&peer.display_name)
                .wrap_anywhere()
                .font(p.card_title())
                .role("heading")
                .level(2)
                .color(p.text())
                .grow(1.0)
                .min_w(0.0),
        )
        .child(neutral_badge(&peer.os, p))
        .child(peer_route_badge(peer, p));
    if peer.draining {
        title_row = title_row.child(
            draining_badge(p)
                .key(format!("devices-peer-draining-{}", peer.daemon))
                .label(format!("{} is draining before sleep", peer.display_name)),
        );
    }
    let title_row = title_row.child(
        status_pill(pill_label, pill_colors, p)
            .role("status")
            .label(format!("{} status: {pill_label}", peer.display_name)),
    );

    let mut peer_col = col()
        .key(format!("devices-peer-row-{}", peer.daemon))
        .w_full()
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_xs)
        .radius(p.k.radius.sm)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(title_row)
        .child(
            text(subtitle)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    if let Some(hints) = peer_remediation_section(state, peer, p) {
        peer_col = peer_col.child(hints);
    }
    // Top-align every group so the three buttons share one baseline even when
    // a caption wraps to two lines.
    peer_col
        .child(
            row()
                .key(format!("devices-peer-actions-{}", peer.daemon))
                .w_full()
                .items_start()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .children(peer_screen_actions(state, peer, p))
                .child(share_group),
        )
        .child(edge_group)
}

/// 1-click **View Screen** / **Sidecar Display** (or **Stop Viewing**) buttons for one peer row.
#[must_use]
fn peer_screen_actions(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> Vec<El> {
    let viewing_this = state.devices.screen_viewer.is_viewing_peer(&peer.daemon);
    if viewing_this {
        return vec![viewer_stop_button(state, p, Some(peer))];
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
                    // Snap the peer card below the newly mounted viewer so it cannot slide over
                    // the viewer header and steal pointer clicks during layout motion.
                    tx.instant();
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
            SourceMode::VirtualDisplay => format!("Extra display · {reason}"),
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
        action_group(
            button,
            detail,
            format!("devices-peer-{key}-reason-{}", peer.daemon),
            &format!("{title} on {}", peer.display_name),
            blocked,
            p,
        )
    };
    vec![
        action(
            state.devices.custody.source_mode,
            "View Screen",
            "view-screen",
            "View Screen",
        ),
        action(
            SourceMode::VirtualDisplay,
            "Sidecar Display",
            "sidecar",
            "Open Sidecar Display",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugged_in::PeerNetworkPath;

    fn sample_peer(reachable: bool, agent_running: bool, readiness: &str) -> FederatedDevicePeer {
        FederatedDevicePeer {
            daemon: "dmn_linux".into(),
            display_name: "actuallymaybe-linux".into(),
            reachable,
            agent_running,
            readiness: readiness.into(),
            os: "linux".into(),
            form_factor: "desktop".into(),
            roles: Vec::new(),
            remembered_edge: Edge::Left,
            error: None,
            draining: false,
            network_path: PeerNetworkPath::TailscaleDirect,
            remediation_hints: Vec::new(),
            sources: Vec::new(),
            known_controllers: Vec::new(),
        }
    }

    #[test]
    fn peer_status_distinguishes_offline_signed_out_and_agent_stopped() {
        let mut state = AppState::default();
        state.devices.local_agent_running = true;

        let offline = sample_peer(false, false, "unavailable");
        assert_eq!(peer_pill_label(&state, &offline, false), "Offline");
        assert_eq!(
            share_block_reason(&state, &offline),
            Some("Computer is offline")
        );

        let signed_out = sample_peer(true, false, "no_gui_session");
        assert_eq!(peer_pill_label(&state, &signed_out, false), "Signed Out");
        assert_eq!(
            share_block_reason(&state, &signed_out),
            Some("Sign in on the other computer")
        );

        let stopped = sample_peer(true, false, "unavailable");
        assert_eq!(peer_pill_label(&state, &stopped, false), "Agent Stopped");
        assert_eq!(
            share_block_reason(&state, &stopped),
            Some("Start Plugged-In Agent on the other computer")
        );

        let ready = sample_peer(true, true, "ready");
        assert_eq!(peer_pill_label(&state, &ready, false), "Ready");
        assert_eq!(share_block_reason(&state, &ready), None);
    }

    #[test]
    fn share_block_reason_distinguishes_rejected_daemon_from_stopped_agent() {
        let ready = sample_peer(true, true, "ready");

        for err in [
            "plugged-in-agent closed connection without replying",
            "peer code-signature mismatch",
            "Unauthorized caller",
            "Permission denied on agent socket",
        ] {
            let mut state = AppState::default();
            state.devices.local_agent_running = false;
            state.devices.local_agent_error = Some(err.into());
            assert_eq!(
                share_block_reason(&state, &ready),
                Some("Plugged-In Agent rejected local daemon"),
                "error: {err}"
            );
        }

        for err in [None, Some("socket not found: no such file or directory")] {
            let mut state = AppState::default();
            state.devices.local_agent_running = false;
            state.devices.local_agent_error = err.map(str::to_owned);
            assert_eq!(
                share_block_reason(&state, &ready),
                Some("Start Plugged-In Agent on this computer first"),
                "error: {err:?}"
            );
            state.capabilities.plugged_in = true;
            assert!(can_start_local_agent(&state));
        }
    }
}

//! Federated Plugged-In Devices pane (1-click Tailscale-signaled KVM sharing,
//! single-owner `Plugged-In Agent` seat status & permissions, latency telemetry,
//! and bounded engine log tail).

use plugged_in_protocol::{Edge, PermissionKind};
use rune::{El, LiveRegion, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::{FederatedDevicePeer, edge_wire_name};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_custody::{custody_card, source_mode_selector};
use crate::ui::devices_diagnostics::{
    draining_badge, local_draining_controls, peer_remediation_section, peer_route_badge,
};
use crate::ui::devices_permissions::{dispatch_permission, permissions_card};
use crate::ui::devices_screen::{
    host_screen_banner, last_attempt_card, peer_screen_actions, screen_viewer_card,
    terminal_reconnect_card,
};
use crate::ui::devices_screen_input::screen_mode_request_toggle;
use crate::ui::shared::{card, kv_row, neutral_badge, status_pill};

/// Smallest width of a latency tile before the row wraps it onto its own line.
const METRIC_TILE_MIN_W: f32 = 160.0;
/// Width bounds shared with the View Screen and Sidecar Display groups so every
/// peer action lines up as button-over-caption columns.
const ACTION_GROUP_MIN_W: f32 = 160.0;
const ACTION_GROUP_MAX_W: f32 = 230.0;
/// Text column floor before an inline button wraps below it.
const WRAP_TEXT_MIN_W: f32 = 220.0;

/// One peer action: its control on top and a one-line caption below, matching
/// the View Screen and Sidecar Display groups.
pub(super) fn action_group(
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
        Some("Start Plugged-In Agent on this computer first")
    } else if !peer.reachable {
        Some("Computer is offline")
    } else if peer.readiness == "needs_consent" {
        Some("Permission needed on the other computer")
    } else if peer.readiness != "ready" {
        Some("Computer is not ready yet")
    } else {
        None
    }
}

fn metric_tile(label: &str, value: String, detail: &str, p: Paint) -> El {
    col()
        .grow(1.0)
        .min_w(METRIC_TILE_MIN_W)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_xs)
        .radius(p.k.radius.sm)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(text(label).font(p.k.ty.small_medium).color(p.muted()))
        .child(text(value).font(p.detail_title()).color(p.text()))
        .child(text(detail).font(p.k.ty.small).color(p.muted()))
}

fn peer_row(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> El {
    let selected_edge = state.devices.edge_for_peer(peer);
    let is_active_peer = state.devices.is_active_peer(peer);
    let active_edge = if is_active_peer {
        state.devices.active_session.as_ref().map(|s| s.edge)
    } else {
        None
    };
    let (pill_label, pill_colors) = if is_active_peer && state.devices.is_connected() {
        ("Sharing", p.success_colors())
    } else if is_active_peer {
        ("Connecting", p.warning_colors())
    } else if peer.reachable && peer.readiness == "ready" {
        ("Ready", p.success_colors())
    } else if peer.reachable && peer.readiness == "needs_consent" {
        ("Needs Permission", p.warning_colors())
    } else {
        ("Offline", p.warning_colors())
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
    } else {
        let peer_id = peer.daemon.clone();
        let peer_name = peer.display_name.clone();
        let btn_text = format!("Share Mouse with {}", peer.display_name);
        let can_share = share_block_reason(state, peer).is_none();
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
    let share_block = if is_active_peer {
        None
    } else {
        share_block_reason(state, peer)
    };
    let share_caption = match (active_edge, share_block) {
        (Some(running), _) if running == selected_edge => {
            format!("Mouse & keyboard · Active on {running:?} edge")
        }
        (Some(running), _) => {
            format!("Mouse & keyboard · Active on {running:?} edge, next share {selected_edge:?}")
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

pub(crate) fn view(state: &AppState, cx: &rune::Cx<AppState>, p: Paint) -> El {
    if state.is_screen_focus_view_active() {
        let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);
        if let Some(banner) = host_screen_banner(state, p) {
            root = root.child(banner);
        }
        if let Some(viewer) = screen_viewer_card(state, cx, p) {
            root = root.child(viewer);
        }
        return root;
    }

    let snap = &state.devices.snapshot;
    let connected = state.devices.is_connected();
    let remote_focus = state.devices.is_remote_focus();
    let missing_ax = state
        .devices
        .permissions
        .is_missing(PermissionKind::Accessibility);

    let (status_label, status_colors) = if !state.capabilities.plugged_in {
        ("Unsupported OS", p.warning_colors())
    } else if !state.devices.local_agent_running && !state.devices.scene_preview {
        ("Agent Offline", p.warning_colors())
    } else if connected && remote_focus {
        ("Controlling remote computer", p.info_colors())
    } else if connected {
        ("Connected", p.success_colors())
    } else {
        ("Ready", p.success_colors())
    };

    let mut status_header = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Mouse and keyboard")
                .font(p.card_title())
                .role("heading")
                .level(2)
                .color(p.text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            status_pill(status_label, status_colors, p)
                .role("status")
                .label(format!("Mouse and keyboard status: {status_label}")),
        );
    if connected {
        status_header = status_header.child(neutral_badge("Mutual TLS QUIC", p));
    }
    if let Some(draining) = local_draining_controls(state, p) {
        status_header = status_header.child(draining);
    }

    let active_summary = state.devices.active_session.as_ref().map_or_else(
        || "Choose Share Mouse on a computer to start.".to_owned(),
        |sess| {
            format!(
                "{} ({}) · {:?} edge · {}",
                sess.peer_label,
                sess.role,
                sess.edge,
                sess.peer_addr.as_deref().unwrap_or("negotiating...")
            )
        },
    );

    let mut status_card = card(p)
        .key("devices-status")
        .child(status_header)
        .child(
            text("Move your pointer across the selected screen edge to use your mouse and keyboard on the other computer.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(kv_row("This computer", &state.devices.local_host_name, p))
        .child(kv_row("Sharing with", &active_summary, p))
        .child(kv_row(
            "Shortcuts",
            "Ctrl+Opt+Shift+S to switch · Ctrl+Opt+Shift+Esc to return",
            p,
        ));

    if !state.capabilities.plugged_in {
        status_card = status_card.child(
            text("Mouse and keyboard sharing requires macOS or Linux with Wayland.")
                .font(p.k.ty.ui)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    } else {
        if let Some(ref err) = state.devices.local_agent_error
            && !state.devices.local_agent_running
        {
            status_card = status_card.child(
                text(format!("Local agent offline: {err}"))
                    .font(p.k.ty.small)
                    .color(p.warning_colors().fg)
                    .wrap()
                    .w_full(),
            );
        }
        if missing_ax {
            let warn = p.warning_colors();
            let ax_title = state
                .devices
                .permissions
                .display_title(PermissionKind::Accessibility);
            status_card = status_card.child(
                row()
                    .key("devices-accessibility-banner")
                    .w_full()
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .padding(METRICS.gap_sm)
                    .radius(p.k.radius.sm)
                    .fill(warn.bg)
                    .border(1.0, p.border())
                    .child(
                        text(format!(
                            "{ax_title} permission is required for {} before enabling mouse & keyboard sharing.",
                            state.devices.permissions.responsible_app
                        ))
                        .font(p.k.ty.small)
                        .color(warn.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(WRAP_TEXT_MIN_W),
                    )
                    .child(
                        Button::new("Grant & Open Settings")
                            .variant(ButtonVariant::Contrast)
                            .on_press(|s: &mut AppState| {
                                dispatch_permission(s, PermissionKind::Accessibility);
                            })
                            .build(p.k)
                            .key("devices-grant-accessibility")
                            .label("Grant Accessibility permission and open settings"),
                    ),
            );
        }

        let toggle_label = if remote_focus {
            "Control This Computer"
        } else {
            "Control Other Computer"
        };
        let next_remote = !remote_focus;
        let mut action_row = row()
            .w_full()
            .gap(METRICS.gap_sm)
            .items_center()
            .flex_wrap()
            .child(
                Button::new(toggle_label)
                    .variant(if remote_focus {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Neutral
                    })
                    .disabled(!state.devices.can_control_focus())
                    .on_press(move |s: &mut AppState| {
                        if let Some(worker) = &s.backend {
                            worker.send(BackendCommand::DeviceFocus {
                                remote: next_remote,
                            });
                        } else if s.devices.scene_preview {
                            s.devices.apply_preview_focus(next_remote);
                            s.set_toast(if next_remote {
                                "Switching to the other computer"
                            } else {
                                "Returning to this computer"
                            });
                        }
                    })
                    .build(p.k)
                    .key("devices-toggle-focus")
                    .label(toggle_label),
            )
            .child(
                Button::new("Refresh Devices")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| {
                        if let Some(worker) = &s.backend {
                            worker.send(BackendCommand::RefreshDeviceSeats);
                            s.set_toast("Refreshing devices…");
                        }
                    })
                    .build(p.k)
                    .key("devices-refresh-peers")
                    .label("Refresh devices"),
            );
        if state.devices.active_session.is_some() {
            action_row = action_row.child(
                Button::new("Stop Sharing")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| {
                        if let Some(worker) = &s.backend {
                            s.devices.sharing_busy = true;
                            worker.send(BackendCommand::DeviceStop {
                                peer: None,
                                session_id: None,
                            });
                        } else if s.devices.scene_preview {
                            s.devices.active_session = None;
                        }
                    })
                    .build(p.k)
                    .key("devices-stop-active")
                    .label("Stop active mouse sharing session"),
            );
        }
        status_card = status_card.child(action_row);
    }

    let mut peers_card = card(p).key("devices-federated-peers").child(
        row()
            .w_full()
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        text("Other computers")
                            .font(p.card_title()).role("heading").level(2)
                            .color(p.text())
                            .wrap()
                            .min_w(0.0),
                    )
                    .child(neutral_badge(
                        &state.devices.federated_peers.len().to_string(),
                        p,
                    )),
            )
            .children({
                #[cfg(all(target_os = "linux", feature = "plugged-in-live"))]
                {
                    Some(
                        Button::new("Share sound")
                            .variant(ButtonVariant::Neutral)
                            .on_press(|s: &mut AppState| {
                                // The installed seat client owns the one-use consent
                                // window, even if this app closes during a share.
                                let Some(home) = std::env::var_os("HOME") else {
                                    s.set_toast("Home directory unavailable");
                                    return;
                                };
                                let exe = std::path::PathBuf::from(home)
                                    .join(".local/bin/plugged-in-desktop");
                                if !exe.is_absolute() || !exe.is_file() {
                                    s.set_toast(
                                        "Install Plugged-In Desktop to share computer sound",
                                    );
                                    return;
                                }
                                #[expect(
                                    clippy::disallowed_methods,
                                    reason = "standalone desktop helper window lives independently of Somewhere"
                                )]
                                let spawned =
                                    std::process::Command::new(exe).arg("--share-sound").spawn();
                                match spawned {
                                    Ok(mut child) => {
                                        #[expect(
                                            clippy::disallowed_methods,
                                            reason = "reap independent helper window child process"
                                        )]
                                        let _reaper = std::thread::Builder::new()
                                            .name("somewhere-share-sound-reaper".into())
                                            .spawn(move || {
                                                drop(child.wait());
                                            });
                                    }
                                    Err(_) => {
                                        s.set_toast("Could not open the Plugged-In sound window")
                                    }
                                }
                            })
                            .build(p.k)
                            .key("devices-share-sound"),
                    )
                }
                #[cfg(not(all(target_os = "linux", feature = "plugged-in-live")))]
                {
                    None::<El>
                }
            })
            ,
    );
    if state.devices.federated_peers.is_empty() {
        peers_card = peers_card.child(
            text("Connected computers with device sharing enabled will appear here.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        peers_card = peers_card.child(
            row()
                .w_full()
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_md)
                .child(source_mode_selector(state, p))
                .child(screen_mode_request_toggle(state, p)),
        );
        for peer in &state.devices.federated_peers {
            peers_card = peers_card.child(peer_row(state, peer, p));
        }
    }

    let has_samples = connected || snap.events_forwarded > 0 || snap.wakeup_send_p50_us > 0;
    let fmt_us = |v: u32| {
        if has_samples {
            format!("{v} µs")
        } else {
            "—".to_owned()
        }
    };
    let metrics_row = row()
        .w_full()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(metric_tile(
            "Wakeup + Send",
            fmt_us(snap.wakeup_send_p50_us),
            &format!("P99 {}", fmt_us(snap.wakeup_send_p99_us)),
            p,
        ))
        .child(metric_tile(
            "Return to Local",
            fmt_us(snap.return_dead_p50_us),
            "Automatic key release on return",
            p,
        ))
        .child(metric_tile(
            "Input Events",
            if has_samples {
                format!("{}", snap.events_forwarded)
            } else {
                "—".to_owned()
            },
            &format!(
                "Injected {} · Clipboard {}",
                snap.events_injected, snap.clipboard_offers
            ),
            p,
        ));

    let metrics_card = card(p)
        .key("devices-metrics")
        .child(
            text("Sharing performance")
                .font(p.card_title())
                .role("heading")
                .level(2)
                .color(p.text()),
        )
        .child(metrics_row);

    let mut log_card = card(p).key("devices-log").child(
        text("Recent activity")
            .font(p.card_title())
            .role("heading")
            .level(2)
            .color(p.text()),
    );
    if state.devices.log_tail.is_empty() {
        log_card = log_card.child(
            text("No agent log lines recorded yet.")
                .font(p.k.ty.mono)
                .color(p.muted()),
        );
    } else {
        for line in state.devices.log_tail.iter().rev().take(8) {
            log_card = log_card.child(
                text(line.clone())
                    .font(p.k.ty.mono)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
    }

    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);
    if let Some(banner) = host_screen_banner(state, p) {
        root = root.child(banner);
    }
    if let Some(viewer) = screen_viewer_card(state, cx, p) {
        root = root.child(viewer);
    } else if let Some(terminal) = terminal_reconnect_card(state, p) {
        // A successful cleanup can replace the error toast. Keep the failed
        // attempt and one-click Reconnect visible until dismissed or restarted.
        root = root.child(terminal);
    } else if let Some(last) = last_attempt_card(state, p) {
        // Keep intentional Stop / cancel cleanup outcome copyable until dismissed or replaced.
        root = root.child(last);
    }
    // Put the actual screen actions above the setup and diagnostics for a
    // paired machine. Keep setup first when there is no peer yet.
    let mut peers = state.capabilities.plugged_in.then_some(peers_card);
    if !state.devices.federated_peers.is_empty()
        && let Some(card) = peers.take()
    {
        root = root.child(card);
    }
    if state.network_setup.checked || state.network_setup.expanded {
        root = root.child(super::network_setup::panel(state, p));
    }
    root = root.child(status_card);
    if state.capabilities.plugged_in {
        root = root.child(custody_card(state, p));
        if let Some(card) = peers {
            root = root.child(card);
        }
        root = root.child(permissions_card(state, p));
    }
    root.child(metrics_card).child(log_card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn screen_and_mouse_actions_align_at_minimum_and_default_widths() {
        for width in [860.0, METRICS.window_w] {
            let mut state = AppState::scene_devices();
            state.devices.active_session = None;
            let peer = &mut state.devices.federated_peers[0];
            peer.display_name = "long-device-name".repeat(8);
            let id = peer.daemon.clone();
            let mut rt = Runtime::new(state, crate::ui::view, (width, 800.0), Env::new(true, 2.0));
            rt.frame(0.0);
            let [view, sidecar, share] = ["view-screen", "sidecar", "share"].map(|action| {
                rt.presented(&format!("devices-peer-{action}-{id}"))
                    .expect("action")
                    .0
            });
            for rect in [sidecar, share] {
                assert!(
                    (rect[1] - view[1]).abs() < 0.5 && (rect[2] - view[2]).abs() < 0.5,
                    "width {width}: {view:?}, {sidecar:?}, {share:?}"
                );
            }
            assert!(
                view[0] + view[2] <= sidecar[0]
                    && sidecar[0] + sidecar[2] <= share[0]
                    && share[0] + share[2] <= width
            );
        }
    }
}

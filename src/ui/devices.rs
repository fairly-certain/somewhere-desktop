//! Federated Plugged-In Devices pane (1-click Tailscale-signaled KVM sharing,
//! single-owner `Plugged-In Agent` seat status & permissions, latency telemetry,
//! and bounded engine log tail).

use plugged_in_protocol::{Edge, PermissionKind};
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::{FederatedDevicePeer, edge_wire_name};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_custody::custody_card;
use crate::ui::devices_diagnostics::{
    draining_badge, local_draining_controls, peer_remediation_section, peer_route_badge,
};
use crate::ui::devices_permissions::{dispatch_permission, permissions_card};
use crate::ui::devices_screen::{host_screen_banner, peer_screen_actions, screen_viewer_card};
use crate::ui::devices_screen_input::screen_mode_request_toggle;
use crate::ui::shared::{card, kv_row, neutral_badge, status_pill};

fn metric_tile(label: &str, value: String, detail: &str, p: Paint) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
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

    let mut edge_row = row().gap(METRICS.gap_xs).items_center();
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
        let peer_ready = peer.reachable && peer.readiness == "ready";
        let can_share = !state.devices.sharing_busy
            && ((state.devices.local_agent_running && peer_ready) || state.devices.scene_preview);
        Button::new(btn_text.clone())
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

    let subtitle = if let Some(ref err) = peer.error {
        format!("{} · {} · {err}", peer.os, peer.form_factor)
    } else if let Some(running_edge) = active_edge {
        if running_edge == selected_edge {
            format!(
                "{} · {} · active on {running_edge:?} edge",
                peer.os, peer.form_factor
            )
        } else {
            format!(
                "{} · {} · active on {running_edge:?} edge (next share: {selected_edge:?})",
                peer.os, peer.form_factor
            )
        }
    } else {
        format!(
            "{} · {} · cross {selected_edge:?} edge to enter {}",
            peer.os, peer.form_factor, peer.display_name
        )
    };

    let mut title_row = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text(&peer.display_name)
                .font(p.card_title())
                .color(p.text())
                .grow(1.0),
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
    peer_col.child(
        row()
            .w_full()
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(peer_screen_actions(state, peer, p))
            .child(action_btn)
            .child(edge_row),
    )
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
        ("Remote Focus", p.info_colors())
    } else if connected {
        ("Peer Linked", p.success_colors())
    } else {
        ("Ready", p.success_colors())
    };

    let mut status_header = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text("Plugged-In Device Fabric")
                .font(p.card_title())
                .color(p.text())
                .grow(1.0),
        )
        .child(
            status_pill(status_label, status_colors, p)
                .role("status")
                .label(format!("Device fabric status: {status_label}")),
        );
    if connected {
        status_header = status_header.child(neutral_badge("Mutual TLS QUIC", p));
    }
    if let Some(draining) = local_draining_controls(state, p) {
        status_header = status_header.child(draining);
    }

    let active_summary = state.devices.active_session.as_ref().map_or_else(
        || "No active session — click Share Mouse on any peer below.".to_owned(),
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
            text("1-click mouse & keyboard sharing coordinated over Somewhere Tailscale federation via your single-owner Plugged-In Agent. Hotkeys: Ctrl+Opt+Shift+S (remote) · Ctrl+Opt+Shift+Esc (local).")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(kv_row("Local seat", &state.devices.local_host_name, p))
        .child(kv_row("Active link", &active_summary, p));

    if !state.capabilities.plugged_in {
        status_card = status_card.child(
            text("Native KVM capture and injection target macOS and Linux Wayland; Windows support is tracked for Phase 5.")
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
                        .grow(1.0),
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
            "Return Focus to Local"
        } else {
            "Route Focus to Peer"
        };
        let next_remote = !remote_focus;
        let mut action_row = row()
            .w_full()
            .gap(METRICS.gap_sm)
            .items_center()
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
                                "Focus route requested for remote peer"
                            } else {
                                "Focus return requested for local seat"
                            });
                        }
                    })
                    .build(p.k)
                    .key("devices-toggle-focus")
                    .label(toggle_label),
            )
            .child(
                Button::new("Refresh Peers")
                    .variant(ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| {
                        if let Some(worker) = &s.backend {
                            worker.send(BackendCommand::RefreshDeviceSeats);
                            s.set_toast("Refreshing federated device peers...");
                        }
                    })
                    .build(p.k)
                    .key("devices-refresh-peers")
                    .label("Refresh federated device peers"),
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
                text("Federated Devices (Tailscale)")
                    .font(p.card_title())
                    .color(p.text())
                    .grow(1.0),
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
                                match std::process::Command::new(exe).arg("--share-sound").spawn() {
                                    Ok(mut child) => {
                                        std::thread::spawn(move || {
                                            let _ = child.wait();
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
            .child(screen_mode_request_toggle(state, p))
            .child(neutral_badge(
                &format!("{} peer(s)", state.devices.federated_peers.len()),
                p,
            )),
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

    let mut log_card = card(p).child(text("Agent Log Tail").font(p.card_title()).color(p.text()));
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
    } else if let Some(error) = &state.devices.screen_viewer.error {
        // A successful cleanup can replace the error toast. Keep the failed
        // attempt visible until the user dismisses it or starts a new one.
        let previous = error.clone();
        root = root.child(
            card(p).key("devices-screen-last-error").child(
                row()
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        text(error.clone())
                            .role("alert")
                            .label(format!("Screen sharing stopped. {error}"))
                            .font(p.k.ty.small)
                            .color(p.warning_colors().fg)
                            .min_w(0.0)
                            .grow(1.0)
                            .wrap(),
                    )
                    .child(
                        Button::new("Dismiss")
                            .variant(ButtonVariant::Neutral)
                            .on_press(move |s: &mut AppState| {
                                let viewer = &mut s.devices.screen_viewer;
                                if !viewer.active
                                    && !viewer.connecting
                                    && viewer.error.as_ref() == Some(&previous)
                                {
                                    viewer.error = None;
                                }
                            })
                            .build(p.k)
                            .key("devices-screen-dismiss-error")
                            .label("Dismiss screen sharing error"),
                    ),
            ),
        );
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
    root.child(metrics_row).child(log_card)
}

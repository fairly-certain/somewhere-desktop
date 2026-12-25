//! Federated Plugged-In Devices pane (1-click Tailscale-signaled KVM sharing,
//! single-owner `Plugged-In Agent` seat status & permissions, latency telemetry,
//! and bounded engine log tail).

use plugged_in_protocol::PermissionKind;
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
mod peer;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_custody::{custody_card, source_mode_selector};
use crate::ui::devices_diagnostics::local_draining_controls;
use crate::ui::devices_permissions::{dispatch_permission, permissions_card};
use crate::ui::devices_screen::{
    host_screen_banner, last_attempt_card, screen_viewer_card, terminal_reconnect_card,
};
use crate::ui::devices_screen_input::screen_mode_request_toggle;
use crate::ui::shared::{card, kv_row, neutral_badge, status_pill};
use peer::peer_row;
pub(crate) use peer::{can_start_local_agent, dispatch_start_local_agent};

/// Smallest width of a latency tile before the row wraps it onto its own line.
const METRIC_TILE_MIN_W: f32 = 160.0;
/// Text column floor before an inline button wraps below it.
const WRAP_TEXT_MIN_W: f32 = 220.0;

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
            if cfg!(target_os = "macos") {
                "Ctrl+Opt+Shift+S to switch · Ctrl+Opt+Shift+Esc to return"
            } else {
                "Ctrl+Alt+Shift+S to switch · Ctrl+Alt+Shift+Esc to return"
            },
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
        if peer::can_start_local_agent(state) {
            let label = if state.devices.local_agent_starting {
                "Starting Plugged-In Agent…"
            } else {
                "Start Plugged-In Agent"
            };
            action_row = action_row.child(
                Button::new(label)
                    .variant(ButtonVariant::Contrast)
                    .disabled(state.devices.local_agent_starting)
                    .on_press(peer::dispatch_start_local_agent)
                    .build(p.k)
                    .key("devices-start-local-agent")
                    .label("Start Plugged-In Agent on this computer"),
            );
        }
        let peer_shows_stop = state.devices.active_session.as_ref().is_some_and(|sess| {
            state
                .devices
                .federated_peers
                .iter()
                .any(|p| sess.peer_daemon_id.as_deref() == Some(p.daemon.as_str()))
        });
        if state.devices.active_session.is_some() && !peer_shows_stop {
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
    root = root.child(super::devices_io_routing::view(state, p));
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

    #[test]
    fn stopped_local_agent_offers_start_button_while_rejected_daemon_does_not() {
        let mut state = AppState::scene_devices();
        state.devices.scene_preview = false;
        state.devices.active_session = None;
        state.devices.local_agent_running = false;
        state.devices.local_agent_error = Some("socket not found".into());
        let peer_id = state.devices.federated_peers[0].daemon.clone();

        let mut rt = Runtime::new(state, crate::ui::view, (1100.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(
            rt.presented(&format!("devices-peer-start-agent-{peer_id}"))
                .is_some(),
            "peer row should render Start Plugged-In Agent button when agent is stopped"
        );
        assert!(
            rt.presented("devices-start-local-agent").is_some(),
            "status card should render Start Plugged-In Agent button when agent is stopped"
        );
        assert!(
            rt.presented("devices-perms-start-agent").is_some(),
            "permissions card should render Start Plugged-In Agent button when agent is stopped"
        );

        let mut rejected = AppState::scene_devices();
        rejected.devices.scene_preview = false;
        rejected.devices.active_session = None;
        rejected.devices.local_agent_running = false;
        rejected.devices.local_agent_error =
            Some("plugged-in-agent closed connection without replying".into());
        let mut rt_rej = Runtime::new(
            rejected,
            crate::ui::view,
            (1100.0, 900.0),
            Env::new(true, 2.0),
        );
        rt_rej.frame(0.0);
        assert!(
            rt_rej
                .presented(&format!("devices-peer-start-agent-{peer_id}"))
                .is_none(),
            "rejected daemon must not show Start Plugged-In Agent button"
        );
        assert!(rt_rej.presented("devices-start-local-agent").is_none());
    }
}

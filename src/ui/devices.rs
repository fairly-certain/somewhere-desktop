//! Embedded `plugged-in-core` Devices pane (KVM link state, focus control, latency metrics,
//! and bounded engine log tail).

use plugged_in_core::FocusOwner;
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, copy_button, kv_row, neutral_badge, status_pill};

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

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let snap = &state.devices.snapshot;
    let connected = state.devices.is_connected();
    let remote_focus = state.devices.is_remote_focus();

    let (status_label, status_colors) = if !state.capabilities.plugged_in {
        ("Unsupported OS", p.warning_colors())
    } else if connected && remote_focus {
        ("Remote Focus", p.info_colors())
    } else if connected {
        ("Peer Linked", p.success_colors())
    } else if snap.running {
        ("Listening", p.warning_colors())
    } else {
        ("Standby", p.warning_colors())
    };

    let focus_label = match snap.focus {
        FocusOwner::Local => "Local seat",
        FocusOwner::Remote { .. } => "Remote peer",
    };

    let mut status_header = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text("Embedded Plugged-In Fabric")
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
        status_header = status_header.child(neutral_badge("Zero-Alloc 32B", p));
    }

    let peer_str = snap
        .peer_addr
        .map_or_else(|| "No active peer".to_owned(), |a| a.to_string());
    let local_str = snap
        .local_addr
        .map_or_else(|| "Not bound".to_owned(), |a| a.to_string());

    let mut actions = row().w_full().gap(METRICS.gap_sm).items_center();

    if state.capabilities.plugged_in {
        let can_control = state.devices.can_control_focus();
        let toggle_label = if remote_focus {
            "Return Focus to Local"
        } else {
            "Route Focus to Peer"
        };
        let target_focus = if remote_focus {
            FocusOwner::Local
        } else {
            FocusOwner::Remote {
                edge_normalized: 0.5,
            }
        };
        actions = actions.child(
            Button::new(toggle_label)
                .variant(if remote_focus {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .disabled(!can_control)
                .on_press(move |s: &mut AppState| {
                    if s.devices.request_focus(target_focus) {
                        s.set_toast(match target_focus {
                            FocusOwner::Local => "Focus return requested for local seat",
                            FocusOwner::Remote { .. } => "Focus route requested for remote peer",
                        });
                    }
                })
                .build(p.k)
                .key("devices-toggle-focus")
                .label(toggle_label),
        );

        if let Some(peer_addr) = snap.peer_addr {
            actions = actions.child(
                copy_button(state, "devices-copy-peer", peer_addr.to_string(), p)
                    .label("Copy peer endpoint"),
            );
        }
    }

    let engine_subtitle = if state.devices.link.is_some() || state.devices.scene_preview {
        "Shared plugged-in-core engine publishing coalesced ArcSwap snapshots off the UI thread."
    } else if cfg!(feature = "plugged-in-live") {
        "Set SOMEWHERE_PLUGGED_IN_BIND (e.g. 0.0.0.0:24910) to start the embedded KVM receiver."
    } else {
        "Embedded KVM snapshots ready; build with the plugged-in-live feature to connect a live peer."
    };

    let mut status_card = card(p)
        .key("devices-status")
        .child(status_header)
        .child(
            text(engine_subtitle)
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(kv_row("Focus owner", focus_label, p))
        .child(kv_row("Local QUIC", &local_str, p))
        .child(kv_row("Peer endpoint", &peer_str, p));

    if !state.capabilities.plugged_in {
        status_card = status_card.child(
            text("Native KVM capture and injection currently target macOS and Linux Wayland; Windows support is tracked for Phase 5.")
                .font(p.k.ty.ui)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    } else {
        status_card = status_card.child(actions);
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
            &format!("Actor P50 {}", fmt_us(snap.return_actor_p50_us)),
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
        ))
        .child(metric_tile(
            "Safety & Epoch",
            if has_samples {
                format!(
                    "{} held",
                    snap.remote_telemetry.map_or(0, |rt| rt.held_keys)
                )
            } else {
                "—".to_owned()
            },
            &format!(
                "Stale {} · Spikes suppressed {}",
                snap.remote_telemetry.map_or(0, |rt| rt.stale_epoch_dropped),
                snap.warp_spikes_suppressed
            ),
            p,
        ));

    let mut telemetry_card = card(p).child(
        row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(rune::icon(&icons::DEVICES, 15.0).color(p.accent()))
            .child(
                text("Closed-Loop Receiver Oracle")
                    .font(p.card_title())
                    .color(p.text()),
            ),
    );
    if let Some(rt) = snap.remote_telemetry {
        telemetry_card = telemetry_card
            .child(kv_row(
                "Active epoch",
                &format!("epoch #{}", rt.active_epoch),
                p,
            ))
            .child(kv_row(
                "Remote cursor",
                &format!(
                    "({:.0}, {:.0}) norm ({:.3}, {:.3})",
                    rt.cursor_x, rt.cursor_y, rt.cursor_norm_x, rt.cursor_norm_y
                ),
                p,
            ))
            .child(kv_row(
                "Remote inject",
                &format!("P50 {} µs · P99 {} µs", rt.inject_p50_us, rt.inject_p99_us),
                p,
            ))
            .child(kv_row(
                "Crossings",
                &format!(
                    "{} out / {} back (remote returns {})",
                    snap.edge_crossings, snap.return_crossings, rt.edge_returns
                ),
                p,
            ));
    } else {
        telemetry_card = telemetry_card.child(
            text("Waiting for receiver telemetry report over +10 ControlChannel.")
                .font(p.k.ty.ui)
                .color(p.muted()),
        );
    }

    let mut log_card = card(p).child(text("Engine Log Tail").font(p.card_title()).color(p.text()));
    if state.devices.log_tail.is_empty() {
        log_card = log_card.child(
            text("No engine log lines recorded yet.")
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

    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(status_card)
        .child(metrics_row)
        .child(telemetry_card)
        .child(log_card)
}

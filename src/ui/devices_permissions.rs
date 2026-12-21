//! System permission rows & onboarding card for the Devices pane.

use plugged_in_protocol::{PermissionEntry, PermissionKind, PermissionStatus};
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::permission_wire_name;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, neutral_badge, status_pill};

/// Text column floor before a row's Grant button wraps below its description.
const DETAIL_MIN_W: f32 = 220.0;

pub(crate) fn dispatch_permission(s: &mut AppState, kind: PermissionKind) {
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DevicePermission {
            kind: permission_wire_name(kind).to_owned(),
        });
        s.set_toast("Opening system privacy settings for Plugged-In Agent...");
    } else if s.devices.scene_preview {
        s.devices.apply_preview_permission_grant(kind);
        s.set_toast("Permission granted (preview)");
    }
}

fn permission_row(entry: &PermissionEntry, agent_unprobed: bool, p: Paint) -> El {
    let kind = entry.kind;
    let (pill_label, pill_colors) = if agent_unprobed {
        ("Agent Offline", p.warning_colors())
    } else {
        match entry.status {
            PermissionStatus::Granted => ("Granted", p.success_colors()),
            PermissionStatus::Missing => ("Action Needed", p.warning_colors()),
            PermissionStatus::NotApplicable => ("N/A", p.info_colors()),
        }
    };

    let mut header = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(text(entry.title()).font(p.k.ty.ui).color(p.text()))
        .child(
            status_pill(pill_label, pill_colors, p)
                .role("status")
                .label(format!("{} status: {pill_label}", entry.title())),
        );
    if entry.requires_relaunch && entry.status.is_missing() {
        header = header.child(neutral_badge("Relaunch after grant", p));
    }

    let mut row_el = row()
        .key(format!("devices-perm-row-{}", kind.key()))
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .padding(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(
            col()
                .grow(1.0)
                .min_w(DETAIL_MIN_W)
                .gap(METRICS.gap_xs)
                .child(header)
                .child(
                    text(&entry.detail)
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        );

    if entry.status.is_missing() {
        let btn_label = if entry.auto_registers_in_settings {
            "Grant & Open Settings"
        } else {
            "Open Settings"
        };
        row_el = row_el.child(
            Button::new(btn_label)
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut AppState| dispatch_permission(s, kind))
                .build(p.k)
                .key(format!("devices-perm-grant-{}", kind.key()))
                .label(format!("{btn_label} for {}", entry.title())),
        );
    }

    row_el
}

pub(crate) fn permissions_card(state: &AppState, p: Paint) -> El {
    let report = &state.devices.permissions;
    let agent_unprobed = !state.devices.local_agent_running
        && !state.devices.scene_preview
        && report.os_label == "Unknown OS";
    let subtitle = if agent_unprobed {
        match state.devices.local_agent_error.as_deref() {
            Some(err) => format!(
                "Cannot read macOS/Linux permissions while Plugged-In Agent is unreachable ({err})."
            ),
            None => "Waiting for local Plugged-In Agent to report permission statuses...".into(),
        }
    } else {
        format!(
            "{} · Permissions belong to the single-owner Plugged-In Agent so sharing works even with app windows closed.",
            report.os_label
        )
    };
    let mut card_el = card(p)
        .key("devices-permissions-card")
        .child(
            row()
                .w_full()
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text("System Permissions")
                        .font(p.card_title())
                        .color(p.text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(neutral_badge(&report.responsible_app, p)),
        )
        .child(
            text(subtitle)
                .font(p.k.ty.small)
                .color(if agent_unprobed {
                    p.warning_colors().fg
                } else {
                    p.muted()
                })
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(METRICS.gap_sm)
                .items_center()
                .flex_wrap()
                .child(
                    Button::new("Refresh")
                        .variant(ButtonVariant::Neutral)
                        .on_press(|s: &mut AppState| {
                            if let Some(worker) = &s.backend {
                                worker.send(BackendCommand::RefreshDeviceSeats);
                                s.set_toast("Refreshing local agent & federated peers...");
                            }
                        })
                        .build(p.k)
                        .key("devices-perms-refresh")
                        .label("Refresh permission statuses"),
                )
                .children(crate::ui::devices::can_start_local_agent(state).then(|| {
                    let label = if state.devices.local_agent_starting {
                        "Starting Plugged-In Agent…"
                    } else {
                        "Start Plugged-In Agent"
                    };
                    Button::new(label)
                        .variant(ButtonVariant::Contrast)
                        .disabled(state.devices.local_agent_starting)
                        .on_press(crate::ui::devices::dispatch_start_local_agent)
                        .build(p.k)
                        .key("devices-perms-start-agent")
                        .label("Start Plugged-In Agent on this computer")
                }))
                .children(
                    (state.capabilities.os == crate::platform::HostOs::MacOs).then(|| {
                        Button::new("Reveal Agent in Finder")
                            .variant(ButtonVariant::Neutral)
                            .on_press(|s: &mut AppState| {
                                if let Some(worker) = &s.backend {
                                    worker.send(BackendCommand::DevicePermission {
                                        kind: "reveal".into(),
                                    });
                                }
                            })
                            .build(p.k)
                            .key("devices-perms-reveal")
                            .label("Reveal Plugged-In Agent in Finder")
                    }),
                ),
        );

    for entry in &report.entries {
        card_el = card_el.child(permission_row(entry, agent_unprobed, p));
    }
    card_el
}

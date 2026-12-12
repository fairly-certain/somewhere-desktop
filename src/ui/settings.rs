//! Settings pane: appearance, Desktop auto-approval, compute providers, daemon diagnostics, and platform parity.

use rune::{ColorScheme, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl};

use crate::format::{format_count, format_status_pill};
use crate::model::DaemonStatus;
use crate::platform::DIFFERENCES;
use crate::prefs::AutoApproveMode;
use crate::state::{AppState, ConfirmAction, SettingsPane};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::onboarding;
use crate::ui::shared::{card, kv_row, neutral_badge, readiness_card, status_pill};

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let selected_theme = match state.appearance {
        ColorScheme::System => 0,
        ColorScheme::Light => 1,
        ColorScheme::Dark => 2,
    };

    let appearance = card(p)
        .child(text("Appearance").font(p.card_title()).color(p.text()))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_md)
                .child(
                    text("Choose light, dark, or match your operating system automatically.")
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    SegmentedControl::new(&["System", "Light", "Dark"], Some(selected_theme))
                        .label("Appearance")
                        .on_pick(|s: &mut AppState, idx: usize, tx: &mut Tx| {
                            let scheme = match idx {
                                1 => ColorScheme::Light,
                                2 => ColorScheme::Dark,
                                _ => ColorScheme::System,
                            };
                            s.set_appearance(scheme);
                            tx.set_color_scheme(scheme);
                        })
                        .build(p.k)
                        .key("settings-appearance"),
                ),
        );

    let auto_badge = match state.auto_approve {
        AutoApproveMode::Off => neutral_badge("Off", p),
        AutoApproveMode::Triggered => status_pill("My actions", p.success_colors(), p),
        AutoApproveMode::Safe => status_pill("Safe actions", p.info_colors(), p),
        AutoApproveMode::All => status_pill("All non-MFA", p.warning_colors(), p),
    };

    let auto_approval = card(p)
        .key("settings-auto-approval-card")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Desktop auto-approval")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(auto_badge),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            SegmentedControl::new(
                &["Off", "My actions", "Safe actions", "All non-MFA"],
                Some(state.auto_approve.index()),
            )
            .label("Desktop auto-approval")
            .width(None)
            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                let mode = AutoApproveMode::from_index(idx);
                if mode == AutoApproveMode::All && s.auto_approve != AutoApproveMode::All {
                    s.confirm_action = Some(ConfirmAction::EnableAllAutoApprove);
                } else {
                    s.set_auto_approve(mode);
                    s.set_toast(format!(
                        "Desktop auto-approval set to {} (future prompts)",
                        mode.badge_label()
                    ));
                }
            })
            .build(p.k)
            .key("settings-auto-approve")
            .w_full(),
        )
        .child(
            text(state.auto_approve.description())
                .font(p.k.ty.ui)
                .color(p.text())
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("When auto-approving, send 'always' so swd remembers the rule permanently across Desktop and CLI.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new(if state.auto_approve_save_always {
                        "Reply: Always save"
                    } else {
                        "Reply: Approve once"
                    })
                    .variant(if state.auto_approve_save_always {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(state.auto_approve == AutoApproveMode::Off)
                    .on_press(|s: &mut AppState| {
                        let next = !s.auto_approve_save_always;
                        s.set_auto_approve_save_always(next);
                        s.set_toast(if next {
                            "Auto-approval will save rules permanently in swd"
                        } else {
                            "Auto-approval will approve once per operation"
                        });
                    })
                    .build(p.k)
                    .key("settings-auto-approve-save-always"),
                ),
        );

    let providers_card = if state.providers.is_empty() && live && !state.initial_load_pending {
        onboarding::zero_provider_bootstrap_card(state, "settings", p)
    } else {
        let mut pc = card(p)
            .child(
                text("Compute providers")
                    .font(p.card_title())
                    .color(p.text()),
            )
            .child(Divider::horizontal().build(p.k));

        if state.providers.is_empty() {
            pc = pc.child(
                text("No compute providers reported yet.")
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        } else {
            let self_id = state.self_daemon_id();
            for prov in &state.providers {
                let reachable = state.is_peer_reachable(&prov.owner, prov.reachable);
                let is_local = prov.is_local_owner(self_id);
                let health_pill = if !reachable {
                    status_pill("Unreachable", p.danger_colors(), p)
                } else if prov.is_healthy() {
                    status_pill("OK", p.success_colors(), p)
                } else {
                    status_pill(&format_status_pill(&prov.health), p.warning_colors(), p)
                };
                let mut title_row = row()
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_xs)
                    .child(text(&prov.instance).font(p.k.ty.mono).color(p.text()));
                if !is_local {
                    title_row =
                        title_row.child(neutral_badge(&state.peer_display_name(&prov.owner), p));
                }
                if let Some(loc) = &prov.locality {
                    title_row = title_row.child(neutral_badge(loc, p));
                }
                pc = pc.child(
                    row()
                        .key(format!("settings-provider-row-{}", prov.key))
                        .w_full()
                        .min_w(0.0)
                        .min_h(METRICS.row_h)
                        .items_center()
                        .gap(METRICS.gap_sm)
                        .child(
                            col().grow(1.0).min_w(0.0).gap(2.0).child(title_row).child(
                                text(format!(
                                    "{} · {} · {}",
                                    prov.kind,
                                    prov.memory_label,
                                    format_count(prov.resources, "resource", "resources")
                                ))
                                .font(p.k.ty.small)
                                .color(p.muted()),
                            ),
                        )
                        .child(neutral_badge(&prov.cost_label, p))
                        .child(health_pill),
                );
            }
        }
        pc
    };

    let pill_colors = match state.daemon_status {
        DaemonStatus::Connected => p.success_colors(),
        DaemonStatus::Reconnecting => p.warning_colors(),
        DaemonStatus::Offline => p.danger_colors(),
    };
    let build_str = state
        .daemon_info
        .as_ref()
        .map_or("Connecting…", |d| d.build.as_str());
    let contract_str = state
        .daemon_info
        .as_ref()
        .map_or_else(|| "Pending".into(), |d| d.contract_label());
    let daemon_id = state.daemon_info.as_ref().map_or("-", |d| d.id.as_str());
    let diag_text = state.diagnostics_bundle();
    let diag_copied = state.is_copied("settings-copy-diagnostics");

    let diagnostics_card = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Daemon & diagnostics")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(status_pill(
                    state.daemon_status.short_label(),
                    pill_colors,
                    p,
                )),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Start / Repair daemon")
                        .variant(if live {
                            ButtonVariant::Outline
                        } else {
                            ButtonVariant::Contrast
                        })
                        .icon(&icons::PLAY)
                        .disabled(state.refreshing)
                        .on_press(|s: &mut AppState| s.repair_daemon())
                        .build(p.k)
                        .key("settings-daemon-repair"),
                )
                .child(
                    Button::new(if diag_copied {
                        "Copied"
                    } else {
                        "Copy diagnostics"
                    })
                    .variant(ButtonVariant::Neutral)
                    .icon(if diag_copied {
                        &icons::CHECK
                    } else {
                        &icons::COPY
                    })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        tx.copy(diag_text.clone());
                        s.mark_copied("settings-copy-diagnostics");
                    })
                    .build(p.k)
                    .key("settings-copy-diagnostics"),
                )
                .child(
                    Button::new(if state.refreshing {
                        "Refreshing…"
                    } else {
                        "Refresh"
                    })
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::REFRESH)
                    .disabled(state.refreshing)
                    .on_press(|s: &mut AppState| s.refresh_all())
                    .build(p.k)
                    .key("settings-daemon-refresh"),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(kv_row("Status", state.daemon_status.label(), p))
        .child(kv_row("Daemon ID", daemon_id, p))
        .child(kv_row("Build", build_str, p))
        .child(kv_row("Contract", &contract_str, p))
        .child(kv_row("Socket endpoint", &state.socket_path, p));

    let daemon_ready = readiness_card(
        "Daemon readiness",
        &state.daemon_readiness,
        "Check daemon",
        "daemon-readiness-check",
        |s: &mut AppState| {
            s.submit_intent(
                sw_names::READINESS_CHECK_DAEMON_V1,
                "{}".into(),
                "Check daemon readiness",
                None,
                None,
            );
            s.refresh_readiness("daemon", None);
        },
        live,
        p,
    );

    let caps = state.capabilities;
    let mut cap_card = card(p)
        .child(
            text(format!("Platform capabilities ({})", caps.os.label()))
                .font(p.card_title())
                .color(p.text()),
        )
        .child(Divider::horizontal().build(p.k))
        .child(kv_row("Service manager", caps.service_manager, p))
        .child(kv_row(
            "Local hypervisor",
            if caps.local_hypervisor {
                "Supported"
            } else {
                "Remote only"
            },
            p,
        ))
        .child(kv_row(
            "Local VPN helper",
            if caps.local_vpn_helper {
                "Supported"
            } else {
                "Unavailable"
            },
            p,
        ));

    let diffs: Vec<_> = DIFFERENCES.iter().filter(|d| d.os == caps.os).collect();
    if !diffs.is_empty() {
        cap_card = cap_card.child(Divider::horizontal().build(p.k));
        for diff in diffs {
            cap_card = cap_card.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(METRICS.gap_xs)
                    .child(
                        text(diff.summary)
                            .font(p.k.ty.ui_medium)
                            .color(p.text())
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        text(diff.reason)
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    ),
            );
        }
    }

    let pane_tabs = row()
        .key("settings-pane-bar")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .children(SettingsPane::ALL.iter().map(|&pane| {
            let active = state.settings_pane == pane;
            Button::new(pane.label())
                .variant(if active {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut AppState| s.settings_pane = pane)
                .build(p.k)
                .key(pane.key())
        }));

    let body = match state.settings_pane {
        SettingsPane::General => col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(appearance)
            .child(super::network_setup::offer(state, false, p))
            .children(crate::ui::settings_updates::updates_card(state, p))
            .child(cap_card),
        SettingsPane::Approvals => col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(auto_approval)
            .child(crate::ui::settings_config::saved_approvals_card(state, p)),
        SettingsPane::Host => col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(crate::ui::settings_config::host_config_card(state, p)),
        SettingsPane::Compute => col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(providers_card),
        SettingsPane::Diagnostics => col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(diagnostics_card)
            .child(daemon_ready),
    };

    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(pane_tabs)
        .child(body)
}

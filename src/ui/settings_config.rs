//! Settings cards for daemon saved approvals (`saved-approvals.yaml`) and host configuration (`config.toml`).

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::host_config::{UPDATE_CHANNELS, VPN_PLACEMENTS};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, neutral_badge, status_pill};

/// Renders the `Daemon saved approvals (saved-approvals.yaml)` management card.
#[must_use]
pub(crate) fn saved_approvals_card(state: &AppState, p: Paint) -> El {
    let hc = &state.host_config;
    let count_badge = status_pill(
        &format!("{} rules", hc.saved_approvals.len()),
        if hc.saved_approvals.is_empty() {
            p.warning_colors()
        } else {
            p.info_colors()
        },
        p,
    );

    let presets = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Allow all my actions (*)")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::CHECK)
                .disabled(hc.saving)
                .on_press(|s: &mut AppState| s.add_saved_approval_rule("*"))
                .build(p.k)
                .key("settings-approval-preset-all"),
        )
        .child(
            Button::new("Allow VPN (*)")
                .variant(ButtonVariant::Outline)
                .disabled(hc.saving)
                .on_press(|s: &mut AppState| s.add_saved_approval_rule("vpn.*"))
                .build(p.k)
                .key("settings-approval-preset-vpn"),
        )
        .child(
            Button::new("Allow Ingress (*)")
                .variant(ButtonVariant::Outline)
                .disabled(hc.saving)
                .on_press(|s: &mut AppState| s.add_saved_approval_rule("ingress.*"))
                .build(p.k)
                .key("settings-approval-preset-ingress"),
        );

    let add_bar = row()
        .w_full()
        .min_w(0.0)
        .items_end()
        .gap(METRICS.gap_sm)
        .child(
            field_group(
                "Add capability pattern (saved-approvals.yaml)",
                TextInput::new(&hc.new_approval_action)
                    .label("Approval capability pattern")
                    .placeholder("e.g. vpn.*, machine.*, ingress.*, or *")
                    .width(None)
                    .disabled(hc.saving)
                    .on_edit(|s: &mut AppState| &mut s.host_config.new_approval_action)
                    .on_submit(|s: &mut AppState, _tx: &mut Tx| {
                        let pat = s.host_config.new_approval_action.text.trim().to_owned();
                        if !pat.is_empty() {
                            s.add_saved_approval_rule(&pat);
                        }
                    })
                    .build(p.k)
                    .key("settings-approval-input")
                    .w_full(),
                p,
            )
            .grow(1.0),
        )
        .child(
            Button::new("Add rule")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLUS)
                .disabled(hc.saving)
                .on_press(|s: &mut AppState| {
                    let pat = s.host_config.new_approval_action.text.trim().to_owned();
                    if pat.is_empty() {
                        s.set_error("Enter a capability pattern such as vpn.* or *.");
                    } else {
                        s.add_saved_approval_rule(&pat);
                    }
                })
                .build(p.k)
                .key("settings-approval-add"),
        );

    let mut box_el = card(p)
        .key("settings-saved-approvals-card")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Daemon saved approvals")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(count_badge),
        )
        .child(
            text(format!(
                "Permanent daemon allow rules for {} in saved-approvals.yaml (applies across Desktop and CLI; restart daemon to reload edits).",
                if hc.default_principal.is_empty() {
                    "this user"
                } else {
                    &hc.default_principal
                }
            ))
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        )
        .child(Divider::horizontal().build(p.k))
        .child(presets)
        .child(add_bar);

    if hc.saved_approvals.is_empty() {
        box_el = box_el.child(
            text("No saved approval rules found yet. Add a pattern above or click a preset.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        for (idx, rule) in hc.saved_approvals.iter().enumerate() {
            let ctx_label = if rule.context.is_empty() {
                "*".to_owned()
            } else {
                rule.context.clone()
            };
            let res_label = if rule.resources.is_empty() {
                "all".to_owned()
            } else {
                rule.resources.join(", ")
            };
            box_el = box_el.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(&rule.action).font(p.k.ty.mono).color(p.text()))
                            .child(
                                text(format!(
                                    "{} · context: {} · resources: {}",
                                    rule.principal, ctx_label, res_label
                                ))
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                            ),
                    )
                    .child(
                        Button::new("Remove")
                            .variant(ButtonVariant::Outline)
                            .disabled(hc.saving)
                            .on_press(move |s: &mut AppState| s.remove_saved_approval_rule(idx))
                            .build(p.k)
                            .key(format!("settings-approval-remove-{idx}")),
                    ),
            );
        }
    }

    if hc.restart_recommended {
        box_el = box_el.child(Divider::horizontal().build(p.k)).child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Config or approval rules changed on disk — restart swd to apply.")
                        .font(p.k.ty.small)
                        .color(p.warning_colors().fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Restart daemon")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::REFRESH)
                        .disabled(state.refreshing)
                        .on_press(|s: &mut AppState| s.repair_daemon())
                        .build(p.k)
                        .key("settings-restart-after-config"),
                ),
        );
    }

    box_el
}

/// Renders the comment-preserving `Host configuration (config.toml)` editor card.
#[must_use]
pub(crate) fn host_config_card(state: &AppState, p: Paint) -> El {
    let hc = &state.host_config;
    let placement_labels: Vec<&str> = VPN_PLACEMENTS.iter().map(|(_, label)| *label).collect();
    let config_path_label = if hc.config_path.as_os_str().is_empty() {
        "~/.config/somewhere/config.toml".to_owned()
    } else {
        hc.config_path.display().to_string()
    };

    let mut box_el = card(p)
        .key("settings-host-config-card")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Host configuration")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(neutral_badge(
                    if hc.policy_exists {
                        "config.toml + policy.yaml"
                    } else {
                        "config.toml"
                    },
                    p,
                )),
        )
        .child(
            text(format!(
                "Edits {config_path_label} while preserving comments, provider instances, and contexts."
            ))
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        )
        .child(Divider::horizontal().build(p.k));

    if let Some(err) = &hc.error {
        box_el = box_el.child(
            text(err)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    box_el = box_el
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Default context",
                        TextInput::new(&hc.default_context)
                            .label("Default context")
                            .placeholder("e.g. personal or work")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.default_context)
                            .build(p.k)
                            .key("settings-cfg-default-context")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Machine memory (MiB)",
                        TextInput::new(&hc.memory_mib)
                            .label("Default machine memory MiB")
                            .placeholder("e.g. 4096")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.memory_mib)
                            .build(p.k)
                            .key("settings-cfg-memory-mib")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Machine idle timeout",
                        TextInput::new(&hc.idle_timeout)
                            .label("Machine idle timeout")
                            .placeholder("e.g. 30m, 1h, or 0 to disable")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.idle_timeout)
                            .build(p.k)
                            .key("settings-cfg-idle-timeout")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Git mirror refresh",
                        TextInput::new(&hc.mirror_refresh)
                            .label("Git mirror refresh interval")
                            .placeholder("default 15m, or 0 to disable")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.mirror_refresh)
                            .build(p.k)
                            .key("settings-cfg-mirror-refresh")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            field_group(
                "Release update channel",
                SegmentedControl::new(UPDATE_CHANNELS, Some(hc.update_channel_idx))
                    .label("Update channel")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.host_config.update_channel_idx = idx;
                    })
                    .build(p.k)
                    .key("settings-cfg-update-channel"),
                p,
            )
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Update check interval",
                        TextInput::new(&hc.update_check_interval)
                            .label("Update check interval")
                            .placeholder("default 15m, or 0 to disable")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.update_check_interval)
                            .build(p.k)
                            .key("settings-cfg-update-interval")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    Button::new(if hc.idle_auto_apply {
                        "Idle auto-update: On"
                    } else {
                        "Idle auto-update: Off"
                    })
                    .variant(if hc.idle_auto_apply {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(hc.saving)
                    .on_press(|s: &mut AppState| {
                        s.host_config.idle_auto_apply = !s.host_config.idle_auto_apply;
                    })
                    .build(p.k)
                    .key("settings-cfg-idle-auto-apply"),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Max spend per run (USD)",
                        TextInput::new(&hc.max_usd_per_run)
                            .label("Max USD per run")
                            .placeholder("optional, e.g. 2.00")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.max_usd_per_run)
                            .build(p.k)
                            .key("settings-cfg-max-usd-run")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Max spend per day (USD)",
                        TextInput::new(&hc.max_usd_per_day)
                            .label("Max USD per day")
                            .placeholder("optional, e.g. 15.00")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.max_usd_per_day)
                            .build(p.k)
                            .key("settings-cfg-max-usd-day")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Max concurrent sandboxes",
                        TextInput::new(&hc.max_concurrent)
                            .label("Max concurrent sandboxes")
                            .placeholder("optional, e.g. 4")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.max_concurrent)
                            .build(p.k)
                            .key("settings-cfg-max-concurrent")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Corporate CA bundle path",
                        TextInput::new(&hc.ca_bundle_path)
                            .label("Corporate CA bundle path")
                            .placeholder("optional PEM path")
                            .width(None)
                            .disabled(hc.saving)
                            .on_edit(|s: &mut AppState| &mut s.host_config.ca_bundle_path)
                            .build(p.k)
                            .key("settings-cfg-ca-bundle")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Work VPN gateway placement",
                        SegmentedControl::new(&placement_labels, Some(hc.vpn_placement_idx))
                            .label("Work VPN placement")
                            .width(None)
                            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                                s.host_config.vpn_placement_idx = idx;
                            })
                            .build(p.k)
                            .key("settings-cfg-vpn-placement"),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    Button::new(if hc.propagate_proxy {
                        "Propagate proxy: On"
                    } else {
                        "Propagate proxy: Off"
                    })
                    .variant(if hc.propagate_proxy {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(hc.saving)
                    .on_press(|s: &mut AppState| {
                        s.host_config.propagate_proxy = !s.host_config.propagate_proxy;
                    })
                    .build(p.k)
                    .key("settings-cfg-propagate-proxy"),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Reload")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::REFRESH)
                        .disabled(hc.saving)
                        .on_press(|s: &mut AppState| s.reload_host_config())
                        .build(p.k)
                        .key("settings-cfg-reload"),
                )
                .child(
                    Button::new("Save config")
                        .variant(ButtonVariant::Neutral)
                        .disabled(hc.saving)
                        .on_press(|s: &mut AppState| s.save_host_config(false))
                        .build(p.k)
                        .key("settings-cfg-save"),
                )
                .child(
                    Button::new("Save & Restart daemon")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::PLAY)
                        .disabled(hc.saving || state.refreshing)
                        .on_press(|s: &mut AppState| s.save_host_config(true))
                        .build(p.k)
                        .key("settings-cfg-save-restart"),
                ),
        );

    box_el
}

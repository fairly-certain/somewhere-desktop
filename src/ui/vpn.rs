//! Work VPN pane: live tunnel status, inline MFA code entry, hostname rules, and collapsible host/gateway controls.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::format::format_status_pill;
use crate::model::VpnRuleKind;
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{activity_strip, card, field_group, kv_row, neutral_badge, status_pill};
use crate::ui::{decisions, icons};

fn status_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let vpn = &state.vpn;
    let activity = state.vpn_activity();
    let busy = activity.is_some();

    let state_pill = if !live {
        neutral_badge("Cached", p)
    } else if let Some(act) = &activity {
        let colors = if act.needs_code {
            p.warning_colors()
        } else {
            p.info_colors()
        };
        status_pill(&act.pill, colors, p)
    } else if vpn.is_connected() && vpn.health_ok {
        status_pill("Connected", p.success_colors(), p)
    } else if vpn.is_connected() {
        status_pill("Degraded", p.warning_colors(), p)
    } else if vpn.is_off() {
        neutral_badge("Off", p)
    } else {
        neutral_badge(&format_status_pill(&vpn.state), p)
    };

    let is_connecting = activity
        .as_ref()
        .is_some_and(|a| a.capability == sw_names::VPN_CONNECT_V1);
    let is_disconnecting = activity
        .as_ref()
        .is_some_and(|a| a.capability == sw_names::VPN_DISCONNECT_V1);
    let connect_disabled = !live || busy || (vpn.is_connected() && vpn.health_ok);

    let controls = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            Button::new(if is_connecting {
                "Connecting…"
            } else if vpn.is_connected() && !vpn.health_ok {
                "Reconnect"
            } else {
                "Connect"
            })
            .variant(if !connect_disabled {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Neutral
            })
            .icon(&icons::PLAY)
            .disabled(connect_disabled)
            .on_press(|s: &mut AppState| {
                s.submit_intent(
                    sw_names::VPN_CONNECT_V1,
                    "{}".into(),
                    "Connect work VPN",
                    None,
                    None,
                );
            })
            .build(p.k)
            .key("vpn-action-connect"),
        )
        .child(
            Button::new(if is_disconnecting {
                "Disconnecting…"
            } else {
                "Disconnect"
            })
            .variant(ButtonVariant::Neutral)
            .icon(&icons::STOP)
            .disabled(!live || busy || !vpn.is_connected())
            .on_press(|s: &mut AppState| {
                s.submit_intent(
                    sw_names::VPN_DISCONNECT_V1,
                    "{}".into(),
                    "Disconnect work VPN",
                    None,
                    None,
                );
            })
            .build(p.k)
            .key("vpn-action-disconnect"),
        )
        .child(
            Button::new("Refresh status")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live || busy)
                .on_press(|s: &mut AppState| {
                    s.submit_intent(
                        sw_names::VPN_OBSERVE_V1,
                        "{}".into(),
                        "Refresh VPN status",
                        None,
                        None,
                    );
                })
                .build(p.k)
                .key("vpn-action-observe"),
        );

    let mut box_el = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Work VPN status")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(state_pill),
        )
        .child(Divider::horizontal().build(p.k))
        .child(controls);

    if let Some(act) = activity {
        let cancel = if act.cancel_requested {
            None
        } else {
            act.operation_id.map(|id| (id, "vpn-activity-cancel"))
        };
        box_el = box_el.child(activity_strip(
            "vpn-activity-strip",
            &act.pill,
            &act.detail,
            act.needs_code,
            cancel,
            live,
            p,
        ));
    }

    let split_dns = if vpn.vpn_dns.is_empty() {
        "-".to_owned()
    } else {
        format_status_pill(&vpn.vpn_dns)
    };
    box_el = box_el
        .child(Divider::horizontal().build(p.k))
        .child(kv_row(
            "Placement",
            if vpn.placement.is_empty() {
                "-"
            } else {
                &vpn.placement
            },
            p,
        ))
        .child(kv_row(
            "Gateway",
            if vpn.gateway_running {
                "Running"
            } else {
                "Stopped"
            },
            p,
        ))
        .child(kv_row(
            "Requested state",
            if vpn.desired_connected {
                "Connected"
            } else {
                "Disconnected"
            },
            p,
        ))
        .child(kv_row("Split DNS", &split_dns, p));

    if !vpn.problems.is_empty() {
        box_el = box_el.child(
            text(format!("Problems: {}", vpn.problems.join("; ")))
                .font(p.k.ty.small)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    box_el
}

pub(crate) fn rules_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let filter_q = state.rule_filter_input.text.trim().to_ascii_lowercase();

    let add_bar = row()
        .w_full()
        .min_w(0.0)
        .items_end()
        .gap(METRICS.gap_sm)
        .child(field_group(
            "Rule type",
            SegmentedControl::new(&["Route via VPN", "Exclude"], Some(state.rule_action_idx))
                .label("Rule change mode")
                .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                    s.rule_action_idx = idx;
                })
                .build(p.k)
                .key("vpn-rule-mode"),
            p,
        ))
        .child(
            field_group(
                "Hostname or suffix",
                TextInput::new(&state.rule_name_input)
                    .label("Hostname or suffix")
                    .placeholder("e.g. internal.company.com")
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.rule_name_input)
                    .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_new_rule(s))
                    .build(p.k)
                    .key("vpn-rule-input")
                    .w_full(),
                p,
            )
            .grow(1.0),
        )
        .child(
            Button::new("Apply")
                .variant(ButtonVariant::Neutral)
                .disabled(!live)
                .on_press(submit_new_rule)
                .build(p.k)
                .key("vpn-rule-apply"),
        );

    let filter_bar = field_group(
        "Filter rules",
        TextInput::new(&state.rule_filter_input)
            .label("Filter rules")
            .placeholder("Filter hostnames, exceptions, routes…")
            .width(None)
            .on_edit(|s: &mut AppState| &mut s.rule_filter_input)
            .build(p.k)
            .key("vpn-rule-filter")
            .w_full(),
        p,
    );

    let mut box_el = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Hostname rules, exceptions & routes")
                        .font(p.card_title())
                        .color(p.text())
                        .grow(1.0),
                )
                .child(
                    text(format!("{} entries", state.rules.len()))
                        .font(p.k.ty.mono)
                        .color(p.muted()),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(add_bar)
        .child(filter_bar);

    let matching: Vec<_> = state
        .rules
        .iter()
        .filter(|r| {
            filter_q.is_empty()
                || r.name.to_ascii_lowercase().contains(&filter_q)
                || r.kind.label().contains(&filter_q)
        })
        .collect();

    if matching.is_empty() {
        box_el = box_el.child(
            text("No VPN rules match the current filter.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return box_el;
    }

    for (idx, rule) in matching.into_iter().enumerate() {
        let subtitle = rule.detail.as_deref().or_else(|| {
            if rule.freshness.eq_ignore_ascii_case("current") || rule.freshness.is_empty() {
                None
            } else {
                Some(rule.freshness.as_str())
            }
        });

        let mut text_col = col().grow(1.0).min_w(0.0).gap(2.0).child(
            text(&rule.name)
                .font(p.k.ty.mono)
                .color(p.text())
                .truncate(),
        );
        if let Some(sub) = subtitle {
            text_col = text_col.child(text(sub).font(p.k.ty.small).color(p.muted()));
        }

        let mut r = row()
            .w_full()
            .min_w(0.0)
            .min_h(METRICS.row_h)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(neutral_badge(rule.kind.label(), p))
            .child(text_col);

        let remove_action = match rule.kind {
            VpnRuleKind::Rule => Some("remove"),
            VpnRuleKind::Exception => Some("unexclude"),
            _ => None,
        };
        if let Some(action) = remove_action {
            let act = action.to_owned();
            let name = rule.name.clone();
            r = r.child(
                Button::new("Remove")
                    .variant(ButtonVariant::Danger)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.confirm_action = Some(ConfirmAction::RemoveRule {
                            action: act.clone(),
                            name: name.clone(),
                        });
                    })
                    .build(p.k)
                    .key(format!("vpn-rule-remove-{idx}")),
            );
        }
        box_el = box_el.child(r);
    }

    box_el
}

fn submit_new_rule(s: &mut AppState) {
    let host = s.rule_name_input.text.trim().to_owned();
    if host.is_empty() {
        s.set_error("Enter a hostname or domain suffix.");
        return;
    }
    let action = if s.rule_action_idx == 1 {
        "exclude"
    } else {
        "add"
    };
    let args = serde_json::json!({
        "action": action,
        "name": host,
    })
    .to_string();
    s.rule_name_input = rune::TextEdit::default();
    s.submit_intent(
        sw_names::VPN_RULE_CHANGE_V1,
        args,
        format!("VPN rule {action} {host}"),
        None,
        None,
    );
}

pub(crate) fn setup_gateway_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let other_placement = if state.vpn.placement == "cloud" {
        "native"
    } else {
        "cloud"
    };
    let switch_label = format!("Use {other_placement} placement");
    let switch_target = other_placement.to_owned();
    let expanded = state.show_advanced_vpn;

    let mut box_el = card(p).child(
        row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Host routing & gateway setup")
                            .font(p.card_title())
                            .color(p.text()),
                    )
                    .child(
                        text("Pause/resume host DNS routing, verify /etc/resolver, or switch between native and cloud gateway.")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    ),
            )
            .child(
                Button::new(if expanded { "Hide" } else { "Show" })
                    .variant(ButtonVariant::Outline)
                    .icon(if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    })
                    .on_press(|s: &mut AppState| s.show_advanced_vpn = !s.show_advanced_vpn)
                    .build(p.k)
                    .key("vpn-advanced-toggle"),
            ),
    );

    if !expanded {
        return box_el;
    }

    box_el = box_el
        .child(Divider::horizontal().build(p.k))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Resume host routing")
                        .variant(ButtonVariant::Neutral)
                        .disabled(!live || !state.capabilities.local_vpn_helper)
                        .on_press(|s: &mut AppState| {
                            s.submit_intent(
                                sw_names::VPN_ON_V1,
                                "{}".into(),
                                "Resume host VPN routing",
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-action-on"),
                )
                .child(
                    Button::new("Pause host routing")
                        .variant(ButtonVariant::Neutral)
                        .disabled(!live || !state.capabilities.local_vpn_helper)
                        .on_press(|s: &mut AppState| {
                            s.submit_intent(
                                sw_names::VPN_OFF_V1,
                                "{}".into(),
                                "Pause host VPN routing",
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-action-off"),
                )
                .child(
                    Button::new("Verify /etc/resolver")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live || !state.capabilities.local_vpn_helper)
                        .on_press(|s: &mut AppState| {
                            s.submit_intent(
                                sw_names::VPN_CLIENT_GUARD_V1,
                                "{}".into(),
                                "Verify host resolver guard",
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-resolver-guard"),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Run VPN setup")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| {
                            s.submit_intent(
                                sw_names::VPN_SETUP_V1,
                                "{}".into(),
                                "Run VPN setup",
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-setup-run"),
                )
                .child(
                    Button::new("Gateway status")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| {
                            s.submit_intent(
                                sw_names::VPN_GATEWAY_STATUS_V1,
                                "{}".into(),
                                "Check VPN gateway status",
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-gateway-status"),
                )
                .child(
                    Button::new(switch_label)
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            let args =
                                serde_json::json!({ "placement": switch_target }).to_string();
                            s.submit_intent(
                                sw_names::VPN_USE_V1,
                                args,
                                format!("Switch VPN placement to {switch_target}"),
                                None,
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-use-placement"),
                ),
        );

    box_el
}

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);

    // Inline code-entry sheet right at the top when a VPN asks for a fresh MFA code.
    if let Some(code_decision) = state.pending_code_decision() {
        root = root.child(decisions::decision_card(state, code_decision, p));
    }

    // High-visibility Split-DNS drift notice with quick jump to Routing & DNS.
    if let Some(banner) = crate::ui::vpn_gateway::drift_banner(state, p) {
        root = root.child(banner);
    }

    root = root.child(crate::ui::vpn_profiles::profiles_card(state, p));

    if let Some(packs_card) = crate::ui::vpn_gateway::vpn_packs_card(state, p) {
        root = root.child(packs_card);
    }

    // Hide the legacy single Work VPN card whenever Multi-VPN profiles exist (tucked under toggle).
    if state.vpn_profiles.is_empty() {
        if state.vpn.loaded {
            root = root.child(status_card(state, p));
        }
    } else {
        root = root.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .wrap()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new(if state.show_legacy_vpn {
                        "Hide legacy Work VPN"
                    } else {
                        "Show legacy Work VPN"
                    })
                    .variant(ButtonVariant::Outline)
                    .icon(if state.show_legacy_vpn {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    })
                    .on_press(|s: &mut AppState| s.show_legacy_vpn = !s.show_legacy_vpn)
                    .build(p.k)
                    .key("vpn-toggle-legacy"),
                )
                .child(
                    Button::new("Tailscale Split-Tunnel & Hostname Rules →")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.section = crate::state::Section::Routing;
                        })
                        .build(p.k)
                        .key("vpn-open-routing"),
                ),
        );
        if state.show_legacy_vpn {
            root = root.child(status_card(state, p));
        }
    }

    root
}

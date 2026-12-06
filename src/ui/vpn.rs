//! VPN pane: multi-VPN profiles, inline MFA code entry, BP2 VPN packs, and hostname routing rules.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::model::VpnRuleKind;
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::decisions;
use crate::ui::shared::{card, field_group, neutral_badge};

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

    root = root.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .wrap()
            .gap(METRICS.gap_sm)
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

    root
}

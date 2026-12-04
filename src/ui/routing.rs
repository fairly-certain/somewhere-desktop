//! Dedicated Routing & DNS view: Tailscale Split-Tunnel Gateway, hostname routing rules,
//! host routing setup, and VPN DNS readiness checks.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, neutral_badge, readiness_card, status_pill};
use crate::ui::{vpn, vpn_gateway};

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);

    if let Some(banner) = vpn_gateway::drift_banner(state, p) {
        root = root.child(banner);
    }

    root = root
        .child(vpn_gateway::split_gateway_card(state, p))
        .child(vpn::rules_card(state, p))
        .child(vpn::setup_gateway_card(state, p))
        .child(readiness_card(
            "DNS & routing health",
            &state.vpn_readiness,
            "Re-check routing",
            "vpn-readiness-check",
            |s: &mut AppState| {
                s.submit_intent(
                    sw_names::READINESS_CHECK_VPN_V1,
                    serde_json::json!({ "subject": "vpn" }).to_string(),
                    "Check VPN readiness",
                    None,
                    None,
                );
                s.refresh_readiness("vpn", None);
            },
            live,
            p,
        ));

    root
}

/// Renders Context-scoped enrolled BP2 VPN packs when present (omitted cleanly when none are enrolled).
#[must_use]
pub(crate) fn vpn_packs_card(state: &AppState, p: Paint) -> Option<El> {
    if state.vpn_packs.is_empty() {
        return None;
    }
    let live = state.is_live();
    let mut box_el = card(p)
        .key("vpn-packs-card")
        .child(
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
                            text("Enrolled VPN packs")
                                .font(p.card_title())
                                .color(p.text()),
                        )
                        .child(
                            text("Organisation packs supplying split-tunnel domain rules, profile templates, and recommended secret bindings.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(neutral_badge(
                    &format!("{} active", state.vpn_packs.len()),
                    p,
                )),
        )
        .child(Divider::horizontal().build(p.k));

    for (p_idx, pack) in state.vpn_packs.iter().enumerate() {
        let rules_summary = if pack.rules.is_empty() {
            "No domain rules".into()
        } else {
            pack.rules
                .iter()
                .map(|r| format!("{} ({})", r.domain, r.action))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut pack_col = col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .wrap()
                    .gap(METRICS.gap_sm)
                    .child(text(&pack.bundle).font(p.k.ty.mono).color(p.text()))
                    .child(neutral_badge(&format!("{} rules", pack.rules.len()), p))
                    .child(neutral_badge(
                        &format!("{} templates", pack.profiles.len()),
                        p,
                    )),
            )
            .child(
                text(rules_summary)
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );

        for (b_idx, rec) in pack.recommended_bindings.iter().enumerate() {
            let name = rec.name.clone();
            let kind = rec.kind.clone();
            let mut rec_row = row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .wrap()
                .gap(METRICS.gap_sm)
                .child(text(&rec.name).font(p.k.ty.mono).color(p.text()))
                .child(neutral_badge(&rec.kind, p))
                .child(if rec.configured {
                    status_pill("Configured", p.success_colors(), p)
                } else {
                    status_pill("Missing", p.warning_colors(), p)
                })
                .child(
                    text(&rec.purpose)
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                );
            if !rec.configured {
                rec_row = rec_row.child(
                    Button::new("Bind secret…")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            s.open_secret_binding_form(Some(&name), None, None, Some(&kind), None);
                        })
                        .build(p.k)
                        .key(format!("vpn-pack-bind-{p_idx}-{b_idx}")),
                );
            }
            pack_col = pack_col.child(rec_row);
        }

        box_el = box_el.child(pack_col);
    }

    Some(box_el)
}

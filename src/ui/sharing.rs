//! Dedicated Sharing view: fleet-wide shared links (HTTPS shares) and agent browser access
//! (scoped agent browser grants).

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::{format_count, format_deadline_label};
use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, copy_button, neutral_badge, status_pill};

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let has_stale_shares = state.ingress_shares.iter().any(|s| s.stale);
    let has_stale_grants = state.ingress_grants.iter().any(|g| g.stale);

    let mut shares_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            col()
                .grow(1.0)
                .min_w(180.0)
                .gap(2.0)
                .child(
                    text("Shared links")
                        .font(p.card_title())
                        .color(p.text()),
                )
                .child(
                    text("HTTPS links that open a port on one of your machines, on your tailnet or publicly. Each link expires.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        )
        .child(neutral_badge(
            &format_count(state.ingress_shares.len() as u64, "link", "links"),
            p,
        ));
    if has_stale_shares {
        shares_header = shares_header.child(
            Button::new("Revoke stale")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    let stale_ids: Vec<String> = s
                        .ingress_shares
                        .iter()
                        .filter(|sh| sh.stale)
                        .map(|sh| sh.share_id.clone())
                        .collect();
                    for id in stale_ids {
                        s.submit_ingress_revoke(&id);
                    }
                })
                .build(p.k)
                .key("sharing-revoke-stale-shares"),
        );
    }

    let mut shares_card = card(p)
        .key("sharing-shares-card")
        .child(shares_header)
        .child(Divider::horizontal().build(p.k));

    if state.ingress_shares.is_empty() {
        shares_card = shares_card.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text(
                        "Nothing is shared right now. To share a port, open a machine and choose its Access tab.",
                    )
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .grow(1.0)
                    .min_w(200.0),
                )
                .child(
                    Button::new("Go to Machines")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.set_section(Section::Machines, tx);
                        })
                        .build(p.k)
                        .key("sharing-go-machines"),
                ),
        );
    } else {
        for (idx, sh) in state.ingress_shares.iter().enumerate() {
            let (exp_label, expired) =
                format_deadline_label(&sh.expires_at, &sh.created_at, state.backend.is_some());
            let mut badges = row()
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(
                    text(format!("{} · {}:{}", sh.machine, sh.service, sh.port))
                        .font(p.k.ty.ui_medium)
                        .color(p.text()),
                )
                .child(neutral_badge(&sh.scope, p))
                .child(neutral_badge(&sh.provider, p));
            if sh.stale || expired {
                badges = badges.child(status_pill(
                    if expired { "Expired" } else { "Stale" },
                    p.warning_colors(),
                    p,
                ));
            }
            let open_url = sh.url.clone();
            let revoke_id = sh.share_id.clone();
            let mut actions = row().items_center().flex_wrap().gap(METRICS.gap_xs);
            if !sh.url.is_empty() {
                actions = actions
                    .child(
                        Button::new("Open")
                            .variant(ButtonVariant::Outline)
                            .icon(&icons::EXTERNAL)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                crate::ingress::open_validated_url(s, tx, &open_url);
                            })
                            .build(p.k)
                            .key(format!("sharing-share-open-{idx}")),
                    )
                    .child(copy_button(
                        state,
                        &format!("sharing-share-copy-{idx}"),
                        sh.url.clone(),
                        p,
                    ));
            }
            actions = actions.child(
                Button::new("Revoke")
                    .variant(ButtonVariant::Danger)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_ingress_revoke(&revoke_id))
                    .build(p.k)
                    .key(format!("sharing-share-revoke-{idx}")),
            );
            shares_card = shares_card.child(
                row()
                    .key(format!("sharing-share-row-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .child(
                        col().grow(1.0).min_w(220.0).gap(2.0).child(badges).child(
                            text(if sh.url.is_empty() {
                                exp_label
                            } else {
                                format!("{} · {exp_label}", sh.url)
                            })
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                        ),
                    )
                    .child(actions),
            );
        }
    }

    let mut grants_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            col()
                .grow(1.0)
                .min_w(180.0)
                .gap(2.0)
                .child(
                    text("Agent browser access")
                        .font(p.card_title())
                        .color(p.text()),
                )
                .child(
                    text("Short-lived access that lets an agent working for you open a machine's page in a browser.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        )
        .child(neutral_badge(
            &format_count(state.ingress_grants.len() as u64, "grant", "grants"),
            p,
        ));
    if has_stale_grants {
        grants_header = grants_header.child(
            Button::new("Revoke stale")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    let stale_ids: Vec<String> = s
                        .ingress_grants
                        .iter()
                        .filter(|g| g.stale)
                        .map(|g| g.grant_id.clone())
                        .collect();
                    for id in stale_ids {
                        s.submit_ingress_grant_revoke(&id);
                    }
                })
                .build(p.k)
                .key("sharing-revoke-stale-grants"),
        );
    }

    let mut grants_card = card(p)
        .key("sharing-grants-card")
        .child(grants_header)
        .child(Divider::horizontal().build(p.k));

    if state.ingress_grants.is_empty() {
        grants_card = grants_card.child(
            text("No agent has browser access right now.")
                .font(p.k.ty.ui)
                .color(p.muted()),
        );
    } else {
        for (idx, g) in state.ingress_grants.iter().enumerate() {
            let (exp_label, expired) =
                format_deadline_label(&g.expires_at, &g.created_at, state.backend.is_some());
            let mut badges = row()
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(
                    text(format!("{} · {}:{}", g.machine, g.service, g.port))
                        .font(p.k.ty.ui_medium)
                        .color(p.text()),
                )
                .child(neutral_badge(&g.agent_principal, p));
            if let Some(ref persona) = g.persona {
                badges = badges.child(neutral_badge(&format!("Persona: {persona}"), p));
            }
            if g.stale || expired {
                badges = badges.child(status_pill(
                    if expired { "Expired" } else { "Stale" },
                    p.warning_colors(),
                    p,
                ));
            }
            let grant_id = g.grant_id.clone();
            grants_card = grants_card.child(
                row()
                    .key(format!("sharing-grant-row-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .child(
                        col().grow(1.0).min_w(220.0).gap(2.0).child(badges).child(
                            text(format!("{} · {exp_label}", g.grant_id))
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                    )
                    .child(
                        Button::new("Revoke")
                            .variant(ButtonVariant::Danger)
                            .disabled(!live)
                            .on_press(move |s: &mut AppState| {
                                s.submit_ingress_grant_revoke(&grant_id);
                            })
                            .build(p.k)
                            .key(format!("sharing-grant-revoke-{idx}")),
                    ),
            );
        }
    }

    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(shares_card)
        .child(grants_card)
}

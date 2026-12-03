//! Optional Tailscale Split-Tunnel Gateway placement switcher, Split-DNS drift warning banner,
//! and Context-scoped BP2 VPN pack overview card.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, kv_row, neutral_badge, status_pill};
use crate::vpn_gateway::GATEWAY_PLACEMENTS;

/// High-visibility Split-DNS drift banner shown at the top of the VPN pane whenever
/// `SW_VPN_SPLIT_DNS_STALE`, `SW_VPN_ROUTE_UNAPPROVED`, or `SW_VPN_FULL_TUNNEL_CONFLICT` is present.
#[must_use]
pub(crate) fn drift_banner(state: &AppState, p: Paint) -> Option<El> {
    let gw = &state.vpn_gateway;
    if gw.findings.is_empty() {
        return None;
    }
    let live = state.is_live();
    let has_full_tunnel_conflict = gw
        .findings
        .iter()
        .any(|f| f.reason == "SW_VPN_FULL_TUNNEL_CONFLICT");
    let colors = if has_full_tunnel_conflict {
        p.danger_colors()
    } else {
        p.warning_colors()
    };

    let mut banner = col()
        .key("vpn-split-dns-drift-banner")
        .role("status")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.pad_card)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.md)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Split-Tunnel DNS / route drift detected")
                        .font(p.k.ty.ui_medium)
                        .color(colors.fg)
                        .grow(1.0),
                )
                .child(status_pill(
                    &format!("{} finding(s)", gw.findings.len()),
                    colors,
                    p,
                )),
        );

    for finding in &gw.findings {
        banner = banner.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(neutral_badge(&finding.reason, p))
                .child(
                    text(&finding.message)
                        .font(p.k.ty.small)
                        .color(colors.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    banner = banner.child(
        row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Reconcile Split DNS")
                    .variant(ButtonVariant::Contrast)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(false))
                    .build(p.k)
                    .key("vpn-drift-reconcile"),
            )
            .child(
                Button::new("Clear stale DNS")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(true))
                    .build(p.k)
                    .key("vpn-drift-clear"),
            )
            .child(
                Button::new("Re-audit")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::REFRESH)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_vpn_gateway_audit())
                    .build(p.k)
                    .key("vpn-drift-reaudit"),
            ),
    );

    Some(banner)
}

/// Optional Tailscale Split-Tunnel Gateway placement & Split-DNS reconciliation card.
#[must_use]
pub(crate) fn split_gateway_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let gw = &state.vpn_gateway;
    let labels: Vec<&str> = GATEWAY_PLACEMENTS.iter().map(|(_, l)| *l).collect();

    let pill = if !live {
        neutral_badge("Cached", p)
    } else if gw.placement == "off" {
        neutral_badge("Off", p)
    } else if !gw.healthy || !gw.findings.is_empty() {
        status_pill("Drift", p.warning_colors(), p)
    } else if !gw.loaded {
        neutral_badge("Not audited", p)
    } else if gw.active_gateway_online {
        status_pill("Healthy", p.success_colors(), p)
    } else {
        neutral_badge(gw.placement_label(), p)
    };

    let active_ip_label = match (&gw.active_gateway_ip, gw.active_gateway_online) {
        (Some(ip), true) => format!("{ip} (online)"),
        (Some(ip), false) => format!("{ip} (offline)"),
        (None, _) => "Not assigned".into(),
    };

    card(p)
        .key("vpn-split-gateway-card")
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
                            text("Tailscale Split-Tunnel Gateway (optional)")
                                .font(p.card_title())
                                .color(p.text()),
                        )
                        .child(
                            text("Run the split-tunnel gateway on Linux (netns), macOS, or a remote VM and keep Tailscale Split DNS in sync.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(pill),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            field_group(
                "Gateway placement",
                SegmentedControl::new(&labels, Some(gw.placement_index()))
                    .label("Tailscale Split-Tunnel Gateway placement")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        let placement = GATEWAY_PLACEMENTS
                            .get(idx)
                            .map_or("off", |(slug, _)| *slug);
                        s.submit_vpn_gateway_placement(placement);
                    })
                    .build(p.k)
                    .key("vpn-gateway-placement-control"),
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
                        "Gateway Tailscale IP (optional)",
                        TextInput::new(&gw.target_ip_input)
                            .label("Gateway Tailscale IP")
                            .placeholder("e.g. 100.64.0.42")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_gateway.target_ip_input)
                            .build(p.k)
                            .key("vpn-gateway-target-ip")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Tailscale OAuth secret binding",
                        TextInput::new(&gw.oauth_binding_input)
                            .label("Tailscale OAuth secret binding")
                            .placeholder("tailscale-dns-oauth")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_gateway.oauth_binding_input)
                            .build(p.k)
                            .key("vpn-gateway-oauth-binding")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(kv_row("Active gateway", &active_ip_label, p))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Audit Split DNS")
                        .variant(ButtonVariant::Neutral)
                        .icon(&icons::REFRESH)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_gateway_audit())
                        .build(p.k)
                        .key("vpn-gateway-audit"),
                )
                .child(
                    Button::new("Reconcile Split DNS")
                        .variant(ButtonVariant::Contrast)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(false))
                        .build(p.k)
                        .key("vpn-gateway-reconcile"),
                )
                .child(
                    Button::new("Clear stale DNS")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(true))
                        .build(p.k)
                        .key("vpn-gateway-clear"),
                )
                .child(
                    Button::new("Refresh packs")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_packs_observe())
                        .build(p.k)
                        .key("vpn-packs-refresh"),
                ),
        )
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
                            text("Context-scoped Bundle Protocol 2 packs providing split-tunnel rules, profile templates, and recommended secret bindings.")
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
                    Button::new("Bind in Settings")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            s.section = Section::Settings;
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

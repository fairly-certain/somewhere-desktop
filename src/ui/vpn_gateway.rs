//! Guided Tailscale Split-Tunnel Gateway card, Split-DNS drift warning banner,
//! and Context-scoped BP2 VPN pack overview card.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::platform::HostOs;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, kv_row, neutral_badge, status_pill};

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
                    text("Tailscale Split DNS needs attention")
                        .font(p.k.ty.ui_medium)
                        .color(colors.fg)
                        .grow(1.0),
                )
                .child(status_pill(
                    &format!("{} issue(s)", gw.findings.len()),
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

    let mut actions = row().w_full().items_center().gap(METRICS.gap_sm);
    if gw.placement != "off" {
        actions = actions.child(
            Button::new("Reconcile Split DNS")
                .variant(ButtonVariant::Contrast)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(false))
                .build(p.k)
                .key("vpn-drift-reconcile"),
        );
    }
    actions = actions
        .child(
            Button::new("Clear stale DNS")
                .variant(if gw.placement == "off" {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(true))
                .build(p.k)
                .key("vpn-drift-clear"),
        )
        .child(
            Button::new("Re-check")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_audit())
                .build(p.k)
                .key("vpn-drift-reaudit"),
        );

    Some(banner.child(actions))
}

fn gateway_status_summary(state: &AppState) -> String {
    let gw = &state.vpn_gateway;
    if gw.placement == "off" {
        if !gw.findings.is_empty() {
            return "Not enabled, but Tailscale still has stale Split DNS entries pointing to an offline gateway. Click Clear stale DNS to restore normal DNS.".into();
        }
        return "Not enabled — your VPN runs on this device only. Turn this on if you want other Tailscale devices (your Mac, Linux box, or phone) to reach work domains through this split-tunnel gateway.".into();
    }
    if !gw.findings.is_empty() {
        return format!(
            "Configured for {}, but Tailscale Split DNS is out of sync ({} issue(s)). Click Reconcile Split DNS to update your tailnet DNS.",
            gw.placement_label(),
            gw.findings.len()
        );
    }
    if !gw.loaded {
        return format!(
            "Configured for {} — click Check status to verify gateway reachability and Tailscale Split DNS.",
            gw.placement_label()
        );
    }
    match (&gw.active_gateway_ip, gw.active_gateway_online) {
        (Some(ip), true) => format!(
            "Active on {} ({ip}) — Tailscale devices automatically route work domains through this gateway.",
            gw.placement_label()
        ),
        (Some(ip), false) => format!(
            "Configured for {} ({ip}), but the gateway peer currently appears offline on Tailscale.",
            gw.placement_label()
        ),
        (None, _) => format!(
            "Configured for {} — connect your VPN and click Check status once the gateway joins Tailscale.",
            gw.placement_label()
        ),
    }
}

/// Optional Tailscale Split-Tunnel Gateway placement & Split-DNS reconciliation card.
#[must_use]
pub(crate) fn split_gateway_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let gw = &state.vpn_gateway;
    let (labels, slugs): ([&str; 3], [&str; 3]) = match state.capabilities.os {
        HostOs::MacOs => (
            ["Off (this Mac only)", "This Mac", "Remote VM"],
            ["off", "local-macos", "remote"],
        ),
        HostOs::Linux => (
            ["Off (this host only)", "This Linux host", "Remote VM"],
            ["off", "local-linux", "remote"],
        ),
        HostOs::Windows => (
            ["Off (this PC only)", "Linux host", "Remote VM"],
            ["off", "local-linux", "remote"],
        ),
    };
    let current_idx = slugs
        .iter()
        .position(|s| *s == gw.placement)
        .unwrap_or(if gw.placement == "off" { 0 } else { 1 });

    let pill = if !live {
        neutral_badge("Cached", p)
    } else if gw.placement == "off" {
        if !gw.findings.is_empty() {
            status_pill("Stale DNS", p.warning_colors(), p)
        } else {
            neutral_badge("Off", p)
        }
    } else if !gw.healthy || !gw.findings.is_empty() {
        status_pill("Out of sync", p.warning_colors(), p)
    } else if !gw.loaded {
        neutral_badge("Not checked", p)
    } else if gw.active_gateway_online {
        status_pill("Active", p.success_colors(), p)
    } else {
        status_pill("Offline", p.warning_colors(), p)
    };

    let has_vpn_profile = !state.vpn_profiles.is_empty() || state.vpn.loaded;
    let has_oauth = state.secrets.bindings.iter().any(|b| b.kind != "otp");
    let prereqs = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .wrap()
        .gap(METRICS.gap_xs)
        .child(text("Readiness:").font(p.k.ty.small).color(p.muted()))
        .child(status_pill(
            if has_vpn_profile {
                "1. VPN ready"
            } else {
                "1. Add a VPN"
            },
            if has_vpn_profile {
                p.success_colors()
            } else {
                p.warning_colors()
            },
            p,
        ))
        .child(status_pill(
            if gw.loaded && gw.findings.is_empty() {
                "2. Split DNS checked"
            } else if !gw.findings.is_empty() {
                "2. Split DNS drift"
            } else {
                "2. Check DNS"
            },
            if gw.loaded && gw.findings.is_empty() {
                p.success_colors()
            } else {
                p.warning_colors()
            },
            p,
        ))
        .child(status_pill(
            if has_oauth {
                "3. Tailscale OAuth bound"
            } else {
                "3. OAuth secret optional (needed to auto-update DNS)"
            },
            if has_oauth {
                p.success_colors()
            } else {
                p.info_colors()
            },
            p,
        ));

    let mut box_el = card(p)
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
                            text("Share Work Domains over Tailscale (optional)")
                                .font(p.card_title())
                                .color(p.text()),
                        )
                        .child(
                            text(gateway_status_summary(state))
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(pill),
        )
        .child(prereqs)
        .child(Divider::horizontal().build(p.k))
        .child(
            field_group(
                "Where should the split-tunnel gateway run?",
                SegmentedControl::new(&labels, Some(current_idx))
                    .label("Tailscale Split-Tunnel Gateway placement")
                    .width(None)
                    .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        let placement = slugs.get(idx).copied().unwrap_or("off");
                        s.submit_vpn_gateway_placement(placement);
                    })
                    .build(p.k)
                    .key("vpn-gateway-placement-control"),
                p,
            )
            .w_full(),
        );

    if gw.placement != "off" {
        let active_ip_label = match (&gw.active_gateway_ip, gw.active_gateway_online) {
            (Some(ip), true) => format!("{ip} (online)"),
            (Some(ip), false) => format!("{ip} (offline)"),
            (None, _) => "Auto-detected when connected".into(),
        };
        box_el = box_el.child(kv_row("Gateway IP", &active_ip_label, p));

        // Guided picker for Tailscale OAuth secret binding (no free-text guessing!).
        let selected_oauth = gw.oauth_binding_input.text.trim().to_owned();
        let oauth_candidates: Vec<_> = state
            .secrets
            .bindings
            .iter()
            .filter(|b| b.kind != "otp")
            .collect();
        if oauth_candidates.is_empty() {
            box_el = box_el.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        text("To update Tailscale Split DNS automatically, bind a Tailscale OAuth secret in Settings.")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        Button::new("Bind Tailscale OAuth…")
                            .variant(ButtonVariant::Outline)
                            .disabled(!live)
                            .on_press(|s: &mut AppState| {
                                s.open_secret_binding_form(
                                    Some("tailscale-dns-oauth"),
                                    None,
                                    None,
                                    Some("username_password"),
                                    None,
                                );
                            })
                            .build(p.k)
                            .key("vpn-gateway-setup-oauth"),
                    ),
            );
        } else {
            let mut chips = row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .wrap()
                .gap(METRICS.gap_xs)
                .child(
                    text("Tailscale OAuth secret:")
                        .font(p.k.ty.small)
                        .color(p.muted()),
                );
            for (idx, b) in oauth_candidates.iter().enumerate() {
                let active = selected_oauth == b.name;
                let name = b.name.clone();
                chips = chips.child(
                    Button::new(&b.name)
                        .variant(if active {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Outline
                        })
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            s.vpn_gateway.oauth_binding_input.text = name.clone();
                        })
                        .build(p.k)
                        .key(format!("vpn-gateway-pick-oauth-{idx}")),
                );
            }
            chips = chips.child(
                Button::new("Bind new…")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| {
                        s.open_secret_binding_form(
                            Some("tailscale-dns-oauth"),
                            None,
                            None,
                            Some("username_password"),
                            None,
                        );
                    })
                    .build(p.k)
                    .key("vpn-gateway-setup-oauth"),
            );
            box_el = box_el.child(chips);
        }

        // Collapsible manual IP override (hidden by default since swd auto-detects).
        box_el = box_el.child(
            row().w_full().items_center().gap(METRICS.gap_sm).child(
                Button::new(if gw.show_advanced {
                    "Hide manual IP override"
                } else {
                    "Manual IP override"
                })
                .variant(ButtonVariant::Outline)
                .icon(if gw.show_advanced {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                })
                .on_press(|s: &mut AppState| {
                    s.vpn_gateway.show_advanced = !s.vpn_gateway.show_advanced;
                })
                .build(p.k)
                .key("vpn-gateway-advanced-toggle"),
            ),
        );
        if gw.show_advanced {
            box_el = box_el.child(
                field_group(
                    "Gateway Tailscale IP override (leave blank for automatic)",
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
                .w_full(),
            );
        }
    }

    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Check Tailscale DNS")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_audit())
                .build(p.k)
                .key("vpn-gateway-audit"),
        );
    // Avoid duplicating Reconcile/Clear buttons when the drift banner above already shows them.
    if gw.placement != "off" && gw.findings.is_empty() {
        actions = actions.child(
            Button::new("Reconcile Split DNS")
                .variant(ButtonVariant::Contrast)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(false))
                .build(p.k)
                .key("vpn-gateway-reconcile"),
        );
    }
    if !gw.stale_domains.is_empty() && gw.findings.is_empty() {
        actions = actions.child(
            Button::new("Clear stale DNS")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(true))
                .build(p.k)
                .key("vpn-gateway-clear"),
        );
    }

    box_el.child(actions)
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

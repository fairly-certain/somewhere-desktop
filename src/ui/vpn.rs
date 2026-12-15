//! VPN pane: multi-VPN profiles, inline MFA code entry, BP2 VPN packs, and managed domains & routes.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::decisions;
use crate::ui::shared::{card, field_group, neutral_badge, status_pill};
use crate::vpn_gateway::VpnGatewaySplitDnsState;

struct ManagedRouteEntry {
    badge: &'static str,
    target: String,
    source: String,
    detail: String,
    drifted: bool,
    disabled: bool,
}

fn drift_message_for(domain: &str, gw: &VpnGatewaySplitDnsState) -> Option<String> {
    if let Some(finding) = gw.findings.iter().find(|f| {
        f.domain
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(domain))
    }) {
        if finding.message.is_empty() {
            return Some(format!(
                "{}. Reconcile Split DNS to fix it.",
                finding.reason
            ));
        }
        return Some(finding.message.clone());
    }
    if gw
        .stale_domains
        .iter()
        .any(|d| d.eq_ignore_ascii_case(domain))
    {
        return Some("Tailscale Split DNS points at an old target. Reconcile to update it.".into());
    }
    None
}

fn collect_managed_routes(state: &AppState) -> Vec<ManagedRouteEntry> {
    let gw = &state.vpn_gateway;
    let mut entries = Vec::new();
    let mut seen_domains: Vec<String> = Vec::new();

    for prof in &state.vpn_profiles {
        let status_note = if !prof.enabled {
            "disabled"
        } else {
            prof.state.as_str()
        };
        for domain in &prof.domains {
            seen_domains.push(domain.to_ascii_lowercase());
            let drift = drift_message_for(domain, gw);
            let detail = match &drift {
                Some(msg) => format!("Profile {} ({status_note}) · {msg}", prof.id),
                None => format!("Profile {} ({status_note})", prof.id),
            };
            entries.push(ManagedRouteEntry {
                badge: "domain",
                target: domain.clone(),
                source: format!("profile:{}", prof.id),
                detail,
                drifted: drift.is_some(),
                disabled: !prof.enabled,
            });
        }
        for route in &prof.routes {
            entries.push(ManagedRouteEntry {
                badge: "route",
                target: route.clone(),
                source: format!("profile:{}", prof.id),
                detail: format!("CIDR via profile {} ({status_note})", prof.id),
                drifted: false,
                disabled: !prof.enabled,
            });
        }
    }

    for pack in &state.vpn_packs {
        for rule in &pack.rules {
            seen_domains.push(rule.domain.to_ascii_lowercase());
            let is_direct = rule.action.eq_ignore_ascii_case("direct");
            let drift = if is_direct {
                None
            } else {
                drift_message_for(&rule.domain, gw)
            };
            let mut detail = format!("Pack {} · {}", pack.bundle, rule.action);
            if let Some(reason) = &rule.reason
                && !reason.is_empty()
            {
                detail.push_str(" · ");
                detail.push_str(reason);
            }
            if let Some(msg) = &drift {
                detail.push_str(" · ");
                detail.push_str(msg);
            }
            entries.push(ManagedRouteEntry {
                badge: if is_direct { "direct" } else { "pack" },
                target: rule.domain.clone(),
                source: format!("pack:{}", pack.bundle),
                detail,
                drifted: drift.is_some(),
                disabled: false,
            });
        }
    }

    // Surface any stale or drifted Split-DNS domains not currently owned by a profile or pack.
    let mut extra_domains: Vec<String> = gw.stale_domains.clone();
    for finding in &gw.findings {
        if let Some(domain) = &finding.domain {
            extra_domains.push(domain.clone());
        }
    }
    extra_domains.sort();
    extra_domains.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    for domain in extra_domains {
        let lower = domain.to_ascii_lowercase();
        if seen_domains.contains(&lower) {
            continue;
        }
        let detail = drift_message_for(&domain, gw)
            .unwrap_or_else(|| "Old Tailscale Split DNS entry".into());
        entries.push(ManagedRouteEntry {
            badge: "stale DNS",
            target: domain,
            source: "split-dns".into(),
            detail,
            drifted: true,
            disabled: false,
        });
    }

    entries
}

pub(crate) fn rules_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let gw = &state.vpn_gateway;
    let filter_q = state.rule_filter_input.text.trim().to_ascii_lowercase();
    let entries = collect_managed_routes(state);
    let drifted_count = entries.iter().filter(|e| e.drifted).count();

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("Managed domains and routes")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(2),
                )
                .child(
                    text("Collected from your VPN profiles, enrolled packs and the Tailscale Split DNS check.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        );
    if drifted_count > 0 {
        header = header.child(status_pill(
            &format!("{drifted_count} out of sync"),
            p.warning_colors(),
            p,
        ));
    }
    header = header.child(
        text(crate::format::format_count(
            entries.len() as u64,
            "entry",
            "entries",
        ))
        .font(p.k.ty.mono)
        .color(p.muted()),
    );

    let mut action_bar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Edit VPN profiles")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.set_section(Section::Vpn, tx);
                })
                .build(p.k)
                .key("vpn-rules-edit-profiles"),
        );
    if gw.placement != "off" {
        action_bar = action_bar.child(
            Button::new("Reconcile Split DNS")
                .variant(if drifted_count > 0 {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(false))
                .build(p.k)
                .key("vpn-rules-reconcile"),
        );
    } else if !gw.stale_domains.is_empty() || !gw.findings.is_empty() {
        action_bar = action_bar.child(
            Button::new("Clear stale DNS")
                .variant(ButtonVariant::Contrast)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_gateway_reconcile(true))
                .build(p.k)
                .key("vpn-rules-clear-stale"),
        );
    }

    let filter_bar = field_group(
        "Filter domains and routes",
        TextInput::new(&state.rule_filter_input)
            .label("Filter domains and routes")
            .placeholder("Domain, CIDR route, profile or pack, e.g. corp.example or 10.0.0.0/8")
            .width(None)
            .on_edit(|s: &mut AppState| &mut s.rule_filter_input)
            .build(p.k)
            .key("vpn-rule-filter")
            .w_full(),
        p,
    );

    let mut box_el = card(p)
        .key("vpn-managed-routes-card")
        .child(header)
        .child(Divider::horizontal().build(p.k))
        .child(action_bar)
        .child(filter_bar);

    let matching: Vec<&ManagedRouteEntry> = entries
        .iter()
        .filter(|e| {
            filter_q.is_empty()
                || e.target.to_ascii_lowercase().contains(&filter_q)
                || e.badge.to_ascii_lowercase().contains(&filter_q)
                || e.source.to_ascii_lowercase().contains(&filter_q)
                || e.detail.to_ascii_lowercase().contains(&filter_q)
                || (e.drifted && ("drift".contains(&filter_q) || "stale".contains(&filter_q)))
        })
        .collect();

    if entries.is_empty() {
        box_el = box_el.child(
            text("No managed domains or routes yet. Add them to a VPN profile under VPN.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return box_el;
    }

    if matching.is_empty() {
        box_el = box_el.child(
            text("Nothing matches this filter.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return box_el;
    }

    for (idx, entry) in matching.into_iter().enumerate() {
        let text_col = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(
                text(&entry.target)
                    .font(p.k.ty.mono)
                    .color(p.text())
                    .truncate(),
            )
            .child(
                text(&entry.detail)
                    .font(p.k.ty.small)
                    .color(if entry.drifted {
                        p.warning_colors().fg
                    } else {
                        p.muted()
                    })
                    .wrap()
                    .w_full(),
            );

        let mut r = row()
            .key(format!("vpn-managed-route-{idx}"))
            .w_full()
            .min_w(0.0)
            .min_h(METRICS.row_h)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(neutral_badge(entry.badge, p))
            .child(text_col);

        if entry.disabled {
            r = r.child(neutral_badge("Disabled", p));
        }
        if entry.drifted {
            r = r.child(status_pill("Out of sync", p.warning_colors(), p));
        }
        r = r.child(neutral_badge(&entry.source, p));
        box_el = box_el.child(r);
    }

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

    root = root.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Open Routing & DNS")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.set_section(Section::Routing, tx);
                    })
                    .build(p.k)
                    .key("vpn-open-routing")
                    .label("Open Routing & DNS for split tunnelling and managed routes"),
            ),
    );

    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_routes_aggregate_profiles_packs_and_orphaned_stale_domains() {
        let mut state = AppState::scene_vpn();
        state
            .vpn_gateway
            .stale_domains
            .push("orphaned.example".into());
        if let Some(second) = state.vpn_profiles.get_mut(1) {
            second.enabled = false;
        }

        let entries = collect_managed_routes(&state);

        // Profile domain `corp.example` is flagged drifted from `vpn_gateway.findings` / `stale_domains`.
        let work_domain = entries
            .iter()
            .find(|e| e.badge == "domain" && e.target == "corp.example")
            .expect("work profile domain");
        assert!(work_domain.drifted);
        assert_eq!(work_domain.source, "profile:work");

        // Disabled profile route carries `disabled = true`.
        let client_route = entries
            .iter()
            .find(|e| e.badge == "route" && e.target == "10.50.0.0/16")
            .expect("client-b CIDR route");
        assert!(client_route.disabled);
        assert!(!client_route.drifted);

        // Pack direct rule is not marked drifted, while pack proxy rule on `corp.example` is.
        let pack_direct = entries
            .iter()
            .find(|e| e.badge == "direct" && e.target == "www.corp.example")
            .expect("pack direct rule");
        assert!(!pack_direct.drifted);

        // Orphaned stale Split-DNS domain not present in any profile or pack is still surfaced.
        let orphan = entries
            .iter()
            .find(|e| e.badge == "stale DNS" && e.target == "orphaned.example")
            .expect("orphaned stale domain");
        assert!(orphan.drifted);
        assert_eq!(orphan.source, "split-dns");
    }
}

//! Viscosity-style multi-VPN connections manager card (delegating the import/edit form
//! to `vpn_profile_form.rs` so each module stays compact and responsive).

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::{format_count, format_status_pill};
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, neutral_badge, status_pill};
use crate::vpn_profiles::VpnProfileItem;

fn profile_state_pill(prof: &VpnProfileItem, live: bool, p: Paint) -> El {
    let (label, colors) = profile_state_pill_spec(prof, live, p);
    match colors {
        Some(c) => status_pill(&label, c, p),
        None => neutral_badge(&label, p),
    }
}

fn profile_state_pill_spec(
    prof: &VpnProfileItem,
    live: bool,
    p: Paint,
) -> (String, Option<rune_kit::StateColors>) {
    if !live {
        return ("Cached".into(), None);
    }
    if prof.is_captive_portal() {
        ("Captive portal".into(), Some(p.warning_colors()))
    } else if prof.needs_attention() {
        ("Needs attention".into(), Some(p.warning_colors()))
    } else if prof.is_recovering() {
        ("Reconnecting…".into(), Some(p.info_colors()))
    } else if prof.is_attaching() {
        ("Attaching…".into(), Some(p.info_colors()))
    } else if prof.is_connected() && prof.local_routing_state.as_deref() == Some("proxy_only") {
        ("Proxy mode".into(), Some(p.info_colors()))
    } else if prof.is_connected() {
        ("Connected".into(), Some(p.success_colors()))
    } else if prof.needs_code() {
        ("Needs 2FA".into(), Some(p.warning_colors()))
    } else if prof.is_connecting() {
        ("Connecting…".into(), Some(p.info_colors()))
    } else if prof.state.eq_ignore_ascii_case("authentication_failed")
        || prof.state.eq_ignore_ascii_case("failed")
    {
        ("Failed".into(), Some(p.danger_colors()))
    } else {
        (format_status_pill(&prof.state), None)
    }
}

/// Renders the Viscosity-style multi-VPN connections manager card.
#[must_use]
pub(crate) fn profiles_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let connected_count = state
        .vpn_profiles
        .iter()
        .filter(|pr| pr.is_connected())
        .count();
    let attention_count = state
        .vpn_profiles
        .iter()
        .filter(|pr| pr.needs_attention())
        .count();

    let mut title_row = row().w_full().items_center().gap(METRICS.gap_sm).child(
        text("VPN connections")
            .font(p.card_title())
            .color(p.text())
            .role("heading")
            .level(2)
            .grow(1.0),
    );
    if !state.vpn_profiles.is_empty() {
        let (label, colors) = if live && attention_count > 0 {
            let verb = if attention_count == 1 {
                "needs"
            } else {
                "need"
            };
            (
                format!(
                    "{}/{} connected · {} {} attention",
                    connected_count,
                    state.vpn_profiles.len(),
                    attention_count,
                    verb,
                ),
                p.warning_colors(),
            )
        } else {
            (
                format!("{}/{} connected", connected_count, state.vpn_profiles.len()),
                if connected_count > 0 {
                    p.success_colors()
                } else {
                    p.info_colors()
                },
            )
        };
        title_row = title_row.child(status_pill(&label, colors, p));
    }

    let toolbar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Add VPN")
                .variant(if state.vpn_profiles.is_empty() {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.open_new_vpn_profile_form())
                .build(p.k)
                .key("vpn-profile-add-open"),
        )
        .child(
            Button::new("Find VPNs on this computer")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::REFRESH)
                .disabled(!live || state.vpn_discover.scanning)
                .on_press(|s: &mut AppState| s.submit_vpn_profiles_discover())
                .build(p.k)
                .key("vpn-profiles-discover"),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_vpn_profiles_observe())
                .build(p.k)
                .key("vpn-profiles-refresh")
                .label("Refresh VPN connections"),
        );

    let mut box_el = card(p)
        .child(title_row)
        .child(toolbar)
        .child(Divider::horizontal().build(p.k));

    if let Some(strip) = crate::ui::vpn_discover::profile_activity_banner(state, p) {
        box_el = box_el.child(strip);
    }

    if state.vpn_profiles.is_empty() {
        return box_el.child(
            text("No VPN connections yet. Choose Find VPNs on this computer to import Viscosity, Tunnelblick, OpenVPN or WireGuard configs, or Add VPN to set one up yourself.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    for (idx, prof) in state.vpn_profiles.iter().enumerate() {
        let mut badges = row()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(text(&prof.id).font(p.k.ty.mono).color(p.text()))
            .child(neutral_badge(prof.driver_label(), p))
            .child(profile_state_pill(prof, live, p));

        if prof.routing_mode == "full_tunnel" || prof.routing_mode == "full-tunnel" {
            badges = badges.child(status_pill(
                prof.routing_mode_label(),
                p.warning_colors(),
                p,
            ));
        } else {
            badges = badges.child(neutral_badge(prof.routing_mode_label(), p));
        }

        if prof.default {
            badges = badges.child(status_pill("Default", p.info_colors(), p));
        }
        if let Some(otp) = &prof.otp_binding {
            badges = badges.child(status_pill(&format!("OTP: {otp}"), p.info_colors(), p));
        } else if prof.mfa_mode == "otp_prompt" || prof.mfa_mode == "static_challenge" {
            badges = badges.child(neutral_badge("2FA", p));
        }
        if let Some(pw) = &prof.password_binding {
            badges = badges.child(neutral_badge(&format!("Password: {pw}"), p));
        }

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(remote) = &prof.remote {
            meta_parts.push(remote.clone());
        }
        if !prof.domains.is_empty() {
            meta_parts.push(format!("domains: {}", prof.domains.join(", ")));
        }
        if !prof.routes.is_empty() {
            meta_parts.push(format!("routes: {}", prof.routes.join(", ")));
        }
        if let Some(socks) = &prof.socks_addr {
            meta_parts.push(format!("SOCKS5 {socks}"));
        }
        if prof.has_config_file {
            meta_parts.push("config imported".into());
        }
        if prof.has_credentials {
            let cred = prof
                .username
                .as_deref()
                .map_or_else(|| "credentials saved".into(), |u| format!("user: {u}"));
            meta_parts.push(cred);
        }
        let subtitle = if meta_parts.is_empty() {
            format_count(prof.domains.len() as u64, "domain", "domains")
        } else {
            meta_parts.join(" · ")
        };

        let id_connect = prof.id.clone();
        let id_disconnect = prof.id.clone();
        let id_default = prof.id.clone();
        let id_delete = prof.id.clone();
        let prof_for_edit = prof.clone();

        let toggle_btn = if prof.is_connected() || prof.is_connecting() || prof.needs_code() {
            Button::new("Disconnect")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::STOP)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_disconnect(&id_disconnect))
                .build(p.k)
                .key(format!("vpn-profile-disconnect-{idx}"))
                .label(format!("Disconnect {}", prof.id))
        } else {
            Button::new("Connect")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::PLAY)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_connect(&id_connect))
                .build(p.k)
                .key(format!("vpn-profile-connect-{idx}"))
                .label(format!("Connect {}", prof.id))
        };

        let mut actions = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(toggle_btn);

        if !prof.default {
            actions = actions.child(
                Button::new("Set default")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.submit_vpn_profile_switch_default(&id_default);
                    })
                    .build(p.k)
                    .key(format!("vpn-profile-default-{idx}"))
                    .label(format!("Make {} the default VPN", prof.id)),
            );
        }

        actions = actions
            .child(
                Button::new("Edit")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.open_edit_vpn_profile_form(&prof_for_edit);
                    })
                    .build(p.k)
                    .key(format!("vpn-profile-edit-{idx}"))
                    .label(format!("Edit {}", prof.id)),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::TRASH)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.confirm_action = Some(ConfirmAction::DeleteVpnProfile(id_delete.clone()));
                    })
                    .build(p.k)
                    .key(format!("vpn-profile-delete-{idx}"))
                    .label(format!("Delete {}", prof.id)),
            );

        let mut item_col = col()
            .w_full()
            .min_w(0.0)
            .py(METRICS.gap_xs)
            .gap(METRICS.gap_xs)
            .child(badges);

        if let Some(note) = prof.reachability_note() {
            item_col = item_col.child(
                text(note)
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }

        item_col = item_col.child(
            text(subtitle)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );

        if let Some(problem) = &prof.problem {
            item_col = item_col.child(
                text(problem)
                    .font(p.k.ty.small)
                    .color(p.warning_colors().fg)
                    .wrap()
                    .w_full(),
            );
        }

        if let Some(attention) = prof.attention_message()
            && prof.problem.as_deref() != Some(attention.as_str())
        {
            item_col = item_col.child(
                text(attention)
                    .font(p.k.ty.small)
                    .color(p.warning_colors().fg)
                    .wrap()
                    .w_full(),
            );
        }

        box_el = box_el.child(item_col.child(actions));
    }

    box_el
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::state::Section;

    fn a11y_json(state: AppState) -> String {
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.a11y_json()
    }

    fn vpn_state_with(mutate: impl FnOnce(&mut VpnProfileItem)) -> AppState {
        let mut state = AppState {
            section: Section::Vpn,
            ..AppState::scene_vpn()
        };
        if let Some(prof) = state.vpn_profiles.first_mut() {
            prof.state = "connected".into();
            prof.routing_mode = "split_gateway".into();
            prof.domains = vec!["corp.example".into()];
            prof.routes = vec!["10.0.0.0/8".into()];
            prof.problem = None;
            prof.local_routing_state = None;
            prof.local_routing_problem = None;
            mutate(prof);
        }
        state
    }

    #[test]
    fn pill_and_card_reflect_ready_degraded_empty_domains_proxy_and_legacy() {
        let p = Paint::new(true);

        let ready = vpn_state_with(|pr| pr.local_routing_state = Some("ready".into()));
        let (label, colors) = profile_state_pill_spec(&ready.vpn_profiles[0], true, p);
        assert_eq!(label, "Connected");
        assert_eq!(colors.map(|c| c.fg), Some(p.success_colors().fg));
        let json = a11y_json(ready);
        assert!(json.contains("\"Connected\""), "missing Connected: {json}");
        assert!(json.contains("Local split-DNS routing ready"));
        assert!(!json.contains("CIDR routing ready"));

        let ready_wg = vpn_state_with(|pr| {
            pr.driver = "wireguard".into();
            pr.local_routing_state = Some("ready".into());
        });
        let json = a11y_json(ready_wg);
        assert!(json.contains("Local split-DNS and CIDR routing ready"));

        let wg_routes_ready = vpn_state_with(|pr| {
            pr.driver = "wireguard".into();
            pr.domains.clear();
            pr.local_routing_state = Some("ready".into());
        });
        let json = a11y_json(wg_routes_ready);
        assert!(json.contains("Local CIDR routing ready"));

        let wg_routes_degraded = vpn_state_with(|pr| {
            pr.driver = "wireguard".into();
            pr.domains.clear();
            pr.local_routing_state = Some("degraded".into());
            pr.local_routing_problem = Some(
                "Configured route(s) 10.0.0.0/8 were rejected or conflict with another route."
                    .into(),
            );
        });
        let json = a11y_json(wg_routes_degraded);
        assert!(json.contains("\"Needs attention\""));
        assert!(json.contains("were rejected or conflict with another route."));

        let degraded = vpn_state_with(|pr| {
            pr.local_routing_state = Some("degraded".into());
            pr.local_routing_problem = Some("Local DNS listener failed".into());
        });
        let (label, colors) = profile_state_pill_spec(&degraded.vpn_profiles[0], true, p);
        assert_eq!(label, "Needs attention");
        assert_eq!(colors.map(|c| c.fg), Some(p.warning_colors().fg));
        let json = a11y_json(degraded);
        assert!(json.contains("\"Needs attention\""));
        assert!(json.contains("Local DNS listener failed"));
        assert!(json.contains("1/2 connected · 1 needs attention"));
        assert!(!json.contains("\"Connected\""));

        let empty_domains = vpn_state_with(|pr| {
            pr.domains.clear();
            pr.routes.clear();
        });
        let (label, colors) = profile_state_pill_spec(&empty_domains.vpn_profiles[0], true, p);
        assert_eq!(label, "Needs attention");
        assert_eq!(colors.map(|c| c.fg), Some(p.warning_colors().fg));
        let json = a11y_json(empty_domains);
        assert!(json.contains("\"Needs attention\""));
        assert!(
            json.contains(
                "Connected, but no work domains are configured to route through this VPN."
            )
        );
        assert!(!json.contains("\"Connected\""));

        let attaching = vpn_state_with(|pr| pr.local_routing_state = Some("attaching".into()));
        let (label, colors) = profile_state_pill_spec(&attaching.vpn_profiles[0], true, p);
        assert_eq!(label, "Attaching…");
        assert_eq!(colors.map(|c| c.fg), Some(p.info_colors().fg));
        let json = a11y_json(attaching);
        assert!(json.contains("\"Attaching…\""));
        assert!(json.contains("Attaching local split-DNS routing..."));
        assert!(!json.contains("\"Connected\""));

        let recovering = vpn_state_with(|pr| pr.local_routing_state = Some("recovering".into()));
        let (label, colors) = profile_state_pill_spec(&recovering.vpn_profiles[0], true, p);
        assert_eq!(label, "Reconnecting…");
        assert_eq!(colors.map(|c| c.fg), Some(p.info_colors().fg));
        let json = a11y_json(recovering);
        assert!(json.contains("\"Reconnecting…\""));
        assert!(json.contains("Reconnecting after network change…"));
        assert!(!json.contains("\"Connected\""));

        let captive = vpn_state_with(|pr| pr.local_routing_state = Some("captive_portal".into()));
        let (label, colors) = profile_state_pill_spec(&captive.vpn_profiles[0], true, p);
        assert_eq!(label, "Captive portal");
        assert_eq!(colors.map(|c| c.fg), Some(p.warning_colors().fg));
        let json = a11y_json(captive);
        assert!(json.contains("\"Captive portal\""));
        assert!(json.contains("Wi-Fi captive portal detected. Sign in to Wi-Fi, then reconnect."));
        assert!(json.contains("1/2 connected · 1 needs attention"));
        assert!(!json.contains("\"Connected\""));

        let proxy = vpn_state_with(|pr| pr.local_routing_state = Some("proxy_only".into()));
        let (label, colors) = profile_state_pill_spec(&proxy.vpn_profiles[0], true, p);
        assert_eq!(label, "Proxy mode");
        assert_eq!(colors.map(|c| c.fg), Some(p.info_colors().fg));
        let json = a11y_json(proxy);
        assert!(json.contains("\"Proxy mode\""));
        assert!(json.contains("Connected in proxy mode (local SOCKS5/HTTP proxy)"));

        let legacy = vpn_state_with(|_| {});
        let (label, colors) = profile_state_pill_spec(&legacy.vpn_profiles[0], true, p);
        assert_eq!(label, "Connected");
        assert_eq!(colors.map(|c| c.fg), Some(p.success_colors().fg));
        let json = a11y_json(legacy);
        assert!(json.contains("\"Connected\""));
    }

    #[test]
    fn identical_problem_and_attention_message_is_not_duplicated() {
        let state = vpn_state_with(|pr| {
            pr.problem = Some("DNS probe timed out".into());
            pr.local_routing_state = Some("degraded".into());
            pr.local_routing_problem = Some("DNS probe timed out".into());
        });
        let json = a11y_json(state);
        assert_eq!(json.matches("DNS probe timed out").count(), 1);
    }

    #[test]
    fn two_simultaneous_connected_profiles_with_overlapping_routes_render_calmly() {
        let mut state = AppState {
            section: Section::Vpn,
            ..AppState::scene_vpn()
        };
        if let Some(first) = state.vpn_profiles.get_mut(0) {
            first.state = "connected".into();
            first.driver = "wireguard".into();
            first.routing_mode = "split_gateway".into();
            first.domains = vec!["alpha.internal".into()];
            first.routes = vec!["10.0.0.0/8".into()];
            first.local_routing_state = Some("ready".into());
        }
        if let Some(second) = state.vpn_profiles.get_mut(1) {
            second.state = "connected".into();
            second.driver = "wireguard".into();
            second.routing_mode = "split_gateway".into();
            second.domains.clear();
            second.routes = vec!["10.10.0.0/16".into()];
            second.local_routing_state = Some("ready".into());
        }
        let json = a11y_json(state);
        assert!(
            json.contains("2/2 connected"),
            "missing 2/2 connected: {json}"
        );
        assert!(json.contains("Local split-DNS and CIDR routing ready"));
        assert!(json.contains("Local CIDR routing ready"));
        assert!(!json.contains("Needs attention"));
    }
}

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
    if !live {
        return neutral_badge("Cached", p);
    }
    if prof.is_connected() {
        status_pill("Connected", p.success_colors(), p)
    } else if prof.needs_code() {
        status_pill("Needs 2FA", p.warning_colors(), p)
    } else if prof.is_connecting() {
        status_pill("Connecting…", p.info_colors(), p)
    } else if prof.state.eq_ignore_ascii_case("authentication_failed")
        || prof.state.eq_ignore_ascii_case("failed")
    {
        status_pill("Failed", p.danger_colors(), p)
    } else {
        neutral_badge(&format_status_pill(&prof.state), p)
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

    let mut title_row = row().w_full().items_center().gap(METRICS.gap_sm).child(
        text("VPN connections")
            .font(p.card_title())
            .color(p.text())
            .role("heading")
            .level(2)
            .grow(1.0),
    );
    if !state.vpn_profiles.is_empty() {
        title_row = title_row.child(status_pill(
            &format!("{}/{} connected", connected_count, state.vpn_profiles.len()),
            if connected_count > 0 {
                p.success_colors()
            } else {
                p.info_colors()
            },
            p,
        ));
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
            .child(badges)
            .child(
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

        box_el = box_el.child(item_col.child(actions));
    }

    box_el
}

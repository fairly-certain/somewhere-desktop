//! Viscosity-style multi-VPN connections manager and `.ovpn` / WireGuard import form.
//!
//! Layout is responsive down to the 860×560 minimum window size: full-width segmented
//! controls for protocol & 2FA selection, max 2 columns per form row, and stacked
//! card headers/rows so labels and actions stay readable at every scale.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::format::{format_count, format_status_pill};
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, neutral_badge, status_pill};
use crate::vpn_profiles::{VPN_DRIVERS, VPN_MFA_MODES, VpnProfileItem};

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

fn profile_form_section(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.vpn_profile_form;
    let is_edit = form.editing_id.is_some();
    let driver_labels: Vec<&str> = VPN_DRIVERS.iter().map(|(_, label)| *label).collect();
    let mfa_labels: Vec<&str> = VPN_MFA_MODES.iter().map(|(_, label)| *label).collect();
    let driver_slug = VPN_DRIVERS
        .get(form.driver_idx)
        .map_or("openvpn", |(slug, _)| *slug);
    let config_hint = match driver_slug {
        "wireguard" => "e.g. ~/Downloads/wg0.conf",
        "openvpn" => "e.g. ~/Downloads/work.ovpn",
        _ => "Optional config file path",
    };
    let paste_hint = match driver_slug {
        "wireguard" => "Optional: paste [Interface] / [Peer] WireGuard config…",
        "openvpn" => "Optional: paste raw .ovpn file text (stored 0600 privately by swd)…",
        _ => "Optional raw config text…",
    };

    let heading = match &form.editing_id {
        Some(id) => format!("Edit VPN profile: {id}"),
        None => "Import or add VPN connection".into(),
    };

    col()
        .key("vpn-profile-form")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.pad_card)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(p.bg_shell())
        .border(1.0, p.border())
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(heading)
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new(if form.make_default {
                        "Default: Yes"
                    } else {
                        "Default: No"
                    })
                    .variant(if form.make_default {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .on_press(|s: &mut AppState| {
                        s.vpn_profile_form.make_default = !s.vpn_profile_form.make_default;
                    })
                    .build(p.k)
                    .key("vpn-form-default-toggle"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.close_vpn_profile_form())
                        .build(p.k)
                        .key("vpn-form-cancel"),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            field_group(
                "VPN protocol / driver",
                SegmentedControl::new(&driver_labels, Some(form.driver_idx))
                    .label("VPN driver")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.vpn_profile_form.driver_idx = idx;
                    })
                    .build(p.k)
                    .key("vpn-form-driver"),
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
                        "Profile name",
                        TextInput::new(&form.id_input)
                            .label("VPN profile name")
                            .placeholder("e.g. work, client-b")
                            .width(None)
                            .disabled(!live || is_edit)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.id_input)
                            .build(p.k)
                            .key("vpn-form-id")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Server / endpoint (optional)",
                        TextInput::new(&form.target_input)
                            .label("VPN server or endpoint")
                            .placeholder("Auto-detected from config, or host:port")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.target_input)
                            .build(p.k)
                            .key("vpn-form-target")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            field_group(
                "Import config file (.ovpn / .conf path)",
                TextInput::new(&form.config_file_input)
                    .label("VPN config file path")
                    .placeholder(config_hint)
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.config_file_input)
                    .build(p.k)
                    .key("vpn-form-config-file")
                    .w_full(),
                p,
            )
            .w_full(),
        )
        .child(
            field_group(
                "Or paste raw .ovpn / WireGuard .conf content",
                TextInput::new(&form.config_content_input)
                    .label("Paste VPN config content")
                    .placeholder(paste_hint)
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.config_content_input)
                    .build(p.k)
                    .key("vpn-form-config-content")
                    .w_full(),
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
                        "Username (optional)",
                        TextInput::new(&form.username_input)
                            .label("VPN username")
                            .placeholder("alice@company.com")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.username_input)
                            .build(p.k)
                            .key("vpn-form-username")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Password (stored 0600, cleared on save)",
                        TextInput::new(&form.password_input)
                            .label("VPN password")
                            .placeholder(if is_edit {
                                "Leave blank to keep saved password"
                            } else {
                                "Optional password"
                            })
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.password_input)
                            .build(p.k)
                            .key("vpn-form-password")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            field_group(
                "Two-factor authentication (2FA)",
                SegmentedControl::new(&mfa_labels, Some(form.mfa_idx))
                    .label("VPN 2FA mode")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.vpn_profile_form.mfa_idx = idx;
                    })
                    .build(p.k)
                    .key("vpn-form-mfa"),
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
                        "Key passphrase (optional)",
                        TextInput::new(&form.passphrase_input)
                            .label("Private key passphrase")
                            .placeholder("Optional private key passphrase")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.passphrase_input)
                            .build(p.k)
                            .key("vpn-form-passphrase")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Transport protocol (optional)",
                        TextInput::new(&form.protocol_input)
                            .label("VPN transport protocol")
                            .placeholder("udp, tcp, anyconnect, gp")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.protocol_input)
                            .build(p.k)
                            .key("vpn-form-protocol")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            field_group(
                "Split-tunnel domains (comma-separated)",
                TextInput::new(&form.domains_input)
                    .label("VPN split-tunnel domains")
                    .placeholder("e.g. corp.example, internal.net")
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.domains_input)
                    .build(p.k)
                    .key("vpn-form-domains")
                    .w_full(),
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
                        "Routes / CIDRs",
                        TextInput::new(&form.routes_input)
                            .label("VPN CIDR routes")
                            .placeholder("e.g. 10.0.0.0/8, 172.16.0.0/12")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.routes_input)
                            .build(p.k)
                            .key("vpn-form-routes")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "DNS servers",
                        TextInput::new(&form.dns_input)
                            .label("VPN DNS servers")
                            .placeholder("e.g. 10.0.0.2")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.dns_input)
                            .build(p.k)
                            .key("vpn-form-dns")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Save VPN")
                        .variant(ButtonVariant::Neutral)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_profile_upsert(false))
                        .build(p.k)
                        .key("vpn-form-save"),
                )
                .child(
                    Button::new("Save & Connect")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::PLAY)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_vpn_profile_upsert(true))
                        .build(p.k)
                        .key("vpn-form-save-connect"),
                ),
        )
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
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Import / Add VPN")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.open_new_vpn_profile_form())
                .build(p.k)
                .key("vpn-profile-add-open"),
        )
        .child(
            Button::new("Scan existing VPNs")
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
                .key("vpn-profiles-refresh"),
        );

    let mut box_el = card(p)
        .child(title_row)
        .child(toolbar)
        .child(Divider::horizontal().build(p.k));

    if let Some(strip) = crate::ui::vpn_discover::profile_activity_banner(state, p) {
        box_el = box_el.child(strip);
    }

    if let Some(disc_panel) = crate::ui::vpn_discover::discovered_panel(state, p) {
        box_el = box_el.child(disc_panel);
    }

    if state.vpn_profile_form.open {
        box_el = box_el.child(profile_form_section(state, p));
    }

    if state.vpn_profiles.is_empty() {
        return box_el.child(
            text("No VPN connections configured yet. Click Scan existing VPNs to import Viscosity, Tunnelblick, OpenVPN, or WireGuard configs, or Import / Add VPN to add one manually.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    for (idx, prof) in state.vpn_profiles.iter().enumerate() {
        let mut badges = row()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(text(&prof.id).font(p.k.ty.mono).color(p.text()))
            .child(neutral_badge(prof.driver_label(), p))
            .child(profile_state_pill(prof, live, p));

        if prof.default {
            badges = badges.child(status_pill("Default", p.info_colors(), p));
        }
        if prof.mfa_mode == "otp_prompt" || prof.mfa_mode == "static_challenge" {
            badges = badges.child(neutral_badge("2FA", p));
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
                .map_or_else(|| "creds saved".into(), |u| format!("user: {u}"));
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

        let toggle_btn = if prof.is_connected() || prof.is_connecting() {
            Button::new("Disconnect")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::STOP)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_disconnect(&id_disconnect))
                .build(p.k)
                .key(format!("vpn-profile-disconnect-{idx}"))
        } else {
            Button::new("Connect")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLAY)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_connect(&id_connect))
                .build(p.k)
                .key(format!("vpn-profile-connect-{idx}"))
        };

        let mut actions = row()
            .w_full()
            .min_w(0.0)
            .items_center()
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
                    .key(format!("vpn-profile-default-{idx}")),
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
                    .key(format!("vpn-profile-edit-{idx}")),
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
                    .key(format!("vpn-profile-delete-{idx}")),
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

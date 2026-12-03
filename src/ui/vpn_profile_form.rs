//! Interactive VPN profile import/edit form (driver, routing mode, `.ovpn`/`.conf`,
//! 2FA mode, secret bindings for auto-OTP and ephemeral passwords, and split-tunnel domains).

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::field_group;
use crate::vpn_profiles::{VPN_DRIVERS, VPN_MFA_MODES, VPN_ROUTING_MODES};

/// Renders the collapsible import/edit form inside the VPN connections card.
#[must_use]
pub(crate) fn profile_form_section(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.vpn_profile_form;
    let is_edit = form.editing_id.is_some();
    let driver_labels: Vec<&str> = VPN_DRIVERS.iter().map(|(_, label)| *label).collect();
    let routing_labels: Vec<&str> = VPN_ROUTING_MODES.iter().map(|(_, label)| *label).collect();
    let mfa_labels: Vec<&str> = VPN_MFA_MODES.iter().map(|(_, label)| *label).collect();
    let driver_slug = VPN_DRIVERS
        .get(form.driver_idx)
        .map_or("openvpn", |(slug, _)| *slug);
    let routing_slug = VPN_ROUTING_MODES
        .get(form.routing_mode_idx)
        .map_or("split_gateway", |(slug, _)| *slug);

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
    let routing_hint = match routing_slug {
        "proxy_only" => {
            "Zero host kernel route changes (route-nopull); traffic flows via local proxy/gateway only."
        }
        "full_tunnel" => {
            "Explicit opt-in: preserves server redirect-gateway routes (may shadow Tailscale)."
        }
        _ => {
            "Default safe split-tunnel: strips redirect-gateway and IPv6 default routes so Tailscale stays intact."
        }
    };

    let heading = match &form.editing_id {
        Some(id) => format!("Edit VPN profile: {id}"),
        None => "Import or add VPN connection".into(),
    };

    let mut form_col = col()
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
            field_group(
                "Routing isolation mode",
                SegmentedControl::new(&routing_labels, Some(form.routing_mode_idx))
                    .label("VPN routing mode")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.vpn_profile_form.routing_mode_idx = idx;
                    })
                    .build(p.k)
                    .key("vpn-form-routing-mode"),
                p,
            )
            .w_full(),
        )
        .child(
            text(routing_hint)
                .font(p.k.ty.small)
                .color(if routing_slug == "full_tunnel" {
                    p.warning_colors().fg
                } else {
                    p.muted()
                })
                .wrap()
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
                                "Optional static password"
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
                        "OTP secret binding (optional auto-2FA)",
                        TextInput::new(&form.otp_binding_input)
                            .label("VPN OTP secret binding")
                            .placeholder("e.g. work-vpn-otp")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.otp_binding_input)
                            .build(p.k)
                            .key("vpn-form-otp-binding")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Password secret binding (ephemeral)",
                        TextInput::new(&form.password_binding_input)
                            .label("VPN password secret binding")
                            .placeholder("e.g. corp-vpn-password")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| {
                                &mut s.vpn_profile_form.password_binding_input
                            })
                            .build(p.k)
                            .key("vpn-form-password-binding")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        );

    let otp_candidates: Vec<&str> = state
        .secrets
        .bindings
        .iter()
        .filter(|b| b.kind == "otp")
        .map(|b| b.name.as_str())
        .collect();
    if !otp_candidates.is_empty() {
        let mut chips = row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_xs)
            .child(text("Use OTP binding:").font(p.k.ty.small).color(p.muted()));
        for (idx, binding_name) in otp_candidates.into_iter().enumerate() {
            let owned = binding_name.to_owned();
            chips = chips.child(
                Button::new(binding_name)
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.vpn_profile_form.otp_binding_input.text = owned.clone();
                    })
                    .build(p.k)
                    .key(format!("vpn-form-pick-otp-{idx}")),
            );
        }
        form_col = form_col.child(chips);
    }

    form_col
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

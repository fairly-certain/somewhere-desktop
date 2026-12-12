//! Guided VPN profile import/edit form: picker-first secret bindings (OTP & password),
//! plain-English routing isolation modes, and collapsible advanced transport/CIDR fields.

use rune::{El, FileDialogOptions, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{field_group, labelled_switch, warning_banner};
use crate::vpn_profiles::{VPN_DRIVERS, VPN_MFA_MODES, VPN_ROUTING_MODES};

/// Routing mode picker with its hint; full tunnel's consequence shows as a warning callout.
fn routing_mode_field(selected: usize, slug: &str, hint: &str, p: Paint) -> El {
    let routing_labels: Vec<&str> = VPN_ROUTING_MODES.iter().map(|(_, label)| *label).collect();
    let picker = SegmentedControl::new(&routing_labels, Some(selected))
        .label("VPN routing mode")
        .width(None)
        .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
            s.vpn_profile_form.routing_mode_idx = idx;
        })
        .build(p.k)
        .key("vpn-form-routing-mode");
    let field = field_group("Routing mode", picker, p).w_full();
    let note = if slug == "full_tunnel" {
        warning_banner("vpn-form-full-tunnel-warning", hint, p)
    } else {
        text(hint)
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full()
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(field)
        .child(note)
}

/// Renders the collapsible import/edit form inside the VPN connections card.
#[must_use]
pub(crate) fn profile_form_section(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.vpn_profile_form;
    let is_edit = form.editing_id.is_some();
    let driver_labels: Vec<&str> = VPN_DRIVERS.iter().map(|(_, label)| *label).collect();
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
            "Zero host route changes: only tools using the local proxy go through this VPN."
        }
        "full_tunnel" => "Sends all internet traffic through this VPN (may disconnect Tailscale).",
        _ => {
            "Recommended: routes only work traffic through the VPN while keeping Tailscale and regular internet untouched."
        }
    };

    let mut form_col = col()
        .key("vpn-profile-form")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Choose driver, config file, and optional auto-2FA secret.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    labelled_switch(
                        "vpn-form-default-toggle",
                        "Make default",
                        form.make_default,
                        false,
                        |s: &mut AppState| {
                            s.vpn_profile_form.make_default = !s.vpn_profile_form.make_default;
                        },
                        p,
                    )
                    .help("Connect this profile when no profile is named"),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            field_group(
                "VPN protocol",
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
        .child(routing_mode_field(
            form.routing_mode_idx,
            routing_slug,
            routing_hint,
            p,
        ))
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
                        "Config file (.ovpn / .conf path)",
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
                    .grow(1.0),
                )
                .child(
                    Button::new("Browse…")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|_s: &mut AppState, tx: &mut Tx| {
                            let opts = FileDialogOptions {
                                title: "Choose VPN config file".into(),
                                ..FileDialogOptions::default()
                            }
                            .filter("VPN config", &["ovpn", "conf"]);
                            tx.open_file(opts, |s: &mut AppState, res, _tx| {
                                if let Ok(Some(path)) = res {
                                    let p_str = path.to_string_lossy().into_owned();
                                    if s.vpn_profile_form.id_input.text.trim().is_empty()
                                        && let Some(stem) =
                                            path.file_stem().and_then(|st| st.to_str())
                                    {
                                        s.vpn_profile_form.id_input.text =
                                            stem.to_ascii_lowercase();
                                    }
                                    s.vpn_profile_form.config_file_input.text = p_str;
                                }
                            });
                        })
                        .build(p.k)
                        .key("vpn-form-browse-file"),
                ),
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
                            .secure()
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
        );

    // Guided OTP secret binding picker (no free-text guessing!).
    let selected_otp = form.otp_binding_input.text.trim().to_owned();
    let otp_candidates: Vec<&str> = state
        .secrets
        .bindings
        .iter()
        .filter(|b| b.kind == "otp")
        .map(|b| b.name.as_str())
        .collect();
    if otp_candidates.is_empty() {
        form_col = form_col.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Want automatic 2FA codes? Connect 1Password or Bitwarden and bind an OTP item in Settings.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Bind OTP…")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| {
                            s.open_secret_binding_form(
                                Some("work-vpn-otp"),
                                None,
                                None,
                                Some("otp"),
                                None,
                            );
                        })
                        .build(p.k)
                        .key("vpn-form-setup-otp"),
                ),
        );
    } else {
        let mut chips = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_xs)
            .child(
                text("Auto-2FA OTP binding:")
                    .font(p.k.ty.small)
                    .color(p.muted()),
            )
            .child(
                Button::new("Manual prompt")
                    .variant(if selected_otp.is_empty() {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(!live)
                    .on_press(|s: &mut AppState| {
                        s.vpn_profile_form.otp_binding_input.text.clear();
                    })
                    .build(p.k)
                    .key("vpn-form-pick-otp-none"),
            );
        for (idx, binding_name) in otp_candidates.into_iter().enumerate() {
            let active = selected_otp == binding_name;
            let owned = binding_name.to_owned();
            chips = chips.child(
                Button::new(binding_name)
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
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

    // Guided password secret binding picker when non-OTP secrets exist.
    let selected_pw = form.password_binding_input.text.trim().to_owned();
    let pw_candidates: Vec<&str> = state
        .secrets
        .bindings
        .iter()
        .filter(|b| b.kind == "secret" || b.kind == "username_password")
        .map(|b| b.name.as_str())
        .collect();
    if !pw_candidates.is_empty() {
        let mut chips = row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_xs)
            .child(
                text("Password binding:")
                    .font(p.k.ty.small)
                    .color(p.muted()),
            )
            .child(
                Button::new("None")
                    .variant(if selected_pw.is_empty() {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(!live)
                    .on_press(|s: &mut AppState| {
                        s.vpn_profile_form.password_binding_input.text.clear();
                    })
                    .build(p.k)
                    .key("vpn-form-pick-pw-none"),
            );
        for (idx, binding_name) in pw_candidates.into_iter().enumerate() {
            let active = selected_pw == binding_name;
            let owned = binding_name.to_owned();
            chips = chips.child(
                Button::new(binding_name)
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.vpn_profile_form.password_binding_input.text = owned.clone();
                    })
                    .build(p.k)
                    .key(format!("vpn-form-pick-pw-{idx}")),
            );
        }
        form_col = form_col.child(chips);
    }

    form_col = form_col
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
            row().w_full().items_center().gap(METRICS.gap_sm).child(
                Button::new(if form.show_advanced {
                    "Hide advanced options"
                } else {
                    "Advanced options (endpoint, protocol, routes, DNS)"
                })
                .variant(ButtonVariant::Outline)
                .icon(if form.show_advanced {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                })
                .on_press(|s: &mut AppState| {
                    s.vpn_profile_form.show_advanced = !s.vpn_profile_form.show_advanced;
                })
                .build(p.k)
                .key("vpn-form-advanced-toggle"),
            ),
        );

    if form.show_advanced {
        form_col = form_col
            .child(
                field_group(
                    "Or paste raw config content",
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
                    "Private key passphrase (optional)",
                    TextInput::new(&form.passphrase_input)
                        .label("Private key passphrase")
                        .secure()
                        .placeholder("Optional private key passphrase")
                        .width(None)
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.passphrase_input)
                        .build(p.k)
                        .key("vpn-form-passphrase")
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
            );
    }

    form_col
}

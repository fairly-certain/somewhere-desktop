//! Guided code setup lives in the VPN dialog so credentials stay in the current draft.
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::vpn_profiles::{OtpSource, VpnOtpGuide};
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, TextInput};

fn note(label: &str, p: Paint) -> El {
    text(label)
        .font(p.k.ty.small)
        .color(p.muted())
        .wrap()
        .w_full()
}

pub(super) fn guide(state: &AppState, p: Paint) -> El {
    let form = &state.vpn_profile_form;
    let selected = form.otp_binding_input.text.trim();
    let live = state.is_live();
    let mut choices = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs);
    for (key, label, source) in [
        ("vpn-form-pick-otp-none", "Enter manually", None),
        ("vpn-otp-desktop", "1Password app", Some(OtpSource::Desktop)),
        (
            "vpn-otp-service",
            "Service account",
            Some(OtpSource::Service),
        ),
    ] {
        let active = selected.is_empty() && form.otp_guide.as_ref().map(|g| g.source) == source;
        choices = choices.child(
            Button::new(label)
                .variant(if active {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.select_vpn_code_source(source))
                .build(p.k)
                .key(key),
        );
    }
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            text("How should Somewhere get verification codes?")
                .font(p.k.ty.ui_medium)
                .color(p.text()),
        )
        .child(choices);
    if let Some(setup) = &form.otp_guide {
        body = body.child(link_item(state, setup, p));
        if let Some(error) = &state.last_error {
            body = body.child(note(error, p));
        }
    } else if selected.is_empty() {
        body = body.child(note(
            "If the VPN requests a code, enter it when prompted.",
            p,
        ));
    }
    let mut saved = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs);
    let mut any = false;
    for (idx, b) in state
        .secrets
        .bindings
        .iter()
        .filter(|b| b.kind == "otp")
        .enumerate()
    {
        if form.otp_guide.as_ref().and_then(|g| g.binding.as_ref()) == Some(&b.name) {
            continue;
        }
        any = true;
        let name = b.name.clone();
        saved = saved.child(
            Button::new(&b.name)
                .variant(if selected == b.name {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!live || b.policy == "deny")
                .on_press(move |s: &mut AppState| {
                    s.select_vpn_code_source(None);
                    s.vpn_profile_form.otp_binding_input.text = name.clone();
                })
                .build(p.k)
                .key(format!("vpn-form-pick-otp-{idx}")),
        );
    }
    if any {
        body = body
            .child(note("Or use a saved code source", p))
            .child(saved);
    }
    if !selected.is_empty() {
        body = body.child(verify(state, selected, p));
    }
    body
}

fn verify(state: &AppState, name: &str, p: Paint) -> El {
    let owned = name.to_owned();
    let status = state
        .secrets
        .test_results
        .get(name)
        .map_or("Check that Somewhere can retrieve a code.", |r| {
            r.detail.as_str()
        });
    row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Verify code access")
                .variant(ButtonVariant::Outline)
                .disabled(!state.is_live())
                .on_press(move |s: &mut AppState| {
                    s.secrets.test_results.remove(&owned);
                    s.submit_secret_test(&owned);
                })
                .build(p.k)
                .key("vpn-otp-verify"),
        )
        .child(note(status, p).min_w(0.0).grow(1.0))
}

fn link_item(state: &AppState, guide: &VpnOtpGuide, p: Paint) -> El {
    let provider = guide.source.provider();
    let live = state.is_live();
    let form = &state.vpn_profile_form;
    let hint = match guide.source {
        OtpSource::Desktop => {
            "Install the 1Password CLI and enable Settings → Developer → Integrate with 1Password CLI. Approve access on this computer when asked."
        }
        OtpSource::Service => {
            "For unattended access, install the 1Password CLI and give swd OP_SERVICE_ACCOUNT_TOKEN for an approved, restricted vault. Keep the token out of this form."
        }
    };
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(note(hint, p));
    let Some(pr) = state.secrets.providers.iter().find(|pr| pr.id == provider) else {
        return body.child(
            Button::new("Connect 1Password")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.link_vpn_otp())
                .build(p.k)
                .key("vpn-otp-connect"),
        );
    };
    if !pr.is_ready() || pr.kind != "1password" {
        return body
            .child(note(
                pr.remediation
                    .as_deref()
                    .unwrap_or("Check the provider in Secrets."),
                p,
            ))
            .child(
                Button::new("Check again")
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_secrets_observe())
                    .build(p.k)
                    .key("vpn-otp-refresh"),
            );
    }
    if let Some(name) = &guide.binding {
        let linked = state.secrets.bindings.iter().any(|b| {
            b.name == *name
                && b.provider == provider
                && b.kind == "otp"
                && b.policy == "allow"
                && b.item == form.otp_item.text.trim()
        });
        if linked {
            body = body
                .child(note(
                    &format!("Linked {name}. Verify access before saving the VPN."),
                    p,
                ))
                .child(verify(state, name, p));
        } else {
            body = body.child(note(
                "Waiting for the saved item. If the request failed, edit the item and retry.",
                p,
            ));
        }
        return body.child(
            Button::new("Edit item")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| {
                    if let Some(g) = &mut s.vpn_profile_form.otp_guide {
                        g.binding = None;
                    }
                })
                .build(p.k)
                .key("vpn-otp-back"),
        );
    }
    let instructions = "Choose the login that generates your VPN codes. Allowing access saves this link in Secrets, even if you cancel the VPN setup.";
    body.child(note(instructions, p))
        .child(
            TextInput::new(&form.otp_vault)
                .label("1Password vault")
                .placeholder("Vault name or ID")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.otp_vault)
                .build(p.k)
                .key("vpn-otp-vault")
                .w_full(),
        )
        .child(
            TextInput::new(&form.otp_item)
                .label("VPN login item")
                .placeholder("Login title or ID")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.vpn_profile_form.otp_item)
                .build(p.k)
                .key("vpn-otp-item")
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Browse items")
                        .disabled(!live || !pr.list_items)
                        .on_press(move |s: &mut AppState| {
                            s.secrets.discovery.items.clear();
                            s.submit_secret_provider_items(provider);
                        })
                        .build(p.k)
                        .key("vpn-otp-browse"),
                )
                .child(
                    Button::new("Allow automatic codes")
                        .variant(ButtonVariant::Contrast)
                        .disabled(
                            !live
                                || form.otp_vault.text.trim().is_empty()
                                || form.otp_item.text.trim().is_empty(),
                        )
                        .on_press(|s: &mut AppState| s.link_vpn_otp())
                        .build(p.k)
                        .key("vpn-otp-allow"),
                ),
        )
}

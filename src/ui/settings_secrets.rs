//! Dedicated Secrets section: Password-Manager Vaults (providers) and Saved Secrets (bindings)
//! with "Used by" cross-references, purpose templates, and plain-English recovery guidance.
//!
//! Desktop never reads, displays, or stores raw secret values.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::errors::strip_cli_prefix;
use crate::platform::HostOs;
use crate::secrets::SecretProviderItem;
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, neutral_badge, status_pill};

fn provider_state_pill(pr: &SecretProviderItem, live: bool, p: Paint) -> El {
    if !live {
        return neutral_badge("Cached", p);
    }
    match pr.state.as_str() {
        "ready" => status_pill("Ready", p.success_colors(), p),
        "locked" => status_pill("Locked", p.warning_colors(), p),
        "unauthenticated" => status_pill("Needs setup", p.warning_colors(), p),
        "missing_cli" => status_pill("CLI missing", p.warning_colors(), p),
        "unsupported" => neutral_badge("Unsupported", p),
        _ => status_pill("Attention", p.danger_colors(), p),
    }
}

fn binding_used_by(state: &AppState, binding_name: &str) -> Vec<String> {
    let mut users = Vec::new();
    for prof in &state.vpn_profiles {
        if prof.otp_binding.as_deref() == Some(binding_name) {
            users.push(format!("VPN: {} (2FA)", prof.id));
        }
        if prof.password_binding.as_deref() == Some(binding_name) {
            users.push(format!("VPN: {} (password)", prof.id));
        }
    }
    if state.vpn_gateway.placement != "off"
        && state.vpn_gateway.oauth_binding_input.text.trim() == binding_name
    {
        users.push("Tailscale Split DNS".into());
    }
    for pack in &state.vpn_packs {
        if pack
            .recommended_bindings
            .iter()
            .any(|r| r.name == binding_name)
        {
            users.push(format!("Pack: {}", pack.bundle));
        }
    }
    users
}

/// Renders the dedicated **Secrets** page (Vaults + Saved Secrets + trust statement).
#[must_use]
pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let trust_bar = row()
        .key("secrets-trust-banner")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.md)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
        .child(
            text("Somewhere stores logical pointers only — your passwords, OTP seeds, and API keys stay inside your password manager.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(trust_bar)
        .child(providers_card(state, p))
        .child(bindings_card(state, p))
}

/// Renders the Vaults (Secret Providers) card with OS-aware 1-click Quick Connect & Retry.
#[must_use]
pub(crate) fn providers_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let ready_count = state
        .secrets
        .providers
        .iter()
        .filter(|pr| pr.is_ready())
        .count();
    let has_ready_kind = |kind: &str| {
        state
            .secrets
            .providers
            .iter()
            .any(|pr| pr.kind == kind && pr.is_ready())
    };
    let has_unhealthy_kind = |kind: &str| {
        state
            .secrets
            .providers
            .iter()
            .any(|pr| pr.kind == kind && !pr.is_ready())
    };

    let mut toolbar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm);
    if !has_ready_kind("1password") {
        let label = match (state.capabilities.os, has_unhealthy_kind("1password")) {
            (HostOs::MacOs, true) => "Reconnect 1Password",
            (HostOs::MacOs, false) => "Connect 1Password (Touch ID)",
            (_, true) => "Reconnect 1Password",
            (_, false) => "Connect 1Password",
        };
        toolbar = toolbar.child(
            Button::new(label)
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.quick_connect_secret_provider("1password"))
                .build(p.k)
                .key("secrets-quick-connect-1password"),
        );
    }
    match state.capabilities.os {
        HostOs::MacOs if !has_ready_kind("keychain") => {
            toolbar = toolbar.child(
                Button::new("Connect macOS Keychain")
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::PLUS)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.quick_connect_secret_provider("keychain"))
                    .build(p.k)
                    .key("secrets-quick-connect-keychain"),
            );
        }
        HostOs::Linux if !has_ready_kind("secret-service") => {
            toolbar = toolbar.child(
                Button::new("Connect System Keyring")
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::PLUS)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.quick_connect_secret_provider("secret-service"))
                    .build(p.k)
                    .key("secrets-quick-connect-keyring"),
            );
        }
        _ => {}
    }
    toolbar = toolbar
        .child(
            Button::new("Add custom…")
                .variant(ButtonVariant::Outline)
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.open_secret_provider_form())
                .build(p.k)
                .key("secrets-provider-add-open"),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_secrets_observe())
                .build(p.k)
                .key("secrets-providers-refresh"),
        );

    let mut box_el = card(p)
        .key("settings-secrets-providers-card")
        .child(
            row()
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
                        .child(text("Vaults").font(p.card_title()).color(p.text()))
                        .child(
                            text("Connect a password manager or OS keyring in one click. Somewhere checks live health without reading secret values.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(neutral_badge(
                    &format!("{ready_count}/{} ready", state.secrets.providers.len()),
                    p,
                )),
        )
        .child(toolbar)
        .child(Divider::horizontal().build(p.k));

    if state.secrets.providers.is_empty() {
        box_el = box_el.child(
            text("No vaults connected yet. Click a quick-connect button above to link 1Password or your system keyring automatically.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        for (idx, pr) in state.secrets.providers.iter().enumerate() {
            let mut badges = row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(text(&pr.id).font(p.k.ty.ui_medium).color(p.text()))
                .child(neutral_badge(pr.kind_label(), p))
                .child(provider_state_pill(pr, live, p));
            if let Some(ref vault) = pr.vault {
                badges = badges.child(neutral_badge(&format!("vault:{vault}"), p));
            }
            if pr.supports_otp {
                badges = badges.child(neutral_badge("2FA / OTP", p));
            }
            if pr.biometric && state.capabilities.os == HostOs::MacOs {
                badges = badges.child(neutral_badge("Touch ID", p));
            }

            let mut info = col().grow(1.0).min_w(200.0).gap(4.0).child(badges);
            if let Some(ref rem) = pr.remediation {
                info = info.child(
                    text(rem)
                        .font(p.k.ty.small_medium)
                        .color(p.warning_colors().fg)
                        .wrap()
                        .w_full(),
                );
            } else if !pr.is_ready() {
                info = info.child(
                    text(match pr.kind.as_str() {
                        "1password" => "Open 1Password → Settings → Developer → enable \"Integrate with 1Password CLI\", then click Refresh.",
                        "bitwarden" => "Unlock Bitwarden CLI and click Refresh.",
                        "keychain" => "Unlock macOS login Keychain and click Refresh.",
                        _ => "Check vault configuration or click Edit to adjust settings.",
                    })
                    .font(p.k.ty.small_medium)
                    .color(p.warning_colors().fg)
                    .wrap()
                    .w_full(),
                );
            }
            if let Some(ref detail) = pr.detail {
                let clean = strip_cli_prefix(detail);
                if !clean.is_empty() {
                    info = info.child(
                        text(clean)
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    );
                }
            }

            let id_browse = pr.id.clone();
            let id_del = pr.id.clone();
            let pr_edit = pr.clone();
            let mut actions = row().items_center().flex_wrap().gap(METRICS.gap_xs);
            if pr.list_items {
                actions = actions.child(
                    Button::new("Browse items")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live || !pr.is_ready())
                        .on_press(move |s: &mut AppState| {
                            s.submit_secret_provider_items(&id_browse)
                        })
                        .build(p.k)
                        .key(format!("secrets-provider-browse-{idx}")),
                );
            }
            actions = actions
                .child(
                    Button::new("Edit")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            s.open_edit_secret_provider_form(&pr_edit)
                        })
                        .build(p.k)
                        .key(format!("secrets-provider-edit-{idx}")),
                )
                .child(
                    Button::new("Remove")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::TRASH)
                        .disabled(!live)
                        .on_press(move |s: &mut AppState| {
                            s.confirm_action =
                                Some(ConfirmAction::DeleteSecretProvider(id_del.clone()));
                        })
                        .build(p.k)
                        .key(format!("secrets-provider-delete-{idx}")),
                );

            let row_el = row()
                .key(format!("secrets-provider-row-{idx}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .padding(METRICS.gap_sm)
                .radius(p.k.radius.sm)
                .fill(p.bg_subtle())
                .border(1.0, p.border())
                .child(info)
                .child(actions);

            box_el = box_el.child(row_el);
        }
    }

    box_el
}

/// Renders the Saved Secrets (Named Bindings) card with purpose templates & "Used by" links.
#[must_use]
pub(crate) fn bindings_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let has_providers = !state.secrets.providers.is_empty();

    let toolbar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Save a secret")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    s.open_secret_binding_form(None, None, None, None, None);
                })
                .build(p.k)
                .key("secrets-binding-add-open"),
        )
        .child(
            Button::new("+ VPN 2FA / OTP")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    s.open_secret_binding_form(Some("work-vpn-otp"), None, None, Some("otp"), None);
                })
                .build(p.k)
                .key("secrets-template-vpn-otp"),
        )
        .child(
            Button::new("+ Tailscale OAuth")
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
                .key("secrets-template-tailscale-oauth"),
        );

    let mut box_el = card(p)
        .key("settings-secrets-bindings-card")
        .child(
            row()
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
                        .child(text("Saved secrets").font(p.card_title()).color(p.text()))
                        .child(
                            text("Logical pointers linking a friendly name (like work-vpn-otp or tailscale-dns-oauth) to an item in a connected vault.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(neutral_badge(
                    &format!("{} saved", state.secrets.bindings.len()),
                    p,
                )),
        )
        .child(toolbar)
        .child(Divider::horizontal().build(p.k));

    if state.secrets.bindings.is_empty() {
        box_el = box_el.child(
            text(if has_providers {
                "No saved secrets yet. Pick a template above (like + VPN 2FA / OTP or + Tailscale OAuth) or click Save a secret."
            } else {
                "Connect a vault above (such as 1Password or Keychain), then save secrets for VPN 2FA or Tailscale Split DNS."
            })
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        );
    } else {
        for (idx, b) in state.secrets.bindings.iter().enumerate() {
            let name_test = b.name.clone();
            let name_del = b.name.clone();
            let used_by = binding_used_by(state, &b.name);
            let mut badges = row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(text(&b.name).font(p.k.ty.mono).color(p.text()))
                .child(neutral_badge(b.kind_label(), p))
                .child(neutral_badge(&b.provider, p));
            for usage in &used_by {
                badges = badges.child(status_pill(usage, p.info_colors(), p));
            }
            if let Some(badge) = state.secrets.test_results.get(&b.name) {
                badges = badges.child(status_pill(
                    &badge.detail,
                    if badge.ok {
                        p.success_colors()
                    } else {
                        p.danger_colors()
                    },
                    p,
                ));
            }
            let target_desc = match &b.field {
                Some(f) => format!("Item: {} · field: {f}", b.item),
                None => format!("Item: {}", b.item),
            };
            box_el = box_el.child(
                row()
                    .key(format!("secrets-binding-row-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .padding(METRICS.gap_sm)
                    .radius(p.k.radius.sm)
                    .fill(p.bg_subtle())
                    .border(1.0, p.border())
                    .child(
                        col().grow(1.0).min_w(200.0).gap(2.0).child(badges).child(
                            text(target_desc)
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                    )
                    .child(
                        row()
                            .items_center()
                            .flex_wrap()
                            .gap(METRICS.gap_xs)
                            .child(
                                Button::new("Verify")
                                    .variant(ButtonVariant::Outline)
                                    .disabled(!live)
                                    .on_press(move |s: &mut AppState| {
                                        s.submit_secret_test(&name_test);
                                    })
                                    .build(p.k)
                                    .key(format!("secrets-binding-test-{idx}")),
                            )
                            .child(
                                Button::new("Unbind")
                                    .variant(ButtonVariant::Outline)
                                    .icon(&icons::TRASH)
                                    .disabled(!live)
                                    .on_press(move |s: &mut AppState| {
                                        s.confirm_action =
                                            Some(ConfirmAction::UnbindSecret(name_del.clone()));
                                    })
                                    .build(p.k)
                                    .key(format!("secrets-binding-delete-{idx}")),
                            ),
                    ),
            );
        }
    }

    box_el
}

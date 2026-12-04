//! Settings cards for pluggable password-manager / secret providers and named secret bindings.
//!
//! Offers 1-click Quick Connect presets tailored to the host OS (no manual slug entry required),
//! live provider health, non-secret item discovery, and binding policy controls.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::{format_count, format_status_pill};
use crate::platform::HostOs;
use crate::secrets::SecretProviderItem;
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::settings_secrets_forms::{binding_form, discovery_drawer, provider_form};
use crate::ui::shared::{card, neutral_badge, status_pill};

fn provider_state_pill(prov: &SecretProviderItem, live: bool, p: Paint) -> El {
    if !live {
        return neutral_badge("Cached", p);
    }
    match prov.state.as_str() {
        "ready" => status_pill("Ready", p.success_colors(), p),
        "locked" => status_pill("Locked", p.warning_colors(), p),
        "unauthenticated" => status_pill("Sign in", p.warning_colors(), p),
        "missing_cli" => status_pill("Missing CLI", p.danger_colors(), p),
        "unsupported" => neutral_badge("Unsupported", p),
        other => status_pill(&format_status_pill(other), p.danger_colors(), p),
    }
}

/// Renders the pluggable Secret Providers card for Settings.
#[must_use]
pub(crate) fn providers_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let ready = state
        .secrets
        .providers
        .iter()
        .filter(|pr| pr.is_ready())
        .count();
    let has_kind = |k: &str| state.secrets.providers.iter().any(|pr| pr.kind == k);

    let mut toolbar = row().w_full().min_w(0.0).items_center().gap(METRICS.gap_sm);
    if !has_kind("1password") {
        toolbar = toolbar.child(
            Button::new(if state.capabilities.os == HostOs::MacOs {
                "Connect 1Password (Touch ID)"
            } else {
                "Connect 1Password"
            })
            .variant(ButtonVariant::Contrast)
            .icon(&icons::PLUS)
            .disabled(!live)
            .on_press(|s: &mut AppState| s.quick_connect_secret_provider("1password"))
            .build(p.k)
            .key("secrets-quick-connect-1password"),
        );
    }
    if state.capabilities.os == HostOs::MacOs && !has_kind("keychain") {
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
    if state.capabilities.os == HostOs::Linux && !has_kind("secret-service") {
        toolbar = toolbar.child(
            Button::new("Connect System Keyring")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.quick_connect_secret_provider("secret-service"))
                .build(p.k)
                .key("secrets-quick-connect-secret-service"),
        );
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
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Secret providers")
                                .font(p.card_title())
                                .color(p.text()),
                        )
                        .child(
                            text("Connect a password manager or your OS keychain in one click. Secret values stay in your vault and are only resolved inside swd when needed.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(status_pill(
                    &format!("{ready}/{} ready", state.secrets.providers.len()),
                    if ready > 0 {
                        p.success_colors()
                    } else {
                        p.info_colors()
                    },
                    p,
                )),
        )
        .child(toolbar)
        .child(Divider::horizontal().build(p.k));

    if state.secrets.provider_form.open {
        box_el = box_el.child(provider_form(state, p));
    }
    if let Some(drawer) = discovery_drawer(state, p) {
        box_el = box_el.child(drawer);
    }

    if state.secrets.providers.is_empty() {
        return box_el.child(
            text("No secret providers connected yet. Click a quick-connect button above to use 1Password or your built-in OS keychain with zero manual setup.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    for (idx, prov) in state.secrets.providers.iter().enumerate() {
        let mut badges = row()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(text(&prov.id).font(p.k.ty.mono).color(p.text()))
            .child(neutral_badge(prov.kind_label(), p))
            .child(provider_state_pill(prov, live, p));
        if prov.supports_otp {
            badges = badges.child(neutral_badge("OTP", p));
        }
        if prov.biometric {
            badges = badges.child(neutral_badge("Biometric", p));
        }

        let mut meta = Vec::new();
        if let Some(v) = &prov.vault {
            meta.push(format!("vault: {v}"));
        }
        if let Some(d) = &prov.detail {
            meta.push(d.clone());
        }
        let id_discover = prov.id.clone();
        let id_delete = prov.id.clone();
        let mut actions = row().items_center().gap(METRICS.gap_sm);
        if prov.list_items {
            actions = actions.child(
                Button::new("Browse items")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_secret_provider_items(&id_discover))
                    .build(p.k)
                    .key(format!("secrets-provider-discover-{idx}")),
            );
        }
        actions = actions.child(
            Button::new("Remove")
                .variant(ButtonVariant::Outline)
                .icon(&icons::TRASH)
                .disabled(!live)
                .on_press(move |s: &mut AppState| {
                    s.confirm_action = Some(ConfirmAction::DeleteSecretProvider(id_delete.clone()));
                })
                .build(p.k)
                .key(format!("secrets-provider-delete-{idx}")),
        );

        let mut item_col = col()
            .w_full()
            .min_w(0.0)
            .py(METRICS.gap_xs)
            .gap(METRICS.gap_xs)
            .child(badges);
        if !meta.is_empty() {
            item_col = item_col.child(
                text(meta.join(" · "))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
        if let Some(rem) = &prov.remediation {
            item_col = item_col.child(
                text(rem)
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

/// Renders the Named Secret Bindings card for Settings.
#[must_use]
pub(crate) fn bindings_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let has_providers = !state.secrets.providers.is_empty();
    let mut box_el = card(p)
        .key("settings-secrets-bindings-card")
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
                            text("Named secret bindings")
                                .font(p.card_title())
                                .color(p.text()),
                        )
                        .child(
                            text("Give vault items a short logical name (like work-vpn-otp) so VPN auto-2FA, Split DNS, and agents can use them safely without seeing secret values.")
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(neutral_badge(
                    &format_count(state.secrets.bindings.len() as u64, "binding", "bindings"),
                    p,
                )),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Bind secret")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::PLUS)
                        .disabled(!live || !has_providers)
                        .on_press(|s: &mut AppState| {
                            s.open_secret_binding_form(None, None, None, None, None);
                        })
                        .build(p.k)
                        .key("secrets-binding-add-open"),
                ),
        )
        .child(Divider::horizontal().build(p.k));

    if state.secrets.binding_form.open {
        box_el = box_el.child(binding_form(state, p));
    }

    if state.secrets.bindings.is_empty() {
        let hint = if has_providers {
            "No bindings yet. Click Bind secret (or Browse items on a provider above) to link an OTP code or token."
        } else {
            "Connect a secret provider above first, then bind OTP codes or tokens here."
        };
        return box_el.child(
            text(hint)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    for (idx, binding) in state.secrets.bindings.iter().enumerate() {
        let policy_pill = match binding.policy.as_str() {
            "allow" => status_pill("Allow auto", p.success_colors(), p),
            "deny" => status_pill("Blocked", p.danger_colors(), p),
            _ => status_pill("Ask each time", p.warning_colors(), p),
        };
        let mut badges = row()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(text(&binding.name).font(p.k.ty.mono).color(p.text()))
            .child(neutral_badge(binding.kind_label(), p))
            .child(policy_pill);
        if let Some(badge) = state.secrets.test_results.get(&binding.name) {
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

        let mut target = format!("{} → {}", binding.provider, binding.item);
        if let Some(f) = &binding.field {
            target.push_str(&format!(" ({f})"));
        }
        let name_test = binding.name.clone();
        let name_unbind = binding.name.clone();
        let actions = row()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Verify")
                    .variant(ButtonVariant::Neutral)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_secret_test(&name_test))
                    .build(p.k)
                    .key(format!("secrets-binding-test-{idx}")),
            )
            .child(
                Button::new("Unbind")
                    .variant(ButtonVariant::Outline)
                    .icon(&icons::TRASH)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.confirm_action = Some(ConfirmAction::UnbindSecret(name_unbind.clone()));
                    })
                    .build(p.k)
                    .key(format!("secrets-binding-unbind-{idx}")),
            );

        box_el = box_el.child(
            col()
                .w_full()
                .min_w(0.0)
                .py(METRICS.gap_xs)
                .gap(METRICS.gap_xs)
                .child(badges)
                .child(
                    text(target)
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                )
                .child(actions),
        );
    }

    box_el
}

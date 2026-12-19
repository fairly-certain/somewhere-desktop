//! Centered modal Dialogs for Secrets: Add/Edit Vault, Save a Secret, and Browse Vault Items.
//!
//! Opens cleanly over ANY section (Secrets, VPN, Routing) without switching tabs or shifting layout.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, SegmentedControl, TextInput};

use crate::platform::HostOs;
use crate::secrets::{
    SECRET_AUTH_MODES, SECRET_BINDING_KINDS, SECRET_POLICIES, SECRET_PROVIDER_KINDS,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::field_group;

fn kind_guidance(kind: &str, os: HostOs) -> &'static str {
    match kind {
        "1password" => match os {
            HostOs::MacOs => {
                "Connects to 1Password via the `op` CLI and Touch ID / Desktop app integration. Leave optional fields blank unless you want to restrict a specific vault or account."
            }
            _ => {
                "Connects to 1Password via the `op` CLI. Enable CLI integration in 1Password → Settings → Developer, or use a service account."
            }
        },
        "bitwarden" => {
            "Connects to Bitwarden via the `bw` CLI. Unlock Bitwarden before verifying secrets."
        }
        "keychain" => {
            "Uses your built-in macOS login Keychain directly — no vault, folder, or account setup needed."
        }
        "secret-service" => {
            "Uses your Linux desktop keyring (GNOME Keyring / KWallet via `secret-tool`) directly — no extra setup needed."
        }
        "env-file" => {
            "Reads KEY=VALUE pairs from a private 0600 file on this machine (default ~/.config/somewhere/secrets.env)."
        }
        _ => "Configure how Somewhere connects to this secret provider.",
    }
}

pub(crate) fn provider_form_body(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.secrets.provider_form;
    let is_macos = state.capabilities.os == HostOs::MacOs;
    let visible_kinds: Vec<(usize, &str, &str)> = SECRET_PROVIDER_KINDS
        .iter()
        .enumerate()
        .filter(|(_, (slug, _))| is_macos || *slug != "keychain")
        .map(|(i, (slug, label))| (i, *slug, *label))
        .collect();
    let kind_labels: Vec<&str> = visible_kinds.iter().map(|(_, _, l)| *l).collect();
    let visible_kind_idx = visible_kinds
        .iter()
        .position(|(orig_i, _, _)| *orig_i == form.kind_idx);
    let kind_indices: Vec<usize> = visible_kinds.iter().map(|(i, _, _)| *i).collect();
    let kind_slug = SECRET_PROVIDER_KINDS
        .get(form.kind_idx)
        .map_or("1password", |(s, _)| *s);
    let auth_labels: Vec<&str> = SECRET_AUTH_MODES
        .iter()
        .map(|(slug, l)| {
            if *slug == "desktop-biometric" && state.capabilities.os != HostOs::MacOs {
                "Desktop app"
            } else {
                *l
            }
        })
        .collect();

    let mut form_col = col()
        .key("secrets-provider-form")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            field_group(
                "Password manager / keyring",
                SegmentedControl::new(&kind_labels, visible_kind_idx)
                    .label("Secret provider kind")
                    .width(None)
                    .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        if let Some(&orig) = kind_indices.get(idx) {
                            s.select_secret_provider_kind(orig);
                        }
                    })
                    .build(p.k)
                    .key("secrets-provider-form-kind"),
                p,
            )
            .w_full(),
        )
        .child(
            text(kind_guidance(kind_slug, state.capabilities.os))
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            field_group(
                "Short label (used to identify this vault)",
                TextInput::new(&form.id_input)
                    .label("Vault label")
                    .placeholder("e.g. 1password, keychain")
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.id_input)
                    .build(p.k)
                    .key("secrets-provider-form-id")
                    .w_full(),
                p,
            )
            .w_full(),
        );

    match kind_slug {
        "1password" => {
            form_col = form_col
                .child(
                    field_group(
                        "Unlock method",
                        SegmentedControl::new(&auth_labels, Some(form.auth_mode_idx))
                            .label("1Password unlock method")
                            .width(None)
                            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                                s.secrets.provider_form.auth_mode_idx = idx;
                            })
                            .build(p.k)
                            .key("secrets-provider-form-auth"),
                        p,
                    )
                    .w_full(),
                )
                .child(
                    field_group(
                        "Optional default vault (leave blank to search all vaults)",
                        TextInput::new(&form.vault_input)
                            .label("1Password vault name")
                            .placeholder("e.g. Work, Personal (optional)")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.vault_input)
                            .build(p.k)
                            .key("secrets-provider-form-vault")
                            .w_full(),
                        p,
                    )
                    .w_full(),
                )
                .child(
                    field_group(
                        "Optional account shorthand or sign-in URL (multi-account only)",
                        TextInput::new(&form.account_input)
                            .label("1Password account")
                            .placeholder(
                                "e.g. my.1password.com (leave blank if you have one account)",
                            )
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.account_input)
                            .build(p.k)
                            .key("secrets-provider-form-account")
                            .w_full(),
                        p,
                    )
                    .w_full(),
                );
        }
        "bitwarden" => {
            form_col = form_col.child(
                field_group(
                    "Unlock method",
                    SegmentedControl::new(&auth_labels, Some(form.auth_mode_idx))
                        .label("Bitwarden unlock method")
                        .width(None)
                        .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                            s.secrets.provider_form.auth_mode_idx = idx;
                        })
                        .build(p.k)
                        .key("secrets-provider-form-auth"),
                    p,
                )
                .w_full(),
            );
        }
        "env-file" => {
            form_col = form_col.child(
                field_group(
                    "Private 0600 file path",
                    TextInput::new(&form.path_input)
                        .label("Env file path")
                        .placeholder("~/.config/somewhere/secrets.env")
                        .width(None)
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.path_input)
                        .build(p.k)
                        .key("secrets-provider-form-path")
                        .w_full(),
                    p,
                )
                .w_full(),
            );
        }
        _ => {}
    }

    form_col.child(
        row()
            .w_full()
            .justify_end()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| {
                        s.secrets.provider_form.open = false;
                        s.clear_error();
                    })
                    .build(p.k)
                    .key("secrets-provider-form-cancel"),
            )
            .child(
                Button::new("Connect vault")
                    .variant(ButtonVariant::Contrast)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_secret_provider_upsert())
                    .build(p.k)
                    .key("secrets-provider-form-save"),
            ),
    )
}

pub(crate) fn binding_form_body(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.secrets.binding_form;
    let kind_labels: Vec<&str> = SECRET_BINDING_KINDS.iter().map(|(_, l)| *l).collect();
    let policy_labels: Vec<&str> = SECRET_POLICIES.iter().map(|(_, l)| *l).collect();
    let kind_slug = SECRET_BINDING_KINDS
        .get(form.kind_idx)
        .map_or("secret", |(s, _)| *s);
    let selected_provider = form.provider_input.text.trim().to_owned();
    let provider_obj = state
        .secrets
        .providers
        .iter()
        .find(|pr| pr.id == selected_provider);
    let selected_kind = provider_obj.map_or("1password", |pr| pr.kind.as_str());
    let selected_supports_browse = provider_obj.is_some_and(|pr| pr.list_items && pr.is_ready());

    // If no vaults are connected yet, offer 1-click Quick Connect right inside the dialog!
    if state.secrets.providers.is_empty() {
        let mut quick_row = row()
            .w_full()
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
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
                .key("secrets-binding-quick-1password"),
            );
        if state.capabilities.os == HostOs::MacOs {
            quick_row = quick_row.child(
                Button::new("Connect macOS Keychain")
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::PLUS)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.quick_connect_secret_provider("keychain"))
                    .build(p.k)
                    .key("secrets-binding-quick-keychain"),
            );
        }
        return col()
            .key("secrets-binding-form")
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_sm)
            .child(
                text("Connect a password manager or keyring first so Somewhere knows where to read this secret:")
                    .font(p.k.ty.ui)
                    .color(p.text())
                    .wrap()
                    .w_full(),
            )
            .child(quick_row)
            .child(
                row().w_full().justify_end().child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.secrets.binding_form.open = false;
                            s.clear_error();
                        })
                        .build(p.k)
                        .key("secrets-binding-form-cancel"),
                ),
            );
    }

    let prov_ids: Vec<String> = state
        .secrets
        .providers
        .iter()
        .map(|pr| pr.id.clone())
        .collect();
    let prov_refs: Vec<&str> = prov_ids.iter().map(String::as_str).collect();
    let selected_idx = prov_ids
        .iter()
        .position(|id| id == &selected_provider)
        .unwrap_or(0);
    let ids_for_pick = prov_ids.clone();

    let (item_label, item_placeholder) = match selected_kind {
        "keychain" => ("Keychain service name", "e.g. somewhere-tailscale-oauth"),
        "secret-service" => ("Keyring service name", "e.g. somewhere-api-token"),
        "env-file" => ("Environment variable name", "e.g. TAILSCALE_OAUTH_SECRET"),
        _ => (
            "Vault item title or ID",
            "e.g. Corp OpenVPN or Tailscale OAuth",
        ),
    };

    let mut form_col = col()
        .key("secrets-binding-form")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            field_group(
                "Vault",
                SegmentedControl::new(&prov_refs, Some(selected_idx))
                    .label("Select vault")
                    .width(None)
                    .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        if let Some(id) = ids_for_pick.get(idx) {
                            s.secrets.binding_form.provider_input.text = id.clone();
                        }
                    })
                    .build(p.k)
                    .key("secrets-binding-form-provider-picker"),
                p,
            )
            .w_full(),
        )
        .child(
            field_group(
                "Friendly name (referenced by VPNs and Split DNS)",
                TextInput::new(&form.name_input)
                    .label("Secret name")
                    .placeholder("e.g. work-vpn-otp or tailscale-dns-oauth")
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.secrets.binding_form.name_input)
                    .build(p.k)
                    .key("secrets-binding-form-name")
                    .w_full(),
                p,
            )
            .w_full(),
        )
        .child(
            field_group(
                "What kind of secret is this?",
                SegmentedControl::new(&kind_labels, Some(form.kind_idx))
                    .label("Secret kind")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.secrets.binding_form.kind_idx = idx;
                    })
                    .build(p.k)
                    .key("secrets-binding-form-kind"),
                p,
            )
            .w_full(),
        );

    let mut item_row = row()
        .w_full()
        .min_w(0.0)
        .items_end()
        .gap(METRICS.gap_sm)
        .child(
            field_group(
                item_label,
                TextInput::new(&form.item_input)
                    .label(item_label)
                    .placeholder(item_placeholder)
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.secrets.binding_form.item_input)
                    .build(p.k)
                    .key("secrets-binding-form-item")
                    .w_full(),
                p,
            )
            .grow(1.0),
        );
    if selected_supports_browse {
        let browse_id = selected_provider.clone();
        item_row = item_row.child(
            Button::new("Browse items")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_secret_provider_items(&browse_id))
                .build(p.k)
                .key("secrets-binding-form-browse"),
        );
    }
    form_col = form_col.child(item_row);

    if kind_slug == "username_password" && !matches!(selected_kind, "keychain" | "env-file") {
        let is_oauth =
            form.name_input.text.contains("tailscale") || form.name_input.text.contains("oauth");
        if is_oauth {
            form_col = form_col.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .child(
                        text("Create a Tailscale OAuth client with DNS: Write scope and save it in your vault (API Credential or Login).")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        Button::new("Tailscale OAuth console ↗")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                crate::ingress::open_validated_url(
                                    s,
                                    tx,
                                    crate::ui::vpn_gateway::TAILSCALE_OAUTH_CONSOLE_URL,
                                );
                            })
                            .build(p.k)
                            .key("secrets-binding-open-tailscale-oauth"),
                    ),
            );
        }
        form_col = form_col.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        if is_oauth {
                            "Client ID field (optional)"
                        } else {
                            "Username field (optional)"
                        },
                        TextInput::new(&form.user_field_input)
                            .label("Username or client ID field")
                            .placeholder("Auto (username / client_id)")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| {
                                &mut s.secrets.binding_form.user_field_input
                            })
                            .build(p.k)
                            .key("secrets-binding-form-user-field")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        if is_oauth {
                            "Client Secret field (optional)"
                        } else {
                            "Password field (optional)"
                        },
                        TextInput::new(&form.secret_field_input)
                            .label("Password or client secret field")
                            .placeholder("Auto (credential / password / client_secret)")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| {
                                &mut s.secrets.binding_form.secret_field_input
                            })
                            .build(p.k)
                            .key("secrets-binding-form-secret-field")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        );
    } else if kind_slug != "otp" && selected_kind != "env-file" {
        let (field_label, field_ph) = match selected_kind {
            "keychain" => (
                "Keychain account name (optional)",
                "e.g. your macOS username",
            ),
            _ => (
                "Specific field name (optional)",
                "leave blank for default password/token",
            ),
        };
        form_col = form_col.child(
            field_group(
                field_label,
                TextInput::new(&form.field_input)
                    .label(field_label)
                    .placeholder(field_ph)
                    .width(None)
                    .disabled(!live)
                    .on_edit(|s: &mut AppState| &mut s.secrets.binding_form.field_input)
                    .build(p.k)
                    .key("secrets-binding-form-field")
                    .w_full(),
                p,
            )
            .w_full(),
        );
    }

    form_col
        .child(
            field_group(
                "Usage policy",
                SegmentedControl::new(&policy_labels, Some(form.policy_idx))
                    .label("Secret usage policy")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.secrets.binding_form.policy_idx = idx;
                    })
                    .build(p.k)
                    .key("secrets-binding-form-policy"),
                p,
            )
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.secrets.binding_form.open = false;
                            s.clear_error();
                        })
                        .build(p.k)
                        .key("secrets-binding-form-cancel"),
                )
                .child(
                    Button::new("Save secret")
                        .variant(ButtonVariant::Contrast)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_secret_bind())
                        .build(p.k)
                        .key("secrets-binding-form-save"),
                ),
        )
}

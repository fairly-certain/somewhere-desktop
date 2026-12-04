//! Guided, per-backend forms and metadata-only item browser for Settings -> Secrets.
//!
//! Only displays fields that actually apply to the chosen backend, auto-fills sensible
//! defaults, and explains every choice in plain language.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::secrets::{
    SECRET_AUTH_MODES, SECRET_BINDING_KINDS, SECRET_POLICIES, SECRET_PROVIDER_KINDS,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{field_group, neutral_badge, status_pill};

fn kind_guidance(kind: &str) -> &'static str {
    match kind {
        "1password" => {
            "Connects to your local 1Password app with Touch ID / biometric unlock. Leave Vault blank to search all vaults."
        }
        "bitwarden" => {
            "Connects to your local Bitwarden CLI (bw) session. Leave Folder blank to search all items."
        }
        "keychain" => {
            "Uses your Mac's built-in Keychain directly — no vault, folder, or extra account details needed."
        }
        "secret-service" => {
            "Uses your Linux desktop keyring (GNOME Keyring / KWallet) directly — no extra setup needed."
        }
        "env-file" => {
            "Reads KEY=value entries from a private 0600 file on disk (useful for local dev tokens)."
        }
        _ => "Configure how Somewhere connects to this secret store.",
    }
}

/// Tailored collapsible form for connecting a password-manager / secret provider.
#[must_use]
pub(crate) fn provider_form(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.secrets.provider_form;
    let kind_labels: Vec<&str> = SECRET_PROVIDER_KINDS.iter().map(|(_, l)| *l).collect();
    let auth_labels: Vec<&str> = SECRET_AUTH_MODES.iter().map(|(_, l)| *l).collect();
    let kind_slug = SECRET_PROVIDER_KINDS
        .get(form.kind_idx)
        .map_or("1password", |(slug, _)| *slug);

    let mut box_el = col()
        .key("secrets-provider-form")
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
                    text("Connect custom secret provider")
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.secrets.provider_form.open = false)
                        .build(p.k)
                        .key("secrets-provider-form-cancel"),
                ),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            field_group(
                "Password manager or keychain",
                SegmentedControl::new(&kind_labels, Some(form.kind_idx))
                    .label("Secret provider kind")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.select_secret_provider_kind(idx);
                    })
                    .build(p.k)
                    .key("secrets-provider-form-kind"),
                p,
            )
            .w_full(),
        )
        .child(
            text(kind_guidance(kind_slug))
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );

    let id_field = field_group(
        "Label (auto-filled; used when picking this provider)",
        TextInput::new(&form.id_input)
            .label("Secret provider ID")
            .placeholder("e.g. 1password, work-op, keychain")
            .width(None)
            .disabled(!live)
            .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.id_input)
            .build(p.k)
            .key("secrets-provider-form-id")
            .w_full(),
        p,
    );

    match kind_slug {
        "1password" => {
            box_el = box_el
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_end()
                        .gap(METRICS.gap_sm)
                        .child(id_field.grow(1.0))
                        .child(
                            field_group(
                                "Default vault (optional — blank searches all)",
                                TextInput::new(&form.vault_input)
                                    .label("1Password vault")
                                    .placeholder("e.g. Engineering, Personal")
                                    .width(None)
                                    .disabled(!live)
                                    .on_edit(|s: &mut AppState| {
                                        &mut s.secrets.provider_form.vault_input
                                    })
                                    .build(p.k)
                                    .key("secrets-provider-form-vault")
                                    .w_full(),
                                p,
                            )
                            .grow(1.0),
                        ),
                )
                .child(
                    field_group(
                        "How to unlock 1Password",
                        SegmentedControl::new(&auth_labels, Some(form.auth_mode_idx))
                            .label("Secret provider auth mode")
                            .width(None)
                            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                                s.secrets.provider_form.auth_mode_idx = idx;
                            })
                            .build(p.k)
                            .key("secrets-provider-form-auth-mode"),
                        p,
                    )
                    .w_full(),
                )
                .child(
                    field_group(
                        "1Password account domain (only needed if you have multiple accounts)",
                        TextInput::new(&form.account_input)
                            .label("1Password account")
                            .placeholder("Leave blank for default, or e.g. my.1password.com")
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
            box_el = box_el
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_end()
                        .gap(METRICS.gap_sm)
                        .child(id_field.grow(1.0))
                        .child(
                            field_group(
                                "Folder filter (optional — blank searches all)",
                                TextInput::new(&form.vault_input)
                                    .label("Bitwarden folder")
                                    .placeholder("e.g. Work")
                                    .width(None)
                                    .disabled(!live)
                                    .on_edit(|s: &mut AppState| {
                                        &mut s.secrets.provider_form.vault_input
                                    })
                                    .build(p.k)
                                    .key("secrets-provider-form-vault")
                                    .w_full(),
                                p,
                            )
                            .grow(1.0),
                        ),
                )
                .child(
                    field_group(
                        "How to unlock Bitwarden",
                        SegmentedControl::new(&auth_labels, Some(form.auth_mode_idx))
                            .label("Secret provider auth mode")
                            .width(None)
                            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                                s.secrets.provider_form.auth_mode_idx = idx;
                            })
                            .build(p.k)
                            .key("secrets-provider-form-auth-mode"),
                        p,
                    )
                    .w_full(),
                );
        }
        "env-file" => {
            box_el = box_el.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_end()
                    .gap(METRICS.gap_sm)
                    .child(id_field.grow(1.0))
                    .child(
                        field_group(
                            "Private .env file path (must be chmod 0600)",
                            TextInput::new(&form.path_input)
                                .label("Env file path")
                                .placeholder("~/.config/somewhere/dev.env")
                                .width(None)
                                .disabled(!live)
                                .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.path_input)
                                .build(p.k)
                                .key("secrets-provider-form-vault")
                                .w_full(),
                            p,
                        )
                        .grow(1.0),
                    ),
            );
        }
        _ => {
            // Keychain / Secret Service: zero extra fields needed.
            box_el = box_el.child(id_field.w_full());
        }
    }

    box_el.child(
        row().w_full().justify_end().gap(METRICS.gap_sm).child(
            Button::new("Save provider")
                .variant(ButtonVariant::Contrast)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_secret_provider_upsert())
                .build(p.k)
                .key("secrets-provider-form-save"),
        ),
    )
}

/// Metadata-only item browser (titles/vaults/has_otp only — never secret values).
#[must_use]
pub(crate) fn discovery_drawer(state: &AppState, p: Paint) -> Option<El> {
    let disc = &state.secrets.discovery;
    if !disc.open {
        return None;
    }
    let live = state.is_live();
    let provider_for_search = disc.provider.clone();
    let mut drawer = col()
        .key("secrets-discovery-drawer")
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
                    text(format!(
                        "Browse items in {} (titles only — values stay hidden)",
                        disc.provider
                    ))
                    .font(p.k.ty.ui_medium)
                    .color(p.text())
                    .grow(1.0),
                )
                .child(
                    Button::new("Close")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.secrets.discovery.open = false)
                        .build(p.k)
                        .key("secrets-discovery-close"),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    TextInput::new(&disc.query_input)
                        .label("Search provider items")
                        .placeholder("Filter by item title (e.g. vpn, tailscale)…")
                        .width(None)
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.secrets.discovery.query_input)
                        .build(p.k)
                        .key("secrets-discovery-query")
                        .grow(1.0),
                )
                .child(
                    Button::new(if disc.loading {
                        "Searching…"
                    } else {
                        "Search"
                    })
                    .variant(ButtonVariant::Neutral)
                    .disabled(!live || disc.loading)
                    .on_press(move |s: &mut AppState| {
                        s.submit_secret_provider_items(&provider_for_search);
                    })
                    .build(p.k)
                    .key("secrets-discovery-search"),
                ),
        );

    if disc.items.is_empty() {
        drawer = drawer.child(
            text(if disc.loading {
                "Reading item titles from provider…"
            } else {
                "No items matched. Secret values are never fetched during browsing."
            })
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        );
    } else {
        for (idx, item) in disc.items.iter().enumerate() {
            let prov_id = disc.provider.clone();
            let title = item.title.clone();
            let vault = item.vault.clone();
            let suggested_kind = if item.has_otp { "otp" } else { "secret" };
            let mut badges = row()
                .items_center()
                .gap(METRICS.gap_sm)
                .grow(1.0)
                .min_w(0.0)
                .child(text(&item.title).font(p.k.ty.ui_medium).color(p.text()));
            if let Some(v) = &item.vault {
                badges = badges.child(neutral_badge(v, p));
            }
            if item.has_otp {
                badges = badges.child(status_pill("Has 2FA / OTP", p.info_colors(), p));
            }
            drawer = drawer.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .min_h(METRICS.row_h)
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(badges)
                    .child(
                        Button::new("Use this item")
                            .variant(ButtonVariant::Outline)
                            .disabled(!live)
                            .on_press(move |s: &mut AppState| {
                                let slug = title
                                    .to_ascii_lowercase()
                                    .chars()
                                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                    .collect::<String>()
                                    .trim_matches('-')
                                    .to_owned();
                                s.secrets.discovery.open = false;
                                s.open_secret_binding_form(
                                    Some(&slug),
                                    Some(&prov_id),
                                    Some(&title),
                                    Some(suggested_kind),
                                    vault.as_deref(),
                                );
                            })
                            .build(p.k)
                            .key(format!("secrets-discovery-bind-{idx}")),
                    ),
            );
        }
    }
    Some(drawer)
}

/// Guided form for creating or updating a named secret binding (picker-first, minimal typing).
#[must_use]
pub(crate) fn binding_form(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.secrets.binding_form;
    let kind_labels: Vec<&str> = SECRET_BINDING_KINDS.iter().map(|(_, l)| *l).collect();
    let policy_labels: Vec<&str> = SECRET_POLICIES.iter().map(|(_, l)| *l).collect();
    let kind_slug = SECRET_BINDING_KINDS
        .get(form.kind_idx)
        .map_or("secret", |(slug, _)| *slug);
    let selected_provider = form.provider_input.text.trim().to_owned();
    let selected_can_browse = state
        .secrets
        .providers
        .iter()
        .find(|pr| pr.id == selected_provider)
        .is_some_and(|pr| pr.list_items);

    let mut box_el = col()
        .key("secrets-binding-form")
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
                    text("Create named secret binding")
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.secrets.binding_form.open = false)
                        .build(p.k)
                        .key("secrets-binding-form-cancel"),
                ),
        )
        .child(Divider::horizontal().build(p.k));

    // Pick provider via segmented control instead of free-text typing whenever providers exist.
    if !state.secrets.providers.is_empty() {
        let prov_ids: Vec<String> = state
            .secrets
            .providers
            .iter()
            .map(|pr| pr.id.clone())
            .collect();
        let prov_refs: Vec<&str> = prov_ids.iter().map(String::as_str).collect();
        let active_idx = prov_ids.iter().position(|id| id == &selected_provider);
        let ids_for_cb = prov_ids.clone();
        box_el = box_el.child(
            field_group(
                "Secret provider",
                SegmentedControl::new(&prov_refs, active_idx)
                    .label("Select secret provider")
                    .width(None)
                    .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        if let Some(pid) = ids_for_cb.get(idx) {
                            s.secrets.binding_form.provider_input.text = pid.clone();
                        }
                    })
                    .build(p.k)
                    .key("secrets-binding-provider-picker"),
                p,
            )
            .w_full(),
        );
    }

    let mut item_row = row()
        .w_full()
        .min_w(0.0)
        .items_end()
        .gap(METRICS.gap_sm)
        .child(
            field_group(
                "Vault item title (or browse from provider)",
                TextInput::new(&form.item_input)
                    .label("Vault item title or ID")
                    .placeholder("e.g. Corp OpenVPN")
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
    if selected_can_browse {
        let prov_browse = selected_provider.clone();
        item_row = item_row.child(
            Button::new("Browse items")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_secret_provider_items(&prov_browse))
                .build(p.k)
                .key("secrets-binding-browse-items"),
        );
    }

    box_el = box_el
        .child(
            field_group(
                "Short binding name (how VPN & tools reference this secret)",
                TextInput::new(&form.name_input)
                    .label("Secret binding name")
                    .placeholder("e.g. work-vpn-otp, tailscale-dns-oauth")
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
        .child(item_row)
        .child(
            field_group(
                "What kind of credential is this?",
                SegmentedControl::new(&kind_labels, Some(form.kind_idx))
                    .label("Secret binding kind")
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

    if kind_slug == "secret" || kind_slug == "username_password" {
        box_el = box_el.child(
            field_group(
                "Specific field name (optional — leave blank for default password/token field)",
                TextInput::new(&form.field_input)
                    .label("Vault item field")
                    .placeholder("e.g. credential, token")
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

    let policy_note = match form.policy_idx {
        1 => "Allow auto: swd resolves this secret silently without prompting.",
        2 => "Block: refuses all uses of this binding until changed.",
        _ => "Ask each time (Recommended): prompts for your approval before using this secret.",
    };

    box_el
        .child(
            field_group(
                "Approval policy",
                SegmentedControl::new(&policy_labels, Some(form.policy_idx))
                    .label("Secret binding policy")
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
            text(policy_note)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            row().w_full().justify_end().gap(METRICS.gap_sm).child(
                Button::new("Save binding")
                    .variant(ButtonVariant::Contrast)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_secret_bind())
                    .build(p.k)
                    .key("secrets-binding-form-save"),
            ),
        )
}

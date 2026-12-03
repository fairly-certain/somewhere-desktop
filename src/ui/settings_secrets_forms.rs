//! Interactive forms and metadata-only item discovery drawer for Settings -> Secrets.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, TextInput};

use crate::secrets::{
    SECRET_AUTH_MODES, SECRET_BINDING_KINDS, SECRET_POLICIES, SECRET_PROVIDER_KINDS,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{field_group, neutral_badge, status_pill};

/// Collapsible form for connecting a password-manager / secret provider.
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
                    text("Connect secret provider")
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
                "Password manager / backend",
                SegmentedControl::new(&kind_labels, Some(form.kind_idx))
                    .label("Secret provider kind")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.secrets.provider_form.kind_idx = idx;
                    })
                    .build(p.k)
                    .key("secrets-provider-form-kind"),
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
                        "Provider ID",
                        TextInput::new(&form.id_input)
                            .label("Secret provider ID")
                            .placeholder("e.g. work-op, personal-bw")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.secrets.provider_form.id_input)
                            .build(p.k)
                            .key("secrets-provider-form-id")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        if kind_slug == "env-file" {
                            "Env file path (0600)"
                        } else {
                            "Default vault / folder (optional)"
                        },
                        TextInput::new(if kind_slug == "env-file" {
                            &form.path_input
                        } else {
                            &form.vault_input
                        })
                        .label("Provider vault or path")
                        .placeholder(if kind_slug == "env-file" {
                            "~/.config/somewhere/dev.env"
                        } else {
                            "e.g. Engineering, Work"
                        })
                        .width(None)
                        .disabled(!live)
                        .on_edit(move |s: &mut AppState| {
                            if kind_slug == "env-file" {
                                &mut s.secrets.provider_form.path_input
                            } else {
                                &mut s.secrets.provider_form.vault_input
                            }
                        })
                        .build(p.k)
                        .key("secrets-provider-form-vault")
                        .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        );

    if kind_slug == "1password" || kind_slug == "bitwarden" {
        box_el = box_el
            .child(
                field_group(
                    "Authentication mode",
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
                    "Account shorthand (optional)",
                    TextInput::new(&form.account_input)
                        .label("Provider account")
                        .placeholder("e.g. my.1password.com")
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

/// Metadata-only item discovery drawer (titles/vaults/has_otp only — never secret values).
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
                        "Discover items in {} (metadata only)",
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
                        .placeholder("Filter by title (e.g. vpn, oauth)…")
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
                "Querying item titles from provider…"
            } else {
                "No items matched. Secret values are never fetched during discovery."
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
                badges = badges.child(status_pill("OTP", p.info_colors(), p));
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
                        Button::new("Bind")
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

/// Collapsible form for creating or updating a named secret binding.
#[must_use]
pub(crate) fn binding_form(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.secrets.binding_form;
    let kind_labels: Vec<&str> = SECRET_BINDING_KINDS.iter().map(|(_, l)| *l).collect();
    let policy_labels: Vec<&str> = SECRET_POLICIES.iter().map(|(_, l)| *l).collect();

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
                    text("Bind named secret (pointer only — values stay in your vault)")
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
        .child(Divider::horizontal().build(p.k))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Binding name",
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
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Provider ID",
                        TextInput::new(&form.provider_input)
                            .label("Secret binding provider")
                            .placeholder("e.g. work-op")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.secrets.binding_form.provider_input)
                            .build(p.k)
                            .key("secrets-binding-form-provider")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        );

    if !state.secrets.providers.is_empty() {
        let mut chips = row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_xs)
            .child(text("Providers:").font(p.k.ty.small).color(p.muted()));
        for (idx, prov) in state.secrets.providers.iter().enumerate() {
            let pid = prov.id.clone();
            chips = chips.child(
                Button::new(&prov.id)
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.secrets.binding_form.provider_input.text = pid.clone();
                    })
                    .build(p.k)
                    .key(format!("secrets-binding-pick-provider-{idx}")),
            );
        }
        box_el = box_el.child(chips);
    }

    box_el
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Vault item title or ID",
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
                )
                .child(
                    field_group(
                        "Field (optional)",
                        TextInput::new(&form.field_input)
                            .label("Vault item field")
                            .placeholder("e.g. password, token")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.secrets.binding_form.field_input)
                            .build(p.k)
                            .key("secrets-binding-form-field")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            field_group(
                "Secret kind",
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
        )
        .child(
            field_group(
                "Approval policy (default: Ask)",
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

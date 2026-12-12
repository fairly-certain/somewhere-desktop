//! Modal Dialog mounting and Browse Vault Items drawer for Secrets.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Divider, Loader, TextInput};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::settings_secrets_forms::{binding_form_body, provider_form_body};
use crate::ui::shared::{neutral_badge, scroll_pane, status_pill};

/// Mounts the active Secrets modal Dialog (Browse items, Add/Edit Vault, or Save a Secret).
pub(crate) fn mount_secret_modals(state: &AppState, p: Paint, layer: &mut Vec<El>) {
    if state.secrets.discovery.open {
        let body = col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_sm)
            .child(
                scroll_pane(
                    "secrets-browse-scroll",
                    "secrets-browse-scroll",
                    discovery_body(state, p),
                    p,
                )
                .h(380.0),
            )
            .child(
                row().w_full().justify_end().child(
                    Button::new("Close")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.secrets.discovery.open = false)
                        .build(p.k)
                        .key("secrets-discovery-close"),
                ),
            );
        Dialog::new(
            "secrets-discovery-dialog",
            format!("Browse items in {}", state.secrets.discovery.provider),
        )
        .open(true)
        .fit()
        .width(540.0)
        .child(body)
        .on_close(|s: &mut AppState| s.secrets.discovery.open = false)
        .build(p.k, layer);
    } else if state.secrets.provider_form.open {
        Dialog::new("secrets-provider-dialog", "Connect a vault")
            .open(true)
            .fit()
            .width(520.0)
            .child(provider_form_body(state, p))
            .on_close(|s: &mut AppState| s.secrets.provider_form.open = false)
            .build(p.k, layer);
    } else if state.secrets.binding_form.open {
        Dialog::new("secrets-binding-dialog", "Save a secret pointer")
            .open(true)
            .fit()
            .width(540.0)
            .child(binding_form_body(state, p))
            .on_close(|s: &mut AppState| s.secrets.binding_form.open = false)
            .build(p.k, layer);
    }
}

fn discovery_body(state: &AppState, p: Paint) -> El {
    let disc = &state.secrets.discovery;
    let live = state.is_live();
    let provider = disc.provider.clone();

    let mut box_el = col()
        .key("secrets-discovery-drawer")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            text(
                "Only item titles and metadata are shown here — secret values are never displayed.",
            )
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    TextInput::new(&disc.query_input)
                        .label("Filter item titles")
                        .placeholder("Search item titles…")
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
                    .on_press(move |s: &mut AppState| s.submit_secret_provider_items(&provider))
                    .build(p.k)
                    .key("secrets-discovery-search"),
                ),
        )
        .child(Divider::horizontal().build(p.k));

    if disc.loading {
        box_el = box_el.child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(Loader::new().size(14.0).build(p.k))
                .child(
                    text("Reading item titles from vault…")
                        .font(p.k.ty.small)
                        .color(p.muted()),
                ),
        );
    } else if disc.items.is_empty() {
        box_el = box_el.child(
            text("No matching items found. Try another search term or check that your vault is unlocked.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        for (idx, it) in disc.items.iter().enumerate() {
            let prov = disc.provider.clone();
            let title = it.title.clone();
            let item_id = it.id.clone();
            let vault = it.vault.clone();
            let kind = if it.has_otp { "otp" } else { "secret" };
            let mut meta = row()
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .child(text(&it.title).font(p.k.ty.ui_medium).color(p.text()));
            if let Some(ref v) = it.vault {
                meta = meta.child(neutral_badge(v, p));
            }
            if it.has_otp {
                meta = meta.child(status_pill("Has 2FA", p.success_colors(), p));
            }
            box_el = box_el.child(
                row()
                    .key(format!("secrets-discovery-item-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .padding(METRICS.gap_xs)
                    .radius(p.k.radius.sm)
                    .fill(p.bg_subtle())
                    .border(1.0, p.border())
                    .child(meta.grow(1.0).min_w(180.0))
                    .child(
                        Button::new("Use this item")
                            .variant(ButtonVariant::Contrast)
                            .on_press(move |s: &mut AppState| {
                                s.secrets.discovery.open = false;
                                if s.vpn_profile_form.open
                                    && let Some(guide) = &mut s.vpn_profile_form.otp_guide
                                    && guide.source.provider() == prov
                                {
                                    s.vpn_profile_form.otp_item.text = if item_id.is_empty() {
                                        title.clone()
                                    } else {
                                        item_id.clone()
                                    };
                                    s.vpn_profile_form.otp_vault.text =
                                        vault.clone().unwrap_or_default();
                                    guide.binding = None;
                                    return;
                                }
                                let existing_name =
                                    s.secrets.binding_form.name_input.text.trim().to_owned();
                                let derived = if !existing_name.is_empty() {
                                    existing_name
                                } else {
                                    let mut slug: String = title
                                        .to_ascii_lowercase()
                                        .chars()
                                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                        .collect();
                                    while slug.contains("--") {
                                        slug = slug.replace("--", "-");
                                    }
                                    slug.trim_matches('-').chars().take(48).collect()
                                };
                                let fallback_name = if derived.is_empty() {
                                    "my-secret".into()
                                } else {
                                    derived
                                };
                                s.open_secret_binding_form(
                                    Some(&fallback_name),
                                    Some(&prov),
                                    Some(&title),
                                    Some(kind),
                                    vault.as_deref(),
                                );
                            })
                            .build(p.k)
                            .key(format!("secrets-discovery-use-{idx}")),
                    ),
            );
        }
    }

    box_el
}

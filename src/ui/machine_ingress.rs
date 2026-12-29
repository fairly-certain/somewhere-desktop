//! Unified Ingress UI cards for the Machine `Access` tab:
//! - Abstract `endpoints` View rows projected to `*.sw.localhost` / `<machine>.<peer>.sw.localhost`
//!   with bare `localhost:<port>` Pin/Unpin and 1-click Tailnet mobile share
//! - Active `shares` View list with Copy / Open / Revoke
//! - `personas` View dev SSO persona switcher + Clear
//! - Active `grants` View scoped agent browser grants with Revoke

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::{format_count, format_deadline_label};
use crate::ingress::open_validated_url;
use crate::model::MachineInfo;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, copy_button, neutral_badge, status_pill};

pub(crate) mod attach;
pub(crate) mod bindings;
mod endpoint_row;
mod listeners;
mod preview;
pub(crate) use endpoint_row::{ingress_endpoint_row, standalone_endpoint_row};
pub(crate) use preview::{preview_access_pill, resolved_preview_row};

/// Renders the `Mobile & HTTPS shares` card for a machine.
#[must_use]
pub(crate) fn shares_card(state: &AppState, m: &MachineInfo, p: Paint) -> El {
    let live = state.is_live();
    let is_local = m.is_local_owner(state.self_daemon_id());
    let shares = state.ingress_shares_for(m);
    let endpoints = state.ingress_endpoints_for(m);
    let folder_only_observed = m.is_folder() && endpoints.iter().all(|ep| ep.observed);
    let first_ep = endpoints.into_iter().next();
    let default_service = first_ep.map(|ep| ep.service.clone());
    let default_port = first_ep.map(|ep| ep.port);

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Mobile & HTTPS shares")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3)
                .grow(1.0),
        );

    if !shares.is_empty() {
        header = header.child(status_pill(
            &format_count(shares.len() as u64, "active", "active"),
            p.info_colors(),
            p,
        ));
    }

    if is_local && !folder_only_observed {
        let machine_name = m.name.clone();
        header = header.child(
            Button::new("Share to mobile (1h)")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::EXTERNAL)
                .disabled(!live || !m.is_running())
                .on_press(move |s: &mut AppState| {
                    s.submit_ingress_share(&machine_name, default_service.as_deref(), default_port);
                })
                .build(p.k)
                .key("ingress-share-mobile"),
        );
    }

    let mut box_el = card(p)
        .child(header)
        .child(Divider::horizontal().build(p.k));

    if shares.is_empty() {
        let note = if is_local && folder_only_observed {
            "Attached ports cannot be shared directly. Enrol this folder with declared routes to share over HTTPS."
        } else if is_local {
            "No active shares. Share to mobile exposes this machine's primary service over Tailscale Serve HTTPS for 1 hour (auto-revoked on recreate; dev paths blocked)."
        } else {
            "No active shares observed on this peer machine."
        };
        return box_el.child(
            text(note)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    if is_local && folder_only_observed {
        box_el = box_el.child(
            text("Attached ports cannot be shared directly. Enrol this folder with declared routes to share over HTTPS.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    for (idx, share) in shares.into_iter().enumerate() {
        let scope_pill = if share.scope.eq_ignore_ascii_case("public") {
            status_pill("Public", p.warning_colors(), p)
        } else {
            status_pill("Tailnet", p.info_colors(), p)
        };
        let (exp_label, expired) =
            format_deadline_label(&share.expires_at, &share.created_at, live);

        let mut badges = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                text(format!("{} (:{})", share.service, share.port))
                    .font(p.k.ty.ui_medium)
                    .color(p.text()),
            )
            .child(scope_pill)
            .child(neutral_badge(&share.provider, p));

        if share.stale || expired {
            badges = badges.child(status_pill("Stale", p.warning_colors(), p));
        }

        let copy_url = share.url.clone();
        let open_url = share.url.clone();
        let revoke_id = share.share_id.clone();

        let mut r = row()
            .w_full()
            .min_w(0.0)
            .min_h(METRICS.row_h)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(badges)
                    .child(
                        text(&share.url)
                            .font(p.k.ty.mono)
                            .color(p.muted())
                            .truncate_middle(),
                    )
                    .child(
                        text(format!(
                            "{} · {}{}",
                            share.share_id,
                            exp_label,
                            if share.block_dev_paths {
                                " · dev paths blocked"
                            } else {
                                " · dev paths allowed"
                            }
                        ))
                        .font(p.k.ty.small)
                        .color(p.muted()),
                    ),
            )
            .child(copy_button(
                state,
                &format!("ingress-share-copy-{idx}"),
                copy_url,
                p,
            ))
            .child(
                Button::new("Open")
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::EXTERNAL)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        open_validated_url(s, tx, &open_url);
                    })
                    .build(p.k)
                    .key(format!("ingress-share-open-{idx}")),
            );

        if is_local {
            r = r.child(
                Button::new("Revoke")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_ingress_revoke(&revoke_id))
                    .build(p.k)
                    .key(format!("ingress-share-revoke-{idx}")),
            );
        }

        box_el = box_el.child(r);
    }

    box_el
}

/// Renders the `Dev SSO persona` card for a machine.
#[must_use]
pub(crate) fn persona_card(state: &AppState, m: &MachineInfo, p: Paint) -> El {
    let live = state.is_live();
    let is_local = m.is_local_owner(state.self_daemon_id());
    let active = state.active_persona_for(m);

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Dev SSO persona")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3)
                .grow(1.0),
        );

    if let Some(binding) = active {
        let colors = if binding.stale {
            p.warning_colors()
        } else {
            p.success_colors()
        };
        header = header.child(status_pill(&binding.persona, colors, p));
    } else {
        header = header.child(neutral_badge("None", p));
    }

    if is_local {
        header = header.child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.submit_ingress_personas_observe())
                .build(p.k)
                .key("ingress-personas-refresh"),
        );
        if active.is_some() {
            let clear_machine = m.name.clone();
            header = header.child(
                Button::new("Clear")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.submit_ingress_persona_clear(&clear_machine);
                    })
                    .build(p.k)
                    .key("ingress-persona-clear"),
            );
        }
    }

    let mut box_el = card(p)
        .child(header)
        .child(Divider::horizontal().build(p.k));

    if let Some(binding) = active {
        let (exp_label, _) = format_deadline_label(&binding.expires_at, &binding.created_at, live);
        let roles_str = if binding.roles.is_empty() {
            "-".to_owned()
        } else {
            binding.roles.join(", ")
        };
        let detail = format!("sub={} · roles: {} · {}", binding.sub, roles_str, exp_label);
        box_el = box_el.child(
            text(detail)
                .font(p.k.ty.mono)
                .color(p.text())
                .wrap()
                .w_full(),
        );
    }

    if is_local && !state.ingress_persona_catalog.is_empty() {
        let mut switcher = row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_sm)
            .flex_wrap();
        for spec in &state.ingress_persona_catalog {
            let is_selected = active.is_some_and(|b| b.persona == spec.name);
            let machine_name = m.name.clone();
            let persona_name = spec.name.clone();
            let label = spec
                .display_name
                .as_deref()
                .filter(|d| !d.is_empty())
                .map_or_else(|| spec.name.clone(), |d| format!("{} ({d})", spec.name));
            switcher = switcher.child(
                Button::new(label)
                    .variant(if is_selected {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Neutral
                    })
                    .disabled(!live || !m.is_running() || is_selected)
                    .on_press(move |s: &mut AppState| {
                        s.submit_ingress_persona_set(&machine_name, &persona_name);
                    })
                    .build(p.k)
                    .key(format!("ingress-persona-set-{}", spec.name)),
            );
        }
        box_el = box_el.child(switcher);
    } else if active.is_none() {
        box_el = box_el.child(
            text("No active dev persona. Configure personas in ~/.config/somewhere/personas.yaml and click Refresh to switch identities without passwords.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    box_el
}

/// Renders the `Scoped agent browser grants` card for a machine.
#[must_use]
pub(crate) fn grants_card(state: &AppState, m: &MachineInfo, p: Paint) -> Option<El> {
    let grants = state.ingress_grants_for(m);
    if grants.is_empty() {
        return None;
    }
    let live = state.is_live();
    let is_local = m.is_local_owner(state.self_daemon_id());

    let mut box_el = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Scoped agent browser grants")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .grow(1.0),
                )
                .child(status_pill(
                    &format_count(grants.len() as u64, "active", "active"),
                    p.info_colors(),
                    p,
                )),
        )
        .child(Divider::horizontal().build(p.k));

    for (idx, grant) in grants.into_iter().enumerate() {
        let (exp_label, expired) =
            format_deadline_label(&grant.expires_at, &grant.created_at, live);
        let methods = if grant.methods.is_empty() {
            "GET".to_owned()
        } else {
            grant.methods.join(",")
        };
        let paths = if grant.path_prefixes.is_empty() {
            "/".to_owned()
        } else {
            grant.path_prefixes.join(", ")
        };

        let mut badges = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                text(&grant.agent_principal)
                    .font(p.k.ty.mono)
                    .color(p.text()),
            )
            .child(neutral_badge(
                &format!("{} (:{} · {methods})", grant.service, grant.port),
                p,
            ));

        if let Some(persona) = &grant.persona {
            badges = badges.child(status_pill(
                &format!("persona:{persona}"),
                p.info_colors(),
                p,
            ));
        }
        if grant.stale || expired {
            badges = badges.child(status_pill("Stale", p.warning_colors(), p));
        }

        let grant_id = grant.grant_id.clone();
        let mut r = row()
            .w_full()
            .min_w(0.0)
            .min_h(METRICS.row_h)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                col().grow(1.0).min_w(180.0).gap(2.0).child(badges).child(
                    text(format!("{} · paths: {paths} · {exp_label}", grant.grant_id))
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
            );

        if is_local {
            r = r.child(
                Button::new("Revoke")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_ingress_grant_revoke(&grant_id))
                    .build(p.k)
                    .key(format!("ingress-grant-revoke-{idx}")),
            );
        }

        box_el = box_el.child(r);
    }

    Some(box_el)
}

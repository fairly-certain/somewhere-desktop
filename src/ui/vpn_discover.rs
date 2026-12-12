//! Inline panel for scanning and importing existing VPNs (Viscosity, Tunnelblick,
//! OpenVPN Connect, OpenVPN, WireGuard, Downloads) found on the local host.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{activity_strip, neutral_badge, status_pill};

/// Renders the inline discovered-VPNs panel when the user clicks "Scan existing VPNs".
#[must_use]
pub(crate) fn discovered_panel(state: &AppState, p: Paint) -> Option<El> {
    if !state.vpn_discover.open {
        return None;
    }
    let live = state.is_live();
    let disc = &state.vpn_discover;

    let mut header = row().w_full().items_center().gap(METRICS.gap_sm).child(
        text("Existing VPNs found on this computer")
            .font(p.k.ty.ui_medium)
            .color(p.text())
            .grow(1.0),
    );

    if disc.scanning {
        header = header.child(Loader::new().size(14.0).color(p.accent()).build(p.k));
    } else {
        header = header.child(neutral_badge(&format!("{} found", disc.items.len()), p));
    }

    header = header
        .child(
            Button::new("Rescan")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live || disc.scanning)
                .on_press(|s: &mut AppState| s.submit_vpn_profiles_discover())
                .build(p.k)
                .key("vpn-discover-rescan"),
        )
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.close_vpn_discover_panel())
                .build(p.k)
                .key("vpn-discover-close"),
        );

    let mut panel = col()
        .key("vpn-discover-panel")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(p.bg_shell())
        .border(1.0, p.border())
        .child(header)
        .child(Divider::horizontal().build(p.k));

    if disc.scanning && disc.items.is_empty() {
        panel = panel.child(
            text("Scanning Viscosity, Tunnelblick, OpenVPN Connect, OpenVPN, WireGuard, and Downloads…")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return Some(panel);
    }

    if disc.items.is_empty() {
        panel = panel.child(
            text("No existing VPN configs were found in common Viscosity, Tunnelblick, OpenVPN, WireGuard, or Downloads folders. Use Import / Add VPN to enter a custom file path or paste config text.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return Some(panel);
    }

    for (idx, item) in disc.items.iter().enumerate() {
        let mut badges = row()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                text(&item.display_name)
                    .font(p.k.ty.ui_medium)
                    .color(p.text()),
            )
            .child(status_pill(item.source_label(), p.info_colors(), p))
            .child(neutral_badge(item.driver_label(), p));

        if item.mfa_mode == "static_challenge" || item.mfa_mode == "otp_prompt" {
            badges = badges.child(neutral_badge("2FA", p));
        }
        if item.has_external_files {
            badges = badges.child(neutral_badge("Bundles certs", p));
        }
        if item.already_imported {
            badges = badges.child(status_pill("Imported", p.success_colors(), p));
        }

        let mut meta = Vec::new();
        if let Some(remote) = &item.remote {
            meta.push(remote.clone());
        }
        if item.needs_auth {
            meta.push("needs username/password".into());
        }
        if item.has_external_files {
            meta.push("sibling certs/keys inlined at 0600".into());
        }
        meta.push(item.config_path.clone());

        let info_col = col().grow(1.0).min_w(0.0).gap(2.0).child(badges).child(
            text(meta.join(" · "))
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );

        let item_quick = item.clone();
        let item_edit = item.clone();
        let primary_label = if item.already_imported {
            "Re-import"
        } else if item.needs_auth {
            "Configure & Import"
        } else {
            "Import"
        };

        let mut action_row = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                Button::new(primary_label)
                    .variant(if item.already_imported {
                        ButtonVariant::Outline
                    } else {
                        ButtonVariant::Contrast
                    })
                    .icon(&icons::PLUS)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.import_discovered_vpn(&item_quick, false))
                    .build(p.k)
                    .key(format!("vpn-discover-import-{idx}")),
            );

        if !item.needs_auth {
            action_row = action_row.child(
                Button::new("Customize")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.import_discovered_vpn(&item_edit, true))
                    .build(p.k)
                    .key(format!("vpn-discover-edit-{idx}")),
            );
        }

        let item_row = col()
            .w_full()
            .min_w(0.0)
            .py(METRICS.gap_xs)
            .gap(METRICS.gap_xs)
            .child(info_col)
            .child(action_row);

        panel = panel.child(item_row);
    }

    Some(panel)
}

/// Renders an inline activity strip inside the `VPN connections` card whenever a named
/// profile connect/disconnect operation is in progress or waiting for a 2FA code.
#[must_use]
pub(crate) fn profile_activity_banner(state: &AppState, p: Paint) -> Option<El> {
    let act = state.vpn_activity()?;
    if !act.capability.starts_with("vpn.profile.") {
        return None;
    }
    let cancel = if act.cancel_requested {
        None
    } else {
        act.operation_id
            .map(|id| (id, "vpn-profile-activity-cancel"))
    };
    Some(activity_strip(
        "vpn-profile-activity-strip",
        &act.pill,
        &act.detail,
        act.needs_code,
        cancel,
        state.is_live(),
        p,
    ))
}

/// Mounts the Add/Edit VPN Profile and Discover Existing VPNs forms as centered modal Dialogs.
pub(crate) fn mount_vpn_modals(state: &AppState, p: Paint, layer: &mut Vec<El>) {
    let live = state.is_live();
    if state.vpn_profile_form.open {
        let title = if let Some(ref id) = state.vpn_profile_form.editing_id {
            format!("Edit VPN profile ({id})")
        } else {
            "Import or add VPN".to_owned()
        };
        let footer = row()
            .w_full()
            .justify_end()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| s.close_vpn_profile_form())
                    .build(p.k)
                    .key("vpn-form-cancel"),
            )
            .child(
                Button::new("Save VPN")
                    .variant(ButtonVariant::Neutral)
                    .disabled(!live || !state.vpn_otp_ready())
                    .on_press(|s: &mut AppState| s.submit_vpn_profile_upsert(false))
                    .build(p.k)
                    .key("vpn-form-save"),
            )
            .child(
                Button::new("Save & Connect")
                    .variant(ButtonVariant::Contrast)
                    .icon(&icons::PLAY)
                    .disabled(!live || !state.vpn_otp_ready())
                    .on_press(|s: &mut AppState| s.submit_vpn_profile_upsert(true))
                    .build(p.k)
                    .key("vpn-form-save-connect"),
            );
        let body = col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_sm)
            .child(
                crate::ui::shared::scroll_pane(
                    "vpn-modal-scroll",
                    "vpn-modal-scroll",
                    crate::ui::vpn_profile_form::profile_form_section(state, p),
                    p,
                )
                .h(460.0),
            )
            .child(Divider::horizontal().build(p.k))
            .child(footer);
        rune_kit::Dialog::new("vpn-profile-dialog", title)
            .open(true)
            .fit()
            .width(560.0)
            .child(body)
            .on_close(|s: &mut AppState| s.close_vpn_profile_form())
            .build(p.k, layer);
    } else if let Some(disc_panel) = discovered_panel(state, p) {
        let body = crate::ui::shared::scroll_pane(
            "vpn-discover-scroll",
            "vpn-discover-scroll",
            disc_panel,
            p,
        )
        .h(360.0);
        rune_kit::Dialog::new("vpn-discover-dialog", "Import existing VPNs")
            .open(true)
            .fit()
            .width(560.0)
            .child(body)
            .on_close(|s: &mut AppState| s.close_vpn_discover_panel())
            .build(p.k, layer);
    }
}

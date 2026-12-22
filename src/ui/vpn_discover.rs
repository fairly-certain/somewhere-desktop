//! Inline panel for scanning and importing existing VPNs (Viscosity, Tunnelblick,
//! OpenVPN Connect, OpenVPN, WireGuard, Downloads) found on the local host.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{neutral_badge, status_pill};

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

    header = header.child(
        Button::new("Rescan")
            .variant(ButtonVariant::Outline)
            .icon(&icons::REFRESH)
            .disabled(!live || disc.scanning)
            .on_press(|s: &mut AppState| s.submit_vpn_profiles_discover())
            .build(p.k)
            .key("vpn-discover-rescan"),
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
            text("No VPN configs found in the usual Viscosity, Tunnelblick, OpenVPN, WireGuard or Downloads folders. Choose Add VPN to pick a file or paste a config.")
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
            .child(status_pill(item.source_label(), p.info_colors(), p));
        if !item
            .driver_label()
            .eq_ignore_ascii_case(item.source_label())
        {
            badges = badges.child(neutral_badge(item.driver_label(), p));
        }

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
            .key(format!("vpn-discover-item-{idx}"))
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
        rune_kit::Dialog::new("vpn-profile-dialog", title)
            .open(true)
            .height(560.0)
            .width(560.0)
            .body_padded(true)
            .child(
                crate::ui::shared::scroll_pane(
                    "vpn-modal-scroll",
                    "vpn-modal-scroll",
                    crate::ui::vpn_profile_form::profile_form_section(state, p),
                    p,
                )
                .grow(1.0)
                .min_h(0.0),
            )
            .footer(footer)
            .on_close(|s: &mut AppState| s.close_vpn_profile_form())
            .build(p.k, layer);
    } else if let Some(disc_panel) = discovered_panel(state, p) {
        rune_kit::Dialog::new("vpn-discover-dialog", "Import existing VPNs")
            .open(true)
            .fit()
            .width(560.0)
            .body_padded(true)
            .child(disc_panel)
            .on_close(|s: &mut AppState| s.close_vpn_discover_panel())
            .build(p.k, layer);
    } else if let Some((id, lines)) = &state.vpn_ui.log {
        rune_kit::Dialog::new("vpn-log-dialog", format!("Connection log: {id}"))
            .open(true)
            .height(520.0)
            .width(640.0)
            .body_padded(true)
            .child(
                crate::ui::shared::scroll_pane(
                    "vpn-log-scroll",
                    "vpn-log-scroll",
                    log_lines(lines.as_deref(), p),
                    p,
                )
                .grow(1.0)
                .min_h(0.0),
            )
            .footer(log_footer(state, id, lines.as_deref(), p))
            .on_close(|s: &mut AppState| s.vpn_ui.log = None)
            .build(p.k, layer);
    }
}

/// `12:00:01` from an RFC 3339 time.
fn clock_time(at: &str) -> &str {
    at.split_once('T')
        .map_or(at, |(_, time)| time.get(..8).unwrap_or(time))
}

fn log_lines(lines: Option<&[crate::vpn_profiles::VpnLogLine]>, p: Paint) -> El {
    let note = |message: &str| {
        text(message)
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full()
    };
    let Some(lines) = lines else {
        return note("Reading the log\u{2026}");
    };
    if lines.is_empty() {
        return note("Nothing yet. Connect this VPN and its steps appear here.");
    }
    let mut out = col().w_full().min_w(0.0).gap(2.0);
    for line in lines {
        let color = match line.level.as_str() {
            "error" => p.danger_colors().fg,
            "warning" => p.warning_colors().fg,
            _ => p.text(),
        };
        out = out.child(
            text(format!("{}  {}", clock_time(&line.at), line.text))
                .font(p.k.ty.mono)
                .color(color)
                .wrap()
                .w_full(),
        );
    }
    out
}

fn log_footer(
    state: &AppState,
    id: &str,
    lines: Option<&[crate::vpn_profiles::VpnLogLine]>,
    p: Paint,
) -> El {
    let id = id.to_owned();
    let whole = lines
        .unwrap_or_default()
        .iter()
        .map(|l| format!("{} [{}] {}", l.at, l.level, l.text))
        .collect::<Vec<_>>()
        .join("\n");
    row()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!state.is_live() || lines.is_none())
                .on_press(move |s: &mut AppState| s.open_vpn_log(&id))
                .build(p.k)
                .key("vpn-log-refresh"),
        )
        .child(crate::ui::shared::copy_button(
            state,
            "vpn-log-copy",
            whole,
            p,
        ))
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.vpn_ui.log = None)
                .build(p.k)
                .key("vpn-log-close"),
        )
}

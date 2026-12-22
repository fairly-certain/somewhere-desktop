//! `sw://pair?...` pairing dialog for the Devices pane (ADR-006): create a one-time link
//! with a scannable QR code on this computer, redeem a pasted link, or copy the SSH command.

use rune::{El, ImageFilter, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, TextInput};

use crate::backend::{BackendCommand, SeatCommand};
use crate::qr::qr_display_px;
use crate::seat_custody::{DeviceGrant, GrantStatus, PAIRING_COPY_MINTED_KEY, ssh_pair_command};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::copy_button;

fn redeem_pairing(s: &mut AppState) {
    if !s.devices.custody.verify_pairing_input() {
        return;
    }
    let Some(uri) = s.devices.custody.pairing.verified.clone() else {
        return;
    };
    if let Some(worker) = &s.backend {
        let host = if s.devices.local_host_name.is_empty() {
            "desktop"
        } else {
            s.devices.local_host_name.as_str()
        };
        let label = format!("Somewhere.app on {host}");
        s.devices.custody.pairing.busy = true;
        s.devices.custody.pairing.notice = None;
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Redeem {
            uri: uri.clone(),
            label,
        }));
        s.set_toast(format!("Pairing with {}…", uri.daemon));
    } else if s.devices.scene_preview {
        let _prev = s.devices.custody.grants.insert(
            uri.daemon.clone(),
            DeviceGrant {
                grant_id: None,
                controller_id: uri.daemon.clone(),
                principal_kind: DeviceGrant::default_principal_kind(&uri.daemon),
                principal_spki_b64: None,
                label: "preview".into(),
                status: GrantStatus::Interactive,
                lease_expires_at_unix_s: None,
            },
        );
        s.devices.custody.pairing.open = false;
        s.set_toast(format!("Paired with {} (preview)", uri.daemon));
    }
}

/// Mints a single-use link on this host for another controller to redeem.
fn mint_pairing(s: &mut AppState) {
    s.clear_copied(PAIRING_COPY_MINTED_KEY);
    if let Some(worker) = &s.backend {
        s.devices.custody.pairing.busy = true;
        s.devices.custody.pairing.error = None;
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Pair {
            caps_preset: "interactive".into(),
        }));
    } else if s.devices.scene_preview {
        s.devices.custody.pairing.error =
            Some("Preview: creating a link needs Somewhere running on this computer".into());
    }
}

fn pairing_body(state: &AppState, p: Paint) -> El {
    let pairing = &state.devices.custody.pairing;
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            text("Paste or scan a pairing link from the computer you want to control. Each link works once and expires within 10 minutes. Pairing signs the link with this desktop's hardware-backed key.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            TextInput::new(&pairing.uri_input)
                .label("Pairing link")
                .placeholder("sw://pair?daemon=…&token=…&tls_pin=…&addrs=…")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.devices.custody.pairing.uri_input)
                .build(p.k)
                .key("devices-pairing-uri")
                .w_full(),
        );
    if let Some(err) = &pairing.error {
        body = body.child(
            text(err.clone())
                .role("alert")
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    } else if let Some(note) = &pairing.notice {
        body = body.child(
            text(note.clone())
                .role("status")
                .font(p.k.ty.small)
                .color(p.success_colors().fg)
                .wrap()
                .w_full(),
        );
    } else if let Some(uri) = &pairing.verified {
        let pin = uri
            .tls_pin
            .as_deref()
            .map_or("no TLS pin".to_owned(), |pin| {
                format!("TLS pin {}…", pin.get(..12).unwrap_or(pin))
            });
        let route = if uri.addrs.is_empty() {
            uri.iroh
                .as_ref()
                .map_or("no route".to_owned(), |_| "iroh".to_owned())
        } else {
            uri.addrs.join(", ")
        };
        body = body.child(
            text(format!("Verified host {} · {pin} · {route}", uri.daemon))
                .key("devices-pairing-verified")
                .font(p.k.ty.small)
                .color(p.success_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    if let Some(minted) = &pairing.minted {
        let mut minted_row = row()
            .key("devices-pairing-minted")
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(METRICS.gap_md)
            .padding(METRICS.pad_card)
            .radius(p.k.radius.md)
            .fill(p.bg_subtle())
            .border(1.0, p.border());
        if let Some(qr) = &minted.qr {
            let px = qr_display_px(qr.side);
            minted_row = minted_row.child(
                el().key("devices-pairing-qr")
                    .role("img")
                    .label("QR code for one-time pairing link")
                    .size(px, px)
                    .shrink()
                    .radius(p.k.radius.sm)
                    .border(1.0, p.border())
                    .pixels(&qr.pixels)
                    .image_filter(ImageFilter::Nearest),
            );
        }
        let (heading_key, heading) = if minted.qr.is_some() {
            (
                "devices-pairing-minted-heading-scan",
                "Scan with Somewhere on iPhone, iPad, or Android",
            )
        } else {
            (
                "devices-pairing-minted-heading-copy",
                "One-time pairing link (copy and paste on the other device)",
            )
        };
        let meta = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                text(heading)
                    .key(heading_key)
                    .font(p.field_label())
                    .color(p.text())
                    .wrap()
                    .w_full(),
            )
            .child(
                text("One-time link · expires in 10 minutes")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
            .child(
                copy_button(state, PAIRING_COPY_MINTED_KEY, minted.uri.clone(), p)
                    .label("Copy one-time pairing link"),
            )
            .child(
                text(minted.uri.clone())
                    .key("devices-pairing-minted-uri")
                    .font(p.k.ty.mono)
                    .color(p.muted())
                    .wrap_anywhere()
                    .w_full(),
            );
        body = body.child(minted_row.child(meta));
    }
    let ssh_host = pairing.ssh_host.as_deref().unwrap_or("<host>");
    let ssh_cmd = ssh_pair_command(ssh_host);
    body.child(
        text("Or create a link on that computer over SSH:")
            .key("devices-pairing-ssh-label")
            .font(p.field_label())
            .color(p.text()),
    )
    .child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                text(ssh_cmd.clone())
                    .key("devices-pairing-ssh-command")
                    .font(p.k.ty.mono)
                    .color(p.text())
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                copy_button(state, "devices-pairing-copy-ssh", ssh_cmd, p)
                    .label("Copy SSH pairing command"),
            ),
    )
}

fn pairing_actions(state: &AppState, p: Paint) -> El {
    let pairing = &state.devices.custody.pairing;
    row()
        .key("devices-pairing-actions")
        .w_full()
        .justify_end()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| {
                    s.devices.custody.pairing.open = false;
                    s.clear_copied(PAIRING_COPY_MINTED_KEY);
                    s.clear_error();
                })
                .build(p.k)
                .key("devices-pairing-close"),
        )
        .child(
            Button::new("Create link here")
                .variant(ButtonVariant::Neutral)
                .disabled(pairing.busy)
                .on_press(mint_pairing)
                .build(p.k)
                .key("devices-pairing-mint")
                .label("Create a one-time pairing link on this computer"),
        )
        .child(
            Button::new("Verify and pair")
                .variant(ButtonVariant::Contrast)
                .disabled(pairing.busy)
                .on_press(redeem_pairing)
                .build(p.k)
                .key("devices-pairing-redeem")
                .label("Verify the pairing link and pair this desktop"),
        )
}

/// Mounts the pairing Dialog when open.
pub(crate) fn mount_pairing_modal(state: &AppState, p: Paint, layer: &mut Vec<El>) {
    if !state.devices.custody.pairing.open {
        return;
    }
    Dialog::new("devices-pairing-dialog", "Pair a device")
        .open(true)
        .fit()
        .width(540.0)
        .body_padded(true)
        .body_scrollable(true)
        .child(pairing_body(state, p))
        .footer(pairing_actions(state, p))
        .on_close(|s: &mut AppState| {
            s.devices.custody.pairing.open = false;
            s.clear_copied(PAIRING_COPY_MINTED_KEY);
            s.clear_error();
        })
        .build(p.k, layer);
}

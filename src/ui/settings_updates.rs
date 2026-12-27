//! Settings → General "Software updates" card: this desktop's version, the host's release,
//! and any reload or privileged step `swd` asks for. Shown once the `updates` View loads, so
//! older daemons without it see no change. The full Updates & Fleet surface is `Section::Updates`; this card links to it.

use rune::{El, Tx, row, text};
use rune_kit::{Button, ButtonVariant, Callout};

use crate::backend::{BackendCommand, UpdateCommand};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::settings::card_heading;
use crate::ui::shared::{card, copy_button, kv_row, status_pill, warning_banner};
use crate::updates::{Presence, current_desktop_version, host_target_key};

/// The card, or `None` until the `updates` View has loaded.
#[must_use]
pub(crate) fn updates_card(state: &AppState, p: Paint) -> Option<El> {
    let u = &state.updates;
    if !u.loaded {
        return None;
    }
    let daemon_api = state.daemon_info.as_ref().and_then(|d| d.api_max);
    let desktop = u.available_desktop_download(daemon_api);
    let check_error = u.host_check_error();
    let badge = if check_error.is_some() {
        status_pill("Check failed", p.warning_colors(), p)
    } else {
        match &desktop {
            Some(d) if d.required => {
                status_pill(&format!("Required: {}", d.version), p.warning_colors(), p)
            }
            Some(d) => status_pill(&format!("{} available", d.version), p.info_colors(), p),
            None => status_pill("Up to date", p.success_colors(), p),
        }
    };
    let check = Button::new(if u.checking {
        "Checking…"
    } else {
        "Check for updates"
    })
    .variant(ButtonVariant::Neutral)
    .disabled(u.checking || !state.is_live())
    .on_press(|s: &mut AppState| {
        if let Some(backend) = &s.backend {
            s.updates.checking = true;
            backend.send(BackendCommand::Update(UpdateCommand::CheckUpdates));
        }
    })
    .build(p.k)
    .key("settings-updates-check");
    let open = Button::new("Open Updates")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(crate::state::Section::Updates, tx))
        .build(p.k)
        .key("settings-updates-open");

    let platform = host_target_key().unwrap_or("unknown platform");
    let host = match (u.host_version(), u.host_update_available()) {
        (Some(cur), Some(next)) => format!("{cur}, {next} available"),
        (Some(cur), None) => cur.to_owned(),
        (None, _) => "Not reported".to_owned(),
    };
    let mut out = card(p)
        .key("settings-updates")
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(card_heading("Software updates", p).grow(1.0))
                .child(badge),
        )
        .child(kv_row(
            "This desktop",
            &format!("{} · {platform}", current_desktop_version()),
            p,
        ))
        .child(kv_row("Host daemon (swd)", &host, p))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(check)
                .child(open),
        );

    if let Some(err) = &check_error {
        out = out.child(warning_banner(
            "settings-updates-check-error",
            &format!("Update check failed: {err}"),
            p,
        ));
    }
    if u.incompatible_with_daemon() {
        out = out.child(warning_banner(
            "settings-updates-incompatible",
            "This desktop and the host daemon use different contract versions. Update whichever is older.",
            p,
        ));
    }
    if let Some(reload) = &u.reload {
        let why = if reload.reason.is_empty() {
            String::new()
        } else {
            format!(": {}", reload.reason)
        };
        out = out.child(
            Callout::info()
                .description(format!(
                    "The host asked this desktop to reload{why}. Restart Somewhere Desktop when you're ready."
                ))
                .role("status")
                .build(p.k)
                .key("settings-updates-reload")
                .min_w(0.0),
        );
    }
    if let Some(cmd) = &u.pending_privileged {
        out = out.child(
            Callout::warning()
                .description(format!(
                    "The host update needs one privileged step. Run: {cmd}"
                ))
                .role("status")
                .action(copy_button(
                    state,
                    "settings-updates-privileged-cmd",
                    cmd.clone(),
                    p,
                ))
                .build(p.k)
                .key("settings-updates-privileged")
                .min_w(0.0),
        );
    }
    if u.presence == Presence::Unsupported {
        out = out.child(
            text(
                "This host's daemon can't see which desktops are open yet. Updating it adds this.",
            )
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        );
    }
    Some(out)
}

//! The VPN list: each VPN with one button, what it is doing now, and why when it could not connect.

use rune::{El, FileDialogOptions, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader};

use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, kv_row, neutral_badge, status_pill};
use crate::vpn_profiles::VpnProfileItem;
use crate::vpn_status::{StepState, Tone, VpnStatus, short_list, vpn_status};

pub(crate) fn tone_pill(title: &str, tone: Tone, p: Paint) -> El {
    match tone {
        Tone::Off => neutral_badge(title, p),
        Tone::Working => status_pill(title, p.info_colors(), p),
        Tone::Good => status_pill(title, p.success_colors(), p),
        Tone::Attention => status_pill(title, p.warning_colors(), p),
        Tone::Failed => status_pill(title, p.danger_colors(), p),
    }
}

fn wrapped(message: &str, color: rune::Color, p: Paint) -> El {
    text(message)
        .font(p.k.ty.small)
        .color(color)
        .wrap()
        .w_full()
}

fn choose_vpn_file(tx: &mut Tx) {
    let opts = FileDialogOptions {
        title: "Choose a VPN file".into(),
        ..FileDialogOptions::default()
    }
    .filter("VPN file", &["ovpn", "conf"]);
    tx.open_file(opts, |s: &mut AppState, picked, _tx| {
        if let Ok(Some(path)) = picked {
            s.add_vpn_from_file(&path);
        }
    });
}

/// The four steps of a connection, ticked off as they pass.
fn steps_row(status: &VpnStatus, p: Paint) -> El {
    let mut steps = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_md);
    for (label, step) in &status.steps {
        let mark = match step {
            StepState::Done => text("\u{2713}")
                .font(p.k.ty.small)
                .color(p.success_colors().fg),
            StepState::Now => Loader::new()
                .size(12.0)
                .color(p.info_colors().fg)
                .build(p.k),
            StepState::Later => text("\u{25CB}").font(p.k.ty.small).color(p.muted()),
        };
        let said = match step {
            StepState::Done => format!("{label}, done"),
            StepState::Now => format!("{label}, in progress"),
            StepState::Later => format!("{label}, not started"),
        };
        steps = steps.child(
            row()
                .role("group")
                .label(said)
                .items_center()
                .gap(METRICS.gap_xs)
                .child(mark.a11y_hidden())
                .child(
                    text(*label)
                        .font(p.k.ty.small)
                        .color(if *step == StepState::Later {
                            p.muted()
                        } else {
                            p.text()
                        })
                        .a11y_hidden(),
                ),
        );
    }
    steps
}

fn main_button(idx: usize, prof: &VpnProfileItem, status: &VpnStatus, live: bool, p: Paint) -> El {
    let id = prof.id.clone();
    let connecting = prof.is_connecting() || prof.is_attaching() || prof.needs_code();
    if connecting || prof.is_connected() {
        let label = if prof.is_connected() && !prof.is_attaching() {
            "Disconnect"
        } else {
            "Cancel"
        };
        return Button::new(label)
            .variant(ButtonVariant::Neutral)
            .disabled(!live)
            .on_press(move |s: &mut AppState| s.stop_vpn(&id))
            .build(p.k)
            .key(format!("vpn-profile-disconnect-{idx}"))
            .label(format!("{label} {}", prof.id));
    }
    let label = if status.tone == Tone::Failed {
        "Try again"
    } else {
        "Connect"
    };
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .icon(&icons::PLAY)
        .disabled(!live)
        .on_press(move |s: &mut AppState| s.submit_vpn_profile_connect(&id))
        .build(p.k)
        .key(format!("vpn-profile-connect-{idx}"))
        .label(format!("{label}: {}", prof.id))
}

fn log_button(idx: usize, prof: &VpnProfileItem, live: bool, p: Paint) -> El {
    let id = prof.id.clone();
    Button::new("Connection log")
        .variant(ButtonVariant::Outline)
        .disabled(!live)
        .on_press(move |s: &mut AppState| s.open_vpn_log(&id))
        .build(p.k)
        .key(format!("vpn-profile-log-{idx}"))
        .label(format!("Show the connection log of {}", prof.id))
}

/// Everything about a VPN that is not needed to use it.
fn details(idx: usize, prof: &VpnProfileItem, live: bool, p: Paint) -> El {
    let sign_in = match (&prof.password_binding, &prof.otp_binding) {
        (Some(pw), Some(otp)) => format!("Password from {pw}, one-time code from {otp}"),
        (Some(pw), None) => format!("Password from {pw}"),
        (None, Some(otp)) => format!("One-time code from {otp}, read when you connect"),
        (None, None) if prof.has_credentials => "Saved on this computer".into(),
        (None, None) => "Asked for when needed".into(),
    };
    let mut rows =
        col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(kv_row("Type", prof.driver_label(), p));
    if let Some(remote) = &prof.remote {
        rows = rows.child(kv_row("Server", remote, p));
    }
    if let Some(user) = &prof.username {
        rows = rows.child(kv_row("Username", user, p));
    }
    rows = rows.child(kv_row("Sign-in", &sign_in, p)).child(kv_row(
        "Traffic",
        prof.routing_mode_label(),
        p,
    ));
    if !prof.domains.is_empty() {
        rows = rows.child(kv_row("Work sites", &prof.domains.join(", "), p));
    }
    if !prof.routes.is_empty() {
        rows = rows.child(kv_row("Networks", &prof.routes.join(", "), p));
    }
    if let Some(socks) = &prof.socks_addr {
        rows = rows.child(kv_row("SOCKS5 proxy", socks, p));
    }

    let edit = prof.clone();
    let id_default = prof.id.clone();
    let id_delete = prof.id.clone();
    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Edit")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.open_edit_vpn_profile_form(&edit))
                .build(p.k)
                .key(format!("vpn-profile-edit-{idx}"))
                .label(format!("Edit {}", prof.id)),
        )
        .child(log_button(idx, prof, live, p));
    if !prof.default {
        actions = actions.child(
            Button::new("Use by default")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_switch_default(&id_default))
                .build(p.k)
                .key(format!("vpn-profile-default-{idx}"))
                .label(format!("Use {} by default", prof.id)),
        );
    }
    actions = actions.child(
        Button::new("Delete")
            .variant(ButtonVariant::Outline)
            .icon(&icons::TRASH)
            .disabled(!live)
            .on_press(move |s: &mut AppState| {
                s.confirm_action = Some(ConfirmAction::DeleteVpnProfile(id_delete.clone()));
            })
            .build(p.k)
            .key(format!("vpn-profile-delete-{idx}"))
            .label(format!("Delete {}", prof.id)),
    );
    rows.child(actions)
}

fn profile_row(state: &AppState, idx: usize, stored: &VpnProfileItem, p: Paint) -> El {
    let live = state.is_live();
    let prof = state.shown_vpn(stored);
    let status = vpn_status(&prof);
    let open = state.vpn_ui.details_open.contains(&prof.id);

    let pill = if live {
        tone_pill(&status.title, status.tone, p)
    } else {
        neutral_badge("Last known", p)
    };
    let id_details = prof.id.clone();
    let head = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(&prof.id)
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .truncate(),
                )
                .child(pill),
        )
        .child(
            Button::new(if open { "Hide details" } else { "Details" })
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| {
                    if !s.vpn_ui.details_open.remove(&id_details) {
                        s.vpn_ui.details_open.insert(id_details.clone());
                    }
                })
                .build(p.k)
                .key(format!("vpn-profile-details-{idx}"))
                .label(format!(
                    "{} details of {}",
                    if open { "Hide" } else { "Show" },
                    prof.id
                )),
        )
        .child(main_button(idx, &prof, &status, live, p));

    let mut body = col()
        .key(format!("vpn-profile-status-{idx}"))
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_xs);
    if !status.steps.is_empty() {
        body = body.child(steps_row(&status, p));
    }
    let detail_color = match status.tone {
        Tone::Failed => p.danger_colors().fg,
        Tone::Attention => p.warning_colors().fg,
        Tone::Off | Tone::Working | Tone::Good => p.muted(),
    };
    match &status.detail {
        Some(detail) => body = body.child(wrapped(detail, detail_color, p)),
        None if !prof.domains.is_empty() => {
            body = body.child(wrapped(
                &format!("For {}", short_list(&prof.domains, 2)),
                p.muted(),
                p,
            ));
        }
        None => {}
    }
    if let Some(next) = &status.next {
        body = body.child(wrapped(next, p.text(), p));
    }

    let mut item = col()
        .w_full()
        .min_w(0.0)
        .py(METRICS.gap_xs)
        .gap(METRICS.gap_xs)
        .child(head)
        .child(body);
    if status.tone == Tone::Failed && !open {
        item = item.child(row().child(log_button(idx, &prof, live, p)));
    }
    if open {
        item = item.child(details(idx, &prof, live, p));
    }
    item
}

/// The VPN list and the ways to add one.
#[must_use]
pub(crate) fn profiles_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let empty = state.vpn_profiles.is_empty();
    let toolbar = row()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Add from file\u{2026}")
                .variant(if empty {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .icon(&icons::PLUS)
                .disabled(!live)
                .on_press(|_s: &mut AppState, tx: &mut Tx| choose_vpn_file(tx))
                .build(p.k)
                .key("vpn-profile-add-file")
                .label("Add a VPN from an .ovpn or .conf file"),
        )
        .child(
            Button::new("Find on this computer")
                .variant(ButtonVariant::Outline)
                .disabled(!live || state.vpn_discover.scanning)
                .on_press(|s: &mut AppState| s.submit_vpn_profiles_discover())
                .build(p.k)
                .key("vpn-profiles-discover")
                .label("Find VPNs from Viscosity, Tunnelblick and others on this computer"),
        )
        .child(
            Button::new("Set up by hand")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(|s: &mut AppState| s.open_new_vpn_profile_form())
                .build(p.k)
                .key("vpn-profile-add-open"),
        );
    let mut box_el = card(p)
        .key("vpn-profiles-card")
        .on_drop_files(
            |s: &mut AppState, paths: &[std::path::PathBuf], _tx: &mut Tx| {
                if let Some(path) = paths.first() {
                    s.add_vpn_from_file(path);
                }
            },
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text("VPNs")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(2)
                        .grow(1.0),
                )
                .child(toolbar),
        )
        .child(Divider::horizontal().build(p.k));
    if empty {
        return box_el.child(wrapped(
            "No VPNs yet. Drop an .ovpn or .conf file here, or bring one in from Viscosity or Tunnelblick with Find on this computer.",
            p.muted(),
            p,
        ));
    }
    for (idx, prof) in state.vpn_profiles.iter().enumerate() {
        if idx > 0 {
            box_el = box_el.child(Divider::horizontal().build(p.k));
        }
        box_el = box_el.child(profile_row(state, idx, prof, p));
    }
    box_el
}

#[cfg(test)]
#[path = "vpn_profiles_tests.rs"]
mod tests;

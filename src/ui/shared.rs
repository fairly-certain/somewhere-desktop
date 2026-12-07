//! Shared Swiss-grid UI primitives, semantic controls, scrollbars, and modal confirmation.

use rune::{El, LiveRegion, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Dialog, Divider, Loader, StateColors};

use crate::format::format_age_ms;
use crate::model::ReadinessStep;
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;

/// Standard bordered surface card using kit tokens.
#[must_use]
pub(crate) fn card(p: Paint) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .padding(METRICS.pad_card)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.md)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
}

/// Vertical form field wrapper with a persistent visible label above the control (WCAG 3.3.2).
#[must_use]
pub(crate) fn field_group(label: &str, control: El, p: Paint) -> El {
    col()
        .min_w(0.0)
        .gap(METRICS.gap_xs)
        .child(text(label).font(p.field_label()).color(p.muted()))
        .child(control)
}

/// Horizontal key-value readout row with a fixed-width label column to eliminate wide eye saccades.
#[must_use]
pub(crate) fn kv_row(label: &str, value: &str, p: Paint) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .min_h(METRICS.row_h)
        .items_center()
        .gap(METRICS.gap_md)
        .child(
            text(label)
                .font(p.k.ty.ui)
                .color(p.muted())
                .w(METRICS.kv_label_w)
                .shrink(),
        )
        .child(
            text(value)
                .font(p.k.ty.mono)
                .color(p.text())
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Compact semantic state pill.
#[must_use]
pub(crate) fn status_pill(label: &str, colors: StateColors, p: Paint) -> El {
    row()
        .h_fit()
        .self_center()
        .px(METRICS.gap_sm)
        .py(METRICS.gap_xs)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .child(text(label).font(p.k.ty.small_medium).color(colors.fg))
}

/// Neutral monospace badge.
#[must_use]
pub(crate) fn neutral_badge(label: &str, p: Paint) -> El {
    Badge::new(label).variant(BadgeVariant::Neutral).build(p.k)
}

/// Inline copy button that briefly flips to `"Copied"` with a checkmark instead of firing a sticky toast.
#[must_use]
pub(crate) fn copy_button(state: &AppState, key: &str, text_to_copy: String, p: Paint) -> El {
    let copied = state.is_copied(key);
    let key_owned = key.to_owned();
    let key_for_cb = key_owned.clone();
    Button::new(if copied { "Copied" } else { "Copy" })
        .variant(ButtonVariant::Neutral)
        .icon(if copied { &icons::CHECK } else { &icons::COPY })
        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
            tx.copy(text_to_copy.clone());
            s.mark_copied(key_for_cb.clone());
        })
        .build(p.k)
        .key(key_owned)
}

/// Live activity status strip with animated loader (pauses under Reduced Motion) and optional Cancel.
#[must_use]
pub(crate) fn activity_strip(
    key: &str,
    pill: &str,
    detail: &str,
    needs_attention: bool,
    cancel: Option<(String, &str)>,
    live: bool,
    p: Paint,
) -> El {
    let colors = if needs_attention {
        p.warning_colors()
    } else {
        p.info_colors()
    };
    let mut strip = row()
        .key(key)
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(colors.bg)
        .border(1.0, colors.border);

    if !needs_attention {
        strip = strip.child(Loader::new().size(14.0).color(colors.fg).build(p.k));
    }

    strip = strip.child(status_pill(pill, colors, p)).child(
        text(detail)
            .font(p.k.ty.ui)
            .color(colors.fg)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );

    if let Some((op_id, cancel_key)) = cancel {
        let cancel_label = if needs_attention {
            "Cancel operation"
        } else {
            "Cancel"
        };
        strip = strip.child(
            Button::new(cancel_label)
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.cancel_operation(&op_id))
                .build(p.k)
                .key(cancel_key),
        );
    }

    strip
}

/// Vertical scrollable viewport with soft overflow edge fade and native Rune scrollbar.
#[must_use]
pub(crate) fn scroll_pane(area_key: &str, scroll_key: &str, content: El, p: Paint) -> El {
    let viewport = col()
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .pb(48.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(16.0)
        .child(content);
    rune_kit::scroll_bar(p.k, area_key, scroll_key, viewport)
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
}

/// Vertical selection accent bar (`3px`) placed on the leading edge of active list/nav rows.
#[must_use]
pub(crate) fn selection_bar(active: bool, p: Paint) -> El {
    let bar = el().w(METRICS.accent_bar_w).h(18.0).radius(2.0);
    if active { bar.fill(p.accent()) } else { bar }
}

/// Compact top-right notification toast (never shifts layout or covers bottom-right buttons).
#[must_use]
pub(crate) fn notice_banner(message: &str, is_error: bool, p: Paint) -> El {
    let colors = if is_error {
        p.danger_colors()
    } else {
        p.info_colors()
    };
    let max_width = if is_error { 440.0 } else { 340.0 };
    let mut card = row()
        .key(if is_error {
            "error-banner"
        } else {
            "toast-banner"
        })
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_fit()
        .max_w(max_width)
        .px(METRICS.gap_md)
        .py(METRICS.gap_xs)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.md)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .child(
            text(message)
                .font(p.k.ty.small)
                .color(colors.fg)
                .wrap()
                .min_w(0.0),
        );
    if is_error {
        let err_copy = message.to_owned();
        card = card.child(
            Button::new("Copy")
                .variant(ButtonVariant::Outline)
                .icon(&icons::COPY)
                .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(err_copy.clone());
                    s.set_toast("Copied error message");
                })
                .build(p.k)
                .key("copy-error-banner"),
        );
    }
    card = card.child(
        Button::new("Dismiss")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState| {
                if is_error {
                    s.last_error = None;
                } else {
                    s.toast = None;
                }
            })
            .build(p.k)
            .key("dismiss-banner"),
    );
    p.k.elevate(card, &p.k.elevation.floating)
}

/// Static warning banner for inline card state (e.g. unreachable host inside machine details).
#[must_use]
pub(crate) fn warning_banner(key: impl Into<String>, message: &str, p: Paint) -> El {
    let colors = p.warning_colors();
    row()
        .key(key.into())
        .role("status")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.md)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .child(
            text(message)
                .font(p.k.ty.ui)
                .color(colors.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// In-flow warning strip for offline / stale coverage (never obscures page content).
#[must_use]
pub(crate) fn offline_banner(age_ms: u64, p: Paint) -> El {
    let colors = p.warning_colors();
    let msg = if age_ms > 0 {
        format!(
            "Daemon unreachable — showing cached data ({}). Actions are paused until reconnected.",
            format_age_ms(age_ms)
        )
    } else {
        "Daemon unreachable — showing cached data. Actions are paused until reconnected.".into()
    };
    row()
        .key("offline-banner")
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .flex_wrap()
        .radius(p.k.radius.md)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .child(
            text(msg)
                .font(p.k.ty.small_medium)
                .color(colors.fg)
                .wrap()
                .grow(1.0)
                .min_w(180.0),
        )
        .child(
            Button::new("Start / Repair")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLAY)
                .on_press(|s: &mut AppState| s.repair_daemon())
                .build(p.k)
                .key("offline-repair-daemon"),
        )
        .child(
            Button::new("Retry now")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .on_press(|s: &mut AppState| s.refresh_all())
                .build(p.k)
                .key("offline-retry"),
        )
}

/// Centered modal confirmation dialog (with focus trap, scrim, and Escape dismissal) for destructive Intents.
pub(crate) fn mount_confirm_dialog(state: &AppState, p: Paint, layer: &mut Vec<El>) {
    let Some(action) = state.confirm_action.as_ref() else {
        return;
    };
    let (title, description, confirm_label, confirm_variant, confirm_icon, blocked_by_refs) =
        match action {
            ConfirmAction::DeleteMachine(key) => {
                let found = state.find_machine_by_key(key);
                let label = found.map_or(key.as_str(), |row| row.machine.as_str());
                let running = found.is_some_and(crate::model::MachineInfo::is_running);
                let ambiguous =
                    found.is_some_and(|row| state.machine_ambiguous_for_local_intent(row));
                let desc = if ambiguous {
                    found.map_or_else(
                        || "Deleting this remote machine is blocked because another host shares its name.".to_owned(),
                        |row| state.ambiguous_remote_machine_notice(row),
                    )
                } else if running {
                    "This machine is currently running. Somewhere will stop it first and permanently remove its local disk state. This cannot be undone.".to_owned()
                } else {
                    "This permanently removes the machine and its local disk state. This action cannot be undone.".to_owned()
                };
                (
                    format!("Delete {label}?"),
                    desc,
                    if running { "Stop & delete" } else { "Confirm delete" },
                    ButtonVariant::Danger,
                    Some(&icons::TRASH),
                    ambiguous,
                )
            }
            ConfirmAction::DeleteVpnProfile(id) => (
                format!("Delete VPN profile {id}?"),
                "This removes the saved profile, imported config file, and stored credentials from this host.".to_owned(),
                "Confirm delete",
                ButtonVariant::Danger,
                Some(&icons::TRASH),
                false,
            ),
            ConfirmAction::DeleteSecretProvider(id) => {
                let refs: Vec<&str> = state
                    .secrets
                    .bindings
                    .iter()
                    .filter(|b| b.provider == *id)
                    .map(|b| b.name.as_str())
                    .collect();
                if refs.is_empty() {
                    (
                        format!("Remove vault {id}?"),
                        "Disconnects this password manager from Somewhere. Your items inside the password manager are never modified or deleted.".to_owned(),
                        "Confirm remove",
                        ButtonVariant::Danger,
                        Some(&icons::TRASH),
                        false,
                    )
                } else {
                    (
                        format!("Cannot remove {id} yet"),
                        format!(
                            "This vault is still referenced by saved secret(s): {}. Unbind those secrets first, then remove the vault.",
                            refs.join(", ")
                        ),
                        "Confirm remove",
                        ButtonVariant::Danger,
                        Some(&icons::TRASH),
                        true,
                    )
                }
            }
            ConfirmAction::UnbindSecret(name) => (
                format!("Unbind secret {name}?"),
                "Removes the logical pointer from Somewhere. Your underlying password-manager item is never modified or deleted.".to_owned(),
                "Confirm unbind",
                ButtonVariant::Danger,
                Some(&icons::TRASH),
                false,
            ),
            ConfirmAction::EnableAllAutoApprove => (
                "Enable All non-MFA auto-approval?".to_owned(),
                "Future daemon approval prompts—including machine deletions, reverts, and VPN profile deletions—will be approved automatically while Somewhere Desktop is open. Prompts already waiting now still require manual review, and one-shot MFA codes are never auto-approved.".to_owned(),
                "Enable All non-MFA",
                ButtonVariant::Danger,
                None,
                false,
            ),
        };
    let action_clone = action.clone();
    let mut confirm_btn = Button::new(confirm_label)
        .variant(confirm_variant)
        .disabled(blocked_by_refs)
        .on_press(move |s: &mut AppState| {
            s.confirm_action = None;
            match &action_clone {
                ConfirmAction::DeleteMachine(key) => {
                    let found = s.find_machine_by_key(key).cloned();
                    if let Some(ref m) = found
                        && s.machine_ambiguous_for_local_intent(m)
                    {
                        s.set_error(s.ambiguous_remote_machine_notice(m));
                        return;
                    }
                    let wire_machine = found
                        .as_ref()
                        .map_or_else(|| key.clone(), |m| m.machine.clone());
                    let track_key = found
                        .as_ref()
                        .map_or_else(|| key.clone(), crate::model::MachineInfo::unique_key);
                    let mut payload = serde_json::json!({ "machine": wire_machine });
                    if let Some(m) = found {
                        if !m.provider_instance.is_empty() {
                            payload["instance"] =
                                serde_json::Value::String(m.provider_instance.clone());
                        }
                        if m.is_running() {
                            payload["stop_first"] = serde_json::Value::Bool(true);
                        }
                    }
                    s.submit_intent(
                        sw_names::MACHINE_DELETE_V1,
                        payload.to_string(),
                        format!("Delete {wire_machine}"),
                        Some(track_key),
                        None,
                    );
                }
                ConfirmAction::DeleteVpnProfile(id) => {
                    s.submit_vpn_profile_delete(id);
                }
                ConfirmAction::DeleteSecretProvider(id) => {
                    s.submit_secret_provider_delete(id);
                }
                ConfirmAction::UnbindSecret(name) => {
                    s.submit_secret_unbind(name);
                }
                ConfirmAction::EnableAllAutoApprove => {
                    s.set_auto_approve(crate::prefs::AutoApproveMode::All);
                    s.set_toast("Desktop auto-approval set to All non-MFA (future prompts)");
                }
            }
        });
    if let Some(ic) = confirm_icon {
        confirm_btn = confirm_btn.icon(ic);
    }
    let mut footer = row()
        .key("confirm-bar")
        .w_full()
        .justify_end()
        .gap(METRICS.gap_sm)
        .child(
            Button::new(if blocked_by_refs { "Close" } else { "Cancel" })
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.confirm_action = None)
                .build(p.k)
                .key("confirm-cancel"),
        );
    if !blocked_by_refs {
        footer = footer.child(confirm_btn.build(p.k).key("confirm-execute"));
    }

    Dialog::new("confirm-dialog", title)
        .open(true)
        .fit()
        .width(440.0)
        .description(description)
        .child(footer)
        .on_close(|s: &mut AppState| s.confirm_action = None)
        .build(p.k, layer);
}

/// Floating top-right overlay container for notifications (pin signature is left, top, right, bottom).
#[must_use]
pub(crate) fn overlay_toast_region(items: Vec<El>) -> El {
    col()
        .key("overlay-toast-region")
        .role("region")
        .label("Notifications")
        .pin(None, Some(16.0), Some(20.0), None)
        .items_end()
        .gap(METRICS.gap_xs)
        .children(items)
}

/// Tailscale Admin Console URL for managing node key expiry on unattended hosts.
pub(crate) const TAILSCALE_ADMIN_MACHINES_URL: &str = "https://login.tailscale.com/admin/machines";

/// Renders a `readiness` checklist card with inline Copy/Check actions.
#[must_use]
pub(crate) fn readiness_card(
    title: &str,
    steps: &[ReadinessStep],
    check_button_label: &str,
    check_button_key: &str,
    on_check: impl Fn(&mut AppState) + 'static,
    live: bool,
    p: Paint,
) -> El {
    let mut box_el = card(p).child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                text(title)
                    .font(p.card_title())
                    .color(p.text())
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new(check_button_label)
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::REFRESH)
                    .disabled(!live)
                    .on_press(on_check)
                    .build(p.k)
                    .key(check_button_key),
            ),
    );
    box_el = box_el.child(Divider::horizontal().build(p.k));

    if steps.is_empty() {
        box_el = box_el.child(
            text("No readiness checks recorded yet. Click the button above to run a check.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return box_el;
    }

    for (idx, step) in steps.iter().enumerate() {
        let pill = if step.holds {
            status_pill("Pass", p.success_colors(), p)
        } else {
            status_pill("Needs fix", p.warning_colors(), p)
        };
        let mut r = row()
            .w_full()
            .min_w(0.0)
            .min_h(METRICS.row_h)
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(METRICS.gap_xs)
                    .child(text(&step.step).font(p.k.ty.ui_medium).color(p.text()))
                    .child(
                        text(&step.detail)
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    ),
            )
            .child(pill);

        if step.step.eq_ignore_ascii_case("tailscale") {
            let reauth_variant = if step.holds {
                ButtonVariant::Outline
            } else {
                ButtonVariant::Contrast
            };
            r = r
                .child(
                    Button::new("Re-authenticate")
                        .variant(reauth_variant)
                        .icon(&icons::REFRESH)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.reauth_tailscale())
                        .build(p.k)
                        .key(format!("{check_button_key}-ts-reauth-{idx}")),
                )
                .child(
                    Button::new("Tailscale Admin")
                        .variant(ButtonVariant::Outline)
                        .icon(&icons::EXTERNAL)
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            crate::ingress::open_validated_url(s, tx, TAILSCALE_ADMIN_MACHINES_URL);
                        })
                        .build(p.k)
                        .key(format!("{check_button_key}-ts-admin-{idx}")),
                );
        }

        if let Some(fix) = &step.fix {
            let cmd_text = fix.args.join(" ");
            let label = fix.title.clone();
            let key = format!("{check_button_key}-fix-{idx}");
            r = r.child(
                Button::new(label)
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::COPY)
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        if !cmd_text.is_empty() {
                            tx.copy(cmd_text.clone());
                            s.set_toast(format!("Copied: {cmd_text}"));
                        }
                    })
                    .build(p.k)
                    .key(key),
            );
        }
        box_el = box_el.child(r);
    }
    box_el
}

//! Sequential 2-step Tailscale Split-Tunnel Gateway setup wizard (Step 1: ACL tags +
//! autoApprovers snippet; Step 2: 4-checkbox OAuth scope list + single masked
//! `tskey-client-...` paste field) and live capability verification grid.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{field_group, neutral_badge, status_pill};

pub(crate) const TAILSCALE_TAGS_CONSOLE_URL: &str =
    "https://login.tailscale.com/admin/acls/visual/tags";
pub(crate) const TAILSCALE_OAUTH_URL: &str = "https://login.tailscale.com/admin/settings/oauth";

pub(crate) const TAILSCALE_ACL_SNIPPET: &str = r#""tagOwners": { "tag:sw-vpn-gw": ["autogroup:admin"] },
"autoApprovers": { "routes": { "198.18.0.0/16": ["tag:sw-vpn-gw"] } }"#;

const HELPER_UPGRADE_CMD: &str = "sudo sw admin vpn multi-helper install";

fn open_url(s: &mut AppState, tx: &mut Tx, url: &str) {
    crate::ingress::open_validated_url(s, tx, url);
}

/// Renders the sequential 2-step Tailscale setup wizard when no OAuth binding exists yet
/// or when the person explicitly opened the setup wizard.
#[must_use]
pub(crate) fn oauth_setup_wizard(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let setup = &state.vpn_gateway.setup;
    let step = setup.wizard_step;

    let mut box_el = col()
        .key("vpn-gateway-oauth-wizard")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.pad_card)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.md)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(if step == 0 {
                        "Tailscale Setup — Step 1 of 2: Allow gateway tag in ACLs"
                    } else {
                        "Tailscale Setup — Step 2 of 2: Paste OAuth client secret"
                    })
                    .font(p.k.ty.ui_medium)
                    .color(p.text())
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(status_pill(
                    if step == 0 {
                        "Step 1 / 2"
                    } else {
                        "Step 2 / 2"
                    },
                    p.info_colors(),
                    p,
                )),
        )
        .child(Divider::horizontal().build(p.k));

    if step == 0 {
        box_el = box_el
            .child(
                text("Add `tag:sw-vpn-gw` once in Tailscale Access Controls so your gateway joins automatically without 180-day key expiry and its 198.18.0.0/16 split-tunnel range auto-approves.")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
            .child(
                col()
                    .w_full()
                    .padding(METRICS.gap_sm)
                    .radius(p.k.radius.sm)
                    .fill(p.bg_panel())
                    .border(1.0, p.border())
                    .child(
                        text(TAILSCALE_ACL_SNIPPET)
                            .font(p.k.ty.mono)
                            .color(p.text())
                            .wrap()
                            .w_full(),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .wrap()
                    .gap(METRICS.gap_sm)
                    .child(
                        Button::new("Copy ACL snippet")
                            .variant(ButtonVariant::Neutral)
                            .icon(&icons::COPY)
                            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                                tx.copy(TAILSCALE_ACL_SNIPPET.to_owned());
                                s.set_toast("Copied Tailscale ACL snippet");
                            })
                            .build(p.k)
                            .key("vpn-wizard-copy-acl"),
                    )
                    .child(
                        Button::new("Open Tailscale Tags ↗")
                            .variant(ButtonVariant::Outline)
                            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                                open_url(s, tx, TAILSCALE_TAGS_CONSOLE_URL);
                            })
                            .build(p.k)
                            .key("vpn-wizard-open-tags"),
                    )
                    .child(
                        Button::new("Next: Paste OAuth Secret →")
                            .variant(ButtonVariant::Contrast)
                            .on_press(|s: &mut AppState| {
                                s.vpn_gateway.setup.wizard_step = 1;
                            })
                            .build(p.k)
                            .key("vpn-wizard-next-step"),
                    ),
            );
    } else {
        box_el = box_el
            .child(
                text("Create one OAuth client in Tailscale Admin → Trust credentials with these 4 scopes, then paste its `tskey-client-...` secret below (stored directly in your local keyring, never in logs):")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
            .child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(
                        text("• DNS: Read & Write (`dns`)")
                            .font(p.k.ty.small)
                            .color(p.text()),
                    )
                    .child(
                        text("• Auth Keys: Write (`auth_keys`, tag: `tag:sw-vpn-gw`)")
                            .font(p.k.ty.small)
                            .color(p.text()),
                    )
                    .child(
                        text("• Devices → Core: Read & Write (`devices:core`, tag: `tag:sw-vpn-gw`)")
                            .font(p.k.ty.small)
                            .color(p.text()),
                    )
                    .child(
                        text("• Devices → Routes: Read (or Write for automatic route approval)")
                            .font(p.k.ty.small)
                            .color(p.text()),
                    ),
            )
            .child(
                field_group(
                    "Tailscale OAuth client secret (`tskey-client-...`)",
                    TextInput::new(&setup.oauth_paste_input)
                        .label("Tailscale OAuth client secret")
                        .secure()
                        .placeholder("tskey-client-k…-…")
                        .width(None)
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.vpn_gateway.setup.oauth_paste_input)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| {
                            s.submit_oauth_paste_and_store();
                        })
                        .build(p.k)
                        .key("vpn-wizard-oauth-paste-input")
                        .w_full(),
                    p,
                )
                .w_full(),
            );

        if let Some(ref err) = setup.oauth_paste_error {
            let colors = p.danger_colors();
            box_el = box_el.child(
                text(err)
                    .font(p.k.ty.small)
                    .color(colors.fg)
                    .wrap()
                    .w_full(),
            );
        }

        box_el = box_el.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .wrap()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Save & Verify")
                        .variant(ButtonVariant::Contrast)
                        .disabled(!live)
                        .on_press(|s: &mut AppState| s.submit_oauth_paste_and_store())
                        .build(p.k)
                        .key("vpn-wizard-save-oauth"),
                )
                .child(
                    Button::new("Open Tailscale OAuth console ↗")
                        .variant(ButtonVariant::Outline)
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            open_url(s, tx, TAILSCALE_OAUTH_URL);
                        })
                        .build(p.k)
                        .key("vpn-wizard-open-oauth"),
                )
                .child(
                    Button::new("← Back to Step 1")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.vpn_gateway.setup.wizard_step = 0;
                        })
                        .build(p.k)
                        .key("vpn-wizard-prev-step"),
                ),
        );
    }

    box_el
}

/// Renders the live capability verification checklist returned by `vpn.gateway.verify.v1`,
/// including one-click helper upgrade copy and "Convert to tagged" when needed.
#[must_use]
pub(crate) fn verify_capabilities_section(state: &AppState, p: Paint) -> Option<El> {
    let report = state.vpn_gateway.setup.verify_report.as_ref()?;
    let live = state.is_live();

    let mut box_el = col()
        .key("vpn-gateway-verify-report")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.pad_card)
        .gap(METRICS.gap_xs)
        .radius(p.k.radius.md)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Live Gateway Verification")
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0),
                )
                .child(status_pill(
                    if report.ok {
                        "All checks passed"
                    } else {
                        "Action needed"
                    },
                    if report.ok {
                        p.success_colors()
                    } else {
                        p.warning_colors()
                    },
                    p,
                )),
        );

    let mut needs_helper_upgrade = report.helper_protocol == 1;
    let mut needs_tag_convert = false;

    for check in &report.capabilities {
        if check.capability == "helper_v2" && check.state == "fail" {
            needs_helper_upgrade = true;
        }
        if check.capability == "gateway_tag" && check.state == "warn" {
            needs_tag_convert = true;
        }
        let (badge_label, colors) = match check.state.as_str() {
            "ok" => ("OK", p.success_colors()),
            "fail" => ("FAIL", p.danger_colors()),
            _ => ("WARN", p.warning_colors()),
        };
        box_el = box_el.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .wrap()
                .gap(METRICS.gap_xs)
                .child(status_pill(badge_label, colors, p))
                .child(neutral_badge(&check.capability, p))
                .child(
                    text(&check.detail)
                        .font(p.k.ty.small)
                        .color(p.text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
        if let Some(ref fix) = check.fix {
            box_el = box_el.child(
                text(format!("Fix: {fix}"))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
    }

    if needs_helper_upgrade || needs_tag_convert {
        let mut fixes = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .wrap()
            .gap(METRICS.gap_sm);
        if needs_helper_upgrade {
            fixes = fixes.child(
                Button::new("Copy helper upgrade command")
                    .variant(ButtonVariant::Contrast)
                    .icon(&icons::COPY)
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        tx.copy(HELPER_UPGRADE_CMD.to_owned());
                        s.set_toast("Copied: sudo sw admin vpn multi-helper install");
                    })
                    .build(p.k)
                    .key("vpn-verify-copy-helper-upgrade"),
            );
        }
        if needs_tag_convert {
            fixes = fixes.child(
                Button::new("Convert to tag:sw-vpn-gw")
                    .variant(ButtonVariant::Neutral)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| s.submit_vpn_gateway_reauth_tagged())
                    .build(p.k)
                    .key("vpn-verify-convert-tagged"),
            );
        }
        box_el = box_el.child(fixes);
    }

    Some(box_el)
}

/// Sticky danger banner shown when local Tailscale sharing is ON while every loaded VPN profile is disconnected.
#[must_use]
pub(crate) fn vpn_dropped_banner(state: &AppState, p: Paint) -> Option<El> {
    if !matches!(
        state.vpn_gateway.placement.as_str(),
        "local-macos" | "local-linux"
    ) {
        return None;
    }
    if state.vpn_profiles.is_empty() {
        return None;
    }
    let has_connected_vpn = state
        .vpn_profiles
        .iter()
        .any(|prof| prof.state == "connected");
    if has_connected_vpn {
        return None;
    }
    let live = state.is_live();
    let colors = p.danger_colors();
    let default_id = state
        .vpn_profiles
        .iter()
        .find(|prof| prof.default)
        .or_else(|| state.vpn_profiles.first())
        .map(|prof| prof.id.clone());
    let mut actions = row().items_center().wrap().gap(METRICS.gap_xs);
    if let Some(id) = default_id {
        actions = actions.child(
            Button::new("Reconnect VPN")
                .variant(ButtonVariant::Contrast)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_connect(&id))
                .build(p.k)
                .key("vpn-gateway-drop-reconnect"),
        );
    }
    actions = actions.child(
        Button::new("Turn sharing off")
            .variant(ButtonVariant::Outline)
            .disabled(!live)
            .on_press(|s: &mut AppState| s.submit_vpn_gateway_placement("off"))
            .build(p.k)
            .key("vpn-gateway-drop-turn-off"),
    );
    Some(
        col()
            .key("vpn-gateway-vpn-dropped-banner")
            .role("status")
            .w_full()
            .min_w(0.0)
            .padding(METRICS.pad_card)
            .gap(METRICS.gap_xs)
            .radius(p.k.radius.md)
            .fill(colors.bg)
            .border(1.0, colors.border)
            .child(
                text("Work VPN is disconnected while sharing is ON — other Tailscale devices cannot reach shared work domains until you reconnect or turn sharing off.")
                    .font(p.k.ty.small_medium)
                    .color(colors.fg)
                    .wrap()
                    .w_full(),
            )
            .child(actions),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_password_passphrase_and_secret_text_input_uses_secure_true() {
        let files = [
            include_str!("vpn_profile_form.rs"),
            include_str!("vpn_gateway_wizard.rs"),
        ];
        let sensitive_fields = ["password_input", "passphrase_input", "oauth_paste_input"];
        for src in files {
            for field in sensitive_fields {
                let needle = "TextInput::new(&";
                for (idx, _) in src.match_indices(needle) {
                    let window_end = (idx + 260).min(src.len());
                    let snippet = &src[idx..window_end];
                    if snippet.contains(field) {
                        assert!(
                            snippet.contains(".secure()"),
                            "sensitive TextInput for {field} must set .secure():\n{snippet}"
                        );
                    }
                }
            }
        }
    }
}

//! Sequential 2-step Tailscale Split-Tunnel Gateway setup wizard (Step 1: ACL tags +
//! autoApprovers snippet; Step 2: 4-checkbox OAuth scope list + single masked
//! `tskey-client-...` paste field) and live capability verification grid.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, neutral_badge, status_pill};
use crate::vpn_gateway_setup::GatewayVerifyReportItem;

pub(crate) const TAILSCALE_TAGS_CONSOLE_URL: &str =
    "https://login.tailscale.com/admin/acls/visual/tags";
pub(crate) const TAILSCALE_OAUTH_URL: &str = "https://login.tailscale.com/admin/settings/oauth";

pub(crate) const TAILSCALE_ACL_SNIPPET: &str = r#""tagOwners": { "tag:sw-vpn-gw": ["autogroup:admin"] },
"autoApprovers": { "routes": { "198.18.0.0/16": ["tag:sw-vpn-gw"] } }"#;

const HELPER_UPGRADE_CMD: &str = r#"sudo "$HOME/.local/bin/sw" admin vpn multi-helper install"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SummaryTone {
    Muted,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusPillTone {
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

fn tag_auth_failed(report: &GatewayVerifyReportItem) -> bool {
    report
        .capabilities
        .iter()
        .any(|check| check.capability == "auth_keys" && check.state == "fail")
}

// An online bridge can keep serving traffic under its existing Tailscale identity.
// Only soften the headline when no other check needs attention.
fn tag_permission_warning(state: &AppState, report: &GatewayVerifyReportItem) -> bool {
    let gw = &state.vpn_gateway;
    gw.loaded
        && gw.healthy
        && gw.active_gateway_online
        && gw.findings.is_empty()
        && gw.placement != "off"
        && report.setup_verdict == "fail"
        && matches!(report.local_reachability.as_str(), "ok" | "unverified")
        && matches!(report.peer_reachability.as_str(), "ok" | "unverified")
        && tag_auth_failed(report)
        && report
            .capabilities
            .iter()
            .all(|check| match check.state.as_str() {
                "fail" => check.capability == "auth_keys",
                "warn" => check.capability == "gateway_tag",
                _ => true,
            })
}

#[must_use]
pub(crate) fn gateway_status_summary(state: &AppState) -> (String, SummaryTone) {
    let gw = &state.vpn_gateway;
    if gw.placement == "off" {
        return if gw.findings.is_empty() {
            (
                "Not enabled — your VPN runs on this device only. Turn this on if you want other Tailscale devices (your Mac, Linux box, or phone) to reach work domains through this split-tunnel gateway.".into(),
                SummaryTone::Muted,
            )
        } else {
            (
                "Not enabled, but Tailscale still has stale Split DNS entries pointing to an offline gateway. Click Clear stale DNS to restore normal DNS.".into(),
                SummaryTone::Warning,
            )
        };
    }
    if !gw.findings.is_empty() {
        return (
            format!(
                "Configured for {}, but Tailscale Split DNS is out of sync ({} issue(s)). Click Reconcile Split DNS to update your tailnet DNS.",
                gw.placement_label(),
                gw.findings.len()
            ),
            SummaryTone::Warning,
        );
    }
    if gw.loaded && !gw.active_gateway_online {
        let msg = match &gw.active_gateway_ip {
            Some(ip) => format!(
                "Configured for {} ({ip}), but the gateway peer currently appears offline on Tailscale.",
                gw.placement_label()
            ),
            None => format!(
                "Configured for {} — connect your VPN and click Check status once the gateway joins Tailscale.",
                gw.placement_label()
            ),
        };
        return (msg, SummaryTone::Muted);
    }
    if let Some(ref report) = gw.setup.verify_report {
        if tag_permission_warning(state, report) {
            let local = if report.local_reachability == "ok" {
                "Local access verified."
            } else {
                "Local access unverified."
            };
            return (
                format!(
                    "Gateway online. {local} Tailscale denied permission to create a key for tag:sw-vpn-gw. Check the tag and OAuth client below."
                ),
                SummaryTone::Warning,
            );
        }
        return match (
            report.setup_verdict.as_str(),
            report.local_reachability.as_str(),
            report.peer_reachability.as_str(),
        ) {
            (_, "fail", _) => (
                "Local OS DNS or tunnel path failed. See Live Gateway Verification below.".into(),
                SummaryTone::Danger,
            ),
            ("fail", "ok", _) => (
                "Setup issue detected (local path OK). See Live Gateway Verification below.".into(),
                SummaryTone::Danger,
            ),
            ("fail", _, _) => (
                "Gateway setup failed. See Live Gateway Verification below.".into(),
                SummaryTone::Danger,
            ),
            (_, "degraded", _) => (
                "Local OS DNS or tunnel path failed. See Live Gateway Verification below.".into(),
                SummaryTone::Warning,
            ),
            ("ok", "ok", "ok") => (
                "Local and peer Split-Tunnel paths verified".into(),
                SummaryTone::Muted,
            ),
            ("ok", "ok", "unverified") => (
                "Local app path verified · Peer path unverified".into(),
                SummaryTone::Muted,
            ),
            (_, "ok", "ok" | "unverified") => (
                "Gateway setup needs attention (local path OK). See Live Gateway Verification below.".into(),
                SummaryTone::Warning,
            ),
            (_, "ok", _) => (
                "Local app path verified · Peer path failed. See Live Gateway Verification below.".into(),
                SummaryTone::Warning,
            ),
            (setup, _, _) if setup != "ok" => (
                "Gateway setup needs attention. See Live Gateway Verification below.".into(),
                SummaryTone::Warning,
            ),
            _ => (
                "Bridge online — run Verify to test OS DNS & tunnel reachability".into(),
                SummaryTone::Muted,
            ),
        };
    }
    if !gw.loaded {
        return (
            format!(
                "Configured for {} — click Check status to verify gateway reachability and Tailscale Split DNS.",
                gw.placement_label()
            ),
            SummaryTone::Muted,
        );
    }
    if gw.active_gateway_ip.is_some() {
        (
            "Bridge online — run Verify to test OS DNS & tunnel reachability".into(),
            SummaryTone::Muted,
        )
    } else {
        (
            format!(
                "Configured for {} — connect your VPN and click Check status once the gateway joins Tailscale.",
                gw.placement_label()
            ),
            SummaryTone::Muted,
        )
    }
}

#[must_use]
pub(crate) fn gateway_status_pill_spec(
    state: &AppState,
    live: bool,
) -> (&'static str, StatusPillTone) {
    let gw = &state.vpn_gateway;
    if !live {
        ("Cached", StatusPillTone::Neutral)
    } else if gw.placement == "off" {
        if !gw.findings.is_empty() {
            ("Stale DNS", StatusPillTone::Warning)
        } else {
            ("Off", StatusPillTone::Neutral)
        }
    } else if !gw.healthy || !gw.findings.is_empty() {
        ("Out of sync", StatusPillTone::Warning)
    } else if gw.loaded && !gw.active_gateway_online {
        ("Offline", StatusPillTone::Warning)
    } else if let Some(ref report) = gw.setup.verify_report {
        if tag_permission_warning(state, report) {
            return ("Tag permission", StatusPillTone::Warning);
        }
        match (
            report.setup_verdict.as_str(),
            report.local_reachability.as_str(),
            report.peer_reachability.as_str(),
        ) {
            (_, "fail", _) => ("Path failed", StatusPillTone::Danger),
            ("fail", _, _) => ("Setup failed", StatusPillTone::Danger),
            (_, "degraded", _) => ("Degraded", StatusPillTone::Warning),
            ("ok", "ok", "ok") => ("Verified", StatusPillTone::Success),
            ("ok", "ok", "unverified") => ("Local verified", StatusPillTone::Success),
            (_, "ok", "ok" | "unverified") => ("Action needed", StatusPillTone::Warning),
            (_, "ok", _) => ("Peer failed", StatusPillTone::Warning),
            (setup, _, _) if setup != "ok" => ("Action needed", StatusPillTone::Warning),
            _ => ("Unverified", StatusPillTone::Info),
        }
    } else if !gw.loaded {
        ("Not checked", StatusPillTone::Neutral)
    } else {
        ("Unverified", StatusPillTone::Info)
    }
}

#[must_use]
pub(crate) fn gateway_status_pill(state: &AppState, live: bool, p: Paint) -> El {
    let (label, tone) = gateway_status_pill_spec(state, live);
    match tone {
        StatusPillTone::Neutral => neutral_badge(label, p),
        StatusPillTone::Info => status_pill(label, p.info_colors(), p),
        StatusPillTone::Success => status_pill(label, p.success_colors(), p),
        StatusPillTone::Warning => status_pill(label, p.warning_colors(), p),
        StatusPillTone::Danger => status_pill(label, p.danger_colors(), p),
    }
}

#[must_use]
pub(crate) fn verify_report_metadata_line(report: &GatewayVerifyReportItem) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(ref vp) = report.vantage_point
        && !vp.trim().is_empty()
    {
        parts.push(format!("Vantage: {}", vp.trim()));
    }
    if let Some(ref ts) = report.checked_at
        && !ts.trim().is_empty()
    {
        parts.push(format!("Checked: {}", ts.trim()));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

fn verdict_pill(label: &str, verdict: &str, p: Paint) -> El {
    let text = format!("{label}: {verdict}");
    match verdict {
        "ok" => status_pill(&text, p.success_colors(), p),
        "degraded" | "warn" => status_pill(&text, p.warning_colors(), p),
        "fail" => status_pill(&text, p.danger_colors(), p),
        _ => neutral_badge(&text, p),
    }
}

const OAUTH_SCOPE_ITEMS: &[&str] = &[
    "• DNS: Read & Write (`dns`)",
    "• Auth Keys: Write (`auth_keys`, tag: `tag:sw-vpn-gw`)",
    "• Devices → Core: Read & Write (`devices:core`, tag: `tag:sw-vpn-gw`)",
    "• Devices → Routes: Read (or Write for automatic route approval)",
];

fn open_url(s: &mut AppState, tx: &mut Tx, url: &str) {
    crate::ingress::open_validated_url(s, tx, url);
}

fn wrap_row(gap: f32) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(gap)
}

fn muted_wrap(msg: impl Into<String>, p: Paint) -> El {
    text(msg)
        .font(p.k.ty.small)
        .color(p.muted())
        .wrap()
        .w_full()
}

/// Renders the sequential 2-step Tailscale setup wizard when no OAuth binding exists yet
/// or when the person explicitly opened the setup wizard.
#[must_use]
pub(crate) fn oauth_setup_wizard(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let setup = &state.vpn_gateway.setup;
    let step = setup.wizard_step;

    let mut box_el = card(p)
        .key("vpn-gateway-oauth-wizard")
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
            .child(muted_wrap(
                "Merge these entries into the existing Tailscale policy. Keep other tags and routes. This defines the gateway tag and lets Tailscale approve its split-tunnel routes automatically.",
                p,
            ))
            .child(
                col()
                    .w_full()
                    .padding(METRICS.gap_sm)
                    .radius(p.k.radius.sm)
                    .fill(p.bg_panel())
                    .border(1.0, p.border())
                    .child(text(TAILSCALE_ACL_SNIPPET).font(p.k.ty.mono).color(p.text()).wrap().w_full()),
            )
            .child(
                wrap_row(METRICS.gap_sm)
                    .child(
                        Button::new("Copy ACL snippet")
                            .variant(ButtonVariant::Neutral)
                            .icon(&icons::COPY)
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                tx.copy(TAILSCALE_ACL_SNIPPET.to_owned());
                                s.set_toast("Copied Tailscale ACL snippet");
                            })
                            .build(p.k)
                            .key("vpn-wizard-copy-acl"),
                    )
                    .child(
                        Button::new("Open Tailscale Tags ↗")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                open_url(s, tx, TAILSCALE_TAGS_CONSOLE_URL);
                            })
                            .build(p.k)
                            .key("vpn-wizard-open-tags"),
                    )
                    .child(
                        Button::new("Next: Paste OAuth Secret →")
                            .variant(ButtonVariant::Contrast)
                            .on_press(|s: &mut AppState| s.vpn_gateway.setup.wizard_step = 1)
                            .build(p.k)
                            .key("vpn-wizard-next-step"),
                    ),
            );
    } else {
        let mut scopes = col().w_full().gap(2.0);
        for item in OAUTH_SCOPE_ITEMS {
            scopes = scopes.child(text(*item).font(p.k.ty.small).color(p.text()));
        }
        box_el = box_el
            .child(muted_wrap(
                "Create one OAuth client in Tailscale Admin → Trust credentials with these 4 scopes, then paste its `tskey-client-...` secret below (stored directly in your local keyring, never in logs):",
                p,
            ))
            .child(scopes)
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
            wrap_row(METRICS.gap_sm)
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
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            open_url(s, tx, TAILSCALE_OAUTH_URL);
                        })
                        .build(p.k)
                        .key("vpn-wizard-open-oauth"),
                )
                .child(
                    Button::new("← Back to Step 1")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.vpn_gateway.setup.wizard_step = 0)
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

    let tag_blocked = tag_auth_failed(report);
    let permission_warning = tag_permission_warning(state, report);
    let (header_pill_label, header_pill_colors) = if permission_warning {
        ("Tag permission", p.warning_colors())
    } else if report.local_reachability == "fail" {
        ("Path failed", p.danger_colors())
    } else if report.setup_verdict == "fail" {
        ("Setup failed", p.danger_colors())
    } else if report.ok
        && report.setup_verdict == "ok"
        && report.local_reachability == "ok"
        && report.peer_reachability == "ok"
    {
        ("All checks passed", p.success_colors())
    } else if report.ok && report.setup_verdict == "ok" && report.local_reachability == "ok" {
        ("Local verified", p.success_colors())
    } else if report.ok && report.setup_verdict == "ok" {
        ("Setup passed", p.info_colors())
    } else {
        ("Action needed", p.warning_colors())
    };

    let mut box_el = card(p)
        .key("vpn-gateway-verify-report")
        .gap(METRICS.gap_xs)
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
                .child(status_pill(header_pill_label, header_pill_colors, p)),
        )
        .child(
            wrap_row(METRICS.gap_xs)
                .key("vpn-gateway-verify-verdicts")
                .child(if permission_warning {
                    status_pill("Setup needs attention", p.warning_colors(), p)
                } else {
                    verdict_pill("Setup", &report.setup_verdict, p)
                })
                .child(verdict_pill("Local App", &report.local_reachability, p))
                .child(verdict_pill("Peer", &report.peer_reachability, p)),
        );

    if let Some(meta) = verify_report_metadata_line(report) {
        box_el = box_el.child(muted_wrap(meta, p).key("vpn-gateway-verify-metadata"));
    }

    if tag_blocked {
        let mut links = wrap_row(METRICS.gap_sm);
        for (label, url, key) in [
            (
                "Check Tailscale tags ↗",
                TAILSCALE_TAGS_CONSOLE_URL,
                "vpn-verify-check-tags",
            ),
            (
                "Check OAuth clients ↗",
                TAILSCALE_OAUTH_URL,
                "vpn-verify-check-oauth",
            ),
        ] {
            links = links.child(
                Button::new(label)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| open_url(s, tx, url))
                    .build(p.k)
                    .key(key),
            );
        }
        box_el = box_el
            .child(muted_wrap(
                "Check that tag:sw-vpn-gw exists in Tailscale Access Controls. Allow the gateway OAuth client to write Auth Keys for that tag, then click Verify gateway. You can leave the VPN connected.",
                p,
            ))
            .child(links);
    }

    let mut needs_helper_upgrade = report.helper_protocol == 1;
    let mut needs_tag_convert = false;

    for check in &report.capabilities {
        if check.capability == "helper_v2" && check.state == "fail" {
            needs_helper_upgrade = true;
        }
        if check.capability == "gateway_tag" && check.state == "warn" && !tag_blocked {
            needs_tag_convert = true;
        }
        let (badge_label, colors) = match check.state.as_str() {
            "ok" => ("OK", p.success_colors()),
            "skipped" => ("Skipped", p.info_colors()),
            "unverified" => ("Unverified", p.info_colors()),
            "fail" => ("FAIL", p.danger_colors()),
            _ => ("WARN", p.warning_colors()),
        };
        let detail = if tag_blocked && check.capability == "gateway_tag" && check.state == "warn" {
            "The gateway tag is unconfirmed. Fix the key permission before converting the gateway."
        } else {
            &check.detail
        };
        box_el = box_el.child(
            wrap_row(METRICS.gap_xs)
                .child(status_pill(badge_label, colors, p))
                .child(neutral_badge(&check.capability, p))
                .child(
                    text(detail)
                        .font(p.k.ty.small)
                        .color(p.text())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
        if let Some(ref fix) = check.fix
            && !(tag_blocked && matches!(check.capability.as_str(), "auth_keys" | "gateway_tag"))
        {
            box_el = box_el.child(muted_wrap(format!("Fix: {fix}"), p));
        }
    }

    if needs_helper_upgrade || needs_tag_convert {
        let mut fixes = wrap_row(METRICS.gap_sm);
        if needs_helper_upgrade {
            fixes = fixes.child(
                Button::new("Copy helper upgrade command")
                    .variant(ButtonVariant::Contrast)
                    .icon(&icons::COPY)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        tx.copy(HELPER_UPGRADE_CMD.to_owned());
                        s.set_toast(format!("Copied: {HELPER_UPGRADE_CMD}"));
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
    let mut actions = row().items_center().flex_wrap().gap(METRICS.gap_xs);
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
    fn online_gateway_with_denied_tag_explains_permissions_before_conversion() {
        use super::{
            StatusPillTone, SummaryTone, gateway_status_pill_spec, gateway_status_summary,
        };
        use crate::state::{AppState, Section};
        use crate::theme::METRICS;
        use crate::vpn_gateway_setup::decode_gateway_verify_result;
        use rune::{Env, Runtime};

        let mut state = AppState::scene_vpn();
        state.section = Section::Routing;
        let gw = &mut state.vpn_gateway;
        gw.placement = "local-macos".into();
        gw.loaded = true;
        gw.healthy = true;
        gw.active_gateway_online = true;
        gw.findings.clear();
        let mut report = decode_gateway_verify_result(&serde_json::json!({
            "setup_verdict": "fail",
            "capabilities": [
                {"capability": "gateway_tag", "state": "warn"},
                {"capability": "route_approved", "state": "ok"},
                {"capability": "auth_keys", "state": "fail"},
                {"capability": "tls_canary", "state": "skipped"}
            ]
        }))
        .expect("gateway report");
        gw.setup.verify_report = Some(report.clone());
        let (message, tone) = gateway_status_summary(&state);
        assert_eq!(tone, SummaryTone::Warning);
        assert!(message.contains("Gateway online. Local access unverified."));
        assert!(message.contains("tag:sw-vpn-gw"));
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Tag permission", StatusPillTone::Warning)
        );

        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("vpn-verify-check-tags").is_some());
        assert!(rt.find("vpn-verify-check-oauth").is_some());
        assert!(rt.find("vpn-verify-convert-tagged").is_none());
        report.local_reachability = "ok".into();
        rt.update(|s, _| s.vpn_gateway.setup.verify_report = Some(report.clone()));
        assert!(
            gateway_status_summary(&rt.state)
                .0
                .contains("Local access verified.")
        );

        for (local, peer, route) in [
            ("fail", "unverified", "ok"),
            ("ok", "fail", "ok"),
            ("ok", "unverified", "fail"),
        ] {
            let mut failed = report.clone();
            failed.local_reachability = local.into();
            failed.peer_reachability = peer.into();
            failed.capabilities[1].state = route.into();
            rt.update(|s, _| s.vpn_gateway.setup.verify_report = Some(failed));
            assert_eq!(gateway_status_summary(&rt.state).1, SummaryTone::Danger);
            assert_eq!(
                gateway_status_pill_spec(&rt.state, true).1,
                StatusPillTone::Danger
            );
        }

        report.setup_verdict = "warn".into();
        report.capabilities[2].state = "ok".into();
        rt.update(|s, _| s.vpn_gateway.setup.verify_report = Some(report));
        rt.frame(0.0);
        assert!(rt.find("vpn-verify-check-oauth").is_none());
        assert!(rt.find("vpn-verify-convert-tagged").is_some());
    }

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

    #[test]
    fn gateway_status_summary_reflects_typed_verdicts_honestly() {
        use super::{
            HELPER_UPGRADE_CMD, StatusPillTone, SummaryTone, gateway_status_pill_spec,
            gateway_status_summary, verify_report_metadata_line,
        };
        use crate::state::AppState;
        use crate::vpn_gateway_setup::GatewayVerifyReportItem;

        assert_eq!(
            HELPER_UPGRADE_CMD,
            r#"sudo "$HOME/.local/bin/sw" admin vpn multi-helper install"#
        );
        assert!(
            !HELPER_UPGRADE_CMD.contains("PATH="),
            "helper upgrade command must not pass user PATH into sudo"
        );

        let mut state = AppState::scene_vpn();
        state.vpn_gateway.placement = "local-macos".into();
        state.vpn_gateway.findings.clear();
        state.vpn_gateway.loaded = true;
        state.vpn_gateway.healthy = true;
        state.vpn_gateway.active_gateway_ip = Some("100.64.0.42".into());
        state.vpn_gateway.active_gateway_online = true;
        state.vpn_gateway.setup.verify_report = None;

        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(
            summary,
            "Bridge online — run Verify to test OS DNS & tunnel reachability"
        );
        assert_eq!(tone, SummaryTone::Muted);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Unverified", StatusPillTone::Info)
        );

        let make_report = |setup: &str, local: &str, peer: &str| GatewayVerifyReportItem {
            ok: setup == "ok" && local == "ok",
            helper_protocol: 2,
            helper_warning: None,
            gateway_ip: Some("100.64.0.42".into()),
            advertised_prefix: Some("198.18.0.0/16".into()),
            vantage_point: Some("local-macos".into()),
            checked_at: Some("2026-12-06T18:30:00Z".into()),
            setup_verdict: setup.into(),
            local_reachability: local.into(),
            peer_reachability: peer.into(),
            capabilities: Vec::new(),
            next_action: None,
        };

        let sample = make_report("ok", "ok", "unverified");
        assert_eq!(
            verify_report_metadata_line(&sample).as_deref(),
            Some("Vantage: local-macos · Checked: 2026-12-06T18:30:00Z")
        );
        let mut only_vp = sample.clone();
        only_vp.checked_at = None;
        assert_eq!(
            verify_report_metadata_line(&only_vp).as_deref(),
            Some("Vantage: local-macos")
        );
        let mut no_meta = sample;
        no_meta.vantage_point = None;
        no_meta.checked_at = None;
        assert_eq!(verify_report_metadata_line(&no_meta), None);

        // setup_verdict == "fail" must take precedence over local_reachability == "ok" (never green).
        for peer in ["unverified", "ok", "fail"] {
            state.vpn_gateway.setup.verify_report = Some(make_report("fail", "ok", peer));
            let (summary, tone) = gateway_status_summary(&state);
            assert_eq!(
                summary,
                "Setup issue detected (local path OK). See Live Gateway Verification below."
            );
            assert_eq!(tone, SummaryTone::Danger);
            assert_eq!(
                gateway_status_pill_spec(&state, true),
                ("Setup failed", StatusPillTone::Danger)
            );
        }

        state.vpn_gateway.setup.verify_report =
            Some(make_report("fail", "unverified", "unverified"));
        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(
            summary,
            "Gateway setup failed. See Live Gateway Verification below."
        );
        assert_eq!(tone, SummaryTone::Danger);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Setup failed", StatusPillTone::Danger)
        );

        state.vpn_gateway.setup.verify_report = Some(make_report("ok", "fail", "unverified"));
        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(
            summary,
            "Local OS DNS or tunnel path failed. See Live Gateway Verification below."
        );
        assert_eq!(tone, SummaryTone::Danger);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Path failed", StatusPillTone::Danger)
        );

        state.vpn_gateway.setup.verify_report = Some(make_report("ok", "degraded", "unverified"));
        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(
            summary,
            "Local OS DNS or tunnel path failed. See Live Gateway Verification below."
        );
        assert_eq!(tone, SummaryTone::Warning);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Degraded", StatusPillTone::Warning)
        );

        state.vpn_gateway.setup.verify_report = Some(make_report("ok", "ok", "unverified"));
        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(summary, "Local app path verified · Peer path unverified");
        assert_eq!(tone, SummaryTone::Muted);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Local verified", StatusPillTone::Success)
        );

        state.vpn_gateway.setup.verify_report = Some(make_report("ok", "ok", "ok"));
        let (summary, tone) = gateway_status_summary(&state);
        assert_eq!(summary, "Local and peer Split-Tunnel paths verified");
        assert_eq!(tone, SummaryTone::Muted);
        assert_eq!(
            gateway_status_pill_spec(&state, true),
            ("Verified", StatusPillTone::Success)
        );
    }
}

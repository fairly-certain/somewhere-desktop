//! Overview attention issues card backed by the daemon `issues` View.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::format_count;
use crate::model::{IssueItem, MachineInfo};
use crate::state::{AppState, MachineDetailTab, Section, SettingsPane};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{TAILSCALE_ADMIN_MACHINES_URL, card, neutral_badge, status_pill};

fn issue_severity_colors(sev: &str, p: Paint) -> rune_kit::StateColors {
    match sev {
        "critical" => p.danger_colors(),
        "warn" => p.warning_colors(),
        _ => p.info_colors(),
    }
}

fn find_matching_machine_key(state: &AppState, target: &str) -> Option<String> {
    state
        .machines
        .iter()
        .find(|m| {
            m.machine == target
                || m.name == target
                || format!("{}/{}", m.provider_instance, m.name) == target
                || format!("{}/{}", m.provider, m.name) == target
        })
        .map(MachineInfo::unique_key)
}

fn attention_row(state: &AppState, issue: &IssueItem, p: Paint) -> El {
    let sev_pill = status_pill(
        &issue.severity,
        issue_severity_colors(&issue.severity, p),
        p,
    );
    let mut head = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(sev_pill)
        .child(
            text(&issue.title)
                .font(p.k.ty.ui_medium)
                .color(p.text())
                .wrap(),
        );
    if let Some(host) = issue.host.as_deref() {
        let friendly = state.peer_display_name(host);
        if !issue.title.contains(host) && !issue.title.contains(&friendly) {
            head = head.child(neutral_badge(&friendly, p));
        }
    }
    if let Some(ctx) = issue.context.as_deref() {
        head = head.child(neutral_badge(ctx, p));
    }
    if issue.stale {
        head = head.child(neutral_badge("stale", p));
    }
    let has_start_apple = issue.remediation.as_deref() == Some("start_apple_container")
        && cfg!(target_os = "macos")
        && issue.host.is_none();
    let is_compute_retry = matches!(
        issue.remediation.as_deref(),
        Some("open_compute" | "refresh_providers")
    );
    let is_tailscale = issue.remediation.as_deref() == Some("reauth_tailscale")
        || issue.id == "readiness:daemon:tailscale";
    let has_remediation_button = has_start_apple || is_compute_retry || is_tailscale;

    let mut body = col().grow(1.0).min_w(0.0).gap(METRICS.gap_xs).child(head);
    if !issue.detail.is_empty() {
        body = body.child(
            text(&issue.detail)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    if !has_remediation_button && let Some(hint) = &issue.hint {
        body = body.child(
            text(hint)
                .font(p.k.ty.mono)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    let mut actions: Vec<El> = Vec::new();
    if has_start_apple {
        let key_id = issue.id.clone();
        let instance = issue.instance.clone();
        actions.push(
            Button::new(if state.apple_container_start_busy {
                "Starting…"
            } else {
                "Start container service"
            })
            .variant(ButtonVariant::Contrast)
            .icon(&icons::PLAY)
            .disabled(state.apple_container_start_busy || !state.is_live())
            .on_press(move |s: &mut AppState| s.start_apple_container(instance.clone()))
            .build(p.k)
            .key(format!("overview-issue-start-apple-{key_id}")),
        );
        actions.push(
            Button::new("Compute")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.settings_pane = SettingsPane::Compute;
                    s.set_section(Section::Settings, tx);
                })
                .build(p.k)
                .key(format!("overview-issue-compute-{key_id}")),
        );
    } else if is_compute_retry {
        let key_id = issue.id.clone();
        let instance = issue.instance.clone();
        actions.push(
            Button::new(if state.refreshing {
                "Refreshing…"
            } else {
                "Retry"
            })
            .variant(ButtonVariant::Neutral)
            .icon(&icons::REFRESH)
            .disabled(state.refreshing || !state.is_live())
            .on_press(move |s: &mut AppState| s.refresh_provider_health(instance.clone()))
            .build(p.k)
            .key(format!("overview-issue-retry-{key_id}")),
        );
        actions.push(
            Button::new("Compute")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.settings_pane = SettingsPane::Compute;
                    s.set_section(Section::Settings, tx);
                })
                .build(p.k)
                .key(format!("overview-issue-compute-{key_id}")),
        );
    }

    if is_tailscale {
        actions.push(
            Button::new(if state.tailscale_reauth_busy {
                "Re-authenticating…"
            } else {
                "Re-authenticate"
            })
            .variant(ButtonVariant::Contrast)
            .icon(&icons::REFRESH)
            .disabled(!state.is_live() || state.tailscale_reauth_busy)
            .on_press(|s: &mut AppState| s.reauth_tailscale())
            .build(p.k)
            .key("overview-issue-tailscale-reauth"),
        );
        actions.push(
            Button::new("Tailscale Admin")
                .variant(ButtonVariant::Outline)
                .icon(&icons::EXTERNAL)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    crate::ingress::open_validated_url(s, tx, TAILSCALE_ADMIN_MACHINES_URL);
                })
                .build(p.k)
                .key("overview-issue-tailscale-admin"),
        );
    }

    if let Some(target) = issue.machine.as_deref()
        && let Some(machine_key) = find_matching_machine_key(state, target)
    {
        let key_id = issue.id.clone();
        let open_access =
            issue.remediation.as_deref() == Some("open_access") || issue.id.starts_with("binding:");
        actions.push(
            Button::new("Inspect")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.selected_machine = Some(machine_key.clone());
                    s.selected_attached_port = None;
                    s.machine_tab = if open_access {
                        MachineDetailTab::Access
                    } else {
                        MachineDetailTab::Controls
                    };
                    s.set_section(Section::Machines, tx);
                })
                .build(p.k)
                .key(format!("overview-issue-machine-{key_id}")),
        );
    } else if let Some(target) = issue.machine.as_deref()
        && let Some(group_key) = state
            .standalone_attached_groups()
            .into_iter()
            .find(|g| g.machine == target)
            .map(|g| g.key)
    {
        let key_id = issue.id.clone();
        actions.push(
            Button::new("Inspect")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.selected_attached_port = Some(group_key.clone());
                    s.selected_machine = None;
                    s.set_section(Section::Machines, tx);
                })
                .build(p.k)
                .key(format!("overview-issue-attached-{key_id}")),
        );
    } else if !has_start_apple && !is_compute_retry {
        if matches!(issue.category.as_str(), "diagnostic" | "resource" | "host") {
            let key_id = issue.id.clone();
            actions.push(
                Button::new("Diagnostics")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.settings_pane = SettingsPane::Diagnostics;
                        s.set_section(Section::Settings, tx);
                    })
                    .build(p.k)
                    .key(format!("overview-issue-diag-{key_id}")),
            );
        } else if issue.category == "provider" {
            let key_id = issue.id.clone();
            actions.push(
                Button::new("Compute")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.settings_pane = SettingsPane::Compute;
                        s.set_section(Section::Settings, tx);
                    })
                    .build(p.k)
                    .key(format!("overview-issue-provider-{key_id}")),
            );
        }
    }

    let mut r = row()
        .key(format!("overview-issue-{}", issue.id))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_sm)
        .child(body);
    if !actions.is_empty() {
        // Wraps so two actions stack instead of squeezing the issue text on narrow windows.
        r = r.child(
            row()
                .items_center()
                .justify_end()
                .flex_wrap()
                .gap(METRICS.gap_xs)
                .children(actions),
        );
    }
    r
}

pub(crate) fn attention_card(state: &AppState, p: Paint) -> Option<El> {
    let issues = state.filtered_issues();
    if issues.is_empty() {
        return None;
    }
    let has_critical = issues.iter().any(|i| i.severity == "critical");
    let has_warn = issues.iter().any(|i| i.severity == "warn");
    let pill_colors = if has_critical {
        p.danger_colors()
    } else if has_warn {
        p.warning_colors()
    } else {
        p.info_colors()
    };
    let mut box_el = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Needs attention")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(2)
                        .grow(1.0),
                )
                .child(status_pill(
                    &format_count(issues.len() as u64, "issue", "issues"),
                    pill_colors,
                    p,
                )),
        )
        .child(Divider::horizontal().build(p.k));

    for issue in issues.iter().take(6) {
        box_el = box_el.child(attention_row(state, issue, p));
    }
    if issues.len() > 6 {
        box_el = box_el.child(
            text(format!(
                "Showing 6 of {} issues — inspect Diagnostics or Machines for full details.",
                issues.len()
            ))
            .font(p.k.ty.small)
            .color(p.muted())
            .wrap()
            .w_full(),
        );
    }
    Some(box_el)
}

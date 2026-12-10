//! Left navigation rail with vector icons, non-color-only status pills, and compact footer.

use rune::{El, Icon, col, el, icon, row, text};

use crate::model::DaemonStatus;
use crate::platform::HostOs;
use crate::prefs::AutoApproveMode;
use crate::state::{AppState, Section, SettingsPane};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::selection_bar;
use crate::ui::{icons, sidebar_update};

fn status_dot(color: rune::Color) -> El {
    el().size(METRICS.dot_size, METRICS.dot_size)
        .radius(METRICS.dot_size / 2.0)
        .fill(color)
}

fn daemon_dot(daemon: DaemonStatus, p: Paint) -> El {
    let color = match daemon {
        DaemonStatus::Connected => p.success_colors().icon,
        DaemonStatus::Reconnecting => p.warning_colors().icon,
        DaemonStatus::Offline => p.danger_colors().icon,
    };
    status_dot(color)
}

fn section_icon(section: Section) -> &'static Icon {
    match section {
        Section::Overview => &icons::OVERVIEW,
        Section::Machines => &icons::MACHINES,
        Section::Sharing => &icons::SHARING,
        Section::Vpn => &icons::VPN,
        Section::Routing => &icons::ROUTING,
        Section::Operations => &icons::OPERATIONS,
        Section::Secrets => &icons::SECRETS,
        Section::Devices => &icons::DEVICES,
        Section::Updates => &icons::UPDATES,
        Section::Settings => &icons::SETTINGS,
    }
}

fn section_group_label(label: &str, p: Paint) -> El {
    row()
        .w_full()
        .px(METRICS.gap_sm)
        .pt(METRICS.gap_sm)
        .pb(2.0)
        .child(text(label).font(p.k.ty.small_medium).color(p.muted()))
}

fn nav_pill(label: String, colors: Option<rune_kit::StateColors>, p: Paint) -> El {
    let (bg, fg, border) = match colors {
        Some(c) => (c.bg, c.fg, c.border),
        None => (p.bg_elevated(), p.muted(), p.border()),
    };
    row()
        .h_fit()
        .self_center()
        .px(6.0)
        .py(2.0)
        .radius(p.k.radius.sm)
        .fill(bg)
        .border(1.0, border)
        .child(text(label).font(p.k.ty.small_medium).color(fg))
}

fn vpn_status_badge(state: &AppState, p: Paint) -> Option<(El, &'static str)> {
    let any_profile_connected = state.vpn_profiles.iter().any(|pr| pr.is_connected());
    let any_profile_needs_code = state.vpn_profiles.iter().any(|pr| pr.needs_code());
    let any_profile_problem = state.vpn_profiles.iter().any(|pr| pr.problem.is_some());
    if state.vpn_profiles.is_empty() && !state.vpn_gateway.loaded {
        return None;
    }
    if !state.is_live() {
        return Some((nav_pill("Cached".into(), None, p), "cached"));
    }
    if state.pending_code_decision().is_some() || any_profile_needs_code {
        return Some((
            nav_pill("Code".into(), Some(p.warning_colors()), p),
            "needs verification code",
        ));
    }
    if any_profile_connected {
        return Some((
            nav_pill("On".into(), Some(p.success_colors()), p),
            "connected",
        ));
    }
    if any_profile_problem {
        return Some((
            nav_pill("Issue".into(), Some(p.warning_colors()), p),
            "needs attention",
        ));
    }
    Some((nav_pill("Off".into(), None, p), "off"))
}

fn nav_item(state: &AppState, section: Section, selected: bool, p: Paint) -> El {
    let fill = if selected { p.bg_panel() } else { p.bg_shell() };
    let border = if selected { p.border() } else { p.bg_shell() };
    let label_color = if selected { p.text() } else { p.muted() };
    let font = if selected {
        p.k.ty.ui_medium
    } else {
        p.k.ty.ui
    };

    let (trailing, a11y_suffix) = match section {
        Section::Machines if !state.machines.is_empty() => {
            let count = format!("{}/{}", state.running_machine_count(), state.machines.len());
            let badge = nav_pill(count, None, p);
            (Some(badge), None)
        }
        Section::Sharing => {
            let total = state.ingress_shares.len() + state.ingress_grants.len();
            if total > 0 {
                let any_stale = state.ingress_shares.iter().any(|s| s.stale)
                    || state.ingress_grants.iter().any(|g| g.stale);
                (
                    Some(nav_pill(
                        total.to_string(),
                        if any_stale {
                            Some(p.warning_colors())
                        } else {
                            None
                        },
                        p,
                    )),
                    Some("active shares"),
                )
            } else {
                (None, None)
            }
        }
        Section::Vpn => match vpn_status_badge(state, p) {
            Some((el, desc)) => (Some(el), Some(desc)),
            None => (None, None),
        },
        Section::Routing if !state.vpn_gateway.findings.is_empty() => {
            if state.is_live() {
                (
                    Some(nav_pill("Drift".into(), Some(p.warning_colors()), p)),
                    Some("split DNS drift"),
                )
            } else {
                (
                    Some(nav_pill("Cached".into(), None, p)),
                    Some("cached routing state"),
                )
            }
        }
        Section::Operations if !state.decisions.is_empty() => (
            Some(nav_pill(
                state.decisions.len().to_string(),
                Some(p.warning_colors()),
                p,
            )),
            Some("pending approvals"),
        ),
        Section::Secrets => {
            let unhealthy = state
                .secrets
                .providers
                .iter()
                .filter(|pr| !pr.is_ready())
                .count();
            if unhealthy > 0 {
                (
                    Some(nav_pill("Setup".into(), Some(p.warning_colors()), p)),
                    Some("vault needs attention"),
                )
            } else if !state.secrets.bindings.is_empty() {
                (
                    Some(nav_pill(state.secrets.bindings.len().to_string(), None, p)),
                    None,
                )
            } else {
                (None, None)
            }
        }
        Section::Devices if state.devices.is_connected() => {
            if state.devices.is_remote_focus() {
                (
                    Some(nav_pill("Remote".into(), Some(p.info_colors()), p)),
                    Some("remote focus active"),
                )
            } else {
                (
                    Some(nav_pill("Link".into(), Some(p.success_colors()), p)),
                    Some("peer linked"),
                )
            }
        }
        Section::Updates => match sidebar_update::nav_badge(state) {
            Some((label, urgent)) => (
                Some(nav_pill(
                    label.into(),
                    Some(if urgent {
                        p.warning_colors()
                    } else {
                        p.info_colors()
                    }),
                    p,
                )),
                Some(label),
            ),
            None => (None, None),
        },
        _ => (None, None),
    };

    let shortcut = if cfg!(target_os = "macos") {
        format!("Cmd+{}", section.shortcut_digit())
    } else {
        format!("Ctrl+{}", section.shortcut_digit())
    };

    let mut item = row()
        .key(section.key())
        .role("button")
        .label(section.label())
        .shortcut_hint(shortcut)
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 1.0, p.focus_ring())
        .w_full()
        .min_h(METRICS.nav_row_h)
        .px(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(fill)
        .hover_fill(p.bg_panel())
        .border(1.0, border)
        .on_press(move |s: &mut AppState| {
            s.section = section;
            if section == Section::Devices
                && let Some(worker) = &s.backend
            {
                worker.send(crate::backend::BackendCommand::RefreshDeviceSeats);
            }
        })
        .child(selection_bar(selected, p))
        .child(icon(section_icon(section), 15.0).color(label_color))
        .child(
            text(section.label())
                .font(font)
                .color(label_color)
                .grow(1.0),
        );

    if let Some(desc) = a11y_suffix {
        item = item.description(format!("Status: {desc}"));
    }
    if let Some(badge) = trailing {
        item = item.child(badge);
    }

    item
}

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let top_inset = if state.capabilities.os == HostOs::MacOs {
        METRICS.sidebar_top_mac
    } else {
        METRICS.gap_sm
    };
    let header = col()
        .w_full()
        .px(METRICS.gap_sm)
        .pt(top_inset)
        .pb(METRICS.gap_sm)
        .gap(METRICS.gap_xs)
        .child(
            row()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(icon(&icons::BRAND, 19.0).color(p.accent()))
                .child(text("Somewhere").font(p.detail_title()).color(p.text())),
        )
        .child(
            text(format!(
                "{} · {}",
                state.capabilities.os.label(),
                state.context_name
            ))
            .label("Active context")
            .font(p.k.ty.small)
            .color(p.muted()),
        );

    let nav = col()
        .role("navigation")
        .label("Primary navigation")
        .w_full()
        .gap(METRICS.gap_xs)
        .child(nav_item(
            state,
            Section::Overview,
            state.section == Section::Overview,
            p,
        ))
        .child(nav_item(
            state,
            Section::Machines,
            state.section == Section::Machines,
            p,
        ))
        .child(nav_item(
            state,
            Section::Sharing,
            state.section == Section::Sharing,
            p,
        ))
        .child(section_group_label("NETWORK", p))
        .child(nav_item(
            state,
            Section::Vpn,
            state.section == Section::Vpn,
            p,
        ))
        .child(nav_item(
            state,
            Section::Routing,
            state.section == Section::Routing,
            p,
        ))
        .child(section_group_label("TRUST", p))
        .child(nav_item(
            state,
            Section::Operations,
            state.section == Section::Operations,
            p,
        ))
        .child(nav_item(
            state,
            Section::Secrets,
            state.section == Section::Secrets,
            p,
        ))
        .child(nav_item(
            state,
            Section::Devices,
            state.section == Section::Devices,
            p,
        ))
        .child(section_group_label("FLEET", p))
        .child(nav_item(
            state,
            Section::Updates,
            state.section == Section::Updates,
            p,
        ));

    let mut footer = col()
        .w_full()
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_xs)
        .radius(p.k.radius.md)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
        .child(
            row()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(daemon_dot(state.daemon_status, p))
                .child(
                    text(state.daemon_status.short_label())
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0),
                ),
        );

    if state.auto_approve != AutoApproveMode::Off {
        let colors = match state.auto_approve {
            AutoApproveMode::Triggered => p.success_colors(),
            AutoApproveMode::Safe => p.info_colors(),
            _ => p.warning_colors(),
        };
        footer = footer.child(
            row()
                .key("sidebar-auto-approve-badge")
                .role("button")
                .label(format!(
                    "Desktop auto-approve: {}",
                    state.auto_approve.badge_label()
                ))
                .focusable(true)
                .focus_ring(2.0, 1.0, p.focus_ring())
                .w_full()
                .px(6.0)
                .py(METRICS.gap_xs)
                .gap(METRICS.gap_xs)
                .items_center()
                .radius(p.k.radius.sm)
                .fill(colors.bg)
                .border(1.0, colors.border)
                .on_press(|s: &mut AppState| {
                    s.section = Section::Settings;
                    s.settings_pane = SettingsPane::Approvals;
                })
                .child(
                    text(format!(
                        "Auto-approve: {}",
                        state.auto_approve.badge_label()
                    ))
                    .font(p.k.ty.small_medium)
                    .color(colors.fg)
                    .grow(1.0)
                    .min_w(0.0),
                ),
        );
    }

    let mode_caption = if state.backend.is_none() {
        "Preview fixture".to_owned()
    } else if !state.is_live() {
        "Cached read-only".to_owned()
    } else {
        "Daemon connected".to_owned()
    };
    footer = footer.child(text(mode_caption).font(p.k.ty.small).color(p.muted()));

    let mut footer_stack = col().w_full().gap(METRICS.gap_xs);
    if let Some(update) = sidebar_update::control(state, p) {
        footer_stack = footer_stack.child(update);
    }
    let footer_stack = footer_stack.child(footer).child(nav_item(
        state,
        Section::Settings,
        state.section == Section::Settings,
        p,
    ));

    col()
        .key("sidebar")
        .w(METRICS.sidebar_w)
        .h_full()
        .py(METRICS.gap_xs)
        .gap(METRICS.gap_sm)
        .child(header)
        .child(nav.grow(1.0).min_h(0.0))
        .child(footer_stack)
}

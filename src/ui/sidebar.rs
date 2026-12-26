//! Left navigation rail with vector icons, non-color-only status pills, and compact footer.

use rune::{El, Icon, Spring, SystemMaterial, col, el, icon, row, text};

use crate::model::DaemonStatus;
use crate::nav::NavGroup;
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

fn section_group_label(group: NavGroup, compact: bool, p: Paint) -> El {
    let label = group.label();
    row()
        .key(format!("nav-group-{}", label.to_ascii_lowercase()))
        .w_full()
        .px(METRICS.gap_sm)
        .pt(if compact {
            METRICS.gap_sm
        } else {
            METRICS.gap_md
        })
        .pb(2.0)
        .child(
            text(label)
                .key(format!("nav-group-label-{}", label.to_ascii_lowercase()))
                .role("heading")
                .level(2)
                .font(p.k.ty.small_medium)
                .color(p.muted()),
        )
}

/// Semantic tone of a nav badge; resolved to colours only when drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tone {
    Neutral,
    Warning,
    Success,
    Info,
}

/// A nav row's trailing badge as plain data, so the memoised nav region fingerprints exactly
/// what it draws.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NavBadge {
    label: String,
    tone: Tone,
    /// Appended to the row's accessible description as `Status: …`.
    status: Option<&'static str>,
}

fn badge(label: impl Into<String>, tone: Tone, status: Option<&'static str>) -> Option<NavBadge> {
    Some(NavBadge {
        label: label.into(),
        tone,
        status,
    })
}

fn nav_pill(b: &NavBadge, p: Paint) -> El {
    let colors = match b.tone {
        Tone::Neutral => None,
        Tone::Warning => Some(p.warning_colors()),
        Tone::Success => Some(p.success_colors()),
        Tone::Info => Some(p.info_colors()),
    };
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
        .child(text(&b.label).font(p.k.ty.small_medium).color(fg))
}

fn vpn_status_badge(state: &AppState) -> Option<NavBadge> {
    let any_profile_connected = state.vpn_profiles.iter().any(|pr| pr.is_connected());
    let any_profile_attention = state.vpn_profiles.iter().any(|pr| pr.needs_attention());
    let any_profile_recovering = state.vpn_profiles.iter().any(|pr| pr.is_recovering());
    let any_profile_attaching = state.vpn_profiles.iter().any(|pr| pr.is_attaching());
    let any_profile_needs_code = state.vpn_profiles.iter().any(|pr| pr.needs_code());
    let any_profile_problem = state.vpn_profiles.iter().any(|pr| pr.problem.is_some());
    if state.vpn_profiles.is_empty() && !state.vpn_gateway.loaded {
        return None;
    }
    if !state.is_live() {
        return badge("Cached", Tone::Neutral, Some("cached"));
    }
    if state.pending_code_decision().is_some() || any_profile_needs_code {
        return badge("Code", Tone::Warning, Some("needs verification code"));
    }
    if any_profile_attention {
        return badge("Issue", Tone::Warning, Some("needs attention"));
    }
    if any_profile_recovering {
        return badge(
            "Reconnecting…",
            Tone::Neutral,
            Some("reconnecting after network change"),
        );
    }
    if any_profile_attaching
        || state.vpn_ui.connecting.is_some()
        || state.vpn_profiles.iter().any(|pr| pr.is_connecting())
    {
        return badge("Connecting…", Tone::Neutral, Some("connecting"));
    }
    if any_profile_connected {
        return badge("On", Tone::Success, Some("connected"));
    }
    if any_profile_problem {
        return badge("Issue", Tone::Warning, Some("needs attention"));
    }
    badge("Off", Tone::Neutral, Some("off"))
}

/// The badge a section's nav row shows, from everything in state it depends on.
fn nav_badge(state: &AppState, section: Section) -> Option<NavBadge> {
    match section {
        Section::Machines if !state.machines.is_empty() => {
            let count = format!("{}/{}", state.running_machine_count(), state.machines.len());
            badge(count, Tone::Neutral, None)
        }
        Section::Sharing => {
            let total = state.ingress_shares.len() + state.ingress_grants.len();
            let any_stale = state.ingress_shares.iter().any(|s| s.stale)
                || state.ingress_grants.iter().any(|g| g.stale);
            let tone = if any_stale {
                Tone::Warning
            } else {
                Tone::Neutral
            };
            (total > 0)
                .then(|| badge(total.to_string(), tone, Some("active shares")))
                .flatten()
        }
        Section::Vpn => vpn_status_badge(state),
        Section::Routing if !state.vpn_gateway.findings.is_empty() => {
            if state.is_live() {
                badge("Check", Tone::Warning, Some("split DNS drift"))
            } else {
                badge("Cached", Tone::Neutral, Some("cached routing state"))
            }
        }
        Section::Operations if !state.decisions.is_empty() => badge(
            state.decisions.len().to_string(),
            Tone::Warning,
            Some("pending approvals"),
        ),
        Section::Secrets => {
            let s = &state.secrets;
            if s.providers.iter().any(|pr| !pr.is_ready()) {
                badge("Setup", Tone::Warning, Some("vault needs attention"))
            } else if !s.bindings.is_empty() {
                badge(s.bindings.len().to_string(), Tone::Neutral, None)
            } else {
                None
            }
        }
        Section::Devices if state.devices.is_connected() => {
            if state.devices.is_remote_focus() {
                badge("Remote", Tone::Info, Some("remote focus active"))
            } else {
                badge("Linked", Tone::Success, Some("peer linked"))
            }
        }
        Section::Updates => sidebar_update::nav_badge(state).and_then(|(label, urgent)| {
            let tone = if urgent { Tone::Warning } else { Tone::Info };
            badge(label, tone, Some(label))
        }),
        _ => None,
    }
}

fn nav_item(
    section: Section,
    selected: bool,
    badge: Option<&NavBadge>,
    compact: bool,
    p: Paint,
) -> El {
    let fill = if selected {
        p.bg_panel()
    } else {
        rune::Color::TRANSPARENT
    };
    let border = if selected {
        p.border()
    } else {
        rune::Color::TRANSPARENT
    };
    let label_color = if selected { p.text() } else { p.muted() };
    let font = if selected {
        p.k.ty.ui_medium
    } else {
        p.k.ty.ui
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
        .shortcut_hint(shortcut.clone())
        .help(shortcut)
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 1.0, p.focus_ring())
        .w_full()
        .min_h(if compact { 26.0 } else { METRICS.nav_row_h })
        .px(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(fill)
        .hover_fill(p.bg_panel())
        .border(1.0, border)
        // Selection fill, border and ink ease on a short spring (instant under Reduce Motion).
        .motion(NAV_SPRING)
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            s.set_section(section, tx);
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

    if let Some(b) = badge {
        if let Some(desc) = b.status {
            item = item.description(format!("Status: {desc}"));
        }
        item = item.child(nav_pill(b, p));
    }

    item
}

/// Everything the primary nav draws: its region rebuilds only when this changes.
#[derive(Debug, PartialEq, Eq, Hash)]
struct NavModel {
    compact: bool,
    dark: bool,
    section: Section,
    badges: Vec<Option<NavBadge>>,
}

fn nav_model(state: &AppState, compact: bool, p: Paint) -> NavModel {
    NavModel {
        compact,
        dark: p.dark,
        section: state.section,
        badges: Section::PRIMARY
            .iter()
            .map(|&s| nav_badge(state, s))
            .collect(),
    }
}

fn primary_nav(model: &NavModel, p: Paint) -> El {
    let mut nav = col()
        .role("navigation")
        .label("Primary navigation")
        .scroll(rune::ScrollSpec::default())
        .w_full()
        .gap(if model.compact { 1.0 } else { METRICS.gap_xs })
        .grow(1.0)
        .min_h(0.0);
    let mut current: Option<NavGroup> = None;
    for (&section, b) in Section::PRIMARY.iter().zip(&model.badges) {
        let group = section.group();
        if group != current
            && let Some(g) = group
        {
            nav = nav.child(section_group_label(g, model.compact, p));
        }
        current = group;
        nav = nav.child(nav_item(
            section,
            model.section == section,
            b.as_ref(),
            model.compact,
            p,
        ));
    }
    nav
}

fn header(state: &AppState, p: Paint) -> El {
    let top_inset = if state.capabilities.os == HostOs::MacOs {
        METRICS.sidebar_top_mac
    } else {
        METRICS.gap_sm
    };
    col()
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
        )
}

pub(crate) const SIDEBAR_HEADER_REGION: &str = "sidebar-header";
const NAV_SPRING: Spring = Spring::smooth(0.18, 0.0);
pub(crate) const SIDEBAR_NAV_REGION: &str = "sidebar-nav";
pub(crate) const SIDEBAR_FOOTER_REGION: &str = "sidebar-footer";

#[derive(Debug, PartialEq, Eq, Hash)]
struct FooterModel {
    dark: bool,
    compact: bool,
    settings_selected: bool,
    daemon_status: DaemonStatus,
    auto_approve: AutoApproveMode,
    mode_kind: u8,
    update_cta: Option<sidebar_update::UpdateCta>,
}

fn footer_view(model: &FooterModel, p: Paint) -> El {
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
                .help(model.daemon_status.label())
                .child(daemon_dot(model.daemon_status, p))
                .child(
                    text(model.daemon_status.short_label())
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .grow(1.0),
                ),
        );

    if model.auto_approve != AutoApproveMode::Off {
        let colors = match model.auto_approve {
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
                    model.auto_approve.badge_label()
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
                .help("Open approval settings")
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.set_section(Section::Settings, tx);
                    s.settings_pane = SettingsPane::Approvals;
                })
                .child(
                    text(format!(
                        "Auto-approve: {}",
                        model.auto_approve.badge_label()
                    ))
                    .font(p.k.ty.small_medium)
                    .color(colors.fg)
                    .grow(1.0)
                    .min_w(0.0),
                ),
        );
    }

    let mode_caption = match model.mode_kind {
        0 => "Sample data (preview)",
        1 => "Saved data, read-only",
        _ => "Showing live data",
    };
    footer = footer.child(text(mode_caption).font(p.k.ty.small).color(p.muted()));

    let mut footer_stack = col().w_full().gap(METRICS.gap_xs);
    if let Some(ref cta) = model.update_cta {
        footer_stack = footer_stack.child(sidebar_update::control_from_cta(cta, p));
    }
    footer_stack.child(footer).child(nav_item(
        Section::Settings,
        model.settings_selected,
        None,
        model.compact,
        p,
    ))
}

pub(crate) fn view(state: &AppState, compact: bool, p: Paint) -> El {
    // Memoised: the brand header, primary nav and footer rebuild only when their fingerprinted
    // inputs change, not on log, toast or detail-tab updates.
    let header_inputs = (p.dark, state.capabilities.os, state.context_name.as_str());
    let header = rune::region_with(SIDEBAR_HEADER_REGION, header_inputs, || header(state, p));
    let model = nav_model(state, compact, p);
    let nav = rune::region_with(SIDEBAR_NAV_REGION, &model, || primary_nav(&model, p));
    let footer_model = FooterModel {
        dark: p.dark,
        compact,
        settings_selected: state.section == Section::Settings,
        daemon_status: state.daemon_status,
        auto_approve: state.auto_approve,
        mode_kind: if state.backend.is_none() {
            0
        } else if !state.is_live() {
            1
        } else {
            2
        },
        update_cta: sidebar_update::cta(state),
    };
    let footer_stack = rune::region_with(SIDEBAR_FOOTER_REGION, &footer_model, || {
        footer_view(&footer_model, p)
    });

    col()
        .key("sidebar")
        .w(METRICS.sidebar_w + METRICS.gap_sm * 2.0)
        .h_full()
        // Translucent tint over native sidebar vibrancy/blur (macOS, Wayland, Windows 11);
        // `App::transparent(true)` enables the backing window and `shell` stays transparent
        // behind this column while `content-shell` remains opaque.
        .fill(p.bg_sidebar_material())
        .system_material(SystemMaterial::Sidebar)
        .px(METRICS.gap_sm)
        .py(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .child(header)
        .child(nav)
        .child(footer_stack)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_nav_badge_warns_when_connected_profile_needs_attention() {
        let mut state = AppState::scene_vpn();
        if let Some(prof) = state.vpn_profiles.first_mut() {
            prof.state = "connected".into();
            prof.routing_mode = "split_gateway".into();
            prof.domains = vec!["corp.example".into()];
            prof.local_routing_state = Some("ready".into());
        }
        assert_eq!(
            vpn_status_badge(&state),
            badge("On", Tone::Success, Some("connected"))
        );

        state.vpn_profiles[0].local_routing_state = Some("degraded".into());
        assert_eq!(
            vpn_status_badge(&state),
            badge("Issue", Tone::Warning, Some("needs attention"))
        );

        state.vpn_profiles[0].local_routing_state = Some("inactive".into());
        assert_eq!(
            vpn_status_badge(&state),
            badge("Issue", Tone::Warning, Some("needs attention"))
        );

        state.vpn_profiles[0].local_routing_state = Some("captive_portal".into());
        assert_eq!(
            vpn_status_badge(&state),
            badge("Issue", Tone::Warning, Some("needs attention"))
        );

        state.vpn_profiles[0].local_routing_state = Some("recovering".into());
        assert_eq!(
            vpn_status_badge(&state),
            badge(
                "Reconnecting…",
                Tone::Neutral,
                Some("reconnecting after network change")
            )
        );
    }
}

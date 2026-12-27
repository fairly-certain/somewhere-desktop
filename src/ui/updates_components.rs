//! Installed component inventory card rendered inside the Updates and Fleet sections.
//!
//! `dev_override` is strictly rendered as a calm neutral badge (never amber/red).

use rune::{El, col, row, text};

use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, neutral_badge, status_pill};
use crate::updates_inventory::{ComponentState, InstalledComponentRow};

#[must_use]
pub(crate) fn components_card(
    components: &[InstalledComponentRow],
    warnings: usize,
    p: Paint,
) -> El {
    render_components_card(
        "Installed components",
        "updates-components",
        "updates",
        "updates-components-warning-badge",
        components,
        warnings,
        p,
    )
}

#[must_use]
pub(crate) fn fleet_components_card(
    components: &[InstalledComponentRow],
    warnings: usize,
    p: Paint,
) -> El {
    render_components_card(
        "Component inventory",
        "fleet-components",
        "fleet",
        "fleet-components-warning-badge",
        components,
        warnings,
        p,
    )
}

fn render_components_card(
    heading: &str,
    card_key: &str,
    row_key_prefix: &str,
    warning_badge_key: &str,
    components: &[InstalledComponentRow],
    warnings: usize,
    p: Paint,
) -> El {
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_md)
        .child(
            text(heading)
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2)
                .grow(1.0),
        );
    if warnings > 0 {
        let label = if warnings == 1 {
            "1 needs attention".to_owned()
        } else {
            format!("{warnings} need attention")
        };
        header = header.child(status_pill(&label, p.warning_colors(), p).key(warning_badge_key));
    }
    let multi_host = components.iter().any(|item| item.host.is_some());
    let mut c = card(p).key(card_key).child(header);
    let mut current_host: Option<Option<&str>> = None;
    for item in components {
        if multi_host && current_host != Some(item.host.as_deref()) {
            let label = item.host.as_deref().unwrap_or("This host");
            c = c.child(
                text(label)
                    .font(p.k.ty.small_medium)
                    .color(p.muted())
                    .w_full(),
            );
            current_host = Some(item.host.as_deref());
        }
        c = c.child(component_row(item, row_key_prefix, p));
    }
    c
}

fn component_badge(item: &InstalledComponentRow, p: Paint) -> El {
    let label = item.state.badge_label();
    match &item.state {
        ComponentState::Ok if item.dev_override => neutral_badge("Dev override", p),
        ComponentState::Ok => status_pill(label, p.success_colors(), p),
        ComponentState::DevOverride => neutral_badge(label, p),
        ComponentState::RestartPending => status_pill(label, p.warning_colors(), p),
        ComponentState::PathShadow => status_pill(label, p.warning_colors(), p),
        ComponentState::Other(_) => neutral_badge(label, p),
    }
}

fn component_meta(item: &InstalledComponentRow) -> String {
    let mut parts = Vec::new();
    if !item.version.is_empty() {
        parts.push(item.version.clone());
    }
    if !item.commit.is_empty() {
        parts.push(item.commit.clone());
    }
    if !item.channel.is_empty() {
        parts.push(item.channel.clone());
    }
    if let Some(unit) = &item.service_unit {
        parts.push(unit.clone());
    }
    parts.join(" · ")
}

fn component_detail(item: &InstalledComponentRow) -> Option<String> {
    match &item.state {
        ComponentState::PathShadow => match (&item.detail, &item.shadow_path) {
            (Some(detail), _) => Some(detail.clone()),
            (None, Some(shadow)) => Some(format!("Shadowed by {shadow}")),
            (None, None) => Some("Another executable earlier on PATH shadows this binary.".into()),
        },
        ComponentState::RestartPending => item
            .detail
            .clone()
            .or_else(|| Some("Running binary differs from the installed version.".into())),
        _ => item.detail.clone(),
    }
}

fn component_row(item: &InstalledComponentRow, key_prefix: &str, p: Paint) -> El {
    let meta = component_meta(item);
    let mut info = col().grow(1.0).min_w(0.0).gap(METRICS.gap_xs).child(
        text(item.component.clone())
            .font(p.k.ty.ui_medium)
            .color(p.text()),
    );
    if !meta.is_empty() {
        info = info.child(
            text(meta)
                .font(p.k.ty.mono)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    if let Some(detail) = component_detail(item) {
        let color = if item.state.is_warning() {
            p.warning_colors().fg
        } else {
            p.muted()
        };
        info = info.child(text(detail).font(p.k.ty.small).color(color).wrap().w_full());
    }
    let row_key = match &item.host {
        Some(host) => format!("{key_prefix}-component-{host}-{}", item.component),
        None => format!("{key_prefix}-component-{}", item.component),
    };
    row()
        .key(row_key)
        .w_full()
        .min_w(0.0)
        .min_h(METRICS.row_h)
        .items_center()
        .gap(METRICS.gap_md)
        .child(info)
        .child(component_badge(item, p))
}

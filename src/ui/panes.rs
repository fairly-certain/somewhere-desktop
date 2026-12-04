//! Content panel chrome, page header, centered modal dialogs, and floating notification overlay.

use rune::{El, col, text};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{
    mount_confirm_dialog, notice_banner, offline_banner, overlay_toast_region, scroll_pane,
};
use crate::ui::{machines, operations, overview, settings, vpn};

pub(crate) fn view(state: &AppState, p: Paint, layer: &mut Vec<El>) -> El {
    let header = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_xs)
        .child(
            text(state.section.label())
                .font(p.page_title())
                .color(p.text())
                .level(1),
        )
        .child(
            text(state.section.subtitle())
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );

    // Mount transient notices and offline alerts in the top-right header corner (zero layout shift,
    // never covers bottom-right form buttons, and always renders beneath modal dialogs).
    let mut overlays = Vec::new();
    if !state.is_live() {
        overlays.push(offline_banner(state.cached_age_ms(), p));
    }
    if let Some(err) = &state.last_error {
        overlays.push(notice_banner(err, true, p));
    } else if state.confirm_action.is_none()
        && let Some(toast) = &state.toast
    {
        overlays.push(notice_banner(toast, false, p));
    }
    if !overlays.is_empty() {
        layer.push(overlay_toast_region(overlays));
    }

    // Mount destructive confirmations last so modal dialogs always sit above every overlay.
    mount_confirm_dialog(state.confirm_action.as_ref(), p, layer);

    // Machines manages its own independent master & detail scroll panes; other sections use a single scrollable body.
    let body = if state.section == Section::Machines {
        machines::view(state, p)
    } else {
        let pane = match state.section {
            Section::Overview => overview::view(state, p),
            Section::Vpn => vpn::view(state, p),
            Section::Operations => operations::view(state, p),
            Section::Settings => settings::view(state, p),
            Section::Machines => unreachable!(),
        };
        scroll_pane("content-scroll-area", "content-scroll", pane, p)
    };

    col()
        .key("content-panel")
        .role("main")
        .label(state.section.label())
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(METRICS.pad_outer)
        .gap(METRICS.gap_md)
        .radius(p.k.radius.lg)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(header)
        .child(body)
}

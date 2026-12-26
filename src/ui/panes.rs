//! Content panel chrome, page header, global inline approvals tray, centered modal dialogs,
//! and top-right floating notification overlay.

use rune::{Cx, El, col, row, text};

use crate::model::DaemonStatus;
use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::notice::{is_daemon_unreachable_error, notice_banner, overlay_toast_region};
use crate::ui::shared::{mount_confirm_dialog, offline_banner, scroll_pane};
use crate::ui::{
    decisions, devices, devices_custody, machines, operations, overview, routing, secrets_modals,
    settings, settings_secrets, sharing, updates, vpn, vpn_discover, workspace_scope,
};

pub(super) const CONTENT_SCROLL_KEY: &str = "content-scroll";
pub(crate) const PAGE_TITLE_REGION: &str = "page-title";

pub(crate) fn view(state: &AppState, cx: &Cx<AppState>, p: Paint, layer: &mut Vec<El>) -> El {
    let section = state.section;
    let title_block = rune::region_with(PAGE_TITLE_REGION, (p.dark, section), || {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                text(section.label())
                    .font(p.page_title())
                    .color(p.text())
                    .role("heading")
                    .level(1),
            )
            .child(
                text(section.subtitle())
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
    });

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_md)
        .child(title_block);
    if let Some(scope) = workspace_scope::workspace_scope(state, p, layer) {
        header = header.child(scope);
    }

    // Mount transient notices and errors in the bottom-right corner (clear of page headers,
    // subtitles, offline banners, and tab bars, and always beneath modal dialogs).
    let any_modal_open = state.confirm_action.is_some()
        || state.vpn_profile_form.open
        || state.vpn_discover.open
        || state.secrets.discovery.open
        || state.secrets.provider_form.open
        || state.secrets.binding_form.open
        || state.devices.custody.pairing.open;
    let mut overlays = Vec::new();
    if let Some(err) = &state.last_error {
        let redundant_offline = !state.is_live() && is_daemon_unreachable_error(err);
        if !redundant_offline {
            overlays.push(notice_banner(state, err, true, p));
        }
    } else if !any_modal_open && let Some(toast) = &state.toast {
        overlays.push(notice_banner(state, toast, false, p));
    }
    if !overlays.is_empty() {
        layer.push(overlay_toast_region(overlays));
    }

    // Mount feature modals (VPN profile/discover, Secrets vault/bind/browse) above overlays,
    // and destructive confirmation dialogs on top of everything.
    vpn_discover::mount_vpn_modals(state, p, layer);
    secrets_modals::mount_secret_modals(state, p, layer);
    devices_custody::mount_pairing_modal(state, p, layer);
    mount_confirm_dialog(state, p, layer);

    // Machines manages its own independent master & detail scroll panes; other sections use a single scrollable body.
    let body = if state.section == Section::Machines {
        machines::view(state, p)
    } else {
        let pane = match state.section {
            Section::Overview => overview::view(state, p),
            Section::Sharing => sharing::view(state, p),
            Section::Vpn => vpn::view(state, p),
            Section::Routing => routing::view(state, p),
            Section::Operations => operations::view(state, p),
            Section::Secrets => settings_secrets::view(state, p),
            Section::Devices => devices::view(state, cx, p),
            Section::Updates => updates::view(state, p),
            Section::Settings => settings::view(state, p),
            Section::Machines => unreachable!(),
        };
        scroll_pane("content-scroll-area", CONTENT_SCROLL_KEY, pane, p)
    };

    let focus_view = state.is_screen_focus_view_active();
    let mut panel = col()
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
        .border(1.0, p.border());
    if !focus_view {
        panel = panel.child(header);
    }

    // Offline is a persistent state — render it cleanly in-flow rather than floating over content.
    // Suppress during initial cold-start while the first connection attempt is still in flight so
    // "Daemon unreachable" never flashes above "Loading machines from daemon…".
    let initial_connecting =
        state.initial_load_pending && matches!(state.daemon_status, DaemonStatus::Reconnecting);
    if !state.is_live() && !initial_connecting {
        panel = panel.child(offline_banner(state.cached_age_ms(), p));
    }

    // Global inline approval tray ensures writes-ask prompts are always visible and answerable
    // right from Secrets, VPN, Routing, or Settings without hunting for Operations.
    if let Some(tray) = decisions::global_approval_tray(state, p) {
        panel = panel.child(tray);
    }

    panel.child(body)
}

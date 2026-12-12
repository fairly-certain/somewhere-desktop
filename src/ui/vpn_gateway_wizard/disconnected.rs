use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};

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

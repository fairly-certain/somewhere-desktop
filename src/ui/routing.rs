//! Dedicated Routing & DNS view: Tailscale Split-Tunnel Gateway, hostname routing rules,
//! host routing setup, and VPN DNS readiness checks.

use rune::{El, col};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::readiness_card;
use crate::ui::{vpn, vpn_gateway};

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);

    if let Some(banner) = vpn_gateway::drift_banner(state, p) {
        root = root.child(banner);
    }

    root = root
        .child(vpn_gateway::split_gateway_card(state, p))
        .child(vpn::rules_card(state, p))
        .child(vpn::setup_gateway_card(state, p))
        .child(readiness_card(
            "DNS & routing health",
            &state.vpn_readiness,
            "Re-check routing",
            "vpn-readiness-check",
            |s: &mut AppState| {
                s.submit_intent(
                    sw_names::READINESS_CHECK_VPN_V1,
                    serde_json::json!({ "subject": "vpn" }).to_string(),
                    "Check VPN readiness",
                    None,
                    None,
                );
                s.refresh_readiness("vpn", None);
            },
            live,
            p,
        ));

    root
}

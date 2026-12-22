//! Sharing in one switch: whether this person's other devices can use this computer's VPNs, where
//! that stands, and one button when something needs fixing.

use rune::{El, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Loader};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, labelled_switch};
use crate::vpn_status::{SharingFix, Tone, sharing_status};

fn fix_button(fix: SharingFix, live: bool, p: Paint) -> El {
    let label = match fix {
        SharingFix::Repair => "Fix it",
        SharingFix::StopSending => "Stop sending them here",
        SharingFix::SignIn(_) => "Sign in to Tailscale \u{2197}",
        SharingFix::SetUpTailscale => "Give permission",
    };
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .disabled(!live)
        .on_press(move |s: &mut AppState, tx: &mut Tx| match &fix {
            SharingFix::Repair => s.submit_vpn_gateway_reconcile(false),
            SharingFix::StopSending => s.submit_vpn_gateway_reconcile(true),
            SharingFix::SignIn(url) => {
                crate::ingress::open_validated_url(s, tx, url);
            }
            SharingFix::SetUpTailscale => {
                s.vpn_gateway.setup.wizard_open = true;
                s.set_section(Section::Routing, tx);
            }
        })
        .build(p.k)
        .key("vpn-sharing-fix")
}

#[must_use]
pub(crate) fn sharing_card(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let status = sharing_status(state);
    let color = match status.tone {
        Tone::Attention => p.warning_colors().fg,
        Tone::Failed => p.danger_colors().fg,
        Tone::Off | Tone::Working | Tone::Good => p.muted(),
    };
    let mut line = row()
        .key("vpn-sharing-status")
        .role("status")
        .live_region(LiveRegion::Polite)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_sm);
    if status.tone == Tone::Working {
        line = line.child(
            Loader::new()
                .size(12.0)
                .color(p.info_colors().fg)
                .build(p.k),
        );
    }
    line = line.child(
        text(&status.detail)
            .font(p.k.ty.small)
            .color(color)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );
    if let Some(fix) = status.fix {
        line = line.child(fix_button(fix, live, p));
    }
    card(p)
        .key("vpn-sharing-card")
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        text("Share with my other devices")
                            .font(p.card_title())
                            .color(p.text())
                            .role("heading")
                            .level(2),
                    ),
                )
                .child(labelled_switch(
                    "vpn-sharing-switch",
                    "Share",
                    status.on,
                    !live || status.busy,
                    AppState::toggle_vpn_sharing,
                    p,
                )),
        )
        .child(line)
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn runtime(change: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
        let mut state = AppState {
            section: Section::Vpn,
            ..AppState::scene_vpn()
        };
        state.vpn_gateway.findings.clear();
        state.vpn_gateway.stale_domains.clear();
        state.vpn_gateway.placement = "off".into();
        change(&mut state);
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn pressing_the_switch_moves_it_at_once_and_holds_it_until_it_settles() {
        let mut rt = runtime(|_| {});
        rt.update(|s, _| s.toggle_vpn_sharing());
        rt.frame(0.0);
        assert!(rt.a11y_json().contains("Turning on"));
        let sent = rt.state.operations.len();
        rt.update(|s, _| s.toggle_vpn_sharing());
        assert_eq!(
            rt.state.operations.len(),
            sent,
            "a second press sends nothing"
        );

        rt.update(|s, _| {
            crate::backend::settle_vpn_operation(
                s,
                crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE,
                "failed",
                Some("no"),
            );
        });
        rt.frame(0.0);
        assert!(
            rt.a11y_json()
                .contains("Only this computer can use its VPNs.")
        );
    }

    #[test]
    fn a_problem_has_one_plain_fix_and_no_internal_codes() {
        let rt = runtime(|s| {
            s.vpn_gateway.placement = "local-macos".into();
            s.vpn_gateway.loaded = true;
            s.vpn_gateway.bridge_running = true;
            s.vpn_gateway.findings = vec![crate::vpn_gateway::SplitDnsFindingItem {
                reason: "SW_VPN_ROUTE_UNAPPROVED".into(),
                domain: None,
                target: None,
                message: "advertised but not approved".into(),
            }];
        });
        assert!(rt.find("vpn-sharing-fix").is_some());
        let json = rt.a11y_json();
        assert!(json.contains("Tailscale hasn't approved"));
        assert!(!json.contains("SW_VPN_"), "{json}");
    }
}

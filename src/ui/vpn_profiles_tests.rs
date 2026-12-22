use rune::{Env, Runtime};

use crate::state::{AppState, Section};
use crate::theme::METRICS;
use crate::vpn_profiles::{VpnLogLine, VpnProfileItem};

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

fn screen(change: impl FnOnce(&mut VpnProfileItem)) -> String {
    runtime(|s| change(&mut s.vpn_profiles[0])).a11y_json()
}

#[test]
fn a_connection_in_progress_shows_its_steps_and_can_be_cancelled() {
    let json = screen(|prof| {
        prof.state = "connecting".into();
        prof.phase = Some("authenticating".into());
    });
    for shown in [
        "\"Connecting\u{2026}\"",
        "Signing in\u{2026}",
        "Reach the server, done",
        "Sign in, in progress",
        "Set up this computer, not started",
        "Cancel work",
    ] {
        assert!(json.contains(shown), "missing {shown}: {json}");
    }
    assert!(!json.contains("Connect: work"));
}

#[test]
fn a_failure_shows_its_cause_its_remedy_and_the_log() {
    let json = screen(|prof| {
        prof.state = "failed".into();
        prof.problem = Some("The VPN server rejected the sign-in.".into());
        prof.next_action = Some("Check the saved password.".into());
    });
    for shown in [
        "Couldn't connect",
        "The VPN server rejected the sign-in.",
        "Check the saved password.",
        "Try again: work",
        "Show the connection log of work",
    ] {
        assert!(json.contains(shown), "missing {shown}: {json}");
    }
}

#[test]
fn connected_is_only_claimed_when_work_sites_go_through() {
    let good = screen(|prof| {
        prof.state = "connected".into();
        prof.local_routing_state = Some("ready".into());
    });
    assert!(good.contains("\"Connected\"") && good.contains("corp.example go through this VPN."));

    for (state, problem) in [
        ("degraded", Some("Local DNS listener failed")),
        ("captive_portal", None),
        ("inactive", None),
    ] {
        let json = screen(|prof| {
            prof.state = "connected".into();
            prof.local_routing_state = Some(state.into());
            prof.local_routing_problem = problem.map(str::to_owned);
        });
        assert!(
            json.contains("Connected, but not working yet"),
            "{state}: {json}"
        );
        assert!(!json.contains("\"Connected\""), "{state}");
        assert!(problem.is_none_or(|why| json.contains(why)), "{state}");
    }
    let no_sites = screen(|prof| {
        prof.state = "connected".into();
        prof.domains.clear();
        prof.routes.clear();
    });
    assert!(no_sites.contains("no work domains are configured"));
}

#[test]
fn the_everyday_view_is_quiet_until_details_are_opened() {
    let mut rt = runtime(|_| {});
    for hidden in [
        "vpn-profile-edit-0",
        "vpn-profile-delete-0",
        "vpn-profile-log-0",
    ] {
        assert!(rt.find(hidden).is_none(), "{hidden}");
    }
    rt.update(|s, _| {
        s.vpn_ui.details_open.insert("work".into());
    });
    rt.frame(0.0);
    for shown in [
        "vpn-profile-edit-0",
        "vpn-profile-delete-0",
        "vpn-profile-log-0",
    ] {
        assert!(rt.find(shown).is_some(), "{shown}");
    }
    assert!(rt.a11y_json().contains("One-time code from work-vpn-otp"));
}

#[test]
fn a_dropped_config_opens_a_form_that_is_ready_to_save() {
    let mut rt = runtime(|s| s.vpn_profiles.clear());
    rt.update(|s, _| s.add_vpn_from_file(std::path::Path::new("/x/IE Tools.ovpn")));
    rt.frame(0.0);
    assert!(rt.state.vpn_profile_form.open);
    assert_eq!(rt.state.vpn_profile_form.id_input.text, "ie-tools");
    assert_eq!(
        rt.state.vpn_profile_form.config_file_input.text,
        "/x/IE Tools.ovpn"
    );

    let mut refused = runtime(|_| {});
    refused.update(|s, _| s.add_vpn_from_file(std::path::Path::new("/x/photo.png")));
    assert!(!refused.state.vpn_profile_form.open);
}

#[test]
fn the_log_opens_over_the_page_and_says_when_it_is_empty() {
    let mut rt = runtime(|s| s.vpn_ui.log = Some(("work".into(), Some(Vec::new()))));
    assert!(rt.a11y_json().contains("Nothing yet"), "{}", rt.a11y_json());
    rt.update(|s, _| {
        s.vpn_ui.log = Some((
            "work".into(),
            Some(vec![VpnLogLine {
                at: "2026-12-22T12:00:01.5Z".into(),
                level: "error".into(),
                text: "TLS Error: handshake failed".into(),
            }]),
        ));
    });
    rt.frame(0.0);
    assert!(rt.a11y_json().contains("TLS Error: handshake failed"));
}

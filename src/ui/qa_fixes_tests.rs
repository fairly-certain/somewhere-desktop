//! Regression tests for P1/P2 fixes from the 2026-12-19 desktop QA audit.

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use crate::state::{AppState, ConfirmAction, Section, SettingsPane};
use crate::theme::METRICS;
use crate::ui::view;

fn press_escape(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(0.0);
}

#[test]
fn info_toast_does_not_collapse_and_stays_bottom_right() {
    for (win_w, win_h) in [(900.0, 600.0), (1120.0, 720.0), (1440.0, 900.0)] {
        let mut rt = Runtime::new(
            AppState::scene_overview(),
            view,
            (win_w, win_h),
            Env::new(true, 2.0),
        );
        rt.update(|s, _tx| s.set_toast("Refresh completed for all connected hosts"));
        rt.frame(0.0);

        let ([cx, cy, cw, ch], _) = rt.presented("toast-banner").expect("toast-banner");
        let ([mx, my, mw, mh], _) = rt.presented("notice-message").expect("notice-message");
        let ([ax, ay, _aw, ah], _) = rt.presented("notice-accent").expect("notice-accent");
        assert!(
            mw > 120.0,
            "info toast text must not collapse ({win_w}x{win_h}): mw={mw}"
        );
        assert!(
            cw <= METRICS.notice_info_w + 1.5,
            "info toast exceeded max width: cw={cw}"
        );
        assert!(
            ay >= cy - 1.5 && ay + ah <= cy + ch + 1.5 && ax >= cx - 1.5,
            "accent bar escaped toast card: bar=({ax},{ay},{ah}) card=({cx},{cy},{cw},{ch})"
        );
        assert!(
            my >= cy - 1.5
                && my + mh <= cy + ch + 1.5
                && mx >= cx - 1.5
                && mx + mw <= cx + cw + 1.5,
            "toast message overflowed card: msg=({mx},{my},{mw},{mh}) card=({cx},{cy},{cw},{ch})"
        );
        assert!(
            cy > win_h / 2.0,
            "toast must anchor bottom-right clear of header/tabs ({win_w}x{win_h}): cy={cy}"
        );
    }
}

#[test]
fn offline_banner_suppresses_redundant_daemon_unreachable_toast_only() {
    let mut state = AppState::scene_offline();
    state.set_error("swd is not answering on /tmp/sw-api.sock: connection refused");
    let mut rt = Runtime::new(
        state,
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    assert!(rt.find("offline-banner").is_some());
    assert!(
        rt.find("error-banner").is_none(),
        "redundant daemon-unreachable error toast must be suppressed while offline banner shows"
    );

    rt.update(|s, _tx| s.set_error("Enter a valid port number (1–65535)."));
    rt.frame(0.0);
    assert!(
        rt.find("error-banner").is_some(),
        "non-offline validation errors must still show"
    );
}

#[test]
fn escape_closes_open_modals_even_when_input_has_focus_and_clears_error_detail() {
    let mut rt = Runtime::new(
        AppState::scene_devices(),
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.update(|s, _tx| {
        s.devices.custody.open_pairing(Some("mac".into()));
        s.set_error_detailed("Validation failed", "raw error detail");
    });
    rt.frame(0.0);
    assert!(rt.find("devices-pairing-dialog-dialog").is_some());
    press_escape(&mut rt);
    assert!(!rt.state.devices.custody.pairing.open);
    assert_eq!(rt.state.last_error, None);
    assert_eq!(rt.state.last_error_detail, None);

    // Also test Escape with a modal TextInput explicitly focused.
    rt.update(|s, tx| {
        s.set_section(Section::Secrets, tx);
        s.open_secret_provider_form();
        tx.focus("secrets-provider-form-id", true);
    });
    rt.frame(0.0);
    assert!(rt.find("secrets-provider-dialog-dialog").is_some());
    press_escape(&mut rt);
    assert!(!rt.state.secrets.provider_form.open);

    // Confirm dialog closes via Escape.
    rt.update(|s, _tx| s.confirm_action = Some(ConfirmAction::EnableAllAutoApprove));
    rt.frame(0.0);
    assert!(rt.find("confirm-dialog-dialog").is_some());
    press_escape(&mut rt);
    assert!(rt.state.confirm_action.is_none());

    // Standalone error banner clears BOTH last_error and last_error_detail on Escape.
    rt.update(|s, tx| {
        s.set_error_detailed("Oops", "raw payload");
        tx.focus("nav-secrets", true);
    });
    rt.frame(0.0);
    press_escape(&mut rt);
    assert_eq!(rt.state.last_error, None);
    assert_eq!(rt.state.last_error_detail, None);

    // Navigation clears stale error + detail.
    rt.update(|s, tx| {
        s.set_error_detailed("Stale error", "raw");
        s.set_section(Section::Updates, tx);
    });
    assert_eq!(rt.state.last_error, None);
    assert_eq!(rt.state.last_error_detail, None);
}

#[test]
fn modals_have_horizontal_and_bottom_padding() {
    let mut rt = Runtime::new(
        AppState::scene_devices(),
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.update(|s, _tx| s.devices.custody.open_pairing(Some("mac".into())));
    rt.frame(0.0);
    let ([dx, dy, dw, dh], _) = rt
        .presented("devices-pairing-dialog-dialog")
        .expect("pairing dialog");
    let ([bx, by, bw, bh], _) = rt
        .presented("devices-pairing-close")
        .expect("pairing close");
    assert!(bx - dx >= 12.0, "left inset too small: {}", bx - dx);
    assert!(
        (dx + dw) - (bx + bw) >= 12.0,
        "right inset too small: {}",
        (dx + dw) - (bx + bw)
    );
    assert!(
        (dy + dh) - (by + bh) >= 12.0,
        "bottom inset too small: {}",
        (dy + dh) - (by + bh)
    );
}

#[test]
fn fresh_host_create_drawer_renders_only_one_bootstrap_card() {
    let mut state = AppState::scene_machines();
    state.machines.clear();
    state.selected_machine = None;
    state.providers.clear();
    state.initial_load_pending = false;
    state.show_create_machine = true;
    let mut rt = Runtime::new(
        state,
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    assert!(rt.find("create-drawer-bootstrap-card").is_some());
    assert!(
        rt.find("machines-bootstrap-card").is_none(),
        "second bootstrap card must not render in detail pane when drawer is open"
    );
}

#[test]
fn machines_controls_shows_single_approval_prompt_with_unified_labels() {
    let rt = Runtime::new(
        AppState::scene_machines_controls(),
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    let mut rt = rt;
    rt.frame(0.0);
    assert!(
        rt.find("global-approval-tray").is_none(),
        "top tray must not duplicate the inline machine approval card"
    );
    let a11y = rt.a11y_json();
    assert!(a11y.contains("Allow once"), "{a11y}");
    assert!(!a11y.contains("Approve once"), "{a11y}");
}

#[test]
fn check_daemon_readiness_passes_required_subject() {
    let parsed: serde_json::Value =
        serde_json::from_str(crate::ui::settings::DAEMON_READINESS_ARGS).expect("valid json");
    assert_eq!(parsed, serde_json::json!({ "subject": "daemon" }));

    let mut state = AppState::scene_linux_settings();
    state.settings_pane = SettingsPane::Diagnostics;
    let mut rt = Runtime::new(
        state,
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    let (x, y) = rt
        .find("daemon-readiness-check")
        .expect("daemon-readiness-check");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    let op = rt.state.operations.first().expect("readiness op");
    assert_eq!(op.capability, sw_names::READINESS_CHECK_DAEMON_V1);
}

#[test]
fn compact_sidebar_keeps_group_heading_spacing() {
    let mut rt = Runtime::new(
        AppState::scene_overview(),
        view,
        (900.0, 600.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    let ([_, home_y, _, home_h], _) = rt.presented("nav-overview").expect("nav-overview");
    let ([_, net_y, _, _], _) = rt
        .presented("nav-group-label-network")
        .expect("nav-group-label-network");
    let ([_, dev_y, _, dev_h], _) = rt.presented("nav-devices").expect("nav-devices");
    assert!(
        net_y >= home_y + home_h,
        "network group heading should sit below overview"
    );
    assert!(
        net_y - (dev_y + dev_h) >= 8.0,
        "compact sidebar group heading glued to row above: gap={}",
        net_y - (dev_y + dev_h)
    );
}

#[test]
fn initial_cold_start_hides_offline_banner_until_probe_fails() {
    use crate::model::DaemonStatus;

    let state = AppState {
        daemon_status: DaemonStatus::Reconnecting,
        initial_load_pending: true,
        ..AppState::default()
    };
    let mut rt = Runtime::new(
        state,
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    assert!(
        rt.find("offline-banner").is_none(),
        "initial cold-start connect must not flash Daemon unreachable above Loading machines"
    );

    // Once the first probe fails (Offline), offline-banner must appear immediately.
    rt.update(|s, _tx| {
        s.daemon_status = DaemonStatus::Offline;
        s.initial_load_pending = false;
    });
    rt.frame(0.0);
    assert!(
        rt.find("offline-banner").is_some(),
        "offline banner must appear once daemon probe reports Offline"
    );
}

#[test]
fn tailscale_wizard_is_gated_when_off_and_offline() {
    use crate::model::DaemonStatus;

    let mut state = AppState::scene_vpn();
    state.daemon_status = DaemonStatus::Offline;
    state.section = Section::Routing;
    state.vpn_gateway.placement = "off".into();
    state.secrets.bindings.clear();
    let mut rt = Runtime::new(
        state,
        view,
        (METRICS.window_w, METRICS.window_h),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    assert!(
        rt.find("vpn-gateway-oauth-wizard").is_none(),
        "interactive Tailscale wizard must not render when placement is Off while offline"
    );
    assert!(
        rt.find("vpn-gateway-oauth-wizard-offline").is_some(),
        "offline gating notice should explain why setup is paused"
    );
}

#[test]
fn internal_labels_and_copy_polish_are_clean() {
    // Lockdown accessible label omits raw HTTP endpoint path.
    let rt_dev = {
        let mut rt = Runtime::new(
            AppState::scene_devices(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    };
    let dev_a11y = rt_dev.a11y_json();
    assert!(
        !dev_a11y.contains("/v1/devices/seat/lockdown"),
        "lockdown accessible label must not expose internal endpoint path"
    );

    // .env empty-path validation matches placeholder (secrets.env).
    let mut state = AppState::scene_vpn();
    let env_idx = crate::secrets::SECRET_PROVIDER_KINDS
        .iter()
        .position(|(slug, _)| *slug == "env-file")
        .expect("env-file kind");
    state.secrets.provider_form.open = true;
    state.secrets.provider_form.kind_idx = env_idx;
    state.secrets.provider_form.id_input.text = "local-env".into();
    state.secrets.provider_form.path_input.text.clear();
    state.submit_secret_provider_upsert();
    let err = state.last_error.as_deref().expect("empty env path error");
    assert!(err.contains("secrets.env"), "expected secrets.env: {err}");
    assert!(!err.contains("dev.env"), "unexpected dev.env: {err}");
}

#[test]
fn vpn_password_label_is_user_friendly() {
    let mut state = AppState::scene_vpn();
    state.vpn_profile_form.open = true;
    let mut rt = Runtime::new(state, view, (METRICS.window_w, 1280.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let a11y = rt.a11y_json();
    assert!(a11y.contains("Password (optional, saved securely)"));
    assert!(!a11y.contains("stored 0600, cleared on save"));
}

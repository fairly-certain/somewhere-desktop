//! Shared desktop UI modules (sidebar, panes, overview, machines, VPN, decisions, operations, settings).

mod decisions;
mod devices;
mod devices_custody;
mod devices_custody_federated;
mod devices_diagnostics;
mod devices_io_routing;
mod devices_pairing;
mod devices_permissions;
mod devices_screen;
mod devices_screen_drop;
mod devices_screen_drop_controls;
mod devices_screen_hud;
mod devices_screen_input;
mod devices_screen_input_gestures;
#[cfg(feature = "screen-benchmark")]
pub(crate) use devices_screen_input::dispatch_screen_start;
mod emulator_canvas;
mod icons;
mod machine_controls;
mod machine_emulators;
mod machine_ingress;
mod machine_logs;
mod machine_tabs;
mod machines;
mod network_setup;
mod notice;
mod onboarding;
mod operations;
mod overview;
mod overview_attention;
mod panes;
mod routing;
mod secrets_modals;
mod settings;
mod settings_config;
mod settings_secrets;
mod settings_secrets_forms;
mod settings_updates;
mod shared;
mod sharing;
mod sidebar;
mod sidebar_update;
mod updates;
mod updates_components;
mod updates_fleet;
mod vpn;
mod vpn_discover;
mod vpn_gateway;
mod vpn_gateway_wizard;
mod vpn_otp;
mod vpn_profile_form;
mod vpn_profiles;
mod vpn_sharing;
mod workspace_scope;

use plugged_in_media::now_monotonic_us;
use rune::{Anim, ColorScheme, Curve, Cx, Easing, El, Key, KeyEvent, Tx, col, row};

use crate::screen_viewer::capture::{is_ctrl_opt_chord, matches_release_chord};
use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};

fn is_ctrl_opt_letter(ev: &KeyEvent, tx: &Tx, letter: char) -> bool {
    if !is_ctrl_opt_chord(ev.mods) {
        return false;
    }
    if tx
        .key_base()
        .is_some_and(|c| c.eq_ignore_ascii_case(&letter))
    {
        return true;
    }
    match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&letter),
        Key::Text(s) => {
            s.len() == 1
                && s.chars()
                    .next()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&letter))
        }
        _ => false,
    }
}

/// Resolves whether the current frame should render in dark mode.
#[must_use]
fn is_dark(state: &AppState, cx: &Cx<AppState>) -> bool {
    match state.appearance {
        ColorScheme::Dark => true,
        ColorScheme::Light => false,
        ColorScheme::System => cx.system_dark(),
    }
}

/// Global keyboard shortcuts (Cmd on macOS, Ctrl elsewhere) and Escape dismissal.
pub(crate) fn handle_global_shortcut(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Universal release chord (`⌃⌥Esc` / `⌃⌥⇧Esc`) always runs first.
    if matches_release_chord(ev.mods, ev.key == Key::Escape)
        && (state.devices.screen_viewer.capture.is_captured()
            || state.is_screen_focus_view_active())
    {
        if !tx.key_repeat() {
            let _ = state.handle_universal_release_chord(tx, now_monotonic_us());
        }
        return true;
    }
    // Tier 2 (`⌃⌥K`) and Tier 3 (`⌃⌥M`) local capture toggles when interactive.
    if state.devices.screen_viewer.can_send_input() {
        if is_ctrl_opt_letter(ev, tx, 'k') {
            if !tx.key_repeat() {
                let _ = state
                    .devices
                    .screen_viewer
                    .toggle_keyboard_capture(tx, now_monotonic_us());
            }
            return true;
        }
        if is_ctrl_opt_letter(ev, tx, 'm') {
            if !tx.key_repeat() {
                let _ = state
                    .devices
                    .screen_viewer
                    .toggle_pointer_lock(tx, now_monotonic_us());
            }
            return true;
        }
    }
    // While captured (Tier 2 or Tier 3), suppress ALL local app shortcuts so every chord
    // (`Cmd+1..9`, `Cmd+,`, `Cmd+R`, `Cmd+K`, `Cmd+Shift+F`, plain `Escape`) reaches the host.
    if state.devices.screen_viewer.capture.is_captured() {
        return false;
    }
    if ev.is_command('1') {
        state.set_section(Section::Overview, tx);
        return true;
    }
    if ev.is_command('2') {
        state.set_section(Section::Machines, tx);
        return true;
    }
    if ev.is_command('3') {
        state.set_section(Section::Sharing, tx);
        return true;
    }
    if ev.is_command('4') {
        state.set_section(Section::Vpn, tx);
        return true;
    }
    if ev.is_command('5') {
        state.set_section(Section::Routing, tx);
        return true;
    }
    if ev.is_command('6') {
        state.set_section(Section::Operations, tx);
        return true;
    }
    if ev.is_command('7') {
        state.set_section(Section::Secrets, tx);
        return true;
    }
    if ev.is_command('8') {
        let _flushed = state.flush_screen_viewer_input();
        state.set_section(Section::Devices, tx);
        if let Some(worker) = &state.backend {
            worker.send(crate::backend::BackendCommand::RefreshDeviceSeats);
        }
        return true;
    }
    if ev.is_command('9') {
        state.set_section(Section::Updates, tx);
        return true;
    }
    if ev.is_command(',') {
        state.set_section(Section::Settings, tx);
        return true;
    }
    if ev.is_command('r') {
        let _flushed = state.flush_screen_viewer_input();
        state.refresh_all();
        return true;
    }
    if ev.is_command('k') {
        state.set_section(Section::Machines, tx);
        tx.focus("machines-search-input", true);
        return true;
    }
    if ev.is_command('f') && ev.mods.shift && !tx.key_repeat() && state.can_screen_focus_view() {
        let next = !state.is_screen_focus_view_active();
        state.set_screen_focus_view(next, tx);
        return true;
    }
    if ev.key == Key::Escape {
        if state.workspace_select_open {
            let _flushed = state.flush_screen_viewer_input();
            state.workspace_select_open = false;
            return true;
        }
        if state.confirm_action.is_some() {
            let _flushed = state.flush_screen_viewer_input();
            state.confirm_action = None;
            state.clear_error();
            return true;
        }
        if state.devices.custody.pairing.open {
            let _flushed = state.flush_screen_viewer_input();
            state.devices.custody.pairing.open = false;
            state.clear_error();
            return true;
        }
        if state.secrets.discovery.open {
            let _flushed = state.flush_screen_viewer_input();
            state.secrets.discovery.open = false;
            state.clear_error();
            return true;
        }
        if state.secrets.provider_form.open {
            let _flushed = state.flush_screen_viewer_input();
            state.secrets.provider_form.open = false;
            state.clear_error();
            return true;
        }
        if state.secrets.binding_form.open {
            let _flushed = state.flush_screen_viewer_input();
            state.secrets.binding_form.open = false;
            state.clear_error();
            return true;
        }
        if state.vpn_profile_form.open {
            let _flushed = state.flush_screen_viewer_input();
            state.close_vpn_profile_form();
            return true;
        }
        if state.vpn_discover.open {
            let _flushed = state.flush_screen_viewer_input();
            state.close_vpn_discover_panel();
            return true;
        }
        if state.show_create_machine {
            let _flushed = state.flush_screen_viewer_input();
            state.show_create_machine = false;
            state.clear_error();
            return true;
        }
        if state.last_error.is_some() || state.last_error_detail.is_some() {
            let _flushed = state.flush_screen_viewer_input();
            state.clear_error();
            return true;
        }
        if state.toast.is_some() {
            let _flushed = state.flush_screen_viewer_input();
            state.toast = None;
            return true;
        }
        let is_ctrl_opt_escape = ev.mods.ctrl && ev.mods.alt && !ev.mods.cmd && !ev.mods.logo;
        if state.is_screen_focus_view_active()
            && (is_ctrl_opt_escape || !state.devices.screen_viewer.can_send_input())
        {
            state.set_screen_focus_view(false, tx);
            return true;
        }
    }
    false
}

/// Top-level Rune view function for `somewhere-desktop`.
pub(crate) fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = Paint::new(is_dark(state, cx));
    if cx.is_full_screen()
        && let Some(canvas) = devices_screen::fullscreen_viewer(state, p)
    {
        let stage = row()
            .key("fullscreen-viewer")
            .w_full()
            .h_full()
            .fill(rune::Color::BLACK)
            .on_key_preview(handle_global_shortcut)
            .child(canvas);
        return rune_kit::root(stage, Vec::new()).on_window_focus(viewer_focus);
    }
    let mut layer = Vec::new();
    let hover_anim = Anim::new(Curve::tween(0.10, Easing::EASE));
    let focus_view = state.is_screen_focus_view_active();

    let mut content_shell = col()
        .key("content-shell")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .py(METRICS.gap_sm)
        .pr(METRICS.gap_sm)
        .child(panes::view(state, cx, p, &mut layer));
    if focus_view {
        content_shell = content_shell.pl(METRICS.gap_sm);
    } else {
        content_shell = content_shell.fill(p.bg_shell());
    }

    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .hover_motion_within(hover_anim, hover_anim);
    if focus_view {
        // Fill the root shell opaquely so no translucent surface remains when Focus View
        // switches the native window to opaque (`Tx::set_window_transparent(false)`).
        shell = shell.fill(p.bg_shell());
    } else {
        shell = shell.child(sidebar::view(state, cx.visible_viewport()[3] < 660.0, p));
    }
    let shell = shell.child(content_shell);

    // Attach global shortcut / Escape preview above both `shell` and modal `layer` so Escape
    // dismisses open dialogs even when an input inside the modal holds focus.
    rune_kit::root(shell, layer)
        .on_key_preview(handle_global_shortcut)
        .on_window_focus(viewer_focus)
}

fn viewer_focus(s: &mut AppState, focused: bool, tx: &mut Tx) {
    if !focused {
        s.handle_window_focus_lost(tx);
    } else {
        let _ = s.devices.screen_viewer.set_window_focused(true, tx);
        tx.live_only();
    }
}

/// Flatten Rune's `a11y_json()` output into readable text per node, rejoining soft-wrapped
/// inline runs emitted under `"u"` (with `"sb": 1` separating sibling runs).
#[cfg(test)]
pub(super) fn a11y_text(json: &str) -> String {
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return json.to_owned();
    };
    let mut out = String::new();
    for item in items {
        if let Some(t) = item.get("t").and_then(serde_json::Value::as_str)
            && !t.is_empty()
        {
            out.push_str(t);
            out.push('\n');
        }
        if let Some(runs) = item.get("u").and_then(serde_json::Value::as_array) {
            let mut joined = String::new();
            for run in runs {
                if run.get("sb").and_then(serde_json::Value::as_u64) == Some(1) {
                    joined.push(' ');
                }
                if let Some(rt) = run.get("t").and_then(serde_json::Value::as_str) {
                    joined.push_str(rt);
                }
            }
            if !joined.is_empty() {
                out.push_str(&joined);
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DecisionInteraction, DecisionItem, InteractionKindView};
    use crate::prefs::AutoApproveMode;
    use crate::state::{ConfirmAction, MachineDetailTab, Section};
    use rune::{Env, Mods, Runtime};

    #[test]
    fn native_fullscreen_preserves_focus_and_host_controls() {
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (1280., 780.),
            Env::new(true, 2.),
        );
        rt.set_full_screen(true);
        rt.frame(0.);
        assert!(rt.find("fullscreen-viewer").is_none());
        rt.state.devices.active_screen_session = None;
        rt.update(|s, tx| s.set_screen_focus_view(true, tx));
        rt.frame(0.);
        rt.frame(0.);
        assert!(rt.find("fullscreen-viewer").is_some());
        assert!(rt.find("devices-screen-focus-toggle").is_none());
        assert_eq!(rt.state.devices.screen_viewer.viewport_size, [1280., 780.]);
        rt.set_full_screen(false);
        rt.frame(0.);
        assert!(rt.find("devices-screen-focus-toggle").is_some());
        assert!(rt.state.is_screen_focus_view_active());
        rt.set_full_screen(true);
        rt.update(|s, _| s.devices.screen_viewer.error = Some("lost".into()));
        rt.frame(0.);
        assert!(rt.find("fullscreen-viewer").is_none());
    }

    #[test]
    fn mobile_fleet_exposes_trusted_viewer_and_forwards_the_selected_device() {
        let mut rt = Runtime::new(
            AppState::scene_machines_mobile(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let tree = rt.accessibility_tree();
        for label in [
            "Android · ready",
            "Android · booting",
            "Emulators",
            "Trusted-operator preview",
            "View Screen",
            "View-only",
            "Interactive control",
        ] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.label().is_some_and(|l| l.contains(label))),
                "missing AccessKit label {label}"
            );
        }
        assert!(
            rt.find("emulator-badge-dmn_01mac:boat/android-01")
                .is_some()
        );
        assert!(rt.find("machine-emulators").is_some());
        assert!(rt.state.interactive_emulator.is_none());
        click(&mut rt, "emulator-view-0");
        let op = rt.state.operations.first().expect("viewer forward");
        assert_eq!(op.capability, sw_names::MACHINE_FORWARD_V1);
        assert_eq!(op.machine.as_deref(), Some("dmn_01mac:boat/android-01"));
        assert_eq!(op.forward_port, Some(5555));
        click(&mut rt, "emulator-view-0");
        assert_eq!(rt.state.operations.len(), 1, "reuse the existing forward");
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected element key {key:?}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn switching_sections_and_selecting_machines_works() {
        let mut rt = Runtime::new(
            AppState::scene_overview(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Overview);

        click(&mut rt, "nav-machines");
        assert_eq!(rt.state.section, Section::Machines);

        click(&mut rt, "machine-row-dmn_01mac:boat/boat-sandbox-04");
        assert_eq!(
            rt.state.selected_machine.as_deref(),
            Some("dmn_01mac:boat/boat-sandbox-04")
        );

        click(&mut rt, "nav-vpn");
        assert_eq!(rt.state.section, Section::Vpn);

        click(&mut rt, "nav-operations");
        assert_eq!(rt.state.section, Section::Operations);

        click(&mut rt, "nav-settings");
        assert_eq!(rt.state.section, Section::Settings);
    }

    #[test]
    fn vpn_code_entry_validates_format_before_clearing_and_clears_on_valid_submit() {
        let mut state = AppState::scene_vpn_code_entry();
        state.code_input.text = "12".into();
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert_eq!(rt.state.decisions.len(), 1);

        // Malformed entry must stay in the field and show an inline error instead of wiping input.
        click(&mut rt, "vpn-code-submit");
        assert_eq!(rt.state.code_input.text, "12");
        assert_eq!(rt.state.decisions.len(), 1);
        assert!(!rt.state.decision_errors.is_empty());

        // Valid 6-digit code submits and clears buffer immediately.
        rt.update(|s, _tx| s.code_input.text = "654 321".into());
        rt.frame(0.0);
        click(&mut rt, "vpn-code-submit");
        assert!(
            rt.state.code_input.text.is_empty(),
            "one-shot code buffer must clear immediately after valid submit"
        );
        assert!(rt.state.decisions.is_empty());
        assert!(rt.state.decision_errors.is_empty());
    }

    #[test]
    fn a_dismissed_password_manager_prompt_can_be_asked_for_again() {
        let mut state = AppState::scene_vpn_code_entry();
        state.vpn_profiles[0].otp_binding = None;
        let size = (METRICS.window_w, METRICS.window_h);
        let mut rt = Runtime::new(state, view, size, Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(
            rt.find("vpn-code-retry").is_none(),
            "codes are typed by hand"
        );
        rt.update(|s, _tx| s.vpn_profiles[0].otp_binding = Some("work-otp".into()));
        rt.frame(0.0);
        click(&mut rt, "vpn-code-retry");
        assert!(rt.state.decisions.is_empty(), "the old request is gone");
        assert_eq!(rt.state.vpn_ui.connecting.as_deref(), Some("work"));
    }

    #[test]
    fn machine_url_open_and_delete_centered_modal_confirmation() {
        let mut rt = Runtime::new(
            AppState::scene_machines(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        click(&mut rt, "machine-url-open-0");
        let opened = rt.take_url_requests();
        assert_eq!(
            opened,
            vec!["http://int-9313.sw.localhost:30000/".to_owned()]
        );

        // Select remote Boat sandbox and trigger server-side preview URL resolution.
        click(&mut rt, "machine-row-dmn_01mac:boat/boat-sandbox-04");
        click(&mut rt, "machine-url-open-0");
        assert!(
            rt.state.resolved_preview.is_some(),
            "remote preview endpoint should invoke server-side preview resolver"
        );

        rt.update(|s, _tx| {
            s.selected_machine = Some("dmn_01mac:apple/int-9313".into());
            s.machine_tab = MachineDetailTab::Controls;
        });
        rt.frame(0.0);
        click(&mut rt, "machine-action-delete");
        assert_eq!(
            rt.state.confirm_action,
            Some(ConfirmAction::DeleteMachine(
                "dmn_01mac:apple/int-9313".into()
            ))
        );
        assert!(
            rt.find("confirm-cancel").is_some(),
            "centered modal confirmation dialog must expose Cancel button"
        );
        click(&mut rt, "confirm-cancel");
        assert_eq!(rt.state.confirm_action, None);
    }

    #[test]
    fn unified_ingress_controls_submit_pin_share_persona_and_grant_intents() {
        let mut rt = Runtime::new(
            AppState::scene_machines(),
            view,
            (METRICS.window_w, 1280.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        // Endpoint 0 (frontend :30000) is pinned -> Unpin submits ingress.unpin.v1.
        click(&mut rt, "ingress-ep-unpin-0");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_UNPIN_V1
        );

        // Endpoint 1 (mis :8080) is unpinned -> Pin submits ingress.pin.v1.
        click(&mut rt, "ingress-ep-pin-1");
        assert_eq!(rt.state.operations[0].capability, sw_names::INGRESS_PIN_V1);

        // 1-click Tailnet mobile share submits ingress.share.v1.
        click(&mut rt, "ingress-share-mobile");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_SHARE_V1
        );

        // Active share revoke submits ingress.revoke.v1.
        click(&mut rt, "ingress-share-revoke-0");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_REVOKE_V1
        );

        // Switching dev SSO persona submits ingress.persona.set.v1; Clear submits ingress.persona.clear.v1.
        click(&mut rt, "ingress-persona-set-readonly");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_PERSONA_SET_V1
        );
        click(&mut rt, "ingress-persona-clear");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_PERSONA_CLEAR_V1
        );

        // Active agent grant revoke submits ingress.grant.revoke.v1.
        click(&mut rt, "ingress-grant-revoke-0");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::INGRESS_GRANT_REVOKE_V1
        );

        // Selecting remote Tailnet peer machine projects <machine>.<peer>.sw.localhost URL.
        click(
            &mut rt,
            "machine-row-dmn_02linux:firecracker/linux-builder-01",
        );
        click(&mut rt, "machine-url-open-0");
        let opened = rt.take_url_requests();
        assert_eq!(
            opened,
            vec!["http://linux-builder-01.linux-dev.sw.localhost:3000/".to_owned()]
        );
    }

    #[test]
    fn overlay_toasts_do_not_shift_layout_and_errors_replace_pending_toasts() {
        let mut rt = Runtime::new(
            AppState::scene_machines(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let (_, list_y_before) = rt.find("machines-list").expect("machines-list");

        rt.update(|s, _tx| {
            s.set_toast("Resolving firecracker/int-9327 :30000…");
            s.set_error("Resolve preview URL failed");
        });
        rt.frame(0.0);
        let (_, list_y_with_error) = rt.find("machines-list").expect("machines-list");
        assert!(
            (list_y_before - list_y_with_error).abs() < 0.01,
            "floating error overlay must not shift pane content (before={list_y_before}, after={list_y_with_error})"
        );
        assert!(rt.find("error-banner").is_some());
        let (err_x, _) = rt.find("error-banner").expect("error-banner");
        assert!(
            err_x > METRICS.window_w / 2.0,
            "error banner must be pinned in the top-right corner, not top-left (x={err_x})"
        );
        let ([card_x, _, card_w, _], _) = rt.presented("error-banner").expect("error-banner rect");
        assert!(
            card_x + card_w <= METRICS.window_w - 20.0 + 1.0,
            "error banner right edge must stay inside viewport margin (x={card_x}, w={card_w})"
        );
        assert_eq!(
            rt.state.toast, None,
            "set_error must clear any older pending toast"
        );

        click(&mut rt, "dismiss-banner");
        assert_eq!(rt.state.last_error, None);
        assert_eq!(rt.state.toast, None);
        assert!(rt.find("toast-banner").is_none());
    }

    #[test]
    fn long_error_banner_wraps_inside_card_and_viewport() {
        let raw = format!(
            "Couldn't stop screen sharing: decision-denied: remote screen-sharing stop failed for {} (screen-550e8400-e29b-41d4-a716-446655440000): Nobody answered the ask before its deadline, so it is denied.",
            "a1b2c3d4e5f60718".repeat(4)
        );
        for dark in [true, false] {
            for (win_w, win_h) in [(METRICS.window_w, METRICS.window_h), (480.0, 640.0)] {
                let mut rt = Runtime::new(
                    AppState::scene_machines(),
                    view,
                    (win_w, win_h),
                    Env::new(dark, 2.0),
                );
                let raw_c = raw.clone();
                rt.update(move |s, _tx| {
                    s.set_error_detailed(raw_c.clone(), raw_c);
                });
                rt.frame(0.0);

                let ([cx, cy, cw, ch], _) = rt
                    .presented("error-banner")
                    .expect("error-banner presented");
                let eps = 1.5;
                assert!(cx >= 0.0 - eps, "card ran off left edge: cx={cx}");
                assert!(
                    cx + cw <= win_w - 16.0 + eps,
                    "card ran off right edge: cx={cx} cw={cw} win_w={win_w}"
                );
                assert!(
                    cw <= METRICS.notice_error_w + eps,
                    "card exceeded notice_error_w: cw={cw}"
                );

                let ([mx, my, mw, mh], _) = rt
                    .presented("notice-message")
                    .expect("notice-message presented");
                assert!(
                    mx >= cx - eps
                        && mx + mw <= cx + cw + eps
                        && my >= cy - eps
                        && my + mh <= cy + ch + eps,
                    "notice-message overflowed card: msg=({mx},{my},{mw},{mh}) card=({cx},{cy},{cw},{ch})"
                );
                assert!(
                    mh > 22.0 && mh <= 84.0,
                    "notice-message must wrap (>1 line) and clamp to <=4 lines: mh={mh}"
                );

                for btn_key in ["dismiss-banner", "copy-error-banner"] {
                    let ([bx, by, bw, bh], _) = rt.presented(btn_key).expect(btn_key);
                    assert!(
                        bx >= cx - eps
                            && bx + bw <= cx + cw + eps
                            && by >= cy - eps
                            && by + bh <= cy + ch + eps,
                        "{btn_key} overflowed card: btn=({bx},{by},{bw},{bh}) card=({cx},{cy},{cw},{ch})"
                    );
                }

                click(&mut rt, "copy-error-banner");
                assert!(
                    rt.state.last_error.is_some(),
                    "Copy must not dismiss last_error"
                );
                assert!(rt.state.is_copied("copy-error-banner"));
                assert_eq!(rt.state.toast, None);
            }
        }
    }

    #[test]
    fn machine_start_shows_live_status_and_inline_approval_below_controls() {
        let mut state = AppState::scene_machines();
        state.machine_tab = MachineDetailTab::Controls;
        state.machines[0].observed = "stopped".into();
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("machine-activity-strip").is_none());

        click(&mut rt, "machine-action-start");
        assert!(
            rt.find("machine-activity-strip").is_some(),
            "activity strip should appear immediately below controls while starting"
        );
        let op_id = rt.state.operations[0].id.clone();
        let ops_after_start = rt.state.operations.len();

        click(&mut rt, "machine-action-start");
        assert_eq!(
            rt.state.operations.len(),
            ops_after_start,
            "Start button must stay disabled while machine is already starting"
        );

        rt.update(|s, _tx| {
            s.decisions.push(DecisionItem {
                operation: op_id.clone(),
                tree_root: op_id.clone(),
                action: sw_names::MACHINE_START_V1.into(),
                subject: "apple/int-9313".into(),
                summary: "Approve starting apple/int-9313?".into(),
                answer_key: "attempt-1".into(),
                asked_at: "2026-11-27T21:30:00Z".into(),
                deadline: "2026-11-27T21:35:00Z".into(),
                on_expiry: "deny".into(),
                replies: vec!["once".into(), "always".into(), "reject".into()],
                save_pattern: Some("machine.start.v1 on apple/*".into()),
                addressed_to: None,
                interaction: None,
            });
        });
        rt.frame(0.0);
        let approve_key = format!("decision-{op_id}-once");
        assert!(
            rt.find(&approve_key).is_some(),
            "inline approval card must render right below controls in Machines pane"
        );

        click(&mut rt, &approve_key);
        assert!(rt.state.decisions.is_empty());
        assert!(rt.find(&approve_key).is_none());
        assert!(rt.find("machine-activity-strip").is_some());
    }

    #[test]
    fn desktop_auto_approval_never_retroactively_approves_queued_prompts_or_mfa() {
        let mut state = AppState::scene_overview();
        let make_decision = |op: &str, action: &str, subject: &str, is_mfa: bool| DecisionItem {
            operation: op.into(),
            tree_root: op.into(),
            action: action.into(),
            subject: subject.into(),
            summary: format!("Approve {action}?"),
            answer_key: "attempt-1".into(),
            asked_at: "2026-11-27T15:30:00Z".into(),
            deadline: "2026-11-27T15:35:00Z".into(),
            on_expiry: "deny".into(),
            replies: if is_mfa {
                Vec::new()
            } else {
                vec!["once".into(), "reject".into()]
            },
            save_pattern: None,
            addressed_to: None,
            interaction: is_mfa.then(|| DecisionInteraction {
                kind: InteractionKindView::CodeEntry,
                place: "app".into(),
                account: "vpn".into(),
                purpose: "Enter 6-digit MFA code".into(),
                attempt: "attempt-1".into(),
                secret_path: Some("stdin_once".into()),
            }),
        };

        // Existing queued delete must NOT be retroactively approved when enabling All non-MFA.
        state.decisions = vec![make_decision(
            "op_existing_delete",
            sw_names::MACHINE_DELETE_V1,
            "boat/boat-sandbox-04",
            false,
        )];
        state.set_auto_approve(AutoApproveMode::All);
        state.apply_desktop_auto_approve();
        assert_eq!(
            state.decisions.len(),
            1,
            "switching auto-approve mode must never retroactively approve already-queued decisions"
        );

        // Switching to Safe: newly arriving start is approved; newly arriving delete and MFA remain.
        state.set_auto_approve(AutoApproveMode::Safe);
        state.decisions.push(make_decision(
            "op_new_start",
            sw_names::MACHINE_START_V1,
            "apple/int-9313",
            false,
        ));
        state.decisions.push(make_decision(
            "op_new_delete",
            sw_names::MACHINE_DELETE_V1,
            "boat/boat-sandbox-04",
            false,
        ));
        state.decisions.push(make_decision(
            "op_new_mfa",
            sw_names::VPN_PROFILE_CONNECT_V1,
            "vpn:work",
            true,
        ));
        state.apply_desktop_auto_approve();
        let remaining_safe: Vec<&str> = state
            .decisions
            .iter()
            .map(|d| d.operation.as_str())
            .collect();
        assert_eq!(
            remaining_safe,
            vec!["op_existing_delete", "op_new_delete", "op_new_mfa"]
        );

        // Under All non-MFA, a brand-new delete is auto-approved, while MFA still remains.
        state.set_auto_approve(AutoApproveMode::All);
        state.decisions.push(make_decision(
            "op_future_delete",
            sw_names::MACHINE_DELETE_V1,
            "boat/boat-sandbox-04",
            false,
        ));
        state.apply_desktop_auto_approve();
        assert!(
            state
                .decisions
                .iter()
                .all(|d| d.operation != "op_future_delete")
        );
        assert!(state.decisions.iter().any(|d| d.operation == "op_new_mfa"));
        assert!(
            state
                .decisions
                .iter()
                .any(|d| d.operation == "op_existing_delete")
        );
    }

    #[test]
    fn min_window_size_renders_machines_without_missing_controls() {
        let mut rt = Runtime::new(
            AppState::scene_machines_controls(),
            view,
            (860.0, 560.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("machines-search-input").is_some());
        assert!(rt.find("machine-detail-header").is_some());
        assert!(rt.find("machine-action-start").is_some());
        assert!(rt.find("machine-activity-strip").is_some());
    }

    #[test]
    fn global_shortcuts_and_machine_search_filter_work() {
        let mut state = AppState::scene_overview();
        state.set_error("Transient error");
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        // Focus a control inside the shell so on_key_preview receives keyboard chords.
        click(&mut rt, "nav-overview");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.last_error, None);

        rt.key(KeyEvent {
            key: Key::Command('2'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Machines);

        rt.update(|s, _tx| {
            s.machine_search_input.text = "boat".into();
        });
        rt.frame(0.0);
        assert_eq!(rt.state.filtered_machines().len(), 1);
        assert!(
            rt.find("machine-row-dmn_01mac:boat/boat-sandbox-04")
                .is_some()
        );
        assert!(rt.find("machine-row-dmn_01mac:apple/int-9313").is_none());
    }

    #[test]
    fn offline_state_disables_mutating_actions() {
        let state = AppState {
            section: Section::Vpn,
            ..AppState::scene_offline()
        };
        let before = state.operations.len();
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("offline-banner").is_some());
        assert!(rt.find("offline-repair-daemon").is_some());

        click(&mut rt, "vpn-profile-add-open");
        assert!(
            !rt.state.vpn_profile_form.open,
            "offline add-VPN click must not open mutating form"
        );
        assert_eq!(
            rt.state.operations.len(),
            before,
            "offline click must not submit an Intent"
        );

        click(&mut rt, "offline-repair-daemon");
        assert_eq!(
            rt.state.daemon_status,
            crate::model::DaemonStatus::Reconnecting
        );
    }

    #[test]
    fn multi_vpn_profile_import_connect_and_delete_works() {
        let mut rt = Runtime::new(
            AppState::scene_vpn(),
            view,
            (METRICS.window_w, 1280.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        // Open import form, fill .ovpn content + password, save -> submits upsert & wipes secrets.
        click(&mut rt, "vpn-profile-add-open");
        assert!(rt.state.vpn_profile_form.open);
        rt.update(|s, _tx| {
            s.vpn_profile_form.id_input.text = "client-c".into();
            s.vpn_profile_form.config_content_input.text =
                "client\nremote vpn.client-c.example 1194\n".into();
            s.vpn_profile_form.username_input.text = "bob".into();
            s.vpn_profile_form.password_input.text = "super-secret".into();
        });
        rt.frame(0.0);
        click(&mut rt, "vpn-form-save");
        assert!(!rt.state.vpn_profile_form.open);
        assert!(rt.state.vpn_profile_form.password_input.text.is_empty());
        assert!(
            rt.state
                .vpn_profile_form
                .config_content_input
                .text
                .is_empty()
        );
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_UPSERT_V1
        );

        // Disconnect connected profile 0, connect disconnected profile 1, switch default, delete.
        click(&mut rt, "vpn-profile-disconnect-0");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_DISCONNECT_V1
        );
        click(&mut rt, "vpn-profile-connect-1");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_CONNECT_V1
        );
        click(&mut rt, "vpn-profile-details-1");
        click(&mut rt, "vpn-profile-default-1");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1
        );
        click(&mut rt, "vpn-profile-delete-1");
        assert_eq!(
            rt.state.confirm_action,
            Some(ConfirmAction::DeleteVpnProfile("client-b".into()))
        );
        click(&mut rt, "confirm-execute");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_DELETE_V1
        );
    }

    #[test]
    fn discover_existing_vpns_panel_imports_viscosity_and_wireguard() {
        let mut rt = Runtime::new(
            AppState::scene_vpn(),
            view,
            (METRICS.window_w, 1280.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        click(&mut rt, "vpn-profiles-discover");
        assert!(rt.state.vpn_discover.open);
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILES_DISCOVER_V1
        );

        rt.update(|s, _tx| {
            s.vpn_discover.scanning = false;
            s.vpn_discover.items = vec![
                crate::vpn_discover::DiscoveredVpnItem {
                    source: "viscosity".into(),
                    display_name: "Work Prod".into(),
                    suggested_id: "work-prod".into(),
                    driver: "openvpn".into(),
                    config_path:
                        "/Users/m/Library/Application Support/Viscosity/OpenVPN/1/config.conf"
                            .into(),
                    remote: Some("vpn.corp.example:1194".into()),
                    protocol: Some("udp".into()),
                    mfa_mode: "static_challenge".into(),
                    needs_auth: true,
                    has_external_files: true,
                    domains: vec!["corp.example".into()],
                    routes: Vec::new(),
                    dns: Vec::new(),
                    already_imported: false,
                },
                crate::vpn_discover::DiscoveredVpnItem {
                    source: "wireguard".into(),
                    display_name: "Home WG".into(),
                    suggested_id: "home-wg".into(),
                    driver: "wireguard".into(),
                    config_path: "/Users/m/.config/wireguard/home-wg.conf".into(),
                    remote: Some("wg.home.example:51820".into()),
                    protocol: None,
                    mfa_mode: "none".into(),
                    needs_auth: false,
                    has_external_files: false,
                    domains: Vec::new(),
                    routes: vec!["10.6.0.0/24".into()],
                    dns: vec!["10.6.0.1".into()],
                    already_imported: false,
                },
            ];
        });
        rt.frame(0.0);

        // Item 0 needs_auth -> clicking Configure & Import opens pre-filled form.
        click(&mut rt, "vpn-discover-import-0");
        assert!(rt.state.vpn_profile_form.open);
        assert_eq!(rt.state.vpn_profile_form.id_input.text, "work-prod");
        assert!(
            rt.state
                .vpn_profile_form
                .config_file_input
                .text
                .contains("Viscosity")
        );
        click(&mut rt, "vpn-form-cancel");

        // Item 1 has no auth -> clicking Import submits vpn.profile.upsert.v1 directly.
        click(&mut rt, "vpn-discover-import-1");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_UPSERT_V1
        );
        assert!(rt.state.vpn_discover.items[1].already_imported);
    }

    #[test]
    fn triggered_auto_approve_and_settings_host_config_work() {
        let mut state = AppState::scene_linux_settings();
        state.set_auto_approve(AutoApproveMode::Triggered);
        // Submit an operation from Desktop (records it in triggered_operations).
        state.submit_intent(
            sw_names::VPN_PROFILE_CONNECT_V1,
            r#"{"id":"work"}"#.into(),
            "Connect VPN work",
            None,
            None,
        );
        let triggered_op = state.operations[0].id.clone();

        // One decision for the Desktop-triggered root op (via child tree_root) and one external op.
        state.decisions = vec![
            DecisionItem {
                operation: "op_child_step".into(),
                tree_root: triggered_op,
                action: sw_names::VPN_PROFILE_CONNECT_V1.into(),
                subject: "vpn:work".into(),
                summary: "Approve VPN connect?".into(),
                answer_key: "attempt-1".into(),
                asked_at: "2026-12-03T18:00:00Z".into(),
                deadline: "2026-12-03T18:05:00Z".into(),
                on_expiry: "deny".into(),
                replies: vec!["once".into(), "always".into(), "reject".into()],
                save_pattern: None,
                addressed_to: None,
                interaction: None,
            },
            DecisionItem {
                operation: "op_external_agent".into(),
                tree_root: "op_external_agent".into(),
                action: sw_names::MACHINE_DELETE_V1.into(),
                subject: "boat/sbx".into(),
                summary: "Approve external delete?".into(),
                answer_key: "attempt-1".into(),
                asked_at: "2026-12-03T18:00:00Z".into(),
                deadline: "2026-12-03T18:05:00Z".into(),
                on_expiry: "deny".into(),
                replies: vec!["once".into(), "reject".into()],
                save_pattern: None,
                addressed_to: None,
                interaction: None,
            },
        ];
        state.apply_desktop_auto_approve();
        assert_eq!(state.decisions.len(), 1);
        assert_eq!(state.decisions[0].operation, "op_external_agent");

        // Verify Settings panes (Approvals & Host config) render cleanly.
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        click(&mut rt, "settings-pane-approvals");
        assert!(rt.find("settings-saved-approvals-card").is_some());
        assert!(rt.find("settings-auto-approve-save-always").is_some());

        click(&mut rt, "settings-approval-preset-all");
        assert_eq!(rt.state.host_config.saved_approvals.len(), 1);
        assert_eq!(rt.state.host_config.saved_approvals[0].action, "*");
        assert!(rt.state.host_config.restart_recommended);

        click(&mut rt, "settings-pane-host");
        assert!(rt.find("settings-host-config-card").is_some());
    }

    #[test]
    fn settings_secret_providers_discovery_and_bindings_submit_typed_intents() {
        let state = AppState {
            section: Section::Secrets,
            ..AppState::scene_linux_settings()
        };
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1200.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("settings-secrets-providers-card").is_some());
        assert!(rt.find("settings-secrets-bindings-card").is_some());

        // Add a secret provider via modal dialog -> submits secrets.provider.upsert.v1.
        click(&mut rt, "secrets-provider-add-open");
        assert!(rt.state.secrets.provider_form.open);
        rt.update(|s, _tx| {
            s.secrets.provider_form.id_input.text = "team-bw".into();
            s.secrets.provider_form.kind_idx = 1; // bitwarden
        });
        rt.frame(0.0);
        click(&mut rt, "secrets-provider-form-save");
        assert!(!rt.state.secrets.provider_form.open);
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_PROVIDER_UPSERT
        );

        // Browse items (metadata-only) in modal -> click Use this item -> opens pre-filled binding modal.
        click(&mut rt, "secrets-provider-browse-0");
        assert!(rt.state.secrets.discovery.open);
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_PROVIDER_ITEMS
        );
        rt.update(|s, _tx| {
            s.secrets.discovery.loading = false;
            s.secrets.discovery.items = vec![crate::secrets::SecretItemMetaRow {
                id: "item_1".into(),
                title: "Staging VPN".into(),
                vault: Some("Engineering".into()),
                has_otp: true,
                fields: vec!["one-time password".into()],
            }];
        });
        rt.frame(0.0);
        click(&mut rt, "secrets-discovery-use-0");
        assert!(rt.state.secrets.binding_form.open);
        assert_eq!(rt.state.secrets.binding_form.item_input.text, "Staging VPN");
        assert_eq!(rt.state.secrets.binding_form.provider_input.text, "work-op");
        click(&mut rt, "secrets-binding-form-save");
        assert!(!rt.state.secrets.binding_form.open);
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_BIND
        );

        // Verify binding -> submits secrets.test.v1; Unbind -> modal -> secrets.unbind.v1.
        click(&mut rt, "secrets-binding-test-0");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_TEST
        );
        click(&mut rt, "secrets-binding-delete-0");
        assert_eq!(
            rt.state.confirm_action,
            Some(ConfirmAction::UnbindSecret("work-vpn-otp".into()))
        );
        click(&mut rt, "confirm-execute");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_UNBIND
        );
    }

    fn click_vpn_field(rt: &mut Runtime<AppState>, key: &str) {
        rt.update(|_, tx| tx.scroll_center_in_instant("vpn-modal-scroll", key));
        rt.frame(0.25);
        rt.frame(0.25);
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.05);
        click(rt, key);
    }

    #[test]
    fn vpn_otp_setup_requires_verification_and_preserves_the_draft() {
        use crate::secrets::{
            CAP_SECRETS_BIND, CAP_SECRETS_PROVIDER_UPSERT, CAP_SECRETS_TEST, SecretTestBadge,
        };
        let mut rt = Runtime::new(
            AppState::scene_vpn(),
            view,
            (METRICS.window_w, 1280.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        click(&mut rt, "vpn-profile-add-open");
        rt.update(|s, _| {
            s.vpn_profile_form.id_input.text = "client-c".into();
            s.vpn_profile_form.config_content_input.text =
                "client\nremote vpn.example.org 1194\n".into();
        });
        rt.frame(0.0);
        click_vpn_field(&mut rt, "vpn-otp-desktop");
        assert!(!rt.state.vpn_otp_ready());
        click_vpn_field(&mut rt, "vpn-form-pick-otp-none");
        assert!(rt.state.vpn_otp_ready());
        click_vpn_field(&mut rt, "vpn-otp-service");
        click_vpn_field(&mut rt, "vpn-otp-connect");
        assert_eq!(
            rt.state.operations[0].capability,
            CAP_SECRETS_PROVIDER_UPSERT
        );
        rt.update(|s, _| {
            let mut pr = s.secrets.providers[0].clone();
            pr.id = "vpn-1password-service".into();
            s.secrets.providers.push(pr);
            s.vpn_profile_form.otp_vault.text = "Work".into();
            s.vpn_profile_form.otp_item.text = "VPN".into();
        });
        rt.frame(0.0);
        click_vpn_field(&mut rt, "vpn-otp-allow");
        assert_eq!(rt.state.operations[0].capability, CAP_SECRETS_BIND);
        rt.update(|s, _| {
            let mut b = s.secrets.bindings[0].clone();
            b.name = "client-c-otp".into();
            b.item = "VPN".into();
            b.provider = "vpn-1password-service".into();
            b.policy = "allow".into();
            s.secrets.bindings.push(b);
        });
        rt.frame(0.0);
        click_vpn_field(&mut rt, "vpn-otp-verify");
        assert_eq!(rt.state.operations[0].capability, CAP_SECRETS_TEST);
        assert!(!rt.state.vpn_otp_ready());
        rt.update(|s, _| {
            s.secrets.test_results.insert(
                "client-c-otp".into(),
                SecretTestBadge {
                    ok: true,
                    detail: "Verified".into(),
                },
            );
        });
        rt.frame(0.0);
        assert!(rt.state.vpn_otp_ready());
        assert_eq!(
            rt.state
                .vpn_profile_form
                .otp_guide
                .as_ref()
                .and_then(|g| g.binding.as_deref()),
            Some("client-c-otp")
        );
        click(&mut rt, "vpn-form-save");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::VPN_PROFILE_UPSERT_V1
        );
        assert!(!rt.state.vpn_profile_form.open);
    }

    #[test]
    fn vpn_split_gateway_drift_reconcile_pack_binding_and_profile_otp_pick_work() {
        let mut rt = Runtime::new(
            AppState::scene_vpn(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        // The VPN page keeps to one plain fix; the full findings live in Routing & DNS.
        assert!(rt.find("vpn-split-dns-drift-banner").is_none());
        assert!(rt.find("vpn-sharing-fix").is_some());
        assert!(rt.find("vpn-packs-card").is_some());

        // Split-Tunnel Gateway and Managed Domains & Routes live cleanly in Routing & DNS.
        click(&mut rt, "nav-routing");
        assert!(rt.find("vpn-split-dns-drift-banner").is_some());
        assert!(rt.find("vpn-split-gateway-card").is_some());
        assert!(rt.find("vpn-managed-routes-card").is_some());
        assert!(rt.find("vpn-managed-route-0").is_some());
        assert!(rt.find("vpn-rules-edit-profiles").is_some());
        assert!(rt.find("vpn-rules-reconcile").is_some());

        // Filter managed routes across profiles/packs/CIDRs.
        rt.update(|s, _tx| s.rule_filter_input.text = "10.50.0.0/16".into());
        rt.frame(0.0);
        assert!(rt.find("vpn-managed-route-0").is_some());
        assert!(rt.find("vpn-managed-route-1").is_none());
        rt.update(|s, _tx| s.rule_filter_input.text.clear());
        rt.frame(0.0);

        // Managed Domains & Routes "Reconcile Split DNS" submits vpn.gateway.reconcile.v1.
        click(&mut rt, "vpn-rules-reconcile");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE
        );

        // "Edit Profiles →" switches back to VPN section.
        click(&mut rt, "vpn-rules-edit-profiles");
        assert_eq!(rt.state.section, Section::Vpn);

        click(&mut rt, "nav-routing");
        click(&mut rt, "vpn-drift-reconcile");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE
        );
        click(&mut rt, "vpn-drift-clear");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE
        );

        // Back to VPN: open Add VPN modal, pick OTP binding chip, verify form prefill & cancel.
        click(&mut rt, "nav-vpn");
        click(&mut rt, "vpn-profile-add-open");
        assert!(rt.find("vpn-form-routing-mode").is_some());
        assert!(rt.find("vpn-form-pick-otp-0").is_some());
        click_vpn_field(&mut rt, "vpn-form-pick-otp-0");
        assert_eq!(
            rt.state.vpn_profile_form.otp_binding_input.text,
            "work-vpn-otp"
        );
        click(&mut rt, "vpn-form-cancel");

        // Missing pack binding opens Save Secret modal RIGHT OVER VPN without switching sections!
        click(&mut rt, "vpn-pack-bind-0-1");
        assert_eq!(rt.state.section, Section::Vpn);
        assert!(rt.state.secrets.binding_form.open);
        assert_eq!(
            rt.state.secrets.binding_form.name_input.text,
            "corp-vpn-password"
        );
    }

    #[test]
    fn guided_ux_quick_connect_per_kind_fields_and_toast_suppression_over_modals() {
        let mut state = AppState {
            section: Section::Secrets,
            ..AppState::scene_linux_settings()
        };
        state.secrets.providers.clear();
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1200.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // 1-click Quick Connect submits secrets.provider.upsert.v1 with zero typing.
        assert!(rt.find("secrets-quick-connect-1password").is_some());
        assert!(rt.find("secrets-quick-connect-keyring").is_some());
        click(&mut rt, "secrets-quick-connect-keyring");
        assert_eq!(
            rt.state.operations[0].capability,
            crate::secrets::CAP_SECRETS_PROVIDER_UPSERT
        );

        // Pending writes-ask approval renders inline in the Global Approval Tray right on Secrets!
        rt.update(|s, _tx| {
            s.decisions.push(DecisionItem {
                operation: "op_secret_ask".into(),
                tree_root: "op_secret_ask".into(),
                action: crate::secrets::CAP_SECRETS_PROVIDER_UPSERT.into(),
                subject: "secret-provider:default/1password".into(),
                summary: "Approve connecting 1password?".into(),
                answer_key: "attempt-1".into(),
                asked_at: "2026-12-04T10:00:00Z".into(),
                deadline: "2026-12-04T11:00:00Z".into(),
                on_expiry: "deny".into(),
                replies: vec!["once".into(), "always".into(), "reject".into()],
                save_pattern: None,
                addressed_to: None,
                interaction: None,
            });
        });
        rt.frame(0.0);
        assert!(
            rt.find("global-approval-tray").is_some(),
            "writes-ask approval must be visible directly on Secrets tab"
        );
        assert!(rt.find("global-approval-once").is_some());
        click(&mut rt, "global-approval-once");
        assert!(rt.state.decisions.is_empty());

        // Custom modal auto-fills provider ID and hides irrelevant vault/account fields for Keychain.
        click(&mut rt, "secrets-provider-add-open");
        assert_eq!(rt.state.secrets.provider_form.id_input.text, "1password");
        assert!(rt.find("secrets-provider-form-vault").is_some());
        rt.update(|s, _tx| s.select_secret_provider_kind(2)); // keychain
        rt.frame(0.0);
        assert_eq!(rt.state.secrets.provider_form.id_input.text, "keychain");
        assert!(rt.find("secrets-provider-form-vault").is_none());
        assert!(rt.find("secrets-provider-form-account").is_none());
        rt.update(|s, _tx| s.secrets.provider_form.open = false);

        // Non-error toast is suppressed while a confirmation dialog is open.
        rt.update(|s, _tx| {
            s.set_toast("Saved");
            s.confirm_action = Some(ConfirmAction::DeleteVpnProfile("work".into()));
        });
        rt.frame(0.0);
        assert!(rt.find("confirm-cancel").is_some());
        assert!(rt.find("toast-banner").is_none());

        // When Split-Tunnel Gateway is Off in Routing & DNS, manual IP override is hidden.
        let mut vpn_state = AppState {
            section: Section::Routing,
            ..AppState::scene_vpn()
        };
        vpn_state.vpn_gateway.placement = "off".into();
        let mut vpn_rt = Runtime::new(
            vpn_state,
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        vpn_rt.frame(0.0);
        assert!(vpn_rt.find("vpn-gateway-target-ip").is_none());

        // Dedicated Sharing page renders cleanly.
        let share_state = AppState {
            section: Section::Sharing,
            ..AppState::scene_machines()
        };
        let mut share_rt = Runtime::new(
            share_state,
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        share_rt.frame(0.0);
        assert!(share_rt.find("sharing-shares-card").is_some());
        assert!(share_rt.find("sharing-grants-card").is_some());
    }

    #[test]
    fn federated_mesh_duplicate_owners_and_preview_open_copy_have_no_key_collisions() {
        let mut state = AppState::scene_federated_mesh();
        // Add a second `boat/web-us` owned by the remote Mac peer to prove zero key/selection/activity collision.
        let mut mac_boat = state.machines[2].clone();
        mac_boat.key = "res_mac_boat_web-us".into();
        mac_boat.owner = "dmn_02mac".into();
        mac_boat.source = "dmn_02mac/boat-us".into();
        state.machines.push(mac_boat);
        state.show_create_machine = true;

        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1280.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // Both federated `local` provider chips exist simultaneously without Rune key collisions.
        assert!(rt.find("create-provider-chip-dmn_01linux:local").is_some());
        assert!(rt.find("create-provider-chip-dmn_02mac:local").is_some());
        assert!(
            rt.find("create-provider-chip-dmn_01linux:boat-us")
                .is_some()
        );
        assert!(
            rt.find("create-provider-chip-dmn_01linux:daytona-eu")
                .is_some()
        );

        // Duplicate `Last resolved (:5173)` row is suppressed when `vite (:5173)` already shows the exact same URL.
        assert!(rt.find("machine-resolved-preview-copy").is_none());
        assert!(rt.find("machine-url-copy-0").is_some());
        assert!(rt.find("machine-url-open-0").is_some());
        click(&mut rt, "machine-url-open-0");
        assert_eq!(
            rt.take_url_requests(),
            vec!["http://eu-sandbox.sw.localhost:5173/".to_owned()]
        );

        // Both identically named `boat/web-us` machines have distinct keys and independent selection.
        assert!(rt.find("machine-row-dmn_01linux:boat/web-us").is_some());
        assert!(rt.find("machine-row-dmn_02mac:boat/web-us").is_some());
        click(&mut rt, "machine-row-dmn_02mac:boat/web-us");
        assert_eq!(
            rt.state.selected_machine.as_deref(),
            Some("dmn_02mac:boat/web-us")
        );

        // Settings -> Compute renders all 4 federated providers with unique keys.
        rt.update(|s, tx| {
            s.set_section(Section::Settings, tx);
            s.settings_pane = crate::state::SettingsPane::Compute;
        });
        rt.frame(0.0);
        assert!(rt.find("settings-provider-row-dmn_01linux:local").is_some());
        assert!(rt.find("settings-provider-row-dmn_02mac:local").is_some());
        assert!(
            rt.find("settings-provider-row-dmn_01linux:boat-us")
                .is_some()
        );
        assert!(
            rt.find("settings-provider-row-dmn_01linux:daytona-eu")
                .is_some()
        );
    }

    #[test]
    fn federated_peer_safety_colliding_machines_remote_chips_create_activity_and_url_scheme_guard()
    {
        let mut state = AppState::scene_federated_mesh();
        let mut mac_boat = state.machines[2].clone();
        mac_boat.key = "res_mac_boat_web-us".into();
        mac_boat.owner = "dmn_02mac".into();
        mac_boat.source = "dmn_02mac/boat-us".into();
        state.machines.push(mac_boat);
        state.show_create_machine = true;
        // Seed local-only preview, forward, logs, readiness, and an op-bound remote decision.
        state.resolved_preview = Some(crate::model::ResolvedPreview {
            machine_key: "dmn_01linux:boat/web-us".into(),
            machine: "boat/web-us".into(),
            instance: Some("boat-us".into()),
            port: 3000,
            url: "https://web-us-3000.boat.dev".into(),
            access: "direct".into(),
        });
        state.operations.insert(
            0,
            crate::model::OperationItem {
                id: "op_local_fwd".into(),
                capability: sw_names::MACHINE_FORWARD_V1.into(),
                state: "running".into(),
                terminal: false,
                cancel_requested: false,
                summary: "Forward boat/web-us :3000".into(),
                stages: vec!["running".into()],
                error: None,
                machine: Some("dmn_01linux:boat/web-us".into()),
                forward_port: Some(3000),
                context: Some("vsware".into()),
                owner_label: Some("mac".into()),
                forward_listen: Some("http://127.0.0.1:41234/".into()),
                open_when_ready: false,
            },
        );
        state.operations.insert(
            0,
            crate::model::OperationItem {
                id: "op_remote_stop".into(),
                capability: sw_names::MACHINE_STOP_V1.into(),
                state: "waiting".into(),
                terminal: false,
                cancel_requested: false,
                summary: "Stop boat/web-us".into(),
                stages: vec!["waiting".into()],
                error: None,
                machine: Some("dmn_02mac:boat/web-us".into()),
                forward_port: None,
                context: Some("vsware".into()),
                owner_label: Some("mac".into()),
                forward_listen: None,
                open_when_ready: false,
            },
        );
        state.decisions = vec![DecisionItem {
            operation: "op_remote_stop".into(),
            tree_root: "op_remote_stop".into(),
            action: sw_names::MACHINE_STOP_V1.into(),
            subject: "boat/web-us".into(),
            summary: "Approve stopping remote boat/web-us?".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-12-05T15:30:00Z".into(),
            deadline: "2026-12-05T15:35:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "reject".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        }];
        state.logs.machine = Some("dmn_01linux:boat/web-us".into());
        state.logs.active = true;
        state.logs.lines = vec![crate::model::LogLine {
            component: "web".into(),
            timestamp: "15:30:00Z".into(),
            text: "local web-us log line".into(),
        }];
        state.machine_readiness_by_instance.insert(
            "dmn_01linux:boat-us".into(),
            vec![crate::model::ReadinessStep {
                step: "boat-api".into(),
                subject: "machine".into(),
                holds: true,
                detail: "local boat token ok".into(),
                freshness: "current".into(),
                checked_at: "2026-12-05T15:30:00Z".into(),
                fix: None,
            }],
        );

        let local_boat = state.machines[2].clone();
        let remote_boat = state.machines[4].clone();
        assert!(!state.machine_ambiguous_for_local_intent(&local_boat));
        assert!(state.machine_ambiguous_for_local_intent(&remote_boat));
        assert!(
            state.decisions_for_machine(&local_boat).is_empty(),
            "decision bound to op_remote_stop (dmn_02mac) must not leak to local boat/web-us"
        );
        assert_eq!(state.decisions_for_machine(&remote_boat).len(), 1);
        assert_eq!(state.readiness_for_machine(&local_boat).len(), 1);
        assert!(
            state.readiness_for_machine(&remote_boat).is_empty(),
            "remote peer readiness must not inherit local instance readiness"
        );

        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1280.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // 1) Remote provider chip is disabled; clicking it must NOT populate create_machine_provider.
        click(&mut rt, "create-provider-chip-dmn_02mac:local");
        assert!(
            rt.state.create_machine_provider.text.is_empty(),
            "remote peer provider chip must be disabled"
        );
        click(&mut rt, "create-provider-chip-dmn_01linux:boat-us");
        assert_eq!(rt.state.create_machine_provider.text, "boat-us");

        // 2) Creating a local machine records `<instance>/<name>` and matches newly appearing local machine.
        rt.update(|s, _tx| s.create_machine_name.text = "fresh-api".into());
        rt.frame(0.0);
        click(&mut rt, "create-machine-submit");
        assert_eq!(
            rt.state.operations[0].capability,
            sw_names::MACHINE_CREATE_V1
        );
        assert_eq!(
            rt.state.operations[0].machine.as_deref(),
            Some("boat-us/fresh-api")
        );
        let mut new_local = local_boat.clone();
        new_local.key = "res_boat_fresh_api".into();
        new_local.machine = "boat/fresh-api".into();
        new_local.name = "fresh-api".into();
        let mut new_remote = new_local.clone();
        new_remote.owner = "dmn_02mac".into();
        new_remote.source = "dmn_02mac/boat-us".into();
        assert!(
            rt.state.machine_activity(&new_local).is_some(),
            "newly appearing local machine must match in-flight machine.create.v1"
        );
        assert!(
            rt.state.machine_activity(&new_remote).is_none(),
            "local machine.create.v1 must not match a remote peer machine"
        );

        // 3) Select colliding remote `dmn_02mac:boat/web-us` -> Access hides local preview & forwards,
        //    Controls blocks lifecycle & delete, Logs hides local log lines & blocks streaming,
        //    Readiness blocks remote readiness check.
        click(&mut rt, "machine-row-dmn_02mac:boat/web-us");
        assert!(rt.find("machine-access-ambiguous-banner").is_some());
        assert!(
            rt.find("machine-resolved-preview-row").is_none(),
            "local resolved_preview must not leak onto remote peer machine"
        );
        assert!(
            rt.find("fwd-stop-op_local_fwd").is_none(),
            "local port forward must not leak onto remote peer machine"
        );

        let ops_before = rt.state.operations.len();
        rt.update(|s, _tx| s.machine_tab = MachineDetailTab::Controls);
        rt.frame(0.0);
        assert!(rt.find("machine-ambiguous-banner").is_some());
        click(&mut rt, "machine-action-stop");
        click(&mut rt, "machine-action-delete");
        assert_eq!(rt.state.operations.len(), ops_before);
        assert_eq!(rt.state.confirm_action, None);

        // Even if DeleteMachine dialog is opened programmatically for colliding remote machine, execute is blocked.
        rt.update(|s, _tx| {
            s.confirm_action = Some(ConfirmAction::DeleteMachine("dmn_02mac:boat/web-us".into()));
        });
        rt.frame(0.0);
        assert!(rt.find("confirm-execute").is_none());
        click(&mut rt, "confirm-cancel");

        // Logs tab isolates by unique_key() and disables Stream logs for colliding remote machine.
        rt.update(|s, _tx| s.machine_tab = MachineDetailTab::Logs);
        rt.frame(0.0);
        assert!(rt.find("machine-logs-ambiguous-banner").is_some());
        assert!(
            rt.find("log-copy-btn").is_none(),
            "local web-us log lines must not appear on remote web-us Logs tab"
        );
        click(&mut rt, "log-start-btn");
        assert_eq!(
            rt.state.logs.machine.as_deref(),
            Some("dmn_01linux:boat/web-us")
        );

        // Readiness tab disables Run check for remote peer machines.
        rt.update(|s, _tx| s.machine_tab = MachineDetailTab::Readiness);
        rt.frame(0.0);
        assert!(rt.find("machine-readiness-remote-banner").is_some());
        click(&mut rt, "machine-readiness-check");
        assert_eq!(rt.state.operations.len(), ops_before);

        // 4) Non-http(s) URL schemes are rejected at Open buttons with an error and zero open_url requests.
        rt.update(|s, _tx| {
            s.selected_machine = Some("dmn_01linux:boat/web-us".into());
            s.machine_tab = MachineDetailTab::Access;
            s.resolved_preview = Some(crate::model::ResolvedPreview {
                machine_key: "dmn_01linux:boat/web-us".into(),
                machine: "boat/web-us".into(),
                instance: Some("boat-us".into()),
                port: 3000,
                url: "javascript:alert(1)".into(),
                access: "direct".into(),
            });
            s.last_error = None;
        });
        rt.frame(0.0);
        click(&mut rt, "machine-resolved-preview-open");
        assert!(
            rt.take_url_requests().is_empty(),
            "javascript: URL must never reach tx.open_url"
        );
        assert!(
            rt.state
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("unsupported scheme")),
            "expected unsupported-scheme error toast, got {:?}",
            rt.state.last_error
        );
    }

    #[test]
    fn fresh_host_zero_provider_onboarding_enables_local_runtime() {
        // macOS fresh host on Overview offers Apple + Docker 1-click bootstrap.
        let mut mac_state = AppState::scene_overview();
        mac_state.capabilities =
            crate::platform::Capabilities::for_os(crate::platform::HostOs::MacOs);
        mac_state.machines.clear();
        mac_state.providers.clear();
        let mut mac_rt = Runtime::new(
            mac_state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        mac_rt.frame(0.0);
        assert!(mac_rt.find("overview-bootstrap-card").is_some());
        assert!(mac_rt.find("overview-enable-apple").is_some());
        assert!(mac_rt.find("overview-enable-docker").is_some());
        click(&mut mac_rt, "overview-enable-apple");
        assert_eq!(mac_rt.state.providers.len(), 1);
        assert_eq!(mac_rt.state.providers[0].kind, "apple");

        // Linux fresh host on Settings -> Compute offers Docker 1-click bootstrap (not Apple).
        let mut linux_state = AppState::scene_linux_settings();
        linux_state.settings_pane = crate::state::SettingsPane::Compute;
        linux_state.providers.clear();
        let mut linux_rt = Runtime::new(
            linux_state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        linux_rt.frame(0.0);
        assert!(linux_rt.find("settings-bootstrap-card").is_some());
        assert!(linux_rt.find("settings-enable-apple").is_none());
        assert!(linux_rt.find("settings-enable-docker").is_some());
        click(&mut linux_rt, "settings-enable-docker");
        assert_eq!(linux_rt.state.providers.len(), 1);
        assert_eq!(linux_rt.state.providers[0].kind, "docker");
    }

    #[test]
    fn accessibility_all_scenes_expose_labelled_navigation_and_controls() {
        let make_vpn_form = || {
            let mut st = AppState::scene_vpn();
            st.open_new_vpn_profile_form();
            st
        };
        let make_vpn_discover = || {
            let mut st = AppState::scene_vpn();
            st.vpn_discover.open = true;
            st.vpn_discover.items = crate::vpn_discover::sample_discovered_vpns();
            st
        };

        let make_devices_pairing = || {
            let mut st = AppState::scene_devices();
            st.devices.custody.open_pairing(Some("maybe".into()));
            st
        };

        type SceneFactory = (&'static str, fn() -> AppState);
        let scenes: [SceneFactory; 21] = [
            ("overview", AppState::scene_overview),
            ("machines", AppState::scene_machines),
            ("machines-mobile", AppState::scene_machines_mobile),
            (
                "machines-mobile-embedded",
                AppState::scene_machines_mobile_embedded,
            ),
            ("machines-controls", AppState::scene_machines_controls),
            ("federated-mesh", AppState::scene_federated_mesh),
            ("vpn", AppState::scene_vpn),
            ("vpn-form", make_vpn_form),
            ("vpn-discover", make_vpn_discover),
            ("vpn-code-entry", AppState::scene_vpn_code_entry),
            ("operations", AppState::scene_operations),
            ("devices", AppState::scene_devices),
            ("devices-remote", AppState::scene_devices_remote),
            ("devices-screen", AppState::scene_devices_screen),
            ("devices-relayed", AppState::scene_devices_relayed),
            ("devices-pairing", make_devices_pairing),
            ("linux-settings", AppState::scene_linux_settings),
            ("windows-settings", AppState::scene_windows_settings),
            ("offline", AppState::scene_offline),
            ("updates", AppState::scene_updates),
            ("fleet-convergence", AppState::scene_fleet_convergence),
        ];
        for (scene_name, make_scene) in scenes {
            for dark in [true, false] {
                let scene = make_scene();
                let active_label = scene.section.label();
                let mut rt = Runtime::new(
                    scene,
                    view,
                    (METRICS.window_w, METRICS.window_h),
                    Env::new(dark, 2.0),
                );
                rt.frame(0.0);
                let tree = rt.accessibility_tree();
                let is_modal =
                    matches!(scene_name, "vpn-form" | "vpn-discover" | "devices-pairing");
                if is_modal {
                    let has_dialog = tree.nodes.iter().any(|(_, node)| {
                        node.role() == rune::a11y::Role::Dialog
                            && node.label().is_some_and(|l| !l.trim().is_empty())
                    });
                    assert!(
                        has_dialog,
                        "modal scene {scene_name} (dark={dark}): missing labelled Dialog node"
                    );
                } else {
                    for section in Section::ALL {
                        let found = tree
                            .nodes
                            .iter()
                            .any(|(_, node)| node.label() == Some(section.label()));
                        assert!(
                            found,
                            "scene {scene_name} (dark={dark}): missing AccessKit label for section {:?}",
                            section.label()
                        );
                    }
                    let has_main = tree.nodes.iter().any(|(_, node)| {
                        node.role() == rune::a11y::Role::Main && node.label() == Some(active_label)
                    });
                    assert!(
                        has_main,
                        "scene {scene_name} (dark={dark}): missing Main landmark for {:?}",
                        active_label
                    );
                }
                for (_, node) in &tree.nodes {
                    if matches!(
                        node.role(),
                        rune::a11y::Role::Button | rune::a11y::Role::TextInput
                    ) {
                        let has_name = node.label().is_some_and(|l| !l.trim().is_empty());
                        assert!(
                            has_name,
                            "scene {scene_name} (dark={dark}): unlabelled interactive {:?} node",
                            node.role()
                        );
                    }
                }
                if scene_name == "offline" {
                    assert!(
                        rt.find("offline-banner").is_some(),
                        "offline scene must render offline-banner"
                    );
                    let routing_drift = tree.nodes.iter().any(|(_, node)| {
                        node.label() == Some("Routing & DNS")
                            && node.description() == Some("Status: split DNS drift")
                    });
                    assert!(
                        !routing_drift,
                        "offline scene must not advertise live split DNS drift badge"
                    );
                }
            }
        }
    }

    #[test]
    fn network_setup_is_optional_keyboard_reachable_and_reviews_both_directions() {
        let mut state = AppState::scene_overview();
        state.decisions.clear();
        state
            .network_setup
            .observe(Some(crate::network_setup::fixture()));
        let mut rt = Runtime::new(state, view, (1100.0, 850.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "network-setup-dismiss");
        assert!(rt.find("network-setup-offer").is_none());
        rt.key(KeyEvent {
            key: Key::Command(','),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        click(&mut rt, "network-setup-open");
        assert_eq!(rt.state.section, Section::Devices);
        assert!(rt.find("network-setup-connect").is_none());
        click(&mut rt, "network-review-nLinux");
        assert!(rt.find("network-setup-connect").is_some());
        assert!(rt.find("network-setup-catalogue").is_some());
        assert!(rt.find("network-setup-request").is_some());
        let tree = rt.accessibility_tree();
        for label in [
            "Connect to linux.example.ts.net",
            "Allow linux.example.ts.net to read this fleet",
        ] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.role() == rune::a11y::Role::Button
                        && node.label() == Some(label)),
                "missing {label}"
            );
        }
        click(&mut rt, "network-setup-back");
        assert!(rt.find("network-setup-connect").is_none());
        let mut signed_out = crate::network_setup::fixture();
        signed_out.state = "sign_in".into();
        rt.update(move |s, _| s.network_setup.observe(Some(signed_out)));
        rt.frame(0.0);
        assert!(rt.find("network-setup-sign-in").is_some());
        assert!(!rt.state.tailscale_reauth_busy);
        rt.update(|s, _| s.network_setup.observe(None));
        rt.frame(0.0);
        assert!(rt.find("network-setup-sign-in").is_none());
        assert!(rt.find("network-setup-refresh").is_some());
    }

    #[test]
    fn devices_section_shortcut_and_focus_toggle_work() {
        let mut rt = Runtime::new(
            AppState::scene_overview(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        click(&mut rt, "nav-overview");
        rt.key(KeyEvent {
            key: Key::Command('8'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Devices);

        let mut rt_dev = Runtime::new(
            AppState::scene_devices(),
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt_dev.frame(0.0);
        assert!(rt_dev.find("devices-status").is_some());
        assert!(rt_dev.find("devices-permissions-card").is_some());
        for kind in plugged_in_protocol::PermissionKind::ALL {
            assert!(
                rt_dev
                    .find(&format!("devices-perm-row-{}", kind.key()))
                    .is_some(),
                "missing permission row for {kind:?}"
            );
        }
        assert!(!rt_dev.state.devices.is_remote_focus());
        click(&mut rt_dev, "devices-toggle-focus");
        assert!(rt_dev.state.devices.is_remote_focus());

        // Missing Accessibility surfaces inline banner inside the Devices status card.
        let mut missing_ax = AppState::scene_devices();
        for entry in &mut missing_ax.devices.permissions.entries {
            if entry.kind == plugged_in_protocol::PermissionKind::Accessibility {
                entry.status = plugged_in_protocol::PermissionStatus::Missing;
            }
        }
        let mut rt_ax = Runtime::new(
            missing_ax,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt_ax.frame(0.0);
        assert!(rt_ax.find("devices-accessibility-banner").is_some());
        assert!(rt_ax.find("devices-grant-accessibility").is_some());

        // Verify Windows OS capability renders the unsupported notice and withholds focus controls.
        let mut win_state = AppState::scene_devices();
        win_state.capabilities =
            crate::platform::Capabilities::for_os(crate::platform::HostOs::Windows);
        let mut rt_win = Runtime::new(
            win_state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt_win.frame(0.0);
        assert!(rt_win.find("devices-status").is_some());
        assert!(rt_win.find("devices-toggle-focus").is_none());
    }

    #[test]
    fn cancel_busy_screen_start_then_retry_on_the_same_peer() {
        check_screen_cancel_and_retry(false);
        check_screen_cancel_and_retry(true);
    }

    fn check_screen_cancel_and_retry(submitted: bool) {
        let mut rt = Runtime::new(
            AppState::scene_devices_starting(),
            view,
            (1200.0, 800.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);
        let old = rt
            .state
            .devices
            .screen_viewer
            .attempt
            .clone()
            .expect("pending start");
        assert!(rt.state.devices.screen_busy);
        assert!(!rt.state.devices.screen_viewer.can_send_input());
        if submitted {
            old.decoded();
            rt.invalidate();
            rt.frame(0.0);
            assert!(rt.find("devices-screen-first-frame").is_some());
            assert!(rt.a11y_json().contains("Waiting for the viewer to submit"));
            assert!(old.submitted(plugged_in_media::now_monotonic_us()));
            rt.invalidate();
            rt.frame(0.0);
            let a11y = rt.a11y_json();
            assert!(a11y.contains("Waiting for the GPU to confirm rendering"));
            assert!(!a11y.contains("approve the one-time ScreenCast dialog"));
            assert!(rt.find("devices-screen-waiting-overlay").is_some());
            assert!(!rt.state.devices.screen_viewer.can_send_input());
        }
        click(&mut rt, "devices-screen-cancel");
        assert!(old.cancelled());
        assert!(!old.present(1, u64::MAX));
        assert!(!rt.state.devices.screen_busy);
        assert!(!rt.state.devices.screen_viewer.active);
        assert!(rt.find("devices-screen-viewer-card").is_none());
        let viewer = &mut rt.state.devices.screen_viewer;
        let retry = viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            false,
        );
        assert!(viewer.owns(&retry));
        assert!(!viewer.owns(&old));
        assert!(!viewer.can_send_input());
        assert!(!retry.cancelled());
    }

    #[test]
    fn linux_monitor_approval_and_failed_attempt_survive_cleanup_toast() {
        let mut state = AppState::scene_devices_starting();
        state.devices.federated_peers[0].sources[0].token_persisted = true;
        state.devices.screen_viewer.waiting_hint = Some(
            "Waiting for remote video stream — if sharing a Linux screen or Sidecar Display for the first time, approve the ScreenCast prompt on the remote host.".into(),
        );
        let mut rt = Runtime::new(state, view, (1000.0, 800.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(
            rt.a11y_json()
                .contains("On maybe, check for a screen sharing prompt")
        );
        let reason = "No video decoded. Check for a screen sharing prompt on the host.";
        rt.state.devices.screen_viewer.reset(Some(reason.into()));
        rt.state.devices.screen_busy = false;
        rt.state.set_toast("Screen sharing stopped cleanly");
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.0);
        let labels = a11y_text(&rt.a11y_json());
        assert!(labels.contains(reason));
        assert!(labels.contains("Linux may ask you to select the monitor"));
        assert!(rt.find("devices-screen-last-error").is_some());
        click(&mut rt, "devices-screen-dismiss-error");
        assert!(rt.state.devices.screen_viewer.error.is_none());
        assert!(rt.find("devices-screen-last-error").is_none());
    }

    #[test]
    fn devices_host_reverse_view_is_explicit_view_only_and_stops_independently() {
        let mut rt = Runtime::new(
            AppState::scene_devices_host_only(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.active);
        assert!(rt.state.devices.screen_interactive_requested);
        assert!(rt.find("devices-host-mirror-warning").is_some());
        click(&mut rt, "devices-host-view-screen");
        let viewer = &rt.state.devices.screen_viewer;
        assert!(viewer.is_viewing_peer("01STUDIOMAC0000000000000000"));
        assert!(!viewer.allow_input);
        assert!(rt.state.devices.screen_interactive_requested);
        assert!(rt.find("devices-host-view-screen").is_none());
        assert!(rt.find("devices-host-mirror-warning").is_some());
        click(&mut rt, "devices-screen-stop-viewing");
        assert!(rt.state.devices.active_screen_session.is_some());
        click(&mut rt, "devices-host-view-screen");
        click(&mut rt, "devices-host-screen-stop");
        assert!(rt.state.devices.active_screen_session.is_none());
        assert!(rt.state.devices.screen_viewer.active);
    }

    #[test]
    fn devices_screen_viewer_host_banner_and_peer_buttons_work() {
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        assert!(rt.find("devices-host-screen-banner").is_some());
        assert!(rt.find("devices-host-view-screen").is_none());
        assert!(rt.find("devices-host-screen-stop").is_some());
        assert!(rt.find("devices-screen-viewer-card").is_some());
        assert!(rt.find("devices-screen-canvas").is_some());
        assert!(rt.find("devices-screen-force-keyframe").is_some());
        assert!(rt.find("devices-screen-stop-viewing").is_some());
        assert!(
            rt.find("devices-peer-screen-stop-01MAYBEPEER0000000000000000")
                .is_some()
        );
        assert!(
            rt.find("devices-peer-view-screen-01STUDIOMAC0000000000000000")
                .is_some()
        );
        assert!(
            rt.find("devices-peer-sidecar-01STUDIOMAC0000000000000000")
                .is_some()
        );

        let frames_before = rt.state.devices.screen_viewer.frames_rendered;
        click(&mut rt, "devices-screen-force-keyframe");
        assert_eq!(
            rt.state.devices.screen_viewer.frames_rendered,
            frames_before + 1
        );

        // Stopping host share clears active_screen_session without killing the viewer card.
        click(&mut rt, "devices-host-screen-stop");
        assert!(rt.state.devices.active_screen_session.is_none());
        assert!(rt.find("devices-host-screen-banner").is_none());
        assert!(rt.state.devices.screen_viewer.active);

        // Stopping viewer clears screen_viewer and restores 1-click View Screen / Sidecar Display.
        click(&mut rt, "devices-screen-stop-viewing");
        assert!(!rt.state.devices.screen_viewer.active);
        assert!(rt.find("devices-screen-viewer-card").is_none());
        assert!(
            rt.find("devices-peer-view-screen-01MAYBEPEER0000000000000000")
                .is_some()
        );

        // Clicking Sidecar Display on studio-mac opens the viewer in virtual mode.
        click(&mut rt, "devices-peer-sidecar-01STUDIOMAC0000000000000000");
        assert!(rt.state.devices.screen_viewer.active);
        assert_eq!(rt.state.devices.screen_viewer.source_mode, "virtual");
        assert_eq!(rt.state.devices.screen_viewer.peer_label, "studio-mac");
    }

    #[test]
    fn devices_route_badges_draining_and_remediation_hints_render_truthfully() {
        use crate::plugged_in::{PeerNetworkPath, PeerRemediationHint};

        // Every Devices scene renders with truthful, hint-free routes.
        for make_scene in [
            AppState::scene_devices,
            AppState::scene_devices_remote,
            AppState::scene_devices_screen,
        ] {
            let mut rt = Runtime::new(
                make_scene(),
                view,
                (METRICS.window_w, 2400.0),
                Env::new(true, 2.0),
            );
            rt.frame(0.0);
            assert!(
                rt.find("devices-peer-route-01MAYBEPEER0000000000000000-direct_lan")
                    .is_some()
            );
            assert!(rt.find("devices-local-draining").is_none());
            assert!(
                rt.find("devices-peer-hints-01MAYBEPEER0000000000000000")
                    .is_none()
            );
        }
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 2400.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        assert!(
            rt.find("devices-peer-route-01LINUXLAPTOP00000000000000-idle")
                .is_some()
        );
        assert!(
            rt.find("devices-peer-hints-01LINUXLAPTOP00000000000000")
                .is_none(),
            "idle peers never show DERP warnings"
        );

        // A DERP-relayed, draining peer plus a draining local host.
        let derp_id = "01DERPPEER00000000000000000";
        let mut state = AppState::scene_devices();
        state.devices.local_draining = true;
        let mut derp = state.devices.federated_peers[0].clone();
        derp.daemon = derp_id.into();
        derp.display_name = "travel".into();
        derp.draining = true;
        derp.network_path = PeerNetworkPath::TailscaleDerp {
            region: "lhr".into(),
        };
        derp.remediation_hints = ["bypass_local_proxy_tun", "allow_tailscale_udp"]
            .iter()
            .zip(1_u8..)
            .map(|(id, priority)| PeerRemediationHint {
                id: (*id).into(),
                priority,
                title: format!("Step {priority}"),
                detail: format!("Detail for {id}"),
            })
            .collect();
        // An idle peer with (bogus) hints must still render no warning strip.
        let mut idle = derp.clone();
        idle.daemon = "01IDLEPEER00000000000000000".into();
        idle.draining = false;
        idle.network_path = PeerNetworkPath::Idle;
        state.devices.federated_peers.push(derp);
        state.devices.federated_peers.push(idle);

        let mut rt = Runtime::new(state, view, (METRICS.window_w, 2400.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("devices-local-draining").is_some());
        assert!(
            rt.find(&format!("devices-peer-route-{derp_id}-tailscale_derp"))
                .is_some()
        );
        assert!(
            rt.find(&format!("devices-peer-draining-{derp_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("devices-peer-hints-{derp_id}")).is_some());
        assert!(
            rt.find(&format!(
                "devices-peer-hint-{derp_id}-bypass_local_proxy_tun"
            ))
            .is_none(),
            "hints start collapsed"
        );
        assert!(
            rt.find("devices-peer-hints-01IDLEPEER00000000000000000")
                .is_none()
        );
        assert!(
            rt.find("devices-peer-route-01IDLEPEER00000000000000000-idle")
                .is_some()
        );

        click(&mut rt, &format!("devices-peer-hints-toggle-{derp_id}"));
        assert!(rt.state.devices.peer_hints_expanded(derp_id));
        for id in ["bypass_local_proxy_tun", "allow_tailscale_udp"] {
            assert!(
                rt.find(&format!("devices-peer-hint-{derp_id}-{id}"))
                    .is_some()
            );
        }
        click(&mut rt, &format!("devices-peer-hints-toggle-{derp_id}"));
        assert!(!rt.state.devices.peer_hints_expanded(derp_id));

        click(&mut rt, "devices-local-wake");
        assert!(!rt.state.devices.local_draining);
        assert!(rt.find("devices-local-draining").is_none());
    }

    #[test]
    fn overview_needs_attention_card_navigates_to_machine_and_diagnostics() {
        let mut state = AppState::scene_overview();
        state.issues = vec![
            crate::model::IssueItem {
                id: "readiness:daemon:clock sync".into(),
                category: "diagnostic".into(),
                severity: "warn".into(),
                host: None,
                instance: None,
                machine: None,
                context: None,
                title: "host: clock sync".into(),
                detail: "System clock offset is 2.400s (chrony).".into(),
                hint: Some("sudo timedatectl set-ntp true".into()),
                remediation: None,
                technical_detail: None,
                stale: false,
            },
            crate::model::IssueItem {
                id: "machine:local:apple/int-9313:drift".into(),
                category: "drift".into(),
                severity: "warn".into(),
                host: Some("mac-local".into()),
                instance: None,
                machine: Some("apple/int-9313".into()),
                context: Some("vsware".into()),
                title: "apple/int-9313: version drift".into(),
                detail: "guest running v0.24.0 (differs from host)".into(),
                hint: Some("sw machine sync-cli apple/int-9313".into()),
                remediation: None,
                technical_detail: None,
                stale: false,
            },
        ];
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(
            rt.find("overview-issue-readiness:daemon:clock sync")
                .is_some()
        );
        assert!(
            rt.find("overview-issue-machine:local:apple/int-9313:drift")
                .is_some()
        );

        click(&mut rt, "overview-issue-diag-readiness:daemon:clock sync");
        assert_eq!(rt.state.section, Section::Settings);
        assert_eq!(
            rt.state.settings_pane,
            crate::state::SettingsPane::Diagnostics
        );

        click(&mut rt, "nav-overview");
        click(
            &mut rt,
            "overview-issue-machine-machine:local:apple/int-9313:drift",
        );
        assert_eq!(rt.state.section, Section::Machines);
        assert_eq!(
            rt.state.selected_machine.as_deref(),
            Some("dmn_01mac:apple/int-9313")
        );
    }

    #[test]
    fn tailscale_reauth_and_admin_buttons_appear_in_overview_and_diagnostics() {
        let mut state = AppState::scene_overview();
        state.issues = vec![crate::model::IssueItem {
            id: "readiness:daemon:tailscale".into(),
            category: "diagnostic".into(),
            severity: "warn".into(),
            host: None,
            instance: None,
            machine: None,
            context: None,
            title: "host: tailscale".into(),
            detail: "Tailscale node key expires in 14 hour(s) (2026-12-08T16:23:36Z); re-authenticate or disable key expiry for unattended hosts.".into(),
            hint: Some("sudo tailscale up --force-reauth".into()),
            remediation: None,
            technical_detail: None,
            stale: false,
        }];
        state.daemon_readiness = vec![crate::model::ReadinessStep {
            subject: "daemon".into(),
            step: "tailscale".into(),
            holds: false,
            detail: "Tailscale node key expires in 14 hour(s).".into(),
            checked_at: "2026-12-07T21:00:00Z".into(),
            freshness: "current".into(),
            fix: Some(crate::model::ReadinessFix {
                kind: "settings".into(),
                title: "Re-authenticate Tailscale".into(),
                args: vec!["sudo tailscale up --force-reauth".into()],
            }),
        }];

        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("overview-issue-tailscale-reauth").is_some());
        assert!(rt.find("overview-issue-tailscale-admin").is_some());

        click(&mut rt, "overview-issue-tailscale-admin");
        assert!(
            rt.take_url_requests()
                .contains(&crate::ui::shared::TAILSCALE_ADMIN_MACHINES_URL.to_owned()),
            "expected Tailscale Admin URL to open"
        );

        click(&mut rt, "overview-issue-tailscale-reauth");
        assert_eq!(
            rt.state.toast.as_deref(),
            Some("Tailscale re-authentication requested")
        );

        click(&mut rt, "overview-issue-diag-readiness:daemon:tailscale");
        assert_eq!(rt.state.section, Section::Settings);
        assert_eq!(
            rt.state.settings_pane,
            crate::state::SettingsPane::Diagnostics
        );
        assert!(rt.find("daemon-readiness-check-ts-reauth-0").is_some());
        assert!(rt.find("daemon-readiness-check-ts-admin-0").is_some());
    }

    #[test]
    fn overview_local_apple_container_issue_shows_start_action_without_raw_cli_hint() {
        let (backend, rx) = crate::backend::BackendHandle::test_channel();
        let mut state = AppState::scene_overview();
        state.backend = Some(backend);
        state.issues = vec![crate::model::IssueItem {
            id: "provider:apple:unhealthy".into(),
            category: "provider".into(),
            severity: "warn".into(),
            host: None,
            instance: Some("apple".into()),
            machine: None,
            context: None,
            title: "Apple containers are turned off".into(),
            detail: "Start the container service on this Mac to launch local machines.".into(),
            hint: Some("/usr/local/bin/container system start".into()),
            remediation: Some("start_apple_container".into()),
            technical_detail: Some("SW_PROVIDER_UNHEALTHY capability=machine.list.v1".into()),
            stale: false,
        }];
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        assert!(rt.find("overview-issue-provider:apple:unhealthy").is_some());
        let text = a11y_text(&rt.a11y_json());
        assert!(
            text.contains("Apple containers are turned off"),
            "expected human title in Overview: {text}"
        );
        if cfg!(target_os = "macos") {
            assert!(
                rt.find("overview-issue-start-apple-provider:apple:unhealthy")
                    .is_some()
            );
            assert!(
                rt.find("overview-issue-compute-provider:apple:unhealthy")
                    .is_some()
            );
            assert!(
                !text.contains("/usr/local/bin/container system start"),
                "raw CLI hint should not clutter Home beside remediation button: {text}"
            );
            click(
                &mut rt,
                "overview-issue-start-apple-provider:apple:unhealthy",
            );
            assert!(rt.state.apple_container_start_busy);
            assert!(matches!(
                rx.try_recv(),
                Ok(crate::backend::BackendCommand::StartAppleContainer { instance })
                    if instance.as_deref() == Some("apple")
            ));
        } else {
            assert!(
                rt.find("overview-issue-start-apple-provider:apple:unhealthy")
                    .is_none()
            );
        }

        // Technical detail remains visible in Settings -> Diagnostics.
        rt.update(|s, tx| {
            s.settings_pane = crate::state::SettingsPane::Diagnostics;
            s.set_section(Section::Settings, tx);
        });
        rt.frame(0.0);
        assert!(
            rt.find("settings-diag-issue-tech-provider:apple:unhealthy")
                .is_some()
        );
        let diag_text = a11y_text(&rt.a11y_json());
        assert!(
            diag_text.contains("SW_PROVIDER_UNHEALTHY capability=machine.list.v1"),
            "expected technical_detail in Diagnostics: {diag_text}"
        );
    }

    #[test]
    fn overview_remote_peer_mac_container_issue_names_peer_and_hides_local_start() {
        let mut state = AppState::scene_overview();
        state.issues = vec![crate::model::IssueItem {
            id: "provider:michels-macbook-pro:apple:unhealthy".into(),
            category: "provider".into(),
            severity: "warn".into(),
            host: Some("michels-macbook-pro".into()),
            instance: Some("apple".into()),
            machine: None,
            context: None,
            title: "Apple containers are turned off".into(),
            detail: "Start the container service on that Mac to launch machines there.".into(),
            hint: Some("/usr/local/bin/container system start".into()),
            remediation: None,
            technical_detail: None,
            stale: false,
        }];
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        assert!(
            rt.find("overview-issue-provider:michels-macbook-pro:apple:unhealthy")
                .is_some()
        );
        assert!(
            rt.find("overview-issue-start-apple-provider:michels-macbook-pro:apple:unhealthy")
                .is_none(),
            "remote peer issue must never show local Start container service button"
        );
        let text = a11y_text(&rt.a11y_json());
        assert!(
            text.contains("michels-macbook-pro"),
            "expected peer host name in Overview row: {text}"
        );
        assert!(
            !text.contains("Start container service"),
            "remote peer issue must not expose Start container service label: {text}"
        );
        assert!(
            rt.find("overview-issue-provider-provider:michels-macbook-pro:apple:unhealthy")
                .is_some()
        );
    }

    #[test]
    fn overview_modal_404_issue_shows_retry_and_compute_actions() {
        let (backend, rx) = crate::backend::BackendHandle::test_channel();
        let mut state = AppState::scene_overview();
        state.backend = Some(backend);
        state.issues = vec![crate::model::IssueItem {
            id: "provider:modal:404".into(),
            category: "provider".into(),
            severity: "warn".into(),
            host: None,
            instance: Some("modal".into()),
            machine: None,
            context: None,
            title: "Modal returned HTTP 404".into(),
            detail: "Check the Modal configuration in Compute settings or retry.".into(),
            hint: Some("sw provider health modal".into()),
            remediation: Some("open_compute".into()),
            technical_detail: Some("HTTP 404 consecutive_failures=2".into()),
            stale: false,
        }];
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);

        assert!(rt.find("overview-issue-provider:modal:404").is_some());
        assert!(rt.find("overview-issue-retry-provider:modal:404").is_some());
        assert!(
            rt.find("overview-issue-compute-provider:modal:404")
                .is_some()
        );
        let text = a11y_text(&rt.a11y_json());
        assert!(
            !text.contains("sw provider health modal"),
            "raw CLI hint should not clutter Home beside Retry/Compute buttons: {text}"
        );

        click(&mut rt, "overview-issue-retry-provider:modal:404");
        assert!(rt.state.refreshing);
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::backend::BackendCommand::RefreshProviderHealth { instance })
                if instance.as_deref() == Some("modal")
        ));

        click(&mut rt, "overview-issue-compute-provider:modal:404");
        assert_eq!(rt.state.section, Section::Settings);
        assert_eq!(rt.state.settings_pane, crate::state::SettingsPane::Compute);
    }

    #[test]
    fn workspace_scope_defaults_to_all_filters_panes_and_groups_machines() {
        let state = AppState::scene_machines();
        assert!(state.workspace_filter.is_none());
        assert_eq!(state.filtered_machines().len(), 3);

        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("workspace-scope").is_some());
        assert!(rt.find("workspace-scope-segmented").is_some());
        assert!(rt.find("machines-group-default").is_some());
        assert!(rt.find("machines-group-vsware").is_some());

        // Header scope stays strictly inside content-panel.
        let (panel_rect, _) = rt.presented("content-panel").expect("content-panel rect");
        let (scope_rect, _) = rt
            .presented("workspace-scope")
            .expect("workspace-scope rect");
        assert!(
            scope_rect[0] >= panel_rect[0]
                && scope_rect[0] + scope_rect[2] <= panel_rect[0] + panel_rect[2] + 0.5,
            "workspace-scope {scope_rect:?} overflowed content-panel {panel_rect:?}"
        );

        // Selecting a workspace hides group headers and updates scoped counts.
        rt.update(|s, _tx| s.set_workspace_filter(Some("vsware".into())));
        rt.frame(0.0);
        assert_eq!(rt.state.filtered_machines().len(), 2);
        assert!(rt.find("machines-group-vsware").is_none());
        assert!(rt.a11y_json().contains("2 of 3 machines · vsware"));

        // Overview also reflects the scoped count.
        click(&mut rt, "nav-overview");
        assert!(rt.find("workspace-scope").is_some());
        assert!(rt.a11y_json().contains("Machines · vsware (2 of 3"));

        // Reset back to All restores full fleet.
        rt.update(|s, _tx| s.set_workspace_filter(None));
        rt.frame(0.0);
        assert_eq!(rt.state.filtered_machines().len(), 3);
    }

    #[test]
    fn workspace_scope_select_scales_for_five_workspaces_without_overflow() {
        let mut state = AppState::scene_machines();
        for (idx, ctx) in ["alpha", "beta", "gamma", "delta", "epsilon"]
            .into_iter()
            .enumerate()
        {
            let mut m = state.machines[0].clone();
            m.machine = format!("apple/ws-box-{idx}");
            m.name = format!("ws-box-{idx}");
            m.context = Some(ctx.to_owned());
            state.machines.push(m);
        }
        let mut rt = Runtime::new(state, view, (920.0, 680.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("workspace-scope").is_some());
        assert!(rt.find("workspace-scope-segmented").is_none());
        let (panel_rect, _) = rt.presented("content-panel").expect("content-panel rect");
        let (scope_rect, _) = rt
            .presented("workspace-scope")
            .expect("workspace-scope rect");
        assert!(
            scope_rect[0] >= panel_rect[0]
                && scope_rect[0] + scope_rect[2] <= panel_rect[0] + panel_rect[2] + 0.5,
            "5-workspace scope {scope_rect:?} overflowed content-panel {panel_rect:?}"
        );
    }

    #[test]
    fn clear_filter_banner_resets_workspace_filter_and_operations_respect_scope() {
        let mut state = AppState::scene_machines();
        // Force a hidden selection under a workspace filter to test the Clear filter banner.
        state.selected_machine = Some("dmn_01mac:apple/int-9313".into());
        state.workspace_filter = Some("default".into());
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.find("machine-selection-filtered-banner").is_some());
        click(&mut rt, "machine-clear-filter-btn");
        assert!(rt.state.workspace_filter.is_none());
        assert!(rt.find("machine-selection-filtered-banner").is_none());

        // Operations pane scopes by workspace while keeping context-less operations visible.
        rt.update(|s, tx| {
            s.set_section(Section::Operations, tx);
            s.operations = vec![
                crate::model::OperationItem {
                    id: "op_1".into(),
                    capability: "machine.start.v1".into(),
                    state: "succeeded".into(),
                    terminal: true,
                    cancel_requested: false,
                    summary: "Start vsware box".into(),
                    stages: vec!["succeeded".into()],
                    error: None,
                    machine: None,
                    context: Some("vsware".into()),
                    owner_label: Some("local".into()),
                    forward_port: None,
                    forward_listen: None,
                    open_when_ready: false,
                },
                crate::model::OperationItem {
                    id: "op_2".into(),
                    capability: "inventory.observe.v1".into(),
                    state: "succeeded".into(),
                    terminal: true,
                    cancel_requested: false,
                    summary: "Global host refresh".into(),
                    stages: vec!["succeeded".into()],
                    error: None,
                    machine: None,
                    context: None,
                    owner_label: None,
                    forward_port: None,
                    forward_listen: None,
                    open_when_ready: false,
                },
            ];
            s.set_workspace_filter(Some("default".into()));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.filtered_operations().len(), 1);
        assert_eq!(rt.state.filtered_operations()[0].id, "op_2");
        assert!(rt.a11y_json().contains("1 of 2 · default"));
    }

    #[test]
    fn screen_share_defaults_interactive_respects_mode_toggle_and_enables_control() {
        let mut rt = Runtime::new(
            AppState::scene_devices(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(rt.state.devices.screen_interactive_requested);
        assert!(
            rt.find("devices-screen-request-interactive-toggle")
                .is_some()
        );

        // Starting View Screen requests interactive control by default.
        click(
            &mut rt,
            "devices-peer-view-screen-01MAYBEPEER0000000000000000",
        );
        assert!(rt.state.devices.screen_viewer.active);
        assert!(rt.state.devices.screen_viewer.allow_input);
        assert!(!rt.state.devices.screen_viewer.input_paused);
        assert!(rt.state.devices.screen_viewer.can_send_input());
        assert!(rt.find("devices-screen-toggle-control").is_some());
        assert!(rt.a11y_json().contains("Control: On"));

        // Stop, toggle to View-Only, and start Sidecar Display -> view-only session.
        click(&mut rt, "devices-screen-stop-viewing");
        click(&mut rt, "devices-screen-request-interactive-toggle");
        assert!(!rt.state.devices.screen_interactive_requested);
        click(&mut rt, "devices-peer-sidecar-01MAYBEPEER0000000000000000");
        assert!(rt.state.devices.screen_viewer.active);
        assert_eq!(rt.state.devices.screen_viewer.source_mode, "virtual");
        assert!(!rt.state.devices.screen_viewer.allow_input);
        assert!(!rt.state.devices.screen_viewer.can_send_input());
        assert!(rt.a11y_json().contains("Enable Control"));

        // Clicking Enable Control cleanly restarts the active virtual session as Interactive.
        click(&mut rt, "devices-screen-toggle-control");
        assert!(rt.state.devices.screen_viewer.active);
        assert_eq!(rt.state.devices.screen_viewer.source_mode, "virtual");
        assert!(rt.state.devices.screen_viewer.allow_input);
        assert!(rt.state.devices.screen_viewer.can_send_input());
        assert!(rt.a11y_json().contains("Control: On"));
    }

    #[test]
    fn screen_viewer_resizes_with_devices_pane_and_maps_pointer_to_remote_screen() {
        use plugged_in_protocol::InputKind;

        let mut state = AppState::scene_devices_screen();
        state.devices.active_screen_session = None;
        let mut rt = Runtime::new(state, view, (860.0, 560.0), Env::new(true, 2.0));
        let mut canvas_sizes = Vec::new();

        for size in [(860.0, 560.0), (1440.0, 960.0), (1440.0, 560.0)] {
            rt.set_viewport(size, 2.0);
            for _ in 0..3 {
                rt.frame(0.0);
            }
            let (canvas, _) = rt
                .presented("devices-screen-canvas")
                .expect("screen canvas");
            let (pane, _) = rt.presented("content-scroll-area").expect("Devices pane");
            assert!(canvas[0] >= pane[0] && canvas[0] + canvas[2] <= pane[0] + pane[2] + 0.5);
            assert!(
                canvas[1] >= pane[1] && canvas[1] + canvas[3] <= pane[1] + pane[3] + 0.5,
                "window {size:?} placed canvas {canvas:?} outside pane {pane:?}"
            );
            canvas_sizes.push([canvas[2], canvas[3]]);

            // The test stream is 16:9. Point three quarters down the fitted picture.
            let picture_height = canvas[3].min(canvas[2] * 9.0 / 16.0);
            let x = canvas[0] + canvas[2] * 0.5;
            let y = canvas[1] + canvas[3] * 0.5 + picture_height * 0.25;
            rt.state.devices.screen_viewer.input_sink.clear_recorded();
            rt.pointer_move(x, y);
            rt.frame(0.0);
            let event = rt
                .state
                .devices
                .screen_viewer
                .input_sink
                .last_event()
                .unwrap_or_else(|| panic!("window {size:?} did not forward pointer at ({x}, {y})"));
            assert_eq!(event.kind, InputKind::MouseAbs);
            assert!(event.val_a.abs_diff(32768) <= 64);
            assert!(event.val_b.abs_diff(49151) <= 128);
        }

        assert!(canvas_sizes[1][0] > canvas_sizes[0][0]);
        assert!(canvas_sizes[1][1] > canvas_sizes[2][1] + 200.0);
    }

    #[test]
    fn screen_control_pause_fires_release_all_suppresses_input_and_honors_focus_lost() {
        use plugged_in_protocol::InputKind;
        use rune::{PhysicalInput, PhysicalKeyCode, WheelEvent};

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        // Second frame commits on_layout viewport_size on devices-screen-canvas.
        rt.frame(0.0);
        let (cx, cy) = rt.find("devices-screen-canvas").expect("canvas center");
        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let rel_before_pause = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();

        // Pausing control fires ReleaseAll immediately.
        click(&mut rt, "devices-screen-toggle-control");
        assert!(rt.state.devices.screen_viewer.input_paused);
        assert!(!rt.state.devices.screen_viewer.can_send_input());
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count()
                > rel_before_pause,
            "pausing live control must fire ReleaseAll"
        );
        assert!(rt.a11y_json().contains("Control: Paused"));

        // While paused, pointer/click/wheel/key events are suppressed.
        let fwd_paused = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .input_events_forwarded();
        rt.pointer_move(cx + 10.0, cy + 5.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.wheel_event(WheelEvent::new(0.0, -3.0).at(cx, cy).precise(false));
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyA,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .input_events_forwarded(),
            fwd_paused,
            "input must remain suppressed while control is paused"
        );

        // Resume control, re-focus canvas, then pause in-place and fire FocusLost:
        // FocusLost must STILL emit an ungated ReleaseAll burst.
        click(&mut rt, "devices-screen-toggle-control");
        assert!(!rt.state.devices.screen_viewer.input_paused);
        click(&mut rt, "devices-screen-canvas");
        rt.update(|s, _tx| s.devices.screen_viewer.input_paused = true);
        rt.frame(0.0);
        let rel_before_focus_lost = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();
        rt.physical_input(PhysicalInput::FocusLost);
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_before_focus_lost + 1,
            "FocusLost must unconditionally fire ReleaseAll even when input_paused is true"
        );
        let last = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .last_event()
            .expect("ReleaseAll event");
        assert_eq!(last.kind, InputKind::ReleaseAll);
        assert_ne!(last.seq, 0);
    }

    #[test]
    fn screen_canvas_forwards_all_input_kinds_when_interactive_and_blocks_view_only() {
        use plugged_in_protocol::{InputKind, ScrollPhase, hid};
        use rune::{GesturePhase, PhysicalInput, PhysicalKeyCode, PointerButton, WheelEvent};

        // 1. Interactive canvas forwards move, primary/secondary/middle clicks, continuous &
        //    discrete scroll, physical keys, and FocusLost.
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);
        let (cx, cy) = rt.find("devices-screen-canvas").expect("canvas center");

        // Pointer move maps center of canvas to ~32768 and updates local cursor feedback.
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        let move_ev = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .last_event()
            .expect("MouseAbs forwarded");
        assert_eq!(move_ev.kind, InputKind::MouseAbs);
        assert!(move_ev.val_a.abs_diff(32768) <= 64);
        assert!(move_ev.val_b.abs_diff(32768) <= 64);
        assert!(rt.state.devices.screen_viewer.cursor_visible);
        assert!((rt.state.devices.screen_viewer.cursor_x - 0.5).abs() < 0.02);
        assert!((rt.state.devices.screen_viewer.cursor_y - 0.5).abs() < 0.02);

        // Primary click, right-click, and middle-click.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.secondary_down(cx, cy);
        rt.secondary_up(cx, cy);
        rt.button_down(cx, cy, PointerButton::Middle);
        rt.button_up(cx, cy, PointerButton::Middle);
        rt.frame(0.0);
        let btn_events: Vec<(u16, i32)> = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .recorded_events()
            .into_iter()
            .filter(|e| e.kind == InputKind::MouseButton)
            .map(|e| (e.code, e.val_a))
            .collect();
        assert_eq!(
            btn_events,
            vec![(0, 1), (0, 0), (1, 1), (1, 0), (2, 1), (2, 0)],
            "expected left, right, and middle down/up pairs"
        );

        // Trackpad continuous scroll (256x fixed-point, including momentum high-byte and cancelled)
        // + notched discrete wheel (120 v120 units per physical detent, not 40x inflated).
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.wheel_event(
            WheelEvent::new(2.0, -4.0)
                .at(cx, cy)
                .precise(true)
                .phase(GesturePhase::Moved),
        );
        rt.wheel_event(
            WheelEvent::new(0.0, -40.0)
                .at(cx, cy)
                .precise(false)
                .ticks(Some(-1.0)),
        );
        rt.wheel_event(
            WheelEvent::new(0.0, -80.0)
                .at(cx, cy)
                .precise(false)
                .ticks(Some(-2.0)),
        );
        rt.wheel_event(
            WheelEvent::new(0.0, -1.5)
                .at(cx, cy)
                .precise(true)
                .phase(GesturePhase::Moved)
                .momentum(true),
        );
        rt.frame(0.0);
        let scroll_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(scroll_events.len(), 4);
        assert_eq!(scroll_events[0].kind, InputKind::ScrollContinuous);
        assert_eq!(scroll_events[0].code, ScrollPhase::Changed as u16);
        assert_eq!(scroll_events[0].val_a, 512);
        assert_eq!(scroll_events[0].val_b, -1024);
        assert_eq!(scroll_events[1].kind, InputKind::ScrollDiscrete);
        assert_eq!(scroll_events[1].val_a, 0);
        assert_eq!(
            scroll_events[1].val_b, -120,
            "1 discrete notch must encode as -120 v120 units, not -4800"
        );
        assert_eq!(scroll_events[2].kind, InputKind::ScrollDiscrete);
        assert_eq!(scroll_events[2].val_a, 0);
        assert_eq!(scroll_events[2].val_b, -240);
        assert_eq!(scroll_events[3].kind, InputKind::ScrollContinuous);
        assert_eq!(
            scroll_events[3].code,
            (ScrollPhase::Changed as u16) << 8,
            "momentum phase must pack into the high byte"
        );
        assert_eq!(scroll_events[3].val_b, -384);

        // Physical key down/up + FocusLost while canvas is focused.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyA,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyA,
            mods: Mods::default(),
            pressed: false,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::FocusLost);
        rt.frame(0.0);
        let key_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(key_events.len(), 3);
        assert_eq!(key_events[0].kind, InputKind::KeyDown);
        assert_eq!(key_events[0].code, u16::from(hid::KEY_A));
        assert_eq!(key_events[0].val_a, 1);
        assert_eq!(key_events[1].kind, InputKind::KeyUp);
        assert_eq!(key_events[1].code, u16::from(hid::KEY_A));
        assert_eq!(key_events[1].val_a, 0);
        assert_eq!(key_events[2].kind, InputKind::ReleaseAll);
        assert_ne!(key_events[2].seq, 0);

        // 2. View-Only canvas blocks every pointer, button, wheel, key, and FocusLost event.
        let mut vo_state = AppState::scene_devices_screen();
        vo_state.devices.screen_viewer.allow_input = false;
        let mut vo = Runtime::new(
            vo_state,
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        vo.frame(0.0);
        vo.frame(0.0);
        let (vx, vy) = vo.find("devices-screen-canvas").expect("view-only canvas");
        vo.pointer_move(vx, vy);
        vo.pointer_down(vx, vy);
        vo.pointer_up(vx, vy);
        vo.secondary_down(vx, vy);
        vo.secondary_up(vx, vy);
        vo.button_down(vx, vy, PointerButton::Middle);
        vo.button_up(vx, vy, PointerButton::Middle);
        vo.wheel_event(WheelEvent::new(1.0, -2.0).at(vx, vy).precise(true));
        vo.wheel_event(WheelEvent::new(0.0, -1.0).at(vx, vy).precise(false));
        vo.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyA,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        vo.physical_input(PhysicalInput::FocusLost);
        vo.frame(0.0);
        assert_eq!(
            vo.state
                .devices
                .screen_viewer
                .input_sink
                .input_events_forwarded(),
            0
        );
        assert_eq!(
            vo.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            0
        );
        assert!(
            vo.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty()
        );
    }

    #[test]
    fn screen_viewer_shows_waiting_overlay_and_blocks_input_while_zero_frames() {
        let mut waiting_state = AppState::scene_devices_screen();
        waiting_state.devices.screen_viewer.connecting = true;
        waiting_state.devices.screen_viewer.status_label = "Waiting for video".into();
        waiting_state.devices.screen_viewer.frames_rendered = 0;
        waiting_state.devices.screen_viewer.width = 0;
        waiting_state.devices.screen_viewer.height = 0;
        waiting_state.devices.screen_viewer.waiting_hint = Some(
            "Waiting for remote video stream — approve the ScreenCast prompt on maybe.".into(),
        );

        let mut rt = Runtime::new(
            waiting_state,
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);

        assert!(
            rt.find("devices-screen-waiting-overlay").is_some(),
            "waiting overlay must render when active/connecting with 0 rendered frames"
        );
        let a11y = rt.a11y_json();
        assert!(a11y.contains("Waiting for video stream from maybe"));
        assert!(a11y.contains("approve the ScreenCast prompt on maybe"));
        assert!(!rt.state.devices.screen_viewer.can_send_input());

        // Moving/clicking over a 0-frame canvas must NOT inject blind remote input.
        let (cx, cy) = rt.find("devices-screen-canvas").expect("canvas");
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .input_events_forwarded(),
            0
        );

        // Once frames arrive, waiting overlay disappears and input unlocks.
        rt.state.devices.screen_viewer.connecting = false;
        rt.state.devices.screen_viewer.status_label = "Live".into();
        rt.state.devices.screen_viewer.frames_rendered = 1;
        rt.state.devices.screen_viewer.width = 1920;
        rt.state.devices.screen_viewer.height = 1080;
        rt.state.devices.screen_viewer.waiting_hint = None;
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("devices-screen-waiting-overlay").is_none());
        assert!(rt.state.devices.screen_viewer.can_send_input());
    }

    #[test]
    fn pointer_move_and_drag_move_avoid_full_ui_rebuilds_while_preserving_focus_and_a11y() {
        use plugged_in_protocol::{CursorOwner, CursorShape, InputKind};
        use rune::Cursor;

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.check_live_only(false);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        // All keyed screen-viewer fixtures and A11y elements remain mounted; single-cursor rule
        // keeps devices-screen-cursor unmounted during active interactive control without takeover.
        for key in [
            "devices-screen-viewer-card",
            "devices-screen-telemetry",
            "devices-screen-canvas",
            "devices-screen-control-status",
            "devices-screen-toggle-control",
            "devices-screen-keyboard-profile",
            "devices-screen-send-super",
            "devices-screen-force-keyframe",
            "devices-screen-stop-viewing",
            "devices-screen-carrier-tier",
            "devices-screen-waterfall-toggle",
        ] {
            assert!(rt.find(key).is_some(), "expected keyed fixture {key:?}");
        }
        assert!(
            rt.find("devices-screen-cursor").is_none(),
            "active interactive mode without host takeover must not mount a second cursor overlay"
        );
        let a11y = rt.a11y_json();
        assert!(a11y.contains("Remote screen from maybe"));
        assert!(a11y.contains("Screen viewer status: Live"));

        let (cx, cy) = rt.find("devices-screen-canvas").expect("canvas center");

        // Entering the fitted video rect flips pointer_in_video_rect -> true (1 rebuild) and binds
        // the native OS cursor shape directly on the canvas with zero remote overlay.
        rt.update(|s, _| s.devices.screen_viewer.cursor_shape = CursorShape::IBeam);
        rt.frame(1.5 / 60.0);
        rt.pointer_move(cx - 80.0, cy - 40.0);
        rt.frame(2.0 / 60.0);
        assert!(rt.state.devices.screen_viewer.pointer_in_video_rect);
        assert!(rt.find("devices-screen-cursor").is_none());
        assert_eq!(
            rt.cursor(),
            Cursor::Text,
            "interactive hover inside fit_rect must bind native OS cursor shape"
        );

        // Subsequent pointer moves inside fit_rect trigger zero UI rebuilds.
        let rebuilds_after_enter = rt.stats.rebuilds;
        rt.pointer_move(cx + 90.0, cy + 50.0);
        rt.frame(3.0 / 60.0);
        assert_eq!(
            rt.stats.rebuilds, rebuilds_after_enter,
            "pointer moves inside fit_rect must not trigger a full UI rebuild"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .last_event()
                .map(|ev| ev.kind),
            Some(InputKind::MouseAbs)
        );

        // Drag start (Phase::Down) focuses the canvas normally (may commit); subsequent drag
        // moves (Phase::Move) and release (Phase::Up) trigger zero view rebuilds.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.pointer_down(cx, cy);
        rt.frame(4.0 / 60.0);
        let rebuilds_after_down = rt.stats.rebuilds;
        rt.pointer_move(cx + 40.0, cy + 20.0);
        rt.frame(5.0 / 60.0);
        rt.pointer_move(cx + 75.0, cy + 35.0);
        rt.frame(6.0 / 60.0);
        rt.pointer_up(cx + 75.0, cy + 35.0);
        rt.frame(7.0 / 60.0);
        assert_eq!(
            rt.stats.rebuilds, rebuilds_after_down,
            "drag move and drag release must not trigger a full UI rebuild"
        );
        let drag_kinds: Vec<InputKind> = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .recorded_events()
            .into_iter()
            .map(|ev| ev.kind)
            .collect();
        assert!(drag_kinds.contains(&InputKind::MouseButton));
        assert!(drag_kinds.contains(&InputKind::MouseAbs));

        // Verify Rune's debug stale-view check finds zero stale-view warnings on live_only moves
        // during active interactive hover.
        rt.check_live_only(true);
        rt.pointer_move(cx - 25.0, cy + 15.0);
        rt.frame(0.5);
        assert!(
            rt.live_only_warnings().is_empty(),
            "expected no Rune live_only stale-view warnings in PicrOverlay mode, got: {:?}",
            rt.live_only_warnings()
        );
        rt.check_live_only(false);

        // Pausing control mounts devices-screen-cursor (ViewOnly/Paused policy) and restores
        // Cursor::Default on the canvas so the local pointer stays free for chrome.
        click(&mut rt, "devices-screen-toggle-control");
        assert!(rt.state.devices.screen_viewer.input_paused);
        assert!(
            rt.find("devices-screen-cursor").is_some(),
            "paused session must mount the remote cursor overlay"
        );
        rt.pointer_move(cx, cy);
        rt.frame(0.51);
        assert_eq!(rt.cursor(), Cursor::Default);

        // Resuming control + moving inside fit_rect returns to single native cursor.
        click(&mut rt, "devices-screen-toggle-control");
        rt.pointer_move(cx, cy);
        rt.frame(0.52);
        assert!(rt.find("devices-screen-cursor").is_none());
        assert_eq!(rt.cursor(), Cursor::Text);

        // EmbeddedInVideo hides native cursor inside fit_rect, never mounts an overlay, and
        // triggers zero rebuilds on pointer moves.
        rt.update(|s, _| {
            s.devices.screen_viewer.cursor_owner = CursorOwner::EmbeddedInVideo;
            s.devices.screen_viewer.cursor_visible = false;
        });
        rt.frame(0.54);
        assert!(
            rt.find("devices-screen-cursor").is_none(),
            "EmbeddedInVideo hides the local cursor overlay"
        );
        assert_eq!(
            rt.cursor(),
            Cursor::Hidden,
            "EmbeddedInVideo must hide native cursor inside fit_rect to prevent double cursors"
        );
        let rebuilds_embedded = rt.stats.rebuilds;
        rt.pointer_move(cx - 30.0, cy - 20.0);
        rt.frame(0.56);
        assert_eq!(
            rt.stats.rebuilds, rebuilds_embedded,
            "pointer move in EmbeddedInVideo mode must not trigger a full UI rebuild"
        );

        // Verify zero live_only stale-view warnings in EmbeddedInVideo mode as well.
        rt.check_live_only(true);
        rt.pointer_move(cx + 20.0, cy + 10.0);
        rt.frame(1.0);
        assert!(
            rt.live_only_warnings().is_empty(),
            "expected no Rune live_only stale-view warnings in EmbeddedInVideo mode, got: {:?}",
            rt.live_only_warnings()
        );
    }

    #[cfg(feature = "plugged-in-live")]
    #[test]
    fn host_picr_move_uses_live_offset_without_rebuild_while_glyph_visibility_owner_rebuild() {
        use plugged_in_protocol::{CursorOwner, CursorShape};
        use plugged_in_session::CursorUpdate;
        use rune::Cursor;

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.check_live_only(false);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let (cx, cy) = rt.find("devices-screen-canvas").expect("canvas center");

        // 1. Active interactive hover inside fit_rect: single-cursor rule binds native Cursor::*
        //    with devices-screen-cursor unmounted; shape changes rebuild, position updates do not.
        rt.pointer_move(cx, cy);
        rt.frame(2.0 / 60.0);
        assert!(rt.find("devices-screen-cursor").is_none());
        assert_eq!(rt.cursor(), Cursor::Default);

        rt.update_if(|s, _| {
            s.devices.screen_viewer.apply_host_cursor(
                CursorUpdate {
                    visible: true,
                    owner: CursorOwner::PicrOverlay,
                    shape: CursorShape::PointingHand,
                    norm_x: 0.5,
                    norm_y: 0.5,
                    ..CursorUpdate::default()
                },
                1_000,
            )
        });
        rt.frame(3.0 / 60.0);
        assert!(rt.find("devices-screen-cursor").is_none());
        assert_eq!(rt.cursor(), Cursor::Pointer);

        // Host physical mouse takeover past 150 ms idle hides native cursor and mounts overlay.
        let last_local_us = rt
            .state
            .devices
            .screen_viewer
            .host_takeover
            .last_local_move_us();
        rt.update_if(|s, _| {
            s.devices.screen_viewer.apply_host_cursor(
                CursorUpdate {
                    visible: true,
                    owner: CursorOwner::PicrOverlay,
                    shape: CursorShape::Arrow,
                    norm_x: 0.15,
                    norm_y: 0.20,
                    ..CursorUpdate::default()
                },
                last_local_us.saturating_add(250_000),
            )
        });
        rt.frame(4.0 / 60.0);
        assert!(
            rt.state.devices.screen_viewer.host_takeover.is_takeover(),
            "distant host PICR sample past idle hold must trigger takeover"
        );
        assert_eq!(
            rt.cursor(),
            Cursor::Hidden,
            "host takeover inside fit_rect must hide native cursor to prevent double cursors"
        );
        let before_pos = rt.find("devices-screen-cursor").expect("cursor mounted");
        let rebuilds = rt.stats.rebuilds;

        // 2. Position-only host PICR update during takeover: 0 view rebuilds, cursor moves via Live offset.
        rt.update_if(|s, _| {
            s.devices.screen_viewer.apply_host_cursor(
                CursorUpdate {
                    visible: true,
                    owner: CursorOwner::PicrOverlay,
                    shape: CursorShape::Arrow,
                    norm_x: 0.20,
                    norm_y: 0.80,
                    ..CursorUpdate::default()
                },
                last_local_us.saturating_add(300_000),
            )
        });
        rt.frame(5.0 / 60.0);
        assert_eq!(
            rt.stats.rebuilds, rebuilds,
            "position-only host PICR update must not trigger a full UI rebuild"
        );
        let moved_pos = rt.find("devices-screen-cursor").expect("cursor mounted");
        assert_ne!(
            moved_pos, before_pos,
            "Live cursor_offset must move devices-screen-cursor without rebuilding the view"
        );

        // Glyph shape change triggers a UI rebuild.
        rt.update_if(|s, _| {
            s.devices.screen_viewer.apply_host_cursor(
                CursorUpdate {
                    visible: true,
                    owner: CursorOwner::PicrOverlay,
                    shape: CursorShape::IBeam,
                    norm_x: 0.20,
                    norm_y: 0.80,
                    ..CursorUpdate::default()
                },
                last_local_us.saturating_add(350_000),
            )
        });
        rt.frame(6.0 / 60.0);
        assert!(
            rt.stats.rebuilds > rebuilds,
            "host cursor glyph change must trigger a full UI rebuild"
        );
        let rebuilds_after_glyph = rt.stats.rebuilds;

        // Owner switch to EmbeddedInVideo triggers a UI rebuild and unmounts cursor overlay.
        rt.update_if(|s, _| {
            s.devices.screen_viewer.apply_host_cursor(
                CursorUpdate::embedded_in_video(0),
                last_local_us.saturating_add(400_000),
            )
        });
        rt.frame(7.0 / 60.0);
        assert!(
            rt.stats.rebuilds > rebuilds_after_glyph,
            "host cursor owner change must trigger a full UI rebuild"
        );
        assert!(
            rt.find("devices-screen-cursor").is_none(),
            "EmbeddedInVideo must unmount devices-screen-cursor"
        );
    }

    #[test]
    fn screen_focus_view_shortcuts_stop_disconnect_and_navigation_restore_transparency() {
        use plugged_in_protocol::{InputKind, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let cmd_shift_f = KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        };
        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.on_key = Some(handle_global_shortcut);
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(rt.find("devices-screen-focus-toggle").is_some());
        assert!(rt.state.window_transparent);
        assert!(!rt.state.is_screen_focus_view_active());

        // 1. Cmd/Ctrl+Shift+F enters Focus View when canvas is not capturing remote keys.
        rt.key(cmd_shift_f.clone());
        rt.frame(0.0);
        assert!(rt.state.is_screen_focus_view_active());
        assert!(!rt.state.window_transparent);
        assert!(rt.find("sidebar").is_none());

        // 2. While the interactive canvas is focused, physical Escape goes to the remote host
        //    rather than exiting Focus View.
        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            rt.state.is_screen_focus_view_active(),
            "physical Escape while interactive canvas has focus must forward remotely, not exit Focus View"
        );
        let esc_ev = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .last_event()
            .expect("Escape forwarded to host");
        assert_eq!(esc_ev.kind, InputKind::KeyDown);
        assert_eq!(esc_ev.code, u16::from(hid::KEY_ESCAPE));

        // 2b. Plain Key::Escape through global shortcut must NOT exit Focus View while an
        //     interactive session is live. Because Focus View auto-entered Tier 2 KeyboardCaptured,
        //     first Ctrl+Opt+Escape releases capture to Tier 1, and second Ctrl+Opt+Escape exits
        //     Focus View cleanly.
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::KeyboardCaptured
        );
        rt.key(esc.clone());
        rt.frame(0.0);
        assert!(
            rt.state.is_screen_focus_view_active(),
            "plain Key::Escape must not exit Focus View while interactive session is live"
        );
        let ctrl_opt_esc = KeyEvent {
            key: Key::Escape,
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
        };
        rt.key(ctrl_opt_esc.clone());
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::Uncaptured,
            "first Ctrl+Opt+Escape must release Tier 2 keyboard capture"
        );
        assert!(
            rt.state.is_screen_focus_view_active(),
            "first Ctrl+Opt+Escape keeps Focus View active while releasing capture"
        );
        rt.key(ctrl_opt_esc);
        rt.frame(0.0);
        assert!(
            !rt.state.is_screen_focus_view_active(),
            "second Ctrl+Opt+Escape (when already uncaptured) must exit Focus View"
        );
        assert!(rt.state.window_transparent);
        // Re-enter Focus View (auto-entering Tier 2) and verify physical Ctrl+Opt+Escape while
        // canvas is focused releases capture first, then exits Focus View on the next chord,
        // without ever leaking KEY_ESCAPE to the host.
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::KeyboardCaptured
        );
        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let phys_ctrl_opt_esc = |pressed| PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
            pressed,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        };
        rt.physical_input(phys_ctrl_opt_esc(true));
        rt.physical_input(phys_ctrl_opt_esc(false));
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::Uncaptured
        );
        assert!(rt.state.is_screen_focus_view_active());
        rt.physical_input(phys_ctrl_opt_esc(true));
        rt.physical_input(phys_ctrl_opt_esc(false));
        rt.frame(0.0);
        assert!(!rt.state.is_screen_focus_view_active());
        assert!(
            !rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .iter()
                .any(|e| e.code == u16::from(hid::KEY_ESCAPE)),
            "Ctrl+Opt+Escape must not leak KEY_ESCAPE to the remote host"
        );
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());

        // 3. When remote input is paused, first Escape dismisses the pause toast and second
        //    Escape exits Focus View and restores transparency.
        click(&mut rt, "devices-screen-toggle-control");
        assert!(rt.state.devices.screen_viewer.input_paused);
        rt.key(esc.clone());
        rt.frame(0.0);
        assert_eq!(rt.state.toast, None);
        assert!(rt.state.is_screen_focus_view_active());
        rt.key(esc);
        rt.frame(0.0);
        assert!(!rt.state.is_screen_focus_view_active());
        assert!(rt.state.window_transparent);
        assert!(rt.find("sidebar").is_some());

        // 4. Navigating away from Devices via global shortcut restores transparency & clears focus_view.
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());
        assert!(!rt.state.window_transparent);
        rt.key(KeyEvent {
            key: Key::Command('2'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Machines);
        assert!(!rt.state.devices.screen_viewer.focus_view);
        assert!(rt.state.window_transparent);
        assert!(rt.find("sidebar").is_some());

        // Entering Focus View on a non-Devices section is a safe no-op.
        rt.key(cmd_shift_f);
        rt.frame(0.0);
        assert!(!rt.state.is_screen_focus_view_active());
        assert!(rt.state.window_transparent);

        // 5. Return to Devices, enter Focus View, and stop viewing: restores transparency & sidebar.
        click(&mut rt, "nav-devices");
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());
        assert!(!rt.state.window_transparent);
        click(&mut rt, "devices-screen-stop-viewing");
        assert!(!rt.state.devices.screen_viewer.active);
        assert!(!rt.state.devices.screen_viewer.focus_view);
        assert!(rt.state.window_transparent);
        assert!(rt.find("sidebar").is_some());

        // Entering Focus View with no active viewer is a safe no-op.
        rt.update(|s, tx| s.set_screen_focus_view(true, tx));
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.focus_view);
        assert!(rt.state.window_transparent);

        // 6. Peer disconnect while in Focus View restores transparency & sidebar.
        let mut rt_disc = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt_disc.frame(0.0);
        click(&mut rt_disc, "devices-screen-focus-toggle");
        assert!(!rt_disc.state.window_transparent);
        rt_disc.update(|s, tx| {
            s.devices
                .screen_viewer
                .reset(Some("Disconnected from remote screen host".into()));
            s.sync_screen_window_transparency(tx);
        });
        rt_disc.frame(0.0);
        assert!(!rt_disc.state.is_screen_focus_view_active());
        assert!(rt_disc.state.window_transparent);
        assert!(rt_disc.find("sidebar").is_some());

        // 7. Cancelling a connecting session while in Focus View restores transparency & sidebar.
        let mut rt_cancel = Runtime::new(
            AppState::scene_devices_starting(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt_cancel.frame(0.0);
        click(&mut rt_cancel, "devices-screen-focus-toggle");
        assert!(rt_cancel.state.is_screen_focus_view_active());
        assert!(!rt_cancel.state.window_transparent);
        click(&mut rt_cancel, "devices-screen-cancel");
        assert!(!rt_cancel.state.is_screen_focus_view_active());
        assert!(rt_cancel.state.window_transparent);
        assert!(rt_cancel.find("sidebar").is_some());
    }

    #[test]
    fn set_section_leaving_devices_flushes_input_prediction_and_transparency() {
        use plugged_in_protocol::{InputKind, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let default_prediction = format!(
            "{:?}",
            crate::screen_viewer::ScreenViewerState::default().prediction
        );
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);

        // Enter opaque Focus View and focus the interactive canvas.
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());
        assert!(!rt.state.window_transparent);
        assert!(rt.find("sidebar").is_none());

        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::ControlLeft,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .last_event()
                .map(|ev| (ev.kind, ev.code)),
            Some((InputKind::KeyDown, u16::from(hid::KEY_LEFT_CTRL)))
        );

        // Activate local cursor prediction before leaving Devices.
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.9, 0.8, 100);
        assert_ne!(
            format!("{:?}", rt.state.devices.screen_viewer.prediction),
            default_prediction,
            "predict_pointer must arm local cursor prediction hold"
        );

        let rel_before = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();
        rt.update(|s, tx| s.set_section(Section::Machines, tx));
        rt.frame(0.0);

        assert_eq!(rt.state.section, Section::Machines);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_before + 1,
            "leaving Devices via set_section must immediately dispatch ReleaseAll"
        );
        let last = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .last_event()
            .expect("ReleaseAll event");
        assert_eq!(last.kind, InputKind::ReleaseAll);
        assert_ne!(last.seq, 0);
        assert_eq!(
            format!("{:?}", rt.state.devices.screen_viewer.prediction),
            default_prediction,
            "leaving Devices via set_section must call finish_prediction()"
        );
        assert!(!rt.state.is_screen_focus_view_active());
        assert!(!rt.state.devices.screen_viewer.focus_view);
        assert!(
            rt.state.window_transparent,
            "leaving Focus View via set_section must restore window transparency"
        );
        assert!(rt.find("sidebar").is_some());
    }

    #[cfg(feature = "plugged-in-live")]
    #[test]
    fn set_section_leaving_devices_reconciles_deferred_host_cursor_prediction() {
        use plugged_in_protocol::{CursorOwner, InputKind};
        use plugged_in_session::CursorUpdate;

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);

        rt.update(|s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            sv.predict_pointer(0.9, 0.8, 100);
            let _rebuild = sv.apply_host_cursor(
                CursorUpdate {
                    visible: true,
                    owner: CursorOwner::PicrOverlay,
                    norm_x: 0.2,
                    norm_y: 0.3,
                    ..CursorUpdate::default()
                },
                150,
            );
        });
        assert!((rt.state.devices.screen_viewer.cursor_x - 0.9).abs() < 0.001);
        assert!((rt.state.devices.screen_viewer.cursor_y - 0.8).abs() < 0.001);

        rt.update(|s, tx| s.set_section(Section::Overview, tx));
        rt.frame(0.0);

        let sv = &mut rt.state.devices.screen_viewer;
        assert!((sv.cursor_x - 0.2).abs() < 0.001);
        assert!((sv.cursor_y - 0.3).abs() < 0.001);
        assert_eq!(sv.cursor_offset.get(), sv.cursor_overlay_origin());
        assert!(!sv.finish_prediction());
        assert_eq!(
            sv.input_sink.last_event().map(|ev| ev.kind),
            Some(InputKind::ReleaseAll)
        );
    }

    #[test]
    fn intercepted_hotkeys_and_window_focus_loss_dispatch_release_all() {
        use plugged_in_protocol::{InputKind, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let default_prediction = format!(
            "{:?}",
            crate::screen_viewer::ScreenViewerState::default().prediction
        );
        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.on_key = Some(handle_global_shortcut);
        rt.frame(0.0);
        rt.frame(0.0);

        // 1. Intercepted Cmd/Ctrl+Shift+F while interactive canvas is focused flushes ReleaseAll
        //    (clearing held modifiers & prediction) before toggling Focus View, without leaking F.
        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let primary_key = if cfg!(target_os = "macos") {
            PhysicalKeyCode::SuperLeft
        } else {
            PhysicalKeyCode::ControlLeft
        };
        let primary_mods = Mods {
            cmd: true,
            ctrl: !cfg!(target_os = "macos"),
            logo: cfg!(target_os = "macos"),
            ..Mods::default()
        };
        rt.physical_input(PhysicalInput::Key {
            key: primary_key,
            mods: primary_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        let shift_mods = Mods {
            shift: true,
            ..primary_mods
        };
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::ShiftLeft,
            mods: shift_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.85, 0.75, 1_000);
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyF,
            mods: shift_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);

        assert!(rt.state.is_screen_focus_view_active());
        assert!(!rt.state.window_transparent);
        let rel_after_intercept = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();

        // 1b. Releasing primary modifier first while F repeats, then releasing F, must NEVER
        //     leak KeyDown(F)/KeyUp(F) or spam ReleaseAll.
        rt.physical_input(PhysicalInput::Key {
            key: primary_key,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            pressed: false,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyF,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: true,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyF,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
            pressed: false,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        // 1c. Pressing KeyC while modifiers are still quarantined after ReleaseAll must NOT
        //     forward a plain KeyC to the host.
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyC,
            mods: primary_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);

        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert!(
            !events.iter().any(|ev| ev.code == u16::from(hid::KEY_F)),
            "intercepted Focus View chord (including repeats and release) must never forward KEY_F"
        );
        assert!(
            !events.iter().any(|ev| ev.code == u16::from(hid::KEY_C)),
            "quarantined post-shortcut chord must not forward plain KEY_C"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_after_intercept,
            "chord repeats must not spam redundant ReleaseAll bursts"
        );
        let last = events.last().expect("ReleaseAll after intercepted hotkey");
        assert_eq!(last.kind, InputKind::ReleaseAll);
        assert_ne!(last.seq, 0);
        assert_eq!(
            format!("{:?}", rt.state.devices.screen_viewer.prediction),
            default_prediction
        );

        // Once modifiers clear, ordinary keys resume forwarding cleanly.
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyC,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .iter()
                .any(|ev| ev.kind == InputKind::KeyDown && ev.code == u16::from(hid::KEY_C)),
            "ordinary key forwarding must resume after modifiers clear"
        );

        // 2. While Tier 2 KeyboardCaptured (entered via Focus View), Cmd/Ctrl+R is suppressed
        //    locally; after releasing capture via Ctrl+Opt+Escape, local Cmd/Ctrl+R runs and
        //    flushes ReleaseAll.
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::KeyboardCaptured
        );
        let rel_while_captured = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();
        rt.key(KeyEvent {
            key: Key::Command('r'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_while_captured,
            "Cmd/Ctrl+R must be suppressed locally while Tier 2 KeyboardCaptured is active"
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            plugged_in_desktop_surface::capture::CaptureTier::Uncaptured
        );
        let rel_before_cmd_r = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();
        rt.key(KeyEvent {
            key: Key::Command('r'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_before_cmd_r + 1,
            "intercepted Cmd/Ctrl+R when uncaptured must flush ReleaseAll"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .last_event()
                .map(|ev| ev.kind),
            Some(InputKind::ReleaseAll)
        );

        // 3. Native window blur/unfocus dispatches ReleaseAll and clears prediction even when a
        //    non-canvas button holds in-window focus.
        rt.update(|_s, tx| tx.focus("devices-screen-focus-toggle", false));
        rt.frame(0.0);
        rt.window_focus(true);
        rt.frame(0.0);
        rt.state
            .devices
            .screen_viewer
            .predict_pointer(0.25, 0.35, 2_000);
        assert_ne!(
            format!("{:?}", rt.state.devices.screen_viewer.prediction),
            default_prediction
        );
        let rel_before_blur = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .release_all_count();
        rt.window_focus(false);
        rt.frame(0.0);
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            rel_before_blur + 1,
            "window focus loss must unconditionally dispatch ReleaseAll"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .last_event()
                .map(|ev| ev.kind),
            Some(InputKind::ReleaseAll)
        );
        assert_eq!(
            format!("{:?}", rt.state.devices.screen_viewer.prediction),
            default_prediction
        );

        // 4. View-only sessions never emit ReleaseAll on blur, Focus View, or section switch.
        let mut vo_state = AppState::scene_devices_screen();
        vo_state.devices.screen_viewer.allow_input = false;
        let mut vo = Runtime::new(
            vo_state,
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        vo.frame(0.0);
        vo.window_focus(true);
        vo.frame(0.0);
        vo.window_focus(false);
        vo.frame(0.0);
        vo.update(|s, tx| s.set_screen_focus_view(true, tx));
        vo.frame(0.0);
        vo.update(|s, tx| s.set_section(Section::Overview, tx));
        vo.frame(0.0);
        assert_eq!(
            vo.state
                .devices
                .screen_viewer
                .input_sink
                .release_all_count(),
            0
        );
    }

    #[test]
    fn wheel_letterbox_passthrough_and_first_wheel_mouse_abs_sync() {
        use plugged_in_protocol::InputKind;
        use rune::{GesturePhase, WheelEvent};

        let mut state = AppState::scene_devices_screen();
        state.devices.active_screen_session = None;
        // Use a square 1000x1000 stream inside a wide 1440x560 window so pillarbox bars exist.
        state.devices.screen_viewer.width = 1000;
        state.devices.screen_viewer.height = 1000;
        let mut rt = Runtime::new(state, view, (1440.0, 560.0), Env::new(true, 2.0));
        for _ in 0..3 {
            rt.frame(0.0);
        }

        let ([cx, cy, cw, ch], _) = rt
            .presented("devices-screen-canvas")
            .expect("devices-screen-canvas rect");
        let fitted = crate::screen_input::fit_rect(cw, ch, 1000, 1000);
        assert!(
            fitted.x > 20.0,
            "expected left pillarbox bar > 20 pt, got fitted={fitted:?} in canvas={cw}x{ch}"
        );

        // 1. Embedded card mode: wheel on left pillarbox bar returns false (passes through to scroll pane).
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.wheel_event(
            WheelEvent::new(0.0, -40.0)
                .at(cx + 5.0, cy + ch * 0.5)
                .precise(false)
                .ticks(Some(-1.0)),
        );
        // Advance clock past Rune's scroll-burst lock so the next wheel starts a fresh gesture.
        rt.frame(1.0);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty(),
            "embedded letterbox/pillarbox wheel must pass through without forwarding"
        );

        // 2. First wheel inside fit_rect with no prior pointer move prepends MouseAbs sync.
        let ([cx2, cy2, cw2, ch2], _) = rt
            .presented("devices-screen-canvas")
            .expect("devices-screen-canvas rect after scroll");
        let fitted2 = crate::screen_input::fit_rect(cw2, ch2, 1000, 1000);
        assert_eq!(rt.state.devices.screen_viewer.last_synced_abs, None);
        rt.wheel_event(
            WheelEvent::new(0.0, -40.0)
                .at(
                    cx2 + fitted2.x + fitted2.w * 0.5,
                    cy2 + fitted2.y + fitted2.h * 0.5,
                )
                .precise(false)
                .ticks(Some(-1.0)),
        );
        rt.frame(0.0);
        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            events.len(),
            2,
            "expected MouseAbs + ScrollDiscrete, got {events:?} (viewport={:?}, canvas={cx2},{cy2} {cw2}x{ch2})",
            rt.state.devices.screen_viewer.viewport_size
        );
        assert_eq!(events[0].kind, InputKind::MouseAbs);
        assert_eq!(events[1].kind, InputKind::ScrollDiscrete);
        assert_eq!(events[1].val_b, -120);
        assert!(rt.state.devices.screen_viewer.last_synced_abs.is_some());

        // 3. In Focus View, wheel on pillarbox bars stays captured and forwards ScrollContinuous.
        click(&mut rt, "devices-screen-focus-toggle");
        assert!(rt.state.is_screen_focus_view_active());
        rt.frame(0.0);
        let ([fx, fy, _fw, fh], _) = rt
            .presented("devices-screen-canvas")
            .expect("focus-view canvas rect");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.wheel_event(
            WheelEvent::new(0.0, -10.0)
                .at(fx + 5.0, fy + fh * 0.5)
                .precise(true)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        let focus_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(focus_events.len(), 1);
        assert_eq!(focus_events[0].kind, InputKind::ScrollContinuous);
    }

    #[test]
    fn keyboard_translator_toolbar_profile_switcher_super_button_and_modifier_reconcile() {
        use plugged_in_protocol::{InputKind, KeyboardProfile, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1600.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);

        // Start in MacToLinux explicitly so the test is deterministic on both macOS and Linux CI.
        rt.update(|s, _| {
            s.devices
                .screen_viewer
                .set_keyboard_profile(KeyboardProfile::MacToLinux);
        });
        rt.frame(0.0);
        assert!(rt.a11y_json().contains("Mac → Linux"));

        // 1. In MacToLinux, Cmd+C translates to LeftCtrl+C, and PhysicalInput::Modifiers
        //    never releases virtual LeftCtrl while physical Cmd is still held, then releases
        //    virtual LeftCtrl cleanly when physical Cmd drops.
        click(&mut rt, "devices-screen-canvas");
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let cmd_mods = Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        };
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::SuperLeft,
            mods: cmd_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyC,
            mods: cmd_mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        let down_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            down_events
                .iter()
                .map(|e| (e.kind, e.code))
                .collect::<Vec<_>>(),
            vec![
                (InputKind::KeyDown, u16::from(hid::KEY_LEFT_CTRL)),
                (InputKind::KeyDown, u16::from(hid::KEY_C)),
            ]
        );

        // OS reports mods with logo=true, ctrl=false -> must NOT release virtual LeftCtrl!
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Modifiers(cmd_mods));
        rt.frame(0.0);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty(),
            "Modifiers(cmd/logo held, ctrl=false) must never release virtual LeftCtrl"
        );

        // Release C, then drop Cmd via Modifiers(empty) (simulating missed KeyUp from macOS):
        // must reconcile physical KEY_LEFT_GUI through key_translator and release virtual LeftCtrl.
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyC,
            mods: cmd_mods,
            pressed: false,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
        rt.frame(0.0);
        let up_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            up_events
                .iter()
                .map(|e| (e.kind, e.code))
                .collect::<Vec<_>>(),
            vec![
                (InputKind::KeyUp, u16::from(hid::KEY_C)),
                (InputKind::KeyUp, u16::from(hid::KEY_LEFT_CTRL)),
            ]
        );
        assert!(
            rt.state
                .devices
                .screen_viewer
                .key_translator
                .virtual_held()
                .is_empty()
        );

        // 2. Toolbar profile switcher cycles Mac -> Linux -> Terminal ⌘C -> 1:1 Gaming -> Mac -> Linux.
        click(&mut rt, "devices-screen-keyboard-profile");
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::MacToLinuxTerminalCopy
        );
        click(&mut rt, "devices-screen-keyboard-profile");
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::Physical
        );
        click(&mut rt, "devices-screen-keyboard-profile");
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::MacToLinux
        );

        // 3. Activities (Super) toolbar button sends LeftGui KeyDown + KeyUp.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        click(&mut rt, "devices-screen-send-super");
        let super_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            super_events
                .iter()
                .map(|e| (e.kind, e.code))
                .collect::<Vec<_>>(),
            vec![
                (InputKind::KeyDown, u16::from(hid::KEY_LEFT_GUI)),
                (InputKind::KeyUp, u16::from(hid::KEY_LEFT_GUI)),
            ]
        );
    }

    #[test]
    fn tier2_capture_suppresses_local_shortcuts_and_ctrl_opt_esc_releases_cleanly() {
        use plugged_in_desktop_surface::capture::CaptureTier;
        use plugged_in_protocol::{InputKind, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.poll = Some(AppState::poll_screen_viewer_capture);
        rt.on_key = Some(handle_global_shortcut);
        rt.frame(0.0);
        rt.frame(0.0);

        // Toolbar capture buttons exist in interactive session.
        assert!(rt.find("devices-screen-capture-keyboard").is_some());
        assert!(rt.find("devices-screen-pointer-lock").is_some());
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::Uncaptured
        );

        // Enter Tier 2 via Ctrl+Opt+K -> mounts capture HUD pill and suppresses all local shortcuts.
        rt.key(KeyEvent {
            key: Key::Text("k".into()),
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::KeyboardCaptured
        );
        assert!(rt.find("devices-screen-capture-hud-pill").is_some());

        // Suppress Cmd+1..9, Cmd+,, Cmd+R, Cmd+K, Cmd+Shift+F, plain Escape locally.
        for ev in [
            KeyEvent {
                key: Key::Command('1'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command('2'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command(','),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command('r'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command('k'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command('f'),
                mods: Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ] {
            rt.key(ev);
            rt.frame(0.0);
            assert_eq!(rt.state.section, Section::Devices);
            assert!(!rt.state.is_screen_focus_view_active());
            assert_eq!(
                rt.state.devices.screen_viewer.capture.tier(),
                CaptureTier::KeyboardCaptured
            );
        }

        // Ctrl+Opt+Shift+Escape alias releases Tier 2 -> Uncaptured with ReleaseAll and HUD pill;
        // while remote cursor stays hidden, auto-lock stays suppressed across subsequent poll frames.
        rt.state.devices.screen_viewer.cursor_visible = false;
        rt.state.devices.screen_viewer.cursor_shape = plugged_in_protocol::CursorShape::Hidden;
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods {
                ctrl: true,
                alt: true,
                shift: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::Uncaptured
        );
        assert!(
            rt.state
                .devices
                .screen_viewer
                .capture
                .auto_lock
                .is_suppressed()
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .capture
                .hud_message(plugged_in_media::now_monotonic_us()),
            Some(crate::screen_viewer::capture::HUD_INPUT_RELEASED)
        );
        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert!(events.iter().any(|e| e.kind == InputKind::ReleaseAll));
        assert!(
            !events.iter().any(|e| e.code == u16::from(hid::KEY_ESCAPE)),
            "⌃⌥⇧Esc release chord must never forward KEY_ESCAPE to remote"
        );
    }

    #[test]
    fn tier3_pointer_lock_passes_plain_escape_switches_physical_profile_and_restores_on_release() {
        use plugged_in_desktop_surface::capture::{CaptureTier, HUD_POINTER_LOCKED};
        use plugged_in_desktop_surface::cursor::CanvasCursorKind;
        use plugged_in_protocol::{InputKind, KeyboardProfile, hid};
        use rune::{PhysicalInput, PhysicalKeyCode};

        let mut rt = Runtime::new(
            AppState::scene_devices_screen(),
            view,
            (METRICS.window_w, 1200.0),
            Env::new(true, 2.0),
        );
        rt.poll = Some(AppState::poll_screen_viewer_capture);
        rt.on_key = Some(handle_global_shortcut);
        rt.update(|s, _tx| {
            s.devices
                .screen_viewer
                .set_keyboard_profile(KeyboardProfile::MacToLinux);
        });
        rt.frame(0.0);
        rt.frame(0.0);

        // Hold Cmd+A in MacToLinux before entering Tier 3 so we verify clean profile flush.
        click(&mut rt, "devices-screen-canvas");
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::SuperLeft,
            mods: Mods {
                cmd: true,
                logo: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::KeyA,
            mods: Mods {
                cmd: true,
                logo: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);

        // Enter Tier 3 FPS Pointer Lock via toolbar button.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        click(&mut rt, "devices-screen-pointer-lock");
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::PointerLocked
        );
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::Physical,
            "entering Tier 3 with auto_physical_keys_on_lock must switch to Physical"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .capture
                .saved_profile_before_lock,
            Some(KeyboardProfile::MacToLinux)
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .viewer_cursor_decision()
                .canvas_cursor,
            CanvasCursorKind::Hidden
        );
        assert!(
            !rt.state
                .devices
                .screen_viewer
                .viewer_cursor_decision()
                .mount_remote_overlay
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .capture
                .hud_message(plugged_in_media::now_monotonic_us()),
            Some(HUD_POINTER_LOCKED)
        );

        // Plain Escape passes straight through to the remote game without exiting Tier 3!
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods::default(),
            pressed: false,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::PointerLocked,
            "plain Escape must NOT release Tier 3 FPS pointer lock"
        );
        let esc_events: Vec<_> = rt
            .state
            .devices
            .screen_viewer
            .input_sink
            .recorded_events()
            .into_iter()
            .filter(|e| e.code == u16::from(hid::KEY_ESCAPE))
            .map(|e| e.kind)
            .collect();
        assert_eq!(esc_events, vec![InputKind::KeyDown, InputKind::KeyUp]);

        // Ctrl+Opt+Escape releases Tier 3 -> Uncaptured and restores MacToLinux profile!
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.physical_input(PhysicalInput::Key {
            key: PhysicalKeyCode::Escape,
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::Uncaptured
        );
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::MacToLinux,
            "exiting Tier 3 must restore the pre-lock keyboard profile"
        );
        assert_eq!(
            rt.state
                .devices
                .screen_viewer
                .capture
                .saved_profile_before_lock,
            None
        );
        let release_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert!(
            release_events
                .iter()
                .any(|e| e.kind == InputKind::ReleaseAll)
        );
        assert!(
            !release_events
                .iter()
                .any(|e| e.code == u16::from(hid::KEY_ESCAPE))
        );

        // Re-enter Tier 3 via Ctrl+Opt+M, then window blur must forcibly release capture & restore profile.
        rt.key(KeyEvent {
            key: Key::Text("m".into()),
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::PointerLocked
        );
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::Physical
        );
        rt.window_focus(false);
        rt.frame(0.0);
        assert_eq!(
            rt.state.devices.screen_viewer.capture.tier(),
            CaptureTier::Uncaptured
        );
        assert!(!rt.state.devices.screen_viewer.capture.window_is_focused);
        assert_eq!(
            rt.state.devices.screen_viewer.key_translator.profile(),
            KeyboardProfile::MacToLinux
        );
    }
}

#[cfg(test)]
mod qa_fixes_tests;
#[cfg(test)]
mod rune_adoption_tests;

//! Interactive remote-control controls and canvas event handlers for the embedded
//! zero-copy screen viewer (`devices-screen-canvas`).

use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::{InputKind, hid};
use rune::{
    Drag, El, Mods, Phase, PhysicalInput, PhysicalKeyCode, PointerButton, PointerEvent,
    PointerMode, Tx,
};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::FederatedDevicePeer;
use crate::screen_input::{
    ScreenInputSink, keycode_to_hid, local_to_stream_norm, pointer_button_code,
};
use crate::screen_viewer::capture::{
    ForcedCaptureExit, is_ctrl_opt_chord, is_modifier_hid, matches_release_chord,
};
use crate::screen_viewer::{ScreenViewerPhase, ScreenViewerState, source_mode_label};
use crate::state::AppState;
use crate::theme::Paint;
use crate::ui::devices_screen_input_gestures::{handle_canvas_magnify, handle_canvas_wheel};
use crate::ui::shared::{neutral_badge, status_pill};

/// Returns true when starting a screen session to `peer` should request interactive control.
#[must_use]
pub(crate) fn should_request_interactive(state: &AppState, peer: &FederatedDevicePeer) -> bool {
    state.devices.screen_interactive_requested
        && (peer.supports_input_sink() || state.devices.scene_preview)
}

/// Dispatches a live screen start through `send`, cancelling any preceding attempt first.
pub(crate) fn dispatch_screen_start_live(
    s: &mut AppState,
    peer_id: &str,
    peer_name: &str,
    source_mode: &str,
    allow_input: bool,
    mut send: impl FnMut(BackendCommand),
) {
    let lockdown = &s.devices.custody.lockdown;
    if s.devices.screen_busy || lockdown.locked || lockdown.busy {
        return;
    }
    if let Some(previous) = &s.devices.screen_viewer.attempt {
        previous.cancel();
        send(BackendCommand::DeviceScreenCancel(previous.clone()));
    }
    let peer_os = s
        .devices
        .federated_peers
        .iter()
        .find(|p| p.daemon == peer_id)
        .map(|p| p.os.clone());
    s.devices.screen_busy = true;
    let attempt = s.devices.screen_viewer.begin_connecting(
        peer_id.to_owned(),
        peer_name.to_owned(),
        source_mode.to_owned(),
        allow_input,
    );
    s.devices
        .screen_viewer
        .apply_default_keyboard_profile(peer_os.as_deref());
    // Warm VideoToolbox once with a local test frame while the worker requests the grant.
    #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
    plugged_in_media::prewarm_platform_decoder_async();
    send(BackendCommand::DeviceScreenStart {
        peer: peer_id.to_owned(),
        peer_label: peer_name.to_owned(),
        attempt,
    });
    s.set_toast(format!(
        "Opening {} from {peer_name}...",
        source_mode_label(source_mode)
    ));
}

/// Starts (or restarts) a remote screen session in live or `scene_preview` mode.
pub(crate) fn dispatch_screen_start(
    s: &mut AppState,
    peer_id: &str,
    peer_name: &str,
    source_mode: &str,
    allow_input: bool,
) {
    let lockdown = &s.devices.custody.lockdown;
    if s.devices.screen_busy || lockdown.locked || lockdown.busy {
        return;
    }
    if let Some(worker) = s.backend.clone() {
        dispatch_screen_start_live(s, peer_id, peer_name, source_mode, allow_input, |cmd| {
            let _sent = worker.send(cmd);
        });
    } else if s.devices.scene_preview {
        let peer_os = s
            .devices
            .federated_peers
            .iter()
            .find(|p| p.daemon == peer_id)
            .map(|p| p.os.clone());
        let sv = &mut s.devices.screen_viewer;
        let same_or_first_peer =
            sv.peer_daemon.is_none() || sv.peer_daemon.as_deref() == Some(peer_id);
        if !same_or_first_peer {
            sv.keyboard_profile_override = None;
        }
        sv.active = true;
        sv.connecting = false;
        sv.phase = ScreenViewerPhase::Live;
        sv.last_reconnect_target = None;
        sv.session_id = Some(format!("screen-preview-{peer_id}"));
        sv.peer_daemon = Some(peer_id.to_owned());
        sv.peer_label = peer_name.to_owned();
        sv.source_mode = source_mode.to_owned();
        sv.allow_input = allow_input;
        sv.input_paused = false;
        sv.input_sink = ScreenInputSink::new();
        sv.last_synced_abs = None;
        sv.pinch_active = false;
        sv.pointer_in_video_rect = false;
        sv.host_takeover.reset();
        let _ = sv.exit_capture_forced(ForcedCaptureExit::Disconnect, None);
        sv.apply_default_keyboard_profile(peer_os.as_deref());
        sv.status_label = sv.phase.status_label();
        sv.transport_label = "Direct LAN".into();
        sv.width = 1920;
        sv.height = 1080;
        sv.sync_cursor_offset();
        sv.fps = 60.0;
        sv.bitrate_mbps = 14.8;
        sv.rtt_ms = Some(1.4);
        sv.zero_copy = true;
        sv.frames_rendered = 60;
        sv.error = None;
        s.set_toast(format!(
            "Viewing {} on {peer_name} (preview)",
            source_mode_label(source_mode)
        ));
    }
}

/// Compact pre-start toggle button switching new screen sessions between Interactive and View-Only.
#[must_use]
pub(crate) fn screen_mode_request_toggle(state: &AppState, p: Paint) -> El {
    super::shared::labelled_switch(
        "devices-screen-request-interactive-toggle",
        "Request mouse and keyboard control",
        state.devices.screen_interactive_requested,
        false,
        |s| {
            s.devices.screen_interactive_requested = !s.devices.screen_interactive_requested;
            s.set_toast(if s.devices.screen_interactive_requested {
                "New sessions will request mouse and keyboard control"
            } else {
                "New sessions will open view-only"
            });
        },
        p,
    )
}

/// Live header button inside `screen_viewer_card` to pause/resume interactive control or upgrade
/// a view-only session by cleanly restarting it with `allow_input: true`.
#[must_use]
pub(crate) fn screen_control_header_button(state: &AppState, p: Paint) -> El {
    let sv = &state.devices.screen_viewer;
    let owner = sv.attempt_id();
    if sv.allow_input {
        let paused = sv.input_paused;
        let text_label = if paused {
            "Resume Control"
        } else {
            "Pause Control"
        };
        let a11y_label = if paused {
            "Control: Paused — resume remote keyboard and mouse control"
        } else {
            "Control: On — pause remote keyboard and mouse control"
        };
        Button::new(text_label)
            .variant(if paused {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Contrast
            })
            .disabled(sv.connecting)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.devices.screen_viewer.attempt_id() != owner {
                    return;
                }
                if paused {
                    s.devices.screen_viewer.set_input_paused(false);
                    tx.focus("devices-screen-canvas", false);
                    s.set_toast("Remote control resumed");
                } else {
                    s.devices.screen_viewer.set_input_paused(true);
                    tx.set_pointer_mode(PointerMode::FREE);
                    s.set_toast("Remote control paused");
                }
            })
            .build(p.k)
            .key("devices-screen-toggle-control")
            .label(a11y_label)
    } else {
        let peer_id = sv.peer_daemon.clone();
        let peer_name = sv.peer_label.clone();
        let source_mode = sv.source_mode.clone();
        let disabled = state.devices.screen_busy || sv.connecting || peer_id.is_none();
        Button::new("Enable Control")
            .variant(ButtonVariant::Neutral)
            .disabled(disabled)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.devices.screen_viewer.attempt_id() != owner {
                    return;
                }
                let Some(ref peer) = peer_id else {
                    return;
                };
                s.devices.screen_interactive_requested = true;
                dispatch_screen_start(s, peer, &peer_name, &source_mode, true);
                s.sync_screen_window_transparency(tx);
            })
            .build(p.k)
            .key("devices-screen-toggle-control")
            .label("Enable Control — restart screen session with interactive remote control")
    }
}

/// Status badge in the viewer telemetry strip reflecting live interactive state.
#[must_use]
pub(crate) fn control_status_badge(sv: &ScreenViewerState, p: Paint) -> El {
    let badge = if sv.can_send_input() {
        status_pill("Interactive", p.success_colors(), p)
    } else if matches!(sv.phase, ScreenViewerPhase::Reconnecting { .. }) && sv.allow_input {
        status_pill("Input Locked (Reconnecting)", p.warning_colors(), p)
    } else if sv.allow_input && sv.input_paused {
        status_pill("Control Paused", p.warning_colors(), p)
    } else {
        neutral_badge("View-Only", p)
    };
    badge.key("devices-screen-control-status")
}

fn is_local_focus_view_shortcut(key: PhysicalKeyCode, mods: Mods) -> bool {
    let local_cmd = if cfg!(target_os = "macos") {
        mods.cmd && !mods.ctrl
    } else {
        (mods.cmd || mods.ctrl) && !mods.logo
    };
    local_cmd && mods.shift && !mods.alt && key == PhysicalKeyCode::KeyF
}

fn has_any_mods(mods: Mods) -> bool {
    mods.cmd || mods.ctrl || mods.shift || mods.alt || mods.logo
}

fn swallow_local_chord(
    state: &mut AppState,
    key: PhysicalKeyCode,
    repeat: bool,
    tx: &mut Tx,
    action: impl FnOnce(&mut AppState, &mut Tx),
) -> bool {
    let is_repeat = repeat
        || tx.key_repeat()
        || state.devices.screen_viewer.swallowed_shortcut_key == Some(key);
    if !is_repeat {
        state.devices.screen_viewer.swallowed_shortcut_key = Some(key);
        state.devices.screen_viewer.shortcut_modifier_quarantine = true;
        action(state, tx);
    }
    true
}

fn handle_canvas_physical_input(state: &mut AppState, ev: &PhysicalInput, tx: &mut Tx) -> bool {
    match ev {
        PhysicalInput::FocusLost => {
            // Safety invariant: always exit capture, disable tap, free pointer mode, and send an
            // ungated ReleaseAll on FocusLost so held keys/buttons never stick on the host.
            let interactive =
                state.devices.screen_viewer.active && state.devices.screen_viewer.allow_input;
            let visual_changed = state
                .devices
                .screen_viewer
                .exit_capture_forced(ForcedCaptureExit::FocusLost, Some(tx));
            if !visual_changed {
                tx.live_only();
            }
            interactive
        }
        PhysicalInput::Key {
            key,
            pressed,
            repeat,
            mods,
            ..
        } => {
            if *pressed
                && matches_release_chord(*mods, *key == PhysicalKeyCode::Escape)
                && (state.devices.screen_viewer.capture.is_captured()
                    || state.is_screen_focus_view_active())
            {
                return swallow_local_chord(state, *key, *repeat, tx, |s, tx| {
                    let _ = s.handle_universal_release_chord(tx, now_monotonic_us());
                });
            }
            if !state.devices.screen_viewer.can_send_input() {
                return false;
            }
            if *pressed && is_ctrl_opt_chord(*mods) && *key == PhysicalKeyCode::KeyK {
                return swallow_local_chord(state, *key, *repeat, tx, |s, tx| {
                    let _ = s
                        .devices
                        .screen_viewer
                        .toggle_keyboard_capture(tx, now_monotonic_us());
                });
            }
            if *pressed && is_ctrl_opt_chord(*mods) && *key == PhysicalKeyCode::KeyM {
                return swallow_local_chord(state, *key, *repeat, tx, |s, tx| {
                    let _ = s
                        .devices
                        .screen_viewer
                        .toggle_pointer_lock(tx, now_monotonic_us());
                });
            }
            if *pressed
                && !state.devices.screen_viewer.capture.is_captured()
                && is_local_focus_view_shortcut(*key, *mods)
                && state.can_screen_focus_view()
            {
                let next_focus = !state.is_screen_focus_view_active();
                return swallow_local_chord(state, *key, *repeat, tx, |s, tx| {
                    s.set_screen_focus_view(next_focus, tx);
                });
            }
            if state.devices.screen_viewer.swallowed_shortcut_key == Some(*key) {
                if !*pressed {
                    state.devices.screen_viewer.swallowed_shortcut_key = None;
                }
                tx.live_only();
                return true;
            }
            if state.devices.screen_viewer.shortcut_modifier_quarantine {
                if !has_any_mods(*mods) {
                    state.devices.screen_viewer.shortcut_modifier_quarantine = false;
                } else {
                    tx.live_only();
                    return true;
                }
            }
            if let Some(hid_code) = keycode_to_hid(*key) {
                let sv = &mut state.devices.screen_viewer;
                if *pressed && !is_modifier_hid(hid_code) {
                    sv.capture.auto_lock.on_typing_key_down(now_monotonic_us());
                }
                let actions = sv.key_translator.on_key(hid_code, *pressed);
                let _emitted = sv.forward_key_actions(actions);
                tx.live_only();
                return true;
            }
            false
        }
        PhysicalInput::Modifiers(mods) => {
            if !has_any_mods(*mods) {
                state.devices.screen_viewer.shortcut_modifier_quarantine = false;
            }
            let sv = &mut state.devices.screen_viewer;
            if !sv.can_send_input() {
                return false;
            }
            // Reconcile dropped physical modifier KeyUp events strictly through `key_translator`
            // using `physical_held()`, never releasing virtual translated modifiers directly.
            let super_held = mods.logo || (cfg!(target_os = "macos") && mods.cmd);
            let modifier_checks = [
                (!mods.ctrl, [hid::KEY_LEFT_CTRL, hid::KEY_RIGHT_CTRL]),
                (!mods.shift, [hid::KEY_LEFT_SHIFT, hid::KEY_RIGHT_SHIFT]),
                (!mods.alt, [hid::KEY_LEFT_ALT, hid::KEY_RIGHT_ALT]),
                (!super_held, [hid::KEY_LEFT_GUI, hid::KEY_RIGHT_GUI]),
            ];
            let mut emitted = false;
            for (is_released, hids) in modifier_checks {
                if !is_released {
                    continue;
                }
                for mod_hid in hids {
                    if sv.key_translator.physical_held().contains(mod_hid) {
                        let actions = sv.key_translator.on_key(mod_hid, false);
                        if sv.forward_key_actions(actions) {
                            emitted = true;
                        }
                    }
                }
            }
            if emitted {
                tx.live_only();
            }
            false
        }
    }
}

fn handle_canvas_pointer_move(s: &mut AppState, pe: PointerEvent, tx: &mut Tx) {
    let sv = &mut s.devices.screen_viewer;
    if sv.capture.is_pointer_locked() {
        tx.live_only();
        return;
    }
    let in_rect_before = sv.pointer_in_video_rect;
    let takeover_before = sv.host_takeover.is_takeover();
    let mapped = local_to_stream_norm(
        pe.x,
        pe.y,
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    );
    sv.pointer_in_video_rect = mapped.is_some();
    if sv.can_send_input()
        && let Some((nx, ny, ax, ay)) = mapped
    {
        let now_us = plugged_in_media::now_monotonic_us();
        let _reclaimed = sv.host_takeover.on_local_move(nx, ny, now_us);
        sv.last_synced_abs = Some((ax, ay));
        sv.predict_pointer(nx, ny, now_us);
        let _sent = sv.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
    }
    // Rebuild only when entering/leaving the fitted video rect or reclaiming host takeover;
    // normal pointer moves stay `live_only()` with zero UI rebuilds.
    let cursor_state_flipped = sv.pointer_in_video_rect != in_rect_before
        || sv.host_takeover.is_takeover() != takeover_before;
    if !cursor_state_flipped {
        tx.live_only();
    }
}

fn handle_canvas_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    let sv = &mut s.devices.screen_viewer;
    let mount_changed = d.w > 1.0 && d.h > 1.0 && sv.set_viewport_size([d.w, d.h]);
    if !sv.can_send_input() || sv.capture.is_pointer_locked() {
        if !mount_changed {
            tx.live_only();
        }
        return;
    }
    let btn_code = pointer_button_code(tx.button());
    match d.phase {
        Phase::Down => {
            // Focus changes must commit normally (never `live_only`) so keyboard routing and the
            // accessibility tree stay accurate.
            tx.focus("devices-screen-canvas", false);
            if let Some((nx, ny, ax, ay)) = local_to_stream_norm(
                d.x,
                d.y,
                sv.viewport_size[0],
                sv.viewport_size[1],
                sv.width,
                sv.height,
            ) {
                let now_us = now_monotonic_us();
                sv.pointer_in_video_rect = true;
                sv.capture.auto_lock.on_pointer_click_in_video();
                let _reclaimed = sv.host_takeover.on_local_move(nx, ny, now_us);
                sv.last_synced_abs = Some((ax, ay));
                sv.predict_pointer(nx, ny, now_us);
                let _abs = sv.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
                let _btn = sv.send_input(InputKind::MouseButton, btn_code, 1, 0);
            }
        }
        Phase::Up => {
            let _btn = sv.send_input(InputKind::MouseButton, btn_code, 0, 0);
            if !mount_changed {
                tx.live_only();
            }
        }
        Phase::Move => {
            if !mount_changed {
                tx.live_only();
            }
        }
    }
}

/// Rune's `PINCH_WHEEL` divisor mapping pixel-precise Ctrl+scroll `dy` to `MagnifyEvent::delta`.
/// Attaches interactive focus, keyboard, pointer, multi-button drag, scroll, and pinch handlers to
/// `devices-screen-canvas` when the session allows input; leaves view-only canvases inert.
#[must_use]
pub(crate) fn attach_canvas_input_handlers(
    canvas: El,
    sv: &ScreenViewerState,
    p: Paint,
    immersive: bool,
) -> El {
    let border_color = if sv.can_send_input() {
        p.info_colors().border
    } else {
        p.border()
    };
    let canvas = canvas.border(1.0, border_color);
    if !sv.active || !sv.allow_input {
        return canvas;
    }
    // A drag or key callback retained by Rune must never target a replacement sink.
    let owner = sv.attempt_id();
    let current = move |s: &AppState| s.devices.screen_viewer.attempt_id() == owner;
    canvas
        .focusable(true)
        .pointer_buttons([
            PointerButton::Secondary,
            PointerButton::Middle,
            PointerButton::Back,
            PointerButton::Forward,
        ])
        .on_hover_change(move |s: &mut AppState, hovered, tx| {
            if !current(s) || hovered {
                tx.live_only();
                return;
            }
            let sv = &mut s.devices.screen_viewer;
            if sv.pointer_in_video_rect {
                let render_before = sv.viewer_cursor_render_key();
                sv.pointer_in_video_rect = false;
                if sv.viewer_cursor_render_key() == render_before {
                    tx.live_only();
                }
            } else {
                tx.live_only();
            }
        })
        .on_physical_input(move |s: &mut AppState, ev, tx| {
            current(s) && handle_canvas_physical_input(s, ev, tx)
        })
        .on_pointer_move_local(move |s: &mut AppState, pe, tx| {
            if current(s) {
                handle_canvas_pointer_move(s, pe, tx);
            } else {
                tx.live_only();
            }
        })
        .on_drag(move |s: &mut AppState, d, tx| {
            if current(s) {
                handle_canvas_drag(s, d, tx);
            } else {
                tx.live_only();
            }
        })
        .on_wheel(move |s: &mut AppState, w, tx| {
            current(s) && handle_canvas_wheel(s, w, immersive, tx)
        })
        .on_magnify(move |s: &mut AppState, m, tx| {
            current(s) && handle_canvas_magnify(s, m, immersive, tx)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::devices_screen_input_gestures::{
        MagnifyInput, PinchEncodeOutcome, PinchWireAction, encode_magnify_delta_q16,
        encode_magnify_event,
    };
    use plugged_in_desktop_surface::capture::PointerLockReason;
    use plugged_in_protocol::ScrollPhase;
    use rune::{Env, Runtime};
    use rune::{GesturePhase, MagnifyEvent};

    fn live_screen_runtime(stream_w: u32, stream_h: u32) -> (Runtime<AppState>, f32, f32) {
        let mut state = AppState::scene_devices_screen();
        state.devices.active_screen_session = None;
        state.devices.screen_viewer.width = stream_w;
        state.devices.screen_viewer.height = stream_h;
        let mut rt = Runtime::new(state, crate::ui::view, (1440.0, 900.0), Env::new(true, 2.0));
        for _ in 0..3 {
            rt.frame(0.0);
        }
        let ([cx, cy, cw, ch], _) = rt
            .presented("devices-screen-canvas")
            .expect("devices-screen-canvas rect");
        let fitted = crate::screen_input::fit_rect(cw, ch, stream_w, stream_h);
        (
            rt,
            cx + fitted.x + fitted.w * 0.5,
            cy + fitted.y + fitted.h * 0.5,
        )
    }

    #[test]
    fn pinch_sequence_encodes_phases_q16_deltas_and_skips_zero_moved() {
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let rebuilds = rt.stats.rebuilds;

        let sequence = [
            MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Began),
            MagnifyEvent::new(0.25)
                .at(cx, cy)
                .phase(GesturePhase::Moved),
            MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Moved),
            MagnifyEvent::new(-0.10)
                .at(cx, cy)
                .phase(GesturePhase::Moved),
            MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Ended),
        ];
        for ev in sequence {
            rt.magnify_event(ev);
            rt.frame(0.0);
        }

        assert_eq!(rt.stats.rebuilds, rebuilds, "pinch must stay live_only");
        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    16_384,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    -6_554,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Ended, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );
    }

    #[test]
    fn pinch_cancelled_and_non_finite_deltas_encode_safely() {
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(
            MagnifyEvent::new(f32::NAN)
                .at(cx, cy)
                .phase(GesturePhase::Began),
        );
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(f32::INFINITY)
                .at(cx, cy)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(f32::NEG_INFINITY)
                .at(cx, cy)
                .phase(GesturePhase::Ended)
                .cancelled(true),
        );
        rt.frame(0.0);

        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Cancelled, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );

        assert_eq!(encode_magnify_delta_q16(f32::NAN), 0);
        assert_eq!(encode_magnify_delta_q16(f32::INFINITY), 0);
        assert_eq!(encode_magnify_delta_q16(f32::NEG_INFINITY), 0);
        assert_eq!(encode_magnify_delta_q16(0.25), 16_384);
        assert_eq!(encode_magnify_delta_q16(-0.10), -6_554);
        assert_eq!(encode_magnify_delta_q16(f32::MAX), i32::MAX);
        assert_eq!(encode_magnify_delta_q16(f32::MIN), i32::MIN);
    }

    #[test]
    fn pinch_began_with_nonzero_delta_emits_began_zero_then_changed() {
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(
            MagnifyEvent::new(0.25)
                .at(cx, cy)
                .phase(GesturePhase::Began),
        );
        rt.frame(0.0);
        rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Ended));
        rt.frame(0.0);

        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    16_384,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Ended, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );
    }

    #[test]
    fn pinch_wheel_true_routes_ctrl_wheel_to_scroll_and_emits_no_gesture_pinch() {
        let outcome = encode_magnify_event(
            MagnifyInput {
                x: 640.0,
                y: 360.0,
                delta: 0.2,
                phase: GesturePhase::Moved,
                cancelled: false,
                wheel: true,
            },
            1280.0,
            720.0,
            1920,
            1080,
            None,
            false,
        );
        assert_eq!(outcome, PinchEncodeOutcome::Ignored);

        // Notched mouse wheel Ctrl+wheel via TestRuntime::pinch_wheel -> ScrollDiscrete (120).
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        assert!(rt.pinch_wheel(cx, cy, 40.0, Some(1.0)));
        rt.frame(0.0);

        let discrete = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            discrete
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![(InputKind::ScrollDiscrete, 0, 0, 120)],
            "notched Ctrl+wheel must emit ScrollDiscrete and zero GesturePinch: {discrete:?}"
        );

        // Pixel-precise Ctrl+trackpad scroll via TestRuntime::pinch_wheel -> ScrollContinuous.
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        assert!(rt.pinch_wheel(cx, cy, 25.0, None));
        rt.frame(0.0);

        let continuous = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            continuous
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![(
                InputKind::ScrollContinuous,
                ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                0,
                25 * 256,
            )],
            "precise Ctrl+wheel must emit ScrollContinuous and zero GesturePinch: {continuous:?}"
        );
    }

    #[test]
    fn pinch_view_only_paused_and_disconnected_emit_no_gesture_pinch() {
        for (label, mutate) in [
            (
                "view-only",
                Box::new(|s: &mut AppState| s.devices.screen_viewer.allow_input = false)
                    as Box<dyn FnOnce(&mut AppState)>,
            ),
            (
                "paused",
                Box::new(|s: &mut AppState| s.devices.screen_viewer.set_input_paused(true)),
            ),
            (
                "disconnected",
                Box::new(|s: &mut AppState| s.devices.screen_viewer.active = false),
            ),
        ] {
            let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
            rt.update(move |s, _| mutate(s));
            rt.frame(0.0);
            rt.state.devices.screen_viewer.input_sink.clear_recorded();

            rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Began));
            rt.frame(0.0);
            rt.magnify_event(
                MagnifyEvent::new(0.25)
                    .at(cx, cy)
                    .phase(GesturePhase::Moved),
            );
            rt.frame(0.0);
            rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Ended));
            rt.frame(0.0);

            let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
            assert!(
                events.is_empty(),
                "{label} must emit zero packets on pinch: {events:?}"
            );
        }
    }

    #[test]
    fn pinch_mouse_abs_presync_normal_vs_pointer_locked() {
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        rt.state.devices.screen_viewer.last_synced_abs = None;
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(
            MagnifyEvent::new(0.25)
                .at(cx, cy)
                .phase(GesturePhase::Began),
        );
        rt.frame(0.0);
        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0].kind, InputKind::MouseAbs);
        assert_eq!(events[1].kind, InputKind::GesturePinch);
        assert_eq!(
            events[1].code,
            ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None)
        );
        assert_eq!(events[1].val_a, 0);
        assert_eq!(events[1].val_b, 0);
        assert_eq!(events[2].kind, InputKind::GesturePinch);
        assert_eq!(
            events[2].code,
            ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None)
        );
        assert_eq!(events[2].val_a, 16_384);
        assert_eq!(events[2].val_b, 0);

        // Under pointer lock, skip MouseAbs pre-sync while still forwarding GesturePinch.
        rt.update(|s, tx| {
            assert!(s.devices.screen_viewer.enter_pointer_lock(
                PointerLockReason::Manual,
                tx,
                1_000,
            ));
        });
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.capture.is_pointer_locked());
        rt.state.devices.screen_viewer.last_synced_abs = None;
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(
            MagnifyEvent::new(-0.10)
                .at(cx, cy)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        let locked_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            locked_events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![(
                InputKind::GesturePinch,
                ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                -6_554,
                0,
            )]
        );
        assert_eq!(rt.state.devices.screen_viewer.last_synced_abs, None);
    }

    #[test]
    fn pinch_ended_and_cancelled_forward_after_drift_into_letterbox() {
        let began_outside = encode_magnify_event(
            MagnifyInput {
                x: 20.0,
                y: 500.0,
                delta: 0.0,
                phase: GesturePhase::Began,
                cancelled: false,
                wheel: false,
            },
            2000.0,
            1000.0,
            1920,
            1080,
            None,
            false,
        );
        assert_eq!(began_outside, PinchEncodeOutcome::Ignored);

        let moved_outside_idle = encode_magnify_event(
            MagnifyInput {
                x: 20.0,
                y: 500.0,
                delta: 0.25,
                phase: GesturePhase::Moved,
                cancelled: false,
                wheel: false,
            },
            2000.0,
            1000.0,
            1920,
            1080,
            Some((32_768, 32_768)),
            false,
        );
        assert_eq!(
            moved_outside_idle,
            PinchEncodeOutcome::Handled {
                actions: [None, None, None],
                count: 0,
                synced_abs: Some((32_768, 32_768)),
                next_pinch_active: false,
            }
        );

        // Active pinch drifting into letterbox stays consumed (count: 0) to keep gesture ownership.
        let moved_outside_active = encode_magnify_event(
            MagnifyInput {
                x: 20.0,
                y: 500.0,
                delta: 0.25,
                phase: GesturePhase::Moved,
                cancelled: false,
                wheel: false,
            },
            2000.0,
            1000.0,
            1920,
            1080,
            Some((32_768, 32_768)),
            true,
        );
        assert_eq!(
            moved_outside_active,
            PinchEncodeOutcome::Handled {
                actions: [None; 3],
                count: 0,
                synced_abs: Some((32_768, 32_768)),
                next_pinch_active: true,
            }
        );

        for (cancelled, expected_phase) in
            [(false, ScrollPhase::Ended), (true, ScrollPhase::Cancelled)]
        {
            let closing_outside = encode_magnify_event(
                MagnifyInput {
                    x: 20.0,
                    y: 500.0,
                    delta: 0.0,
                    phase: GesturePhase::Ended,
                    cancelled,
                    wheel: false,
                },
                2000.0,
                1000.0,
                1920,
                1080,
                Some((32_768, 32_768)),
                true,
            );
            assert_eq!(
                closing_outside,
                PinchEncodeOutcome::Handled {
                    actions: [
                        Some(PinchWireAction::GesturePinch {
                            packed_code: ScrollPhase::pack(expected_phase, ScrollPhase::None),
                            scale_delta_q16: 0,
                        }),
                        None,
                        None,
                    ],
                    count: 1,
                    synced_abs: Some((32_768, 32_768)),
                    next_pinch_active: false,
                }
            );
        }

        // End-to-end runtime check: Began(inside) -> Moved(outside) -> Moved(back inside) -> Ended(outside)
        let (mut rt, cx, cy) = live_screen_runtime(1000, 1000);
        let ([vx, vy, vw, vh], _) = rt
            .presented("devices-screen-canvas")
            .expect("devices-screen-canvas rect");
        let fitted = crate::screen_input::fit_rect(vw, vh, 1000, 1000);
        assert!(fitted.x > 20.0, "expected pillarbox bar: {fitted:?}");
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        let rebuilds = rt.stats.rebuilds;

        rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Began));
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.pinch_active);
        rt.magnify_event(
            MagnifyEvent::new(0.15)
                .at(vx + 5.0, vy + vh * 0.5)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.pinch_active);
        rt.magnify_event(
            MagnifyEvent::new(0.25)
                .at(cx, cy)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(0.0)
                .at(vx + 5.0, vy + vh * 0.5)
                .phase(GesturePhase::Ended),
        );
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.pinch_active);
        assert_eq!(
            rt.stats.rebuilds, rebuilds,
            "drift pinch must stay live_only"
        );

        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    16_384,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Ended, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );

        // Also verify Began(inside) -> Moved(outside) -> Cancelled(outside).
        rt.state.devices.screen_viewer.input_sink.clear_recorded();
        rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Began));
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(0.2)
                .at(vx + 5.0, vy + vh * 0.5)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(0.0)
                .at(vx + 5.0, vy + vh * 0.5)
                .phase(GesturePhase::Ended)
                .cancelled(true),
        );
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.pinch_active);

        let cancelled_events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(
            cancelled_events
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Cancelled, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );
    }

    #[test]
    fn pinch_gate_close_and_reopen_starts_fresh_began_on_moved() {
        let (mut rt, cx, cy) = live_screen_runtime(1000, 1000);
        let ([vx, vy, vw, vh], _) = rt
            .presented("devices-screen-canvas")
            .expect("devices-screen-canvas rect");
        let fitted = crate::screen_input::fit_rect(vw, vh, 1000, 1000);
        assert!(fitted.x > 20.0, "expected pillarbox bar: {fitted:?}");
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Began));
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.pinch_active);

        // Close gate mid-gesture (paused) and verify pinch_active clears.
        rt.update(|s, _| s.devices.screen_viewer.set_input_paused(true));
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.pinch_active);
        rt.state.devices.screen_viewer.input_sink.clear_recorded();

        rt.magnify_event(MagnifyEvent::new(0.1).at(cx, cy).phase(GesturePhase::Moved));
        rt.frame(0.0);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty()
        );
        assert!(!rt.state.devices.screen_viewer.pinch_active);

        // Reopen gate while fingers are outside the fitted video rect (pillarbox bar), then
        // re-enter: Rune must keep gesture ownership and emit a fresh Began(0) + Changed + Ended.
        rt.update(|s, _| s.devices.screen_viewer.set_input_paused(false));
        rt.frame(0.0);
        rt.magnify_event(
            MagnifyEvent::new(0.05)
                .at(vx + 5.0, vy + vh * 0.5)
                .phase(GesturePhase::Moved),
        );
        rt.frame(0.0);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .input_sink
                .recorded_events()
                .is_empty()
        );
        assert!(!rt.state.devices.screen_viewer.pinch_active);

        rt.magnify_event(MagnifyEvent::new(0.1).at(cx, cy).phase(GesturePhase::Moved));
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.pinch_active);
        rt.magnify_event(MagnifyEvent::new(0.0).at(cx, cy).phase(GesturePhase::Ended));
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.pinch_active);

        let events = rt.state.devices.screen_viewer.input_sink.recorded_events();
        assert_eq!(events.len(), 4, "{events:?}");
        assert_eq!(events[0].kind, InputKind::MouseAbs);
        assert_eq!(
            events[1..]
                .iter()
                .map(|e| (e.kind, e.code, e.val_a, e.val_b))
                .collect::<Vec<_>>(),
            vec![
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    0,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    6_554,
                    0,
                ),
                (
                    InputKind::GesturePinch,
                    ScrollPhase::pack(ScrollPhase::Ended, ScrollPhase::None),
                    0,
                    0,
                ),
            ]
        );
    }

    #[test]
    fn hover_leave_skips_rebuild_when_cursor_render_key_is_unchanged() {
        let (mut rt, cx, cy) = live_screen_runtime(1920, 1080);
        // Default Arrow cursor inside and outside fit_rect yields the same render key.
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        assert!(rt.state.devices.screen_viewer.pointer_in_video_rect);
        let rebuilds_before_leave = rt.stats.rebuilds;

        // Leave the window/canvas: pointer_in_video_rect clears, zero UI rebuilds.
        rt.pointer_move(-10.0, -10.0);
        rt.frame(0.0);
        assert!(!rt.state.devices.screen_viewer.pointer_in_video_rect);
        assert_eq!(
            rt.stats.rebuilds, rebuilds_before_leave,
            "hover leave with unchanged viewer_cursor_render_key must stay live_only"
        );
    }
}

//! Interactive remote-control controls and canvas event handlers for the embedded
//! zero-copy screen viewer (`devices-screen-canvas`).

use plugged_in_desktop_surface::wheel::{
    WheelEncodeOutcome, WheelGesturePhase, WheelInput, WheelRouting, WheelWireAction,
    encode_wheel_event,
};
use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::{InputKind, hid};
use rune::{
    Drag, El, GesturePhase, Mods, Phase, PhysicalInput, PhysicalKeyCode, PointerButton,
    PointerEvent, PointerMode, Tx, WheelEvent,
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

fn handle_canvas_wheel(s: &mut AppState, w: WheelEvent, immersive: bool, tx: &mut Tx) -> bool {
    if !s.devices.screen_viewer.can_send_input() {
        return false;
    }
    if s.devices.screen_viewer.capture.is_pointer_locked()
        && s.devices.screen_viewer.capture.tap_streaming_pointer()
    {
        tx.live_only();
        return true;
    }
    let pass_through_letterbox = !immersive && !s.is_screen_focus_view_active();
    let phase = match w.phase {
        GesturePhase::Began => WheelGesturePhase::Began,
        GesturePhase::Moved => WheelGesturePhase::Moved,
        GesturePhase::Ended => WheelGesturePhase::Ended,
    };
    let sv = &mut s.devices.screen_viewer;
    let outcome = encode_wheel_event(
        WheelInput {
            x: w.x,
            y: w.y,
            dx: w.dx,
            dy: w.dy,
            ticks: w.ticks,
            precise: w.precise,
            phase,
            momentum: w.momentum,
            cancelled: w.cancelled,
            is_linux_viewer: cfg!(target_os = "linux"),
        },
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
        sv.last_synced_abs,
        WheelRouting {
            pass_through_letterbox,
        },
    );
    match outcome {
        WheelEncodeOutcome::Ignored => false,
        WheelEncodeOutcome::Handled {
            actions,
            count,
            synced_abs,
        } => {
            tx.live_only();
            sv.last_synced_abs = synced_abs;
            for action in actions.into_iter().take(count).flatten() {
                match action {
                    WheelWireAction::MouseAbs { ax, ay } => {
                        if !sv.capture.is_pointer_locked() {
                            let _sent =
                                sv.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
                        }
                    }
                    WheelWireAction::ScrollContinuous {
                        packed_code,
                        dx,
                        dy,
                    } => {
                        let _sent = sv.send_input(InputKind::ScrollContinuous, packed_code, dx, dy);
                    }
                    WheelWireAction::ScrollDiscrete { dx, dy } => {
                        let _sent = sv.send_input(InputKind::ScrollDiscrete, 0, dx, dy);
                    }
                }
            }
            true
        }
    }
}

/// Attaches interactive focus, keyboard, pointer, multi-button drag, and scroll handlers to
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
                sv.pointer_in_video_rect = false;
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
}

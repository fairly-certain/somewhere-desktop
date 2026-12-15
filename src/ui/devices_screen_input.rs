//! Interactive remote-control controls and canvas event handlers for the embedded
//! zero-copy screen viewer (`devices-screen-canvas`).

use plugged_in_protocol::{InputKind, ScrollPhase};
use rune::{
    Drag, El, GesturePhase, Mods, Phase, PhysicalInput, PhysicalKeyCode, PointerButton,
    PointerEvent, Tx, WheelEvent,
};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::FederatedDevicePeer;
use crate::screen_input::{ScreenInputSink, keycode_to_hid, local_to_stream_norm};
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
    s.devices.screen_busy = true;
    let attempt = s.devices.screen_viewer.begin_connecting(
        peer_id.to_owned(),
        peer_name.to_owned(),
        source_mode.to_owned(),
        allow_input,
    );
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
        let sv = &mut s.devices.screen_viewer;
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
    let interactive = state.devices.screen_interactive_requested;
    let label = if interactive {
        "Request Control"
    } else {
        "View Only"
    };
    Button::new(label)
        .variant(if interactive {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .on_press(|s: &mut AppState| {
            s.devices.screen_interactive_requested = !s.devices.screen_interactive_requested;
            let msg = if s.devices.screen_interactive_requested {
                "New screen sessions will request interactive remote control"
            } else {
                "New screen sessions will open view-only"
            };
            s.set_toast(msg);
        })
        .build(p.k)
        .key("devices-screen-request-interactive-toggle")
        .label(format!(
            "New screens: {label}. Switch between viewing and requesting control"
        ))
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

const fn pointer_button_code(button: PointerButton) -> u16 {
    match button {
        PointerButton::Primary => 0,
        PointerButton::Secondary => 1,
        PointerButton::Middle => 2,
        PointerButton::Back => 3,
        PointerButton::Forward => 4,
        PointerButton::Other(n) => {
            if n > 15 {
                15
            } else {
                n
            }
        }
        _ => 0,
    }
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

fn handle_canvas_physical_input(state: &mut AppState, ev: &PhysicalInput, tx: &mut Tx) -> bool {
    match ev {
        PhysicalInput::FocusLost => {
            // Safety invariant: always send an ungated ReleaseAll on FocusLost (even if
            // `input_paused` was just toggled) so held keys/buttons never stick on the host.
            state.devices.screen_viewer.swallowed_shortcut_key = None;
            state.devices.screen_viewer.shortcut_modifier_quarantine = false;
            let consumed = state.flush_screen_viewer_input();
            tx.live_only();
            consumed
        }
        PhysicalInput::Key {
            key,
            pressed,
            repeat,
            mods,
            ..
        } => {
            if !state.devices.screen_viewer.can_send_input() {
                return false;
            }
            if *pressed
                && is_local_focus_view_shortcut(*key, *mods)
                && state.can_screen_focus_view()
            {
                let is_repeat = *repeat
                    || tx.key_repeat()
                    || state.devices.screen_viewer.swallowed_shortcut_key == Some(*key);
                if !is_repeat {
                    state.devices.screen_viewer.swallowed_shortcut_key = Some(*key);
                    state.devices.screen_viewer.shortcut_modifier_quarantine = true;
                    let next = !state.is_screen_focus_view_active();
                    state.set_screen_focus_view(next, tx);
                }
                return true;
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
                let kind = if *pressed {
                    InputKind::KeyDown
                } else {
                    InputKind::KeyUp
                };
                let val_a = i32::from(*pressed);
                let _sent =
                    state
                        .devices
                        .screen_viewer
                        .send_input(kind, u16::from(hid_code), val_a, 0);
                tx.live_only();
                return true;
            }
            false
        }
        PhysicalInput::Modifiers(mods) => {
            if !has_any_mods(*mods) {
                state.devices.screen_viewer.shortcut_modifier_quarantine = false;
            }
            false
        }
    }
}

fn handle_canvas_pointer_move(s: &mut AppState, pe: PointerEvent, tx: &mut Tx) {
    let sv = &mut s.devices.screen_viewer;
    if !sv.can_send_input() {
        tx.live_only();
        return;
    }
    if let Some((nx, ny, ax, ay)) = local_to_stream_norm(
        pe.x,
        pe.y,
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    ) {
        sv.predict_pointer(nx, ny, plugged_in_media::now_monotonic_us());
        let _sent = sv.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
    }
    // Cursor position updates land through `cursor_offset` (`Live<[f32; 2]>`) in `PicrOverlay`
    // mode and are a no-op on the UI tree in `EmbeddedInVideo` mode; glyph, visibility, owner,
    // focus, and control state are untouched here.
    tx.live_only();
}

fn handle_canvas_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    let sv = &mut s.devices.screen_viewer;
    let mount_changed = d.w > 1.0 && d.h > 1.0 && sv.set_viewport_size([d.w, d.h]);
    if !sv.can_send_input() {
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
                sv.predict_pointer(nx, ny, plugged_in_media::now_monotonic_us());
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

fn handle_canvas_wheel(s: &mut AppState, w: WheelEvent, tx: &mut Tx) -> bool {
    let sv = &s.devices.screen_viewer;
    if !sv.can_send_input() {
        return false;
    }
    tx.live_only();
    if w.precise {
        let phase = match w.phase {
            GesturePhase::Began => ScrollPhase::Began as u16,
            GesturePhase::Moved => ScrollPhase::Changed as u16,
            GesturePhase::Ended => ScrollPhase::Ended as u16,
        };
        let momentum = if w.momentum {
            ScrollPhase::Changed as u16
        } else {
            ScrollPhase::None as u16
        };
        let packed_code = phase | (momentum << 8);
        let dx = (w.dx * 256.0)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        let dy = (w.dy * 256.0)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        let _sent = sv.send_input(InputKind::ScrollContinuous, packed_code, dx, dy);
    } else {
        // Discrete notched wheel: protocol v120 units (120 = 1 detent).
        let dx = (w.dx * 120.0)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        let dy = (w.dy * 120.0)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        let _sent = sv.send_input(InputKind::ScrollDiscrete, 0, dx, dy);
    }
    true
}

/// Attaches interactive focus, keyboard, pointer, multi-button drag, and scroll handlers to
/// `devices-screen-canvas` when the session allows input; leaves view-only canvases inert.
#[must_use]
pub(crate) fn attach_canvas_input_handlers(canvas: El, sv: &ScreenViewerState, p: Paint) -> El {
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
        .on_wheel(move |s: &mut AppState, w, tx| current(s) && handle_canvas_wheel(s, w, tx))
}

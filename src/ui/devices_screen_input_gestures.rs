//! Wheel and trackpad pinch gesture translation for the embedded zero-copy screen viewer
//! (`devices-screen-canvas`).

use plugged_in_desktop_surface::wheel::{
    WheelEncodeOutcome, WheelGesturePhase, WheelInput, WheelRouting, WheelWireAction,
    encode_wheel_event,
};
use plugged_in_protocol::{InputKind, ScrollPhase};
use rune::{GesturePhase, MagnifyEvent, Tx, WheelEvent};

use crate::screen_input::local_to_stream_norm;
use crate::state::AppState;

const RUNE_PINCH_WHEEL_DIVISOR: f32 = 200.0;

fn forward_wheel_input(s: &mut AppState, input: WheelInput, immersive: bool, tx: &mut Tx) -> bool {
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
    let sv = &mut s.devices.screen_viewer;
    let outcome = encode_wheel_event(
        input,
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

pub(super) fn handle_canvas_wheel(
    s: &mut AppState,
    w: WheelEvent,
    immersive: bool,
    tx: &mut Tx,
) -> bool {
    let phase = match w.phase {
        GesturePhase::Began => WheelGesturePhase::Began,
        GesturePhase::Moved => WheelGesturePhase::Moved,
        GesturePhase::Ended => WheelGesturePhase::Ended,
    };
    forward_wheel_input(
        s,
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
        immersive,
        tx,
    )
}

/// Converts a Ctrl+wheel `MagnifyEvent` (`m.wheel == true`) back into the matching [`WheelInput`]
/// so registering `.on_magnify` never swallows Linux/Windows Ctrl+wheel scrolling.
fn magnify_wheel_to_wheel_input(m: MagnifyEvent) -> WheelInput {
    let is_linux_viewer = cfg!(target_os = "linux");
    if let Some(ticks) = m.ticks {
        WheelInput {
            x: m.x,
            y: m.y,
            dx: 0.0,
            dy: 0.0,
            ticks: Some(ticks),
            precise: false,
            phase: WheelGesturePhase::Moved,
            momentum: false,
            cancelled: false,
            is_linux_viewer,
        }
    } else {
        WheelInput {
            x: m.x,
            y: m.y,
            dx: 0.0,
            dy: m.delta * RUNE_PINCH_WHEEL_DIVISOR,
            ticks: None,
            precise: true,
            phase: WheelGesturePhase::Moved,
            momentum: false,
            cancelled: false,
            is_linux_viewer,
        }
    }
}

/// Platform-neutral snapshot of a Rune `MagnifyEvent` for pure pinch encoding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MagnifyInput {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) delta: f32,
    pub(super) phase: GesturePhase,
    pub(super) cancelled: bool,
    pub(super) wheel: bool,
}

/// Ordered wire input action produced by [`encode_magnify_event`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PinchWireAction {
    MouseAbs {
        ax: u16,
        ay: u16,
    },
    GesturePinch {
        packed_code: u16,
        scale_delta_q16: i32,
    },
}

/// Result of normalising a Rune `MagnifyEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PinchEncodeOutcome {
    /// Leave the event unhandled (for example `Ctrl+wheel`, or `Began`/`Moved` outside the fitted
    /// video rectangle when no pinch is active).
    Ignored,
    /// Consume the event with `tx.live_only()` and emit `actions[..count]` in order.
    Handled {
        actions: [Option<PinchWireAction>; 3],
        count: usize,
        synced_abs: Option<(u16, u16)>,
        next_pinch_active: bool,
    },
}

#[inline]
pub(super) fn encode_magnify_delta_q16(delta: f32) -> i32 {
    if !delta.is_finite() {
        return 0;
    }
    (f64::from(delta) * 65_536.0)
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Normalises a Rune `MagnifyEvent` into ordered `plugged-in` wire actions.
pub(super) fn encode_magnify_event(
    input: MagnifyInput,
    viewport_w: f32,
    viewport_h: f32,
    stream_w: u32,
    stream_h: u32,
    last_synced_abs: Option<(u16, u16)>,
    pinch_active: bool,
) -> PinchEncodeOutcome {
    if input.wheel {
        return PinchEncodeOutcome::Ignored;
    }
    let mapped = local_to_stream_norm(input.x, input.y, viewport_w, viewport_h, stream_w, stream_h);
    let scale_delta_q16 = encode_magnify_delta_q16(input.delta);

    let mut actions = [None; 3];
    let mut count = 0;
    let mut synced_abs = last_synced_abs;

    let push_mouse_abs = |mapped: Option<(f32, f32, u16, u16)>,
                          synced_abs: &mut Option<(u16, u16)>,
                          actions: &mut [Option<PinchWireAction>; 3],
                          count: &mut usize| {
        if let Some((_, _, ax, ay)) = mapped
            && *synced_abs != Some((ax, ay))
        {
            actions[*count] = Some(PinchWireAction::MouseAbs { ax, ay });
            *count += 1;
            *synced_abs = Some((ax, ay));
        }
    };

    match input.phase {
        GesturePhase::Began => {
            if mapped.is_none() {
                return PinchEncodeOutcome::Ignored;
            }
            push_mouse_abs(mapped, &mut synced_abs, &mut actions, &mut count);
            actions[count] = Some(PinchWireAction::GesturePinch {
                packed_code: ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                scale_delta_q16: 0,
            });
            count += 1;
            if scale_delta_q16 != 0 {
                actions[count] = Some(PinchWireAction::GesturePinch {
                    packed_code: ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                    scale_delta_q16,
                });
                count += 1;
            }
            PinchEncodeOutcome::Handled {
                actions,
                count,
                synced_abs,
                next_pinch_active: true,
            }
        }
        GesturePhase::Moved => {
            if !pinch_active {
                // Gate closed and reopened mid-gesture (or orphaned Moved):
                // if outside the video rect, still consume with 0 actions so Rune keeps
                // gesture ownership until the fingers re-enter the video rect or lift.
                if mapped.is_none() {
                    return PinchEncodeOutcome::Handled {
                        actions,
                        count: 0,
                        synced_abs,
                        next_pinch_active: false,
                    };
                }
                push_mouse_abs(mapped, &mut synced_abs, &mut actions, &mut count);
                actions[count] = Some(PinchWireAction::GesturePinch {
                    packed_code: ScrollPhase::pack(ScrollPhase::Began, ScrollPhase::None),
                    scale_delta_q16: 0,
                });
                count += 1;
                if scale_delta_q16 != 0 {
                    actions[count] = Some(PinchWireAction::GesturePinch {
                        packed_code: ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                        scale_delta_q16,
                    });
                    count += 1;
                }
                return PinchEncodeOutcome::Handled {
                    actions,
                    count,
                    synced_abs,
                    next_pinch_active: true,
                };
            }
            if mapped.is_none() {
                // Keep Rune's gesture ownership alive across letterbox drift without emitting a
                // cursor jump or stray delta.
                return PinchEncodeOutcome::Handled {
                    actions: [None; 3],
                    count: 0,
                    synced_abs: last_synced_abs,
                    next_pinch_active: true,
                };
            }
            if scale_delta_q16 == 0 {
                return PinchEncodeOutcome::Handled {
                    actions: [None; 3],
                    count: 0,
                    synced_abs: last_synced_abs,
                    next_pinch_active: true,
                };
            }
            push_mouse_abs(mapped, &mut synced_abs, &mut actions, &mut count);
            actions[count] = Some(PinchWireAction::GesturePinch {
                packed_code: ScrollPhase::pack(ScrollPhase::Changed, ScrollPhase::None),
                scale_delta_q16,
            });
            count += 1;
            PinchEncodeOutcome::Handled {
                actions,
                count,
                synced_abs,
                next_pinch_active: true,
            }
        }
        GesturePhase::Ended => {
            let scroll_phase = if input.cancelled {
                ScrollPhase::Cancelled
            } else {
                ScrollPhase::Ended
            };
            push_mouse_abs(mapped, &mut synced_abs, &mut actions, &mut count);
            actions[count] = Some(PinchWireAction::GesturePinch {
                packed_code: ScrollPhase::pack(scroll_phase, ScrollPhase::None),
                scale_delta_q16,
            });
            count += 1;
            PinchEncodeOutcome::Handled {
                actions,
                count,
                synced_abs,
                next_pinch_active: false,
            }
        }
    }
}

pub(super) fn handle_canvas_magnify(
    s: &mut AppState,
    m: MagnifyEvent,
    immersive: bool,
    tx: &mut Tx,
) -> bool {
    if m.wheel {
        if !s.devices.screen_viewer.can_send_input() {
            s.devices.screen_viewer.pinch_active = false;
        }
        return forward_wheel_input(s, magnify_wheel_to_wheel_input(m), immersive, tx);
    }
    if !s.devices.screen_viewer.can_send_input() {
        s.devices.screen_viewer.pinch_active = false;
        tx.live_only();
        return true;
    }
    let sv = &mut s.devices.screen_viewer;
    let outcome = encode_magnify_event(
        MagnifyInput {
            x: m.x,
            y: m.y,
            delta: m.delta,
            phase: m.phase,
            cancelled: m.cancelled,
            wheel: m.wheel,
        },
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
        sv.last_synced_abs,
        sv.pinch_active,
    );
    match outcome {
        PinchEncodeOutcome::Ignored => false,
        PinchEncodeOutcome::Handled {
            actions,
            count,
            synced_abs,
            next_pinch_active,
        } => {
            tx.live_only();
            let pointer_locked = sv.capture.is_pointer_locked();
            for action in actions.into_iter().take(count).flatten() {
                match action {
                    PinchWireAction::MouseAbs { ax, ay } => {
                        if !pointer_locked {
                            let _sent =
                                sv.send_input(InputKind::MouseAbs, 0, i32::from(ax), i32::from(ay));
                        }
                    }
                    PinchWireAction::GesturePinch {
                        packed_code,
                        scale_delta_q16,
                    } => {
                        let _sent =
                            sv.send_input(InputKind::GesturePinch, packed_code, scale_delta_q16, 0);
                    }
                }
            }
            sv.pinch_active = next_pinch_active;
            if !pointer_locked {
                sv.last_synced_abs = synced_abs;
            }
            true
        }
    }
}

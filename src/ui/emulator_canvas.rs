//! Embedded bridge viewer. Only attach input handlers after a granted, presented frame.
use std::sync::Arc;

use rune::{Drag, El, Key, KeyEvent, Phase, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use super::shared::{neutral_badge, status_pill};
use crate::emulator_stream::{Control, Mode, Viewer};
use crate::emulator_viewer::Target;
use crate::screen_input::local_to_stream_norm;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};

pub(super) fn section(state: &AppState, target: Target, index: usize, p: Paint) -> El {
    let viewer = state
        .embedded_emulator
        .as_ref()
        .filter(|v| v.request.target == target);
    let interactive = viewer.is_some_and(Viewer::interactive);
    let badge = if interactive {
        "Embedded stream · Interactive"
    } else {
        "Embedded stream · Host-enforced view-only"
    };
    let mut group = col().w_full().min_w(0.0).gap(METRICS.gap_sm).child(
        row().w_full().child(
            status_pill(badge, p.info_colors(), p)
                .role("group")
                .label(badge),
        ),
    );
    let disabled = !target.available(state);
    let Some(v) = viewer else {
        return group.child(
            Button::new("View Screen")
                .variant(ButtonVariant::Contrast)
                .disabled(disabled)
                .on_press(move |s: &mut AppState| s.view_emulator(target.clone()))
                .build(p.k)
                .key(format!("emulator-view-{index}")),
        );
    };
    let mut info = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(status_pill(
            v.status_label,
            if v.error.is_some() {
                p.warning_colors()
            } else if v.frames_rendered > 0 {
                p.success_colors()
            } else {
                p.info_colors()
            },
            p,
        ))
        .child(neutral_badge(&format!("Controller · {}", v.controller), p));
    if let Some(codec) = v.codec {
        info = info.child(
            text(format!(
                "{} × {} · {:.0} FPS · {codec:?}",
                v.width, v.height, v.fps
            ))
            .font(p.k.ty.small)
            .color(p.muted()),
        );
    }
    let owner = v.request.stop.clone();
    let close = owner.clone();
    let mut actions = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(METRICS.gap_sm);
    if let Some(message) = &v.error {
        group = group.child(
            text(message)
                .font(p.k.ty.small)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    } else {
        actions = actions.child(
            Button::new(if interactive {
                "Release Control"
            } else {
                "Take Control"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(!interactive && (disabled || v.frames_rendered == 0))
            .on_press(move |s: &mut AppState| {
                let Some(v) = s.viewer_for(&owner) else {
                    return;
                };
                if interactive {
                    v.send(Control::Release);
                } else if !v.interactive() {
                    s.open_emulator(target.clone(), Mode::Interactive);
                }
            })
            .build(p.k)
            .key("emulator-control"),
        );
    }
    actions = actions.child(
        Button::new("Close Viewer")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState| {
                if s.embedded_emulator
                    .as_ref()
                    .is_some_and(|v| Arc::ptr_eq(&v.request.stop, &close))
                {
                    s.close_emulator();
                }
            })
            .build(p.k)
            .key("emulator-close"),
    );
    group = group.child(info).child(actions);
    if v.error.is_none() {
        group = group.child(canvas(v, p));
    }
    group
}

fn canvas(v: &Viewer, p: Paint) -> El {
    let ratio = if v.height == 0 {
        0.5
    } else {
        f32::from(v.width) / f32::from(v.height)
    };
    let mut phone = el()
        .key("emulator-canvas")
        .role("img")
        .label("Embedded emulator screen")
        .w_full()
        .max_w(420.0 * ratio)
        .aspect_ratio(ratio)
        .self_center()
        .radius(p.k.radius.sm)
        .fill(p.bg_shell())
        .border(
            1.0,
            if v.interactive() {
                p.info_colors().border
            } else {
                p.border()
            },
        )
        .child(
            el().key("emulator-surface")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .native_surface(&v.request.surface, SurfaceFit::Fit),
        );
    if v.interactive() && v.frames_rendered > 0 {
        let owner = v.request.stop.clone();
        let keys = owner.clone();
        phone = phone
            .focusable(true)
            .on_drag(move |s: &mut AppState, d, tx| {
                if let Some(v) = s.viewer_for(&owner).filter(|v| v.interactive()) {
                    drag(v, d, tx);
                }
            })
            .on_key(move |s: &mut AppState, event: &KeyEvent, _: &mut Tx| {
                s.viewer_for(&keys).is_some_and(|v| key(v, event))
            });
    }
    phone
}

fn drag(v: &mut Viewer, d: &Drag, tx: &mut Tx) {
    let point = local_to_stream_norm(d.x, d.y, d.w, d.h, v.width.into(), v.height.into())
        .map(|(_, _, x, y)| (x, y));
    let action = match d.phase {
        Phase::Down if point.is_some() => {
            tx.focus("emulator-canvas", false);
            0
        }
        Phase::Move if v.touch.is_some() && point.is_some() => 1,
        Phase::Up if v.touch.is_some() => 2,
        _ => return,
    };
    if let Some((x, y)) = point.or(v.touch) {
        v.touch = (action != 2).then_some((x, y));
        v.send(Control::Touch { action, x, y });
    }
}

fn key(v: &mut Viewer, event: &KeyEvent) -> bool {
    if !v.interactive() || event.mods.cmd || event.mods.logo || event.mods.ctrl {
        return false;
    }
    let code = match &event.key {
        Key::Text(s) if !s.is_empty() && s.len() <= 1024 => {
            v.send(Control::Text(s.clone()));
            return true;
        }
        Key::Home => 3,
        Key::Escape => 4,
        Key::Up => 19,
        Key::Down => 20,
        Key::Left => 21,
        Key::Right => 22,
        Key::Tab => 61,
        Key::Enter => 66,
        Key::Backspace => 67,
        Key::Delete => 112,
        _ => return false,
    };
    for up in [false, true] {
        v.send(Control::Key { up, code });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Mods, Runtime};
    use std::sync::mpsc;

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).expect(key);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    fn has(rt: &mut Runtime<AppState>, label: &str) -> bool {
        rt.accessibility_tree().nodes.iter().any(|(_, node)| {
            node.label().is_some_and(|s| s.contains(label))
                || node.value().is_some_and(|s| s.contains(label))
        })
    }

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (1440.0, 1550.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn federated_ios_emulator_opens_takes_and_releases_control_then_closes() {
        let mut rt = runtime(AppState::scene_machines_mobile_embedded());
        assert!(has(
            &mut rt,
            "Select machine ios-sim-01 on mac-lab, iOS · ready"
        ));
        click(&mut rt, "machine-row-dmn_02mac:apple/ios-sim-01");
        assert!(rt.state.embedded_emulator.is_none());
        assert!(has(&mut rt, "Emulators"));
        assert!(has(&mut rt, "Embedded stream · Host-enforced view-only"));
        assert!(!has(&mut rt, "Trusted-operator preview"));
        assert!(rt.find("emulator-mode-0").is_none());
        assert!(has(&mut rt, "View Screen"));

        click(&mut rt, "emulator-view-0");
        let viewer = rt.state.embedded_emulator.as_ref().unwrap();
        assert_eq!(viewer.request.target.key, "dmn_02mac:apple/ios-sim-01");
        assert!(!viewer.interactive());
        assert!(has(&mut rt, "Embedded emulator screen"));
        assert!(has(&mut rt, "Take Control"));
        click(&mut rt, "emulator-control");
        assert!(has(&mut rt, "Embedded stream · Interactive"));
        assert!(has(&mut rt, "Release Control"));
        click(&mut rt, "emulator-control");
        assert!(has(&mut rt, "Embedded stream · Host-enforced view-only"));
        assert!(has(&mut rt, "Close Viewer"));
        click(&mut rt, "emulator-close");
        assert!(rt.state.embedded_emulator.is_none());
        assert!(has(&mut rt, "View Screen"));
        assert!(rt.state.operations.is_empty());
    }

    #[test]
    fn unavailable_ios_emulator_never_offers_adb_or_claims_view_only() {
        for state in ["ready", "booting", "stopped"] {
            let mut scene = AppState::scene_machines_mobile_embedded();
            let mac = scene
                .machines
                .iter_mut()
                .find(|m| m.provider == "apple")
                .unwrap();
            let device = &mut mac.emulators[0];
            device.state = state.into();
            device.adb_port = std::num::NonZeroU16::new(5555);
            match state {
                "ready" => device.stream_port = None,
                "booting" => device.boot_id.clear(),
                _ => {}
            }
            let mut rt = runtime(scene);
            click(&mut rt, "machine-row-dmn_02mac:apple/ios-sim-01");
            assert!(has(&mut rt, &format!("iOS · {state}")));
            assert!(has(
                &mut rt,
                "Screen unavailable · requires a booted iOS Simulator with an active stream port."
            ));
            assert!(!has(&mut rt, "Trusted-operator preview"));
            assert!(!has(&mut rt, "Host-enforced view-only"));
            assert!(rt.find("emulator-view-0").is_none());
        }
    }

    #[test]
    fn embedded_emulator_opens_view_only_takes_and_releases_control_then_closes() {
        let mut scene = AppState::scene_machines_mobile_embedded();
        scene.close_emulator();
        let mut rt = runtime(scene);
        assert!(has(&mut rt, "Embedded stream · Host-enforced view-only"));
        assert!(!has(&mut rt, "Trusted-operator preview"));
        click(&mut rt, "emulator-view-0");
        for label in [
            "Embedded emulator screen",
            "Take Control",
            "Close Viewer",
            "Controller · agent",
        ] {
            assert!(has(&mut rt, label), "missing {label}");
        }
        let ([_, _, w, h], _) = rt.presented("emulator-canvas").unwrap();
        assert!(h > 100.0 && (w / h - 0.5).abs() < 0.01, "{w} × {h}");
        assert!(rt.find("emulator-surface").is_some());
        assert!(rt.state.operations.is_empty());
        let viewer = rt.state.embedded_emulator.as_mut().unwrap();
        let previous = viewer.request.clone();
        let (tx, rx) = mpsc::sync_channel(10);
        viewer.controls = Some(tx);
        click(&mut rt, "emulator-canvas");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rx.try_recv().is_err());
        click(&mut rt, "emulator-control");
        assert!(previous.stopped());
        assert!(rt.state.viewer_for(&previous.stop).is_none());
        assert!(has(&mut rt, "Release Control"));
        assert!(has(&mut rt, "Controller · human"));
        let (tx, rx) = mpsc::sync_channel(10);
        rt.state.embedded_emulator.as_mut().unwrap().controls = Some(tx);
        click(&mut rt, "emulator-canvas");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(matches!(
            rx.try_recv(),
            Ok(Control::Touch { action: 0, .. })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(Control::Touch { action: 2, .. })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(Control::Key {
                up: false,
                code: 66
            })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(Control::Key { up: true, code: 66 })
        ));
        click(&mut rt, "emulator-control");
        assert!(matches!(rx.try_recv(), Ok(Control::Release)));
        assert!(has(&mut rt, "Take Control"));
        click(&mut rt, "emulator-canvas");
        rt.key(KeyEvent {
            key: Key::Text("x".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rx.try_recv().is_err());
        click(&mut rt, "emulator-close");
        assert!(rt.state.embedded_emulator.is_none());
        assert!(rt.find("emulator-canvas").is_none());
        assert!(has(&mut rt, "View Screen"));
    }

    #[test]
    fn emulator_scene_retains_trusted_adb_fallback_and_closes_on_navigation() {
        let mut rt = runtime(AppState::scene_machines_mobile_embedded());
        click(&mut rt, "machine-row-dmn_01mac:boat/android-03");
        assert!(rt.state.embedded_emulator.is_none());
        assert!(has(&mut rt, "Trusted-operator preview"));
        assert!(has(&mut rt, "Interactive control"));
        assert!(!has(&mut rt, "Host-enforced view-only"));
        click(&mut rt, "emulator-view-0");
        assert_eq!(rt.state.operations[0].forward_port, Some(5555));
    }
}

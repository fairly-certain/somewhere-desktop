//! Attached devices, embedded streams and the trusted-operator ADB fallback.
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl};

use super::icons;
use super::shared::{card, neutral_badge, status_pill, warning_banner};
use crate::emulator_viewer::Target;
use crate::model::{MachineEmulatorInfo, MachineInfo};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};

const NOTICE: &str = "Trusted-operator preview. External scrcpy uses ADB forwarded to local loopback (127.0.0.1). View-only uses --no-control in scrcpy. The host does not enforce observer isolation or block other ADB clients.";

fn platform(device: &MachineEmulatorInfo) -> &'static str {
    if device.platform == "ios" {
        "iOS"
    } else {
        "Android"
    }
}

pub(super) fn badge(m: &MachineInfo) -> Option<String> {
    match m.emulators.as_slice() {
        [] => None,
        [device] => Some(format!("{} · {}", platform(device), device.state)),
        devices => Some(format!("{} emulators", devices.len())),
    }
}

fn short(value: &str) -> String {
    value
        .strip_prefix("sha256:")
        .unwrap_or(value)
        .chars()
        .take(10)
        .collect()
}

pub(super) fn section(state: &AppState, m: &MachineInfo, p: Paint) -> El {
    let mut group = card(p)
        .role("group")
        .label("Emulators")
        .key("machine-emulators")
        .child(
            text("Emulators")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3),
        );
    for (index, device) in m.emulators.iter().enumerate() {
        let colors = match device.state.as_str() {
            "ready" => p.success_colors(),
            "degraded" | "stopped" => p.warning_colors(),
            _ => p.info_colors(),
        };
        let boot_label = if device.boot_id.is_empty() {
            "pending".to_owned()
        } else {
            short(&device.boot_id)
        };
        let target = Target::new(m, device);
        let active = state
            .embedded_emulator
            .as_ref()
            .is_some_and(|v| Some(&v.request.target) == target.as_ref());
        let mut details = format!(
            "Boot {} · {}",
            boot_label,
            if device.headless {
                "Headless"
            } else {
                "Windowed"
            },
        );
        if !active {
            details.push_str(&format!(" · Controller {}", device.controller));
        }
        let mut row_group = col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        text(platform(device))
                            .font(p.k.ty.ui_medium)
                            .color(p.text()),
                    )
                    .child(
                        text(&device.serial)
                            .font(p.k.ty.mono)
                            .color(p.text())
                            .min_w(0.0)
                            .grow(1.0)
                            .truncate_middle(),
                    )
                    .child(status_pill(&device.state, colors, p)),
            )
            .child(
                text(details)
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .w_full()
                    .wrap(),
            );
        let mut build = row()
            .w_full()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .items_center()
            .child(
                text(
                    device
                        .app_package
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Package unknown"),
                )
                .font(p.k.ty.mono)
                .color(p.text())
                .min_w(0.0)
                .truncate_middle(),
            );
        for (label, revision) in [("APK", &device.apk_sha256), ("JS", &device.js_revision)] {
            if let Some(value) = revision.as_deref().filter(|s| !s.is_empty()) {
                build = build.child(neutral_badge(&format!("{label} {}", short(value)), p));
            }
        }
        row_group = row_group.child(build);
        match target {
            Some(target) if target.stream => {
                row_group =
                    row_group.child(super::emulator_canvas::section(state, target, index, p));
            }
            Some(target) => {
                row_group = row_group.child(
                    warning_banner(format!("emulator-trust-{index}"), NOTICE, p).label(NOTICE),
                );
                let busy = state.viewing_emulators.contains(&target);
                let disabled = busy || !target.available(state);
                let interactive = state.interactive_emulator.as_ref() == Some(&target);
                let choice = target.clone();
                row_group = row_group.child(
                    row()
                        .w_full()
                        .items_center()
                        .flex_wrap()
                        .gap(METRICS.gap_sm)
                        .child(
                            SegmentedControl::new(
                                &["View-only", "Interactive control"],
                                Some(usize::from(interactive)),
                            )
                            .label(format!("Control mode for {}", device.serial))
                            .width(None)
                            .on_pick(move |s: &mut AppState, index: usize, _: &mut Tx| {
                                s.interactive_emulator = (index == 1).then(|| choice.clone());
                            })
                            .build(p.k)
                            .key(format!("emulator-mode-{index}")),
                        )
                        .child(
                            Button::new(if busy { "Viewing…" } else { "View Screen" })
                                .variant(ButtonVariant::Contrast)
                                .icon(&icons::EXTERNAL)
                                .disabled(disabled)
                                .on_press(move |s: &mut AppState| s.view_emulator(target.clone()))
                                .build(p.k)
                                .key(format!("emulator-view-{index}")),
                        ),
                );
                if interactive {
                    row_group = row_group.child(
                        text("Interactive control sends input without pausing the agent.")
                            .font(p.k.ty.small)
                            .color(p.warning_colors().fg)
                            .wrap()
                            .w_full(),
                    );
                }
            }
            None => {
                let message = match device.platform.as_str() {
                    "ios" => {
                        "Screen unavailable · requires a booted iOS Simulator with an active stream port."
                    }
                    "android" if device.stream_port.is_some() => {
                        "Stream unavailable. Check the emulator boot ID and video port."
                    }
                    "android" => {
                        "Screen unavailable · requires a running Android emulator with an ADB port."
                    }
                    _ => "Screen unavailable.",
                };
                row_group = row_group.child(
                    text(message)
                        .role("status")
                        .label(message)
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                );
            }
        }
        group = group
            .child(Divider::horizontal().build(p.k))
            .child(row_group);
    }
    group
}

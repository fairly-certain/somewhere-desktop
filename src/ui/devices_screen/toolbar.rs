//! Screen viewer toolbar buttons (keyboard profile, Super tap, Tier 2/3 capture toggles,
//! optional macOS Accessibility opt-in, Focus View, Refresh Picture) and the 2.2 s capture HUD pill.

use plugged_in_desktop_surface::capture::CaptureTier;
use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::KeyboardProfile;
use rune::{El, Tx, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::screen_viewer::ScreenViewerState;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};

const fn keyboard_profile_label(profile: KeyboardProfile) -> &'static str {
    match profile {
        KeyboardProfile::MacToLinux => "Mac → Linux",
        KeyboardProfile::MacToLinuxTerminalCopy => "Terminal ⌘C",
        KeyboardProfile::Physical => "1:1 Gaming",
    }
}

const fn next_keyboard_profile(profile: KeyboardProfile) -> KeyboardProfile {
    match profile {
        KeyboardProfile::MacToLinux => KeyboardProfile::MacToLinuxTerminalCopy,
        KeyboardProfile::MacToLinuxTerminalCopy => KeyboardProfile::Physical,
        KeyboardProfile::Physical => KeyboardProfile::MacToLinux,
    }
}

pub(super) fn keyboard_profile_button(sv: &ScreenViewerState, p: Paint) -> El {
    let current = sv.key_translator.profile();
    let next = next_keyboard_profile(current);
    let label = keyboard_profile_label(current);
    let next_label = keyboard_profile_label(next);
    let owner = sv.attempt_id();
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .disabled(sv.connecting)
        .on_press(move |s: &mut AppState| {
            if s.devices.screen_viewer.attempt_id() != owner {
                return;
            }
            s.devices.screen_viewer.set_keyboard_profile(next);
            s.set_toast(format!("Keyboard: {next_label}"));
        })
        .build(p.k)
        .key("devices-screen-keyboard-profile")
        .label(format!(
            "Keyboard profile: {label} — switch to {next_label}"
        ))
        .help("Cycle Mac → Linux shortcuts, Terminal ⌘C copy/paste, and 1:1 Gaming passthrough")
}

pub(super) fn send_super_button(sv: &ScreenViewerState, p: Paint) -> El {
    let owner = sv.attempt_id();
    Button::new("Super")
        .variant(ButtonVariant::Neutral)
        .disabled(!sv.can_send_input())
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if s.devices.screen_viewer.attempt_id() != owner {
                return;
            }
            if s.devices.screen_viewer.send_super_tap() {
                tx.focus("devices-screen-canvas", false);
            }
        })
        .build(p.k)
        .key("devices-screen-send-super")
        .label("Activities (Super) — send Super key to the remote desktop")
        .help("Open remote Activities or launcher without triggering local OS shortcuts")
}

/// Compact toolbar toggle for Tier 2 immersive keyboard capture (`⌃⌥K`).
pub(super) fn capture_keyboard_button(sv: &ScreenViewerState, p: Paint) -> El {
    let owner = sv.attempt_id();
    let captured = sv.capture.tier() == CaptureTier::KeyboardCaptured;
    let shortcut = if cfg!(target_os = "macos") {
        "⌃⌥K"
    } else {
        "Ctrl+Alt+K"
    };
    let (title, a11y) = if captured {
        (
            "Keys Captured",
            "Release immersive keyboard capture (⌃⌥Esc or ⌃⌥K)",
        )
    } else {
        (
            "Capture Keys",
            "Capture keyboard shortcuts for the remote screen (⌃⌥K)",
        )
    };
    Button::new(title)
        .variant(if captured {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .disabled(!sv.can_send_input())
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if s.devices.screen_viewer.attempt_id() != owner {
                return;
            }
            let _ = s
                .devices
                .screen_viewer
                .toggle_keyboard_capture(tx, now_monotonic_us());
        })
        .build(p.k)
        .key("devices-screen-capture-keyboard")
        .label(a11y)
        .shortcut_hint(shortcut)
        .help("Send app chords directly to the remote desktop. Press ⌃⌥Esc to release.")
}

/// Compact toolbar toggle for Tier 3 FPS pointer lock (`⌃⌥M`).
pub(super) fn pointer_lock_button(sv: &ScreenViewerState, p: Paint) -> El {
    let owner = sv.attempt_id();
    let locked = sv.capture.is_pointer_locked();
    let shortcut = if cfg!(target_os = "macos") {
        "⌃⌥M"
    } else {
        "Ctrl+Alt+M"
    };
    let (title, a11y) = if locked {
        ("Pointer Locked", "Release FPS pointer lock (⌃⌥Esc or ⌃⌥M)")
    } else {
        (
            "FPS Lock",
            "Lock pointer for relative FPS mouse input (⌃⌥M)",
        )
    };
    Button::new(title)
        .variant(if locked {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .disabled(!sv.can_send_input())
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if s.devices.screen_viewer.attempt_id() != owner {
                return;
            }
            let _ = s
                .devices
                .screen_viewer
                .toggle_pointer_lock(tx, now_monotonic_us());
        })
        .build(p.k)
        .key("devices-screen-pointer-lock")
        .label(a11y)
        .shortcut_hint(shortcut)
        .help("Lock the mouse for unbounded 360° turning and Esc passthrough. Press ⌃⌥Esc to release.")
}

/// Quiet, non-blocking macOS Accessibility opt-in button shown only while captured (Tier 2/3)
/// without Accessibility trust. Never prompts automatically.
pub(super) fn grant_accessibility_button(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    #[cfg(all(target_os = "macos", feature = "plugged-in-live"))]
    {
        if !sv.capture.is_captured() || plugged_in_platform::macos_accessibility_trusted() {
            return None;
        }
        let owner = sv.attempt_id();
        Some(
            Button::new("OS shortcuts (⌘Tab): Grant Accessibility")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState| {
                    if s.devices.screen_viewer.attempt_id() != owner {
                        return;
                    }
                    if plugged_in_platform::prompt_macos_accessibility_trust() {
                        s.devices.screen_viewer.sync_mac_tap();
                        s.set_toast("Accessibility granted · OS shortcuts active");
                    } else {
                        s.set_toast(
                            "Allow Somewhere in System Settings → Privacy & Security → Accessibility",
                        );
                    }
                })
                .build(p.k)
                .key("devices-screen-grant-accessibility")
                .label("Grant macOS Accessibility permission to capture ⌘Tab and ⌘Space")
                .help("Optional: lets Somewhere forward ⌘Tab, ⌘Space, and 1000 Hz FPS mouse while captured"),
        )
    }
    #[cfg(not(all(target_os = "macos", feature = "plugged-in-live")))]
    {
        let _ = (sv, p);
        None
    }
}

/// Subtle top-centre 2.2 s capture status pill rendered inside `viewer_canvas` when active.
pub(super) fn capture_hud_pill(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let msg = sv.capture.hud_message(now_monotonic_us())?;
    let pill = el()
        .key("devices-screen-capture-hud-pill")
        .role("status")
        .inert()
        .px(METRICS.gap_md)
        .py(METRICS.gap_xs)
        .radius(p.k.radius.md)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(text(msg).font(p.k.ty.small).color(p.text()));
    Some(
        row()
            .inert()
            .absolute(0.0, METRICS.gap_sm)
            .w_full()
            .justify_center()
            .child(pill),
    )
}

/// Header button toggling opaque Focus View (hides the translucent sidebar and switches the
/// native window to opaque compositing via `Tx::set_window_transparent(false)`).
#[must_use]
pub(super) fn focus_view_toggle(state: &AppState, p: Paint) -> El {
    let focused = state.is_screen_focus_view_active();
    let shortcut = if cfg!(target_os = "macos") {
        "Cmd+Shift+F"
    } else {
        "Ctrl+Shift+F"
    };
    let (title, a11y, help) = if focused {
        let exit_shortcut = if state.devices.screen_viewer.can_send_input() {
            format!("{shortcut} or Ctrl+Opt+Esc")
        } else {
            format!("{shortcut} or Esc")
        };
        (
            "Exit Focus View",
            "Exit focus view and show the sidebar",
            format!("Show the sidebar again ({exit_shortcut})"),
        )
    } else {
        (
            "Focus View",
            "Enter focus view and hide the sidebar",
            format!("Hide the sidebar to give the remote screen more room ({shortcut})"),
        )
    };
    Button::new(title)
        .variant(if focused {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.set_screen_focus_view(!focused, tx);
        })
        .build(p.k)
        .key("devices-screen-focus-toggle")
        .label(a11y)
        .shortcut_hint(shortcut)
        .help(help)
}

/// One labelled cluster of viewer toolbar buttons. Clusters wrap as units first.
pub(super) fn toolbar_group(name: &'static str) -> El {
    row()
        .key(format!(
            "devices-screen-toolbar-{}",
            name.to_ascii_lowercase()
        ))
        .role("group")
        .label(name)
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
}

/// Asks the host for a fresh full video frame (a keyframe) to clear a smeared or frozen picture.
pub(super) fn refresh_picture_button(sv: &ScreenViewerState, p: Paint) -> El {
    Button::new("Refresh Picture")
        .variant(ButtonVariant::Neutral)
        .disabled(sv.connecting)
        .on_press(|s: &mut AppState| {
            if let Some(worker) = &s.backend {
                worker.send(BackendCommand::DeviceScreenForceKeyframe);
                s.set_toast("Asked the host for a fresh picture...");
            } else if s.devices.scene_preview {
                s.devices.screen_viewer.frames_rendered += 1;
                s.set_toast("Picture refreshed (preview)");
            }
        })
        .build(p.k)
        .key("devices-screen-force-keyframe")
        .label("Refresh picture: ask the host for a fresh full video frame")
        .help("Use this if the picture looks smeared or stops updating")
}

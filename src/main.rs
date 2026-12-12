//! Somewhere Desktop — native GPU-rendered cross-platform desktop app built on Rune.
//!
//! Run interactively against the live `forged` / `swd` socket:
//!   `cargo run`
//!
//! Render headless fixture scenes without touching the daemon socket or user state:
//!   `cargo run -- --list-scenes`
//!   `cargo run -- --snap /tmp/somewhere-machines.png --scene machines --theme dark`

#![forbid(unsafe_code)]

mod backend;
mod errors;
mod fixtures;
mod fixtures_devices;
mod fixtures_mesh;
mod fixtures_updates;
mod fleet;
mod format;
mod host_approvals;
mod host_config;
mod ingress;
mod link_hud;
mod model;
mod nav;
mod network_setup;
mod platform;
mod plugged_in;
mod prefs;
mod private_staging;
mod screen_input;
mod screen_viewer;
#[cfg(any(test, feature = "plugged-in-live"))]
mod screen_viewer_grant;
#[cfg(feature = "plugged-in-live")]
mod screen_viewer_host;
mod seat_custody;
mod secrets;
mod secrets_actions;
mod state;
mod state_activity;
mod state_logs;
mod state_updates;
mod theme;
mod ui;
mod updater;
mod updates;
mod vpn_discover;
mod vpn_gateway;
mod vpn_gateway_setup;
mod vpn_profiles;

use rune::{App, AppSpec};

use crate::state::AppState;
use crate::theme::METRICS;

/// Returns true when CLI flags invoke Rune's headless tooling (`--snap`, `--list-scenes`, etc.).
fn is_headless_cli() -> bool {
    std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap"
                | "--list-scenes"
                | "--tree"
                | "--script"
                | "--check"
                | "--inspect"
                | "--dump"
                | "--help"
                | "-h"
        )
    })
}

fn main() {
    let mut spec = AppSpec::new(
        "Somewhere",
        (METRICS.window_w, METRICS.window_h),
        AppState::default,
        ui::view,
    );
    spec.min_size = Some((860.0, 560.0));
    spec.on_key = Some(ui::handle_global_shortcut);
    spec.setup = Some(|s, waker| {
        if let Some(ref surface) = s.devices.screen_viewer.surface {
            surface.set_waker(waker);
        }
    });
    spec.fonts = rune_theme_opencode::FONTS;
    spec.families = rune_theme_opencode::FAMILIES;
    spec.scenes = &[
        ("overview", |s| *s = AppState::scene_overview()),
        ("machines", |s| *s = AppState::scene_machines()),
        ("machines-controls", |s| {
            *s = AppState::scene_machines_controls()
        }),
        ("federated-mesh", |s| *s = AppState::scene_federated_mesh()),
        ("vpn", |s| *s = AppState::scene_vpn()),
        ("vpn-form", |s| {
            let mut st = AppState::scene_vpn();
            st.open_new_vpn_profile_form();
            *s = st;
        }),
        ("vpn-discover", |s| {
            let mut st = AppState::scene_vpn();
            st.vpn_discover.open = true;
            st.vpn_discover.items = crate::vpn_discover::sample_discovered_vpns();
            *s = st;
        }),
        ("vpn-code-entry", |s| *s = AppState::scene_vpn_code_entry()),
        ("operations", |s| *s = AppState::scene_operations()),
        ("devices", |s| *s = AppState::scene_devices()),
        ("devices-mixed", |s| *s = AppState::scene_devices_mixed()),
        ("devices-remote", |s| *s = AppState::scene_devices_remote()),
        ("devices-starting", |s| {
            *s = AppState::scene_devices_starting()
        }),
        ("devices-screen", |s| *s = AppState::scene_devices_screen()),
        ("devices-relayed", |s| {
            *s = AppState::scene_devices_relayed()
        }),
        ("linux-settings", |s| *s = AppState::scene_linux_settings()),
        ("windows-settings", |s| {
            *s = AppState::scene_windows_settings()
        }),
        ("offline", |s| *s = AppState::scene_offline()),
        ("updates", |s| *s = AppState::scene_updates()),
        ("fleet-convergence", |s| {
            *s = AppState::scene_fleet_convergence()
        }),
        ("settings-updates", |s| {
            *s = AppState::scene_linux_settings();
            s.updates = crate::updates::UpdatesState::fixture();
        }),
    ];

    if is_headless_cli() {
        rune::run(spec);
        return;
    }

    let app = App::new(spec).transparent(true);
    let handle = app.handle();
    let screen_surface = rune::NativeSurface::new();
    let socket_path = platform::resolve_socket_path();
    let store_path = platform::resolve_store_path();
    let prefs_path = platform::resolve_prefs_path();
    let cfg = backend::make_core_config(socket_path.clone(), &store_path);
    let worker = backend::spawn(cfg, handle, Some(screen_surface.clone()));

    app.init(move || AppState::live(socket_path, prefs_path, worker, Some(screen_surface)))
        .on_close(|s, _tx| {
            if let Some(worker) = s.backend.take() {
                worker.shutdown_bounded();
            }
        })
        .on_quit(|s, _tx| {
            if let Some(worker) = s.backend.take() {
                worker.shutdown_bounded();
            }
        })
        .run();
}

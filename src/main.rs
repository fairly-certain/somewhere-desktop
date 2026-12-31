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
mod bindings;
mod emulator_stream;
mod emulator_viewer;
mod errors;
mod fixtures;
mod fixtures_devices;
mod fixtures_lanes;
mod fixtures_mesh;
mod fixtures_mobile;
mod fixtures_updates;
mod fleet;
mod format;
mod host_approvals;
mod host_config;
mod ingress;
mod ingress_actions;
mod io_routing;
mod json_fields;
mod link_hud;
mod model;
mod nav;
mod network_setup;
mod platform;
mod plugged_in;
mod plugged_in_decode;
mod prefs;
mod private_staging;
mod qr;
use plugged_in_desktop_surface::rune_trace;
#[cfg(feature = "screen-benchmark")]
mod screen_benchmark;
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
mod state_workspaces;
mod theme;
mod ui;
mod updater;
mod updates;
mod updates_client_id;
mod updates_inventory;
mod vpn_discover;
mod vpn_gateway;
mod vpn_gateway_setup;
mod vpn_profiles;
mod vpn_status;

use std::path::PathBuf;

use rune::{App, AppSpec, KeyboardDispatch, PointerDispatch};

use crate::state::AppState;
use crate::theme::METRICS;

/// Matches the Linux desktop entry (`somewhere-desktop.desktop`), `StartupWMClass`, and icon name
/// so Wayland compositors and X11 docks pair the window with Somewhere's name and icon.
const APP_ID: &str = "somewhere-desktop";

#[derive(Debug, Default, PartialEq, Eq)]
struct CliOptions {
    rune_trace_out: Option<PathBuf>,
}

fn parse_cli_args(args: &[String]) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--rune-trace-out" {
            let value = args
                .get(i + 1)
                .filter(|s| !s.is_empty() && !s.starts_with("--"))
                .ok_or_else(|| "--rune-trace-out requires a path value".to_owned())?;
            opts.rune_trace_out = Some(PathBuf::from(value));
            i += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--rune-trace-out=") {
            if value.is_empty() {
                return Err("--rune-trace-out requires a path value".to_owned());
            }
            opts.rune_trace_out = Some(PathBuf::from(value));
            i += 1;
            continue;
        }
        i += 1;
    }
    Ok(opts)
}

fn main() {
    rune::set_app_id(APP_ID);
    let mut spec = AppSpec::new(
        "Somewhere",
        (METRICS.window_w, METRICS.window_h),
        AppState::default,
        ui::view,
    );
    spec.min_size = Some((860.0, 560.0));
    spec.poll = Some(AppState::poll_screen_viewer_capture);
    spec.on_key = Some(ui::handle_global_shortcut);
    spec.setup = Some(|s, waker| {
        s.devices.screen_viewer.capture.set_waker(waker.clone());
        if let Some(ref surface) = s.devices.screen_viewer.surface {
            surface.set_waker(waker);
        }
    });
    spec.fonts = rune_theme_opencode::FONTS;
    spec.families = rune_theme_opencode::FAMILIES;
    spec.scenes = &[
        ("overview", |s| *s = AppState::scene_overview()),
        ("machines", |s| *s = AppState::scene_machines()),
        ("machines-mobile-embedded", |s| {
            *s = AppState::scene_machines_mobile_embedded()
        }),
        ("machines-mobile", |s| {
            *s = AppState::scene_machines_mobile()
        }),
        ("machines-controls", |s| {
            *s = AppState::scene_machines_controls()
        }),
        ("machines-folder", |s| {
            *s = AppState::scene_machines_folder()
        }),
        ("machines-attached-port", |s| {
            *s = AppState::scene_machines_attached_port()
        }),
        ("machines-fan-in", |s| {
            *s = AppState::scene_machines_fan_in()
        }),
        ("machines-binding-stale", |s| {
            *s = AppState::scene_machines_binding_stale()
        }),
        ("federated-mesh", |s| *s = AppState::scene_federated_mesh()),
        ("vpn", |s| *s = AppState::scene_vpn()),
        ("vpn-connecting", |s| {
            *s = AppState::scene_vpn_moment("connecting", Some("authenticating"), None);
        }),
        ("vpn-failed", |s| {
            *s = AppState::scene_vpn_moment(
                "failed",
                None,
                Some("The VPN server rejected the sign-in (username, password or one-time code)."),
            );
        }),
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
        ("devices-host", |s| *s = AppState::scene_devices_host_only()),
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

    // Let Rune classify its own flags before creating any daemon or store handles.
    // A malformed fixture request must never fall through to the live app.
    if rune::is_headless() {
        rune::run(spec);
        return;
    }
    if std::env::args().skip(1).any(|arg| {
        matches!(
            arg.split('=').next(),
            Some(
                "--scene"
                    | "--snap"
                    | "--tree"
                    | "--script"
                    | "--list-scenes"
                    | "--check"
                    | "--inspect"
                    | "--dump"
            )
        )
    }) {
        eprintln!(
            "Somewhere: expected a headless fixture command. Use --list-scenes or --scene NAME --tree PATH."
        );
        std::process::exit(2);
    }

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_cli_args(&raw_args) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("Error: {err}");
            std::process::exit(2);
        }
    };

    let app = App::new(spec)
        .app_id(APP_ID)
        .transparent(true)
        .trim_c_heap_at_rest(true)
        .keyboard_dispatch(KeyboardDispatch::Immediate)
        .pointer_dispatch(PointerDispatch::Immediate);
    // Release tooling is for offscreen fixtures. Do not pass automation flags
    // or an inherited Rune inspector socket into the live desktop.
    #[cfg(not(debug_assertions))]
    let app = app.args([]);
    #[cfg(feature = "screen-benchmark")]
    let app = app.on_window_focus(screen_benchmark::window_focus);
    let rune_trace = cli
        .rune_trace_out
        .map(|path| rune_trace::RuneTraceHandle::new(path, "somewhere-desktop"));
    let app = if let Some(ref trace) = rune_trace {
        let obs = trace.clone();
        app.on_frame_observation_when(trace.gate(), move |event| obs.observe(event))
    } else {
        app
    };
    let handle = app.handle();
    #[cfg(feature = "screen-benchmark")]
    screen_benchmark::launch(handle.clone());
    let screen_surface = rune::NativeSurface::new();
    let socket_path = platform::resolve_socket_path();
    let store_path = platform::resolve_store_path();
    let prefs_path = platform::resolve_prefs_path();
    let cfg = backend::make_core_config(socket_path.clone(), &store_path);
    let worker = backend::spawn(cfg, handle, Some(screen_surface.clone()));

    if let Some(ref trace) = rune_trace {
        rune_trace::set_active_trace(trace.clone());
    }
    app.init(move || AppState::live(socket_path, prefs_path, worker, Some(screen_surface)))
        .on_close(|s, tx| {
            rune_trace::flush_active_trace();
            let _ = s.devices.screen_viewer.exit_capture_forced(
                crate::screen_viewer::capture::ForcedCaptureExit::Disconnect,
                Some(tx),
            );
            s.devices.screen_viewer.capture.shutdown_tap();
            s.close_emulator();
            if let Some(worker) = s.backend.take() {
                worker.shutdown_bounded();
            }
        })
        .on_quit(|s, tx| {
            rune_trace::flush_active_trace();
            let _ = s.devices.screen_viewer.exit_capture_forced(
                crate::screen_viewer::capture::ForcedCaptureExit::Disconnect,
                Some(tx),
            );
            s.devices.screen_viewer.capture.shutdown_tap();
            s.close_emulator();
            if let Some(worker) = s.backend.take() {
                worker.shutdown_bounded();
            }
        })
        .run();
    rune_trace::flush_active_trace();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn parse_cli_args_defaults_to_disabled() {
        let cli = parse_cli_args(&[]).expect("empty args");
        assert_eq!(cli.rune_trace_out, None);
    }

    #[test]
    fn parse_cli_args_accepts_rune_trace_out_forms() {
        let separate =
            parse_cli_args(&s(&["--rune-trace-out", "/tmp/sw.rune.json"])).expect("separate value");
        assert_eq!(
            separate.rune_trace_out.as_deref(),
            Some(std::path::Path::new("/tmp/sw.rune.json"))
        );

        let equals =
            parse_cli_args(&s(&["--rune-trace-out=/tmp/sw-eq.rune.json"])).expect("inline value");
        assert_eq!(
            equals.rune_trace_out.as_deref(),
            Some(std::path::Path::new("/tmp/sw-eq.rune.json"))
        );
    }

    #[test]
    fn parse_cli_args_rejects_missing_rune_trace_out_value() {
        assert!(parse_cli_args(&s(&["--rune-trace-out"])).is_err());
        assert!(parse_cli_args(&s(&["--rune-trace-out="])).is_err());
        assert!(parse_cli_args(&s(&["--rune-trace-out", "--other"])).is_err());
    }

    #[test]
    fn app_id_matches_linux_desktop_entry() {
        let script = include_str!("../scripts/install-linux.sh");
        let lines: Vec<&str> = script.lines().collect();
        let expected_wm_class = format!("StartupWMClass={APP_ID}");
        let expected_icon = format!("Icon={APP_ID}");
        let expected_desktop_file = format!("/{APP_ID}.desktop\"");
        assert!(
            lines.contains(&expected_wm_class.as_str()),
            "scripts/install-linux.sh must set {expected_wm_class}"
        );
        assert!(
            lines.contains(&expected_icon.as_str()),
            "scripts/install-linux.sh must set {expected_icon}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(&expected_desktop_file)),
            "scripts/install-linux.sh must install {expected_desktop_file}"
        );
    }
}

//! Exercise the built executable. Rune's debug mode implicitly enables tooling,
//! so run this test under --release as well.
use std::process::{Command, Output};

#[expect(
    clippy::disallowed_methods,
    reason = "home(process): verify the compiled desktop's release CLI in an isolated child"
)]
fn fixture(args: &[&str]) -> Output {
    let home = tempfile::tempdir().expect("isolated home");
    Command::new(env!("CARGO_BIN_EXE_somewhere-desktop"))
        .args(args)
        .env("HOME", home.path())
        .env("XDG_STATE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("RUNE_INSPECT_SOCKET")
        .env_remove("RUNE_INSPECT_BACKGROUND")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("run fixture command")
}

#[test]
fn release_and_debug_list_screen_scenes_without_a_window() {
    let result = fixture(&["--list-scenes"]);
    assert!(result.status.success(), "{result:?}");
    let listing = String::from_utf8(result.stdout).expect("scene list");
    for scene in [
        "machines-mobile-embedded",
        "machines-folder",
        "machines-attached-port",
        "machines-fan-in",
        "machines-binding-stale",
        "devices-screen",
        "devices-starting",
        "devices-mixed",
        "devices-host",
    ] {
        assert!(listing.contains(scene), "{listing}");
    }
}

#[test]
fn incomplete_scene_cannot_start_the_live_app() {
    let result = fixture(&["--scene", "devices"]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("--list-scenes"));
}

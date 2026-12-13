//! Embedded viewer targets and the trusted-operator Android ADB fallback.
use std::io;
use std::num::NonZeroU16;
use std::process::{Command, Stdio};

use crate::backend::BackendCommand;
use crate::model::{MachineEmulatorInfo, MachineInfo};
use crate::state::AppState;

/// Interactive consent belongs to one boot on one machine generation.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Target {
    pub(crate) key: String,
    pub(crate) machine: String,
    pub(crate) owner: Option<String>,
    pub(crate) instance: String,
    pub(crate) context: String,
    generation: u64,
    platform: String,
    id: String,
    serial: String,
    pub(crate) boot: String,
    pub(crate) stream: bool,
    pub(crate) port: NonZeroU16,
}

impl Target {
    pub(crate) fn new(m: &MachineInfo, device: &MachineEmulatorInfo) -> Option<Self> {
        if device.state == "stopped" {
            return None;
        }
        let port = match (device.platform.as_str(), device.stream_port) {
            ("android", None) => device.adb_port?,
            ("android", Some(port)) if m.emulators.iter().any(|e| e.adb_port == Some(port)) => {
                return None;
            }
            ("android" | "ios", Some(port)) if !device.boot_id.is_empty() => port,
            _ => return None,
        };
        let peer = !m.is_local_owner(None);
        if peer && m.owner.is_empty() {
            return None;
        }
        Some(Self {
            key: m.unique_key(),
            machine: m.machine.clone(),
            owner: peer.then(|| m.owner.clone()),
            instance: m.provider_instance.clone(),
            context: m.context_label().into(),
            generation: m.generation,
            platform: device.platform.clone(),
            id: device.id.clone(),
            serial: device.serial.clone(),
            boot: device.boot_id.clone(),
            port,
            stream: device.stream_port.is_some(),
        })
    }

    pub(crate) fn available(&self, state: &AppState) -> bool {
        state.is_live()
            && !state.machines_cached
            && state.find_machine_by_key(&self.key).is_some_and(|m| {
                m.is_running()
                    && !m.is_stale()
                    && state.is_peer_reachable(&m.owner, m.reachable)
                    && (self.owner.is_some() || !state.machine_ambiguous_for_local_intent(m))
                    && m.emulators
                        .iter()
                        .any(|e| Self::new(m, e).as_ref() == Some(self))
            })
    }

    pub(crate) fn arguments(&self) -> String {
        let mut args = serde_json::json!({"machine": self.machine, "instance": self.instance,
            "guest_port": self.port, "listen_host":"127.0.0.1", "listen_port":0,
            "duration_seconds":3600});
        if let Some(owner) = &self.owner {
            args["owner"] = owner.as_str().into();
        }
        args.to_string()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) target: Target,
    pub(crate) interactive: bool,
    pub(crate) reuse: Option<String>,
}

impl AppState {
    pub(crate) fn view_emulator(&mut self, target: Target) {
        if target.stream {
            self.open_emulator(target, crate::emulator_stream::Mode::ViewOnly);
            return;
        }
        if !target.available(self) || self.viewing_emulators.contains(&target) {
            self.set_error("Refresh the machine and check that this emulator is available.");
            return;
        }
        let interactive = self.interactive_emulator.as_ref() == Some(&target);
        self.interactive_emulator = None;
        let reuse = self
            .operations
            .iter()
            .find(|op| {
                op.capability == sw_names::MACHINE_FORWARD_V1
                    && !op.terminal
                    && !op.cancel_requested
                    && op.machine.as_deref() == Some(&target.key)
                    && op.context.as_deref() == Some(&target.context)
                    && op.forward_port == Some(target.port.get())
            })
            .map(|op| op.id.clone());
        if let Some(backend) = &self.backend {
            let request = Request {
                target: target.clone(),
                interactive,
                reuse,
            };
            if backend.send(BackendCommand::ViewEmulator(Box::new(request))) {
                self.viewing_emulators.insert(target);
                self.set_toast("Opening emulator screen…");
            } else {
                self.set_error("Viewer worker unavailable. Restart Somewhere Desktop.");
            }
        } else if reuse.is_none() {
            // Headless fixture dispatch. Never start a host process from a scene.
            self.submit_intent(
                sw_names::MACHINE_FORWARD_V1,
                target.arguments(),
                format!("View {}", target.serial),
                Some(target.key),
                Some(target.port.get()),
            );
        }
    }
}

fn command_error(binary: &str, err: io::Error) -> String {
    if err.kind() == io::ErrorKind::NotFound {
        let package = if binary == "adb" {
            "Android SDK Platform-Tools"
        } else {
            "scrcpy"
        };
        format!(
            "Cannot find {binary}. Install {package} and add {binary} to PATH, then restart Somewhere Desktop."
        )
    } else {
        format!("Cannot run {binary}: {err}")
    }
}

fn arguments(
    target: &Target,
    host: &str,
    port: u16,
    interactive: bool,
) -> Result<(Vec<String>, Vec<String>), String> {
    if host != "127.0.0.1" || port == 0 {
        return Err("The ADB forward must listen on 127.0.0.1 with a non-zero port.".into());
    }
    for label in [&target.machine, &target.serial] {
        if label.is_empty()
            || label.len() > 129
            || label.starts_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
        {
            return Err("Invalid machine name or emulator serial. Refresh the inventory.".into());
        }
    }
    let endpoint = format!("127.0.0.1:{port}");
    let adb = vec!["connect".into(), endpoint.clone()];
    let mut scrcpy = vec![
        "-s".into(),
        endpoint,
        "--window-title".into(),
        format!("{} · {}", target.machine, target.serial),
    ];
    if !interactive {
        scrcpy.push("--no-control".into());
    }
    Ok((adb, scrcpy))
}

#[expect(
    clippy::disallowed_methods,
    reason = "external scrcpy viewer owns and reaps its child processes"
)]
fn command(name: &str) -> Command {
    let mut cmd = Command::new(name);
    cmd.stdin(Stdio::null());
    cmd
}

pub(crate) fn run(request: &Request, host: &str, port: u16) -> Result<(), String> {
    if request.target.stream || request.target.platform != "android" {
        return Err("ADB requires an Android emulator without a video stream.".into());
    }
    let (adb, scrcpy) = arguments(&request.target, host, port, request.interactive)?;
    let output = command("adb")
        .args(&adb)
        .output()
        .map_err(|e| command_error("adb", e))?;
    // adb may exit successfully even when its daemon reports a connection failure.
    let response = String::from_utf8_lossy(&output.stdout);
    if !output.status.success()
        || !response.lines().any(|line| {
            line.strip_prefix("connected to ")
                .or_else(|| line.strip_prefix("already connected to "))
                == Some(&adb[1])
        })
    {
        return Err("ADB could not connect. Check the emulator, authorise this host and verify the raw TCP forward.".into());
    }
    let status = command("scrcpy")
        .args(scrcpy)
        .status()
        .map_err(|e| command_error("scrcpy", e))?;
    if !status.success() {
        return Err(
            "scrcpy exited with an error. Check ADB authorisation and the emulator connection."
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        let state = AppState::scene_machines_mobile();
        let m = &state.machines[0];
        Target::new(m, &m.emulators[0]).expect("fixture target")
    }

    #[test]
    fn peer_forward_names_the_owner_even_with_a_local_namesake() {
        let mut state = AppState::scene_machines_mobile_embedded();
        let local = &state.embedded_emulator.as_ref().unwrap().request.target;
        let args: serde_json::Value = serde_json::from_str(&local.arguments()).unwrap();
        assert!(args.get("owner").is_none());
        let mac = state
            .find_machine_by_key("dmn_02mac:apple/ios-sim-01")
            .unwrap();
        let remote = Target::new(mac, &mac.emulators[0]).unwrap();
        let args: serde_json::Value = serde_json::from_str(&remote.arguments()).unwrap();
        assert_eq!(args["owner"], "dmn_02mac");
        assert_eq!(args["machine"], "apple/ios-sim-01");
        state.machines[0].machine = remote.machine.clone();
        assert!(
            state.machine_ambiguous_for_local_intent(
                state.find_machine_by_key(&remote.key).unwrap()
            )
        );
        assert!(remote.available(&state));
        state.peer_reachable.insert("dmn_02mac".into(), false);
        assert!(!remote.available(&state));
    }

    #[test]
    fn loopback_commands_and_explicit_control() {
        let t = target();
        let payload: serde_json::Value = serde_json::from_str(&t.arguments()).expect("forward");
        assert_eq!(payload["guest_port"], 5555);
        assert_eq!(payload["listen_port"], 0);
        assert_eq!(payload["instance"], t.instance);
        for interactive in [false, true] {
            let (adb, viewer) = arguments(&t, "127.0.0.1", 49152, interactive).expect("args");
            assert_eq!(adb, ["connect", "127.0.0.1:49152"]);
            assert_eq!(
                &viewer[..4],
                [
                    "-s",
                    "127.0.0.1:49152",
                    "--window-title",
                    "boat/android-01 · emulator-5554"
                ]
            );
            assert_eq!(viewer.iter().any(|arg| arg == "--no-control"), !interactive);
        }
    }

    #[test]
    fn refuses_unsafe_titles_and_endpoints() {
        let mut t = target();
        for host in ["localhost", "127.0.0.1:12", "192.168.1.3", "127.0.0.1\n"] {
            assert!(arguments(&t, host, 1, false).is_err());
        }
        assert!(arguments(&t, "127.0.0.1", 0, false).is_err());
        for bad in ["--help", "x\ny", "a;echo", "a\0b"] {
            t.serial = bad.into();
            assert!(arguments(&t, "127.0.0.1", 5555, false).is_err());
        }
    }

    #[test]
    fn missing_tools_name_the_install_and_path_fix() {
        for binary in ["adb", "scrcpy"] {
            let msg = command_error(binary, io::ErrorKind::NotFound.into());
            assert!(msg.contains(binary) && msg.contains("Install") && msg.contains("PATH"));
        }
    }

    #[test]
    fn stale_boot_and_unreachable_machine_cannot_launch() {
        let mut state = AppState::scene_machines_mobile();
        let t = target();
        assert!(t.available(&state));
        state.machines[0].reachable = false;
        assert!(!t.available(&state));
        state.machines[0].reachable = true;
        state.machines[0].emulators[0].boot_id.push('2');
        assert!(!t.available(&state));
    }
}

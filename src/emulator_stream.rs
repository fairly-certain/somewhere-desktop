//! One embedded viewer. A new connection always gets a new surface and input queue.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
};

use rune::NativeSurface;

use crate::backend::BackendCommand;
use crate::emulator_viewer::Target;
use crate::state::{AppState, MachineDetailTab, Section};

pub(crate) mod wire;
pub(crate) mod ws;
use wire::{Codec, Grant};
pub(crate) use wire::{Control, Mode};

#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub(crate) target: Target,
    pub(crate) mode: Mode,
    pub(crate) surface: NativeSurface,
    pub(crate) stop: Arc<AtomicBool>,
}

impl Request {
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Viewer {
    pub(crate) request: Request,
    pub(crate) granted_mode: Mode,
    pub(crate) codec: Option<Codec>,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) frames_rendered: u64,
    pub(crate) fps: f32,
    pub(crate) controller: String,
    pub(crate) status_label: &'static str,
    pub(crate) error: Option<String>,
    pub(crate) touch: Option<(u16, u16)>,
    pub(crate) controls: Option<SyncSender<Control>>,
}

impl Viewer {
    pub(crate) fn grant(&mut self, grant: Grant, controls: Option<SyncSender<Control>>) {
        self.granted_mode = grant.mode;
        self.codec = Some(grant.codec);
        self.width = grant.width;
        self.height = grant.height;
        self.controller = if grant.mode == Mode::Interactive {
            "human"
        } else {
            "unknown"
        }
        .into();
        self.controls = controls;
        self.status_label = "Waiting for video";
    }

    pub(crate) fn fail(&mut self, error: String) {
        self.request.cancel();
        self.status_label = "Disconnected";
        self.error = Some(error);
        self.controller = "unknown".into();
        self.granted_mode = Mode::ViewOnly;
        self.controls = None;
        self.touch = None;
        self.fps = 0.0;
    }

    pub(crate) fn interactive(&self) -> bool {
        self.granted_mode == Mode::Interactive && !self.request.stopped()
    }

    pub(crate) fn send(&mut self, control: Control) {
        if !self.interactive() || self.frames_rendered == 0 && !matches!(control, Control::Release)
        {
            return;
        }
        let release = matches!(control, Control::Release);
        if let Some(sender) = &self.controls
            && sender.try_send(control).is_err()
        {
            // Never strand a pressed key or a grant if the worker has stalled.
            self.fail("Input queue unavailable. Reopen the emulator viewer.".into());
            return;
        }
        if release {
            self.granted_mode = Mode::ViewOnly;
            self.controller = if self.controls.is_some() {
                "unknown"
            } else {
                "agent"
            }
            .into();
            self.touch = None;
        }
    }
}

impl AppState {
    pub(crate) fn close_emulator(&mut self) {
        if let Some(viewer) = self.embedded_emulator.take() {
            viewer.request.cancel();
        }
    }

    pub(crate) fn check_emulator(&mut self) {
        if let Some(v) = &self.embedded_emulator
            && (self.section != Section::Machines
                || self.machine_tab != MachineDetailTab::Access
                || self.selected_machine.as_ref() != Some(&v.request.target.key)
                || !v.request.target.available(self))
        {
            self.close_emulator();
        }
    }

    pub(crate) fn viewer_for(&mut self, owner: &Arc<AtomicBool>) -> Option<&mut Viewer> {
        self.embedded_emulator
            .as_mut()
            .filter(|v| Arc::ptr_eq(owner, &v.request.stop) && !v.request.stopped())
    }

    pub(crate) fn open_emulator(&mut self, target: Target, mode: Mode) {
        if !target.stream
            || !target.available(self)
            || self.selected_machine.as_ref() != Some(&target.key)
            || (mode == Mode::Interactive
                && !self.embedded_emulator.as_ref().is_some_and(|v| {
                    v.request.target == target
                        && !v.request.stopped()
                        && v.frames_rendered > 0
                        && !v.interactive()
                }))
        {
            self.set_error("Refresh the machine and view this emulator before taking control.");
            return;
        }
        self.close_emulator();
        let request = Request {
            target,
            mode,
            surface: NativeSurface::new(),
            stop: Arc::default(),
        };
        let mut viewer = Viewer {
            request: request.clone(),
            granted_mode: Mode::ViewOnly,
            codec: None,
            width: 0,
            height: 0,
            frames_rendered: 0,
            fps: 0.0,
            controller: "unknown".into(),
            status_label: "Connecting",
            error: None,
            controls: None,
            touch: None,
        };
        if let Some(worker) = &self.backend {
            if !cfg!(feature = "plugged-in-live") {
                viewer.fail("Embedded video requires a Desktop build with plugged-in-live.".into());
            } else if !worker.send(BackendCommand::StreamEmulator(Box::new(request))) {
                viewer.fail("Viewer worker unavailable. Restart Somewhere Desktop.".into());
            }
        } else {
            // A scene never opens sockets or submits real operations.
            viewer.grant(
                Grant {
                    mode,
                    codec: Codec::H265,
                    width: 1080,
                    height: 2160,
                },
                None,
            );
            if mode == Mode::ViewOnly {
                viewer.controller = "agent".into();
            }
            let mut bridge = plugged_in_desktop_surface::RuneVideoBridge::without_wgpu();
            match bridge.push_test_card(&request.surface, 360, 720, 42) {
                Ok(_) => {
                    viewer.frames_rendered = 42;
                    viewer.fps = 30.0;
                    viewer.status_label = "Preview";
                }
                Err(e) => viewer.fail(format!("Cannot display the test card: {e}")),
            }
        }
        self.embedded_emulator = Some(viewer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_simulator_requires_a_boot_and_stream_and_never_uses_adb() {
        let scene = AppState::scene_machines_mobile_embedded();
        let mac = scene
            .find_machine_by_key("dmn_02mac:apple/ios-sim-01")
            .unwrap();
        let mut device = mac.emulators[0].clone();
        let target = Target::new(mac, &device).unwrap();
        assert!(target.stream);
        assert_eq!(target.port.get(), 27183);
        assert!(target.available(&scene));

        device.adb_port = std::num::NonZeroU16::new(5555);
        assert_eq!(Target::new(mac, &device).as_ref(), Some(&target));
        device.stream_port = None;
        assert!(Target::new(mac, &device).is_none());
        device.stream_port = Some(target.port);
        device.boot_id.clear();
        assert!(Target::new(mac, &device).is_none());
        device.boot_id = target.boot;
        device.state = "stopped".into();
        assert!(Target::new(mac, &device).is_none());
        device.state = "ready".into();
        device.platform = "unknown".into();
        assert!(Target::new(mac, &device).is_none());
    }

    #[test]
    fn stream_wins_over_adb_and_stale_boot_invalidates_the_viewer() {
        let mut s = AppState::scene_machines_mobile_embedded();
        let viewer = s.embedded_emulator.as_ref().unwrap();
        let request = viewer.request.clone();
        let args: serde_json::Value = serde_json::from_str(&request.target.arguments()).unwrap();
        assert_eq!(args["guest_port"], 7001);
        assert_eq!(args["listen_host"], "127.0.0.1");
        assert_eq!(args["listen_port"], 0);
        s.machines[0].emulators[0].boot_id.push('2');
        s.check_emulator();
        assert!(s.embedded_emulator.is_none());
        assert!(request.stopped());
        s.open_emulator(request.target, Mode::Interactive);
        assert!(s.embedded_emulator.is_none());
    }

    #[test]
    fn never_open_an_adb_port_as_a_stream_or_revert_to_adb_for_missing_boot() {
        let mut s = AppState::scene_machines_mobile();
        let m = &mut s.machines[0];
        m.emulators[0].stream_port = m.emulators[0].adb_port;
        assert!(Target::new(m, &m.emulators[0]).is_none());
        m.emulators[0].stream_port = std::num::NonZeroU16::new(7001);
        m.emulators[0].boot_id.clear();
        assert!(Target::new(m, &m.emulators[0]).is_none());
    }

    #[test]
    fn queue_pressure_closes_instead_of_losing_release() {
        let mut s = AppState::scene_machines_mobile_embedded();
        let target = s.embedded_emulator.as_ref().unwrap().request.target.clone();
        s.open_emulator(target, Mode::Interactive);
        let v = s.embedded_emulator.as_mut().unwrap();
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        v.controls = Some(tx);
        v.send(Control::Text("a".into()));
        v.send(Control::Release);
        assert!(v.request.stopped());
        assert!(!v.interactive());
    }
}

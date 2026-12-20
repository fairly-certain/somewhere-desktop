//! One embedded viewer. A new connection always gets a new surface and input queue.
use std::io;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
};

#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(test)]
use std::sync::atomic::AtomicU64;

use rune::NativeSurface;

use crate::backend::BackendCommand;
use crate::emulator_viewer::Target;
use crate::state::{AppState, MachineDetailTab, Section};

pub(crate) mod wire;
pub(crate) mod ws;
use wire::{Codec, Grant};
pub(crate) use wire::{Control, Mode};

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct PipeFds {
    pub(crate) rx: OwnedFd,
    pub(crate) tx: OwnedFd,
}

#[cfg(unix)]
impl PipeFds {
    fn new() -> io::Result<Self> {
        let (rx, tx) = create_nonblocking_cloexec_pipe()?;
        Ok(Self { rx, tx })
    }

    pub(crate) fn notify(&self) {
        loop {
            match rustix::io::write(&self.tx, &[1u8]) {
                Ok(_) => return,
                Err(rustix::io::Errno::INTR) => continue,
                // EAGAIN means unread bytes are already queued; EPIPE means reader closed.
                Err(_) => return,
            }
        }
    }

    pub(crate) fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            match rustix::io::read(&self.rx, &mut buf) {
                Ok(0) => return,
                Ok(_) => continue,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => return,
                Err(_) => return,
            }
        }
    }
}

#[cfg(all(
    unix,
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
    )
))]
fn create_nonblocking_cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix::pipe::{PipeFlags, pipe_with};
    Ok(pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?)
}

#[cfg(all(
    unix,
    not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
    ))
))]
fn create_nonblocking_cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (rx, tx) = rustix::pipe::pipe()?;
    rustix::io::fcntl_setfd(&rx, rustix::io::FdFlags::CLOEXEC)?;
    rustix::io::fcntl_setfd(&tx, rustix::io::FdFlags::CLOEXEC)?;
    rustix::io::ioctl_fionbio(&rx, true)?;
    rustix::io::ioctl_fionbio(&tx, true)?;
    Ok((rx, tx))
}

#[derive(Debug, Default)]
pub(crate) struct WakeHandle {
    #[cfg(unix)]
    pipe: Mutex<Option<Arc<PipeFds>>>,
    #[cfg(test)]
    poll_wakes: AtomicU64,
}

impl WakeHandle {
    #[cfg(unix)]
    pub(crate) fn init(&self) -> io::Result<Arc<PipeFds>> {
        let mut slot = self
            .pipe
            .lock()
            .map_err(|_| io::Error::other("Wake pipe lock poisoned"))?;
        if let Some(existing) = slot.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let fds = Arc::new(PipeFds::new()?);
        *slot = Some(Arc::clone(&fds));
        Ok(fds)
    }

    pub(crate) fn notify(&self) {
        #[cfg(unix)]
        if let Ok(slot) = self.pipe.lock()
            && let Some(fds) = slot.as_ref()
        {
            fds.notify();
        }
    }

    pub(crate) fn close(&self) {
        #[cfg(unix)]
        if let Ok(mut slot) = self.pipe.lock() {
            *slot = None;
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn has_pipe(&self) -> bool {
        self.pipe.lock().is_ok_and(|slot| slot.is_some())
    }

    #[cfg(test)]
    pub(crate) fn record_poll_wake(&self) {
        self.poll_wakes.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn poll_wakes(&self) -> u64 {
        self.poll_wakes.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CancelHandle {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) wake_handle: Arc<WakeHandle>,
}

impl CancelHandle {
    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake_handle.notify();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub(crate) target: Target,
    pub(crate) mode: Mode,
    pub(crate) surface: NativeSurface,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) wake_handle: Arc<WakeHandle>,
}

impl Request {
    pub(crate) fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            stop: self.stop.clone(),
            wake_handle: self.wake_handle.clone(),
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn wake(&self) {
        self.wake_handle.notify();
    }

    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake_handle.notify();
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
        if let Some(sender) = &self.controls {
            if sender.try_send(control).is_err() {
                // Never strand a pressed key or a grant if the worker has stalled.
                self.fail("Input queue unavailable. Reopen the emulator viewer.".into());
                return;
            }
            self.request.wake();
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
            wake_handle: Arc::default(),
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
            let frame = portrait_preview_frame(360, 720, 42);
            match bridge.push_frame(&request.surface, &frame) {
                Ok(_) => {
                    viewer.frames_rendered = 42;
                    viewer.fps = 30.0;
                    viewer.status_label = "Preview";
                }
                Err(e) => viewer.fail(format!("Cannot display the preview frame: {e}")),
            }
        }
        self.embedded_emulator = Some(viewer);
    }
}

/// Builds a clean 1:2 portrait NV12 preview frame for offline fixture scenes so embedded
/// mobile viewers never display a cropped 16:9 bitmap or mismatched `1920X1080` caption.
fn portrait_preview_frame(width: u32, height: u32, frame_id: u32) -> plugged_in_media::VideoFrame {
    use plugged_in_media::{ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat, VideoFrame};

    let mut nv12 = Nv12Buffer::new(width, height, ColorMatrix::Bt709Full);
    let fill_rect = |buf: &mut Nv12Buffer,
                     x0: u32,
                     y0: u32,
                     x1: u32,
                     y1: u32,
                     y_val: u8,
                     u_val: u8,
                     v_val: u8| {
        let x0 = x0.min(buf.width);
        let x1 = x1.min(buf.width);
        let y0 = y0.min(buf.height);
        let y1 = y1.min(buf.height);
        for y in y0..y1 {
            let row = y as usize * buf.y_stride;
            for x in x0..x1 {
                buf.y_plane[row + x as usize] = y_val;
            }
        }
        for y in (y0 / 2)..(y1 / 2) {
            let row = y as usize * buf.uv_stride;
            for x in (x0 / 2)..(x1 / 2) {
                buf.uv_plane[row + x as usize * 2] = u_val;
                buf.uv_plane[row + x as usize * 2 + 1] = v_val;
            }
        }
    };

    // Dark slate screen background.
    fill_rect(&mut nv12, 0, 0, width, height, 28, 130, 126);
    // Subtle status bar strip + notch/pill indicator.
    fill_rect(&mut nv12, 0, 0, width, 44, 42, 130, 126);
    fill_rect(
        &mut nv12,
        width / 2 - 44,
        14,
        width / 2 + 44,
        30,
        16,
        128,
        128,
    );
    // App header card.
    fill_rect(&mut nv12, 24, 68, width - 24, 164, 52, 148, 110);
    // Accent stripe across header (blue/teal in BT.709 YUV).
    fill_rect(&mut nv12, 24, 68, width - 24, 76, 132, 182, 86);
    // Two content placeholder cards.
    fill_rect(&mut nv12, 24, 188, width - 24, 340, 44, 132, 124);
    fill_rect(&mut nv12, 24, 364, width - 24, 516, 44, 132, 124);
    // Primary action pill near bottom.
    fill_rect(&mut nv12, 48, 560, width - 48, 616, 128, 186, 84);
    // Bottom home gesture bar.
    fill_rect(
        &mut nv12,
        width / 2 - 64,
        height - 22,
        width / 2 + 64,
        height - 14,
        200,
        128,
        128,
    );

    VideoFrame {
        frame_id,
        width,
        height,
        pixel_format: PixelFormat::Nv12,
        matrix: ColorMatrix::Bt709Full,
        is_keyframe: true,
        capture_ts_us: 0,
        decode_done_us: 0,
        backing: FrameBacking::CpuNv12(nv12),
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

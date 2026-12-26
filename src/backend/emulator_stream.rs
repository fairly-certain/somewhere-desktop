//! A stream owns its forward, socket and decoder. Only this worker writes to the socket.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::Duration;

use plugged_in_media::now_monotonic_us;
use rune::AppHandle;
use sw_client_core::{Core, Outcome, Subscription};

use super::{BackendCommand, emulator::live_forward, worker_submit::handle_submit_intent};
#[cfg(unix)]
use crate::emulator_stream::PipeFds;
use crate::emulator_stream::{
    CancelHandle, Control, Mode, Request, WakeHandle,
    wire::{self, Frame},
    ws,
};
use crate::state::AppState;

#[cfg(feature = "plugged-in-live")]
mod decode;

#[derive(Default)]
pub(super) struct Worker(Option<(CancelHandle, JoinHandle<()>)>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    fn stop(&mut self) {
        if let Some((cancel, task)) = self.0.take() {
            cancel.cancel();
            drop(task.join());
        }
    }

    pub(super) fn start(
        &mut self,
        core: Option<Arc<Core>>,
        app: &AppHandle<AppState>,
        worker: &mpsc::Sender<BackendCommand>,
        subs: &mut Vec<Arc<Subscription>>,
        view_cache: &Arc<super::views::ViewSnapshotCache>,
        request: Request,
    ) {
        self.stop();
        if request.stopped() {
            return;
        }
        let target = &request.target;
        let cancel = request.cancel_handle();
        let fail = |msg: &str| {
            cancel.wake_handle.close();
            finish(app, &cancel.stop, msg.to_owned());
        };
        let Some(core) = core else {
            return fail("Reconnect to the daemon before viewing.");
        };
        if !target.stream || core.context().as_deref().unwrap_or("default") != target.context {
            return fail("Check the active context and refresh the emulator stream.");
        }
        let Some((id, owned)) = handle_submit_intent(
            &core,
            app,
            worker,
            subs,
            view_cache,
            sw_names::MACHINE_FORWARD_V1.into(),
            target.arguments(),
            format!("Stream emulator on {}", target.machine),
            Some(target.key.clone()),
            Some(target.context.clone()),
            Some(target.port.get()),
            false,
            None,
        ) else {
            return fail("Cannot open the emulator forward. Check Operations.");
        };
        let ui = app.clone();
        let forward = Forward {
            core,
            id,
            owned,
            app: app.clone(),
        };
        let thread_cancel = cancel.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "Worker joins this thread before takeover or shutdown"
        )]
        // ast-grep-ignore: no-bare-thread-spawn-backend -- home(per-session emulator stream thread joined before takeover or shutdown)
        let started = std::thread::Builder::new()
            .name("emulator-stream".into())
            .spawn(move || {
                let _close_wake = CloseWake::new(request.wake_handle.clone());
                let result = launch(&forward, &ui, &request);
                if let Err(message) = result {
                    finish(&ui, &request.stop, message);
                }
                // Dropping the forward, request, and CloseWake also covers failure and unwind.
            });
        match started {
            Ok(task) => self.0 = Some((thread_cancel, task)),
            Err(e) => fail(&format!("Cannot start emulator worker: {e}")),
        }
    }
}

struct CloseWake(Option<Arc<WakeHandle>>);

impl CloseWake {
    fn new(wake_handle: Arc<WakeHandle>) -> Self {
        Self(Some(wake_handle))
    }

    #[cfg(unix)]
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CloseWake {
    fn drop(&mut self) {
        if let Some(wake_handle) = self.0.take() {
            wake_handle.close();
        }
    }
}

struct Forward {
    core: Arc<Core>,
    app: AppHandle<AppState>,
    id: String,
    owned: bool,
}

impl Drop for Forward {
    fn drop(&mut self) {
        if self.owned
            && !self
                .core
                .cancel(self.id.clone())
                .is_ok_and(|s| s.outcome == Outcome::Accepted)
        {
            let msg = format!(
                "Could not confirm cleanup. Check emulator forward {} in Operations.",
                self.id
            );
            // ast-grep-ignore: no-unconditional-ui-update -- forward cleanup failure surfaces error toast
            self.app.update(move |s, _| s.set_error(msg));
        }
    }
}

fn finish(app: &AppHandle<AppState>, owner: &Arc<AtomicBool>, message: String) {
    let owner = owner.clone();
    app.update_if(move |s, _| {
        if let Some(v) = s.viewer_for(&owner) {
            v.fail(message);
            true
        } else {
            false
        }
    });
}

fn launch(forward: &Forward, app: &AppHandle<AppState>, request: &Request) -> Result<(), String> {
    let endpoint = live_forward(&forward.core, app, &forward.id, &request.target, || {
        request.stopped()
    })?;
    let owner = request.stop.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    app.update_if(move |s, _| {
        let had = s.embedded_emulator.is_some();
        s.check_emulator();
        let _sent = tx.send(s.viewer_for(&owner).is_some());
        had && s.embedded_emulator.is_none()
    });
    let mut available = false;
    for _ in 0..60 {
        if request.stopped() {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(valid) => {
                available = valid;
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
    if !available || request.stopped() {
        return Err("Emulator changed. Refresh before viewing.".into());
    }
    let socket = TcpStream::connect_timeout(&endpoint.addr, Duration::from_millis(500))
        .map_err(|e| format!("Cannot connect to the emulator stream: {e}"))?;
    run(socket, endpoint.raw_tcp, app, request).map_err(|e| format!("Emulator stream: {e}"))
}

const HANDSHAKE_TIMEOUT_US: u64 = 15_000_000;
const FRAME_STALL_TIMEOUT_US: u64 = 30_000_000;
#[cfg(unix)]
const WRITE_TIMEOUT_US: u64 = 2_000_000;

#[cfg(not(unix))]
const STREAM_READ_TIMEOUT: Duration = Duration::from_millis(12);

#[cfg(unix)]
enum WaitOutcome {
    Socket,
    Wake,
    Timeout,
}

#[cfg(unix)]
fn remaining_timespec(remaining_us: u64) -> rustix::event::Timespec {
    // Cap at i32::MAX ms so platforms without ppoll (such as macOS) never return EINVAL.
    let capped_us = remaining_us.min(i32::MAX as u64 * 1_000);
    rustix::event::Timespec {
        tv_sec: (capped_us / 1_000_000) as rustix::event::Secs,
        tv_nsec: ((capped_us % 1_000_000) * 1_000) as _,
    }
}

fn remaining_us(deadline_us: u64, message: &'static str) -> io::Result<u64> {
    deadline_us
        .checked_sub(now_monotonic_us())
        .filter(|&r| r > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, message))
}

#[cfg(unix)]
fn wait_fds(
    socket: &TcpStream,
    wake: &PipeFds,
    socket_events: rustix::event::PollFlags,
    remaining_us: u64,
    #[cfg_attr(not(test), allow(unused_variables))] wake_handle: &WakeHandle,
) -> io::Result<WaitOutcome> {
    use rustix::event::{PollFd, PollFlags, poll};
    let timeout = remaining_timespec(remaining_us);
    let mut fds = [
        PollFd::new(socket, socket_events),
        PollFd::new(&wake.rx, PollFlags::IN),
    ];
    match poll(&mut fds, Some(&timeout)) {
        Ok(0) => {
            #[cfg(test)]
            wake_handle.record_poll_wake();
            Ok(WaitOutcome::Timeout)
        }
        Ok(_) => {
            #[cfg(test)]
            wake_handle.record_poll_wake();
            let wake_revents = fds[1].revents();
            let sock_revents = fds[0].revents();
            if wake_revents.intersects(PollFlags::ERR | PollFlags::NVAL | PollFlags::HUP) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "Emulator stream wake pipe closed",
                ));
            }
            if wake_revents.contains(PollFlags::IN) {
                return Ok(WaitOutcome::Wake);
            }
            if sock_revents.contains(PollFlags::NVAL) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "Emulator stream socket closed",
                ));
            }
            // Preserve socket retries on POLLHUP so remaining buffered bytes drain first.
            if !sock_revents.is_empty() {
                return Ok(WaitOutcome::Socket);
            }
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Emulator stream wait ended unexpectedly",
            ))
        }
        Err(rustix::io::Errno::INTR) => Ok(WaitOutcome::Socket),
        Err(e) => Err(e.into()),
    }
}

#[cfg(unix)]
fn write_nonblocking(
    socket: &mut TcpStream,
    data: &[u8],
    wake: &PipeFds,
    stop: &AtomicBool,
    wake_handle: &WakeHandle,
    deadline_us: u64,
    renotify: &mut bool,
) -> io::Result<usize> {
    loop {
        check_open(stop)?;
        let _remaining = remaining_us(deadline_us, "Bridge write timed out")?;
        match socket.write(data) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let remaining = remaining_us(deadline_us, "Bridge write timed out")?;
                if matches!(
                    wait_fds(
                        socket,
                        wake,
                        rustix::event::PollFlags::OUT,
                        remaining,
                        wake_handle,
                    )?,
                    WaitOutcome::Wake
                ) {
                    // Drain so we can keep waiting for POLLOUT/stop without spinning, then
                    // re-signal once the whole write finishes so queued wakes are not lost.
                    wake.drain();
                    *renotify = true;
                }
            }
            other => return other,
        }
    }
}

#[cfg(unix)]
fn write_all_with_deadline(
    socket: &mut TcpStream,
    mut buf: &[u8],
    wake: &PipeFds,
    stop: &AtomicBool,
    wake_handle: &WakeHandle,
    deadline_us: u64,
) -> io::Result<()> {
    let mut renotify = false;
    let result = loop {
        if buf.is_empty() {
            break Ok(());
        }
        match write_nonblocking(
            socket,
            buf,
            wake,
            stop,
            wake_handle,
            deadline_us,
            &mut renotify,
        ) {
            Ok(0) => {
                break Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
        }
    };
    if renotify {
        wake.notify();
    }
    result
}

#[cfg(unix)]
struct SocketWriter {
    socket: TcpStream,
    wake: Arc<PipeFds>,
    stop: Arc<AtomicBool>,
    wake_handle: Arc<WakeHandle>,
    timeout_us: u64,
}

#[cfg(unix)]
impl Write for SocketWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let deadline_us = now_monotonic_us().saturating_add(self.timeout_us);
        let mut renotify = false;
        let result = write_nonblocking(
            &mut self.socket,
            data,
            &self.wake,
            &self.stop,
            &self.wake_handle,
            deadline_us,
            &mut renotify,
        );
        if renotify {
            self.wake.notify();
        }
        result
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let deadline_us = now_monotonic_us().saturating_add(self.timeout_us);
        write_all_with_deadline(
            &mut self.socket,
            buf,
            &self.wake,
            &self.stop,
            &self.wake_handle,
            deadline_us,
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

struct Pump<'a, F> {
    reader: &'a mut TcpStream,
    #[cfg(unix)]
    wake: &'a PipeFds,
    #[cfg(unix)]
    stop: &'a AtomicBool,
    #[cfg(unix)]
    wake_handle: &'a WakeHandle,
    tick: F,
    deadline_us: u64,
}

#[cfg(unix)]
impl<F: FnMut() -> io::Result<()>> Read for Pump<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            (self.tick)()?;
            let _remaining = remaining_us(self.deadline_us, "Bridge stopped responding")?;
            match self.reader.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let remaining = remaining_us(self.deadline_us, "Bridge stopped responding")?;
                    if matches!(
                        wait_fds(
                            self.reader,
                            self.wake,
                            rustix::event::PollFlags::IN,
                            remaining,
                            self.wake_handle,
                        )?,
                        WaitOutcome::Wake
                    ) {
                        self.wake.drain();
                    }
                }
                result => return result,
            }
        }
    }
}

#[cfg(not(unix))]
impl<F: FnMut() -> io::Result<()>> Read for Pump<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            (self.tick)()?;
            let _remaining = remaining_us(self.deadline_us, "Bridge stopped responding")?;
            match self.reader.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                result => return result,
            }
        }
    }
}

#[cfg(unix)]
impl<F> Write for Pump<'_, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let deadline_us = self
            .deadline_us
            .min(now_monotonic_us().saturating_add(WRITE_TIMEOUT_US));
        let mut renotify = false;
        let result = write_nonblocking(
            self.reader,
            data,
            self.wake,
            self.stop,
            self.wake_handle,
            deadline_us,
            &mut renotify,
        );
        if renotify {
            self.wake.notify();
        }
        result
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let deadline_us = self
            .deadline_us
            .min(now_monotonic_us().saturating_add(WRITE_TIMEOUT_US));
        write_all_with_deadline(
            self.reader,
            buf,
            self.wake,
            self.stop,
            self.wake_handle,
            deadline_us,
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        self.reader.flush()
    }
}

#[cfg(not(unix))]
impl<F> Write for Pump<'_, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.reader.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.reader.flush()
    }
}

struct Connection {
    socket: TcpStream,
    #[cfg(unix)]
    wake: Arc<PipeFds>,
    #[cfg(unix)]
    wake_handle: Arc<WakeHandle>,
    writer: Box<dyn Write + Send>,
    websocket: Option<ws::State>,
    grant: wire::Grant,
    controls: mpsc::Receiver<Control>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        #[cfg(unix)]
        self.wake_handle.close();
    }
}

fn check_open(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(io::Error::other("Viewer closed"))
    } else {
        Ok(())
    }
}

impl Connection {
    fn open(
        socket: TcpStream,
        raw_tcp: bool,
        request: &Request,
    ) -> io::Result<(Self, mpsc::SyncSender<Control>)> {
        Self::open_with_timeout(socket, raw_tcp, request, HANDSHAKE_TIMEOUT_US)
    }

    fn open_with_timeout(
        mut socket: TcpStream,
        raw_tcp: bool,
        request: &Request,
        handshake_timeout_us: u64,
    ) -> io::Result<(Self, mpsc::SyncSender<Control>)> {
        #[cfg(unix)]
        let wake = request.wake_handle.init()?;
        #[cfg(unix)]
        let mut close_on_err = CloseWake::new(request.wake_handle.clone());
        check_open(&request.stop)?;
        socket.set_nodelay(true)?;
        #[cfg(unix)]
        socket.set_nonblocking(true)?;
        #[cfg(not(unix))]
        {
            socket.set_write_timeout(Some(Duration::from_secs(2)))?;
            socket.set_read_timeout(Some(STREAM_READ_TIMEOUT))?;
        }
        let mut websocket = (!raw_tcp).then(ws::State::default);
        let writer = socket.try_clone()?;
        #[cfg(unix)]
        let writer = SocketWriter {
            socket: writer,
            wake: Arc::clone(&wake),
            stop: request.stop.clone(),
            wake_handle: request.wake_handle.clone(),
            timeout_us: WRITE_TIMEOUT_US,
        };
        let mut pump = Pump {
            reader: &mut socket,
            #[cfg(unix)]
            wake: &wake,
            #[cfg(unix)]
            stop: &request.stop,
            #[cfg(unix)]
            wake_handle: &request.wake_handle,
            tick: || check_open(&request.stop),
            deadline_us: now_monotonic_us().saturating_add(handshake_timeout_us),
        };
        let (grant, writer): (_, Box<dyn Write + Send>) = if let Some(state) = &mut websocket {
            let port = pump.reader.peer_addr()?.port();
            ws::upgrade(&mut pump, port)?;
            let grant = wire::handshake(
                &mut ws::Stream(pump, state),
                request.mode,
                &request.target.boot,
            )?;
            (grant, Box::new(ws::Writer(writer)))
        } else {
            let grant = wire::handshake(&mut pump, request.mode, &request.target.boot)?;
            (grant, Box::new(writer))
        };
        let (tx, controls) = mpsc::sync_channel(128);
        #[cfg(unix)]
        close_on_err.disarm();
        Ok((
            Self {
                writer,
                websocket,
                socket,
                #[cfg(unix)]
                wake,
                #[cfg(unix)]
                wake_handle: request.wake_handle.clone(),
                grant,
                controls,
            },
            tx,
        ))
    }

    fn next(
        &mut self,
        request: &Request,
        poll: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Frame> {
        self.next_with_timeout(request, FRAME_STALL_TIMEOUT_US, poll)
    }

    fn next_with_timeout(
        &mut self,
        request: &Request,
        timeout_us: u64,
        mut poll: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Frame> {
        let mut pump = Pump {
            reader: &mut self.socket,
            #[cfg(unix)]
            wake: &self.wake,
            #[cfg(unix)]
            stop: &request.stop,
            #[cfg(unix)]
            wake_handle: &request.wake_handle,
            deadline_us: now_monotonic_us().saturating_add(timeout_us),
            tick: || {
                check_open(&request.stop)?;
                for control in self.controls.try_iter() {
                    wire::send(&mut self.writer, &mut self.grant.mode, control)?;
                }
                poll()
            },
        };
        let frame = match &mut self.websocket {
            Some(state) => wire::read_frame(&mut ws::Stream(pump, state)),
            None => wire::read_frame(&mut pump),
        }?;
        if let Frame::State(state) = &frame
            && state.controller != "human"
        {
            self.grant.mode = Mode::ViewOnly;
        }
        Ok(frame)
    }
}

fn run(
    socket: TcpStream,
    raw_tcp: bool,
    app: &AppHandle<AppState>,
    request: &Request,
) -> io::Result<()> {
    let (mut client, tx) = Connection::open(socket, raw_tcp, request)?;
    let owner = request.stop.clone();
    let grant = client.grant;
    app.update_if(move |s, _| {
        if let Some(v) = s.viewer_for(&owner) {
            v.grant(grant, Some(tx));
            true
        } else {
            false
        }
    });
    #[cfg(feature = "plugged-in-live")]
    let mut video = decode::Presenter::new(grant, request, app)?;
    loop {
        let frame = client.next(request, || {
            #[cfg(feature = "plugged-in-live")]
            video.poll()?;
            Ok(())
        })?;
        match frame {
            Frame::Heartbeat => (),
            Frame::State(state) => {
                let mode = client.grant.mode;
                #[cfg(feature = "plugged-in-live")]
                video.resize(state.width, state.height)?;
                let owner = request.stop.clone();
                app.update_if(move |s, _| {
                    if let Some(v) = s.viewer_for(&owner) {
                        let mut changed = false;
                        if mode == Mode::ViewOnly {
                            if v.granted_mode != mode {
                                v.granted_mode = mode;
                                changed = true;
                            }
                            if v.touch.take().is_some() {
                                changed = true;
                            }
                        }
                        if v.controller != state.controller {
                            v.controller = state.controller;
                            changed = true;
                        }
                        if v.width != state.width {
                            v.width = state.width;
                            changed = true;
                        }
                        if v.height != state.height {
                            v.height = state.height;
                            changed = true;
                        }
                        changed
                    } else {
                        false
                    }
                });
            }
            #[cfg(feature = "plugged-in-live")]
            Frame::Config(data) => video.configure(data),
            #[cfg(feature = "plugged-in-live")]
            Frame::Video { key, pts_us, data } => video.submit(key, pts_us, data)?,
            #[cfg(not(feature = "plugged-in-live"))]
            Frame::Config(_) | Frame::Video { .. } => {
                return Err(io::Error::other(
                    "Rebuild Desktop with plugged-in-live to decode emulator video.",
                ));
            }
        }
    }
}

#[cfg(all(test, unix))]
mod deadline_tests;
#[cfg(test)]
mod tests;

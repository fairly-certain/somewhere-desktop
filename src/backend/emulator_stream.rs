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
use crate::emulator_stream::{
    Control, Mode, Request,
    wire::{self, Frame},
    ws,
};
use crate::state::AppState;

#[cfg(feature = "plugged-in-live")]
mod decode;

#[derive(Default)]
pub(super) struct Worker(Option<(Arc<AtomicBool>, JoinHandle<()>)>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    fn stop(&mut self) {
        if let Some((stop, task)) = self.0.take() {
            stop.store(true, Ordering::Release);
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
        let fail = |msg: &str| finish(app, &request, msg.to_owned());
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
        let session = request.clone();
        let ui = app.clone();
        let forward = Forward {
            core,
            id,
            owned,
            app: app.clone(),
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "Worker joins this thread before takeover or shutdown"
        )]
        let started = std::thread::Builder::new()
            .name("emulator-stream".into())
            .spawn(move || {
                let result = launch(&forward, &ui, &session);
                if let Err(message) = result {
                    finish(&ui, &session, message);
                }
                // Dropping the forward also covers startup failure and unwind.
            });
        match started {
            Ok(task) => self.0 = Some((request.stop, task)),
            Err(e) => fail(&format!("Cannot start emulator worker: {e}")),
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
            self.app.update(move |s, _| s.set_error(msg));
        }
    }
}

fn finish(app: &AppHandle<AppState>, request: &Request, message: String) {
    let owner = request.stop.clone();
    app.update(move |s, _| {
        if let Some(v) = s.viewer_for(&owner) {
            v.fail(message);
        }
    });
}

fn launch(forward: &Forward, app: &AppHandle<AppState>, request: &Request) -> Result<(), String> {
    let endpoint = live_forward(&forward.core, app, &forward.id, &request.target, || {
        request.stopped()
    })?;
    let owner = request.stop.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    app.update(move |s, _| {
        s.check_emulator();
        let _sent = tx.send(s.viewer_for(&owner).is_some());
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

// Preserve partial reads across socket timeouts. Input and asynchronous decoder output
// must make progress even when the phone is static or a packet arrives in fragments.
// Keep this short (4 ms instead of 12 ms) so queued controls and decoded frames stay
// responsive without busy-spinning or violating single-writer socket ownership.
const STREAM_READ_TIMEOUT: Duration = Duration::from_millis(4);

struct Pump<'a, F> {
    reader: &'a mut TcpStream,
    tick: F,
    started: u64,
    timeout_us: u64,
}

impl<F: FnMut() -> io::Result<()>> Read for Pump<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            (self.tick)()?;
            if now_monotonic_us().saturating_sub(self.started) > self.timeout_us {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Bridge stopped responding",
                ));
            }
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
    writer: Box<dyn Write>,
    websocket: Option<ws::State>,
    grant: wire::Grant,
    controls: mpsc::Receiver<Control>,
}

fn check_open(request: &Request) -> io::Result<()> {
    if request.stopped() {
        Err(io::Error::other("Viewer closed"))
    } else {
        Ok(())
    }
}

impl Connection {
    fn open(
        mut socket: TcpStream,
        raw_tcp: bool,
        request: &Request,
    ) -> io::Result<(Self, mpsc::SyncSender<Control>)> {
        check_open(request)?;
        socket.set_nodelay(true)?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        socket.set_read_timeout(Some(STREAM_READ_TIMEOUT))?;
        let mut websocket = (!raw_tcp).then(ws::State::default);
        let writer = socket.try_clone()?;
        let mut pump = Pump {
            reader: &mut socket,
            tick: || check_open(request),
            started: now_monotonic_us(),
            timeout_us: 15_000_000,
        };
        let (grant, writer): (_, Box<dyn Write>) = if let Some(state) = &mut websocket {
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
        Ok((
            Self {
                writer,
                websocket,
                socket,
                grant,
                controls,
            },
            tx,
        ))
    }

    fn next(
        &mut self,
        request: &Request,
        mut poll: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Frame> {
        let mut pump = Pump {
            reader: &mut self.socket,
            started: now_monotonic_us(),
            timeout_us: 30_000_000,
            tick: || {
                check_open(request)?;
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
    app.update(move |s, _| {
        if let Some(v) = s.viewer_for(&owner) {
            v.grant(grant, Some(tx));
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
                app.update(move |s, _| {
                    if let Some(v) = s.viewer_for(&owner) {
                        if mode == Mode::ViewOnly {
                            v.granted_mode = mode;
                            v.touch = None;
                        }
                        v.controller = state.controller;
                        v.width = state.width;
                        v.height = state.height;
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

#[cfg(test)]
mod tests;

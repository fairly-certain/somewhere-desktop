//! Feed decoded emulator frames into the same Rune surface bridge as screen sharing.
mod avc;
mod avc_ffmpeg;

use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use plugged_in_desktop_surface::{RuneVideoBridge, install_frame_presented_observer};
use plugged_in_media::{
    ColorMatrix, DecodedOutput, DecoderFactory, EncodedFrame, NativeDecoderFactory, PixelFormat,
    VideoDecoder, now_monotonic_us,
};
use rune::AppHandle;

use crate::emulator_stream::{
    Request, WakeHandle,
    wire::{Codec, Grant},
};
use crate::state::AppState;

enum Decoder {
    Native(Box<dyn VideoDecoder>),
    Avc(avc::Avc),
}

impl Decoder {
    fn open(grant: Grant, on_frame: Option<avc::FrameWaker>) -> io::Result<Self> {
        let (width, height) = (u32::from(grant.width), u32::from(grant.height));
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(io::Error::other("NV12 requires even emulator dimensions"));
        }
        match grant.codec {
            Codec::H264 => Ok(Self::Avc(avc::Avc::new(width, height, on_frame)?)),
            Codec::H265 => {
                let decoder = NativeDecoderFactory
                    .create(
                        width,
                        height,
                        PixelFormat::Nv12,
                        ColorMatrix::Bt709Video,
                        on_frame,
                    )
                    .map_err(io::Error::other)?;
                if decoder.backend_name() == "null" {
                    return Err(io::Error::other(
                        "Native H.265 decoding unavailable on this platform",
                    ));
                }
                Ok(Self::Native(decoder))
            }
        }
    }
}

fn frame_waker(wake_handle: &Arc<WakeHandle>) -> avc::FrameWaker {
    let wake_handle = wake_handle.clone();
    Arc::new(move || wake_handle.notify())
}

fn make_frame_presented_handler(
    completed: Arc<AtomicU64>,
    wake_handle: Arc<WakeHandle>,
) -> impl Fn(u32, u64) + Send + Sync + 'static {
    move |_, _| {
        // Wake the worker only when the first presentation completes so input can enable
        // immediately on a static screen without adding wakeups on steady-state frames.
        if completed.fetch_add(1, Ordering::Release) == 0 {
            wake_handle.notify();
        }
    }
}

pub(super) struct Presenter {
    grant: Grant,
    decoder: Decoder,
    bridge: RuneVideoBridge,
    request: Request,
    app: AppHandle<AppState>,
    config: Vec<u8>,
    needs_key: bool,
    next_id: u32,
    completed: Arc<AtomicU64>,
    last_count: u64,
    last_us: u64,
}

impl Presenter {
    pub(super) fn new(
        grant: Grant,
        request: &Request,
        app: &AppHandle<AppState>,
    ) -> io::Result<Self> {
        let decoder = Decoder::open(grant, Some(frame_waker(&request.wake_handle)))?;
        let wake = app.clone();
        request.surface.set_waker(Arc::new(move || wake.wake()));
        let completed = Arc::new(AtomicU64::default());
        install_frame_presented_observer(
            &request.surface,
            make_frame_presented_handler(completed.clone(), request.wake_handle.clone()),
        );
        Ok(Self {
            grant,
            decoder,
            bridge: RuneVideoBridge::without_wgpu(),
            request: request.clone(),
            app: app.clone(),
            config: Vec::new(),
            needs_key: true,
            next_id: 1,
            completed,
            last_count: 0,
            last_us: now_monotonic_us(),
        })
    }

    pub(super) fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        if (width, height) != (self.grant.width, self.grant.height) {
            self.grant.width = width;
            self.grant.height = height;
            self.decoder = Decoder::open(self.grant, Some(frame_waker(&self.request.wake_handle)))?;
            self.needs_key = true;
        }
        Ok(())
    }

    pub(super) fn configure(&mut self, data: Vec<u8>) {
        self.config = data;
        self.needs_key = true;
    }

    pub(super) fn submit(&mut self, key: bool, pts: u64, data: Vec<u8>) -> io::Result<()> {
        if !key && self.needs_key {
            // Skip delta frames until the first keyframe arrives after connect, resize, or config.
            return Ok(());
        }
        let packet = if key && !self.config.is_empty() {
            [self.config.as_slice(), data.as_slice()].concat()
        } else {
            data
        };
        match &mut self.decoder {
            Decoder::Native(decoder) => {
                let frame = EncodedFrame::from_annex_b(
                    &packet,
                    self.next_id,
                    pts,
                    0,
                    self.grant.width.into(),
                    self.grant.height.into(),
                )
                .map_err(io::Error::other)?;
                if frame.is_keyframe != key || (self.needs_key && frame.param_sets.is_none()) {
                    return Err(io::Error::other("Invalid HEVC keyframe or parameter sets"));
                }
                decoder
                    .submit(&frame, now_monotonic_us())
                    .map_err(io::Error::other)?;
            }
            Decoder::Avc(decoder) => decoder.submit(packet)?,
        }
        self.needs_key = false;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        Ok(())
    }

    pub(super) fn poll(&mut self) -> io::Result<()> {
        loop {
            let frame = match &mut self.decoder {
                Decoder::Avc(avc) => avc.poll()?,
                Decoder::Native(decoder) => {
                    match decoder.poll().transpose().map_err(io::Error::other)? {
                        Some(DecodedOutput::Frame { frame, .. }) => Some(frame),
                        Some(_) => {
                            return Err(io::Error::other(
                                "Decoder did not produce a displayable frame",
                            ));
                        }
                        None => None,
                    }
                }
            };
            let Some(frame) = frame else {
                break;
            };
            self.bridge
                .push_frame(&self.request.surface, &frame)
                .map_err(io::Error::other)?;
            match &mut self.decoder {
                Decoder::Native(decoder) => decoder.recycle(frame),
                Decoder::Avc(avc) => avc.recycle(frame),
            }
        }
        // Count actual surface completions, including a lone frame on an idle phone.
        let count = self.completed.load(Ordering::Acquire);
        let now = now_monotonic_us();
        let elapsed = now.saturating_sub(self.last_us);
        if count > 0 && (self.last_count == 0 || elapsed >= 1_000_000) {
            let fps = if self.last_count == 0 {
                0.0
            } else {
                (count - self.last_count) as f32 * 1_000_000.0 / elapsed as f32
            };
            self.last_count = count;
            self.last_us = now;
            let owner = self.request.stop.clone();
            self.app.update_if(move |s, _| {
                let Some(v) = s.viewer_for(&owner) else {
                    return false;
                };
                if count == v.frames_rendered && fps == v.fps {
                    return false;
                }
                v.status_label = "Live";
                v.frames_rendered = count;
                v.fps = fps;
                true
            });
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::time::Duration;

    use crate::backend::emulator_stream::Connection;
    use crate::emulator_stream::Control;
    use crate::emulator_stream::Mode;

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "waits briefly so the worker blocks in poll(2) before the first GPU present fires"
    )]
    fn first_gpu_presentation_wakes_silent_worker_without_extra_steady_state_wakes() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client_sock = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server_sock, _) = listener.accept().unwrap();
        let mut request = AppState::scene_machines_mobile_embedded()
            .embedded_emulator
            .unwrap()
            .request;
        request.mode = Mode::Interactive;
        let mut viewer = AppState::scene_machines_mobile_embedded()
            .embedded_emulator
            .unwrap();
        viewer.status_label = "Waiting for video";
        viewer.frames_rendered = 0;
        let reply = *b"SWEM\x01\0\x01\x02\x04\x38\x07\x80";
        std::io::Write::write_all(&mut server_sock, &reply).unwrap();
        let (mut conn, tx) = Connection::open(client_sock, true, &request).unwrap();
        viewer.grant(conn.grant, Some(tx));
        assert_eq!(viewer.status_label, "Waiting for video");
        assert_eq!(viewer.frames_rendered, 0);
        // Non-release input stays disabled before the first presentation completes.
        viewer.send(Control::Text("blocked".into()));
        assert!(viewer.frames_rendered == 0);

        let completed = Arc::new(AtomicU64::default());
        let on_presented =
            make_frame_presented_handler(completed.clone(), request.wake_handle.clone());
        let wakes_before = request.wake_handle.poll_wakes();
        let first_present_us = Arc::new(AtomicU64::default());
        let wake_latency_us = Arc::new(AtomicU64::default());
        let wakes_on_present = Arc::new(AtomicU64::default());
        let first_ts = first_present_us.clone();
        let latency_out = wake_latency_us.clone();
        let wakes_out = wakes_on_present.clone();
        let worker_completed = completed.clone();

        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                conn.next(&request, || {
                    let count = worker_completed.load(Ordering::Acquire);
                    if count > 0 {
                        let started = first_ts.load(Ordering::Acquire);
                        latency_out.store(
                            now_monotonic_us().saturating_sub(started),
                            Ordering::Release,
                        );
                        wakes_out.store(
                            request
                                .wake_handle
                                .poll_wakes()
                                .saturating_sub(wakes_before),
                            Ordering::Release,
                        );
                        viewer.status_label = "Live";
                        viewer.frames_rendered = count;
                        request.cancel();
                    }
                    Ok(())
                })
            });

            std::thread::sleep(Duration::from_millis(30));
            assert_eq!(request.wake_handle.poll_wakes() - wakes_before, 0);

            first_present_us.store(now_monotonic_us(), Ordering::Release);
            on_presented(1, now_monotonic_us());
            let err = worker.join().unwrap().unwrap_err();
            assert!(err.to_string().contains("closed"), "{err}");
        });

        let latency = wake_latency_us.load(Ordering::Acquire);
        assert!(
            latency < 50_000,
            "first presentation wake took {latency}us (>50ms)"
        );
        assert_eq!(viewer.status_label, "Live");
        assert_eq!(viewer.frames_rendered, 1);
        assert_eq!(wakes_on_present.load(Ordering::Acquire), 1);

        // Second presentation increments counter without waking again.
        let wake_handle = Arc::new(WakeHandle::default());
        let pipe = wake_handle.init().unwrap();
        let steady_completed = Arc::new(AtomicU64::new(1));
        let steady_handler = make_frame_presented_handler(steady_completed.clone(), wake_handle);
        steady_handler(2, now_monotonic_us());
        assert_eq!(steady_completed.load(Ordering::Acquire), 2);
        let mut buf = [0u8; 8];
        let err = rustix::io::read(&pipe.rx, &mut buf).unwrap_err();
        assert_eq!(err, rustix::io::Errno::AGAIN);
    }
}

//! Feed decoded emulator frames into the same Rune surface bridge as screen sharing.
mod avc;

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
    Request,
    wire::{Codec, Grant},
};
use crate::state::AppState;

enum Decoder {
    Native(Box<dyn VideoDecoder>),
    Avc(avc::Avc),
}

impl Decoder {
    fn open(grant: Grant) -> io::Result<Self> {
        let (width, height) = (u32::from(grant.width), u32::from(grant.height));
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(io::Error::other("NV12 requires even emulator dimensions"));
        }
        match grant.codec {
            Codec::H264 => Ok(Self::Avc(avc::Avc::new(width, height)?)),
            Codec::H265 => {
                let decoder = NativeDecoderFactory
                    .create(
                        width,
                        height,
                        PixelFormat::Nv12,
                        ColorMatrix::Bt709Video,
                        None,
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
        let decoder = Decoder::open(grant)?;
        let wake = app.clone();
        request.surface.set_waker(Arc::new(move || wake.wake()));
        let completed = Arc::new(AtomicU64::default());
        let counter = completed.clone();
        install_frame_presented_observer(&request.surface, move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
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
            self.decoder = Decoder::open(self.grant)?;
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
        let count = self.completed.load(Ordering::Relaxed);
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

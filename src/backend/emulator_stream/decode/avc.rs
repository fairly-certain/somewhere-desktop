//! In-process hardware H.264/AVC decoding via `plugged-in-media` (Linux VA-API
//! `vah264dec` and macOS VideoToolbox `kCMVideoCodecType_H264`) behind the
//! `AvcDecodeBackend` seam, with automatic fallback to a persistent FFmpeg pipe
//! when hardware decode is unavailable or fails before presenting the first frame.
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

#[cfg(not(target_os = "linux"))]
use plugged_in_media::AvcDecoder;
use plugged_in_media::{
    AvcAccessUnit, ColorMatrix, MediaError, VideoFrame, now_monotonic_us, parse_avc_annex_b,
};
#[cfg(target_os = "linux")]
use plugged_in_media::{AvcOutputMode, AvcParamSets, linux::LinuxVaapiAvcDecoder};

use super::avc_ffmpeg::FfmpegAvcBackend;

const MAX_REPLAY_PACKETS: usize = 32;
const MAX_REPLAY_BYTES: usize = 4 * 1024 * 1024;

pub(super) type FrameWaker = Arc<dyn Fn() + Send + Sync>;

type FallbackFactory =
    Box<dyn FnOnce(u32, u32, Option<FrameWaker>) -> io::Result<Box<dyn AvcDecodeBackend>> + Send>;
type NamedFactory = (&'static str, FallbackFactory);

/// Internal seam for H.264 decoding. Implementations own any worker threads or
/// GPU/subprocess handles and release them on drop.
pub(super) trait AvcDecodeBackend: Send {
    fn submit(&mut self, data: Vec<u8>) -> io::Result<()>;
    fn submit_replay(&mut self, packets: &[Vec<u8>]) -> io::Result<()> {
        for pkt in packets {
            self.submit(pkt.clone())?;
        }
        Ok(())
    }
    fn poll(&mut self) -> io::Result<Option<VideoFrame>>;
    fn recycle(&mut self, frame: VideoFrame);
    #[cfg(test)]
    fn backend_name(&self) -> &'static str {
        "custom"
    }
}

#[derive(Default)]
struct CachedParamSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl CachedParamSets {
    fn update(&mut self, au: Option<&AvcAccessUnit>) {
        if let Some(au) = au {
            if let Some(sps) = &au.sps {
                self.sps = Some(sps.clone());
            }
            if let Some(pps) = &au.pps {
                self.pps = Some(pps.clone());
            }
        }
    }

    fn prepend_if_missing(&self, data: &[u8], au: Option<&AvcAccessUnit>) -> Vec<u8> {
        let needs_prefix = au.is_some_and(|u| u.is_keyframe && u.param_sets.is_none());
        if needs_prefix
            && let (Some(sps), Some(pps)) = (&self.sps, &self.pps)
            && !sps.is_empty()
            && !pps.is_empty()
        {
            let mut out = Vec::with_capacity(8 + sps.len() + pps.len() + data.len());
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(sps);
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(pps);
            out.extend_from_slice(data);
            return out;
        }
        data.to_vec()
    }
}

struct FallbackState {
    width: u32,
    height: u32,
    on_frame: Option<FrameWaker>,
    fallbacks: VecDeque<NamedFactory>,
    replay_packets: Vec<Vec<u8>>,
    replay_bytes: usize,
    replay_invalidated: bool,
    params: CachedParamSets,
}

impl FallbackState {
    fn new(
        width: u32,
        height: u32,
        on_frame: Option<FrameWaker>,
        fallbacks: VecDeque<NamedFactory>,
    ) -> Self {
        Self {
            width,
            height,
            on_frame,
            fallbacks,
            replay_packets: Vec::new(),
            replay_bytes: 0,
            replay_invalidated: false,
            params: CachedParamSets::default(),
        }
    }

    /// Record a packet for GOP replay. Returns `Some(effective_keyframe)` when a
    /// keyframe exceeds `MAX_REPLAY_BYTES` so the caller can submit it directly if
    /// the current backend fails on this packet.
    fn record(&mut self, data: &[u8], parsed: Option<&AvcAccessUnit>) -> Option<Vec<u8>> {
        if data.is_empty() {
            return None;
        }
        self.params.update(parsed);
        let is_key = parsed.is_some_and(|au| au.is_keyframe);
        if is_key {
            self.replay_packets.clear();
            self.replay_bytes = 0;
            self.replay_invalidated = false;
            let effective = self.params.prepend_if_missing(data, parsed);
            if effective.len() <= MAX_REPLAY_BYTES {
                self.replay_bytes = effective.len();
                self.replay_packets.push(effective);
                return None;
            }
            self.replay_invalidated = true;
            return Some(effective);
        }
        if self.replay_invalidated {
            return None;
        }
        if self.replay_packets.len() >= MAX_REPLAY_PACKETS
            || self.replay_bytes.saturating_add(data.len()) > MAX_REPLAY_BYTES
        {
            self.replay_packets.clear();
            self.replay_bytes = 0;
            self.replay_invalidated = true;
            return None;
        }
        self.replay_bytes += data.len();
        self.replay_packets.push(data.to_vec());
        None
    }
}

fn backend_factories() -> VecDeque<NamedFactory> {
    let mut factories: VecDeque<NamedFactory> = VecDeque::new();
    #[cfg(target_os = "linux")]
    {
        factories.push_back((
            "vah264dec-dmabuf",
            Box::new(|w, h, wake| {
                NativeAvcBackend::new_linux(w, h, AvcOutputMode::PreferZeroCopy, wake)
                    .map(|b| Box::new(b) as Box<dyn AvcDecodeBackend>)
                    .map_err(io::Error::other)
            }),
        ));
        factories.push_back((
            "vah264dec-nv12",
            Box::new(|w, h, wake| {
                NativeAvcBackend::new_linux(w, h, AvcOutputMode::CpuNv12, wake)
                    .map(|b| Box::new(b) as Box<dyn AvcDecodeBackend>)
                    .map_err(io::Error::other)
            }),
        ));
    }
    #[cfg(not(target_os = "linux"))]
    {
        factories.push_back((
            "native-avc",
            Box::new(|w, h, wake| {
                NativeAvcBackend::new(w, h, wake)
                    .map(|b| Box::new(b) as Box<dyn AvcDecodeBackend>)
                    .map_err(io::Error::other)
            }),
        ));
    }
    factories.push_back((
        "ffmpeg-h264",
        Box::new(|w, h, wake| {
            FfmpegAvcBackend::new(w, h, wake).map(|b| Box::new(b) as Box<dyn AvcDecodeBackend>)
        }),
    ));
    factories
}

pub(super) struct Avc {
    backend: Box<dyn AvcDecodeBackend>,
    fallback: Option<FallbackState>,
    awaiting_keyframe: bool,
    awaiting_params: Option<CachedParamSets>,
}

impl Avc {
    pub(super) fn new(width: u32, height: u32, on_frame: Option<FrameWaker>) -> io::Result<Self> {
        Self::open_from_factories(width, height, on_frame, backend_factories())
    }

    fn open_from_factories(
        width: u32,
        height: u32,
        on_frame: Option<FrameWaker>,
        mut factories: VecDeque<NamedFactory>,
    ) -> io::Result<Self> {
        let mut last_err = None;
        while let Some((name, factory)) = factories.pop_front() {
            match factory(width, height, on_frame.clone()) {
                Ok(backend) => {
                    return Ok(Self::from_backend_with_fallbacks(
                        backend, width, height, on_frame, factories,
                    ));
                }
                Err(err) => {
                    eprintln!("AVC backend {name} init failed, trying fallback: {err}");
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("No AVC decoder backend configured")))
    }

    #[cfg(test)]
    pub(super) fn from_backend(backend: Box<dyn AvcDecodeBackend>) -> Self {
        Self {
            backend,
            fallback: None,
            awaiting_keyframe: false,
            awaiting_params: None,
        }
    }

    fn from_backend_with_fallbacks(
        backend: Box<dyn AvcDecodeBackend>,
        width: u32,
        height: u32,
        on_frame: Option<FrameWaker>,
        fallbacks: VecDeque<NamedFactory>,
    ) -> Self {
        let fallback =
            (!fallbacks.is_empty()).then(|| FallbackState::new(width, height, on_frame, fallbacks));
        Self {
            backend,
            fallback,
            awaiting_keyframe: false,
            awaiting_params: None,
        }
    }

    #[cfg(test)]
    pub(super) fn backend_name(&self) -> &'static str {
        self.backend.backend_name()
    }

    fn try_fallback(
        &mut self,
        cause: io::Error,
        oversized_keyframe: Option<Vec<u8>>,
    ) -> io::Result<()> {
        let Some(mut fb) = self.fallback.take() else {
            return Err(cause);
        };
        let mut last_err = cause;
        while let Some((name, factory)) = fb.fallbacks.pop_front() {
            let mut next = match factory(fb.width, fb.height, fb.on_frame.clone()) {
                Ok(backend) => backend,
                Err(err) => {
                    eprintln!("AVC fallback backend {name} init failed: {err}");
                    last_err = err;
                    continue;
                }
            };
            let (replay_res, next_awaiting) = if let Some(ref kf) = oversized_keyframe {
                (next.submit_replay(std::slice::from_ref(kf)), false)
            } else if !fb.replay_invalidated && !fb.replay_packets.is_empty() {
                (
                    next.submit_replay(&fb.replay_packets),
                    self.awaiting_keyframe,
                )
            } else if fb.replay_invalidated {
                // Replay buffer overflowed and this event has no keyframe: wait cleanly.
                (Ok(()), true)
            } else {
                (Ok(()), self.awaiting_keyframe)
            };
            if let Err(err) = replay_res {
                eprintln!("AVC fallback backend {name} replay failed: {err}");
                last_err = err;
                continue;
            }
            self.backend = next;
            self.awaiting_keyframe = next_awaiting;
            if !fb.fallbacks.is_empty() {
                self.fallback = Some(fb);
                self.awaiting_params = None;
            } else if next_awaiting {
                self.awaiting_params = Some(fb.params);
            } else {
                self.awaiting_params = None;
            }
            return Ok(());
        }
        Err(last_err)
    }

    pub(super) fn recycle(&mut self, frame: VideoFrame) {
        self.backend.recycle(frame);
    }

    pub(super) fn submit(&mut self, data: Vec<u8>) -> io::Result<()> {
        if !self.awaiting_keyframe && self.fallback.is_none() {
            return self.backend.submit(data);
        }
        let parsed = parse_avc_annex_b(&data).ok();
        let (data, parsed) = if self.awaiting_keyframe {
            let params = self
                .fallback
                .as_mut()
                .map(|fb| &mut fb.params)
                .or(self.awaiting_params.as_mut());
            if let Some(params) = params {
                params.update(parsed.as_ref());
            }
            let is_key = parsed.as_ref().is_some_and(|au| au.is_keyframe);
            let is_param_only = parsed
                .as_ref()
                .is_some_and(|au| (au.sps.is_some() || au.pps.is_some()) && !au.has_vcl_slice);
            if !is_key && !is_param_only {
                return Ok(());
            }
            if !is_key {
                return match self.backend.submit(data) {
                    Ok(()) => Ok(()),
                    Err(err) if self.fallback.is_some() => self.try_fallback(err, None),
                    Err(err) => Err(err),
                };
            }
            self.awaiting_keyframe = false;
            let maybe_params = self
                .fallback
                .as_ref()
                .map(|fb| &fb.params)
                .or(self.awaiting_params.as_ref());
            let data = match maybe_params {
                Some(p) => p.prepend_if_missing(&data, parsed.as_ref()),
                None => data,
            };
            self.awaiting_params = None;
            let parsed = parse_avc_annex_b(&data).ok();
            (data, parsed)
        } else {
            (data, parsed)
        };
        let oversized = if let Some(fb) = &mut self.fallback {
            fb.record(&data, parsed.as_ref())
        } else {
            return self.backend.submit(data);
        };
        match self.backend.submit(data) {
            Ok(()) => Ok(()),
            Err(err) => self.try_fallback(err, oversized),
        }
    }

    pub(super) fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
        match self.backend.poll() {
            Ok(Some(frame)) => {
                // First frame presented: lock in this backend and drop the replay buffer.
                self.fallback = None;
                self.awaiting_params = None;
                self.awaiting_keyframe = false;
                Ok(Some(frame))
            }
            Ok(None) => Ok(None),
            Err(err) => {
                if self.fallback.is_some() {
                    self.try_fallback(err, None)?;
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }
}

/// In-process hardware H.264 decoder backed by `plugged-in-media`.
///
/// On Linux this wraps `LinuxVaapiAvcDecoder` directly (rather than `AvcDecoder`) because
/// `AvcDecoder` does not yet expose `set_on_frame` or `recycle_frame`; the wakeup callback is
/// required so a single static frame wakes the idle emulator stream worker immediately instead
/// of waiting for the stall timeout. On macOS/other platforms it wraps `AvcDecoder` directly
/// (Apple VideoToolbox decodes synchronously inside `submit_annex_b`).
#[cfg(target_os = "linux")]
struct NativeAvcBackend {
    inner: LinuxVaapiAvcDecoder,
    cached_sps: Option<Vec<u8>>,
    cached_pps: Option<Vec<u8>>,
    next_frame_id: u32,
}

#[cfg(target_os = "linux")]
impl NativeAvcBackend {
    fn new_linux(
        width: u32,
        height: u32,
        mode: AvcOutputMode,
        on_frame: Option<FrameWaker>,
    ) -> Result<Self, MediaError> {
        let mut inner = LinuxVaapiAvcDecoder::new(width, height, ColorMatrix::Bt709Video, mode)?;
        if let Some(wake) = on_frame {
            inner.set_on_frame(wake);
        }
        Ok(Self {
            inner,
            cached_sps: None,
            cached_pps: None,
            next_frame_id: 0,
        })
    }
}

#[cfg(target_os = "linux")]
impl AvcDecodeBackend for NativeAvcBackend {
    fn submit(&mut self, data: Vec<u8>) -> io::Result<()> {
        let mut au = parse_avc_annex_b(&data).map_err(io::Error::other)?;
        if let Some(sps) = au.sps.clone() {
            self.cached_sps = Some(sps);
        }
        if let Some(pps) = au.pps.clone() {
            self.cached_pps = Some(pps);
        }
        if au.param_sets.is_none()
            && au.is_keyframe
            && let (Some(sps), Some(pps)) = (&self.cached_sps, &self.cached_pps)
        {
            au.param_sets = Some(AvcParamSets {
                sps: sps.clone(),
                pps: pps.clone(),
            });
        }
        if !au.has_vcl_slice {
            return Ok(());
        }
        let frame_id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        let now_us = now_monotonic_us();
        match self.inner.submit_au(&au, frame_id, now_us, now_us) {
            Ok(()) | Err(MediaError::AwaitingKeyframe) => Ok(()),
            Err(err) => Err(io::Error::other(err)),
        }
    }

    fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
        self.inner
            .try_recv()
            .map(|r| r.map(|d| d.frame))
            .transpose()
            .map_err(io::Error::other)
    }

    fn recycle(&mut self, frame: VideoFrame) {
        self.inner.recycle_frame(frame);
    }

    #[cfg(test)]
    fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }
}

#[cfg(not(target_os = "linux"))]
struct NativeAvcBackend {
    inner: AvcDecoder,
    on_frame: Option<FrameWaker>,
}

#[cfg(not(target_os = "linux"))]
impl NativeAvcBackend {
    fn new(width: u32, height: u32, on_frame: Option<FrameWaker>) -> Result<Self, MediaError> {
        let inner = AvcDecoder::new(width, height, ColorMatrix::Bt709Video)?;
        Ok(Self { inner, on_frame })
    }
}

#[cfg(not(target_os = "linux"))]
impl AvcDecodeBackend for NativeAvcBackend {
    fn submit(&mut self, data: Vec<u8>) -> io::Result<()> {
        let now_us = now_monotonic_us();
        match self.inner.submit_annex_b(&data, now_us, now_us) {
            Ok(()) => {
                // Apple VideoToolbox decodes synchronously inside submit_annex_b.
                if let Some(wake) = &self.on_frame {
                    wake();
                }
                Ok(())
            }
            Err(MediaError::AwaitingKeyframe) => Ok(()),
            Err(err) => Err(io::Error::other(err)),
        }
    }

    fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
        self.inner.try_recv().transpose().map_err(io::Error::other)
    }

    fn recycle(&mut self, _frame: VideoFrame) {}

    #[cfg(test)]
    fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }
}

#[cfg(test)]
pub(super) fn static_fixture_packet() -> Vec<u8> {
    // Locally generated black 32x32 Annex-B frame, SPS + PPS + IDR.
    vec![
        0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xda, 0x25, 0xb0, 0x11, 0, 0, 3, 0, 1, 0, 0, 3, 0, 2,
        0x8f, 0x12, 0x26, 0xa0, 0, 0, 0, 1, 0x68, 0xce, 0x0f, 0xc8, 0, 0, 1, 0x65, 0x88, 0x84,
        0x3a, 0x26, 0x28, 0, 9, 2, 0xc9, 0xd7, 0x5e,
    ]
}

#[cfg(test)]
pub(super) fn static_fixture_128x128() -> Vec<u8> {
    // Locally generated black 128x128 Annex-B frame (SPS + PPS + IDR) with
    // low-delay VUI timing metadata for hardware VA-API `vah264dec`.
    vec![
        0x00, 0x00, 0x00, 0x01, 0x27, 0x64, 0x00, 0x0c, 0xac, 0x56, 0xc2, 0x04, 0x6f, 0xfc, 0x00,
        0x04, 0x00, 0x04, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x1e, 0x27, 0xc2, 0x21,
        0x19, 0x20, 0x00, 0x00, 0x00, 0x01, 0x28, 0xee, 0x3c, 0x30, 0x00, 0x00, 0x00, 0x01, 0x25,
        0x88, 0x81, 0x00, 0x16, 0x42, 0x7f, 0xea, 0x08, 0x67, 0xdc, 0xff, 0x03, 0xc8, 0xbf, 0xf6,
        0xc3, 0xd7, 0x28, 0x0b, 0xe3, 0xf9, 0x5f, 0x0a, 0x39, 0xd1, 0xc5, 0x38, 0x12, 0x55, 0x0c,
        0x19, 0x04, 0x5b, 0x51, 0x60, 0x01, 0x17, 0x05, 0x2d, 0x9c, 0xc3, 0xa0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use plugged_in_media::{FrameBacking, Nv12Buffer, PixelFormat};

    const SPS_NALU: &[u8] = &[
        0x67, 0x42, 0xc0, 0x0a, 0xda, 0x25, 0xb0, 0x11, 0, 0, 3, 0, 1, 0, 0, 3, 0, 2, 0x8f, 0x12,
        0x26, 0xa0,
    ];
    const PPS_NALU: &[u8] = &[0x68, 0xce, 0x0f, 0xc8];
    const BARE_IDR_PKT: &[u8] = &[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x3a, 0x26, 0x28];
    const P_FRAME_PKT: &[u8] = &[0, 0, 0, 1, 0x41, 0x9a, 0x22, 0x11];

    fn annex_b(nalu: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + nalu.len());
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nalu);
        out
    }

    fn fake_frame(id: u32) -> VideoFrame {
        VideoFrame {
            frame_id: id,
            width: 32,
            height: 32,
            matrix: ColorMatrix::Bt709Video,
            pixel_format: PixelFormat::Nv12,
            is_keyframe: id == 1,
            capture_ts_us: 0,
            decode_done_us: 0,
            backing: FrameBacking::CpuNv12(Nv12Buffer::new(32, 32, ColorMatrix::Bt709Video)),
        }
    }

    struct FakeBackend {
        pending: Vec<VideoFrame>,
        submitted: usize,
        recycled: usize,
    }

    impl AvcDecodeBackend for FakeBackend {
        fn submit(&mut self, _data: Vec<u8>) -> io::Result<()> {
            self.submitted += 1;
            self.pending.push(fake_frame(self.submitted as u32));
            Ok(())
        }

        fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
            Ok(self.pending.pop())
        }

        fn recycle(&mut self, _frame: VideoFrame) {
            self.recycled += 1;
        }
    }

    struct FailingOn {
        fail_after: usize,
        calls: usize,
        fail_on_poll: bool,
        emitted: bool,
    }

    impl FailingOn {
        fn submit_after(fail_after: usize) -> Self {
            Self {
                fail_after,
                calls: 0,
                fail_on_poll: false,
                emitted: false,
            }
        }
    }

    impl AvcDecodeBackend for FailingOn {
        fn submit(&mut self, _data: Vec<u8>) -> io::Result<()> {
            self.calls += 1;
            if !self.fail_on_poll && self.calls > self.fail_after {
                return Err(io::Error::other("hw submit boom"));
            }
            Ok(())
        }

        fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
            if self.fail_on_poll {
                return Err(io::Error::other("hw poll boom"));
            }
            if self.emitted {
                return Ok(None);
            }
            self.emitted = true;
            Ok(Some(fake_frame(99)))
        }

        fn recycle(&mut self, _frame: VideoFrame) {}

        fn backend_name(&self) -> &'static str {
            "failing-hw"
        }
    }

    #[derive(Clone, Default)]
    struct RecordedPackets(Arc<Mutex<Vec<Vec<u8>>>>);

    impl RecordedPackets {
        fn snapshot(&self) -> Vec<Vec<u8>> {
            self.0.lock().unwrap().clone()
        }
    }

    struct RecordingFallback {
        log: RecordedPackets,
        ready: Option<VideoFrame>,
        emit_on_submit: bool,
        replay_batches: Arc<AtomicUsize>,
    }

    impl AvcDecodeBackend for RecordingFallback {
        fn submit(&mut self, data: Vec<u8>) -> io::Result<()> {
            self.log.0.lock().unwrap().push(data);
            if self.emit_on_submit && self.ready.is_none() {
                self.ready = Some(fake_frame(self.log.0.lock().unwrap().len() as u32));
            }
            Ok(())
        }

        fn submit_replay(&mut self, packets: &[Vec<u8>]) -> io::Result<()> {
            self.replay_batches.fetch_add(1, Ordering::Release);
            let merged: Vec<u8> = packets.iter().flatten().copied().collect();
            if !merged.is_empty() {
                self.submit(merged)?;
            }
            Ok(())
        }

        fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
            Ok(self.ready.take())
        }

        fn recycle(&mut self, _frame: VideoFrame) {}

        fn backend_name(&self) -> &'static str {
            "fallback-ffmpeg"
        }
    }

    #[test]
    fn avc_wrapper_delegates_submit_poll_and_recycle_to_backend_trait() {
        let mut avc = Avc::from_backend(Box::new(FakeBackend {
            pending: Vec::new(),
            submitted: 0,
            recycled: 0,
        }));
        assert!(avc.poll().unwrap().is_none());
        avc.submit(vec![0, 0, 1, 0x65]).unwrap();
        let frame = avc.poll().unwrap().unwrap();
        assert_eq!((frame.width, frame.height, frame.frame_id), (32, 32, 1));
        avc.recycle(frame);
        assert!(avc.poll().unwrap().is_none());
    }

    #[test]
    fn separate_sps_pps_preserved_across_keyframe_reset_and_prepended_on_fallback() {
        let log = RecordedPackets::default();
        let log_ref = log.clone();
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: log_ref,
                    ready: None,
                    emit_on_submit: false,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));

        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(2)),
            32,
            32,
            None,
            fallbacks,
        );
        // Submit SPS and PPS in separate packets before a bare IDR triggers fallback.
        avc.submit(annex_b(SPS_NALU)).unwrap();
        avc.submit(annex_b(PPS_NALU)).unwrap();
        avc.submit(BARE_IDR_PKT.to_vec()).unwrap();
        assert_eq!(avc.backend_name(), "fallback-ffmpeg");

        let replayed = log.snapshot();
        assert_eq!(replayed.len(), 1);
        let au = parse_avc_annex_b(&replayed[0]).unwrap();
        assert!(au.is_keyframe);
        assert_eq!(au.sps.as_deref(), Some(SPS_NALU));
        assert_eq!(au.pps.as_deref(), Some(PPS_NALU));
    }

    #[test]
    fn replay_overflow_drops_stale_frames_and_waits_for_next_keyframe() {
        let log = RecordedPackets::default();
        let log_ref = log.clone();
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: log_ref,
                    ready: None,
                    emit_on_submit: false,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));

        // Fail on packet 35 (after SPS+PPS, IDR, and 32 P-frames overflow the 32-packet cap).
        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(34)),
            32,
            32,
            None,
            fallbacks,
        );
        let mut sps_pps = annex_b(SPS_NALU);
        sps_pps.extend_from_slice(&annex_b(PPS_NALU));
        avc.submit(sps_pps).unwrap();
        avc.submit(BARE_IDR_PKT.to_vec()).unwrap();
        for _ in 0..32 {
            avc.submit(P_FRAME_PKT.to_vec()).unwrap();
        }
        // Triggering P-frame fails and switches to the final fallback with no stale replay.
        avc.submit(P_FRAME_PKT.to_vec()).unwrap();
        assert_eq!(avc.backend_name(), "fallback-ffmpeg");
        assert!(avc.fallback.is_none());
        assert!(avc.awaiting_keyframe);
        assert!(log.snapshot().is_empty());

        // Subsequent P-frames are dropped cleanly until a real keyframe arrives.
        avc.submit(P_FRAME_PKT.to_vec()).unwrap();
        assert!(log.snapshot().is_empty());

        // Next bare IDR clears awaiting_keyframe and still receives cached SPS+PPS.
        avc.submit(BARE_IDR_PKT.to_vec()).unwrap();
        assert!(!avc.awaiting_keyframe);
        let received = log.snapshot();
        assert_eq!(received.len(), 1);
        let au = parse_avc_annex_b(&received[0]).unwrap();
        assert!(au.is_keyframe);
        assert_eq!(au.sps.as_deref(), Some(SPS_NALU));
        assert_eq!(au.pps.as_deref(), Some(PPS_NALU));
    }

    #[test]
    fn oversized_idr_triggers_fallback_directly_with_cached_param_sets() {
        let log = RecordedPackets::default();
        let log_ref = log.clone();
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: log_ref,
                    ready: None,
                    emit_on_submit: false,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));

        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(1)),
            32,
            32,
            None,
            fallbacks,
        );
        let mut sps_pps = annex_b(SPS_NALU);
        sps_pps.extend_from_slice(&annex_b(PPS_NALU));
        avc.submit(sps_pps).unwrap();

        let mut oversized_idr = Vec::with_capacity(MAX_REPLAY_BYTES + 128);
        oversized_idr.extend_from_slice(BARE_IDR_PKT);
        oversized_idr.resize(MAX_REPLAY_BYTES + 64, 0xaa);
        avc.submit(oversized_idr).unwrap();

        assert_eq!(avc.backend_name(), "fallback-ffmpeg");
        assert!(!avc.awaiting_keyframe);
        let received = log.snapshot();
        assert_eq!(received.len(), 1);
        assert!(received[0].len() > MAX_REPLAY_BYTES);
        let au = parse_avc_annex_b(&received[0]).unwrap();
        assert!(au.is_keyframe);
        assert_eq!(au.sps.as_deref(), Some(SPS_NALU));
        assert_eq!(au.pps.as_deref(), Some(PPS_NALU));
    }

    #[test]
    fn replay_burst_uses_single_submit_replay_batch() {
        let log = RecordedPackets::default();
        let log_ref = log.clone();
        let batches = Arc::new(AtomicUsize::new(0));
        let batches_ref = Arc::clone(&batches);
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: log_ref,
                    ready: None,
                    emit_on_submit: false,
                    replay_batches: batches_ref,
                }))
            }),
        ));

        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(20)),
            32,
            32,
            None,
            fallbacks,
        );
        avc.submit(static_fixture_packet()).unwrap();
        for _ in 0..20 {
            avc.submit(P_FRAME_PKT.to_vec()).unwrap();
        }
        assert_eq!(avc.backend_name(), "fallback-ffmpeg");
        assert_eq!(batches.load(Ordering::Acquire), 1);
        let expected_len = static_fixture_packet().len() + 20 * P_FRAME_PKT.len();
        assert_eq!(log.snapshot()[0].len(), expected_len);
    }

    #[test]
    fn open_from_factories_falls_through_on_any_error_and_returns_last_error() {
        let mut factories: VecDeque<NamedFactory> = VecDeque::new();
        factories.push_back(("first", Box::new(|_, _, _| Err(io::Error::other("boom 1")))));
        factories.push_back((
            "second",
            Box::new(|_, _, _| Err(io::Error::other("boom 2"))),
        ));
        factories.push_back((
            "third",
            Box::new(|_, _, _| {
                Ok(Box::new(FakeBackend {
                    pending: Vec::new(),
                    submitted: 0,
                    recycled: 0,
                }))
            }),
        ));
        let avc = Avc::open_from_factories(32, 32, None, factories).unwrap();
        assert!(avc.fallback.is_none());

        let mut all_fail: VecDeque<NamedFactory> = VecDeque::new();
        all_fail.push_back(("first", Box::new(|_, _, _| Err(io::Error::other("err 1")))));
        all_fail.push_back((
            "last",
            Box::new(|_, _, _| Err(io::Error::other("err last"))),
        ));
        let err = Avc::open_from_factories(32, 32, None, all_fail)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "err last");
    }

    #[test]
    fn falls_back_and_replays_gop_when_primary_fails_before_first_frame() {
        // Case 1: submit failure falls back immediately and replays the packet.
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        let replayed_count = Arc::new(AtomicUsize::new(0));
        let count_ref = Arc::clone(&replayed_count);
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: RecordedPackets::default(),
                    ready: None,
                    emit_on_submit: true,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));
        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(0)),
            32,
            32,
            None,
            fallbacks,
        );
        avc.submit(static_fixture_packet()).unwrap();
        assert_eq!(avc.backend_name(), "fallback-ffmpeg");
        let frame = avc.poll().unwrap().unwrap();
        assert_eq!((frame.width, frame.height, frame.frame_id), (32, 32, 1));
        assert!(avc.fallback.is_none());

        // Case 2: async poll failure skips an unavailable middle fallback and lands on FFmpeg.
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "middle",
            Box::new(|_, _, _| Err(io::Error::other("nv12 hw unavailable"))),
        ));
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(move |_, _, _| {
                count_ref.fetch_add(1, Ordering::Release);
                Ok(Box::new(RecordingFallback {
                    log: RecordedPackets::default(),
                    ready: None,
                    emit_on_submit: true,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));
        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn {
                fail_after: usize::MAX,
                calls: 0,
                fail_on_poll: true,
                emitted: false,
            }),
            32,
            32,
            None,
            fallbacks,
        );
        avc.submit(static_fixture_packet()).unwrap();
        assert_eq!(avc.backend_name(), "failing-hw");
        assert!(avc.poll().unwrap().is_none());
        assert_eq!(avc.backend_name(), "fallback-ffmpeg");
        assert_eq!(replayed_count.load(Ordering::Acquire), 1);
        let frame = avc.poll().unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (32, 32));
        assert!(avc.fallback.is_none());

        // Case 3: once a frame has presented, fallback state is dropped and later errors surface.
        let mut fallbacks: VecDeque<NamedFactory> = VecDeque::new();
        fallbacks.push_back((
            "fallback-ffmpeg",
            Box::new(|_, _, _| {
                Ok(Box::new(RecordingFallback {
                    log: RecordedPackets::default(),
                    ready: None,
                    emit_on_submit: true,
                    replay_batches: Arc::new(AtomicUsize::new(0)),
                }))
            }),
        ));
        let mut avc = Avc::from_backend_with_fallbacks(
            Box::new(FailingOn::submit_after(usize::MAX)),
            32,
            32,
            None,
            fallbacks,
        );
        let first = avc.poll().unwrap().unwrap();
        assert_eq!(first.frame_id, 99);
        assert!(avc.fallback.is_none());
    }

    #[test]
    fn avc_new_constructs_native_or_falls_back_to_ffmpeg() {
        let avc = Avc::new(32, 32, None);
        match avc {
            Ok(decoder) => {
                let name = decoder.backend_name();
                assert!(
                    matches!(
                        name,
                        "vah264dec-dmabuf" | "vah264dec-nv12" | "videotoolbox-h264" | "ffmpeg-h264"
                    ),
                    "unexpected AVC backend: {name}"
                );
            }
            Err(err) => {
                assert!(
                    err.to_string().contains("ffmpeg"),
                    "unexpected AVC init error: {err}"
                );
            }
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn decodes_static_frame_with_native_vaapi_when_available() {
        use std::sync::atomic::AtomicBool;

        if !std::path::Path::new("/dev/dri/renderD128").exists() {
            return;
        }
        // 1) Verify live hardware VA-API decode at 128x128 (vah264dec SRC min on AMD RDNA3 is 64x64).
        let woke_hw = Arc::new(AtomicBool::new(false));
        let woke_hw_flag = Arc::clone(&woke_hw);
        let on_frame_hw: FrameWaker = Arc::new(move || woke_hw_flag.store(true, Ordering::Release));
        let mut decoder = match NativeAvcBackend::new_linux(
            128,
            128,
            AvcOutputMode::PreferZeroCopy,
            Some(on_frame_hw),
        ) {
            Ok(d) => d,
            Err(MediaError::Unavailable(_)) => return,
            Err(err) => panic!("unexpected VA-API init error: {err}"),
        };
        let started_us = now_monotonic_us();
        decoder.submit(static_fixture_128x128()).unwrap();
        let deadline_us = started_us.saturating_add(3_000_000);
        let frame = loop {
            if let Some(frame) = decoder.poll().unwrap() {
                break frame;
            }
            assert!(now_monotonic_us() < deadline_us, "VA-API decode timed out");
            std::thread::yield_now();
        };
        let hw_ms = now_monotonic_us().saturating_sub(started_us) as f64 / 1_000.0;
        let backend = decoder.backend_name();
        let is_dmabuf = matches!(frame.backing, FrameBacking::LinuxDmabuf(_));
        let mut bridge = plugged_in_desktop_surface::RuneVideoBridge::without_wgpu();
        bridge
            .push_frame(&rune::NativeSurface::new(), &frame)
            .unwrap();
        assert_eq!((frame.width, frame.height), (128, 128));
        assert!(
            woke_hw.load(Ordering::Acquire),
            "expected on_frame wakeup on {backend}"
        );
        eprintln!("native AVC decode ({backend}, dmabuf={is_dmabuf}): {hw_ms:.2} ms");
        let warm_start_us = now_monotonic_us();
        decoder.submit(static_fixture_128x128()).unwrap();
        let warm_deadline_us = warm_start_us.saturating_add(3_000_000);
        let warm_frame = loop {
            if let Some(frame) = decoder.poll().unwrap() {
                break frame;
            }
            assert!(
                now_monotonic_us() < warm_deadline_us,
                "warm VA-API decode timed out"
            );
            std::thread::yield_now();
        };
        let warm_ms = now_monotonic_us().saturating_sub(warm_start_us) as f64 / 1_000.0;
        eprintln!("native AVC warm decode ({backend}): {warm_ms:.2} ms");
        decoder.recycle(warm_frame);
        decoder.recycle(frame);

        // 2) Verify Avc::new(32, 32) gracefully falls back (DMA-BUF -> CpuNv12 -> FFmpeg)
        //    and replays the keyframe on hosts whose VA-API min dim exceeds 32x32.
        let woke = Arc::new(AtomicBool::new(false));
        let woke_flag = Arc::clone(&woke);
        let on_frame: FrameWaker = Arc::new(move || woke_flag.store(true, Ordering::Release));
        let mut avc = match Avc::new(32, 32, Some(on_frame)) {
            Ok(avc) => avc,
            Err(err) if err.to_string().contains("ffmpeg") => return,
            Err(err) => panic!("unexpected Avc::new(32, 32) error: {err}"),
        };
        let initial_backend = avc.backend_name();
        let fb_start_us = now_monotonic_us();
        avc.submit(static_fixture_packet()).unwrap();
        let fb_deadline_us = fb_start_us.saturating_add(3_000_000);
        let frame = loop {
            match avc.poll() {
                Ok(Some(frame)) => break frame,
                Ok(None) => {
                    assert!(
                        now_monotonic_us() < fb_deadline_us,
                        "Avc::new(32, 32) decode timed out"
                    );
                    std::thread::yield_now();
                }
                Err(err) if err.to_string().contains("ffmpeg") => return,
                Err(err) => panic!("unexpected Avc::new(32, 32) poll error: {err}"),
            }
        };
        let fb_ms = now_monotonic_us().saturating_sub(fb_start_us) as f64 / 1_000.0;
        let active_backend = avc.backend_name();
        bridge
            .push_frame(&rune::NativeSurface::new(), &frame)
            .unwrap();
        assert_eq!((frame.width, frame.height), (32, 32));
        assert!(
            woke.load(Ordering::Acquire),
            "expected on_frame wakeup on {active_backend}"
        );
        eprintln!(
            "Avc::new(32, 32) decode (initial={initial_backend} -> active={active_backend}): {fb_ms:.2} ms"
        );
        avc.recycle(frame);
    }
}

//! Persistent FFmpeg H.264/AVC fallback decoder with pooled NV12 buffers.
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{Builder, JoinHandle};

use plugged_in_media::{
    ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat, VideoFrame, now_monotonic_us,
};

use super::avc::{AvcDecodeBackend, FrameWaker};

const BUFFER_POOL_CAPACITY: usize = 4;
const MAX_DECODE_THREADS: usize = 4;
const INPUT_QUEUE_CAPACITY: usize = 8;

fn decode_thread_count() -> String {
    // Keep decoder threading bounded and slice-only so low-delay idle screens flush immediately.
    std::thread::available_parallelism()
        .map_or(MAX_DECODE_THREADS, |n| n.get().clamp(1, MAX_DECODE_THREADS))
        .to_string()
}

fn take_buffer(
    spare: &mut Option<Nv12Buffer>,
    recycled: &Receiver<Nv12Buffer>,
    width: u32,
    height: u32,
    matrix: ColorMatrix,
) -> Nv12Buffer {
    spare
        .take()
        .or_else(|| recycled.try_recv().ok())
        .filter(|buf| {
            buf.width == width
                && buf.height == height
                && buf.pixel_format == PixelFormat::Nv12
                && buf.matrix == matrix
        })
        .unwrap_or_else(|| Nv12Buffer::new(width, height, matrix))
}

fn send_replay_batch(input: &SyncSender<Vec<u8>>, packets: &[Vec<u8>]) -> io::Result<()> {
    if packets.is_empty() {
        return Ok(());
    }
    let total = packets
        .iter()
        .fold(0usize, |acc, p| acc.saturating_add(p.len()));
    let mut merged = Vec::with_capacity(total);
    for pkt in packets {
        merged.extend_from_slice(pkt);
    }
    input
        .try_send(merged)
        .map_err(|e| io::Error::other(format!("AVC decoder stalled: {e}")))
}

fn run_output_worker(
    mut stdout: impl Read,
    width: u32,
    height: u32,
    frames: SyncSender<VideoFrame>,
    recycled: Receiver<Nv12Buffer>,
    on_frame: Option<FrameWaker>,
) {
    struct NotifyOnExit(Option<FrameWaker>);

    impl Drop for NotifyOnExit {
        fn drop(&mut self) {
            if let Some(wake) = self.0.take() {
                wake();
            }
        }
    }

    // Drop `frames` before `_notify_exit` so the worker observes disconnection immediately on wake.
    let _notify_exit = NotifyOnExit(on_frame.clone());
    let frames = frames;
    let matrix = ColorMatrix::Bt709Video;
    let mut spare = None;
    for frame_id in 1..=u32::MAX {
        let mut buf = take_buffer(&mut spare, &recycled, width, height, matrix);
        if stdout
            .read_exact(&mut buf.y_plane)
            .and_then(|_| stdout.read_exact(&mut buf.uv_plane))
            .is_err()
        {
            break;
        }
        let frame = VideoFrame {
            frame_id,
            width,
            height,
            matrix,
            pixel_format: PixelFormat::Nv12,
            is_keyframe: frame_id == 1,
            capture_ts_us: 0,
            decode_done_us: now_monotonic_us(),
            backing: FrameBacking::CpuNv12(buf),
        };
        match frames.try_send(frame) {
            Ok(()) => {
                if let Some(wake) = &on_frame {
                    wake();
                }
            }
            Err(mpsc::TrySendError::Full(dropped)) => {
                if let FrameBacking::CpuNv12(buf) = dropped.backing {
                    spare = Some(buf);
                }
            }
            Err(mpsc::TrySendError::Disconnected(_)) => break,
        }
    }
    drop(frames);
}

pub(super) struct FfmpegAvcBackend {
    width: u32,
    height: u32,
    child: Child,
    input: Option<SyncSender<Vec<u8>>>,
    output: Receiver<VideoFrame>,
    recycle: SyncSender<Nv12Buffer>,
    workers: Vec<JoinHandle<()>>,
}

impl FfmpegAvcBackend {
    #[expect(
        clippy::disallowed_methods,
        reason = "FfmpegAvcBackend owns, kills and joins the decoder and both pipe workers"
    )]
    pub(super) fn new(width: u32, height: u32, on_frame: Option<FrameWaker>) -> io::Result<Self> {
        let threads = decode_thread_count();
        let child = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-xerror",
                "-threads",
                &threads,
                "-thread_type",
                "slice",
                "-flags",
                "low_delay",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-max_pixels",
                "16777216",
                "-f",
                "h264",
                "-i",
                "pipe:0",
                "-an",
                // FFmpeg 6+ otherwise buffers the only frame of an idle screen.
                "-threads",
                "1",
                "-flush_packets",
                "1",
                "-vf",
                &format!("scale={width}:{height}"),
                "-pix_fmt",
                "nv12",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| io::Error::other(format!("H.264 requires ffmpeg on PATH: {e}")))?;
        let (input, packets) = mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE_CAPACITY);
        let (frames, output) = mpsc::sync_channel(2);
        let (recycle, recycled) = mpsc::sync_channel(BUFFER_POOL_CAPACITY);
        let mut decoder = Self {
            width,
            height,
            child,
            input: Some(input),
            output,
            recycle,
            workers: Vec::new(),
        };
        let mut stdin = decoder
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing AVC input"))?;
        let stdout = decoder
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing AVC output"))?;
        decoder
            .workers
            .push(Builder::new().name("avc-input".into()).spawn(move || {
                for packet in packets {
                    // Delimit this access unit even if the screen goes idle.
                    if stdin
                        .write_all(&packet)
                        .and_then(|_| stdin.write_all(&[0, 0, 0, 1, 9, 0xf0]))
                        .is_err()
                    {
                        break;
                    }
                }
            })?);
        decoder
            .workers
            .push(Builder::new().name("avc-output".into()).spawn(move || {
                run_output_worker(stdout, width, height, frames, recycled, on_frame);
            })?);
        Ok(decoder)
    }
}

impl AvcDecodeBackend for FfmpegAvcBackend {
    fn recycle(&mut self, frame: VideoFrame) {
        if let FrameBacking::CpuNv12(buf) = frame.backing
            && buf.width == self.width
            && buf.height == self.height
            && buf.pixel_format == PixelFormat::Nv12
        {
            drop(self.recycle.try_send(buf));
        }
    }

    fn submit(&mut self, data: Vec<u8>) -> io::Result<()> {
        self.input
            .as_ref()
            .ok_or_else(|| io::Error::other("AVC decoder closed"))?
            .try_send(data)
            .map_err(|e| io::Error::other(format!("AVC decoder stalled: {e}")))
    }

    fn submit_replay(&mut self, packets: &[Vec<u8>]) -> io::Result<()> {
        let input = self
            .input
            .as_ref()
            .ok_or_else(|| io::Error::other("AVC decoder closed"))?;
        send_replay_batch(input, packets)
    }

    fn poll(&mut self) -> io::Result<Option<VideoFrame>> {
        match self.output.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("FFmpeg could not decode H.264 video"))
            }
        }
    }

    #[cfg(test)]
    fn backend_name(&self) -> &'static str {
        "ffmpeg-h264"
    }
}

impl Drop for FfmpegAvcBackend {
    fn drop(&mut self) {
        drop(self.input.take());
        drop(self.child.kill());
        drop(self.child.wait());
        for worker in self.workers.drain(..) {
            drop(worker.join());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use super::super::avc::{static_fixture_128x128, static_fixture_packet};

    #[test]
    fn replay_batch_sends_twenty_four_packets_in_one_channel_slot_in_order() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE_CAPACITY);
        let packets: Vec<Vec<u8>> = (0..24u8).map(|i| vec![0, 0, 0, 1, 0x41, i]).collect();
        let expected: Vec<u8> = packets.iter().flatten().copied().collect();

        send_replay_batch(&tx, &packets).unwrap();
        let received = rx.try_recv().unwrap();
        assert_eq!(received, expected);
        assert!(rx.try_recv().is_err(), "expected exactly one queued batch");
    }

    #[test]
    fn buffer_pool_reuses_spare_and_recycled_allocations_and_checks_geometry() {
        let matrix = ColorMatrix::Bt709Video;
        let (recycle_tx, recycle_rx) = mpsc::sync_channel(BUFFER_POOL_CAPACITY);
        let mut spare = None;

        // First buffer allocates fresh planes.
        let first = take_buffer(&mut spare, &recycle_rx, 64, 64, matrix);
        let y_ptr = first.y_plane.as_ptr();
        let uv_ptr = first.uv_plane.as_ptr();

        // Returned buffer is reused in place without reallocating.
        recycle_tx.try_send(first).unwrap();
        let reused = take_buffer(&mut spare, &recycle_rx, 64, 64, matrix);
        assert_eq!(reused.y_plane.as_ptr(), y_ptr);
        assert_eq!(reused.uv_plane.as_ptr(), uv_ptr);

        // Local spare (from a full output channel drop) is preferred over channel recv.
        let spare_buf = Nv12Buffer::new(64, 64, matrix);
        let spare_y_ptr = spare_buf.y_plane.as_ptr();
        spare = Some(spare_buf);
        recycle_tx.try_send(reused).unwrap();
        let from_spare = take_buffer(&mut spare, &recycle_rx, 64, 64, matrix);
        assert_eq!(from_spare.y_plane.as_ptr(), spare_y_ptr);

        // Mismatched geometry is rejected in favour of a correctly sized buffer.
        let mismatched = Nv12Buffer::new(32, 32, matrix);
        spare = Some(mismatched);
        let resized = take_buffer(&mut spare, &recycle_rx, 64, 64, matrix);
        assert_eq!((resized.width, resized.height), (64, 64));

        // Thread count stays bounded in 1..=MAX_DECODE_THREADS.
        let parsed: usize = decode_thread_count().parse().unwrap();
        assert!((1..=MAX_DECODE_THREADS).contains(&parsed));
    }

    #[test]
    fn output_worker_drops_sender_before_final_disconnect_wakeup() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let (frames, output) = mpsc::sync_channel(2);
        let (_recycle_tx, recycled) = mpsc::sync_channel(BUFFER_POOL_CAPACITY);
        let output = Arc::new(std::sync::Mutex::new(output));
        let callback_output = Arc::clone(&output);
        let saw_disconnected = Arc::new(AtomicBool::new(false));
        let callback_flag = Arc::clone(&saw_disconnected);
        let on_frame: FrameWaker = Arc::new(move || {
            let rx = callback_output.lock().unwrap();
            if matches!(rx.try_recv(), Err(TryRecvError::Disconnected)) {
                callback_flag.store(true, Ordering::Release);
            }
        });
        run_output_worker(
            io::Cursor::new(Vec::new()),
            16,
            16,
            frames,
            recycled,
            Some(on_frame),
        );
        assert!(
            saw_disconnected.load(Ordering::Acquire),
            "expected final on_frame wakeup after sender was dropped"
        );
    }

    #[test]
    #[ignore = "requires the FFmpeg H.264 runtime"]
    fn decodes_a_single_static_android_frame_without_waiting_for_more_input() {
        let packet = static_fixture_packet();
        let started_us = now_monotonic_us();
        let mut decoder = FfmpegAvcBackend::new(32, 32, None).unwrap();
        decoder.submit(packet).unwrap();
        let frame = decoder.output.recv_timeout(Duration::from_secs(3)).unwrap();
        let elapsed_ms = now_monotonic_us().saturating_sub(started_us) as f64 / 1_000.0;
        let mut bridge = plugged_in_desktop_surface::RuneVideoBridge::without_wgpu();
        bridge
            .push_frame(&rune::NativeSurface::new(), &frame)
            .unwrap();
        assert_eq!((frame.width, frame.height), (32, 32));
        eprintln!("ffmpeg AVC 32x32 cold decode: {elapsed_ms:.2} ms");
        decoder.recycle(frame);

        let pkt128 = static_fixture_128x128();
        let started_128_us = now_monotonic_us();
        let mut dec128 = FfmpegAvcBackend::new(128, 128, None).unwrap();
        dec128.submit(pkt128.clone()).unwrap();
        let f1 = dec128.output.recv_timeout(Duration::from_secs(3)).unwrap();
        let cold_128_ms = now_monotonic_us().saturating_sub(started_128_us) as f64 / 1_000.0;
        dec128.recycle(f1);
        let warm_128_us = now_monotonic_us();
        dec128.submit(pkt128).unwrap();
        let f2 = dec128.output.recv_timeout(Duration::from_secs(3)).unwrap();
        let warm_128_ms = now_monotonic_us().saturating_sub(warm_128_us) as f64 / 1_000.0;
        eprintln!("ffmpeg AVC 128x128 cold decode: {cold_128_ms:.2} ms, warm: {warm_128_ms:.2} ms");
        dec128.recycle(f2);
    }
}

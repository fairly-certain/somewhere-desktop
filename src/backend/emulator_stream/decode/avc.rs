//! The pinned plugged-in-media VideoCodec only has Hevc. Feed AVC through a
//! persistent FFmpeg pipe and give the same Rune presenter bounded NV12 frames.
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{Builder, JoinHandle};

use plugged_in_media::{
    ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat, VideoFrame, now_monotonic_us,
};

const BUFFER_POOL_CAPACITY: usize = 4;
const MAX_DECODE_THREADS: usize = 4;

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

pub(super) struct Avc {
    width: u32,
    height: u32,
    child: Child,
    input: Option<SyncSender<Vec<u8>>>,
    output: Receiver<VideoFrame>,
    recycle: SyncSender<Nv12Buffer>,
    workers: Vec<JoinHandle<()>>,
}

impl Avc {
    #[expect(
        clippy::disallowed_methods,
        reason = "Avc owns, kills and joins the decoder and both pipe workers"
    )]
    pub(super) fn new(width: u32, height: u32) -> io::Result<Self> {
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
        let (input, packets) = mpsc::sync_channel::<Vec<u8>>(8);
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
        let mut stdout = decoder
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
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Full(dropped)) => {
                            if let FrameBacking::CpuNv12(buf) = dropped.backing {
                                spare = Some(buf);
                            }
                        }
                        Err(mpsc::TrySendError::Disconnected(_)) => break,
                    }
                }
            })?);
        Ok(decoder)
    }

    pub(super) fn recycle(&self, frame: VideoFrame) {
        if let FrameBacking::CpuNv12(buf) = frame.backing
            && buf.width == self.width
            && buf.height == self.height
            && buf.pixel_format == PixelFormat::Nv12
        {
            drop(self.recycle.try_send(buf));
        }
    }

    pub(super) fn submit(&self, data: Vec<u8>) -> io::Result<()> {
        self.input
            .as_ref()
            .ok_or_else(|| io::Error::other("AVC decoder closed"))?
            .try_send(data)
            .map_err(|e| io::Error::other(format!("AVC decoder stalled: {e}")))
    }

    pub(super) fn poll(&self) -> io::Result<Option<VideoFrame>> {
        match self.output.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("FFmpeg could not decode H.264 video"))
            }
        }
    }
}

impl Drop for Avc {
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
    use std::time::Duration;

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
    #[ignore = "requires the FFmpeg H.264 runtime"]
    fn decodes_a_single_static_android_frame_without_waiting_for_more_input() {
        // Locally generated black 32x32 Annex-B frame, SPS + PPS + IDR.
        let packet = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xda, 0x25, 0xb0, 0x11, 0, 0, 3, 0, 1, 0, 0, 3, 0,
            2, 0x8f, 0x12, 0x26, 0xa0, 0, 0, 0, 1, 0x68, 0xce, 0x0f, 0xc8, 0, 0, 1, 0x65, 0x88,
            0x84, 0x3a, 0x26, 0x28, 0, 9, 2, 0xc9, 0xd7, 0x5e,
        ];
        let decoder = Avc::new(32, 32).unwrap();
        decoder.submit(packet).unwrap();
        let frame = decoder.output.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut bridge = plugged_in_desktop_surface::RuneVideoBridge::without_wgpu();
        bridge
            .push_frame(&rune::NativeSurface::new(), &frame)
            .unwrap();
        assert_eq!((frame.width, frame.height), (32, 32));
        decoder.recycle(frame);
    }
}

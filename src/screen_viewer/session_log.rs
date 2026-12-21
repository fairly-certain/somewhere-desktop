//! Persistent, strictly redacted rolling JSONL telemetry logger for live viewer
//! screen-share and sound-share sessions (`schema_version: 1`).
//!
//! Writes a 1 Hz steady-state heartbeat plus immediate records on any audio glitch
//! counter delta (underruns, arrival gaps, stale flushes, late/missing/skipped/rebuffered
//! packets, concealed blocks, device restarts), sound state transition, video drop event,
//! keyframe request, or fps cliff. Auto-rotates at 5 MiB (`.jsonl.1`, bounded at 10 MiB).
//! Never logs hostnames, IP addresses, usernames, tokens, or session identifiers.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "plugged-in-live")]
use plugged_in_media::audio::AudioPlaybackTelemetry;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

/// Redacted point-in-time viewer video + audio snapshot passed from `on_stats`.
#[derive(Debug, Clone)]
pub(crate) struct ViewerTickSnapshot {
    pub(crate) attempt_id: u64,
    pub(crate) status: &'static str,
    pub(crate) route: &'static str,
    pub(crate) fps: f64,
    pub(crate) bitrate_mbps: f64,
    pub(crate) rtt_ms: Option<f64>,
    pub(crate) decode_ms: f64,
    pub(crate) gpu_ms: f64,
    pub(crate) frames_rendered: u64,
    pub(crate) fec_recovered: u64,
    pub(crate) needs_keyframe: bool,
    pub(crate) zero_copy: bool,
    pub(crate) sound_state: &'static str,
    #[cfg(feature = "plugged-in-live")]
    pub(crate) audio: Option<AudioPlaybackTelemetry>,
}

#[derive(Debug)]
struct Inner {
    path: Option<PathBuf>,
    last_write: Option<Instant>,
    prev: Option<ViewerTickSnapshot>,
    ended: bool,
    warned_io_error: bool,
}

/// Thread-safe rolling JSONL writer for viewer-side screen + sound telemetry.
#[derive(Debug)]
pub(crate) struct ViewerMediaLogger {
    inner: Mutex<Inner>,
}

impl ViewerMediaLogger {
    /// Resolve `$XDG_STATE_HOME/somewhere/screen-sound-telemetry.jsonl` (falling back to
    /// `$HOME/.local/state/somewhere/screen-sound-telemetry.jsonl`). Disabled during `cfg(test)`.
    #[must_use]
    pub(crate) fn default_for_session() -> Self {
        #[cfg(test)]
        {
            Self::disabled()
        }
        #[cfg(not(test))]
        {
            Self::with_optional_path(default_log_path())
        }
    }

    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn disabled() -> Self {
        Self::with_optional_path(None)
    }

    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_path(path: PathBuf) -> Self {
        Self::with_optional_path(Some(path))
    }

    fn with_optional_path(path: Option<PathBuf>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                path,
                last_write: None,
                prev: None,
                ended: false,
                warned_io_error: false,
            }),
        }
    }

    pub(crate) fn log_lifecycle(&self, attempt_id: u64, event: &'static str, detail: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.path.is_none() {
            return;
        }
        if event == "session_end" {
            if guard.ended {
                return;
            }
            guard.ended = true;
        }
        let line = format!(
            "{{\"schema\":1,\"role\":\"viewer\",\"ts_ms\":{},\"attempt\":{},\"event\":{},\"detail\":{}}}\n",
            wall_clock_ms(),
            attempt_id,
            json_str(event),
            json_str(detail),
        );
        guard.write_line(&line);
    }

    pub(crate) fn log_drop_event(&self, attempt_id: u64, stage: &'static str, detail: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.path.is_none() {
            return;
        }
        let line = format!(
            "{{\"schema\":1,\"role\":\"viewer\",\"ts_ms\":{},\"attempt\":{},\"event\":\"drop_event\",\"stage\":{},\"detail\":{}}}\n",
            wall_clock_ms(),
            attempt_id,
            json_str(stage),
            json_str(detail),
        );
        guard.write_line(&line);
    }

    /// Emit a tick at 1 Hz steady-state, or immediately when any audio/video anomaly occurs.
    pub(crate) fn maybe_log_tick(&self, now: Instant, snap: ViewerTickSnapshot) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.path.is_none() {
            return false;
        }
        let anomaly = is_anomaly(guard.prev.as_ref(), &snap);
        let heartbeat_due = guard
            .last_write
            .is_none_or(|t| now.saturating_duration_since(t) >= HEARTBEAT_INTERVAL);
        if !anomaly && !heartbeat_due {
            return false;
        }
        let line = format_tick_line(anomaly, guard.prev.as_ref(), &snap);
        guard.write_line(&line);
        guard.last_write = Some(now);
        guard.prev = Some(snap);
        true
    }
}

impl Inner {
    fn write_line(&mut self, line: &str) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Err(err) = append_rotating(path, line.as_bytes(), MAX_LOG_BYTES)
            && !self.warned_io_error
        {
            self.warned_io_error = true;
            eprintln!("[somewhere-desktop] screen-sound telemetry log write failed: {err}");
        }
    }
}

fn is_anomaly(prev: Option<&ViewerTickSnapshot>, cur: &ViewerTickSnapshot) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    if cur.status != prev.status
        || cur.route != prev.route
        || cur.sound_state != prev.sound_state
        || (cur.needs_keyframe && !prev.needs_keyframe)
        || cur.fec_recovered > prev.fec_recovered
    {
        return true;
    }
    if prev.fps >= 15.0 && cur.fps <= prev.fps * 0.70 {
        return true;
    }
    #[cfg(feature = "plugged-in-live")]
    if let (Some(a), Some(p)) = (cur.audio.as_ref(), prev.audio.as_ref())
        && (a.arrival_gaps > p.arrival_gaps
            || a.channel_dropped_full > p.channel_dropped_full
            || a.channel_dropped_stale > p.channel_dropped_stale
            || a.stale_flushes > p.stale_flushes
            || a.playout.late > p.playout.late
            || a.playout.missing > p.playout.missing
            || a.playout.skipped > p.playout.skipped
            || a.playout.rebuffered > p.playout.rebuffered
            || a.device.concealed_blocks > p.device.concealed_blocks
            || a.device.underruns > p.device.underruns
            || a.device.rejected_writes > p.device.rejected_writes
            || a.device.device_restarts > p.device.device_restarts)
    {
        return true;
    }
    false
}

fn format_tick_line(
    anomaly: bool,
    prev: Option<&ViewerTickSnapshot>,
    cur: &ViewerTickSnapshot,
) -> String {
    let d_frames = prev.map_or(0, |p| cur.frames_rendered.saturating_sub(p.frames_rendered));
    let d_fec = prev.map_or(0, |p| cur.fec_recovered.saturating_sub(p.fec_recovered));
    let rtt_json = cur
        .rtt_ms
        .filter(|v| v.is_finite())
        .map_or_else(|| "null".to_owned(), |v| format!("{v:.2}"));
    #[cfg(feature = "plugged-in-live")]
    let audio_json = match cur.audio.as_ref() {
        Some(a) => {
            let p = prev
                .and_then(|s| s.audio.as_ref())
                .cloned()
                .unwrap_or_default();
            format!(
                "{{\"packets\":{},\"d_packets\":{},\"gaps\":{},\"d_gaps\":{},\"max_gap_ms\":{:.1},\"full_drops\":{},\"d_full_drops\":{},\"stale_drops\":{},\"d_stale_drops\":{},\"stale_flushes\":{},\"d_stale_flushes\":{},\"late\":{},\"d_late\":{},\"missing\":{},\"d_missing\":{},\"skipped\":{},\"d_skipped\":{},\"rebuffered\":{},\"d_rebuffered\":{},\"concealed\":{},\"d_concealed\":{},\"underruns\":{},\"d_underruns\":{},\"underrun_ms\":{:.1},\"d_underrun_ms\":{:.1},\"rejected_writes\":{},\"d_rejected_writes\":{},\"restarts\":{},\"d_restarts\":{}}}",
                a.packets_received,
                a.packets_received.saturating_sub(p.packets_received),
                a.arrival_gaps,
                a.arrival_gaps.saturating_sub(p.arrival_gaps),
                a.max_arrival_gap_us as f64 / 1000.0,
                a.channel_dropped_full,
                a.channel_dropped_full
                    .saturating_sub(p.channel_dropped_full),
                a.channel_dropped_stale,
                a.channel_dropped_stale
                    .saturating_sub(p.channel_dropped_stale),
                a.stale_flushes,
                a.stale_flushes.saturating_sub(p.stale_flushes),
                a.playout.late,
                a.playout.late.saturating_sub(p.playout.late),
                a.playout.missing,
                a.playout.missing.saturating_sub(p.playout.missing),
                a.playout.skipped,
                a.playout.skipped.saturating_sub(p.playout.skipped),
                a.playout.rebuffered,
                a.playout.rebuffered.saturating_sub(p.playout.rebuffered),
                a.device.concealed_blocks,
                a.device
                    .concealed_blocks
                    .saturating_sub(p.device.concealed_blocks),
                a.device.underruns,
                a.device.underruns.saturating_sub(p.device.underruns),
                a.device.underrun_frames as f64 / 48.0,
                a.device
                    .underrun_frames
                    .saturating_sub(p.device.underrun_frames) as f64
                    / 48.0,
                a.device.rejected_writes,
                a.device
                    .rejected_writes
                    .saturating_sub(p.device.rejected_writes),
                a.device.device_restarts,
                a.device
                    .device_restarts
                    .saturating_sub(p.device.device_restarts),
            )
        }
        None => "null".to_owned(),
    };
    #[cfg(not(feature = "plugged-in-live"))]
    let audio_json = "null".to_owned();

    format!(
        "{{\"schema\":1,\"role\":\"viewer\",\"ts_ms\":{},\"attempt\":{},\"event\":\"viewer_tick\",\"anomaly\":{},\"status\":{},\"route\":{},\"sound_state\":{},\"video\":{{\"fps\":{:.1},\"mbps\":{:.2},\"rtt_ms\":{},\"decode_ms\":{:.2},\"gpu_ms\":{:.2},\"frames\":{},\"d_frames\":{},\"fec\":{},\"d_fec\":{},\"needs_kf\":{},\"zero_copy\":{}}},\"audio\":{}}}\n",
        wall_clock_ms(),
        cur.attempt_id,
        anomaly,
        json_str(cur.status),
        json_str(cur.route),
        json_str(cur.sound_state),
        sanitize_f64(cur.fps),
        sanitize_f64(cur.bitrate_mbps),
        rtt_json,
        sanitize_f64(cur.decode_ms),
        sanitize_f64(cur.gpu_ms),
        cur.frames_rendered,
        d_frames,
        cur.fec_recovered,
        d_fec,
        cur.needs_keyframe,
        cur.zero_copy,
        audio_json,
    )
}

fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

#[allow(
    clippy::disallowed_methods,
    reason = "diagnostic telemetry log wall-clock timestamp"
)]
fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u128::from(u64::MAX)) as u64)
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

#[cfg(not(test))]
fn default_log_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local").join("state"))
        })?;
    Some(base.join("somewhere").join("screen-sound-telemetry.jsonl"))
}

#[allow(
    clippy::disallowed_methods,
    reason = "best-effort append-only diagnostic telemetry log with size rotation"
)]
fn append_rotating(path: &Path, bytes: &[u8], max_bytes: u64) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            drop(fs::set_permissions(
                parent,
                fs::Permissions::from_mode(0o700),
            ));
        }
    }
    if let Ok(meta) = fs::metadata(path)
        && meta.len().saturating_add(bytes.len() as u64) > max_bytes
    {
        let mut rotated = path.as_os_str().to_os_string();
        rotated.push(".1");
        drop(fs::rename(path, PathBuf::from(rotated)));
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(path)?;
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_test_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "somewhere-viewer-media-log-{tag}-{}-{id}",
            std::process::id()
        ));
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("clean stale test dir");
        }
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "synthetic monotonic anchor for telemetry throttle test"
    )]
    fn throttles_steady_state_and_flushes_immediately_on_sound_or_fps_anomaly() {
        let dir = unique_test_dir("throttle");
        let path = dir.join("screen-sound-telemetry.jsonl");
        let log = ViewerMediaLogger::with_path(path.clone());
        let t0 = Instant::now();
        let base = ViewerTickSnapshot {
            attempt_id: 7,
            status: "Live",
            route: "Direct LAN",
            fps: 60.0,
            bitrate_mbps: 18.5,
            rtt_ms: Some(2.4),
            decode_ms: 1.5,
            gpu_ms: 0.8,
            frames_rendered: 120,
            fec_recovered: 0,
            needs_keyframe: false,
            zero_copy: true,
            sound_state: "receiving",
            #[cfg(feature = "plugged-in-live")]
            audio: Some(AudioPlaybackTelemetry {
                packets_received: 500,
                ..AudioPlaybackTelemetry::default()
            }),
        };

        assert!(log.maybe_log_tick(t0, base.clone()));
        assert!(!log.maybe_log_tick(t0 + Duration::from_millis(250), base.clone()));

        let mut glitch = base.clone();
        glitch.fps = 30.0;
        assert!(log.maybe_log_tick(t0 + Duration::from_millis(300), glitch.clone()));

        #[cfg(feature = "plugged-in-live")]
        {
            let mut audio_glitch = glitch.clone();
            if let Some(a) = audio_glitch.audio.as_mut() {
                a.arrival_gaps = 2;
                a.device.underruns = 1;
                a.device.underrun_frames = 240;
            }
            assert!(log.maybe_log_tick(t0 + Duration::from_millis(400), audio_glitch));
        }

        let text = fs::read_to_string(&path).expect("read log");
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid jsonl"))
            .collect();
        assert!(lines.len() >= 2);
        assert_eq!(lines[0]["anomaly"], false);
        assert_eq!(lines[1]["anomaly"], true);
        #[cfg(feature = "plugged-in-live")]
        {
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[2]["audio"]["d_gaps"], 2);
            assert_eq!(lines[2]["audio"]["d_underruns"], 1);
            assert_eq!(lines[2]["audio"]["d_underrun_ms"], 5.0);
        }
        fs::remove_dir_all(&dir).expect("remove throttle test dir");
    }

    #[test]
    fn rotates_when_exceeding_size_cap() {
        let dir = unique_test_dir("rotate");
        let path = dir.join("rotate.jsonl");
        append_rotating(&path, b"first-viewer-line\n", 20).expect("write 1");
        append_rotating(&path, b"second-viewer-line\n", 20).expect("write 2");
        let rotated = dir.join("rotate.jsonl.1");
        assert_eq!(
            fs::read_to_string(&rotated).expect("rotated"),
            "first-viewer-line\n"
        );
        assert_eq!(
            fs::read_to_string(&path).expect("current"),
            "second-viewer-line\n"
        );
        fs::remove_dir_all(&dir).expect("remove rotate test dir");
    }
}

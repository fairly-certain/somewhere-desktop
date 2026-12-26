//! Rolling redacted JSONL telemetry logger for viewer screen/sound sessions (`schema_version: 1`).
//! Writes 1 Hz heartbeats plus immediate anomalies; rotates at 5 MiB (`.jsonl.1`, cap 10 MiB).
//! Never logs hostnames, IPs, usernames, tokens, or session identifiers.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "plugged-in-live")]
use plugged_in_media::audio::AudioPlaybackTelemetry;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
const LOG_QUEUE_CAPACITY: usize = 256;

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
    pub(crate) present_ms: Option<f64>,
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
    tx: Option<mpsc::SyncSender<String>>,
    last_write: Option<Instant>,
    prev: Option<ViewerTickSnapshot>,
    ended: bool,
}

/// Rolling JSONL writer for viewer screen/sound telemetry; disk I/O runs on a bounded background thread.
#[derive(Debug)]
pub(crate) struct ViewerMediaLogger {
    inner: Mutex<Inner>,
    #[cfg(test)]
    writer: Option<JoinHandle<()>>,
}

impl Drop for ViewerMediaLogger {
    fn drop(&mut self) {
        drop(self.lock().tx.take());
    }
}

impl ViewerMediaLogger {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Resolve `$XDG_STATE_HOME` / `$HOME/.local/state` `somewhere/screen-sound-telemetry.jsonl`. Disabled in tests.
    #[must_use]
    pub(crate) fn default_for_session() -> Self {
        #[cfg(test)]
        return Self::disabled();
        #[cfg(not(test))]
        Self::with_optional_path(default_log_path(), MAX_LOG_BYTES)
    }

    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn disabled() -> Self {
        Self::with_optional_path(None, MAX_LOG_BYTES)
    }

    #[must_use]
    #[cfg(test)]
    pub(crate) fn with_path(path: PathBuf) -> Self {
        Self::with_path_and_max_bytes(path, MAX_LOG_BYTES)
    }

    #[must_use]
    #[cfg(test)]
    fn with_path_and_max_bytes(path: PathBuf, max_bytes: u64) -> Self {
        Self::with_optional_path(Some(path), max_bytes)
    }

    #[cfg(test)]
    fn finish(mut self) {
        drop(self.lock().tx.take());
        if let Some(writer) = self.writer.take() {
            writer.join().expect("telemetry writer thread panicked");
        }
    }

    fn with_optional_path(path: Option<PathBuf>, max_bytes: u64) -> Self {
        let (tx, writer) = match path {
            Some(path) => {
                let (tx, rx) = mpsc::sync_channel::<String>(LOG_QUEUE_CAPACITY);
                #[allow(
                    clippy::disallowed_methods,
                    reason = "single bounded diagnostic telemetry writer detached on drop so callers never block"
                )]
                let spawned = std::thread::Builder::new()
                    .name("somewhere-viewer-media-log".into())
                    .spawn(move || writer_loop(&path, rx, max_bytes));
                match spawned {
                    Ok(handle) => (Some(tx), Some(handle)),
                    Err(err) => {
                        eprintln!(
                            "[somewhere-desktop] screen-sound telemetry logger thread spawn failed: {err}"
                        );
                        (None, None)
                    }
                }
            }
            None => (None, None),
        };
        #[cfg(not(test))]
        drop(writer);
        Self {
            inner: Mutex::new(Inner {
                tx,
                last_write: None,
                prev: None,
                ended: false,
            }),
            #[cfg(test)]
            writer,
        }
    }

    pub(crate) fn log_lifecycle(&self, attempt_id: u64, event: &'static str, detail: &str) {
        let mut guard = self.lock();
        if guard.tx.is_none() {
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
        guard.write_line(line);
    }

    pub(crate) fn log_drop_event(&self, attempt_id: u64, stage: &'static str, detail: &str) {
        let guard = self.lock();
        if guard.tx.is_none() {
            return;
        }
        let line = format!(
            "{{\"schema\":1,\"role\":\"viewer\",\"ts_ms\":{},\"attempt\":{},\"event\":\"drop_event\",\"stage\":{},\"detail\":{}}}\n",
            wall_clock_ms(),
            attempt_id,
            json_str(stage),
            json_str(detail),
        );
        guard.write_line(line);
    }

    /// Emit a tick at 1 Hz steady-state, or immediately when any audio/video anomaly occurs.
    pub(crate) fn maybe_log_tick(&self, now: Instant, snap: ViewerTickSnapshot) -> bool {
        let mut guard = self.lock();
        if guard.tx.is_none() {
            return false;
        }
        let anomaly = is_anomaly(guard.prev.as_ref(), &snap);
        let heartbeat_due = guard
            .last_write
            .is_none_or(|t| now.saturating_duration_since(t) >= HEARTBEAT_INTERVAL);
        if !anomaly && !heartbeat_due {
            return false;
        }
        let dt_ms = guard.last_write.map_or(0, |t| {
            now.saturating_duration_since(t)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        });
        let line = format_tick_line(anomaly, dt_ms, guard.prev.as_ref(), &snap);
        guard.write_line(line);
        guard.last_write = Some(now);
        guard.prev = Some(snap);
        true
    }
}

impl Inner {
    fn write_line(&self, line: String) {
        if let Some(tx) = &self.tx {
            // Non-blocking: silently drop if the bounded queue is full or receiver exited.
            drop(tx.try_send(line));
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
    dt_ms: u64,
    prev: Option<&ViewerTickSnapshot>,
    cur: &ViewerTickSnapshot,
) -> String {
    let d_frames = prev.map_or(0, |p| cur.frames_rendered.saturating_sub(p.frames_rendered));
    let d_fec = prev.map_or(0, |p| cur.fec_recovered.saturating_sub(p.fec_recovered));
    let rtt_json = opt_f64_json(cur.rtt_ms);
    let present_json = opt_f64_json(cur.present_ms);
    #[cfg(feature = "plugged-in-live")]
    let audio_json = match cur.audio.as_ref() {
        Some(a) => {
            let p = prev
                .and_then(|s| s.audio.as_ref())
                .cloned()
                .unwrap_or_default();
            let hw_out_ms = sanitize_f64(a.device.hardware_output_latency_ms());
            let lipsync_target_ms =
                plugged_in_desktop_surface::audio_summary::compute_av_lipsync_delay_ms(
                    true,
                    cur.sound_state == "receiving",
                    hw_out_ms,
                    20.0,
                    250,
                );
            format!(
                "{{\"packets\":{},\"d_packets\":{},\"gaps\":{},\"d_gaps\":{},\"max_gap_ms\":{:.1},\"full_drops\":{},\"d_full_drops\":{},\"stale_drops\":{},\"d_stale_drops\":{},\"stale_flushes\":{},\"d_stale_flushes\":{},\"late\":{},\"d_late\":{},\"missing\":{},\"d_missing\":{},\"skipped\":{},\"d_skipped\":{},\"rebuffered\":{},\"d_rebuffered\":{},\"concealed\":{},\"d_concealed\":{},\"underruns\":{},\"d_underruns\":{},\"underrun_ms\":{:.1},\"d_underrun_ms\":{:.1},\"rejected_writes\":{},\"d_rejected_writes\":{},\"restarts\":{},\"d_restarts\":{},\"hw_out_ms\":{:.1},\"lipsync_target_ms\":{}}}",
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
                hw_out_ms,
                lipsync_target_ms,
            )
        }
        None => "null".to_owned(),
    };
    #[cfg(not(feature = "plugged-in-live"))]
    let audio_json = "null".to_owned();

    format!(
        "{{\"schema\":1,\"role\":\"viewer\",\"ts_ms\":{},\"attempt\":{},\"event\":\"viewer_tick\",\"anomaly\":{},\"dt_ms\":{},\"status\":{},\"route\":{},\"sound_state\":{},\"video\":{{\"fps\":{:.1},\"mbps\":{:.2},\"rtt_ms\":{},\"decode_ms\":{:.2},\"gpu_ms\":{:.2},\"present_ms\":{},\"frames\":{},\"d_frames\":{},\"fec\":{},\"d_fec\":{},\"needs_kf\":{},\"zero_copy\":{}}},\"audio\":{}}}\n",
        wall_clock_ms(),
        cur.attempt_id,
        anomaly,
        dt_ms,
        json_str(cur.status),
        json_str(cur.route),
        json_str(cur.sound_state),
        sanitize_f64(cur.fps),
        sanitize_f64(cur.bitrate_mbps),
        rtt_json,
        sanitize_f64(cur.decode_ms),
        sanitize_f64(cur.gpu_ms),
        present_json,
        cur.frames_rendered,
        d_frames,
        cur.fec_recovered,
        d_fec,
        cur.needs_keyframe,
        cur.zero_copy,
        audio_json,
    )
}

fn opt_f64_json(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite())
        .map_or_else(|| "null".to_owned(), |x| format!("{x:.2}"))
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

fn path_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, v| v.strong_count() > 0);
    if let Some(lock) = map.get(path).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(path.to_path_buf(), Arc::downgrade(&lock));
    lock
}

fn ensure_parent_dir(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn writer_loop(path: &Path, rx: mpsc::Receiver<String>, max_bytes: u64) {
    let lock = path_lock(path);
    let mut warned = false;
    let mut warn = |err: &std::io::Error| {
        if !warned {
            warned = true;
            eprintln!("[somewhere-desktop] screen-sound telemetry log write failed: {err}");
        }
    };
    let mut dir_ready = ensure_parent_dir(path).map_err(|e| warn(&e)).is_ok();
    while let Ok(line) = rx.recv() {
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !dir_ready {
            dir_ready = ensure_parent_dir(path).map_err(|e| warn(&e)).is_ok();
            if !dir_ready {
                continue;
            }
        }
        let result = match append_rotating(path, line.as_bytes(), max_bytes) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let ready = ensure_parent_dir(path);
                dir_ready = ready.is_ok();
                ready.and_then(|()| append_rotating(path, line.as_bytes(), max_bytes))
            }
            other => other,
        };
        if let Err(err) = result {
            warn(&err);
        }
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "best-effort append-only diagnostic telemetry log with size rotation"
)]
fn append_rotating(path: &Path, bytes: &[u8], max_bytes: u64) -> std::io::Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.len().saturating_add(bytes.len() as u64) > max_bytes => {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            fs::rename(path, PathBuf::from(rotated))?;
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file: File = opts.open(path)?;
    #[cfg(unix)]
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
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
    #[allow(clippy::disallowed_methods, reason = "synthetic clock anchor for test")]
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
            present_ms: Some(1.45),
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
                a.device.hardware_output_latency_tenths_ms = 2090;
            }
            assert!(log.maybe_log_tick(t0 + Duration::from_millis(400), audio_glitch));
        }

        log.finish();
        let text = fs::read_to_string(&path).expect("read log");
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid jsonl"))
            .collect();
        assert!(lines.len() >= 2);
        assert_eq!(lines[0]["anomaly"], false);
        assert_eq!(lines[0]["dt_ms"], 0);
        assert_eq!(lines[0]["video"]["present_ms"], 1.45);
        assert_eq!(lines[1]["anomaly"], true);
        assert_eq!(lines[1]["dt_ms"], 300);
        #[cfg(feature = "plugged-in-live")]
        {
            assert_eq!(lines.len(), 3);
            assert_eq!(lines[2]["dt_ms"], 100);
            assert_eq!(lines[2]["audio"]["d_gaps"], 2);
            assert_eq!(lines[2]["audio"]["d_underruns"], 1);
            assert_eq!(lines[2]["audio"]["d_underrun_ms"], 5.0);
            assert_eq!(lines[2]["audio"]["hw_out_ms"], 209.0);
            assert_eq!(lines[2]["audio"]["lipsync_target_ms"], 209);
        }
        fs::remove_dir_all(&dir).expect("remove throttle test dir");
    }

    #[test]
    fn disabled_logger_spawns_no_thread() {
        let log = ViewerMediaLogger::disabled();
        assert!(log.writer.is_none());
        log.log_lifecycle(1, "session_start", "disabled");
        log.log_drop_event(1, "stage", "disabled");
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "seed test file")]
    fn rotates_when_exceeding_size_cap() {
        let dir = unique_test_dir("rotate");
        let path = dir.join("rotate.jsonl");
        let rotated = dir.join("rotate.jsonl.1");
        #[cfg(unix)]
        {
            fs::write(&path, "").expect("seed file");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen mode");
        }
        let log = ViewerMediaLogger::with_path_and_max_bytes(path.clone(), 120);
        log.log_lifecycle(1, "e", "first");
        log.log_lifecycle(2, "e", "second");
        log.finish();
        #[cfg(unix)]
        {
            let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&path), 0o600);
        }
        assert!(
            fs::read_to_string(&rotated)
                .expect("rotated")
                .contains("first")
        );
        let current = fs::read_to_string(&path).expect("current");
        assert!(current.contains("second") && current.len() <= 120);
        fs::remove_file(&rotated).expect("remove rotated");
        fs::create_dir(&rotated).expect("block rename with dir");
        let blocked = ViewerMediaLogger::with_path_and_max_bytes(path.clone(), 120);
        blocked.log_lifecycle(3, "e", "third");
        blocked.finish();
        assert_eq!(fs::read_to_string(&path).expect("after block"), current);
        fs::remove_dir_all(&dir).expect("remove rotate test dir");
    }
}

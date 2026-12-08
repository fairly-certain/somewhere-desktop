//! `ScreenShareHost` Rune UI + zero-copy `RuneVideoBridge` adapter for `Somewhere.app`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_media::VideoFrame;
use plugged_in_session::{
    CursorUpdate, FramePresentation, ScreenShareHost, SessionLinkStatus, SessionStats,
    SessionTransportKind,
};
use rune::{AppHandle, NativeSurface};

use crate::state::AppState;

pub(super) struct SomewhereScreenHost {
    pub(super) surface: NativeSurface,
    pub(super) bridge: Mutex<RuneVideoBridge>,
    pub(super) app: AppHandle<AppState>,
    pub(super) session_id: String,
    /// Set synchronously before local `PinnedViewerHandle::shutdown` so intentional teardown never
    /// fires a trailing duplicate `DeviceScreenStop` from `on_peer_disconnected`.
    pub(super) intentional_shutdown: Arc<AtomicBool>,
    /// Latest-wins cursor slot + coalescing flag so 120 Hz `PICR` updates never flood Rune UI.
    pub(super) pending_cursor: Arc<Mutex<Option<CursorUpdate>>>,
    pub(super) cursor_update_scheduled: Arc<AtomicBool>,
    /// Flipped once when the first non-warmup frame presents so UI transitions from
    /// `"Waiting for video"` to `"Live"` immediately without waiting for the 4 Hz stats tick.
    pub(super) first_frame_seen: AtomicBool,
    /// Ensures GPU presentation or decode errors surface once without flooding UI updates.
    pub(super) presentation_error_reported: AtomicBool,
}

impl ScreenShareHost for SomewhereScreenHost {
    fn on_video_frame(&self, frame: &VideoFrame, is_warmup: bool) -> FramePresentation {
        let mut bridge = self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match bridge.push_frame(&self.surface, frame) {
            Ok(res) => {
                if !is_warmup && !self.first_frame_seen.swap(true, Ordering::AcqRel) {
                    let sid = self.session_id.clone();
                    let w = frame.width;
                    let h = frame.height;
                    self.app.update(move |s, _tx| {
                        let sv = &mut s.devices.screen_viewer;
                        if sv.session_id.as_deref() == Some(sid.as_str()) {
                            sv.connecting = false;
                            if sv.status_label == "Waiting for video"
                                || sv.status_label == "Connecting"
                            {
                                sv.status_label = "Live".into();
                            }
                            if w > 0 && h > 0 {
                                sv.width = w;
                                sv.height = h;
                            }
                            if sv.frames_rendered == 0 {
                                sv.frames_rendered = 1;
                            }
                            sv.waiting_hint = None;
                        }
                    });
                }
                FramePresentation {
                    presented: true,
                    zero_copy: res.used_zero_copy,
                    used_nv12_renderer: res.used_nv12_renderer,
                    gpu_ms: res
                        .gpu_timing
                        .map_or(0.0, |gt| gt.gpu_done_us as f64 / 1000.0),
                }
            }
            Err(e) => {
                if !self
                    .presentation_error_reported
                    .swap(true, Ordering::AcqRel)
                {
                    let msg = format!("Video presentation failed: {e}");
                    eprintln!("[somewhere-desktop] {msg}");
                    let sid = self.session_id.clone();
                    self.app.update(move |s, _tx| {
                        let sv = &mut s.devices.screen_viewer;
                        if sv.session_id.as_deref() == Some(sid.as_str()) {
                            sv.error = Some(msg);
                        }
                    });
                }
                FramePresentation::default()
            }
        }
    }

    fn presented_frame_count(&self) -> Option<u64> {
        Some(self.surface.counts().1)
    }

    fn on_transport_discovered(&self, kind: SessionTransportKind, _label: String) {
        let transport_label = match kind {
            SessionTransportKind::DirectLan => "Direct LAN",
            SessionTransportKind::TailscaleDirect => "Tailscale",
            SessionTransportKind::DerpRelay => "Tailscale DERP",
        };
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                s.devices.screen_viewer.transport_label = transport_label.to_owned();
            }
        });
    }

    fn on_peer_connected(&self, _peer_addr: SocketAddr) {
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            if sv.session_id.as_deref() == Some(sid.as_str()) {
                sv.active = true;
                if sv.frames_rendered == 0 {
                    sv.connecting = true;
                    sv.status_label = "Waiting for video".into();
                }
                sv.error = None;
            }
        });
    }

    fn on_peer_disconnected(&self, _listen_addr: SocketAddr) {
        if self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                let peer = s.devices.screen_viewer.peer_daemon.clone();
                let reason = s
                    .devices
                    .screen_viewer
                    .error
                    .clone()
                    .unwrap_or_else(|| "Disconnected from remote screen host".into());
                s.devices.screen_viewer.reset(Some(reason));
                if let Some(worker) = &s.backend {
                    worker.send(crate::backend::BackendCommand::DeviceScreenStop {
                        peer,
                        session_id: Some(sid),
                    });
                }
            }
        });
    }

    fn on_stats(&self, stats: SessionStats) {
        let status_label = match stats.status {
            SessionLinkStatus::Waiting => "Waiting for video",
            SessionLinkStatus::Live => "Live",
            SessionLinkStatus::IdleSkipping => "Idle",
            SessionLinkStatus::Degraded => "Degraded",
        };
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            if sv.session_id.as_deref() != Some(sid.as_str()) {
                return;
            }
            sv.connecting = stats.status == SessionLinkStatus::Waiting;
            sv.status_label = status_label.to_owned();
            if stats.width > 0 && stats.height > 0 {
                sv.width = stats.width;
                sv.height = stats.height;
            }
            sv.fps = stats.fps;
            sv.bitrate_mbps = stats.bitrate_mbps;
            sv.zero_copy = stats.zero_copy;
            sv.frames_rendered = stats.frames_rendered;
            if stats.frames_rendered > 0 {
                sv.waiting_hint = None;
            }
            if let Some(note) = stats.notice {
                let lower = note.to_ascii_lowercase();
                if lower.starts_with("error")
                    || lower.contains("failed")
                    || lower.contains("timed out")
                {
                    sv.error = Some(note);
                } else if stats.frames_rendered == 0 {
                    sv.waiting_hint = Some(note);
                }
            }
        });
    }

    fn on_drop_event(
        &self,
        stage: &'static str,
        _capture_seq: u64,
        _frame_id: Option<u32>,
        detail: &str,
    ) {
        if stage == "viewer_decode_err"
            && !self
                .presentation_error_reported
                .swap(true, Ordering::AcqRel)
        {
            let msg = format!("Video decode error: {detail}");
            eprintln!("[somewhere-desktop] {msg}");
            let sid = self.session_id.clone();
            self.app.update(move |s, _tx| {
                let sv = &mut s.devices.screen_viewer;
                if sv.session_id.as_deref() == Some(sid.as_str()) {
                    sv.error = Some(msg);
                }
            });
        }
    }

    fn on_cursor(&self, cursor: CursorUpdate) {
        {
            let mut slot = self
                .pending_cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(cursor);
        }
        if self
            .cursor_update_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let pending = Arc::clone(&self.pending_cursor);
            let scheduled = Arc::clone(&self.cursor_update_scheduled);
            let sid = self.session_id.clone();
            self.app.update_if(move |s, _tx| {
                scheduled.store(false, Ordering::Release);
                let latest = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                let Some(c) = latest else {
                    return false;
                };
                let sv = &mut s.devices.screen_viewer;
                if sv.session_id.as_deref() != Some(sid.as_str()) {
                    return false;
                }
                let nx = c.norm_x.clamp(0.0, 1.0);
                let ny = c.norm_y.clamp(0.0, 1.0);
                let effective_vis = c.visible
                    && c.owner.picr_renders_overlay()
                    && c.shape != plugged_in_protocol::CursorShape::Hidden;
                let next_scale = if c.scale.is_finite() && c.scale > 0.0 {
                    c.scale
                } else {
                    1.0
                };
                let changed = sv.cursor_visible != effective_vis
                    || (sv.cursor_x - nx).abs() > 0.0005
                    || (sv.cursor_y - ny).abs() > 0.0005
                    || sv.cursor_shape != c.shape
                    || (sv.cursor_hotspot_x - c.hotspot_x).abs() > 0.05
                    || (sv.cursor_hotspot_y - c.hotspot_y).abs() > 0.05
                    || (sv.cursor_scale - next_scale).abs() > 0.003
                    || sv.cursor_owner != c.owner;
                sv.cursor_visible = effective_vis;
                sv.cursor_x = nx;
                sv.cursor_y = ny;
                sv.cursor_shape = c.shape;
                sv.cursor_hotspot_x = c.hotspot_x;
                sv.cursor_hotspot_y = c.hotspot_y;
                sv.cursor_scale = next_scale;
                sv.cursor_owner = c.owner;
                changed
            });
        }
    }

    fn on_rtt_ms(&self, rtt_ms: f64) {
        let sid = self.session_id.clone();
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() == Some(sid.as_str()) {
                s.devices.screen_viewer.rtt_ms = rtt_ms;
            }
        });
    }

    fn on_notice(&self, message: String) {
        let sid = self.session_id.clone();
        let lower = message.to_ascii_lowercase();
        let is_err =
            lower.starts_with("error") || lower.contains("failed") || lower.contains("timed out");
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.session_id.as_deref() != Some(sid.as_str()) {
                return;
            }
            if is_err {
                s.devices.screen_viewer.error = Some(message.clone());
                s.devices.screen_viewer.connecting = false;
                s.set_error(message);
            } else {
                s.set_toast(message);
            }
        });
    }
}

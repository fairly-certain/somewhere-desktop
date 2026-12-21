//! `ScreenShareHost` Rune UI + zero-copy `RuneVideoBridge` adapter for `Somewhere.app`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_swap::ArcSwapOption;
use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_media::{VideoFrame, now_monotonic_us};
use plugged_in_protocol::CarrierTier;
use plugged_in_session::{
    CursorUpdate, FramePresentation, PinnedViewerHandle, ScreenShareHost, SessionFlightRecorder,
    SessionLinkStatus, SessionStats, SessionTransportKind,
};
use rune::{AppHandle, NativeSurface};

use crate::link_hud::{LinkRoute, WaterfallSample, wall_clock_ms};
use crate::screen_viewer::ScreenViewerPhase;
use crate::state::AppState;

pub(super) struct SomewhereScreenHost {
    /// Session flight recorder fed one 10 Hz waterfall snapshot per stats tick.
    pub(super) recorder: Arc<SessionFlightRecorder>,
    /// Persistent rolling JSONL screen + sound telemetry logger.
    pub(super) media_log: Arc<crate::screen_viewer::session_log::ViewerMediaLogger>,
    /// The viewer handle, set right after spawn, read lock-free on 120 Hz GPU presentation
    /// confirmations and stats ticks.
    pub(super) viewer: Arc<ArcSwapOption<PinnedViewerHandle>>,
    pub(super) surface: NativeSurface,
    pub(super) bridge: Mutex<RuneVideoBridge>,
    pub(super) app: AppHandle<AppState>,
    /// Set synchronously before local `PinnedViewerHandle::shutdown` so intentional teardown never
    /// fires a trailing duplicate `DeviceScreenStop` from `on_peer_disconnected`.
    pub(super) intentional_shutdown: Arc<AtomicBool>,
    /// Latest-wins cursor slot + coalescing flag so 120 Hz `PICR` updates never flood Rune UI.
    pub(super) pending_cursor: Arc<Mutex<Option<CursorUpdate>>>,
    pub(super) cursor_update_scheduled: Arc<AtomicBool>,
    pub(super) attempt: Arc<crate::screen_viewer::attempt::Attempt>,
    /// Latest control RTT (ms) as `f64::to_bits` (`f64::NAN` before first sample), coalesced into
    /// `on_stats` ticks instead of triggering unsynchronized UI rebuilds.
    pub(super) latest_rtt_bits: AtomicU64,
    /// Submit-to-GPU-completion duration (µs) of the last validated presented frame (`0` before first).
    pub(super) last_present_us: AtomicU64,
    /// Ensures GPU presentation or decode errors surface once without flooding UI updates.
    pub(super) presentation_error_reported: AtomicBool,
}

impl SomewhereScreenHost {
    fn latest_rtt_ms(&self) -> Option<f64> {
        let rtt = f64::from_bits(self.latest_rtt_bits.load(Ordering::Acquire));
        rtt.is_finite().then_some(rtt)
    }

    fn reconcile_idle_cursor_if_due(&self, now_us: u64) {
        if self.intentional_shutdown.load(Ordering::Acquire)
            || self.attempt.cancelled()
            || !self.attempt.claim_due_cursor_reconcile(now_us)
        {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update_if(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            sv.owns(&owner) && sv.reconcile_idle_pointer(now_monotonic_us())
        });
    }

    pub(super) fn confirm_presented(&self, frame_id: u32, drawn: Instant, completed: Instant) {
        self.record_render(frame_id, |frames| {
            frames.complete_with_epoch(frame_id, drawn, completed)
        });
    }

    fn record_render(
        &self,
        frame_id: u32,
        update: impl FnOnce(
            &mut crate::screen_viewer::presentation::Presentations,
        ) -> Option<crate::screen_viewer::presentation::PresentedFrame>,
    ) {
        let (at_us, frame_epoch, notify_visible) = {
            let mut receiver = self.attempt.receiver();
            if self.intentional_shutdown.load(Ordering::Acquire) || self.attempt.cancelled() {
                return;
            }
            let Some(presented) = update(&mut receiver.frames) else {
                return;
            };
            let current_epoch = self.attempt.current_recovery_epoch();
            let valid_epoch = presented.epoch == current_epoch;
            let promoted =
                self.attempt
                    .present_for_epoch(frame_id, presented.at_us, presented.epoch);
            let was_occluded = valid_epoch && self.attempt.set_occluded(false);
            if valid_epoch && self.attempt.has_submitted() {
                self.last_present_us
                    .store(presented.present_us, Ordering::Relaxed);
            }
            (presented.at_us, presented.epoch, promoted || was_occluded)
        };
        self.presentation_error_reported
            .store(false, Ordering::Release);
        if let Some(viewer) = self.viewer.load().as_deref() {
            viewer.frame_presented(frame_id, at_us);
        }
        self.reconcile_idle_cursor_if_due(at_us);
        if !notify_visible {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            s.mark_screen_viewer_visible_frame_presented_for_epoch(&owner, frame_epoch);
        });
    }
}

fn stats_indicate_media_progress(stats: &SessionStats) -> bool {
    stats.frames_rendered > 0
}

impl ScreenShareHost for SomewhereScreenHost {
    fn on_video_frame(&self, frame: &VideoFrame, is_warmup: bool) -> FramePresentation {
        let mut bridge = self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return FramePresentation::default();
        }
        let video = !is_warmup && frame.frame_id != 0;
        if video && self.attempt.decoded() {
            let owner = Arc::clone(&self.attempt);
            self.app.update(move |s, _tx| {
                let sv = &mut s.devices.screen_viewer;
                if sv.owns(&owner) && sv.frames_rendered == 0 && !owner.has_submitted() {
                    sv.mark_awaiting_capture(Some("Video decoded".into()));
                }
            });
        }
        let push_start = video.then(|| {
            let start_us = now_monotonic_us();
            let frame_epoch = self.attempt.current_recovery_epoch();
            #[expect(
                clippy::disallowed_methods,
                reason = "compare with Rune FrameTiming::submitted_at"
            )]
            self.attempt.receiver().frames.begin_with_epoch(
                frame.frame_id,
                Instant::now(),
                start_us,
                frame_epoch,
            );
            start_us
        });
        let push_result = bridge.push_frame(&self.surface, frame);
        drop(bridge);
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return FramePresentation::default();
        }
        if let Some(start_us) = push_start {
            self.reconcile_idle_cursor_if_due(start_us);
        }
        match push_result {
            Ok(res) => {
                if let Some(start_us) = push_start {
                    let first = self.attempt.submitted(start_us);
                    self.record_render(frame.frame_id, |frames| {
                        frames.accepted_with_epoch(frame.frame_id)
                    });
                    if first {
                        let owner = Arc::clone(&self.attempt);
                        let w = frame.width;
                        let h = frame.height;
                        self.app.update(move |s, _tx| {
                            let sv = &mut s.devices.screen_viewer;
                            if sv.owns(&owner) {
                                if w > 0 && h > 0 {
                                    sv.width = w;
                                    sv.height = h;
                                    let _moved = sv.sync_cursor_offset();
                                }
                                if sv.frames_rendered == 0 {
                                    sv.mark_awaiting_capture(Some("Waiting for GPU".into()));
                                }
                            }
                        });
                    }
                }
                // The decoder treats false as a dropped push. Only the Rune callback
                // counts towards the viewer's displayed frames and input gate.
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
                if video {
                    self.attempt.receiver().frames.failed(frame.frame_id);
                }
                if !self
                    .presentation_error_reported
                    .swap(true, Ordering::AcqRel)
                {
                    let msg = format!("Video presentation failed: {e}");
                    eprintln!("[somewhere-desktop] {msg}");
                    let emitted_before_present = !self.attempt.has_presented();
                    let owner = Arc::clone(&self.attempt);
                    self.app.update(move |s, _tx| {
                        let sv = &mut s.devices.screen_viewer;
                        if sv.owns(&owner)
                            && !(emitted_before_present
                                && (owner.has_presented() || sv.first_visible_frame_presented()))
                        {
                            sv.error = Some(msg);
                        }
                    });
                }
                FramePresentation::default()
            }
        }
    }

    fn presented_frame_count(&self) -> Option<u64> {
        Some(self.attempt.receiver().frames.completed)
    }

    fn on_transport_discovered(&self, kind: SessionTransportKind, _label: String) {
        let transport_label = match kind {
            SessionTransportKind::DirectLan => "Direct LAN",
            SessionTransportKind::TailscaleDirect => "Tailscale",
            SessionTransportKind::DerpRelay => "Tailscale DERP",
        };
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            if s.devices.screen_viewer.owns(&owner) {
                s.devices.screen_viewer.transport_label = transport_label.to_owned();
                s.devices.screen_viewer.route = LinkRoute::from_transport_label(transport_label);
            }
        });
    }

    fn on_peer_connected(&self, _peer_addr: SocketAddr) {
        self.attempt.connected();
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            let owned = {
                let sv = &mut s.devices.screen_viewer;
                if sv.owns(&owner) {
                    sv.active = true;
                    if sv.frames_rendered == 0 && !sv.first_visible_frame_presented() {
                        sv.mark_awaiting_capture(
                            owner
                                .first_frame()
                                .decoded_us
                                .is_none()
                                .then(|| "Waiting for video".into()),
                        );
                    }
                    true
                } else {
                    false
                }
            };
            if owned {
                s.clear_screen_viewer_error(&owner);
            }
        });
    }

    fn on_peer_disconnected(&self, _listen_addr: SocketAddr) {
        if self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        let waiting = self.attempt.waiting_message();
        self.app.update(move |s, tx| {
            if s.devices.screen_viewer.owns(&owner) {
                let reason = s.devices.screen_viewer.error.clone().unwrap_or_else(|| {
                    if s.devices.screen_viewer.frames_rendered == 0 {
                        format!(
                            "{} disconnected. {waiting}",
                            s.devices.screen_viewer.peer_label
                        )
                    } else {
                        "Disconnected from remote screen host".into()
                    }
                });
                let _flushed = s.flush_screen_viewer_input();
                tx.set_pointer_mode(rune::PointerMode::FREE);
                s.devices.screen_busy = false;
                s.devices.screen_viewer.reset(Some(reason.clone()));
                s.sync_screen_window_transparency(tx);
                s.set_error(reason);
                if let Some(worker) = &s.backend {
                    // Both the button and this callback claim the same active
                    // attempt. A stale disconnect must never fall back to a peer stop.
                    worker.send(crate::backend::BackendCommand::DeviceScreenCancel(owner));
                }
            }
        });
    }

    fn on_recovery_state(&self, status: plugged_in_session::RecoveryStatus) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, tx| {
            let sv = &mut s.devices.screen_viewer;
            if !sv.owns(&owner) {
                return;
            }
            match status.phase {
                plugged_in_session::RecoveryPhase::Reconnecting => {
                    tx.set_pointer_mode(rune::PointerMode::FREE);
                    sv.mark_reconnecting(
                        status.attempt,
                        status.max_attempts,
                        status.reason,
                        status.next_retry_ms,
                    );
                }
                plugged_in_session::RecoveryPhase::AwaitingFirstFrame => {
                    tx.set_pointer_mode(rune::PointerMode::FREE);
                    sv.mark_reconnecting(
                        status.attempt,
                        status.max_attempts,
                        status
                            .reason
                            .or_else(|| Some("Awaiting fresh video frame".into())),
                        None,
                    );
                }
                plugged_in_session::RecoveryPhase::FailedTerminal => {
                    if let Some(reason) = status.reason {
                        sv.error = Some(reason);
                    }
                }
                plugged_in_session::RecoveryPhase::Idle
                | plugged_in_session::RecoveryPhase::Recovered
                | plugged_in_session::RecoveryPhase::Cancelled => {}
            }
        });
    }

    fn on_stats(&self, stats: SessionStats) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        if stats_indicate_media_progress(&stats) {
            let _first_media = self.attempt.record_media_progress(now_monotonic_us());
        }
        // The live carrier (`IrohRelay`, DERP …) wins over the transport-discovery label once
        // the media leg reports one.
        let live_route = self
            .viewer
            .load()
            .as_deref()
            .and_then(|h| match h.carrier_tier() {
                CarrierTier::Idle | CarrierTier::Unavailable => None,
                tier => Some(LinkRoute::from_carrier(tier, &h.network_path())),
            });
        self.attempt.route(
            live_route.map(|r| r.tier),
            self.recorder.stress().masked_tier(),
        );
        let (completed, receiver_snapshot) = {
            let mut receiver = self.attempt.receiver();
            if let Some(health) = receiver.health.as_mut() {
                health.stats(
                    stats.frames_rendered,
                    stats.fec_recovered,
                    stats.needs_keyframe,
                    stats.decode_ms,
                    stats.gpu_ms,
                );
            }
            (receiver.frames.completed, receiver.snapshot())
        };
        let latest_rtt = receiver_snapshot
            .and_then(|h| h.control_rtt_ms)
            .or_else(|| self.latest_rtt_ms());
        let recorder = Arc::clone(&self.recorder);
        let status_label = match stats.status {
            SessionLinkStatus::Waiting => "Awaiting capture",
            SessionLinkStatus::Reconnecting => "Reconnecting",
            SessionLinkStatus::Live => "Live",
            SessionLinkStatus::IdleSkipping => "Idle",
            SessionLinkStatus::Degraded => "Degraded",
        };
        let (sound_state_label, audio_snap) = {
            let viewer_guard = self.viewer.load();
            match viewer_guard.as_deref() {
                Some(h) => {
                    let s = match h.sound_state() {
                        Some(plugged_in_session::audio::SoundState::Off) => "off",
                        Some(plugged_in_session::audio::SoundState::Waiting) => "waiting",
                        Some(plugged_in_session::audio::SoundState::Receiving) => "receiving",
                        Some(plugged_in_session::audio::SoundState::Muted) => "muted",
                        Some(plugged_in_session::audio::SoundState::Stopped) => "stopped",
                        Some(plugged_in_session::audio::SoundState::AwaitingHost) => {
                            "awaiting_host"
                        }
                        Some(plugged_in_session::audio::SoundState::TimedOut) => "timed_out",
                        Some(plugged_in_session::audio::SoundState::Unavailable) => "unavailable",
                        Some(plugged_in_session::audio::SoundState::OutputFailed) => {
                            "output_failed"
                        }
                        Some(plugged_in_session::audio::SoundState::CaptureFailed) => {
                            "capture_failed"
                        }
                        Some(plugged_in_session::audio::SoundState::Interrupted) => "interrupted",
                        None => "none",
                    };
                    (s, h.audio_telemetry())
                }
                None => ("none", None),
            }
        };
        let route_label = live_route.map_or("unknown", LinkRoute::label);
        #[allow(
            clippy::disallowed_methods,
            reason = "monotonic cadence throttle for diagnostic viewer telemetry log"
        )]
        let log_now = Instant::now();
        let present_us = self.last_present_us.load(Ordering::Relaxed);
        let present_ms = (present_us > 0).then(|| present_us as f64 / 1000.0);
        self.media_log.maybe_log_tick(
            log_now,
            crate::screen_viewer::session_log::ViewerTickSnapshot {
                attempt_id: self.attempt.id,
                status: status_label,
                route: route_label,
                fps: stats.fps,
                bitrate_mbps: stats.bitrate_mbps,
                rtt_ms: latest_rtt,
                decode_ms: stats.decode_ms,
                gpu_ms: stats.gpu_ms,
                present_ms,
                frames_rendered: stats.frames_rendered.max(completed),
                fec_recovered: stats.fec_recovered,
                needs_keyframe: stats.needs_keyframe,
                zero_copy: stats.zero_copy,
                sound_state: sound_state_label,
                audio: audio_snap,
            },
        );
        let emitted_before_present = !self.attempt.has_presented();
        let owner = Arc::clone(&self.attempt);
        self.app.update_if(move |s, _tx| {
            let telemetry_visible_before = s.telemetry_chrome_visible();
            let sv = &mut s.devices.screen_viewer;
            if !sv.owns(&owner) {
                return false;
            }
            let cursor_rebuilt = sv.reconcile_idle_pointer(now_monotonic_us());
            // A decoder submission or a warm-up count cannot open the input gate.
            if sv.frames_rendered > 0 && matches!(sv.phase, ScreenViewerPhase::Live) {
                // An older waiting tick can arrive after the only frame of a static screen.
                if !matches!(
                    stats.status,
                    SessionLinkStatus::Waiting | SessionLinkStatus::Reconnecting
                ) {
                    sv.status_label = status_label.to_owned();
                }
                sv.frames_rendered = sv.frames_rendered.max(completed);
            }
            if stats.width > 0
                && stats.height > 0
                && (sv.width != stats.width || sv.height != stats.height)
            {
                sv.width = stats.width;
                sv.height = stats.height;
                let _moved = sv.sync_cursor_offset();
            }
            sv.fps = stats.fps;
            sv.bitrate_mbps = stats.bitrate_mbps;
            if let Some(rtt) = latest_rtt {
                sv.rtt_ms = Some(rtt);
            }
            if let Some(route) = live_route {
                sv.route = route;
                sv.transport_label = route.label().to_owned();
            }
            let sample = WaterfallSample {
                at_ms: wall_clock_ms(),
                fps: stats.fps,
                bitrate_mbps: stats.bitrate_mbps,
                rtt_ms: sv.rtt_ms,
                capped: sv.route.capped_recovery(),
            };
            let stored = sv.waterfall.record(sample);
            let _recorded = recorder.record_waterfall(sample.snapshot(sv.route));
            sv.zero_copy = stats.zero_copy;
            if sv.frames_rendered > 0 {
                sv.waiting_hint = None;
            }
            if let Some(note) = stats.notice {
                let lower = note.to_ascii_lowercase();
                if lower.starts_with("error")
                    || lower.contains("failed")
                    || lower.contains("timed out")
                {
                    if !(emitted_before_present
                        && (owner.has_presented() || sv.first_visible_frame_presented()))
                    {
                        sv.error = Some(note);
                    }
                } else if sv.frames_rendered == 0 {
                    sv.waiting_hint = Some(note);
                }
            }
            let telemetry_visible_after = s.telemetry_chrome_visible();
            let telemetry_rebuilt = s.devices.screen_viewer.on_stats_telemetry_check(
                telemetry_visible_before || telemetry_visible_after,
                receiver_snapshot,
                stored,
            );
            cursor_rebuilt || telemetry_rebuilt
        });
    }

    fn on_drop_event(
        &self,
        stage: &'static str,
        _capture_seq: u64,
        _frame_id: Option<u32>,
        detail: &str,
    ) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        if let Some(health) = self.attempt.receiver().health.as_mut() {
            health.record_drop(stage);
        }
        self.media_log
            .log_drop_event(self.attempt.id, stage, detail);
        if stage == "viewer_decode_err"
            && !self
                .presentation_error_reported
                .swap(true, Ordering::AcqRel)
        {
            let msg = format!("Video decode error: {detail}");
            eprintln!("[somewhere-desktop] {msg}");
            let owner = Arc::clone(&self.attempt);
            self.app.update(move |s, _tx| {
                let sv = &mut s.devices.screen_viewer;
                if sv.owns(&owner) {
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
            let owner = Arc::clone(&self.attempt);
            self.app.update_if(move |s, tx| {
                scheduled.store(false, Ordering::Release);
                let latest = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                let Some(c) = latest else {
                    return false;
                };
                if !s.devices.screen_viewer.owns(&owner) {
                    return false;
                }
                let now_us = now_monotonic_us();
                let cursor_rebuilt = s.devices.screen_viewer.apply_host_cursor(c, now_us);
                let lock_changed = s.evaluate_auto_pointer_lock(tx, now_us);
                cursor_rebuilt || lock_changed
            });
        }
    }

    fn on_rtt_ms(&self, rtt_ms: f64) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        if let Some(health) = self.attempt.receiver().health.as_mut() {
            health.control_rtt_ms = Some(rtt_ms);
        }
        if rtt_ms.is_finite() {
            self.latest_rtt_bits
                .store(rtt_ms.to_bits(), Ordering::Release);
        }
    }

    fn on_notice(&self, message: String) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
        }
        let emitted_before_present = !self.attempt.has_presented();
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            s.apply_screen_viewer_notice_for_phase(&owner, message, emitted_before_present);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugged_in_platform::{BufferProfile, TrafficClass};
    use plugged_in_protocol::{
        CandidateAddr, CandidateKind, PinScheme, ScreenDialDirection, ScreenPermission,
        ViewerSessionGrant,
    };
    use plugged_in_session::{
        BindLegRole, PinnedViewerConfig, PinnedViewerTransport, SingleUseBindSlot,
        accept_pinned_leg, generate_session_binding_token, spawn_pinned_viewer,
    };
    use plugged_in_transport::{PathKind, QuicPeer};
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;

    #[test]
    fn dual_channel_viewer_completes_magic_bind_and_drops_cleanly_from_sync_thread() {
        struct CountingSink {
            connected: AtomicBool,
            frames: AtomicU64,
        }
        impl ScreenShareHost for CountingSink {
            fn on_video_frame(&self, _frame: &VideoFrame, _is_warmup: bool) -> FramePresentation {
                self.frames.fetch_add(1, Ordering::Release);
                FramePresentation {
                    presented: true,
                    zero_copy: false,
                    used_nv12_renderer: false,
                    gpu_ms: 0.1,
                }
            }
            fn on_peer_connected(&self, _peer_addr: SocketAddr) {
                self.connected.store(true, Ordering::Release);
            }
        }

        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            ScreenDialDirection::ViewerDialsHost,
        )
        .expect("bind dual-channel viewer transport");
        assert_ne!(
            advert.control_node_id, advert.media_node_id,
            "VO and VI viewer endpoints must use distinct ephemeral TLS pins"
        );

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-host-quic-v2")
            .enable_all()
            .build()
            .expect("host runtime");
        let (host_ctrl, host_media) = {
            let _enter = host_rt.enter();
            let ctrl = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVoice,
                BufferProfile::Input,
                advert.control_node_id,
            )
            .expect("bind host VO control");
            let media = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
                advert.media_node_id,
            )
            .expect("bind host VI media");
            (ctrl, media)
        };
        let host_ctrl_addr = host_ctrl.local_addr().expect("host ctrl addr");
        let host_media_addr = host_media.local_addr().expect("host media addr");
        let host_ctrl_id = host_ctrl.node_id();
        let host_media_id = host_media.node_id();
        let token = generate_session_binding_token().expect("generate token");
        let slot = Arc::new(SingleUseBindSlot::new("screen-live-v2", &token).expect("bind slot"));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

        #[expect(
            clippy::disallowed_methods,
            reason = "loopback host joined by this test"
        )]
        let host_task = host_rt.handle().spawn(async move {
            let accepted = tokio::try_join!(
                accept_pinned_leg(
                    &host_ctrl,
                    BindLegRole::Control,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
                accept_pinned_leg(
                    &host_media,
                    BindLegRole::Media,
                    Arc::clone(&slot),
                    Duration::from_secs(5),
                ),
            );
            if let Ok((ctrl_sess, media_sess)) = accepted {
                drop(stop_rx.await);
                ctrl_sess.close();
                media_sess.close();
            }
            host_ctrl.close();
            host_media.close();
        });

        let grant = ViewerSessionGrant {
            session_id: "screen-live-v2".into(),
            host_label: "loopback-host".into(),
            host_node_id: host_ctrl_id.to_hex(),
            host_media_node_id: Some(host_media_id.to_hex()),
            pin_scheme: PinScheme::SpkiDerSha256V2,
            direction: ScreenDialDirection::ViewerDialsHost,
            permissions: ScreenPermission::ViewOnly,
            control_candidates: vec![CandidateAddr {
                addr: host_ctrl_addr,
                kind: CandidateKind::DirectLan,
            }],
            media_candidates: vec![CandidateAddr {
                addr: host_media_addr,
                kind: CandidateKind::DirectLan,
            }],
            session_binding_token: token,
            expires_at_unix_s: 0,
            ..ViewerSessionGrant::default()
        };
        let cfg = PinnedViewerConfig::from_grant(&grant, transport).expect("config from grant");

        let sink = Arc::new(CountingSink {
            connected: AtomicBool::new(false),
            frames: AtomicU64::new(0),
        });
        let handle = spawn_pinned_viewer(cfg, Arc::clone(&sink) as Arc<dyn ScreenShareHost>);

        let mut connected = false;
        for _ in 0..100 {
            if sink.connected.load(Ordering::Acquire) {
                connected = true;
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "bounded wait for the real loopback handshake"
            )]
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            connected,
            "dual-channel VO+VI PinnedViewerTransport must complete mutual TLS + MAGIC_BIND handshake"
        );

        drop(handle);
        drop(stop_tx);
        drop(host_rt.block_on(host_task));
        drop(host_rt);
    }

    #[test]
    fn on_notice_keeps_connecting_true_while_zero_frames_received() {
        let mut state = AppState::scene_devices();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "01MAYBEPEER0000000000000000".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        assert!(state.devices.screen_viewer.connecting);
        assert_eq!(state.devices.screen_viewer.frames_rendered, 0);

        state.apply_screen_viewer_notice(
            &attempt,
            "Direct LAN probe timed out; falling back to relay".into(),
        );
        assert!(
            state.devices.screen_viewer.connecting,
            "0-frame session must stay connecting after diagnostic notice"
        );
        assert_eq!(
            state.devices.screen_viewer.error.as_deref(),
            Some("Direct LAN probe timed out; falling back to relay")
        );

        state.apply_screen_viewer_notice(&attempt, "Rebinding media socket".into());
        assert!(
            state.devices.screen_viewer.connecting,
            "0-frame session must stay connecting after informational notice"
        );

        // Terminal disconnect resets the viewer cleanly and preserves the reconnect target.
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected from remote screen host".into()));
        assert!(!state.devices.screen_viewer.connecting);
        assert!(!state.devices.screen_viewer.active);
        assert_eq!(
            state.devices.screen_viewer.phase,
            ScreenViewerPhase::Terminal {
                reason: "Disconnected from remote screen host".into(),
            }
        );
        assert!(state.devices.screen_viewer.last_reconnect_target.is_some());
    }

    fn test_screen_host(
        attempt: Arc<crate::screen_viewer::attempt::Attempt>,
    ) -> SomewhereScreenHost {
        let app = rune::App::new(rune::AppSpec::new(
            "test-host",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        SomewhereScreenHost {
            recorder: Arc::new(SessionFlightRecorder::new(
                "viewer",
                Arc::clone(plugged_in_session::StressController::global()),
            )),
            media_log: Arc::new(crate::screen_viewer::session_log::ViewerMediaLogger::disabled()),
            viewer: Arc::new(ArcSwapOption::empty()),
            surface: NativeSurface::new(),
            bridge: Mutex::new(RuneVideoBridge::without_wgpu()),
            app: app.handle(),
            intentional_shutdown: Arc::new(AtomicBool::new(false)),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
            attempt,
            latest_rtt_bits: AtomicU64::new(f64::NAN.to_bits()),
            last_present_us: AtomicU64::new(0),
            presentation_error_reported: AtomicBool::new(false),
        }
    }

    #[test]
    fn c08_zero_frame_stats_never_suspend_first_media_watchdog() {
        let attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let host = test_screen_host(Arc::clone(&attempt));
        let t0 = crate::backend::test_now_monotonic();
        let mut watchdog = crate::backend::StartupWatchdog::default();
        watchdog.arm(Arc::clone(&attempt), t0);

        for status in [
            SessionLinkStatus::Waiting,
            SessionLinkStatus::Live,
            SessionLinkStatus::IdleSkipping,
            SessionLinkStatus::Degraded,
        ] {
            let stats = SessionStats {
                status,
                frames_rendered: 0,
                ..SessionStats::default()
            };
            assert!(
                !stats_indicate_media_progress(&stats),
                "zero-frame {status:?} stats must not indicate media progress"
            );
            host.on_stats(stats);
        }
        assert!(!attempt.has_media_progress());
        assert!(matches!(
            watchdog.poll(t0 + Duration::from_secs(34), true),
            crate::backend::WatchdogAction::WaitUntil(at)
                if at == t0 + crate::backend::FIRST_MEDIA_TIMEOUT
        ));
        assert!(matches!(
            watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::TimedOut(timed_out) if Arc::ptr_eq(&timed_out, &attempt)
        ));

        // Positive frame counts do indicate active media progress and suspend the watchdog.
        for status in [
            SessionLinkStatus::Degraded,
            SessionLinkStatus::IdleSkipping,
            SessionLinkStatus::Live,
        ] {
            let active = SessionStats {
                status,
                frames_rendered: 1,
                ..SessionStats::default()
            };
            assert!(stats_indicate_media_progress(&active));
        }
    }

    #[test]
    fn c08_failed_push_frame_times_out_at_35s_while_accepted_push_survives_45s_occluded() {
        use plugged_in_media::{ColorMatrix, FrameBacking, Nv12Buffer, PixelFormat};

        // Persistent `bridge.push_frame` failure before first presentation must NOT suspend the
        // startup watchdog: it still times out cleanly at 35 s.
        let failing_attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let failing_host = test_screen_host(Arc::clone(&failing_attempt));
        let t0 = crate::backend::test_now_monotonic();
        let mut failing_watchdog = crate::backend::StartupWatchdog::default();
        failing_watchdog.arm(Arc::clone(&failing_attempt), t0);

        for frame_id in 1..=5_u32 {
            // Mismatched dimensions (4x4 frame with 2x2 NV12 planes) deterministically force
            // `RuneVideoBridge::push_frame` -> `NativeSurface::push_bytes` to return `Err`.
            let bad_frame = VideoFrame {
                frame_id,
                width: 4,
                height: 4,
                pixel_format: PixelFormat::Nv12,
                matrix: ColorMatrix::Bt709Full,
                is_keyframe: frame_id == 1,
                capture_ts_us: 100,
                decode_done_us: 200,
                backing: FrameBacking::CpuNv12(Nv12Buffer::new(2, 2, ColorMatrix::Bt709Full)),
            };
            let pres = failing_host.on_video_frame(&bad_frame, false);
            assert!(!pres.presented);
        }
        assert!(failing_attempt.first_frame().decoded_us.is_some());
        assert!(!failing_attempt.has_submitted());
        assert!(!failing_attempt.has_media_progress());
        assert!(failing_attempt.waiting_message().contains("submit"));
        assert!(matches!(
            failing_watchdog.poll(t0 + Duration::from_secs(34), true),
            crate::backend::WatchdogAction::WaitUntil(at)
                if at == t0 + crate::backend::FIRST_MEDIA_TIMEOUT
        ));
        assert!(matches!(
            failing_watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::TimedOut(timed_out)
                if Arc::ptr_eq(&timed_out, &failing_attempt)
        ));

        // Healthy occluded stream where `bridge.push_frame` succeeds without compositor
        // `confirm_presented` suspends the startup watchdog past 45 s.
        let occluded_attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        assert!(!occluded_attempt.set_occluded(true));
        let occluded_host = test_screen_host(Arc::clone(&occluded_attempt));
        let mut occluded_watchdog = crate::backend::StartupWatchdog::default();
        occluded_watchdog.arm(Arc::clone(&occluded_attempt), t0);

        let good_frame = VideoFrame {
            frame_id: 1,
            width: 4,
            height: 4,
            pixel_format: PixelFormat::Nv12,
            matrix: ColorMatrix::Bt709Full,
            is_keyframe: true,
            capture_ts_us: 100,
            decode_done_us: 200,
            backing: FrameBacking::CpuNv12(Nv12Buffer::new(4, 4, ColorMatrix::Bt709Full)),
        };
        let pres = occluded_host.on_video_frame(&good_frame, false);
        assert!(pres.presented);
        assert!(occluded_attempt.has_submitted());
        assert!(occluded_attempt.has_media_progress());
        assert!(!occluded_attempt.has_presented());
        assert!(matches!(
            occluded_watchdog.poll(t0 + crate::backend::FIRST_MEDIA_TIMEOUT, true),
            crate::backend::WatchdogAction::Suspended
        ));
        assert!(matches!(
            occluded_watchdog.poll(t0 + Duration::from_secs(45), true),
            crate::backend::WatchdogAction::Suspended
        ));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn last_present_us_only_updates_for_validated_current_epoch_completions() {
        let attempt = Arc::new(crate::screen_viewer::attempt::Attempt::new(
            "display".into(),
            true,
        ));
        let host = test_screen_host(Arc::clone(&attempt));
        let base_instant = Instant::now();
        let old_instant = base_instant - Duration::from_secs(1);
        let base_us = now_monotonic_us();

        let last_present = || host.last_present_us.load(Ordering::Relaxed);
        assert_eq!(last_present(), 0);

        // Warm-up, unknown, previous-attempt, and inverted completions never publish.
        host.confirm_presented(0, base_instant, base_instant + Duration::from_millis(9));
        host.confirm_presented(99, base_instant, base_instant + Duration::from_millis(8));
        assert_eq!(last_present(), 0);

        // Register frame 1 in epoch 0 and mark it submitted + accepted.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(1, base_instant, base_us, 0);
        assert!(attempt.submitted(base_us));
        host.record_render(1, |frames| frames.accepted_with_epoch(1));
        assert_eq!(last_present(), 0);

        // Stale previous-attempt draw and inverted completion for frame 1 are rejected.
        host.confirm_presented(1, old_instant, base_instant + Duration::from_millis(12));
        host.confirm_presented(1, base_instant + Duration::from_millis(5), base_instant);
        assert_eq!(last_present(), 0);

        // Validated normal completion publishes submit-to-completion duration.
        host.confirm_presented(
            1,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(4),
        );
        assert_eq!(last_present(), 3_000);

        // Duplicate, warm-up, unknown, and failed-push completions do not overwrite.
        host.confirm_presented(1, base_instant, base_instant + Duration::from_millis(20));
        host.confirm_presented(0, base_instant, base_instant + Duration::from_millis(20));
        host.confirm_presented(42, base_instant, base_instant + Duration::from_millis(20));
        attempt
            .receiver()
            .frames
            .begin_with_epoch(2, base_instant, base_us + 10_000, 0);
        host.confirm_presented(2, base_instant, base_instant + Duration::from_millis(15));
        attempt.receiver().frames.failed(2);
        host.record_render(2, |frames| frames.accepted_with_epoch(2));
        assert_eq!(last_present(), 3_000);

        // Wrong-epoch normal completion does not overwrite after recovery advances the epoch.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(3, base_instant, base_us + 20_000, 0);
        host.record_render(3, |frames| frames.accepted_with_epoch(3));
        assert_eq!(attempt.begin_recovery(), 1);
        host.confirm_presented(3, base_instant, base_instant + Duration::from_millis(25));
        assert_eq!(last_present(), 3_000);

        // Validated early completion keeps its first timestamp and publishes on acceptance.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(4, base_instant, base_us + 30_000, 1);
        host.confirm_presented(
            4,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(6),
        );
        host.confirm_presented(
            4,
            base_instant + Duration::from_millis(1),
            base_instant + Duration::from_millis(20),
        );
        assert_eq!(last_present(), 3_000);
        host.record_render(4, |frames| frames.accepted_with_epoch(4));
        assert_eq!(last_present(), 5_000);

        // Early completion whose epoch goes stale before acceptance does not overwrite.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(5, base_instant, base_us + 40_000, 1);
        host.confirm_presented(5, base_instant, base_instant + Duration::from_millis(12));
        assert_eq!(attempt.begin_recovery(), 2);
        host.record_render(5, |frames| frames.accepted_with_epoch(5));
        assert_eq!(last_present(), 5_000);

        // Validated normal completion in the new epoch updates cleanly.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(6, base_instant, base_us + 50_000, 2);
        host.record_render(6, |frames| frames.accepted_with_epoch(6));
        host.confirm_presented(6, base_instant, base_instant + Duration::from_millis(2));
        assert_eq!(last_present(), 2_000);

        // Completions after intentional shutdown do not overwrite.
        attempt
            .receiver()
            .frames
            .begin_with_epoch(7, base_instant, base_us + 60_000, 2);
        host.record_render(7, |frames| frames.accepted_with_epoch(7));
        host.intentional_shutdown.store(true, Ordering::Release);
        host.confirm_presented(7, base_instant, base_instant + Duration::from_millis(50));
        assert_eq!(last_present(), 2_000);
    }
}

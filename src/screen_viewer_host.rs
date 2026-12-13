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
use crate::state::AppState;

pub(super) struct SomewhereScreenHost {
    /// Session flight recorder fed one 10 Hz waterfall snapshot per stats tick.
    pub(super) recorder: Arc<SessionFlightRecorder>,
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
    /// Ensures GPU presentation or decode errors surface once without flooding UI updates.
    pub(super) presentation_error_reported: AtomicBool,
}

impl SomewhereScreenHost {
    fn latest_rtt_ms(&self) -> Option<f64> {
        let rtt = f64::from_bits(self.latest_rtt_bits.load(Ordering::Acquire));
        rtt.is_finite().then_some(rtt)
    }

    pub(super) fn confirm_presented(&self, frame_id: u32, drawn: Instant, completed: Instant) {
        self.record_render(frame_id, |frames| {
            frames.complete(frame_id, drawn, completed)
        });
    }

    fn record_render(
        &self,
        frame_id: u32,
        update: impl FnOnce(&mut crate::screen_viewer::presentation::Presentations) -> Option<u64>,
    ) {
        let (at_us, first) = {
            let mut receiver = self.attempt.receiver();
            if self.intentional_shutdown.load(Ordering::Acquire) || self.attempt.cancelled() {
                return;
            }
            let Some(at_us) = update(&mut receiver.frames) else {
                return;
            };
            (at_us, self.attempt.present(frame_id, at_us))
        };
        if let Some(viewer) = self.viewer.load().as_deref() {
            viewer.frame_presented(frame_id, at_us);
        }
        if !first {
            return;
        }
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            if sv.owns(&owner) {
                sv.connecting = false;
                sv.status_label = "Live".into();
                sv.frames_rendered = sv.frames_rendered.max(1);
                sv.waiting_hint = None;
            }
        });
    }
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
                    sv.status_label = "Video decoded".into();
                }
            });
        }
        let push_start = video.then(|| {
            let start_us = now_monotonic_us();
            #[expect(
                clippy::disallowed_methods,
                reason = "compare with Rune FrameTiming::submitted_at"
            )]
            self.attempt
                .receiver()
                .frames
                .begin(frame.frame_id, Instant::now(), start_us);
            start_us
        });
        let push_result = bridge.push_frame(&self.surface, frame);
        drop(bridge);
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return FramePresentation::default();
        }
        match push_result {
            Ok(res) => {
                if let Some(start_us) = push_start {
                    let first = self.attempt.submitted(start_us);
                    self.record_render(frame.frame_id, |frames| frames.accepted(frame.frame_id));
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
                                    sv.connecting = true;
                                    sv.status_label = "Waiting for GPU".into();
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
                    let owner = Arc::clone(&self.attempt);
                    self.app.update(move |s, _tx| {
                        let sv = &mut s.devices.screen_viewer;
                        if sv.owns(&owner) {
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
            let sv = &mut s.devices.screen_viewer;
            if sv.owns(&owner) {
                sv.active = true;
                if sv.frames_rendered == 0 && owner.first_frame().decoded_us.is_none() {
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

    fn on_stats(&self, stats: SessionStats) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            return;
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
            SessionLinkStatus::Waiting => "Waiting for video",
            SessionLinkStatus::Live => "Live",
            SessionLinkStatus::IdleSkipping => "Idle",
            SessionLinkStatus::Degraded => "Degraded",
        };
        let owner = Arc::clone(&self.attempt);
        self.app.update_if(move |s, _tx| {
            let sv = &mut s.devices.screen_viewer;
            if !sv.owns(&owner) {
                return false;
            }
            sv.reconcile_idle_pointer(now_monotonic_us());
            // A decoder submission or a warm-up count cannot open the input gate.
            if sv.frames_rendered > 0 {
                // An older waiting tick can arrive after the only frame of a static screen.
                if stats.status != SessionLinkStatus::Waiting {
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
                    sv.error = Some(note);
                } else if sv.frames_rendered == 0 {
                    sv.waiting_hint = Some(note);
                }
            }
            sv.should_rebuild_telemetry(receiver_snapshot, stored)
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
                if !sv.owns(&owner) {
                    return false;
                }
                sv.apply_host_cursor(c, now_monotonic_us())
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
        let owner = Arc::clone(&self.attempt);
        self.app.update(move |s, _tx| {
            s.apply_screen_viewer_notice(&owner, message);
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

        // Terminal disconnect resets the viewer cleanly.
        state
            .devices
            .screen_viewer
            .reset(Some("Disconnected from remote screen host".into()));
        assert!(!state.devices.screen_viewer.connecting);
        assert!(!state.devices.screen_viewer.active);
    }
}

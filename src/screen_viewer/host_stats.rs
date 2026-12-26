//! `on_stats` telemetry, waterfall, and media-log projection for [`super::SomewhereScreenHost`].

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use plugged_in_media::now_monotonic_us;
use plugged_in_protocol::CarrierTier;
use plugged_in_session::{SessionLinkStatus, SessionStats};

use crate::link_hud::{LinkRoute, WaterfallSample, wall_clock_ms};
use crate::screen_viewer::ScreenViewerPhase;

use super::SomewhereScreenHost;

pub(super) fn stats_indicate_media_progress(stats: &SessionStats) -> bool {
    stats.frames_rendered > 0
}

impl SomewhereScreenHost {
    pub(super) fn handle_stats(&self, stats: SessionStats) {
        if self.attempt.cancelled() || self.intentional_shutdown.load(Ordering::Acquire) {
            self.audio_coex.stop();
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
        let (sound_state_label, sound_active, audio_snap) = {
            let viewer_guard = self.viewer.load();
            match viewer_guard.as_deref() {
                Some(h) => {
                    let sound = h.sound_state();
                    let s = match sound {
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
                    let active = !matches!(stats.status, SessionLinkStatus::Reconnecting)
                        && matches!(
                            sound,
                            Some(
                                plugged_in_session::audio::SoundState::Waiting
                                    | plugged_in_session::audio::SoundState::AwaitingHost
                                    | plugged_in_session::audio::SoundState::Receiving
                            )
                        );
                    (s, active, h.audio_telemetry())
                }
                None => ("none", false, None),
            }
        };
        self.audio_coex.set_sound_active(sound_active);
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
                ) && sv.status_label != status_label
                {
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
                let label = route.label();
                if sv.transport_label != label {
                    sv.transport_label = label.to_owned();
                }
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
                        && sv.error.as_deref() != Some(note.as_str())
                    {
                        sv.error = Some(note);
                    }
                } else if sv.frames_rendered == 0
                    && sv.waiting_hint.as_deref() != Some(note.as_str())
                {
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
}

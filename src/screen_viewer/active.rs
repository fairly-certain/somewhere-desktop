//! Live dual-channel (`VO` + `VI`) mutually-pinned screen viewer lifecycle handle (`ActivePinnedViewer`).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwapOption;
use plugged_in_desktop_io_fabric::ScreenShareAudioCoordinator;
use plugged_in_desktop_surface::RuneVideoBridge;
use plugged_in_protocol::{ScreenDialDirection, StressDirective};
#[cfg(any(
    not(any(target_os = "macos", target_os = "linux")),
    feature = "screen-benchmark"
))]
use plugged_in_session::spawn_pinned_viewer;
use plugged_in_session::{
    HostPifsManagerConfig, PifsReceiverManager, PinnedViewerConfig, PinnedViewerHandle,
    PinnedViewerTransport, ReplacementPairProvider, SessionFlightRecorder, StressController,
};
use rune::{AppHandle, NativeSurface};
use sw_client_core::Core;

use super::attempt::{self, Attempt};
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    not(feature = "screen-benchmark")
))]
use super::sound;
use super::{generation_surface, receiver, recovery, release_before_detach, retire_generation};
use crate::screen_input::ScreenInputSink;
use crate::screen_viewer_grant::parse_screen_start_response;
use crate::screen_viewer_host::SomewhereScreenHost;
use crate::state::AppState;

/// Owned handle to a live dual-channel (`VO` + `VI`) mutually-pinned screen viewer on `DeviceWorker`.
pub(crate) struct ActivePinnedViewer {
    handle: Arc<PinnedViewerHandle>,
    /// 10 Hz waterfall ring + stress state for the flight-recorder bundle.
    recorder: Arc<SessionFlightRecorder>,
    /// Persistent rolling JSONL screen + sound telemetry logger.
    media_log: Arc<super::session_log::ViewerMediaLogger>,
    /// Fail-open coordinator suspending `io-fabric` desk audio for this peer while screen-share
    /// computer sound is active.
    audio_coex: Arc<ScreenShareAudioCoordinator>,
    /// The host adapter's handle slot, cleared on shutdown so no handle outlives the session.
    viewer_slot: Arc<ArcSwapOption<PinnedViewerHandle>>,
    input_sink: ScreenInputSink,
    drop_sink: super::file_drop_dispatch::ScreenFileDropSink,
    incoming_pifs: Mutex<Option<Arc<PifsReceiverManager>>>,
    session_id: String,
    peer_daemon: String,
    intentional_shutdown: Arc<AtomicBool>,
    attempt: Arc<Attempt>,
    replacement_provider: Arc<recovery::SwdReplacementProvider>,
}

impl fmt::Debug for ActivePinnedViewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivePinnedViewer")
            .field("session_id", &self.session_id)
            .field("peer_daemon", &self.peer_daemon)
            .field("allow_input", &self.handle.allow_input())
            .finish_non_exhaustive()
    }
}

impl ActivePinnedViewer {
    /// Negotiates a Seat v2 dual-channel mutually-pinned screen session via `swd` and spawns the
    /// zero-copy GPU viewer.
    #[expect(
        clippy::too_many_arguments,
        reason = "negotiation needs core, swd socket path, UI handles, peer info, attempt, and grant publisher"
    )]
    pub(crate) fn start(
        core: &Core,
        socket_path: &str,
        app: &AppHandle<AppState>,
        surface: Option<NativeSurface>,
        peer_daemon: String,
        peer_label: String,
        attempt: Arc<Attempt>,
        publish: impl FnOnce(&str),
    ) -> Result<Self, String> {
        let source_mode = attempt.source.clone();
        let allow_input = attempt.request_input;
        surface.ok_or_else(|| "GPU video surface is unavailable in headless mode".to_owned())?;
        // Never reuse a decoder's target. A push already inside a wedged bridge can
        // finish after shutdown, but it can only paint that generation's surface.
        let surface = generation_surface();
        let wake = app.clone();
        // Remote video frames arrive asynchronously relative to the local display link
        // (e.g. 60 Hz stream on a 100/120 Hz Mac display). Waking urgently lets Rune encode
        // and submit the zero-copy IOSurface immediately instead of stalling for the next
        // display-link tick or `near_vsync` deferral while keeping CAMetalLayer FIFO intact.
        surface.set_waker(Arc::new(move || wake.wake_urgent()));

        // Linux NV12 DMA-BUF frames present zero-copy directly via Rune's `push_dmabuf`, macOS
        // presents zero-copy `IOSurface` frames, and `RuneVideoBridge` initializes
        // `HeadlessVideoRenderer` lazily only if fallback is needed.
        let bridge = RuneVideoBridge::without_wgpu();

        // Bind both `VO` (InteractiveVoice/Input) and `VI` (InteractiveVideo/Media) client-only
        // endpoints on `plugged-in-session`'s `'static` sync QUIC reactor so endpoint drivers
        // outlive every `PinnedViewerHandle::drop` drain.
        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            ScreenDialDirection::ViewerDialsHost,
        )
        .map_err(|e| format!("failed to bind dual-channel viewer QUIC endpoints: {e}"))?;

        if attempt.cancelled() {
            return Err("Screen start cancelled".into());
        }
        attempt.request_started();
        let raw = core
            .devices_screen_start_v2(
                peer_daemon.clone(),
                source_mode,
                allow_input,
                Some(advert.control_node_id.to_hex()),
                Some(advert.media_node_id.to_hex()),
                Some("spki_der_sha256_v2".into()),
                Some("viewer_dials_host".into()),
            )
            .map_err(|e| e.to_string())?;

        let parsed = match parse_screen_start_response(&raw, &peer_daemon, &peer_label, allow_input)
        {
            Ok(p) => p,
            Err((cleanup_peer, cleanup_sid, msg)) => {
                if cleanup_sid.is_some() {
                    let res = core.devices_screen_stop(cleanup_peer, cleanup_sid);
                    attempt.record_rollback(attempt::StopConfirmation::from_core_result(&res));
                }
                return Err(msg);
            }
        };

        attempt.granted(&parsed.session_id, &parsed.source_mode, parsed.allow_input);
        let check_grant = || {
            attempt.check_grant(&parsed.peer_daemon, &parsed.session_id, |peer, sid| {
                let res = core.devices_screen_stop(Some(peer.to_owned()), Some(sid.to_owned()));
                attempt::StopConfirmation::from_core_result(&res)
            })
        };
        check_grant()?;
        let network = plugged_in_platform::NetworkCoordinator::system();
        let mut cfg = match PinnedViewerConfig::from_grant_with_network(
            &parsed.viewer_grant,
            transport,
            Some(Arc::clone(&network)),
        ) {
            Ok(cfg) => cfg.with_power(plugged_in_platform::PowerCoordinator::system()),
            Err(msg) => {
                let res =
                    core.devices_screen_stop(Some(parsed.peer_daemon), Some(parsed.session_id));
                attempt.record_rollback(attempt::StopConfirmation::from_core_result(&res));
                return Err(msg);
            }
        };
        let replacement_provider = recovery::SwdReplacementProvider::attach_to_config(
            &mut cfg,
            parsed.session_id.clone(),
            parsed.peer_daemon.clone(),
            parsed.viewer_grant.pin_scheme,
            network,
            Arc::clone(&attempt),
            socket_path.to_owned(),
            core.context(),
        );

        let input_sink = ScreenInputSink::new();
        let sink_ui = input_sink.clone();
        let drop_sink = super::file_drop_dispatch::ScreenFileDropSink::new();
        let drop_sink_ui = drop_sink.clone();
        let target = surface.clone();
        let sid_ui = parsed.session_id.clone();
        let peer_ui = parsed.peer_daemon.clone();
        let label_ui = parsed.peer_label.clone();
        let mode_ui = parsed.source_mode.clone();
        let allow_ui = parsed.allow_input;
        let owner = Arc::clone(&attempt);
        let intentional_shutdown = Arc::new(AtomicBool::new(false));

        let surface_for_observer = surface.clone();
        // The viewer's legs run through the process-wide stress controller, so the recorder
        // shares it: a preset started here masks and drops on this side too.
        let recorder = Arc::new(SessionFlightRecorder::new(
            "viewer",
            Arc::clone(StressController::global()),
        ));
        let media_log = Arc::new(super::session_log::ViewerMediaLogger::default_for_session());
        media_log.log_lifecycle(attempt.id, "session_start", &parsed.source_mode);
        let peer_ips = if parsed.viewer_grant.direction == ScreenDialDirection::ViewerDialsHost {
            parsed
                .viewer_grant
                .control_candidates
                .iter()
                .map(|c| c.addr.ip())
                .collect()
        } else {
            Vec::new()
        };
        let audio_coex = Arc::new(ScreenShareAudioCoordinator::start(
            "somewhere-screen-share",
            Some(parsed.peer_label.clone()),
            Some(parsed.peer_daemon.clone()),
            peer_ips,
        ));
        let viewer_slot: Arc<ArcSwapOption<PinnedViewerHandle>> = Arc::new(ArcSwapOption::empty());
        let host = Arc::new(SomewhereScreenHost {
            recorder: Arc::clone(&recorder),
            media_log: Arc::clone(&media_log),
            audio_coex: Arc::clone(&audio_coex),
            viewer: Arc::clone(&viewer_slot),
            surface,
            bridge: Mutex::new(bridge),
            app: app.clone(),
            intentional_shutdown: Arc::clone(&intentional_shutdown),
            pending_cursor: Arc::new(Mutex::new(None)),
            cursor_update_scheduled: Arc::new(AtomicBool::new(false)),
            attempt: Arc::clone(&attempt),
            latest_rtt_bits: AtomicU64::new(f64::NAN.to_bits()),
            last_present_us: AtomicU64::new(0),
            desired_decode_error: Arc::new(Mutex::new(None)),
        });

        let presenter = Arc::downgrade(&host);
        // Preserve submitted_at for the generation's presentation ledger.
        surface_for_observer.set_completion_observer(Arc::new(move |timing| {
            if let Some(completed) = timing.completed_at
                && let Ok(id) = u32::try_from(timing.frame_id)
                && let Some(host) = presenter.upgrade()
            {
                host.confirm_presented(id, timing.submitted_at, completed);
            }
        }));
        check_grant()?;
        // From publication onwards an exact stop belongs to Urgent, never
        // to the synchronous grant rollback path above.
        publish(&parsed.session_id);
        app.update(move |s, _tx| {
            if !s.devices.screen_viewer.owns(&owner) {
                return;
            }
            s.devices.screen_viewer.surface = Some(target);
            s.devices.screen_viewer.mark_negotiated(
                sid_ui,
                peer_ui,
                label_ui,
                mode_ui,
                allow_ui,
                sink_ui,
                drop_sink_ui,
            );
        });

        attempt.receiver().health = Some(receiver::ReceiverHealth::default());
        #[cfg(feature = "screen-benchmark")]
        let cfg = {
            let hub = recorder.hub();
            attempt.benchmark.hub.get_or_init(|| Arc::clone(&hub));
            cfg.with_telemetry(hub)
        };
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            not(feature = "screen-benchmark")
        ))]
        let handle = sound::spawn(cfg, host, &parsed.source_mode);
        #[cfg(any(
            not(any(target_os = "macos", target_os = "linux")),
            feature = "screen-benchmark"
        ))]
        let handle = spawn_pinned_viewer(cfg, host);
        let handle = Arc::new(handle);
        if let Some(caps) = parsed.pifs_capabilities {
            handle.set_pifs_capabilities(caps);
        }
        let incoming_pifs = if parsed.allow_input
            && handle
                .pifs_capabilities()
                .is_none_or(|c| c.eager || c.lazy_mount)
        {
            let manager = Arc::new(PifsReceiverManager::new_viewer_receiver(
                HostPifsManagerConfig {
                    allowed_capabilities: handle.pifs_capabilities(),
                    ..HostPifsManagerConfig::default()
                },
            ));
            let event_app = app.clone();
            let event_attempt_id = attempt.id;
            manager.set_event_callback(Arc::new(move |incoming_event| {
                let event = super::file_drop::ScreenFileDropEvent {
                    attempt_id: event_attempt_id,
                    kind: super::file_drop::ScreenFileDropEventKind::IncomingHostDrop(
                        super::file_drop_dispatch::map_incoming_pifs_event(incoming_event),
                    ),
                };
                event_app.update_if(move |s, _tx| {
                    super::file_drop::apply_screen_file_drop_event(s, event)
                });
            }));
            handle.set_incoming_pifs_manager(&manager, false);
            Some(manager)
        } else {
            None
        };
        viewer_slot.store(Some(handle.clone()));
        input_sink.attach_live(handle.clone());
        drop_sink.attach_live(&handle, app.clone());

        Ok(Self {
            handle,
            recorder,
            media_log,
            audio_coex,
            viewer_slot,
            input_sink,
            drop_sink,
            incoming_pifs: Mutex::new(incoming_pifs),
            session_id: parsed.session_id,
            peer_daemon: parsed.peer_daemon,
            intentional_shutdown,
            attempt,
            replacement_provider,
        })
    }

    #[must_use]
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub(crate) fn peer_daemon(&self) -> &str {
        &self.peer_daemon
    }

    /// Requests an immediate IDR recovery keyframe from the remote host.
    pub(crate) fn force_keyframe(&self) {
        self.handle.force_keyframe();
    }

    /// Dispatches a gate-verified OS file drop over `PIFS` and reports async lifecycle events
    /// back to `app`, strictly fenced by `attempt_id`.
    #[allow(dead_code)]
    pub(crate) fn send_file_drop(
        &self,
        attempt_id: u64,
        paths: Vec<PathBuf>,
        x_norm: u16,
        y_norm: u16,
        app: AppHandle<AppState>,
    ) {
        super::file_drop_dispatch::dispatch_file_drop_to_handle(
            &self.handle,
            attempt_id,
            paths,
            x_norm,
            y_norm,
            app,
        );
    }

    /// Applies `directive` to the local stress controller and sends it to the host as an `STRS`
    /// datagram (the host applies it only with `diagnostics_stress`). `false` before `VO` is up.
    pub(crate) fn send_stress(&self, directive: StressDirective) -> bool {
        let now_us = crate::link_hud::wall_clock_ms().saturating_mul(1_000);
        // The local apply is pre-authorized, so it cannot be refused.
        if self
            .recorder
            .stress()
            .apply_directive(directive, true, now_us)
            .is_err()
        {
            return false;
        }
        self.handle.send_stress_directive(&directive)
    }

    /// The `schema_version: 1` flight-recorder bundle for this session.
    #[must_use]
    pub(crate) fn export_flight_bundle_json(&self) -> String {
        let raw = self.recorder.export_bundle_json(
            Some(&self.session_id),
            self.handle.network_path(),
            self.handle.carrier_tier(),
            0,
        );
        let Ok(mut bundle) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return raw;
        };
        bundle["screen_attempt"] = self.attempt.snapshot();
        bundle.to_string()
    }

    /// Gracefully sends `ReleaseAll` (when interactive) + `Shutdown` to the viewer thread.
    pub(crate) fn shutdown(&self) {
        self.audio_coex.stop();
        self.media_log
            .log_lifecycle(self.attempt.id, "session_end", "shutdown");
        self.replacement_provider.cancel();
        retire_generation(&self.attempt, &self.intentional_shutdown);
        release_before_detach(
            self.handle.allow_input(),
            || {
                self.handle.release_all_now();
            },
            || self.input_sink.detach_live(),
        );
        self.drop_sink.detach_live();
        self.teardown_incoming_pifs();
        self.clear_viewer_slot();
        self.handle.shutdown();
    }

    pub(crate) fn handle_idle(&self) -> bool {
        Arc::strong_count(&self.handle) == 1
    }

    fn teardown_incoming_pifs(&self) {
        let manager = self
            .incoming_pifs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.handle.clear_incoming_pifs_manager();
        let Some(manager) = manager else {
            return;
        };
        manager.clear_event_callback();
        #[expect(
            clippy::disallowed_methods,
            reason = "debt(spawn): off-UI teardown for incoming PIFS receiver mounts without blocking shutdown or retaining cycles"
        )]
        let spawned = std::thread::Builder::new()
            .name("somewhere-pifs-teardown".into())
            .spawn(move || {
                manager.teardown();
            });
        if let Err(err) = spawned {
            eprintln!("[somewhere-desktop] failed to spawn PIFS receiver teardown: {err}");
        }
    }

    fn clear_viewer_slot(&self) {
        self.viewer_slot.store(None);
    }
}

impl Drop for ActivePinnedViewer {
    fn drop(&mut self) {
        self.audio_coex.stop();
        self.media_log
            .log_lifecycle(self.attempt.id, "session_end", "drop");
        self.replacement_provider.cancel();
        self.intentional_shutdown.store(true, Ordering::Release);
        self.input_sink.detach_live();
        self.drop_sink.detach_live();
        self.teardown_incoming_pifs();
        self.clear_viewer_slot();
    }
}

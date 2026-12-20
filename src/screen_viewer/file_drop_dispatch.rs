//! Async `PIFS` file-drop dispatch bridging `devices-screen-canvas` drops to
//! [`plugged_in_session::PinnedViewerHandle::send_file_drop`] without holding a strong
//! handle reference in UI state or blocking the Rune thread.

use std::fmt;
use std::path::PathBuf;
#[cfg(feature = "plugged-in-live")]
use std::sync::{Arc, Mutex, Weak};

#[cfg(feature = "plugged-in-live")]
use plugged_in_protocol::{DropOrigin, DropTargetHint};
#[cfg(feature = "plugged-in-live")]
use plugged_in_session::{
    LazyOfferClosure, PIFS_DEFAULT_MAX_QUOTA_BYTES, PinnedViewerHandle, ViewerFileDropOutcome,
};
#[cfg(feature = "plugged-in-live")]
use rune::AppHandle;

use super::file_drop::REASON_VIEWER_UNAVAILABLE;
#[cfg(feature = "plugged-in-live")]
use super::file_drop::{
    ScreenFileDropEvent, ScreenFileDropEventKind, apply_screen_file_drop_event,
};
#[cfg(feature = "plugged-in-live")]
use crate::state::AppState;

/// Dispatched drop payload recorded in unit/UI tests when no live transport is needed.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordedFileDropDispatch {
    pub(crate) attempt_id: u64,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) x_norm: u16,
    pub(crate) y_norm: u16,
}

#[cfg(feature = "plugged-in-live")]
struct LiveDropTarget {
    handle: Weak<PinnedViewerHandle>,
    app: AppHandle<AppState>,
}

/// UI-facing weak dispatch sink stored on [`super::file_drop::ScreenFileDropState`].
///
/// Holds only a `Weak<PinnedViewerHandle>` so UI state never extends viewer lifetime past
/// teardown.
#[derive(Clone, Default)]
pub(crate) struct ScreenFileDropSink {
    #[cfg(feature = "plugged-in-live")]
    inner: Arc<Mutex<Option<LiveDropTarget>>>,
    #[cfg(test)]
    recorded: std::sync::Arc<std::sync::Mutex<Vec<RecordedFileDropDispatch>>>,
}

impl fmt::Debug for ScreenFileDropSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut ds = f.debug_struct("ScreenFileDropSink");
        #[cfg(feature = "plugged-in-live")]
        {
            let attached = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|t| t.handle.strong_count() > 0);
            ds.field("has_live", &attached);
        }
        #[cfg(not(feature = "plugged-in-live"))]
        ds.field("has_live", &false);
        ds.finish_non_exhaustive()
    }
}

impl ScreenFileDropSink {
    /// Creates an unattached drop sink.
    #[cfg(feature = "plugged-in-live")]
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Attaches a live viewer via `Weak<PinnedViewerHandle>` so UI drops dispatch immediately
    /// without keeping the viewer alive past teardown.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn attach_live(&self, handle: &Arc<PinnedViewerHandle>, app: AppHandle<AppState>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(LiveDropTarget {
            handle: Arc::downgrade(handle),
            app,
        });
    }

    /// Clears the attached live viewer target and UI handle.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn detach_live(&self) {
        *self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    #[cfg(not(feature = "plugged-in-live"))]
    pub(crate) fn detach_live(&self) {}

    /// Immediately dispatches an accepted drop to the attached live viewer.
    ///
    /// Returns `Err(REASON_VIEWER_UNAVAILABLE)` if no live viewer is attached (e.g. non-live
    /// build, headless preview, or viewer torn down mid-drop).
    pub(crate) fn dispatch(
        &self,
        attempt_id: u64,
        paths: Vec<PathBuf>,
        x_norm: u16,
        y_norm: u16,
    ) -> Result<(), &'static str> {
        #[cfg(test)]
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(RecordedFileDropDispatch {
                attempt_id,
                paths: paths.clone(),
                x_norm,
                y_norm,
            });
        #[cfg(feature = "plugged-in-live")]
        {
            let target = {
                let guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard
                    .as_ref()
                    .and_then(|live| live.handle.upgrade().map(|h| (h, live.app.clone())))
            };
            let Some((handle, app)) = target else {
                return Err(REASON_VIEWER_UNAVAILABLE);
            };
            dispatch_file_drop_to_handle(&handle, attempt_id, paths, x_norm, y_norm, app);
            drop(handle);
            Ok(())
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = (attempt_id, paths, x_norm, y_norm);
            Err(REASON_VIEWER_UNAVAILABLE)
        }
    }

    /// Returns recorded dispatches in unit/UI tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn recorded(&self) -> Vec<RecordedFileDropDispatch> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Sends a gate-verified drop over `PIFS` via `handle` and spawns an off-UI waiter that
/// delivers completion, lazy-mount lifecycle, rejection, unsupported, and failure events back
/// to `app`, fenced by `attempt_id`.
#[cfg(feature = "plugged-in-live")]
pub(crate) fn dispatch_file_drop_to_handle(
    handle: &Arc<PinnedViewerHandle>,
    attempt_id: u64,
    paths: Vec<PathBuf>,
    x_norm: u16,
    y_norm: u16,
    app: AppHandle<AppState>,
) {
    dispatch_file_drop_with_emitter(handle, attempt_id, paths, x_norm, y_norm, move |event| {
        app.update(move |s, _tx| {
            let _applied = apply_screen_file_drop_event(s, event);
        });
    });
}

/// Same as [`dispatch_file_drop_to_handle`] with a caller-supplied event emitter.
///
/// The strong `Arc<PinnedViewerHandle>` is never moved into the spawned waiter thread.
#[cfg(feature = "plugged-in-live")]
pub(crate) fn dispatch_file_drop_with_emitter(
    handle: &Arc<PinnedViewerHandle>,
    attempt_id: u64,
    paths: Vec<PathBuf>,
    x_norm: u16,
    y_norm: u16,
    emit: impl Fn(ScreenFileDropEvent) + Send + 'static,
) {
    let lazy_supported = handle.pifs_capabilities().is_none_or(|c| c.lazy_mount);
    let rx = handle.send_file_drop(
        paths,
        DropOrigin::CanvasDrop,
        Some(DropTargetHint { x_norm, y_norm }),
        PIFS_DEFAULT_MAX_QUOTA_BYTES,
        lazy_supported,
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "debt(spawn): off-UI waiter for PIFS file-drop completion and lazy-mount closure; holds no viewer Arc"
    )]
    let spawned = std::thread::Builder::new()
        .name("somewhere-pifs-drop".into())
        .spawn(move || {
            wait_for_drop_outcome(rx, attempt_id, emit);
        });
    if let Err(err) = spawned {
        eprintln!("[somewhere-desktop] failed to spawn PIFS drop waiter: {err}");
    }
}

#[cfg(feature = "plugged-in-live")]
fn format_lazy_closure(closure: LazyOfferClosure) -> String {
    match closure {
        LazyOfferClosure::HostClosed => "host closed".into(),
        LazyOfferClosure::Revoked => "revoked".into(),
        LazyOfferClosure::Cancelled(reason) => {
            if reason.trim().is_empty() {
                "cancelled".into()
            } else {
                format!("cancelled: {reason}")
            }
        }
        LazyOfferClosure::Failed(err) => format!("failed: {err}"),
    }
}

#[cfg(feature = "plugged-in-live")]
fn wait_for_drop_outcome(
    rx: tokio::sync::oneshot::Receiver<ViewerFileDropOutcome>,
    attempt_id: u64,
    emit: impl Fn(ScreenFileDropEvent),
) {
    let outcome = match rx.blocking_recv() {
        Ok(outcome) => outcome,
        Err(_) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Failed(
                    "file drop cancelled before host replied".into(),
                ),
            });
            return;
        }
    };
    match outcome {
        ViewerFileDropOutcome::EagerCompleted {
            transfer_id,
            total_entries,
            total_bytes,
        } => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::EagerCompleted {
                    transfer_id,
                    total_entries,
                    total_bytes,
                },
            });
        }
        ViewerFileDropOutcome::LazyMountActive {
            transfer_id,
            total_entries,
            total_bytes,
            mount_confirmed,
            mount_label,
            handle,
        } => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id,
                    total_entries,
                    total_bytes,
                    mount_confirmed,
                    mount_label,
                },
            });
            let reason = match tokio::runtime::Builder::new_current_thread().build() {
                Ok(rt) => format_lazy_closure(rt.block_on(handle.wait_closed())),
                Err(err) => format!("failed to monitor closure: {err}"),
            };
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::LazyMountClosed {
                    transfer_id,
                    reason,
                },
            });
        }
        ViewerFileDropOutcome::Rejected(reason) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Rejected {
                    reason: reason.to_string(),
                },
            });
        }
        ViewerFileDropOutcome::Unsupported(msg) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Unsupported(msg),
            });
        }
        ViewerFileDropOutcome::Failed(err) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Failed(err.to_string()),
            });
        }
    }
}

#[cfg(all(test, feature = "plugged-in-live", target_os = "linux"))]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use plugged_in_platform::{BufferProfile, TrafficClass};
    use plugged_in_protocol::{
        CandidateAddr, CandidateKind, PifsCapabilities, PinScheme, ScreenDialDirection,
        ScreenPermission, TransferMode, ViewerSessionGrant,
    };
    use plugged_in_session::{
        BindLegRole, HostPifsManager, HostPifsManagerConfig, PinnedHostStats, PinnedViewerConfig,
        PinnedViewerTransport, RelayClampGovernor, ScreenShareHost, SingleUseBindSlot,
        accept_pinned_leg, generate_session_binding_token, run_host_pifs_acceptor,
        spawn_pinned_viewer,
    };
    use plugged_in_transport::{PathKind, QuicPeer};

    use super::*;
    use crate::screen_viewer::file_drop::ScreenFileDropState;

    struct ConnectedSink(AtomicBool);

    impl ScreenShareHost for ConnectedSink {
        fn on_video_frame(
            &self,
            _frame: &plugged_in_media::VideoFrame,
            _is_warmup: bool,
        ) -> plugged_in_session::FramePresentation {
            plugged_in_session::FramePresentation::default()
        }

        fn on_peer_connected(&self, _peer_addr: SocketAddr) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "loopback PIFS integration test creates temp file, joins host tasks, and polls handshake"
    )]
    fn loopback_pifs_drop_lands_exact_bytes_and_fences_stale_attempt_events() {
        let src_dir = tempfile::tempdir_in("/tmp").expect("src tempdir");
        let stage_dir = tempfile::tempdir_in("/tmp").expect("stage tempdir");
        let mount_dir = tempfile::tempdir_in("/tmp").expect("mount tempdir");
        let payload = b"somewhere-desktop B1 PIFS loopback payload 0123456789".to_vec();
        let src_file = src_dir.path().join("report.txt");
        std::fs::write(&src_file, &payload).expect("write source file");

        let (transport, advert) = PinnedViewerTransport::bind_for_direction(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            ScreenDialDirection::ViewerDialsHost,
        )
        .expect("bind viewer transport");

        let host_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("test-host-pifs-b1")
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
            .expect("bind host ctrl");
            let media = QuicPeer::bind_mutual_pinned(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                PathKind::DirectLan,
                TrafficClass::InteractiveVideo,
                BufferProfile::Media,
                advert.media_node_id,
            )
            .expect("bind host media");
            (ctrl, media)
        };
        let host_ctrl_addr = host_ctrl.local_addr().expect("ctrl addr");
        let host_media_addr = host_media.local_addr().expect("media addr");
        let host_ctrl_id = host_ctrl.node_id();
        let host_media_id = host_media.node_id();
        let token = generate_session_binding_token().expect("token");
        let slot = Arc::new(SingleUseBindSlot::new("screen-pifs-b1", &token).expect("bind slot"));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let (pifs_stop_tx, pifs_stop_rx) = tokio::sync::watch::channel(false);

        let stage_root = stage_dir.path().to_path_buf();
        let mount_root = mount_dir.path().to_path_buf();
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
                let stats = Arc::new(PinnedHostStats::new());
                let clamp = Arc::new(RelayClampGovernor::new(
                    plugged_in_protocol::RelayFallbackPolicy::CappedRecovery,
                ));
                let mgr = Arc::new(HostPifsManager::new(
                    HostPifsManagerConfig {
                        staging_root: stage_root,
                        mount_root,
                        max_quota_bytes: 16 * 1024 * 1024,
                        mode_pref: TransferMode::EagerStream,
                        publish_to_clipboard: false,
                        rpc_timeout: Duration::from_secs(5),
                    },
                    Arc::clone(&stats),
                ));
                let acceptor = tokio::spawn(run_host_pifs_acceptor(
                    ctrl_sess.clone(),
                    true,
                    clamp,
                    mgr.host_pifs_config(true, false),
                    stats,
                    pifs_stop_rx,
                ));
                drop(stop_rx.await);
                let _sent = pifs_stop_tx.send(true);
                drop(acceptor.await);
                mgr.teardown();
                ctrl_sess.close();
                media_sess.close();
            }
            host_ctrl.close();
            host_media.close();
        });

        let grant = ViewerSessionGrant {
            session_id: "screen-pifs-b1".into(),
            host_label: "loopback-host".into(),
            host_node_id: host_ctrl_id.to_hex(),
            host_media_node_id: Some(host_media_id.to_hex()),
            pin_scheme: PinScheme::SpkiDerSha256V2,
            direction: ScreenDialDirection::ViewerDialsHost,
            permissions: ScreenPermission::Interactive,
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
        let cfg = PinnedViewerConfig::from_grant(&grant, transport).expect("config");
        let sink = Arc::new(ConnectedSink(AtomicBool::new(false)));
        let handle = Arc::new(spawn_pinned_viewer(
            cfg,
            Arc::clone(&sink) as Arc<dyn ScreenShareHost>,
        ));
        // Exercise eager-only capability propagation on the real handle.
        handle.set_pifs_capabilities(PifsCapabilities {
            eager: true,
            lazy_mount: false,
        });

        let mut connected = false;
        for _ in 0..120 {
            if sink.0.load(Ordering::Acquire) {
                connected = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(connected, "viewer must connect to loopback host");

        // Verify UI weak sink never retains a strong reference past the owner Arc.
        let app = rune::App::new(rune::AppSpec::new(
            "test-pifs-b1",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let weak_sink = ScreenFileDropSink::new();
        assert_eq!(Arc::strong_count(&handle), 1);
        weak_sink.attach_live(&handle, app.handle());
        assert_eq!(
            Arc::strong_count(&handle),
            1,
            "ScreenFileDropSink must hold only Weak<PinnedViewerHandle>"
        );

        let (ev_tx, ev_rx) = mpsc::channel();
        dispatch_file_drop_with_emitter(&handle, 77, vec![src_file], 32768, 32768, move |event| {
            ev_tx.send(event).expect("deliver event");
        });
        // Dispatch must NOT leave a strong Arc retained by the waiter thread.
        assert_eq!(
            Arc::strong_count(&handle),
            1,
            "PIFS waiter thread must not retain strong Arc<PinnedViewerHandle>"
        );

        let event = ev_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("receive EagerCompleted event");
        assert_eq!(event.attempt_id, 77);
        assert!(
            matches!(
                event.kind,
                ScreenFileDropEventKind::EagerCompleted {
                    total_entries: 1,
                    total_bytes,
                    ..
                } if total_bytes == payload.len() as u64
            ),
            "expected EagerCompleted, got {event:?}"
        );

        // Exact bytes must have landed inside the host staging root.
        let mut landed = Vec::new();
        for entry in walk_files(stage_dir.path()) {
            if entry.file_name().and_then(|n| n.to_str()) == Some("report.txt") {
                landed.push(std::fs::read(entry).expect("read staged file"));
            }
        }
        assert_eq!(landed, vec![payload.clone()]);

        // Stale attempt IDs must be ignored; matching attempt ID updates AppState.
        let mut app_state = AppState::scene_devices_screen();
        let live_attempt = app_state.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "loopback-host".into(),
            "display".into(),
            true,
        );
        let current_id = live_attempt.id;
        assert!(!apply_screen_file_drop_event(&mut app_state, event.clone()));
        assert_eq!(app_state.devices.screen_viewer.file_drop.last_status, None);

        let matching = ScreenFileDropEvent {
            attempt_id: current_id,
            kind: event.kind,
        };
        assert!(apply_screen_file_drop_event(&mut app_state, matching));
        assert!(
            app_state
                .devices
                .screen_viewer
                .file_drop
                .last_status
                .as_deref()
                .is_some_and(|s| s.starts_with("Sent 1 file ("))
        );

        // Also confirm lazy mount events cover unconfirmed (N-1 host), confirmed default label,
        // confirmed custom label, and closure decrements active count without saying "Sent".
        let mut drop_state = ScreenFileDropState::default();
        let unconfirmed = drop_state.apply_event(
            Some(current_id),
            ScreenFileDropEvent {
                attempt_id: current_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 9,
                    total_entries: 1,
                    total_bytes: payload.len() as u64,
                    mount_confirmed: false,
                    mount_label: None,
                },
            },
        );
        assert!(unconfirmed.is_some_and(|s| s.contains("Sharing 1 file on demand")));
        assert_eq!(drop_state.active_lazy_mounts, 1);

        let confirmed_default = drop_state.apply_event(
            Some(current_id),
            ScreenFileDropEvent {
                attempt_id: current_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 10,
                    total_entries: 1,
                    total_bytes: payload.len() as u64,
                    mount_confirmed: true,
                    mount_label: Some("Plugged-In Share".into()),
                },
            },
        );
        assert!(confirmed_default.is_some_and(|s| {
            s.starts_with("Mounted 1 file (") && !s.contains("Plugged-In Share")
        }));
        assert_eq!(drop_state.active_lazy_mounts, 2);

        let confirmed_custom = drop_state.apply_event(
            Some(current_id),
            ScreenFileDropEvent {
                attempt_id: current_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 11,
                    total_entries: 2,
                    total_bytes: payload.len() as u64,
                    mount_confirmed: true,
                    mount_label: Some("Project Files".into()),
                },
            },
        );
        assert!(confirmed_custom.is_some_and(|s| {
            s.starts_with("Mounted 2 files (") && s.ends_with(" (Project Files)")
        }));
        assert_eq!(drop_state.active_lazy_mounts, 3);

        let closed = drop_state.apply_event(
            Some(current_id),
            ScreenFileDropEvent {
                attempt_id: current_id,
                kind: ScreenFileDropEventKind::LazyMountClosed {
                    transfer_id: 9,
                    reason: "host closed".into(),
                },
            },
        );
        assert!(
            closed.is_some_and(|s| {
                s.contains("On-demand share closed")
                    && !s.contains("Sent")
                    && !s.contains("Transferred")
            }),
            "closure must never claim transfer success"
        );
        assert_eq!(drop_state.active_lazy_mounts, 2);

        weak_sink.detach_live();
        drop(handle);
        drop(stop_tx);
        drop(host_rt.block_on(host_task));
        drop(host_rt);
    }

    fn walk_files(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk_files(&path));
            } else {
                out.push(path);
            }
        }
        out
    }
}

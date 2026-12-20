//! Async `PIFS` file-drop dispatch bridging `devices-screen-canvas` drops to
//! [`plugged_in_session::PinnedViewerHandle::send_file_drop_with_progress`] without holding a
//! strong handle reference in UI state or blocking the Rune thread.

use std::fmt;
use std::path::PathBuf;
#[cfg(feature = "plugged-in-live")]
use std::sync::Weak;
#[cfg(any(test, feature = "plugged-in-live"))]
use std::sync::{Arc, Mutex};

#[cfg(feature = "plugged-in-live")]
use plugged_in_protocol::{DropOrigin, DropTargetHint};
#[cfg(feature = "plugged-in-live")]
use plugged_in_session::{
    IncomingPifsEvent, LazyOfferClosure, PIFS_DEFAULT_MAX_QUOTA_BYTES, PifsTransferProgress,
    PinnedViewerHandle, ViewerFileDropOutcome,
};
#[cfg(feature = "plugged-in-live")]
use rune::AppHandle;

use super::file_drop::REASON_VIEWER_UNAVAILABLE;
#[cfg(feature = "plugged-in-live")]
use super::file_drop::{
    IncomingScreenDropSummary, ScreenFileDropEvent, ScreenFileDropEventKind,
    apply_screen_file_drop_event,
};
#[cfg(feature = "plugged-in-live")]
use crate::state::AppState;

/// Test-only hook for asserting UI cancel/unmount actions without a live transport.
#[cfg(test)]
pub(crate) type TransferActionHook = Arc<dyn Fn(u64) -> bool + Send + Sync>;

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
    recorded: Arc<Mutex<Vec<RecordedFileDropDispatch>>>,
    #[cfg(test)]
    recorded_cancels: Arc<Mutex<Vec<u64>>>,
    #[cfg(test)]
    recorded_unmounts: Arc<Mutex<Vec<u64>>>,
    #[cfg(test)]
    cancel_hook: Arc<Mutex<Option<TransferActionHook>>>,
    #[cfg(test)]
    unmount_hook: Arc<Mutex<Option<TransferActionHook>>>,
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

    /// Requests cancellation of an in-flight outgoing `PIFS` transfer via the weak viewer handle.
    pub(crate) fn cancel_transfer(&self, transfer_id: u64) -> bool {
        #[cfg(test)]
        {
            self.recorded_cancels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(transfer_id);
            let hook = self
                .cancel_hook
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                return hook(transfer_id);
            }
        }
        #[cfg(feature = "plugged-in-live")]
        {
            let handle = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|live| live.handle.upgrade());
            if let Some(handle) = handle {
                return handle.cancel_file_drop(transfer_id);
            }
        }
        #[cfg(not(feature = "plugged-in-live"))]
        let _ = transfer_id;
        false
    }

    /// Requests unmount/revocation of an active outgoing Rung 2 lazy mount via the weak viewer handle.
    pub(crate) fn unmount_lazy_mount(&self, transfer_id: u64) -> bool {
        #[cfg(test)]
        {
            self.recorded_unmounts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(transfer_id);
            let hook = self
                .unmount_hook
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                return hook(transfer_id);
            }
        }
        #[cfg(feature = "plugged-in-live")]
        {
            let handle = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|live| live.handle.upgrade());
            if let Some(handle) = handle {
                return handle.unmount_lazy_drop(transfer_id);
            }
        }
        #[cfg(not(feature = "plugged-in-live"))]
        let _ = transfer_id;
        false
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

    #[cfg(test)]
    pub(crate) fn set_cancel_hook(&self, hook: TransferActionHook) {
        *self
            .cancel_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_unmount_hook(&self, hook: TransferActionHook) {
        *self
            .unmount_hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn recorded_cancels(&self) -> Vec<u64> {
        self.recorded_cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn recorded_unmounts(&self) -> Vec<u64> {
        self.recorded_unmounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Converts a receiver-side [`IncomingPifsEvent`] into an UI-facing summary enum.
#[cfg(feature = "plugged-in-live")]
#[must_use]
pub(crate) fn map_incoming_pifs_event(event: IncomingPifsEvent) -> IncomingScreenDropSummary {
    match event {
        IncomingPifsEvent::EagerReceived {
            transfer_id,
            files,
            total_bytes,
        } => IncomingScreenDropSummary::EagerReceived {
            transfer_id,
            total_entries: files.len(),
            total_bytes,
        },
        IncomingPifsEvent::LazyMounted {
            transfer_id,
            mount_label,
            ..
        } => IncomingScreenDropSummary::LazyMounted {
            transfer_id,
            mount_label,
        },
        IncomingPifsEvent::LazyUnmounted { transfer_id } => {
            IncomingScreenDropSummary::LazyUnmounted { transfer_id }
        }
        IncomingPifsEvent::Failed { transfer_id, error } => {
            IncomingScreenDropSummary::Failed { transfer_id, error }
        }
    }
}

/// Sends a gate-verified drop over `PIFS` via `handle` and spawns an off-UI waiter that
/// delivers progress, completion, lazy-mount lifecycle, rejection, unsupported, and failure
/// events back to `app`, fenced by `attempt_id`.
#[cfg(feature = "plugged-in-live")]
pub(crate) fn dispatch_file_drop_to_handle(
    handle: &Arc<PinnedViewerHandle>,
    attempt_id: u64,
    paths: Vec<PathBuf>,
    x_norm: u16,
    y_norm: u16,
    app: AppHandle<AppState>,
) {
    let _transfer_id =
        dispatch_file_drop_with_emitter(handle, attempt_id, paths, x_norm, y_norm, move |event| {
            app.update_if(move |s, _tx| apply_screen_file_drop_event(s, event));
        });
}

/// Same as [`dispatch_file_drop_to_handle`] with a caller-supplied event emitter.
///
/// Synchronously returns the assigned `transfer_id`. The strong `Arc<PinnedViewerHandle>` is
/// never moved into the spawned waiter thread.
#[cfg(feature = "plugged-in-live")]
pub(crate) fn dispatch_file_drop_with_emitter(
    handle: &Arc<PinnedViewerHandle>,
    attempt_id: u64,
    paths: Vec<PathBuf>,
    x_norm: u16,
    y_norm: u16,
    emit: impl Fn(ScreenFileDropEvent) + Send + 'static,
) -> u64 {
    let lazy_supported = handle.pifs_capabilities().is_none_or(|c| c.lazy_mount);
    let (result_rx, mut progress_rx) = handle.send_file_drop_with_progress(
        paths,
        DropOrigin::CanvasDrop,
        Some(DropTargetHint { x_norm, y_norm }),
        PIFS_DEFAULT_MAX_QUOTA_BYTES,
        lazy_supported,
    );
    let initial = progress_rx.borrow_and_update().clone();
    let transfer_id = initial.transfer_id;
    #[expect(
        clippy::disallowed_methods,
        reason = "debt(spawn): off-UI waiter for PIFS file-drop progress, completion, and lazy-mount closure; holds no viewer Arc"
    )]
    let spawned = std::thread::Builder::new()
        .name("somewhere-pifs-drop".into())
        .spawn(move || {
            wait_for_drop_outcome_with_progress(initial, progress_rx, result_rx, attempt_id, emit);
        });
    if let Err(err) = spawned {
        eprintln!("[somewhere-desktop] failed to spawn PIFS drop waiter: {err}");
    }
    transfer_id
}

#[cfg(feature = "plugged-in-live")]
fn emit_progress(
    attempt_id: u64,
    progress: PifsTransferProgress,
    emit: &impl Fn(ScreenFileDropEvent),
) {
    emit(ScreenFileDropEvent {
        attempt_id,
        kind: ScreenFileDropEventKind::Progress {
            transfer_id: progress.transfer_id,
            files_completed: progress.files_completed,
            total_files: progress.total_files,
            bytes_transferred: progress.bytes_transferred,
            total_bytes: progress.total_bytes,
            bytes_per_sec: progress.bytes_per_sec,
        },
    });
}

#[cfg(feature = "plugged-in-live")]
async fn next_progress_change(
    mut rx: tokio::sync::watch::Receiver<PifsTransferProgress>,
) -> Result<tokio::sync::watch::Receiver<PifsTransferProgress>, ()> {
    rx.changed().await.map(|()| rx).map_err(|_| ())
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
fn wait_for_drop_outcome_with_progress(
    initial: PifsTransferProgress,
    progress_rx: tokio::sync::watch::Receiver<PifsTransferProgress>,
    result_rx: tokio::sync::oneshot::Receiver<ViewerFileDropOutcome>,
    attempt_id: u64,
    emit: impl Fn(ScreenFileDropEvent),
) {
    let transfer_id = initial.transfer_id;
    emit_progress(attempt_id, initial, &emit);

    let rt = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(err) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Failed {
                    transfer_id,
                    error: format!("failed to build drop waiter runtime: {err}"),
                },
            });
            return;
        }
    };

    let outcome = rt.block_on(async {
        let mut result_rx = std::pin::pin!(result_rx);
        let mut watch_fut = Some(Box::pin(next_progress_change(progress_rx)));
        enum Step {
            Outcome(Result<ViewerFileDropOutcome, tokio::sync::oneshot::error::RecvError>),
            Progress(Result<tokio::sync::watch::Receiver<PifsTransferProgress>, ()>),
        }
        loop {
            let step = std::future::poll_fn(|cx| {
                if let std::task::Poll::Ready(res) = result_rx.as_mut().poll(cx) {
                    return std::task::Poll::Ready(Step::Outcome(res));
                }
                if let Some(fut) = watch_fut.as_mut()
                    && let std::task::Poll::Ready(res) = fut.as_mut().poll(cx)
                {
                    return std::task::Poll::Ready(Step::Progress(res));
                }
                std::task::Poll::Pending
            })
            .await;
            match step {
                Step::Outcome(res) => break res,
                Step::Progress(Ok(mut rx)) => {
                    let snapshot = rx.borrow_and_update().clone();
                    emit_progress(attempt_id, snapshot, &emit);
                    watch_fut = Some(Box::pin(next_progress_change(rx)));
                }
                Step::Progress(Err(())) => {
                    watch_fut = None;
                }
            }
        }
    });

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(_) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Failed {
                    transfer_id,
                    error: "file drop cancelled before host replied".into(),
                },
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
            let reason = format_lazy_closure(rt.block_on(handle.wait_closed()));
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
                    transfer_id,
                    reason: reason.to_string(),
                },
            });
        }
        ViewerFileDropOutcome::Unsupported(message) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Unsupported {
                    transfer_id,
                    message,
                },
            });
        }
        ViewerFileDropOutcome::Failed(err) => {
            emit(ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Failed {
                    transfer_id,
                    error: err.to_string(),
                },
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
                        allowed_capabilities: None,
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
        let transfer_id = dispatch_file_drop_with_emitter(
            &handle,
            77,
            vec![src_file],
            32768,
            32768,
            move |event| {
                ev_tx.send(event).expect("deliver event");
            },
        );
        assert_ne!(transfer_id, 0);
        // Dispatch must NOT leave a strong Arc retained by the waiter thread.
        assert_eq!(
            Arc::strong_count(&handle),
            1,
            "PIFS waiter thread must not retain strong Arc<PinnedViewerHandle>"
        );

        let mut saw_progress = false;
        let event = loop {
            let ev = ev_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("receive PIFS drop event");
            assert_eq!(ev.attempt_id, 77);
            if matches!(
                ev.kind,
                ScreenFileDropEventKind::Progress {
                    transfer_id: tid,
                    ..
                } if tid == transfer_id
            ) {
                saw_progress = true;
                continue;
            }
            break ev;
        };
        assert!(saw_progress, "expected initial Progress event");
        assert!(
            matches!(
                event.kind,
                ScreenFileDropEventKind::EagerCompleted {
                    transfer_id: tid,
                    total_entries: 1,
                    total_bytes,
                } if tid == transfer_id && total_bytes == payload.len() as u64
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
        assert!(matches!(
            unconfirmed,
            crate::screen_viewer::file_drop::DropEventApplyResult::UpdatedToast(ref s)
                if s.contains("Sharing 1 file on demand")
        ));
        assert_eq!(drop_state.active_mounts.len(), 1);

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
        assert!(matches!(
            confirmed_default,
            crate::screen_viewer::file_drop::DropEventApplyResult::UpdatedToast(ref s)
                if s.starts_with("Mounted 1 file (") && !s.contains("Plugged-In Share")
        ));
        assert_eq!(drop_state.active_mounts.len(), 2);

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
        assert!(matches!(
            confirmed_custom,
            crate::screen_viewer::file_drop::DropEventApplyResult::UpdatedToast(ref s)
                if s.starts_with("Mounted 2 files (") && s.ends_with(" (Project Files)")
        ));
        assert_eq!(drop_state.active_mounts.len(), 3);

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
            matches!(
                closed,
                crate::screen_viewer::file_drop::DropEventApplyResult::UpdatedToast(ref s)
                    if s.contains("On-demand share closed")
                        && !s.contains("Sent")
                        && !s.contains("Transferred")
            ),
            "closure must never claim transfer success"
        );
        assert_eq!(drop_state.active_mounts.len(), 2);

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

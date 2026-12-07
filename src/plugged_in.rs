//! Thin Rune `AppHandle` adapter embedding `plugged-in-core` (`CoalescingHost` +
//! `ArcSwap<EngineSnapshot>`) off the UI thread with zero `unsafe`.
//!
//! Proves the `libghostty` split: `plugged-in-core` knows nothing about Rune or `wgpu`,
//! while `somewhere-desktop` folds coalesced `EngineSnapshot` updates via `AppHandle::update_if`.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use plugged_in_core::{CoalescingHost, EngineSnapshot, FocusOwner};
use rune::AppHandle;

use crate::nav::Section;
use crate::state::AppState;

/// Maximum bounded lines retained in the embedded `plugged-in-core` log tail.
pub(crate) const MAX_LOG_LINES: usize = 50;

/// Embedded `plugged-in-core` device-fabric state folded into `AppState`.
#[derive(Debug, Clone)]
pub(crate) struct DevicesState {
    pub(crate) snapshot: Arc<EngineSnapshot>,
    pub(crate) log_tail: Vec<String>,
    pub(crate) link: Option<PluggedInHandle>,
    /// True only in deterministic fixture scenes so live builds never fabricate focus transitions.
    pub(crate) scene_preview: bool,
}

impl Default for DevicesState {
    fn default() -> Self {
        Self {
            snapshot: Arc::new(EngineSnapshot::default()),
            log_tail: Vec::new(),
            link: None,
            scene_preview: false,
        }
    }
}

impl DevicesState {
    /// Returns true when the embedded KVM peer link is actively connected.
    #[must_use]
    pub(crate) fn is_connected(&self) -> bool {
        self.snapshot.running && self.snapshot.peer_connected
    }

    /// Returns true when input focus is currently routed to the remote peer.
    #[must_use]
    pub(crate) fn is_remote_focus(&self) -> bool {
        matches!(self.snapshot.focus, FocusOwner::Remote { .. })
    }

    /// Returns true when a live engine handle is attached or we are in deterministic scene mode.
    #[must_use]
    pub(crate) fn can_control_focus(&self) -> bool {
        (self.link.is_some() && self.is_connected()) || self.scene_preview
    }

    /// Request toggling or returning focus via the live handle (or update local preview state
    /// strictly in deterministic scene mode). Returns `true` if a command or scene toggle ran.
    #[must_use]
    pub(crate) fn request_focus(&mut self, target: FocusOwner) -> bool {
        if let Some(link) = &self.link {
            if !self.is_connected() {
                return false;
            }
            link.request_focus(target);
            true
        } else if self.scene_preview {
            let mut next = (*self.snapshot).clone();
            next.focus = target;
            self.snapshot = Arc::new(next);
            true
        } else {
            false
        }
    }
}

/// Pure coalesced snapshot fold used by `AppHandle::update_if`.
///
/// Returns `false` when nothing visible changed so Rune skips rebuilding the shell.
#[must_use]
pub(crate) fn fold_snapshot(
    state: &mut DevicesState,
    next_snapshot: Arc<EngineSnapshot>,
    next_logs: Vec<String>,
) -> bool {
    if *state.snapshot == *next_snapshot && state.log_tail == next_logs {
        return false;
    }
    state.snapshot = next_snapshot;
    state.log_tail = next_logs;
    true
}

/// Type alias for the boxed Rune-notifying [`CoalescingHost`].
pub(crate) type RuneCoalescingHost = CoalescingHost<Box<dyn Fn() + Send + Sync>>;

/// Build a coalescing [`plugged_in_core::EngineHost`] wired to Rune's [`AppHandle::update_if`].
///
/// Uses a [`Weak`] reference in the notification slot so dropping the returned [`Arc`] breaks
/// all references cleanly with zero memory leak.
#[must_use]
#[cfg_attr(
    not(feature = "plugged-in-live"),
    expect(
        dead_code,
        reason = "used by PluggedInHandle::spawn_live_receiver under the plugged-in-live feature"
    )
)]
pub(crate) fn make_rune_host(app: AppHandle<AppState>) -> Arc<RuneCoalescingHost> {
    let app_for_notify = app;
    let host_slot: Arc<std::sync::OnceLock<Weak<RuneCoalescingHost>>> =
        Arc::new(std::sync::OnceLock::new());
    let slot_cb = Arc::clone(&host_slot);

    let notify: Box<dyn Fn() + Send + Sync> = Box::new(move || {
        let Some(host) = slot_cb.get().and_then(Weak::upgrade) else {
            return;
        };
        let pending = host.pending_flag();
        let snap_cell = host.snapshot_cell();
        let log_ring = host.log_ring();
        app_for_notify.update_if(move |s, _tx| {
            let _was_pending = pending.swap(false, Ordering::SeqCst);
            let snap = snap_cell.load_full();
            let logs = log_ring
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned()
                .collect();
            let status_changed = s.devices.snapshot.running != snap.running
                || s.devices.snapshot.peer_connected != snap.peer_connected
                || s.devices.snapshot.focus != snap.focus
                || s.devices.snapshot.peer_addr != snap.peer_addr;
            let changed = fold_snapshot(&mut s.devices, snap, logs);
            changed && (s.section == Section::Devices || status_changed)
        });
    });

    let host = Arc::new(CoalescingHost::new(MAX_LOG_LINES, notify));
    drop(host_slot.set(Arc::downgrade(&host)));
    host
}

/// Cloneable UI-to-engine control handle (`Debug + Clone` to match `AppState`).
#[derive(Clone)]
pub(crate) struct PluggedInHandle {
    #[cfg(feature = "plugged-in-live")]
    cmd_tx: tokio::sync::mpsc::UnboundedSender<LiveCommand>,
    #[cfg(feature = "plugged-in-live")]
    _owner: Arc<LiveEngineOwner>,
    #[cfg(not(feature = "plugged-in-live"))]
    _stub: (),
}

impl fmt::Debug for PluggedInHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluggedInHandle").finish_non_exhaustive()
    }
}

#[cfg(feature = "plugged-in-live")]
#[derive(Debug, Clone, Copy)]
enum LiveCommand {
    SetFocus(FocusOwner),
    Shutdown,
}

#[cfg(feature = "plugged-in-live")]
struct LiveEngineOwner {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<LiveCommand>,
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[cfg(feature = "plugged-in-live")]
impl Drop for LiveEngineOwner {
    fn drop(&mut self) {
        // Signal graceful shutdown asynchronously; never block the UI thread on join().
        if self.cmd_tx.send(LiveCommand::Shutdown).is_err() {
            // Receiver already exited.
        }
        drop(
            self.thread
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        );
    }
}

impl PluggedInHandle {
    /// Request a focus transition on the embedded `plugged-in-core` engine.
    pub(crate) fn request_focus(&self, target: FocusOwner) {
        #[cfg(feature = "plugged-in-live")]
        {
            if self.cmd_tx.send(LiveCommand::SetFocus(target)).is_err() {
                // Live engine thread already exited.
            }
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = target;
        }
    }

    /// Spawn a live embedded `plugged-in-core` receiver session on a dedicated owned thread
    /// with a single-threaded Tokio runtime (never blocking the Rune UI thread).
    #[cfg(feature = "plugged-in-live")]
    #[must_use]
    pub(crate) fn spawn_live_receiver(
        bind_addr: std::net::SocketAddr,
        app: AppHandle<AppState>,
    ) -> Self {
        use plugged_in_core::EngineHost as _;

        let host_arc = make_rune_host(app);
        let host_err = Arc::clone(&host_arc);
        let host: Arc<dyn plugged_in_core::EngineHost> = host_arc;
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<LiveCommand>();
        let owner_tx = cmd_tx.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "home(spawn): owned by LiveEngineOwner inside PluggedInHandle; signalled on Drop"
        )]
        let spawn_res = std::thread::Builder::new()
            .name("somewhere-plugged-in-core".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        host.on_log(&format!("[plugged-in-core] runtime error: {e}"));
                        return;
                    }
                };
                rt.block_on(async move {
                    let cfg = plugged_in_core::ReceiverConfig::new(
                        bind_addr,
                        plugged_in_platform::ModifierPolicy::Physical,
                        plugged_in_protocol::Edge::Left,
                        1920.0,
                        1080.0,
                    );
                    let engine =
                        match plugged_in_core::Engine::spawn_receiver(cfg, Arc::clone(&host)).await
                        {
                            Ok(engine) => engine,
                            Err(e) => {
                                host.on_log(&format!(
                                    "[plugged-in-core] receiver startup failed on {bind_addr}: {e}"
                                ));
                                return;
                            }
                        };
                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            LiveCommand::SetFocus(FocusOwner::Local) => {
                                engine.send_command(plugged_in_core::EngineCommand::ReturnFocus {
                                    edge_normalized: 0.5,
                                });
                            }
                            LiveCommand::SetFocus(FocusOwner::Remote { edge_normalized }) => {
                                engine.send_command(
                                    plugged_in_core::EngineCommand::FocusToRemote {
                                        edge_normalized,
                                    },
                                );
                            }
                            LiveCommand::Shutdown => {
                                if let Err(e) = engine.shutdown().await {
                                    host.on_log(&format!("[plugged-in-core] shutdown error: {e}"));
                                }
                                break;
                            }
                        }
                    }
                });
            });

        let handle = match spawn_res {
            Ok(h) => Some(h),
            Err(e) => {
                host_err.on_log(&format!("[plugged-in-core] thread spawn failed: {e}"));
                None
            }
        };

        Self {
            cmd_tx,
            _owner: Arc::new(LiveEngineOwner {
                cmd_tx: owner_tx,
                thread: std::sync::Mutex::new(handle),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use plugged_in_core::{EngineHost, FakeEngine};

    use super::*;

    #[test]
    fn fake_engine_feeds_coalescing_host_and_folds_without_redundant_redraws() {
        let posts = Arc::new(AtomicUsize::new(0));
        let posts_cb = Arc::clone(&posts);
        let host = Arc::new(CoalescingHost::new(MAX_LOG_LINES, move || {
            posts_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let host_dyn: Arc<dyn EngineHost> = host.clone();
        let engine = FakeEngine::new(host_dyn);
        engine.set_focus(FocusOwner::Remote {
            edge_normalized: 0.5,
        });
        engine.record_forwarded(42);
        assert_eq!(
            host.latest_snapshot().focus,
            FocusOwner::Remote {
                edge_normalized: 0.5
            }
        );

        engine.shutdown();
        assert_eq!(*engine.snapshot(), *host.latest_snapshot());
        assert_eq!(posts.load(Ordering::SeqCst), 1);

        let mut devices = DevicesState::default();
        let (snap, logs) = host.drain();
        assert!(fold_snapshot(&mut devices, Arc::clone(&snap), logs.clone()));
        // Shutdown safely restores local focus.
        assert_eq!(devices.snapshot.focus, FocusOwner::Local);
        assert_eq!(devices.snapshot.events_forwarded, 42);
        assert!(!devices.snapshot.running);

        // Identical snapshot + logs must return false so Rune skips redundant shell rebuilds.
        assert!(!fold_snapshot(&mut devices, snap, logs));
    }

    #[test]
    fn burst_1000_snapshots_coalesce_to_single_ui_post() {
        let posts = Arc::new(AtomicUsize::new(0));
        let posts_cb = Arc::clone(&posts);
        let host = CoalescingHost::new(MAX_LOG_LINES, move || {
            posts_cb.fetch_add(1, Ordering::SeqCst);
        });

        for i in 1..=1_000u64 {
            host.on_snapshot(EngineSnapshot {
                running: true,
                peer_connected: true,
                events_forwarded: i,
                ..EngineSnapshot::default()
            });
        }
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        let (snap, _) = host.drain();
        assert_eq!(snap.events_forwarded, 1_000);
    }
}

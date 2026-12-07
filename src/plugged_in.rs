//! Thin Rune `AppHandle` adapter embedding `plugged-in-core` (`CoalescingHost` +
//! `ArcSwap<EngineSnapshot>` + `KvmController`) off the UI thread with zero `unsafe`.
//!
//! Proves the `libghostty` split: `plugged-in-core` knows nothing about Rune or `wgpu`,
//! while `somewhere-desktop` folds coalesced `EngineSnapshot` updates via `AppHandle::update_if`.

use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use plugged_in_core::{CoalescingHost, EngineSnapshot, FocusOwner, KvmRole};
use plugged_in_protocol::{Edge, PermissionKind, PermissionReport, PermissionStatus};
use rune::{AppHandle, TextEdit};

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
    pub(crate) kvm_role: KvmRole,
    pub(crate) kvm_edge: Edge,
    pub(crate) kvm_addr_input: TextEdit,
    pub(crate) kvm_enabled: bool,
    pub(crate) permissions: PermissionReport,
    pub(crate) waiting_for_permission: Option<PermissionKind>,
    /// True only in deterministic fixture scenes so live builds never fabricate focus transitions.
    pub(crate) scene_preview: bool,
}

impl Default for DevicesState {
    fn default() -> Self {
        Self {
            snapshot: Arc::new(EngineSnapshot::default()),
            log_tail: Vec::new(),
            link: None,
            kvm_role: KvmRole::Sender,
            kvm_edge: Edge::Right,
            kvm_addr_input: TextEdit::new("192.168.0.65:24910"),
            kvm_enabled: false,
            permissions: PermissionReport::default(),
            waiting_for_permission: None,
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

    /// Returns true when a live KVM controller is attached or we are in deterministic scene mode.
    #[must_use]
    pub(crate) fn can_toggle_kvm(&self) -> bool {
        self.link.is_some() || self.scene_preview
    }

    /// Returns true when a live engine handle is attached and connected, or in scene preview mode.
    #[must_use]
    pub(crate) fn can_control_focus(&self) -> bool {
        (self.link.is_some() && self.is_connected()) || self.scene_preview
    }

    /// Update KVM role (`Sender` vs `Receiver`) and adjust default port-24910 endpoint unless
    /// the user typed a custom address. Restarts live KVM sharing if currently active.
    pub(crate) fn set_kvm_role(&mut self, role: KvmRole) -> Option<Result<&'static str, String>> {
        self.kvm_role = role;
        let current = self.kvm_addr_input.text.trim();
        if matches!(
            current,
            "" | "192.168.0.65:24910" | "0.0.0.0:24910" | "192.168.0.12:24910"
        ) {
            self.kvm_addr_input = TextEdit::new(match role {
                KvmRole::Sender => "192.168.0.65:24910",
                KvmRole::Receiver => "0.0.0.0:24910",
            });
        }
        if self.kvm_enabled || self.snapshot.running {
            Some(self.start_kvm_from_input())
        } else {
            None
        }
    }

    /// Update KVM seam edge and restart live sharing if currently active.
    pub(crate) fn set_kvm_edge(&mut self, edge: Edge) -> Option<Result<&'static str, String>> {
        self.kvm_edge = edge;
        if self.kvm_enabled || self.snapshot.running {
            Some(self.start_kvm_from_input())
        } else {
            None
        }
    }

    /// Parse `kvm_addr_input` and enable standalone KVM mouse/keyboard sharing.
    pub(crate) fn start_kvm_from_input(&mut self) -> Result<&'static str, String> {
        let raw = self.kvm_addr_input.text.trim().to_owned();
        let addr = raw.parse::<SocketAddr>().map_err(|_| {
            format!("Invalid KVM address {raw:?} (expected <ip>:<port>, e.g. 192.168.0.65:24910)")
        })?;
        if let Some(link) = &self.link {
            if cfg!(target_os = "macos")
                && self.permissions.is_missing(PermissionKind::Accessibility)
            {
                self.kvm_enabled = false;
                self.waiting_for_permission = Some(PermissionKind::Accessibility);
                link.watch_permission_for_kvm(
                    PermissionKind::Accessibility,
                    self.kvm_role,
                    addr,
                    self.kvm_edge,
                );
                return Ok(
                    "Opening System Settings -> Privacy & Security; mouse sharing starts automatically once enabled",
                );
            }
            self.waiting_for_permission = None;
            self.kvm_enabled = true;
            link.start_kvm(self.kvm_role, addr, self.kvm_edge);
            Ok(match self.kvm_role {
                KvmRole::Sender => "Mouse & keyboard sharing (sender) enabled",
                KvmRole::Receiver => "Mouse & keyboard sharing (receiver) listening",
            })
        } else if self.scene_preview {
            if cfg!(target_os = "macos")
                && self.permissions.is_missing(PermissionKind::Accessibility)
            {
                self.kvm_enabled = false;
                self.waiting_for_permission = Some(PermissionKind::Accessibility);
                return Ok("Waiting for Accessibility permission (preview)");
            }
            self.waiting_for_permission = None;
            self.kvm_enabled = true;
            let mut next = (*self.snapshot).clone();
            next.running = true;
            match self.kvm_role {
                KvmRole::Sender => next.peer_addr = Some(addr),
                KvmRole::Receiver => next.local_addr = Some(addr),
            }
            self.snapshot = Arc::new(next);
            Ok("Mouse & keyboard sharing preview enabled")
        } else {
            Err("Build with --features plugged-in-live to start live KVM sharing".into())
        }
    }

    /// Stop standalone KVM mouse/keyboard sharing cleanly.
    pub(crate) fn stop_kvm(&mut self) -> &'static str {
        self.kvm_enabled = false;
        self.waiting_for_permission = None;
        if let Some(link) = &self.link {
            link.stop_kvm();
        } else if self.scene_preview {
            self.snapshot = Arc::new(EngineSnapshot::default());
        }
        "Mouse & keyboard sharing stopped"
    }

    /// 1-click ON/OFF toggle for standalone KVM mouse/keyboard sharing.
    pub(crate) fn toggle_kvm(&mut self) -> Result<&'static str, String> {
        if self.kvm_enabled || self.snapshot.running || self.waiting_for_permission.is_some() {
            Ok(self.stop_kvm())
        } else {
            self.start_kvm_from_input()
        }
    }

    /// Trigger the native OS permission prompt/deep-link for `kind` (or simulate grant in preview).
    pub(crate) fn request_permission(
        &mut self,
        kind: PermissionKind,
    ) -> Result<&'static str, String> {
        if let Some(link) = &self.link {
            link.request_permission(kind);
            Ok("Opening OS privacy settings...")
        } else if self.scene_preview {
            for entry in &mut self.permissions.entries {
                if entry.kind == kind {
                    entry.status = PermissionStatus::Granted;
                    entry.detail = format!("Granted ({})", kind.title());
                }
            }
            if self.waiting_for_permission == Some(kind) {
                self.waiting_for_permission = None;
            }
            Ok("Permission granted (preview)")
        } else {
            Err("Build with --features plugged-in-live to request live OS permissions".into())
        }
    }

    /// Re-probe live OS permission statuses.
    pub(crate) fn refresh_permissions(&mut self) -> Result<&'static str, String> {
        if let Some(link) = &self.link {
            link.refresh_permissions();
            Ok("Refreshing OS permission statuses...")
        } else if self.scene_preview {
            Ok("Permission statuses refreshed (preview)")
        } else {
            Err("Build with --features plugged-in-live to refresh OS permissions".into())
        }
    }

    /// Reveal the running app bundle in Finder (for dragging into macOS Full Disk Access).
    pub(crate) fn reveal_app_in_finder(&self) -> Result<&'static str, String> {
        if let Some(link) = &self.link {
            link.reveal_app_in_finder();
            Ok("Revealing Somewhere.app in Finder...")
        } else if self.scene_preview {
            Ok("Revealed /Applications/Somewhere.app in Finder (preview)")
        } else {
            Err("Build with --features plugged-in-live to reveal app in Finder".into())
        }
    }

    /// Relaunch the running `.app` bundle after granting Screen Recording or Full Disk Access.
    pub(crate) fn relaunch_app(&self) -> Result<&'static str, String> {
        if let Some(link) = &self.link {
            link.relaunch_app();
            Ok("Relaunching Somewhere.app...")
        } else if self.scene_preview {
            Ok("Relaunching Somewhere.app (preview)")
        } else {
            Err("Build with --features plugged-in-live to relaunch app".into())
        }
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
    state.kvm_enabled = next_snapshot.running;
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
        reason = "used by PluggedInHandle::spawn_controller under the plugged-in-live feature"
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

#[cfg(feature = "plugged-in-live")]
enum PermWorkerCmd {
    Refresh,
    Request(PermissionKind),
    WatchForKvm {
        kind: PermissionKind,
        role: KvmRole,
        addr: SocketAddr,
        edge: Edge,
    },
    CancelWatch,
    RevealInFinder,
    Relaunch,
}

#[cfg(feature = "plugged-in-live")]
fn run_perm_worker(
    rx: &std::sync::mpsc::Receiver<PermWorkerCmd>,
    app: &AppHandle<AppState>,
    controller: &plugged_in_core::KvmController,
) {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    type PendingKvm = (KvmRole, SocketAddr, Edge);
    let mut active_watch: Option<(PermissionKind, Option<PendingKvm>, u32)> = None;

    loop {
        let next = match active_watch {
            Some(_) => match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(cmd) => Some(cmd),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
        };

        if let Some(cmd) = next {
            match cmd {
                PermWorkerCmd::Refresh => {
                    let report = plugged_in_platform::probe_permissions();
                    app.update(move |s, _tx| {
                        s.devices.permissions = report;
                    });
                }
                PermWorkerCmd::Request(kind) => {
                    let req_err = plugged_in_platform::request_and_open_settings(kind).err();
                    let report = plugged_in_platform::probe_permissions();
                    let err_msg = req_err.map(|e| format!("{}: {e}", kind.title()));
                    app.update(move |s, _tx| {
                        s.devices.permissions = report;
                        if let Some(msg) = err_msg {
                            s.set_error(msg);
                        }
                    });
                    if cfg!(target_os = "macos") && kind == PermissionKind::Accessibility {
                        active_watch = Some((kind, None, 120));
                    }
                }
                PermWorkerCmd::WatchForKvm {
                    kind,
                    role,
                    addr,
                    edge,
                } => {
                    if let Err(err) = plugged_in_platform::request_and_open_settings(kind) {
                        let msg = format!("Could not open {} settings: {err}", kind.title());
                        app.update(move |s, _tx| {
                            s.set_error(msg);
                        });
                    }
                    active_watch = Some((kind, Some((role, addr, edge)), 240));
                }
                PermWorkerCmd::CancelWatch => {
                    active_watch = None;
                }
                PermWorkerCmd::RevealInFinder => {
                    let res = plugged_in_platform::reveal_current_app_in_finder();
                    app.update(move |s, _tx| match res {
                        Ok(()) => s.set_toast(
                            "Revealed Somewhere.app in Finder (drag into System Settings if needed)",
                        ),
                        Err(err) => s.set_error(format!("Could not reveal app in Finder: {err}")),
                    });
                }
                PermWorkerCmd::Relaunch => {
                    if let Err(err) = plugged_in_platform::relaunch_current_app() {
                        let msg = format!("Relaunch unavailable: {err}");
                        app.update(move |s, _tx| {
                            s.set_error(msg);
                        });
                    }
                }
            }
            continue;
        }

        // Timeout tick: poll the watched permission live (500 ms cadence, zero std::thread::sleep).
        if let Some((kind, pending_kvm, remaining)) = active_watch {
            if plugged_in_platform::check_permission(kind) == PermissionStatus::Granted {
                let report = plugged_in_platform::probe_permissions();
                if let Some((role, addr, edge)) = pending_kvm {
                    match role {
                        KvmRole::Sender => controller.start_sender(addr, edge),
                        KvmRole::Receiver => controller.start_receiver(
                            addr,
                            edge,
                            plugged_in_platform::ModifierPolicy::Physical,
                        ),
                    }
                }
                app.update(move |s, _tx| {
                    s.devices.permissions = report;
                    s.devices.waiting_for_permission = None;
                    if pending_kvm.is_some() {
                        s.devices.kvm_enabled = true;
                        s.set_toast(
                            "Device Control / Accessibility granted! Mouse & keyboard sharing started",
                        );
                    } else {
                        s.set_toast("Device Control / Accessibility permission granted");
                    }
                });
                active_watch = None;
            } else if remaining <= 1 {
                let report = plugged_in_platform::probe_permissions();
                app.update(move |s, _tx| {
                    s.devices.permissions = report;
                    if s.devices.waiting_for_permission == Some(kind) {
                        s.devices.waiting_for_permission = None;
                    }
                });
                active_watch = None;
            } else {
                active_watch = Some((kind, pending_kvm, remaining - 1));
            }
        }
    }
}

/// Cloneable UI-to-engine control handle (`Debug + Clone` to match `AppState`).
#[derive(Clone)]
pub(crate) struct PluggedInHandle {
    #[cfg(feature = "plugged-in-live")]
    controller: plugged_in_core::KvmController,
    #[cfg(feature = "plugged-in-live")]
    perm_tx: std::sync::mpsc::Sender<PermWorkerCmd>,
    #[cfg(not(feature = "plugged-in-live"))]
    _stub: (),
}

impl fmt::Debug for PluggedInHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluggedInHandle").finish_non_exhaustive()
    }
}

impl PluggedInHandle {
    /// Start (or restart) live standalone KVM sharing in the chosen role.
    pub(crate) fn start_kvm(&self, role: KvmRole, addr: SocketAddr, edge: Edge) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::CancelWatch));
            match role {
                KvmRole::Sender => self.controller.start_sender(addr, edge),
                KvmRole::Receiver => self.controller.start_receiver(
                    addr,
                    edge,
                    plugged_in_platform::ModifierPolicy::Physical,
                ),
            }
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = (role, addr, edge);
        }
    }

    /// Open privacy settings for `kind`, poll live every 500 ms, and auto-start KVM once granted.
    pub(crate) fn watch_permission_for_kvm(
        &self,
        kind: PermissionKind,
        role: KvmRole,
        addr: SocketAddr,
        edge: Edge,
    ) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::WatchForKvm {
                kind,
                role,
                addr,
                edge,
            }));
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = (kind, role, addr, edge);
        }
    }

    /// Request a single OS permission and open its System Settings pane.
    pub(crate) fn request_permission(&self, kind: PermissionKind) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::Request(kind)));
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = kind;
        }
    }

    /// Re-probe live OS permission statuses.
    pub(crate) fn refresh_permissions(&self) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::Refresh));
        }
    }

    /// Reveal the running app bundle in Finder.
    pub(crate) fn reveal_app_in_finder(&self) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::RevealInFinder));
        }
    }

    /// Relaunch the running app bundle.
    pub(crate) fn relaunch_app(&self) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::Relaunch));
        }
    }

    /// Stop any active live KVM engine cleanly.
    pub(crate) fn stop_kvm(&self) {
        #[cfg(feature = "plugged-in-live")]
        {
            drop(self.perm_tx.send(PermWorkerCmd::CancelWatch));
            self.controller.stop();
        }
    }

    /// Request a focus transition on the embedded `plugged-in-core` engine.
    pub(crate) fn request_focus(&self, target: FocusOwner) {
        #[cfg(feature = "plugged-in-live")]
        {
            self.controller.request_focus(target);
        }
        #[cfg(not(feature = "plugged-in-live"))]
        {
            let _ = target;
        }
    }

    /// Spawn the reusable `plugged_in_core::KvmController` and owned permission watcher wired to
    /// Rune's `AppHandle` (idle until the user clicks Enable Mouse Sharing, or auto-started if
    /// `auto_bind` is set).
    #[cfg(feature = "plugged-in-live")]
    #[must_use]
    pub(crate) fn spawn_controller(
        app: AppHandle<AppState>,
        auto_bind: Option<SocketAddr>,
    ) -> Self {
        let host: Arc<dyn plugged_in_core::EngineHost> = make_rune_host(app.clone());
        let controller = plugged_in_core::KvmController::spawn(host);
        if let Some(bind_addr) = auto_bind {
            controller.start_receiver(
                bind_addr,
                Edge::Left,
                plugged_in_platform::ModifierPolicy::Physical,
            );
        }
        let (perm_tx, perm_rx) = std::sync::mpsc::channel();
        let worker_ctrl = controller.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "home(spawn): owned permission probe/watcher worker stopped when handle drops"
        )]
        let _spawned = std::thread::Builder::new()
            .name("somewhere-perms-worker".into())
            .spawn(move || run_perm_worker(&perm_rx, &app, &worker_ctrl));
        Self {
            controller,
            perm_tx,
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
        assert_eq!(devices.snapshot.focus, FocusOwner::Local);
        assert_eq!(devices.snapshot.events_forwarded, 42);
        assert!(!devices.snapshot.running);

        // Folding the exact same snapshot + logs again returns false (no redundant UI rebuild).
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

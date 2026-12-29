//! Multi-page View continuation reader and page merger for `sw-client-core`.
//!
//! `swd` caps individual View responses at 16 KiB by default and emits an
//! `omissions.continuation` cursor when more rows remain. This module follows
//! continuation pages up to `MAX_VIEW_PAGES`, concatenates `rows`, and merges
//! `coverage` entries so federated Views never silently truncate.

use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, mpsc};

use rune::AppHandle;
use serde_json::{Value, json};
use sw_client_core::{Core, CoreError, Subscription, ViewPage};

use crate::backend::BackendCommand;
use crate::backend::idle_worker::{IdleWorker, IdleWorkerConfig};
use crate::backend::listeners::MultiplexedViewListener;
use crate::state::AppState;

/// Upper bound on pages followed per View read to guard against malformed loops.
pub(crate) const MAX_VIEW_PAGES: usize = 32;

/// Live Views the desktop knows about and refreshes on explicit full probes.
///
/// An older `swd` that refuses a View (such as `updates`) is tolerated: probe reads skip a View
/// that errors, and its subscription never touches daemon status (only `machines` does).
pub(crate) const LIVE_VIEW_NAMES: [&str; 16] = [
    "daemon",
    "contexts",
    "peers",
    "providers",
    "machines",
    "vpn",
    "decisions",
    "issues",
    "endpoints",
    "shares",
    "grants",
    "personas",
    "bindings",
    "secrets_providers",
    "secrets_bindings",
    "updates",
];

/// Always-live shell & Overview Views subscribed immediately at startup.
///
/// `machines` drives daemon connection status (`ViewListener::on_state`) and the fleet badge;
/// `vpn` drives the VPN and Routing badges plus the Overview VPN card; `decisions` drives the
/// global approval tray, MFA prompts, and Operations badge; `issues`, `peers`, and `providers`
/// drive the Overview attention card, peer reachability, and initial-load settle; `endpoints`
/// drives Overview's `primary_open_endpoint`; and `contexts` drives the sidebar workspace selector
/// plus Updates fleet convergence (`fleet_plan`).
pub(crate) const SHELL_LIVE_VIEW_NAMES: [&str; 8] = [
    "machines",
    "vpn",
    "decisions",
    "issues",
    "peers",
    "providers",
    "endpoints",
    "contexts",
];

/// Views deferred until the user opens a section that renders them, avoiding 7 idle SSE threads
/// at boot.
#[cfg(test)]
pub(crate) const DEFERRED_VIEW_NAMES: [&str; 8] = [
    "daemon",
    "shares",
    "grants",
    "personas",
    "bindings",
    "secrets_providers",
    "secrets_bindings",
    "updates",
];

/// Deferred Views read once at connect/reconnect (and refreshed periodically while unsubscribed)
/// so sidebar badges (Sharing, Secrets, Updates) and daemon metadata stay accurate before their
/// SSE streams are opened lazily.
pub(crate) const STARTUP_SNAPSHOT_VIEW_NAMES: [&str; 7] = [
    "daemon",
    "shares",
    "grants",
    "bindings",
    "secrets_providers",
    "secrets_bindings",
    "updates",
];

/// Returns the deferred Views to subscribe lazily when `section` is opened.
pub(crate) const fn section_live_views(section: crate::nav::Section) -> &'static [&'static str] {
    match section {
        crate::nav::Section::Machines => &["shares", "grants", "personas", "bindings"],
        crate::nav::Section::Sharing => &["shares", "grants", "personas"],
        crate::nav::Section::Vpn | crate::nav::Section::Routing | crate::nav::Section::Secrets => {
            &["secrets_providers", "secrets_bindings"]
        }
        crate::nav::Section::Updates => &["updates"],
        crate::nav::Section::Settings => &["daemon", "updates"],
        _ => &[],
    }
}

/// Maximum restart attempts when a live View's cursor moves mid-pagination.
const MAX_CURSOR_RESTARTS: usize = 2;

/// Asks the daemon to read every VPN's status now. The answer arrives through the `vpn` View.
pub(crate) fn poll_vpn(core: &Arc<Core>) {
    drop(core.submit(sw_names::VPN_PROFILES_OBSERVE_V1.into(), "{}".into(), None));
}

/// Triggers auxiliary observe capabilities when connecting to `swd`.
pub(crate) fn trigger_auxiliary_observes(core: &Arc<Core>) {
    drop(core.submit(sw_names::VPN_PROFILES_OBSERVE_V1.into(), "{}".into(), None));
    drop(core.submit(
        crate::vpn_gateway::CAP_VPN_PACKS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
    drop(core.submit(
        crate::secrets::CAP_SECRETS_PROVIDERS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
    drop(core.submit(
        crate::secrets::CAP_SECRETS_BINDINGS_OBSERVE.into(),
        "{}".into(),
        None,
    ));
}

/// Metadata preserved from a single or merged View snapshot without retaining raw JSON text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewPageMeta {
    pub(crate) name: String,
    pub(crate) cursor: Option<String>,
    pub(crate) fold: Option<String>,
    pub(crate) continuation: Option<String>,
    pub(crate) cached: bool,
    pub(crate) age_ms: u64,
}

/// A single or multi-page View parsed ONCE into a `serde_json::Value`, avoiding
/// re-serialisation (`base.to_string()`) and redundant UI-thread re-parsing.
#[derive(Debug, Clone)]
pub(crate) struct MergedViewPage {
    pub(crate) meta: ViewPageMeta,
    pub(crate) body_hash: u64,
    pub(crate) value: Value,
    /// Present only for single-page reads so callers like `sw-client-core`'s
    /// `UpdatesSnapshot::from_view_page` can borrow the wire body without re-serialising.
    pub(crate) raw_body: Option<String>,
}

impl MergedViewPage {
    pub(crate) fn from_single(page: ViewPage) -> Self {
        let body_hash = hash_str(&page.body);
        let value = serde_json::from_str::<Value>(&page.body).unwrap_or_else(|_| json!({}));
        Self {
            meta: ViewPageMeta {
                name: page.name,
                cursor: page.cursor,
                fold: page.fold,
                continuation: page.continuation,
                cached: page.cached,
                age_ms: page.age_ms,
            },
            body_hash,
            value,
            raw_body: Some(page.body),
        }
    }

    pub(crate) fn to_view_page(&self) -> ViewPage {
        ViewPage {
            name: self.meta.name.clone(),
            body: self
                .raw_body
                .clone()
                .unwrap_or_else(|| self.value.to_string()),
            cursor: self.meta.cursor.clone(),
            fold: self.meta.fold.clone(),
            continuation: self.meta.continuation.clone(),
            cached: self.meta.cached,
            age_ms: self.meta.age_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ViewCacheKey {
    view_name: String,
    subject: Option<String>,
    instance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedViewSig {
    cursor: Option<String>,
    fold: Option<String>,
    body_hash: u64,
    cached: bool,
    /// Whole-second age bucket for cached offline views so `offline_banner` updates as age grows.
    cached_age_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LiveCursor {
    Plain(u64),
    Scoped {
        authority: String,
        epoch: u64,
        seq: u64,
    },
}

impl LiveCursor {
    fn is_older_than(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Plain(inc), Self::Plain(app)) => inc < app,
            (
                Self::Scoped {
                    authority: inc_auth,
                    epoch: inc_epoch,
                    seq: inc_seq,
                },
                Self::Scoped {
                    authority: app_auth,
                    epoch: app_epoch,
                    seq: app_seq,
                },
            ) => inc_auth == app_auth && inc_epoch == app_epoch && inc_seq < app_seq,
            _ => false,
        }
    }
}

#[derive(Debug, Default)]
struct ViewCacheEntry {
    applied_gen: u64,
    applied_sig: Option<CachedViewSig>,
    applied_live_cursor: Option<LiveCursor>,
}

#[derive(Debug, Default)]
struct ViewCacheState {
    epoch: u64,
    next_gen: u64,
    entries: HashMap<ViewCacheKey, ViewCacheEntry>,
    /// Per-view invalidation fences so even outstanding first claims without an existing entry
    /// (or with non-default subjects/instances) are rejected.
    view_fences: HashMap<String, u64>,
    /// Global fence for `invalidate_all_except(keep_view)`.
    except_fence: Option<(String, u64)>,
    scope: Option<(Option<String>, Option<String>)>,
}

fn parse_live_cursor(meta: &ViewPageMeta) -> Option<LiveCursor> {
    if meta.cached {
        return None;
    }
    let raw = meta.cursor.as_deref()?;
    if let Ok(seq) = raw.parse::<u64>() {
        return Some(LiveCursor::Plain(seq));
    }
    let mut parts = raw.rsplitn(3, ':');
    let seq = parts.next()?.parse::<u64>().ok()?;
    let epoch = parts.next()?.parse::<u64>().ok()?;
    let authority = parts.next()?;
    if authority.is_empty() {
        return None;
    }
    Some(LiveCursor::Scoped {
        authority: authority.to_owned(),
        epoch,
        seq,
    })
}

/// Pre-read fence pairing a `ViewSnapshotCache` epoch with a `ViewRefreshController` generation
/// so a read started before `RepairDaemon` or `resnapshot` cannot commit afterwards.
#[must_use]
#[derive(Debug, Clone)]
pub(crate) struct ApplyGuard {
    pub(crate) expected_epoch: u64,
    pub(crate) generation: Arc<std::sync::atomic::AtomicU64>,
    pub(crate) expected_gen: u64,
}

impl ApplyGuard {
    pub(crate) fn is_current(&self) -> bool {
        self.generation.load(std::sync::atomic::Ordering::Acquire) == self.expected_gen
    }
}

/// Generation-stamped token issued before decoding a View snapshot and verified inside
/// `app.update_if` so concurrent producers can never let an older snapshot overwrite a newer one.
#[must_use]
#[derive(Debug, Clone)]
pub(crate) struct SnapshotClaim {
    key: ViewCacheKey,
    sig: CachedViewSig,
    live_cursor: Option<LiveCursor>,
    epoch: u64,
    generation: u64,
}

/// Deduplicates and orders View snapshots across `probe_and_refresh`, SSE listeners, and
/// operation refreshes. Signatures are committed only when a generation actually wins inside
/// `app.update_if`, so UI state and cache never disagree.
#[derive(Debug, Default)]
pub(crate) struct ViewSnapshotCache {
    state: Mutex<ViewCacheState>,
    /// True strictly while the primary `"machines"` SSE stream is in `StreamState::Connected`.
    daemon_connected: std::sync::atomic::AtomicBool,
    /// Shared monotonic generation bumped on resnapshot, stream end, or daemon repair so in-flight
    /// reads from both `ViewRefreshController` and `probe_and_refresh_cached` cannot commit stale
    /// cross-epoch snapshots.
    snapshot_gen: Arc<std::sync::atomic::AtomicU64>,
    /// Last monotonic timestamp when `refresh_startup_snapshot_views` completed.
    last_startup_snapshot: Mutex<Option<std::time::Instant>>,
}

impl ViewSnapshotCache {
    pub(crate) fn snapshot_gen_handle(&self) -> Arc<std::sync::atomic::AtomicU64> {
        Arc::clone(&self.snapshot_gen)
    }

    pub(crate) fn snapshot_guard(&self) -> ApplyGuard {
        ApplyGuard {
            expected_epoch: self.current_epoch(),
            generation: Arc::clone(&self.snapshot_gen),
            expected_gen: self.snapshot_gen.load(std::sync::atomic::Ordering::Acquire),
        }
    }

    pub(crate) fn set_daemon_connected(&self, connected: bool) {
        self.daemon_connected
            .store(connected, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_daemon_connected(&self) -> bool {
        self.daemon_connected
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn record_startup_snapshot(&self, at: std::time::Instant) {
        *self
            .last_startup_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(at);
    }

    pub(crate) fn startup_snapshot_is_recent(
        &self,
        now: std::time::Instant,
        window: std::time::Duration,
    ) -> bool {
        self.last_startup_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|t| now.saturating_duration_since(t) < window)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ViewCacheState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn current_epoch(&self) -> u64 {
        self.lock_state().epoch
    }

    /// Returns a generation-stamped [`SnapshotClaim`] unless this exact signature is already
    /// committed on the UI. Call [`Self::try_commit`] inside `app.update_if` before applying.
    pub(crate) fn claim(
        &self,
        view_name: &str,
        subject: Option<&str>,
        instance: Option<&str>,
        meta: &ViewPageMeta,
        body_hash: u64,
    ) -> Option<SnapshotClaim> {
        self.claim_inner(view_name, subject, instance, meta, body_hash, None)
    }

    /// Like [`Self::claim`], but rejects the snapshot if the cache epoch moved since
    /// `expected_epoch` was captured before reading the view.
    pub(crate) fn claim_at_epoch(
        &self,
        view_name: &str,
        subject: Option<&str>,
        instance: Option<&str>,
        meta: &ViewPageMeta,
        body_hash: u64,
        expected_epoch: u64,
    ) -> Option<SnapshotClaim> {
        self.claim_inner(
            view_name,
            subject,
            instance,
            meta,
            body_hash,
            Some(expected_epoch),
        )
    }

    fn claim_inner(
        &self,
        view_name: &str,
        subject: Option<&str>,
        instance: Option<&str>,
        meta: &ViewPageMeta,
        body_hash: u64,
        expected_epoch: Option<u64>,
    ) -> Option<SnapshotClaim> {
        let key = ViewCacheKey {
            view_name: view_name.to_owned(),
            subject: subject.map(str::to_owned),
            instance: instance.map(str::to_owned),
        };
        let sig = CachedViewSig {
            cursor: meta.cursor.clone(),
            fold: meta.fold.clone(),
            body_hash,
            cached: meta.cached,
            cached_age_secs: meta.cached.then_some(meta.age_ms / 1000),
        };
        let live_cursor = parse_live_cursor(meta);
        let mut state = self.lock_state();
        if expected_epoch.is_some_and(|exp| state.epoch != exp) {
            return None;
        }
        if let Some(entry) = state.entries.get(&key) {
            if let (Some(inc), Some(app)) = (&live_cursor, &entry.applied_live_cursor)
                && inc.is_older_than(app)
            {
                return None;
            }
            if entry.applied_sig.as_ref() == Some(&sig) {
                // Fence any older in-flight claim (e.g. pending B) now that A is confirmed current.
                state.next_gen = state.next_gen.wrapping_add(1);
                let fence = state.next_gen;
                if let Some(entry_mut) = state.entries.get_mut(&key) {
                    entry_mut.applied_gen = fence;
                }
                return None;
            }
        }
        state.next_gen = state.next_gen.wrapping_add(1);
        let generation = state.next_gen;
        Some(SnapshotClaim {
            key,
            sig,
            live_cursor,
            epoch: state.epoch,
            generation,
        })
    }

    /// Attempts to commit `claim` inside `app.update_if`. Returns `false` if the cache was
    /// cleared/invalidated or a newer generation or live cursor has already won for this view.
    pub(crate) fn try_commit(&self, claim: &SnapshotClaim) -> bool {
        let mut state = self.lock_state();
        if state.epoch != claim.epoch {
            return false;
        }
        if state
            .view_fences
            .get(&claim.key.view_name)
            .is_some_and(|&fence| claim.generation <= fence)
        {
            return false;
        }
        if let Some((ref keep_view, fence)) = state.except_fence
            && claim.key.view_name != *keep_view
            && claim.generation <= fence
        {
            return false;
        }
        let entry = state.entries.entry(claim.key.clone()).or_default();
        if claim.generation <= entry.applied_gen {
            return false;
        }
        if let (Some(inc), Some(app)) = (&claim.live_cursor, &entry.applied_live_cursor)
            && inc.is_older_than(app)
        {
            return false;
        }
        entry.applied_gen = claim.generation;
        entry.applied_sig = Some(claim.sig.clone());
        entry.applied_live_cursor = claim.live_cursor.clone();
        true
    }

    /// Fences pre-existing in-flight reads for `view_names` (both `ApplyGuard` reads via
    /// `snapshot_gen` and already-issued `SnapshotClaim` tokens via `view_fences`) while
    /// preserving `applied_sig` and `applied_live_cursor` so monotonic cursor ordering holds
    /// even if the subsequent refresh fails.
    pub(crate) fn fence_views_preserving_cursors(&self, view_names: &[&str]) {
        let mut state = self.lock_state();
        if !view_names.is_empty() {
            state.next_gen = state.next_gen.wrapping_add(1);
            let fence = state.next_gen;
            for &view_name in view_names {
                state.view_fences.insert(view_name.to_owned(), fence);
                for (key, entry) in &mut state.entries {
                    if key.view_name == view_name {
                        entry.applied_gen = fence;
                    }
                }
            }
        }
        self.snapshot_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Invalidates cached signatures and fences already-in-flight claims (including first claims
    /// with no committed entry yet) whenever operation results mutate projected UI state.
    pub(crate) fn invalidate_views(&self, view_names: &[&str]) {
        if view_names.is_empty() {
            return;
        }
        let mut state = self.lock_state();
        state.next_gen = state.next_gen.wrapping_add(1);
        let fence = state.next_gen;
        for &view_name in view_names {
            state.view_fences.insert(view_name.to_owned(), fence);
            for (key, entry) in &mut state.entries {
                if key.view_name == view_name {
                    entry.applied_gen = fence;
                    entry.applied_sig = None;
                    entry.applied_live_cursor = None;
                }
            }
        }
    }

    /// Invalidates all views except `keep_view` (used when the active context switches).
    pub(crate) fn invalidate_all_except(&self, keep_view: &str) {
        let mut state = self.lock_state();
        state.next_gen = state.next_gen.wrapping_add(1);
        let fence = state.next_gen;
        state.except_fence = Some((keep_view.to_owned(), fence));
        for (key, entry) in &mut state.entries {
            if key.view_name != keep_view {
                entry.applied_gen = fence;
                entry.applied_sig = None;
                entry.applied_live_cursor = None;
            }
        }
        self.snapshot_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Clears cached view signatures whenever the active daemon identity or context changes.
    pub(crate) fn sync_scope(&self, daemon_id: Option<&str>, context: Option<&str>) {
        let next = Some((daemon_id.map(str::to_owned), context.map(str::to_owned)));
        let mut state = self.lock_state();
        if state.scope.is_some() && state.scope != next {
            state.epoch = state.epoch.wrapping_add(1);
            state.entries.clear();
            state.view_fences.clear();
            state.except_fence = None;
        }
        state.scope = next;
    }

    pub(crate) fn clear(&self) {
        let mut state = self.lock_state();
        state.epoch = state.epoch.wrapping_add(1);
        state.entries.clear();
        state.view_fences.clear();
        state.except_fence = None;
    }
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

const VIEW_REFRESH_IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Default)]
struct ViewRefreshQueue {
    core: Option<Arc<Core>>,
    pending: BTreeSet<&'static str>,
    generation: Arc<std::sync::atomic::AtomicU64>,
}

type ViewRefreshBatch = (Arc<Core>, Vec<&'static str>, u64);

fn take_next_view_batch(state: &mut ViewRefreshQueue, closed: bool) -> Option<ViewRefreshBatch> {
    if closed || state.pending.is_empty() {
        return None;
    }
    let core = state.core.take()?;
    let views: Vec<&'static str> = std::mem::take(&mut state.pending).into_iter().collect();
    let batch_gen = state.generation.load(std::sync::atomic::Ordering::Acquire);
    Some((core, views, batch_gen))
}

fn clear_view_refresh_queue(state: &mut ViewRefreshQueue) {
    state.core = None;
    state.pending.clear();
    state
        .generation
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// Coordinates the single multiplexed `/v1/events` SSE stream with an idle-exiting
/// background refresh worker so frame bursts coalesce off the SSE thread.
#[derive(Debug, Default)]
struct SubBackoff {
    streak: u8,
    retry_after: Option<std::time::Instant>,
}

const SUB_BACKOFF_SECS: [u64; 6] = [1, 2, 4, 8, 16, 30];

pub(crate) struct ViewRefreshController {
    active_views: Mutex<BTreeSet<&'static str>>,
    generation: Arc<std::sync::atomic::AtomicU64>,
    sub_backoff: Mutex<SubBackoff>,
    worker: IdleWorker<ViewRefreshQueue, ViewRefreshBatch>,
    fallback_tx: Option<mpsc::Sender<BackendCommand>>,
}

impl ViewRefreshController {
    pub(crate) fn new(
        app: AppHandle<AppState>,
        worker_tx: mpsc::Sender<BackendCommand>,
        view_cache: Arc<ViewSnapshotCache>,
    ) -> Self {
        let fallback_tx = worker_tx.clone();
        let generation = view_cache.snapshot_gen_handle();
        let gen_runner = Arc::clone(&generation);
        Self::new_with_generation(
            VIEW_REFRESH_IDLE_EXIT,
            Some(fallback_tx),
            generation,
            move |core, batch, batch_gen| {
                for view_name in batch {
                    let guard = ApplyGuard {
                        expected_epoch: view_cache.current_epoch(),
                        generation: Arc::clone(&gen_runner),
                        expected_gen: batch_gen,
                    };
                    if !guard.is_current() {
                        return;
                    }
                    match read_full_view_merged(&core, view_name, None) {
                        Ok(merged) => {
                            if !guard.is_current() {
                                return;
                            }
                            crate::backend::apply_merged_view_cached_guarded(
                                &app,
                                view_name,
                                None,
                                None,
                                &merged,
                                &view_cache,
                                Some(guard),
                            );
                        }
                        Err(_) => {
                            if guard.is_current() {
                                drop(worker_tx.send(BackendCommand::RefreshView {
                                    view_name: view_name.to_owned(),
                                    attempt: 0,
                                }));
                            }
                        }
                    }
                }
            },
        )
    }

    #[cfg(test)]
    fn new_inner(
        idle_exit: std::time::Duration,
        fallback_tx: Option<mpsc::Sender<BackendCommand>>,
        runner: impl Fn(Arc<Core>, Vec<&'static str>) + Send + Sync + 'static,
    ) -> Self {
        let generation = Arc::new(std::sync::atomic::AtomicU64::new(0));
        Self::new_with_generation(idle_exit, fallback_tx, generation, move |core, batch, _| {
            runner(core, batch)
        })
    }

    fn new_with_generation(
        idle_exit: std::time::Duration,
        fallback_tx: Option<mpsc::Sender<BackendCommand>>,
        generation: Arc<std::sync::atomic::AtomicU64>,
        runner: impl Fn(Arc<Core>, Vec<&'static str>, u64) + Send + Sync + 'static,
    ) -> Self {
        let active_views: BTreeSet<&'static str> = SHELL_LIVE_VIEW_NAMES.iter().copied().collect();
        let initial_queue = ViewRefreshQueue {
            generation: Arc::clone(&generation),
            ..ViewRefreshQueue::default()
        };
        Self {
            active_views: Mutex::new(active_views),
            generation,
            sub_backoff: Mutex::new(SubBackoff::default()),
            worker: IdleWorker::new(
                initial_queue,
                IdleWorkerConfig {
                    name: "somewhere-view-refresh",
                    idle_exit,
                    take_next: take_next_view_batch,
                    on_close: clear_view_refresh_queue,
                    on_abort: clear_view_refresh_queue,
                },
                move |(core, batch, batch_gen), _| runner(core, batch, batch_gen),
            ),
            fallback_tx,
        }
    }

    pub(crate) fn guard(&self, view_cache: &ViewSnapshotCache) -> ApplyGuard {
        ApplyGuard {
            expected_epoch: view_cache.current_epoch(),
            generation: Arc::clone(&self.generation),
            expected_gen: self.generation.load(std::sync::atomic::Ordering::Acquire),
        }
    }

    pub(crate) fn bump_generation(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    pub(crate) fn active_views(&self) -> Vec<&'static str> {
        self.active_views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    pub(crate) fn is_active(&self, view_name: &str) -> bool {
        self.active_views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(view_name)
    }

    pub(crate) fn enqueue_views(&self, core: &Arc<Core>, views: Vec<&'static str>) {
        if views.is_empty() {
            return;
        }
        let views_for_fallback = views.clone();
        if let Err(err) = self.worker.enqueue_with(
            |q| {
                let prev_core = q.core.replace(Arc::clone(core));
                let mut added = Vec::new();
                for view in views {
                    if q.pending.insert(view) {
                        added.push(view);
                    }
                }
                (prev_core, added)
            },
            |q, (prev_core, added)| {
                q.core = prev_core;
                for view in added {
                    q.pending.remove(view);
                }
            },
        ) {
            eprintln!("Cannot start view refresh worker: {err}");
            if let Some(tx) = &self.fallback_tx {
                for view_name in views_for_fallback {
                    drop(tx.send(BackendCommand::RefreshView {
                        view_name: view_name.to_owned(),
                        attempt: 0,
                    }));
                }
            }
        }
    }

    pub(crate) fn enqueue_active(&self, core: &Arc<Core>) {
        let views: Vec<&'static str> = self
            .active_views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        self.enqueue_views(core, views);
    }

    pub(crate) fn enqueue_other_active(&self, core: &Arc<Core>, skip: &str) {
        let views: Vec<&'static str> = self
            .active_views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .filter(|&name| name != skip)
            .collect();
        self.enqueue_views(core, views);
    }

    /// Extends the active view set with `view_names`. When `refresh_core` is provided,
    /// immediately enqueues ONLY the newly added views so opening a tab hydrates right away.
    pub(crate) fn activate_views(
        &self,
        view_names: &[&'static str],
        refresh_core: Option<&Arc<Core>>,
    ) -> Vec<&'static str> {
        let added: Vec<&'static str> = {
            let mut active = self
                .active_views
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view_names
                .iter()
                .copied()
                .filter(|&name| active.insert(name))
                .collect()
        };
        if !added.is_empty()
            && let Some(core) = refresh_core
        {
            self.enqueue_views(core, added.clone());
        }
        added
    }

    pub(crate) fn clear_pending(&self) {
        self.worker.with_queue(clear_view_refresh_queue);
    }

    pub(crate) fn record_sub_connected(&self) {
        let mut backoff = self
            .sub_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        backoff.streak = 0;
        backoff.retry_after = None;
    }

    pub(crate) fn record_sub_failed(&self, now: std::time::Instant) {
        let mut backoff = self
            .sub_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = usize::from(backoff.streak).min(SUB_BACKOFF_SECS.len() - 1);
        backoff.streak = backoff.streak.saturating_add(1);
        backoff.retry_after = Some(now + std::time::Duration::from_secs(SUB_BACKOFF_SECS[idx]));
    }

    pub(crate) fn reset_sub_backoff(&self) {
        self.record_sub_connected();
    }

    pub(crate) fn can_attach_sub(&self, now: std::time::Instant) -> bool {
        let backoff = self
            .sub_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        backoff.retry_after.is_none_or(|deadline| now >= deadline)
    }

    pub(crate) fn sub_retry_deadline(&self) -> Option<std::time::Instant> {
        self.sub_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retry_after
    }

    #[cfg(test)]
    fn wait_until_idle(&self, timeout: std::time::Duration) -> bool {
        self.worker.wait_until_idle(timeout)
    }

    #[cfg(test)]
    fn active_len(&self) -> usize {
        self.active_views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

/// Ensures the single multiplexed `/v1/events` SSE subscription is active.
///
/// `swd` `/v1/events` subscribes with `Subject::All` — `?view=` is only echoed in `resnapshot`,
/// so one `"machines"` stream delivers every journal frame without spawning 8-15 duplicate
/// `forge-stream` threads.
pub(crate) fn attach_view_sub(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
    view_sub: &mut Option<Arc<Subscription>>,
    view_cache: &Arc<ViewSnapshotCache>,
    controller: &Arc<ViewRefreshController>,
) {
    if view_sub.as_ref().is_some_and(|sub| sub.is_active()) {
        return;
    }
    if !controller.can_attach_sub(super::worker::now_monotonic()) {
        return;
    }
    let listener = Arc::new(MultiplexedViewListener {
        core: Arc::clone(core),
        app: app.clone(),
        worker_tx: worker_tx.clone(),
        view_cache: Arc::clone(view_cache),
        controller: Arc::clone(controller),
    });
    *view_sub = Some(core.subscribe("machines".into(), None, listener));
    trigger_auxiliary_observes(core);
}

fn inactive_startup_snapshot_views(controller: &ViewRefreshController) -> Vec<&'static str> {
    STARTUP_SNAPSHOT_VIEW_NAMES
        .iter()
        .copied()
        .filter(|&name| !controller.is_active(name))
        .collect()
}

/// Reads each view in `STARTUP_SNAPSHOT_VIEW_NAMES` once unless it is already active in the
/// multiplexed stream controller.
pub(crate) fn refresh_startup_snapshot_views(
    core: &Core,
    app: &AppHandle<AppState>,
    controller: &ViewRefreshController,
    view_cache: &Arc<ViewSnapshotCache>,
) {
    for view_name in inactive_startup_snapshot_views(controller) {
        let expected_epoch = view_cache.current_epoch();
        match read_full_view_merged(core, view_name, None) {
            Ok(merged) => crate::backend::apply_merged_view_cached_at_epoch(
                app,
                view_name,
                None,
                None,
                &merged,
                view_cache,
                expected_epoch,
            ),
            Err(err) => {
                // Older daemons may not serve newer Views such as `updates`; log instead of
                // silently discarding so unexpected read failures remain diagnosable.
                eprintln!("Startup snapshot read for view {view_name} failed: {err}");
            }
        }
    }
}

/// Reads all pages of `view_name` (optionally scoped to `subject`), merging rows and coverage.
pub(crate) fn read_full_view(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
) -> Result<ViewPage, Box<CoreError>> {
    read_full_view_paged(core, view_name, subject, None, None)
}

/// Reads and merges all pages of `view_name` into a single parsed `MergedViewPage`
/// without re-serialising multi-page JSON payloads.
pub(crate) fn read_full_view_merged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
) -> Result<MergedViewPage, Box<CoreError>> {
    read_full_view_merged_with_refresh(core, view_name, subject, false)
}

/// Like [`read_full_view_merged`], optionally passing `refresh=true` on the initial page so
/// `swd` triggers `refresh_view_if_stale` before returning rows.
pub(crate) fn read_full_view_merged_with_refresh(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    refresh: bool,
) -> Result<MergedViewPage, Box<CoreError>> {
    read_full_view_merged_with_scope(core, view_name, subject, refresh, ViewContextScope::Default)
}

fn read_full_view_merged_with_scope(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    refresh: bool,
    initial_scope: ViewContextScope,
) -> Result<MergedViewPage, Box<CoreError>> {
    let mut prev_scope = initial_scope;
    for attempt in 0..=MAX_CURSOR_RESTARTS {
        let (first, scope) = fetch_single_page_with_scope(
            core,
            view_name,
            subject,
            PageOptions {
                cursor: None,
                rows: None,
                bytes: None,
                refresh: refresh && attempt == 0,
                scope: prev_scope,
            },
        )?;
        prev_scope = scope;
        let first_cached = first.cached;
        let (merged, moved) =
            collect_remaining_pages_merged(core, view_name, subject, first, None, None, scope)?;
        if !moved {
            return Ok(merged);
        }
        if attempt == MAX_CURSOR_RESTARTS {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!(
                        "view {view_name} cursor moved across {MAX_CURSOR_RESTARTS} restart(s); refusing truncated partial snapshot"
                    ),
                }));
            }
            return Ok(merged);
        }
    }
    Err(Box::new(CoreError::Protocol {
        detail: format!("view {view_name} pagination exhausted without a consistent snapshot"),
    }))
}

/// Reads all pages of `view_name` with an optional row/byte page budget, merging rows and coverage.
///
/// On live reads (`!first.cached`), any failure on continuation pages `2..N` or exhaustion of
/// `MAX_CURSOR_RESTARTS` returns `Err` instead of a truncated partial snapshot so callers never
/// overwrite complete View state with a partial page.
pub(crate) fn read_full_view_paged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
) -> Result<ViewPage, Box<CoreError>> {
    read_full_view_paged_with_scope(
        core,
        view_name,
        subject,
        rows_per_page,
        bytes_per_page,
        ViewContextScope::Default,
    )
}

fn read_full_view_paged_with_scope(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
    initial_scope: ViewContextScope,
) -> Result<ViewPage, Box<CoreError>> {
    let mut prev_scope = initial_scope;
    for attempt in 0..=MAX_CURSOR_RESTARTS {
        let (first, scope) = fetch_single_page_with_scope(
            core,
            view_name,
            subject,
            PageOptions {
                cursor: None,
                rows: rows_per_page,
                bytes: bytes_per_page,
                refresh: false,
                scope: prev_scope,
            },
        )?;
        prev_scope = scope;
        let first_cached = first.cached;
        let (merged, moved) = collect_remaining_pages(
            core,
            view_name,
            subject,
            first,
            rows_per_page,
            bytes_per_page,
            scope,
        )?;
        if !moved {
            return Ok(merged);
        }
        if attempt == MAX_CURSOR_RESTARTS {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!(
                        "view {view_name} cursor moved across {MAX_CURSOR_RESTARTS} restart(s); refusing truncated partial snapshot"
                    ),
                }));
            }
            return Ok(merged);
        }
    }
    Err(Box::new(CoreError::Protocol {
        detail: format!("view {view_name} pagination exhausted without a consistent snapshot"),
    }))
}

fn snapshot_scope(core: &Core, view_name: &str, subject: Option<&str>) -> ViewContextScope {
    if subject.is_none() && supports_all_contexts(view_name) {
        if core.all_contexts() {
            ViewContextScope::AllContexts
        } else {
            ViewContextScope::SingleContextFallback
        }
    } else {
        ViewContextScope::Default
    }
}

/// Completes a `ViewPage` delivered by `StreamListener::on_snapshot` when `continuation` is set.
///
/// On live snapshots, returns `Err` if continuation pagination fails or exhausts restarts so the
/// caller skips applying a truncated partial page.
#[cfg(test)]
pub(crate) fn complete_view_page(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first_page: ViewPage,
) -> Result<ViewPage, Box<CoreError>> {
    if first_page.continuation.is_none() {
        return Ok(first_page);
    }
    let first_cached = first_page.cached;
    let scope = snapshot_scope(core, view_name, subject);
    let (merged, moved) =
        collect_remaining_pages(core, view_name, subject, first_page, None, None, scope)?;
    if moved {
        match read_full_view_paged_with_scope(core, view_name, subject, None, None, scope) {
            Ok(full) => Ok(full),
            Err(err) if !first_cached => Err(err),
            Err(_) => Ok(merged),
        }
    } else {
        Ok(merged)
    }
}

/// Completes a `ViewPage` delivered by `StreamListener::on_snapshot` into a single parsed
/// `MergedViewPage` without re-serialising multi-page JSON payloads.
pub(crate) fn complete_view_page_merged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first_page: ViewPage,
) -> Result<MergedViewPage, Box<CoreError>> {
    if first_page.continuation.is_none() {
        return Ok(MergedViewPage::from_single(first_page));
    }
    let first_cached = first_page.cached;
    let scope = snapshot_scope(core, view_name, subject);
    let (merged, moved) =
        collect_remaining_pages_merged(core, view_name, subject, first_page, None, None, scope)?;
    if moved {
        match read_full_view_merged_with_scope(core, view_name, subject, false, scope) {
            Ok(full) => Ok(full),
            Err(err) if !first_cached => Err(err),
            Err(_) => Ok(merged),
        }
    } else {
        Ok(merged)
    }
}

/// Context scope selected on page 0 and reused across all continuation pages so pagination
/// never switches scopes mid-read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewContextScope {
    Default,
    AllContexts,
    SingleContextFallback,
}

struct PageOptions {
    cursor: Option<String>,
    rows: Option<u32>,
    bytes: Option<u32>,
    refresh: bool,
    scope: ViewContextScope,
}

/// Returns true for Views that support cross-context human overviews (`?all_contexts=1`).
fn supports_all_contexts(view_name: &str) -> bool {
    matches!(view_name, "machines" | "endpoints" | "issues")
}

/// Returns `true` only when `err` indicates `swd` does not support or forbids cross-context
/// reads (`all_contexts=1` / `X-Sw-All-Contexts: 1`). HTTP 5xx and unrelated errors must never
/// silently downgrade to single-context.
fn should_fallback_all_contexts(err: &CoreError) -> bool {
    let CoreError::Refused {
        status,
        reason,
        message,
        body,
        ..
    } = err
    else {
        return false;
    };
    if *status >= 500 {
        return false;
    }
    let mentions_all_contexts = |text: &str| {
        let lower = text.to_ascii_lowercase();
        lower.contains("all_contexts")
            || lower.contains("x-sw-all-contexts")
            || lower.contains("all contexts")
            || lower.contains("cross-context")
    };
    match reason.as_deref() {
        Some("SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN" | "SW_CONTEXT_FORBIDDEN") => true,
        Some("SW_REQUEST_QUERY" | "SW_REQUEST_CONTEXT") => mentions_all_contexts(message),
        None if matches!(*status, 400 | 403) => {
            mentions_all_contexts(message)
                || mentions_all_contexts(body)
                || body.contains("SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN")
                || body.contains("SW_CONTEXT_FORBIDDEN")
        }
        _ => false,
    }
}

fn fetch_single_context_fallback(
    core: &Core,
    view_name: &str,
    opts: PageOptions,
) -> Result<ViewPage, Box<CoreError>> {
    let mut args = HashMap::new();
    if core.all_contexts() {
        // Older swd refusing `X-Sw-All-Contexts`: pass explicit `context=` so
        // `sw-client-core` suppresses the `X-Sw-All-Contexts` header on fallback.
        args.insert(
            "context".to_owned(),
            core.context().unwrap_or_else(|| "default".to_owned()),
        );
    }
    if opts.refresh {
        args.insert("refresh".to_owned(), "true".to_owned());
    }
    if args.is_empty() {
        core.view(view_name.to_owned(), opts.cursor, opts.rows, opts.bytes)
            .map_err(Box::new)
    } else {
        core.view_with(
            view_name.to_owned(),
            args,
            opts.cursor,
            opts.rows,
            opts.bytes,
        )
        .map_err(Box::new)
    }
}

fn fetch_all_contexts_page(
    core: &Core,
    view_name: &str,
    cursor: Option<String>,
    rows: Option<u32>,
    bytes: Option<u32>,
    refresh: bool,
) -> Result<ViewPage, Box<CoreError>> {
    let mut args = HashMap::new();
    if !core.all_contexts() {
        args.insert("all_contexts".to_owned(), "1".to_owned());
    }
    if refresh {
        args.insert("refresh".to_owned(), "true".to_owned());
    }
    if args.is_empty() {
        // Match `core.subscribe` by relying on `X-Sw-All-Contexts: 1` so explicit reads
        // and subscriptions share the exact `::all_contexts` offline SQLite cache key.
        core.view(view_name.to_owned(), cursor, rows, bytes)
            .map_err(Box::new)
    } else {
        core.view_with(view_name.to_owned(), args, cursor, rows, bytes)
            .map_err(Box::new)
    }
}

fn fetch_single_page_with_scope(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    opts: PageOptions,
) -> Result<(ViewPage, ViewContextScope), Box<CoreError>> {
    match subject {
        Some(subj) if opts.refresh => {
            let mut args = HashMap::new();
            args.insert("subject".to_owned(), subj.to_owned());
            args.insert("refresh".to_owned(), "true".to_owned());
            let page = core
                .view_with(
                    view_name.to_owned(),
                    args,
                    opts.cursor,
                    opts.rows,
                    opts.bytes,
                )
                .map_err(Box::new)?;
            Ok((page, ViewContextScope::Default))
        }
        Some(subj) => {
            let page = core
                .view_of(
                    view_name.to_owned(),
                    subj.to_owned(),
                    opts.cursor,
                    opts.rows,
                    opts.bytes,
                )
                .map_err(Box::new)?;
            Ok((page, ViewContextScope::Default))
        }
        None if supports_all_contexts(view_name) => match opts.scope {
            ViewContextScope::SingleContextFallback => {
                let page = fetch_single_context_fallback(core, view_name, opts)?;
                Ok((page, ViewContextScope::SingleContextFallback))
            }
            ViewContextScope::AllContexts => {
                let page = fetch_all_contexts_page(
                    core,
                    view_name,
                    opts.cursor,
                    opts.rows,
                    opts.bytes,
                    opts.refresh,
                )?;
                Ok((page, ViewContextScope::AllContexts))
            }
            ViewContextScope::Default => {
                match fetch_all_contexts_page(
                    core,
                    view_name,
                    opts.cursor.clone(),
                    opts.rows,
                    opts.bytes,
                    opts.refresh,
                ) {
                    Ok(page) => Ok((page, ViewContextScope::AllContexts)),
                    Err(err) if should_fallback_all_contexts(&err) => {
                        let page = fetch_single_context_fallback(core, view_name, opts)?;
                        Ok((page, ViewContextScope::SingleContextFallback))
                    }
                    Err(err) => Err(err),
                }
            }
        },
        None if opts.refresh => {
            let mut args = HashMap::new();
            args.insert("refresh".to_owned(), "true".to_owned());
            let page = core
                .view_with(
                    view_name.to_owned(),
                    args,
                    opts.cursor,
                    opts.rows,
                    opts.bytes,
                )
                .map_err(Box::new)?;
            Ok((page, ViewContextScope::Default))
        }
        None => {
            let page = core
                .view(view_name.to_owned(), opts.cursor, opts.rows, opts.bytes)
                .map_err(Box::new)?;
            Ok((page, ViewContextScope::Default))
        }
    }
}

fn has_uncontinued_live_omissions(value: &Value) -> bool {
    value
        .get("omissions")
        .and_then(|o| o.get("rows"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        > 0
}

fn collect_remaining_pages_merged(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first: ViewPage,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
    initial_scope: ViewContextScope,
) -> Result<(MergedViewPage, bool), Box<CoreError>> {
    if first.continuation.is_none() {
        let first_cached = first.cached;
        let merged = MergedViewPage::from_single(first);
        if !first_cached && has_uncontinued_live_omissions(&merged.value) {
            return Err(Box::new(CoreError::Protocol {
                detail: format!("view {view_name} omitted rows without a continuation cursor"),
            }));
        }
        return Ok((merged, false));
    }
    let expected_cursor = first.cursor.clone();
    let expected_fold = first.fold.clone();
    let first_cached = first.cached;
    let mut next_cursor = first.continuation.clone();
    let mut pages = vec![first];
    let mut seen_cursors = BTreeSet::new();
    let mut cursor_moved = false;
    let mut scope = initial_scope;

    while let Some(cursor) = next_cursor.take() {
        if pages.len() >= MAX_VIEW_PAGES {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!(
                        "view {view_name} exceeded {MAX_VIEW_PAGES}-page limit with continuation remaining"
                    ),
                }));
            }
            break;
        }
        if cursor.is_empty() {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!("view {view_name} returned empty continuation cursor"),
                }));
            }
            break;
        }
        if !seen_cursors.insert(cursor.clone()) {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!("view {view_name} repeated continuation cursor {cursor:?}"),
                }));
            }
            break;
        }
        let (page, next_scope) = match fetch_single_page_with_scope(
            core,
            view_name,
            subject,
            PageOptions {
                cursor: Some(cursor),
                rows: rows_per_page,
                bytes: bytes_per_page,
                refresh: false,
                scope,
            },
        ) {
            Ok(res) => res,
            Err(err) => {
                if !first_cached {
                    return Err(err);
                }
                break;
            }
        };
        scope = next_scope;
        if !first_cached && (page.cached || page.cursor != expected_cursor) {
            cursor_moved = true;
            break;
        }
        if first_cached
            && (!page.cached || page.cursor != expected_cursor || page.fold != expected_fold)
        {
            cursor_moved = !page.cached;
            break;
        }
        let empty_rows = page_row_count(&page) == 0;
        if empty_rows && page.continuation.is_some() {
            if !first_cached {
                return Err(Box::new(CoreError::Protocol {
                    detail: format!(
                        "view {view_name} returned empty continuation page while more pages remain"
                    ),
                }));
            }
            next_cursor = None;
        } else {
            next_cursor = page.continuation.clone();
        }
        if !first_cached
            && next_cursor.is_none()
            && serde_json::from_str::<Value>(&page.body)
                .ok()
                .is_some_and(|v| has_uncontinued_live_omissions(&v))
        {
            return Err(Box::new(CoreError::Protocol {
                detail: format!(
                    "view {view_name} continuation page omitted rows without a continuation cursor"
                ),
            }));
        }
        pages.push(page);
    }

    Ok((merge_view_values(pages), cursor_moved))
}

fn collect_remaining_pages(
    core: &Core,
    view_name: &str,
    subject: Option<&str>,
    first: ViewPage,
    rows_per_page: Option<u32>,
    bytes_per_page: Option<u32>,
    initial_scope: ViewContextScope,
) -> Result<(ViewPage, bool), Box<CoreError>> {
    let (merged, moved) = collect_remaining_pages_merged(
        core,
        view_name,
        subject,
        first,
        rows_per_page,
        bytes_per_page,
        initial_scope,
    )?;
    Ok((merged.to_view_page(), moved))
}

fn page_row_count(page: &ViewPage) -> usize {
    serde_json::from_str::<Value>(&page.body)
        .ok()
        .and_then(|v| v.get("rows").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0)
}

/// Merges a sequence of `ViewPage`s into a single `MergedViewPage`, parsing each page ONCE
/// and never re-serialising multi-page JSON back to a `String`.
#[must_use]
pub(crate) fn merge_view_values(pages: Vec<ViewPage>) -> MergedViewPage {
    if pages.len() <= 1 {
        return pages
            .into_iter()
            .next()
            .map(MergedViewPage::from_single)
            .unwrap_or_else(|| MergedViewPage {
                meta: ViewPageMeta {
                    name: String::new(),
                    cursor: None,
                    fold: None,
                    continuation: None,
                    cached: false,
                    age_ms: 0,
                },
                body_hash: hash_str("{}"),
                value: json!({}),
                raw_body: Some("{}".into()),
            });
    }

    let cached = pages.iter().any(|p| p.cached);
    let age_ms = pages.iter().map(|p| p.age_ms).max().unwrap_or(0);
    let final_continuation = pages.last().and_then(|p| p.continuation.clone());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for p in &pages {
        p.body.hash(&mut hasher);
        0xffu8.hash(&mut hasher);
    }
    let body_hash = hasher.finish();

    let mut pages_iter = pages.into_iter();
    let first = pages_iter.next().unwrap_or(ViewPage {
        name: String::new(),
        body: "{}".into(),
        cursor: None,
        fold: None,
        continuation: None,
        cached: false,
        age_ms: 0,
    });
    let name = first.name;
    let cursor = first.cursor;
    let fold = first.fold;

    let mut base = serde_json::from_str::<Value>(&first.body).unwrap_or_else(|_| json!({}));
    let mut all_rows: Vec<Value> = Vec::new();
    let mut all_coverage: Vec<Value> = Vec::new();
    let mut seen_coverage: BTreeSet<String> = BTreeSet::new();
    let mut all_contradictions: Vec<Value> = Vec::new();
    let mut last_omissions: Option<Value> = None;

    let mut absorb = |val: &mut Value| {
        if let Some(rows) = val.get_mut("rows").and_then(Value::as_array_mut) {
            all_rows.append(rows);
        }
        if let Some(cov) = val.get_mut("coverage").and_then(Value::as_array_mut) {
            for entry in cov.drain(..) {
                let dedup_key = entry.to_string();
                if seen_coverage.insert(dedup_key) {
                    all_coverage.push(entry);
                }
            }
        }
        if let Some(contra) = val.get_mut("contradictions").and_then(Value::as_array_mut) {
            all_contradictions.append(contra);
        }
        if let Some(om) = val.get_mut("omissions").map(Value::take) {
            last_omissions = Some(om);
        }
    };

    absorb(&mut base);
    for page in pages_iter {
        if let Ok(mut val) = serde_json::from_str::<Value>(&page.body) {
            absorb(&mut val);
        }
    }

    if let Some(obj) = base.as_object_mut() {
        obj.insert("rows".into(), Value::Array(all_rows));
        if !all_coverage.is_empty() {
            obj.insert("coverage".into(), Value::Array(all_coverage));
        }
        if !all_contradictions.is_empty() {
            obj.insert("contradictions".into(), Value::Array(all_contradictions));
        }
        if final_continuation.is_none() {
            obj.insert("omissions".into(), json!({ "rows": 0 }));
        } else if let Some(om) = last_omissions {
            obj.insert("omissions".into(), om);
        }
    }

    MergedViewPage {
        meta: ViewPageMeta {
            name,
            cursor,
            fold,
            continuation: final_continuation,
            cached,
            age_ms,
        },
        body_hash,
        value: base,
        raw_body: None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use serde_json::json;
    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    use super::*;
    use crate::backend::{decode, make_core_config};

    fn start_fake_daemon(prefix: &str) -> (tempfile::TempDir, Arc<FakeDaemon>, Arc<Core>) {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture_path = fixture_root.join("client-s1.yaml");
        let fixture = load_client_fixture(fixture_path.display().to_string())
            .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let cfg = make_core_config(sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");
        (dir, fake, core)
    }

    fn provider_row(
        owner: &str,
        source: &str,
        instance: &str,
        kind: &str,
        region: Option<&str>,
    ) -> Value {
        let mut current = json!({
            "instance": instance,
            "kind": kind,
            "health": "ok",
            "primary": instance == "local" && !source.contains('/'),
            "resources": 1,
            "capacity": { "known": false, "memory_mib": 0, "reserved_mib": 0 },
            "cost": null
        });
        if let Some(reg) = region {
            current["data_locality"] = json!({ "residency": reg, "region": reg });
        }
        json!({
            "key": format!("{owner}:{instance}"),
            "owner": owner,
            "source": source,
            "reachable": true,
            "owner_freshness": "current",
            "current": current
        })
    }

    fn machine_row(owner: &str, source: &str, machine: &str, name: &str, provider: &str) -> Value {
        json!({
            "key": format!("res_{owner}_{name}"),
            "owner": owner,
            "source": source,
            "owner_freshness": "current",
            "reachable": true,
            "last_seen": "2026-12-05T10:00:00Z",
            "current": {
                "machine": machine,
                "observed": "running",
                "host": owner,
                "provider_instance": "local",
                "platform": "linux-amd64",
                "fleet": { "name": name, "provider": provider, "state": "running" }
            }
        })
    }

    #[test]
    fn fake_daemon_multi_page_providers_and_machines_decode_without_truncation() {
        let (_dir, fake, core) = start_fake_daemon("sw-pages-");

        // 4 federated providers served across 2 pages (rows=2 per page).
        let providers_body = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000001",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [
                {
                    "source": "providers",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                },
                {
                    "source": "dmn_02mac/providers",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                }
            ],
            "rows": [
                provider_row("dmn_01linux", "providers", "local", "firecracker", Some("local")),
                provider_row("dmn_02mac", "dmn_02mac/providers", "local", "apple", Some("local")),
                provider_row("dmn_01linux", "providers", "boat-us", "boat", Some("us")),
                provider_row("dmn_01linux", "providers", "daytona-eu", "daytona", Some("eu"))
            ],
            "omissions": { "rows": 0 }
        });
        fake.serve_view("providers".into(), None, providers_body.to_string())
            .expect("serve providers");

        // Verify a single page with rows=2 truncates and carries a continuation token.
        let page1 = core
            .view("providers".into(), None, Some(2), None)
            .expect("page 1 providers");
        assert!(
            page1.continuation.is_some(),
            "expected continuation cursor on page 1"
        );
        assert_eq!(decode::decode_providers(&page1).len(), 2);

        // Multi-page reader folds all 4 federated providers across both pages.
        let full_providers_page =
            read_full_view_paged(&core, "providers", None, Some(2), None).expect("full providers");
        assert!(full_providers_page.continuation.is_none());
        let providers = decode::decode_providers(&full_providers_page);
        assert_eq!(providers.len(), 4);
        let keys: BTreeSet<&str> = providers.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys.len(), 4, "federated provider keys must be unique");
        assert!(keys.contains("dmn_01linux:local"));
        assert!(keys.contains("dmn_02mac:local"));
        assert!(keys.contains("dmn_01linux:boat-us"));
        assert!(keys.contains("dmn_01linux:daytona-eu"));

        // 5 federated machines across 3 pages (rows=2) with coverage warning preserved.
        let machines_body = json!({
            "contract_version": 9,
            "view": "machines",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000002",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [
                {
                    "source": "local",
                    "status": "checked",
                    "freshness": "current",
                    "complete": true,
                    "observed_at": "2026-12-05T10:00:00Z",
                    "received_at": "2026-12-05T10:00:00Z"
                },
                {
                    "source": "dmn_03offline",
                    "status": "unavailable",
                    "freshness": "stale",
                    "complete": false,
                    "observed_at": "2026-12-05T09:50:00Z",
                    "received_at": "2026-12-05T09:50:00Z",
                    "detail": "peer offline"
                }
            ],
            "rows": [
                machine_row("dmn_01linux", "local", "firecracker/app", "app", "firecracker"),
                machine_row("dmn_02mac", "dmn_02mac/local", "apple/app", "app", "apple"),
                machine_row("dmn_01linux", "boat-us", "boat/sbx-1", "sbx-1", "boat"),
                machine_row("dmn_02mac", "dmn_02mac/boat-us", "boat/sbx-1", "sbx-1", "boat"),
                machine_row("dmn_01linux", "daytona-eu", "daytona/eu-1", "eu-1", "daytona")
            ],
            "omissions": { "rows": 0 }
        });
        fake.serve_view("machines".into(), None, machines_body.to_string())
            .expect("serve machines");

        let full_machines_page =
            read_full_view_paged(&core, "machines", None, Some(2), None).expect("full machines");
        let machines = decode::decode_machines(&full_machines_page);
        let warnings = decode::decode_machines_coverage(&full_machines_page);
        assert_eq!(
            machines.len(),
            5,
            "all 5 machines across 3 pages must decode"
        );
        assert_eq!(
            warnings.len(),
            1,
            "coverage warnings must be deduplicated across pages"
        );
        assert_eq!(warnings[0].source, "dmn_03offline");

        // Also test default read_full_view (rows=None -> FakeDaemon's 100-row page cap) across 103 rows.
        let many_rows: Vec<Value> = (0..103)
            .map(|i| {
                provider_row(
                    "dmn_01linux",
                    "providers",
                    &format!("inst-{i:03}"),
                    "boat",
                    Some("us"),
                )
            })
            .collect();
        let big_providers = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000003",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 100 },
            "contradictions": [],
            "coverage": [],
            "rows": many_rows,
            "omissions": { "rows": 0 }
        });
        fake.serve_view("providers".into(), None, big_providers.to_string())
            .expect("serve 103 providers");
        let default_full =
            read_full_view(&core, "providers", None).expect("default read_full_view");
        assert_eq!(decode::decode_providers(&default_full).len(), 103);
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test proxy thread injects deterministic page-2 faults in front of FakeDaemon and is joined before exit"
    )]
    fn live_page_two_failure_and_cursor_exhaustion_return_err_not_partial_page() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture_path = fixture_root.join("client-s1.yaml");
        let fixture = load_client_fixture(fixture_path.display().to_string())
            .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-p2err-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let real_sock = dir.path().join("real.sock");
        let proxy_sock = dir.path().join("proxy.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            real_sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");

        let providers_body = json!({
            "contract_version": 9,
            "view": "providers",
            "cursor": "dmn_01linux:1:100",
            "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000010",
            "arguments": {},
            "budget": { "bytes": 16384, "rows": 2 },
            "contradictions": [],
            "coverage": [],
            "rows": [
                provider_row("dmn_01linux", "providers", "local", "firecracker", Some("local")),
                provider_row("dmn_02mac", "dmn_02mac/providers", "local", "apple", Some("local")),
                provider_row("dmn_01linux", "providers", "boat-us", "boat", Some("us")),
                provider_row("dmn_01linux", "providers", "daytona-eu", "daytona", Some("eu"))
            ],
            "omissions": { "rows": 0 }
        });
        fake.serve_view("providers".into(), None, providers_body.to_string())
            .expect("serve providers");

        // mode 0 = fail page 2 (HTTP 500); mode 1 = advance journal before every page 2.
        let mode = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let listener = UnixListener::bind(&proxy_sock).expect("bind proxy socket");
        let proxy_real = real_sock.clone();
        let proxy_fake = fake.clone();
        let proxy_mode = mode.clone();
        let proxy_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("views-page2-fault-proxy".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if proxy_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut client) = incoming else { break };
                    let mut req_bytes = Vec::new();
                    let mut reader = BufReader::new(&client);
                    let mut first_line = String::new();
                    if reader.read_line(&mut first_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    req_bytes.extend_from_slice(first_line.as_bytes());
                    let mut content_len: usize = 0;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                        req_bytes.extend_from_slice(line.as_bytes());
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                    }
                    if content_len > 0 {
                        use std::io::Read;
                        let mut body = vec![0u8; content_len];
                        if reader.read_exact(&mut body).is_ok() {
                            req_bytes.extend_from_slice(&body);
                        }
                    }
                    drop(reader);

                    let is_page2 = first_line.contains("/v1/views/providers")
                        && first_line.contains("cursor=");
                    if is_page2 && proxy_mode.load(Ordering::Acquire) == 0 {
                        let err_body = json!({
                            "contract_version": 9,
                            "error": {
                                "code": "failed",
                                "reason": "SW_PAGE_FAIL",
                                "message": "simulated page 2 failure"
                            }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            err_body.len(),
                            err_body
                        );
                        drop(client.write_all(resp.as_bytes()));
                        continue;
                    }
                    if is_page2 && proxy_mode.load(Ordering::Acquire) == 1 {
                        proxy_fake.advance_journal(1);
                    }
                    if let Ok(mut upstream) = UnixStream::connect(&proxy_real) {
                        drop(upstream.write_all(&req_bytes));
                        drop(std::io::copy(&mut upstream, &mut client));
                    }
                }
            })
            .expect("spawn fault proxy");

        let cfg = make_core_config(proxy_sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");

        // 1) Page-2 fetch error on a live read MUST return Err instead of partial page 1.
        let err = read_full_view_paged(&core, "providers", None, Some(2), None)
            .expect_err("page-2 failure must return Err");
        assert!(
            matches!(*err, CoreError::Refused { .. }),
            "expected Refused error from page-2 failure, got {err:?}"
        );

        // 2) Exhausting MAX_CURSOR_RESTARTS on a live read MUST return Err instead of partial page 1.
        // Seed one operation so FakeDaemon::advance_journal increments the daemon cursor sequence.
        core.submit(
            sw_names::MACHINE_START_V1.into(),
            json!({ "machine": "apple/int-9299" }).to_string(),
            None,
        )
        .expect("seed operation for advance_journal");
        mode.store(1, Ordering::Release);
        let err = read_full_view_paged(&core, "providers", None, Some(2), None)
            .expect_err("exhausted cursor restarts must return Err");
        assert!(
            matches!(*err, CoreError::Protocol { .. }),
            "expected Protocol error after cursor restart exhaustion, got {err:?}"
        );

        // 3) complete_view_page on a live page 1 when the daemon drops before page 2 MUST return Err.
        let page1 = core
            .view("providers".into(), None, Some(2), None)
            .expect("live page 1");
        assert!(!page1.cached && page1.continuation.is_some());
        stop.store(true, Ordering::Release);
        drop(UnixStream::connect(&proxy_sock));
        handle.join().expect("join fault proxy");
        drop(std::fs::remove_file(&proxy_sock));
        fake.stop();
        let err = complete_view_page(&core, "providers", None, page1)
            .expect_err("complete_view_page must return Err when page 2 fails on a live snapshot");
        assert!(
            matches!(*err, CoreError::Unreachable { .. }),
            "expected Unreachable error on dropped page 2, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test unix socket server returns deterministic malformed pagination frames and is joined before exit"
    )]
    fn complete_view_page_merged_rejects_repeated_cursor_empty_continuation_and_page_cap() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let dir = tempfile::Builder::new()
            .prefix("sw-pagerr-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let sock = dir.path().join("mock.sock");
        let store = dir.path().join("desktop-core.db");
        let listener = UnixListener::bind(&sock).expect("bind mock socket");
        // mode 0 = repeated cursor; mode 1 = empty continuation page; mode 2 = endless distinct cursors.
        let mode = Arc::new(AtomicUsize::new(0));
        let page_seq = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let m = mode.clone();
        let seq = page_seq.clone();
        let st = stop.clone();
        let handle = std::thread::Builder::new()
            .name("views-pagination-error-mock".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if st.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut client) = incoming else { break };
                    let mut reader = BufReader::new(&client);
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        continue;
                    }
                    loop {
                        let mut hdr = String::new();
                        if reader.read_line(&mut hdr).unwrap_or(0) == 0
                            || hdr == "\r\n"
                            || hdr == "\n"
                        {
                            break;
                        }
                    }
                    drop(reader);
                    let n = seq.fetch_add(1, Ordering::AcqRel);
                    let (rows, next_cont) = match m.load(Ordering::Acquire) {
                        0 => (vec![json!({"key": "r2", "current": {}})], "cur-repeat".to_owned()),
                        1 => (Vec::<Value>::new(), "cur-after-empty".to_owned()),
                        _ => (vec![json!({"key": format!("r{n}"), "current": {}})], format!("cur-{n}")),
                    };
                    let body = json!({
                        "contract_version": 9,
                        "view": "providers",
                        "cursor": "dmn_01linux:1:100",
                        "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000099",
                        "arguments": {},
                        "budget": { "bytes": 16384, "rows": 1 },
                        "contradictions": [],
                        "coverage": [],
                        "rows": rows,
                        "omissions": { "rows": 1, "continuation": next_cont }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    drop(client.write_all(resp.as_bytes()));
                }
            })
            .expect("spawn mock server");

        let cfg = make_core_config(sock.display().to_string(), &store);
        let core = Core::new(cfg).expect("open core");

        let make_first = |cont: &str| ViewPage {
            name: "providers".into(),
            body: json!({
                "contract_version": 9,
                "view": "providers",
                "cursor": "dmn_01linux:1:100",
                "fold": "sha256:0000000000000000000000000000000000000000000000000000000000000099",
                "rows": [{"key": "r1", "current": {}}],
                "omissions": { "rows": 1, "continuation": cont }
            })
            .to_string(),
            cursor: Some("dmn_01linux:1:100".into()),
            fold: Some(
                "sha256:0000000000000000000000000000000000000000000000000000000000000099".into(),
            ),
            continuation: Some(cont.into()),
            cached: false,
            age_ms: 0,
        };

        // 1) Repeated continuation cursor must return Protocol error.
        mode.store(0, Ordering::Release);
        let err = complete_view_page_merged(&core, "providers", None, make_first("cur-repeat"))
            .expect_err("repeated cursor must fail");
        assert!(
            matches!(*err, CoreError::Protocol { ref detail } if detail.contains("repeated")),
            "expected repeated cursor Protocol error, got {err:?}"
        );

        // 2) Empty continuation page while continuation remains must return Protocol error.
        mode.store(1, Ordering::Release);
        let err = complete_view_page_merged(&core, "providers", None, make_first("cur-empty"))
            .expect_err("empty continuation page must fail");
        assert!(
            matches!(*err, CoreError::Protocol { ref detail } if detail.contains("empty continuation")),
            "expected empty continuation Protocol error, got {err:?}"
        );

        // 3) Hitting MAX_VIEW_PAGES with remaining continuation must return Protocol error.
        mode.store(2, Ordering::Release);
        page_seq.store(1, Ordering::Release);
        let err = complete_view_page_merged(&core, "providers", None, make_first("cur-start"))
            .expect_err("page-cap truncation must fail");
        assert!(
            matches!(*err, CoreError::Protocol { ref detail } if detail.contains("page limit")),
            "expected page-limit Protocol error, got {err:?}"
        );

        stop.store(true, Ordering::Release);
        drop(std::os::unix::net::UnixStream::connect(&sock));
        handle.join().expect("join mock server");
    }

    #[test]
    fn shell_and_deferred_views_partition_live_view_names() {
        let shell: BTreeSet<&str> = SHELL_LIVE_VIEW_NAMES.iter().copied().collect();
        let deferred: BTreeSet<&str> = DEFERRED_VIEW_NAMES.iter().copied().collect();
        let all: BTreeSet<&str> = LIVE_VIEW_NAMES.iter().copied().collect();

        assert!(
            shell.is_disjoint(&deferred),
            "shell and deferred view sets must be disjoint"
        );
        let union: BTreeSet<&str> = shell.union(&deferred).copied().collect();
        assert_eq!(
            union, all,
            "partition must cover every view in LIVE_VIEW_NAMES"
        );
        assert!(shell.len() <= 8, "shell SSE threads should stay minimal");
        assert!(shell.contains("endpoints"));
        assert!(shell.contains("contexts"));

        // Every startup snapshot view must be a deferred view (never shell-live).
        for &view in &STARTUP_SNAPSHOT_VIEW_NAMES {
            assert!(
                deferred.contains(view),
                "{view} is already shell-live and does not need a startup snapshot"
            );
        }
        assert!(!STARTUP_SNAPSHOT_VIEW_NAMES.contains(&"contexts"));
        assert!(!STARTUP_SNAPSHOT_VIEW_NAMES.contains(&"endpoints"));

        // Every deferred view must be activatable by at least one section.
        let sections = [
            crate::nav::Section::Overview,
            crate::nav::Section::Machines,
            crate::nav::Section::Sharing,
            crate::nav::Section::Vpn,
            crate::nav::Section::Routing,
            crate::nav::Section::Operations,
            crate::nav::Section::Secrets,
            crate::nav::Section::Devices,
            crate::nav::Section::Updates,
            crate::nav::Section::Settings,
        ];
        assert!(section_live_views(crate::nav::Section::Overview).is_empty());
        assert_eq!(
            section_live_views(crate::nav::Section::Vpn),
            &["secrets_providers", "secrets_bindings"]
        );
        assert_eq!(
            section_live_views(crate::nav::Section::Routing),
            &["secrets_providers", "secrets_bindings"]
        );
        assert_eq!(
            section_live_views(crate::nav::Section::Secrets),
            &["secrets_providers", "secrets_bindings"]
        );
        let activatable: BTreeSet<&str> = sections
            .iter()
            .flat_map(|&s| section_live_views(s).iter().copied())
            .collect();
        assert_eq!(
            activatable, deferred,
            "every deferred view must be subscribed when its owning section opens"
        );
    }

    #[test]
    fn multiplexed_subscription_uses_single_stream_and_activates_only_new_views() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = make_core_config(
            dir.path().join("missing.sock").display().to_string(),
            &dir.path().join("store.sqlite"),
        );
        let core = Arc::new(Core::new(cfg).expect("open core"));
        let app = rune::App::new(rune::AppSpec::new(
            "test",
            (640.0, 480.0),
            AppState::default,
            crate::ui::view,
        ));
        let (worker_tx, _worker_rx) = mpsc::channel();
        let view_cache = Arc::new(ViewSnapshotCache::default());
        let seen_batches = Arc::new(Mutex::new(Vec::<Vec<&'static str>>::new()));
        let seen_run = Arc::clone(&seen_batches);
        let controller = Arc::new(ViewRefreshController::new_inner(
            std::time::Duration::from_millis(25),
            None,
            move |_core, batch| {
                seen_run.lock().expect("lock").push(batch);
            },
        ));
        let mut view_sub = None;

        attach_view_sub(
            &core,
            &app.handle(),
            &worker_tx,
            &mut view_sub,
            &view_cache,
            &controller,
        );
        assert!(view_sub.is_some());
        assert_eq!(controller.active_len(), SHELL_LIVE_VIEW_NAMES.len());
        let first_ptr = view_sub.as_ref().map(Arc::as_ptr).expect("sub ptr");

        // Re-attaching while active keeps the exact same single subscription.
        attach_view_sub(
            &core,
            &app.handle(),
            &worker_tx,
            &mut view_sub,
            &view_cache,
            &controller,
        );
        assert_eq!(view_sub.as_ref().map(Arc::as_ptr), Some(first_ptr));

        // Switching to Secrets activates and refreshes only secrets_providers + secrets_bindings.
        let secrets_views = section_live_views(crate::nav::Section::Secrets);
        let added = controller.activate_views(secrets_views, Some(&core));
        assert_eq!(added, vec!["secrets_providers", "secrets_bindings"]);
        assert!(controller.wait_until_idle(std::time::Duration::from_secs(2)));
        assert_eq!(
            *seen_batches.lock().expect("lock"),
            vec![vec!["secrets_bindings", "secrets_providers"]]
        );
        assert!(controller.is_active("secrets_providers"));
        assert!(controller.is_active("secrets_bindings"));

        // Re-activating Secrets neither duplicates active entries nor triggers a redundant read.
        seen_batches.lock().expect("lock").clear();
        assert!(
            controller
                .activate_views(secrets_views, Some(&core))
                .is_empty()
        );
        assert!(seen_batches.lock().expect("lock").is_empty());

        // Startup snapshot helper skips now-active views while keeping unactivated ones.
        let remaining = inactive_startup_snapshot_views(&controller);
        assert!(!remaining.contains(&"secrets_providers"));
        assert!(!remaining.contains(&"secrets_bindings"));
        assert!(remaining.contains(&"daemon"));
        assert!(remaining.contains(&"updates"));

        // Disconnected activation records views without triggering an immediate read.
        let updates_views = section_live_views(crate::nav::Section::Updates);
        assert_eq!(
            controller.activate_views(updates_views, None),
            vec!["updates"]
        );
        assert!(controller.is_active("updates"));
        assert!(seen_batches.lock().expect("lock").is_empty());

        if let Some(sub) = view_sub.take() {
            sub.cancel();
        }
    }

    #[test]
    fn view_refresh_controller_coalesces_bursts_and_fans_out_other_active_views() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = make_core_config(
            dir.path().join("missing.sock").display().to_string(),
            &dir.path().join("store.sqlite"),
        );
        let core = Arc::new(Core::new(cfg).expect("open core"));
        let batches = Arc::new(Mutex::new(Vec::<Vec<&'static str>>::new()));
        let batches_run = Arc::clone(&batches);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let controller = ViewRefreshController::new_inner(
            std::time::Duration::from_millis(25),
            None,
            move |_core, batch| {
                if first.swap(false, std::sync::atomic::Ordering::AcqRel) {
                    entered_tx.send(()).expect("entered");
                    release_rx
                        .lock()
                        .expect("lock")
                        .recv_timeout(std::time::Duration::from_secs(2))
                        .expect("release");
                }
                batches_run.lock().expect("lock").push(batch);
            },
        );

        // First call blocks the worker; burst of 5 calls coalesces into ONE trailing batch.
        controller.enqueue_active(&core);
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("started");
        for _ in 0..5 {
            controller.enqueue_active(&core);
        }
        release_tx.send(()).expect("release");
        assert!(controller.wait_until_idle(std::time::Duration::from_secs(2)));
        let recorded = batches.lock().expect("lock").clone();
        assert_eq!(
            recorded.len(),
            2,
            "burst must coalesce into one trailing pass"
        );
        assert_eq!(recorded[0].len(), SHELL_LIVE_VIEW_NAMES.len());
        assert_eq!(recorded[1].len(), SHELL_LIVE_VIEW_NAMES.len());

        // enqueue_other_active("machines") excludes "machines" and keeps all other active views.
        batches.lock().expect("lock").clear();
        controller.enqueue_other_active(&core, "machines");
        assert!(controller.wait_until_idle(std::time::Duration::from_secs(2)));
        let after_snap = batches.lock().expect("lock");
        assert_eq!(after_snap.len(), 1);
        assert!(!after_snap[0].contains(&"machines"));
        assert_eq!(after_snap[0].len(), SHELL_LIVE_VIEW_NAMES.len() - 1);
    }

    #[test]
    fn view_refresh_controller_reports_refresh_view_on_failed_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = make_core_config(
            dir.path().join("missing.sock").display().to_string(),
            &dir.path().join("store.sqlite"),
        );
        let core = Arc::new(Core::new(cfg).expect("open core"));
        let app = rune::App::new(rune::AppSpec::new(
            "test-refresh-err",
            (640.0, 480.0),
            AppState::default,
            crate::ui::view,
        ));
        let (worker_tx, worker_rx) = mpsc::channel();
        let view_cache = Arc::new(ViewSnapshotCache::default());
        let controller = ViewRefreshController::new(app.handle(), worker_tx, view_cache);

        controller.enqueue_views(&core, vec!["providers", "vpn"]);
        let mut retries = Vec::new();
        for _ in 0..2 {
            match worker_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(BackendCommand::RefreshView { view_name, attempt }) => {
                    assert_eq!(attempt, 0);
                    retries.push(view_name);
                }
                other => panic!("expected RefreshView retry command, got {other:?}"),
            }
        }
        retries.sort();
        assert_eq!(retries, vec!["providers".to_owned(), "vpn".to_owned()]);
    }

    #[test]
    fn live_cursor_orders_scoped_authority_epoch_seq_and_accepts_cross_epoch() {
        let cache = ViewSnapshotCache::default();
        let make_merged = |cursor: &str, body: &str| {
            MergedViewPage::from_single(ViewPage {
                name: "machines".into(),
                body: body.into(),
                cursor: Some(cursor.into()),
                fold: None,
                continuation: None,
                cached: false,
                age_ms: 0,
            })
        };

        // Commit authority:epoch:seq = dmn:1:10.
        let m10 = make_merged("dmn:1:10", r#"{"rows":[{"id":"a"}]}"#);
        let c10 = cache
            .claim("machines", None, None, &m10.meta, m10.body_hash)
            .expect("initial scoped cursor accepted");
        assert!(cache.try_commit(&c10));

        // Strictly older seq within same authority + epoch MUST be rejected.
        let m9 = make_merged("dmn:1:9", r#"{"rows":[{"id":"stale"}]}"#);
        assert!(
            cache
                .claim("machines", None, None, &m9.meta, m9.body_hash)
                .is_none(),
            "older seq within same authority:epoch must be rejected"
        );

        // Newer seq within same authority + epoch MUST be accepted.
        let m12 = make_merged("dmn:1:12", r#"{"rows":[{"id":"b"}]}"#);
        let c12 = cache
            .claim("machines", None, None, &m12.meta, m12.body_hash)
            .expect("newer seq within same authority:epoch accepted");
        assert!(cache.try_commit(&c12));

        // Cross-epoch cursor with lower seq (dmn:2:1 after dmn:1:12) MUST be accepted.
        let m_epoch2 = make_merged("dmn:2:1", r#"{"rows":[{"id":"epoch2"}]}"#);
        let c_epoch2 = cache
            .claim("machines", None, None, &m_epoch2.meta, m_epoch2.body_hash)
            .expect("cross-epoch cursor with reset seq must be accepted");
        assert!(cache.try_commit(&c_epoch2));

        // Different authority with lower seq MUST be accepted.
        let m_other_auth = make_merged("other:1:1", r#"{"rows":[{"id":"other"}]}"#);
        let c_other_auth = cache
            .claim(
                "machines",
                None,
                None,
                &m_other_auth.meta,
                m_other_auth.body_hash,
            )
            .expect("different authority cursor must be accepted");
        assert!(cache.try_commit(&c_other_auth));

        // Plain u64 monotonic ordering still works.
        let plain_cache = ViewSnapshotCache::default();
        let p20 = make_merged("20", r#"{"rows":[{"id":"p20"}]}"#);
        let cp20 = plain_cache
            .claim("machines", None, None, &p20.meta, p20.body_hash)
            .expect("plain cursor accepted");
        assert!(plain_cache.try_commit(&cp20));
        let p19 = make_merged("19", r#"{"rows":[{"id":"p19"}]}"#);
        assert!(
            plain_cache
                .claim("machines", None, None, &p19.meta, p19.body_hash)
                .is_none(),
            "older plain u64 cursor must be rejected"
        );
    }

    #[test]
    fn stale_in_flight_batch_is_fenced_across_clear_pending_and_generation_bump() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = make_core_config(
            dir.path().join("missing.sock").display().to_string(),
            &dir.path().join("store.sqlite"),
        );
        let core = Arc::new(Core::new(cfg).expect("open core"));
        let app = rune::App::new(rune::AppSpec::new(
            "test-stale-batch",
            (640.0, 480.0),
            AppState::default,
            crate::ui::view,
        ));
        let handle = app.handle();
        let view_cache = Arc::new(ViewSnapshotCache::default());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let generation = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let gen_cb = Arc::clone(&generation);
        let reads = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let reads_cb = Arc::clone(&reads);
        let applied = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let applied_cb = Arc::clone(&applied);
        let first_batch = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let controller = Arc::new(ViewRefreshController::new_with_generation(
            std::time::Duration::from_millis(25),
            None,
            generation,
            move |_core, batch, batch_gen| {
                let is_first = first_batch.swap(false, std::sync::atomic::Ordering::AcqRel);
                for view_name in batch {
                    if gen_cb.load(std::sync::atomic::Ordering::Acquire) != batch_gen {
                        return;
                    }
                    reads_cb.lock().expect("lock").push(view_name);
                    if is_first && view_name == "contexts" {
                        entered_tx.send(()).expect("entered");
                        release_rx
                            .lock()
                            .expect("lock")
                            .recv_timeout(std::time::Duration::from_secs(2))
                            .expect("release");
                    }
                    if gen_cb.load(std::sync::atomic::Ordering::Acquire) != batch_gen {
                        return;
                    }
                    applied_cb.lock().expect("lock").push(view_name);
                }
            },
        ));

        controller.enqueue_views(&core, vec!["contexts", "decisions"]);
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("first view entered");

        // Simulate RepairDaemon clearing pending queue and bumping cache epoch mid-batch.
        controller.clear_pending();
        let pre_clear_guard = ApplyGuard {
            expected_epoch: view_cache.current_epoch(),
            generation: Arc::clone(&controller.generation),
            expected_gen: 0,
        };
        view_cache.clear();
        release_tx.send(()).expect("release");
        assert!(controller.wait_until_idle(std::time::Duration::from_secs(2)));
        assert_eq!(
            *reads.lock().expect("lock"),
            vec!["contexts"],
            "subsequent views in stale batch must not even be read after clear_pending"
        );
        assert!(
            applied.lock().expect("lock").is_empty(),
            "in-flight view from stale batch must not apply after clear_pending"
        );

        // Also verify commit-time fencing in app.update_if for a read that already passed pre-check.
        let mut rt = app.headless_runtime((640.0, 480.0), rune::Env::new(true, 1.0));
        let guard_before_bump = controller.guard(&view_cache);
        let merged = MergedViewPage::from_single(ViewPage {
            name: "machines".into(),
            body:
                r#"{"rows":[{"key":"boat/box","current":{"machine":"boat/box","state":"ready"}}]}"#
                    .into(),
            cursor: Some("dmn:1:50".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        });
        // Bump generation (simulating on_snapshot) BEFORE applying stale merged page.
        controller.bump_generation();
        crate::backend::apply_merged_view_cached_guarded(
            &handle,
            "machines",
            None,
            None,
            &merged,
            &view_cache,
            Some(guard_before_bump),
        );
        assert!(!pre_clear_guard.is_current());
        rt.frame(0.0);
        assert!(
            rt.state.machines.is_empty(),
            "stale snapshot must not commit after generation bump"
        );

        // Fresh guard commits normally.
        let fresh_guard = controller.guard(&view_cache);
        crate::backend::apply_merged_view_cached_guarded(
            &handle,
            "machines",
            None,
            None,
            &merged,
            &view_cache,
            Some(fresh_guard),
        );
        rt.frame(0.0);
        assert!(
            !rt.state.machines.is_empty(),
            "fresh snapshot with current guard must commit"
        );
    }

    #[test]
    fn sub_backoff_rate_limits_reattach_and_resets_on_connect_or_repair() {
        let app = rune::App::new(rune::AppSpec::new(
            "test-sub-backoff",
            (640.0, 480.0),
            AppState::scene_overview,
            crate::ui::view,
        ));
        let handle = app.handle();
        let mut rt = app.headless_runtime((640.0, 480.0), rune::Env::new(true, 1.0));
        let (tx, _rx) = mpsc::channel();
        let view_cache = Arc::new(ViewSnapshotCache::default());
        let controller = ViewRefreshController::new(handle, tx, Arc::clone(&view_cache));
        let t0 = crate::backend::worker::now_monotonic();

        assert!(controller.can_attach_sub(t0));
        controller.record_sub_failed(t0);
        assert!(!controller.can_attach_sub(t0));
        assert!(!controller.can_attach_sub(t0 + std::time::Duration::from_millis(500)));
        assert!(controller.can_attach_sub(t0 + std::time::Duration::from_secs(1)));

        // Exponential backoff increases to 2s, 4s, ..., capped at 30s.
        controller.record_sub_failed(t0);
        assert!(!controller.can_attach_sub(t0 + std::time::Duration::from_secs(1)));
        assert!(controller.can_attach_sub(t0 + std::time::Duration::from_secs(2)));

        // Connected or RepairDaemon resets the backoff immediately.
        controller.record_sub_connected();
        assert!(controller.can_attach_sub(t0));

        // Shared snapshot_guard on ViewSnapshotCache is fenced by controller.bump_generation().
        let probe_guard = view_cache.snapshot_guard();
        assert!(probe_guard.is_current());
        controller.bump_generation();
        assert!(
            !probe_guard.is_current(),
            "probe snapshot_guard must observe controller generation bumps from resnapshot/repair"
        );
        rt.frame(0.0);
    }

    #[test]
    fn view_refresh_controller_starts_with_zero_idle_workers_and_exits_cleanly() {
        let controller = ViewRefreshController::new_inner(
            std::time::Duration::from_millis(25),
            None,
            |_core, _batch| {},
        );
        assert_eq!(
            controller.worker.spawn_count(),
            0,
            "ViewRefreshController must not spawn a background thread on boot"
        );
        assert!(!controller.worker.is_running());

        let observer = controller.worker.weak_observer();
        let dir = tempfile::Builder::new()
            .prefix("sw-idle-budget-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let core = Arc::new(
            Core::new(crate::backend::make_core_config(
                dir.path()
                    .join("unused.sock")
                    .to_string_lossy()
                    .into_owned(),
                &dir.path().join("desktop-core.db"),
            ))
            .expect("construct core"),
        );

        controller.enqueue_views(&core, vec!["machines"]);
        assert!(
            controller
                .worker
                .wait_until_idle(std::time::Duration::from_secs(2)),
            "ViewRefreshController worker must exit after idle_exit"
        );
        assert_eq!(controller.worker.spawn_count(), 1);
        assert!(!controller.worker.is_running());

        drop(controller);
        observer.wait_closed_and_idle(std::time::Duration::from_secs(2));
    }

    #[test]
    fn should_fallback_all_contexts_rejects_5xx_and_unrelated_errors() {
        let refused =
            |status: u16, code: &str, reason: Option<&str>, message: &str| CoreError::Refused {
                status,
                code: code.to_owned(),
                reason: reason.map(str::to_owned),
                message: message.to_owned(),
                hint: None,
                body: String::new(),
            };

        // Supported / disallowed cross-context refusals fall back.
        assert!(should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_REQUEST_QUERY"),
            "unknown query argument all_contexts"
        )));
        assert!(should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_REQUEST_CONTEXT"),
            "delegated runs cannot read Views across all contexts"
        )));
        assert!(should_fallback_all_contexts(&refused(
            403,
            "decision-denied",
            Some("SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN"),
            "client device may not read across every Context"
        )));
        assert!(should_fallback_all_contexts(&refused(
            403,
            "decision-denied",
            Some("SW_CONTEXT_FORBIDDEN"),
            "forbidden"
        )));

        // Unrelated 4xx / reasonless errors must NOT silently downgrade.
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_REQUEST_CONTEXT"),
            "bad context selector"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            403,
            "decision-denied",
            Some("SW_FORBIDDEN"),
            "forbidden"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            404,
            "not_found",
            Some("SW_UNSUPPORTED"),
            "unsupported"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            None,
            "bad request"
        )));

        // 5xx and unrelated refusals NEVER fall back.
        assert!(!should_fallback_all_contexts(&refused(
            500,
            "failed",
            Some("SW_INTERNAL"),
            "database locked"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            500,
            "failed",
            Some("SW_REQUEST_QUERY"),
            "server bug"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            502,
            "failed",
            None,
            "bad gateway"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            503,
            "failed",
            None,
            "unavailable"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            401,
            "unauthorized",
            Some("SW_AUTH_REQUIRED"),
            "auth required"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            429,
            "budget_exceeded",
            Some("SW_RATE_LIMITED"),
            "slow down"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_BAD_CURSOR"),
            "invalid cursor"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            None,
            "missing workspace"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            403,
            "decision-denied",
            None,
            "forbidden"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            404,
            "not_found",
            None,
            "view not found"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_REQUEST_QUERY"),
            "unknown field `limit`"
        )));
        assert!(!should_fallback_all_contexts(&refused(
            400,
            "failed",
            Some("SW_BAD_QUERY"),
            "query syntax unsupported in this context"
        )));
        assert!(should_fallback_all_contexts(&refused(
            400,
            "failed",
            None,
            "unknown query parameter: all_contexts"
        )));
        assert!(should_fallback_all_contexts(&CoreError::Refused {
            status: 400,
            code: "failed".to_owned(),
            reason: None,
            message: "swd answered 400".to_owned(),
            hint: None,
            body: r#"{"contract_version":8,"error":{"code":"failed","reason":"SW_REQUEST_QUERY","message":"unknown query parameter all_contexts"}}"#.to_owned(),
        }));
        assert!(!should_fallback_all_contexts(&CoreError::Unreachable {
            socket: "/tmp/x".into(),
            detail: "closed".into(),
        }));
    }

    #[cfg(unix)]
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "mock Unix socket server serves deterministic HTTP responses and is joined before exit"
    )]
    fn all_contexts_fallback_propagates_500_and_keeps_scope_across_continuation_pages() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;

        type SeenRequests = Arc<Mutex<Vec<(String, bool)>>>;

        fn spawn_server(
            sock: &std::path::Path,
            count: usize,
            handler: impl Fn(usize, &str, bool) -> (&'static str, String) + Send + 'static,
        ) -> (SeenRequests, std::thread::JoinHandle<()>) {
            let listener = UnixListener::bind(sock).expect("bind mock swd socket");
            let seen = Arc::new(Mutex::new(Vec::new()));
            let seen_bg = Arc::clone(&seen);
            let handle = std::thread::spawn(move || {
                for idx in 0..count {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).is_err() {
                        break;
                    }
                    let mut has_all_ctx_header = false;
                    let mut header = String::new();
                    loop {
                        header.clear();
                        match reader.read_line(&mut header) {
                            Ok(0) | Err(_) => break,
                            Ok(_) if header == "\r\n" || header == "\n" => break,
                            Ok(_) => {
                                if let Some((k, v)) = header.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("x-sw-all-contexts")
                                    && v.trim() == "1"
                                {
                                    has_all_ctx_header = true;
                                }
                            }
                        }
                    }
                    let target = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    seen_bg
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((target.clone(), has_all_ctx_header));
                    let (status, body) = handler(idx, &target, has_all_ctx_header);
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    drop(stream.write_all(resp.as_bytes()));
                    drop(stream.flush());
                }
            });
            (seen, handle)
        }

        let dir = tempfile::Builder::new()
            .prefix("sw-all-ctx-fallback-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");

        // Case 1: HTTP 500 on ?all_contexts=1 propagates without falling back.
        let sock_500 = dir.path().join("500.sock");
        let store_500 = dir.path().join("500.db");
        let (seen_500, srv_500) = spawn_server(&sock_500, 1, |_idx, _target, _hdr| {
            (
                "500 Internal Server Error",
                json!({
                    "contract_version": 9,
                    "error": {
                        "code": "failed",
                        "reason": "SW_INTERNAL",
                        "message": "internal server error"
                    }
                })
                .to_string(),
            )
        });
        let core_500 = Core::new(crate::backend::make_core_config(
            sock_500.display().to_string(),
            &store_500,
        ))
        .expect("core 500");
        let err = read_full_view_merged(&core_500, "machines", None)
            .expect_err("HTTP 500 must propagate instead of falling back");
        assert!(
            matches!(*err, CoreError::Refused { status: 500, .. }),
            "expected Refused(500), got {err:?}"
        );
        srv_500.join().expect("srv_500 join");
        assert_eq!(
            seen_500
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            vec![("/v1/views/machines?all_contexts=1".to_owned(), false)]
        );

        // Case 2: HTTP 400 SW_REQUEST_QUERY on page 0 falls back; page 2 stays single-context.
        let sock_400 = dir.path().join("400.sock");
        let store_400 = dir.path().join("400.db");
        let fold = "sha256:0000000000000000000000000000000000000000000000000000000000000020";
        let (seen_400, srv_400) = spawn_server(&sock_400, 3, move |_idx, target, _hdr| {
            if target.contains("all_contexts=1") {
                (
                    "400 Bad Request",
                    json!({
                        "contract_version": 9,
                        "error": {
                            "code": "failed",
                            "reason": "SW_REQUEST_QUERY",
                            "message": "unknown query parameter all_contexts"
                        }
                    })
                    .to_string(),
                )
            } else if target.contains("cursor=cur-2") {
                (
                    "200 OK",
                    json!({
                        "contract_version": 9,
                        "view": "machines",
                        "cursor": "dmn_01:1:20",
                        "fold": fold,
                        "arguments": {},
                        "budget": { "bytes": 16384, "rows": 10 },
                        "contradictions": [],
                        "coverage": [],
                        "rows": [{ "key": "m2", "current": { "id": "m2" } }],
                        "omissions": { "rows": 0 }
                    })
                    .to_string(),
                )
            } else {
                (
                    "200 OK",
                    json!({
                        "contract_version": 9,
                        "view": "machines",
                        "cursor": "dmn_01:1:20",
                        "fold": fold,
                        "arguments": {},
                        "budget": { "bytes": 16384, "rows": 10 },
                        "contradictions": [],
                        "coverage": [],
                        "rows": [{ "key": "m1", "current": { "id": "m1" } }],
                        "omissions": { "rows": 1, "continuation": "cur-2" }
                    })
                    .to_string(),
                )
            }
        });
        let core_400 = Core::new(crate::backend::make_core_config(
            sock_400.display().to_string(),
            &store_400,
        ))
        .expect("core 400");
        let merged = read_full_view_merged(&core_400, "machines", None)
            .expect("400 fallback should merge both single-context pages");
        srv_400.join().expect("srv_400 join");
        let rows = merged
            .value
            .get("rows")
            .and_then(Value::as_array)
            .expect("merged rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(
            seen_400
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            vec![
                ("/v1/views/machines?all_contexts=1".to_owned(), false),
                ("/v1/views/machines".to_owned(), false),
                ("/v1/views/machines?cursor=cur-2".to_owned(), false),
            ]
        );

        // Case 3: core.all_contexts() == true with HTTP 403 SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN
        // falls back to explicit context= and keeps that scope on continuation pages.
        let sock_403 = dir.path().join("403.sock");
        let store_403 = dir.path().join("403.db");
        let (seen_403, srv_403) = spawn_server(&sock_403, 3, move |_idx, target, hdr| {
            if hdr {
                (
                    "403 Forbidden",
                    json!({
                        "contract_version": 9,
                        "error": {
                            "code": "decision-denied",
                            "reason": "SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN",
                            "message": "client device may not read across every Context"
                        }
                    })
                    .to_string(),
                )
            } else if target.contains("cursor=cur-2") {
                (
                    "200 OK",
                    json!({
                        "contract_version": 9,
                        "view": "machines",
                        "cursor": "dmn_01:1:30",
                        "fold": fold,
                        "arguments": {},
                        "budget": { "bytes": 16384, "rows": 10 },
                        "contradictions": [],
                        "coverage": [],
                        "rows": [{ "key": "m2", "current": { "id": "m2" } }],
                        "omissions": { "rows": 0 }
                    })
                    .to_string(),
                )
            } else {
                (
                    "200 OK",
                    json!({
                        "contract_version": 9,
                        "view": "machines",
                        "cursor": "dmn_01:1:30",
                        "fold": fold,
                        "arguments": {},
                        "budget": { "bytes": 16384, "rows": 10 },
                        "contradictions": [],
                        "coverage": [],
                        "rows": [{ "key": "m1", "current": { "id": "m1" } }],
                        "omissions": { "rows": 1, "continuation": "cur-2" }
                    })
                    .to_string(),
                )
            }
        });
        let core_403 = Core::new(crate::backend::make_core_config(
            sock_403.display().to_string(),
            &store_403,
        ))
        .expect("core 403");
        core_403
            .set_context(Some("work".to_owned()))
            .expect("set context");
        core_403.set_all_contexts(true);
        let merged_403 = read_full_view_merged(&core_403, "machines", None)
            .expect("403 fallback should merge both context=work pages");
        srv_403.join().expect("srv_403 join");
        assert_eq!(
            merged_403
                .value
                .get("rows")
                .and_then(Value::as_array)
                .expect("rows")
                .len(),
            2
        );
        assert_eq!(
            seen_403
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            vec![
                ("/v1/views/machines".to_owned(), true),
                ("/v1/views/machines?context=work".to_owned(), false),
                (
                    "/v1/views/machines?context=work&cursor=cur-2".to_owned(),
                    false
                ),
            ]
        );

        // Case 4: complete_view_page_merged preserves AllContexts scope on continuation
        // (never silently falling back to single-context and merging mismatched scopes).
        let sock_snap = dir.path().join("snap.sock");
        let store_snap = dir.path().join("snap.db");
        let (seen_snap, srv_snap) = spawn_server(&sock_snap, 1, |_idx, _target, _hdr| {
            (
                "403 Forbidden",
                json!({
                    "contract_version": 9,
                    "error": {
                        "code": "decision-denied",
                        "reason": "SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN",
                        "message": "client device may not read across every Context"
                    }
                })
                .to_string(),
            )
        });
        let core_snap = Core::new(crate::backend::make_core_config(
            sock_snap.display().to_string(),
            &store_snap,
        ))
        .expect("core snap");
        core_snap.set_all_contexts(true);
        let first_snap = ViewPage {
            name: "machines".into(),
            cursor: Some("dmn_01:1:40".into()),
            fold: Some(fold.into()),
            continuation: Some("cur-2".into()),
            cached: false,
            age_ms: 0,
            body: json!({
                "contract_version": 9,
                "view": "machines",
                "cursor": "dmn_01:1:40",
                "fold": fold,
                "arguments": {},
                "budget": { "bytes": 16384, "rows": 10 },
                "contradictions": [],
                "coverage": [],
                "rows": [{ "key": "m1", "current": { "id": "m1" } }],
                "omissions": { "rows": 1, "continuation": "cur-2" }
            })
            .to_string(),
        };
        let err_snap = complete_view_page_merged(&core_snap, "machines", None, first_snap)
            .expect_err(
                "all-context snapshot continuation must not silently mix single-context rows",
            );
        srv_snap.join().expect("srv_snap join");
        assert!(
            matches!(
                &*err_snap,
                CoreError::Refused {
                    status: 403,
                    reason: Some(reason),
                    ..
                } if reason == "SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN"
            ),
            "expected Refused(403, SW_CLIENT_DEVICE_CONTEXT_FORBIDDEN), got {err_snap:?}"
        );
        assert_eq!(
            seen_snap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            vec![("/v1/views/machines?cursor=cur-2".to_owned(), true)]
        );
    }
}

//! Dedicated owned worker thread for `/v1/devices/*` seat RPCs and the in-process zero-copy
//! GPU pinned screen viewer so multi-second Tailscale handshakes never stall the primary
//! `BackendCommand` worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rune::{AppHandle, NativeSurface};
use sw_client_core::Core;

use super::{push_error_detailed, push_notice, worker::now_monotonic};
use crate::errors::format_core_error;
use crate::screen_viewer::ActivePinnedViewer;
use crate::screen_viewer::attempt::Attempt;
use crate::state::AppState;

// The Linux ScreenCast portal gives the host 30 seconds to approve capture.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(35);

// The device API uses CoreConfig::request_timeout_ms per read/write (10 s by
// default), not an overall deadline. Never join a stuck socket or native drop
// on the UI. A timeout is an unknown outcome, not permission to retry.
const URGENT_TIMEOUT: Duration = Duration::from_secs(2);

const MAX_URGENT_IN_FLIGHT: usize = 8;
type Answer = Result<String, String>;
type Job = Box<dyn FnOnce() + Send>;
type Completion = Box<dyn FnOnce(Answer) + Send>;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Request {
    Screen(Option<String>),
    Keyboard,
    Lockdown(bool),
}

struct InFlight {
    deadline: Instant,
    complete: Option<Completion>,
}

type Flights = Arc<Mutex<std::collections::HashMap<Request, InFlight>>>;

// A deadline consumes the callback, never the capacity. Only returning from
// the socket frees a slot, even if all eight requests time out together.
struct UrgentPool {
    calls: mpsc::Sender<Job>,
    wake: mpsc::SyncSender<()>,
    flights: Flights,
    workers: Vec<JoinHandle<()>>,
    supervisor: Option<JoinHandle<()>>,
}

impl UrgentPool {
    #[expect(
        clippy::disallowed_methods,
        reason = "fixed urgent pool exits on channel close, without joining blocked sockets"
    )]
    fn new() -> Self {
        let (calls, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let workers = (0..MAX_URGENT_IN_FLIGHT)
            .filter_map(|_| {
                let rx = rx.clone();
                std::thread::Builder::new()
                    .name("somewhere-urgent-rpc".into())
                    .spawn(move || {
                        loop {
                            let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                            let Ok(job) = job else { break };
                            job();
                        }
                    })
                    .ok()
            })
            .collect();
        let flights = Flights::default();
        let pending = flights.clone();
        let (wake, events) = mpsc::sync_channel(1);
        let supervisor = std::thread::Builder::new()
            .name("somewhere-urgent-deadline".into())
            .spawn(move || Self::supervise(pending, events))
            .ok();
        Self {
            calls,
            wake,
            flights,
            workers,
            supervisor,
        }
    }

    fn supervise(pending: Flights, events: mpsc::Receiver<()>) {
        loop {
            let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
            let next = map
                .values_mut()
                .filter(|f| f.complete.is_some())
                .min_by_key(|f| f.deadline);
            let Some(next) = next else {
                drop(map);
                if events.recv().is_err() {
                    break;
                }
                continue;
            };
            let wait = next.deadline.saturating_duration_since(now_monotonic());
            if wait.is_zero() {
                let callback = next.complete.take();
                drop(map);
                if let Some(done) = callback {
                    done(Err("Device request did not complete within 2 s. Check the daemon before retrying.".into()));
                }
            } else {
                drop(map);
                if events.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Disconnected) {
                    break;
                }
            }
        }
    }

    fn submit(
        &self,
        key: Request,
        call: impl FnOnce() -> Answer + Send + 'static,
        complete: impl FnOnce(Answer) + Send + 'static,
    ) {
        let mut map = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            let expired = existing.complete.is_none();
            drop(map);
            if expired {
                complete(Err(
                    "Previous device request is still running after its deadline.".into(),
                ));
            }
            return;
        }
        if map.len() >= self.workers.len()
            || self.supervisor.as_ref().is_none_or(JoinHandle::is_finished)
        {
            drop(map);
            complete(Err(
                "Urgent device workers are busy or unavailable. Request was not sent.".into(),
            ));
            return;
        }
        map.insert(
            key.clone(),
            InFlight {
                deadline: now_monotonic() + URGENT_TIMEOUT,
                complete: Some(Box::new(complete)),
            },
        );
        drop(map);
        let _wake = self.wake.try_send(());
        let pending = self.flights.clone();
        let request = key.clone();
        let sent = self.calls.send(Box::new(move || {
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call))
                .unwrap_or_else(|_| Err("Urgent device request failed unexpectedly".into()));
            Self::finish(&pending, request, answer);
        }));
        if sent.is_err() {
            Self::finish(
                &self.flights,
                key,
                Err("Urgent device workers unavailable".into()),
            );
        }
    }

    fn finish(flights: &Flights, key: Request, answer: Answer) {
        let entry = flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if let Some(done) = entry.and_then(|f| f.complete) {
            done(answer);
        }
    }
}

// Keep ownership even when a reader outlives the close budget. Revisit
// outstanding readers together so one slow reader cannot block later drops.
type RetireJob = Box<dyn FnMut() -> bool + Send>;

struct Retirement {
    tx: mpsc::Sender<RetireJob>,
    worker: Option<JoinHandle<()>>,
}

impl Retirement {
    #[expect(
        clippy::disallowed_methods,
        reason = "one decoder retirement worker drains until its owner closes the channel"
    )]
    fn new() -> Self {
        let (tx, rx) = mpsc::channel::<RetireJob>();
        let worker = std::thread::Builder::new()
            .name("somewhere-viewer-retirement".into())
            .spawn(move || {
                let mut waiting = Vec::new();
                loop {
                    if waiting.is_empty() {
                        let Ok(job) = rx.recv() else { break };
                        waiting.push(job);
                    } else {
                        std::thread::park_timeout(Duration::from_millis(1));
                    }
                    waiting.extend(rx.try_iter());
                    waiting.retain_mut(|job| !job());
                }
            })
            .ok();
        Self { tx, worker }
    }

    fn enqueue<T: Send + Sync + 'static>(
        &self,
        viewer: Arc<T>,
        ready: fn(&T) -> bool,
        ticket: mpsc::Sender<()>,
    ) {
        let mut viewer = Some(viewer);
        let mut ticket = Some(ticket);
        let deadline = now_monotonic() + Duration::from_millis(100);
        let job = Box::new(move || {
            // Claim ownership atomically: a Weak upgrade can race a strong_count check.
            if let Some(shared) = viewer.take_if(|v| ready(v)) {
                match Arc::try_unwrap(shared) {
                    Ok(owned) => {
                        drop(owned);
                        return true;
                    }
                    Err(shared) => viewer = Some(shared),
                }
            }
            if ticket.is_some() && now_monotonic() >= deadline {
                eprintln!(
                    "Local viewer retirement timed out waiting for readers. Cleanup continues in the background."
                );
                drop(ticket.take());
            }
            false
        });
        if let Err(failed) = self.tx.send(job) {
            // A panicked retirement worker must never move a native join onto the caller.
            eprintln!("Local viewer retirement worker stopped. Retaining the decoder until exit.");
            std::mem::forget(failed.0);
        }
    }
}

type Shutdown = Box<dyn FnOnce(&Retirement, mpsc::Sender<()>) + Send>;

struct ActiveView {
    attempt: Arc<Attempt>,
    peer: String,
    sid: String,
    shutdown: Shutdown,
}

impl ActiveView {
    fn new(attempt: Arc<Attempt>, viewer: Arc<ActivePinnedViewer>) -> Self {
        Self {
            attempt,
            peer: viewer.peer_daemon().to_owned(),
            sid: viewer.session_id().to_owned(),
            shutdown: Box::new(move |retirement, drain| {
                viewer.shutdown();
                retirement.enqueue(viewer, ActivePinnedViewer::handle_idle, drain);
            }),
        }
    }
}

#[derive(Default)]
struct Slots {
    pending: Option<(String, Weak<Attempt>, Option<String>)>,
    // Only the serial DeviceWorker can be between grant publication and install.
    stopped_before_install: Option<u64>,
    active: Option<ActiveView>,
    retired_sid: Option<String>,
    draining: Vec<mpsc::Receiver<()>>,
}

/// Shared before either worker queue. The mutex only protects ownership transfers.
/// No calls, viewer drops or Rune updates run with it held.
pub(super) struct Urgent {
    pub(super) app: AppHandle<AppState>,
    pub(super) core: OnceLock<Arc<Core>>,
    slots: Arc<Mutex<Slots>>,
    pool: UrgentPool,
    retirement: Retirement,
}

impl Drop for Urgent {
    fn drop(&mut self) {
        let view = self.slots().active.take();
        if let Some(view) = view {
            view.attempt.cancel();
            (view.shutdown)(&self.retirement, self.drain_ticket());
        }
    }
}

impl Urgent {
    pub(super) fn new(app: AppHandle<AppState>) -> Self {
        Self {
            app,
            core: OnceLock::new(),
            slots: Arc::default(),
            pool: UrgentPool::new(),
            retirement: Retirement::new(),
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn register(&self, peer: String, attempt: &Arc<Attempt>) {
        if let Some((_, old, _)) =
            self.slots()
                .pending
                .replace((peer, Arc::downgrade(attempt), None))
            && let Some(old) = old.upgrade()
        {
            old.cancel();
        }
    }

    fn granted(&self, attempt: &Arc<Attempt>, sid: &str) {
        let mut slots = self.slots();
        if let Some((_, owner, granted)) = &mut slots.pending
            && owner.ptr_eq(&Arc::downgrade(attempt))
        {
            *granted = Some(sid.to_owned());
        }
    }

    fn install(&self, view: ActiveView) {
        let mut slots = self.slots();
        slots
            .pending
            .take_if(|(_, a, _)| a.ptr_eq(&Arc::downgrade(&view.attempt)));
        let stopped = slots
            .stopped_before_install
            .take_if(|id| *id == view.attempt.id)
            .is_some()
            || slots.retired_sid.as_deref() == Some(view.sid.as_str());
        if stopped || view.attempt.cancelled() {
            drop(slots);
            if stopped {
                view.attempt.cancel();
                (view.shutdown)(&self.retirement, self.drain_ticket());
            } else {
                self.retire(view, "cancelled");
            }
            return;
        }
        let old = slots.active.replace(view);
        drop(slots);
        if let Some(old) = old {
            self.retire(old, "replaced");
        }
    }

    fn retire(&self, view: ActiveView, reason: &'static str) {
        view.attempt.cancel();
        (view.shutdown)(&self.retirement, self.drain_ticket());
        self.remote_stop(
            Some(view.peer),
            Some(view.sid),
            Some((view.attempt, reason)),
        );
    }

    // The last sender drops when the operation completes or its supervisor
    // times out. Close shares one absolute budget across all retirements.
    fn drain_ticket(&self) -> mpsc::Sender<()> {
        let (ticket, done) = mpsc::channel();
        let mut slots = self.slots();
        slots
            .draining
            .retain(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        slots.draining.push(done);
        ticket
    }

    pub(super) fn drain_until(&self, deadline: Instant) {
        let pending = std::mem::take(&mut self.slots().draining);
        for done in pending {
            if matches!(
                done.recv_timeout(deadline.saturating_duration_since(now_monotonic())),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    }

    fn remote_stop(
        &self,
        peer: Option<String>,
        sid: Option<String>,
        owner: Option<(Arc<Attempt>, &'static str)>,
    ) {
        if sid.is_some() {
            self.slots().retired_sid.clone_from(&sid);
        }
        let core = self.core.get().cloned();
        let app = self.app.clone();
        let ticket = self.drain_ticket();
        let control = self.slots.clone();
        let requested_sid = sid.clone();
        self.pool.submit(
            Request::Screen(sid.clone()),
            move || {
                core.ok_or_else(|| "Local daemon is offline".to_owned())?
                    .devices_screen_stop(peer, sid)
                    .map(|_| String::new())
                    .map_err(|e| format_core_error("Couldn't stop screen sharing", &e).0)
            },
            move |answer| {
                if let Some((attempt, reason)) = owner {
                    attempt.finish(reason, Some(answer.is_ok()));
                }
                if let Err(err) = answer {
                    // A failed host stop must remain retryable after the socket returns.
                    control
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retired_sid
                        .take_if(|sid| Some(&*sid) == requested_sid.as_ref());
                    push_notice(&app, err, true);
                }
                app.update(move |s, _| {
                    Self::finish_stop(s, &control);
                    if let Some(worker) = &s.backend {
                        worker.send(super::BackendCommand::RefreshDeviceSeats);
                    }
                });
                drop(ticket);
            },
        );
    }

    fn finish_stop(s: &mut AppState, control: &Mutex<Slots>) {
        let pending = control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_ref()
            .and_then(|(_, a, _)| a.upgrade());
        if !pending.is_some_and(|a| s.devices.screen_viewer.owns(&a)) {
            s.devices.screen_busy = false;
        }
    }

    pub(super) fn cancel(&self, attempt: &Arc<Attempt>, reason: &'static str) {
        attempt.cancel();
        let mut slots = self.slots();
        if slots
            .pending
            .as_ref()
            .is_some_and(|(_, a, _)| a.ptr_eq(&Arc::downgrade(attempt)))
        {
            slots.pending = None;
        }
        let view = slots.active.take_if(|v| Arc::ptr_eq(&v.attempt, attempt));
        if let Some(view) = &view {
            slots.retired_sid = Some(view.sid.clone());
        }
        drop(slots);
        if let Some(view) = view {
            self.retire(view, reason);
        }
    }

    pub(super) fn stop(&self, peer: Option<String>, sid: Option<String>) {
        let mut slots = self.slots();
        let pending = slots
            .pending
            .take_if(|(p, _, granted)| {
                (sid.is_none() || granted == &sid)
                    && peer.as_ref().is_none_or(|target| target == p.as_str())
            })
            .and_then(|(_, a, _)| a.upgrade());
        if let Some(a) = &pending {
            a.cancel();
            if sid.is_some() {
                slots.stopped_before_install = Some(a.id);
            }
        }
        let view = slots.active.take_if(|v| {
            peer.as_ref().is_none_or(|target| target == &v.peer)
                && sid.as_ref().is_none_or(|target| target == &v.sid)
        });
        let duplicate = sid.is_some() && sid == slots.retired_sid;
        if sid.is_some() {
            slots.retired_sid.clone_from(&sid);
        }
        if let Some(view) = &view {
            slots.retired_sid = Some(view.sid.clone());
        }
        let owner = view.as_ref().map(|v| v.attempt.clone());
        drop(slots);
        if let Some(view) = view {
            self.retire(view, "stop");
        } else if sid.is_some() && !duplicate {
            // A host-side stop has no local viewer. Never broaden it to a peer.
            self.remote_stop(peer, sid, pending.clone().map(|a| (a, "stop")));
        }
        let control = self.slots.clone();
        self.app.update(move |s, tx| {
            let sv = &mut s.devices.screen_viewer;
            if sv
                .attempt
                .as_ref()
                .is_some_and(|a| owner.iter().chain(&pending).any(|o| Arc::ptr_eq(a, o)))
            {
                sv.reset(sv.error.clone());
            }
            if duplicate || !s.devices.screen_viewer.connecting {
                Self::finish_stop(s, &control);
            }
            s.sync_screen_window_transparency(tx);
        });
    }

    pub(super) fn lockdown_rpc(
        &self,
        locked: bool,
        call: impl FnOnce() -> Answer + Send + 'static,
        complete: impl FnOnce(Answer) + Send + 'static,
    ) {
        self.pool.submit(Request::Lockdown(locked), call, complete);
    }

    pub(super) fn lockdown(&self, locked: bool) {
        let core = self.core.get().cloned();
        super::custody::lockdown(self, core.clone(), self.app.clone(), locked);
        if locked {
            self.stop(None, None);
            if let Some(kvm) = core {
                let app = self.app.clone();
                self.remote_stop(None, None, None);
                self.pool.submit(
                    Request::Keyboard,
                    move || kvm.devices_stop(None, None).map_err(|e| e.to_string()),
                    move |result| {
                        app.update(move |s, _| {
                            s.devices.sharing_busy = false;
                            if let Err(err) = result {
                                s.set_error(err);
                            }
                        });
                    },
                );
            }
        }
    }
}

enum DeviceTask {
    Refresh(Arc<Core>),
    Share {
        core: Arc<Core>,
        peer: String,
        edge: String,
    },
    Stop {
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    },
    Focus {
        core: Arc<Core>,
        remote: bool,
    },
    Permission {
        core: Arc<Core>,
        kind: String,
    },
    ScreenStart {
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        attempt: Arc<Attempt>,
    },
    ScreenForceKeyframe,
    ScreenStress(plugged_in_protocol::StressDirective),
    ScreenExportFlightBundle,
    Presleep {
        core: Arc<Core>,
        action: String,
        reason: Option<String>,
    },
    Shutdown,
}

pub(super) struct DeviceWorker {
    pub(super) urgent: Arc<Urgent>,
    pub(super) network: super::network::Observer,
    tx: mpsc::Sender<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DeviceWorker {
    pub(super) fn start(
        app: AppHandle<AppState>,
        surface: Option<NativeSurface>,
        urgent: Arc<Urgent>,
    ) -> Self {
        let network = super::network::Observer::start(app.clone());
        let (tx, rx) = mpsc::channel();
        let refresh_queued = Arc::new(AtomicBool::new(false));
        let control = urgent.clone();
        let rq_thread = Arc::clone(&refresh_queued);
        #[expect(
            clippy::disallowed_methods,
            reason = "DeviceWorker detaches an unfinished RPC on close"
        )]
        let handle = std::thread::Builder::new()
            .name("somewhere-devices-worker".into())
            .spawn(move || run_device_loop(app, surface, rx, rq_thread, control))
            .ok();
        Self {
            urgent,
            network,
            tx,
            refresh_queued,
            handle,
        }
    }

    pub(super) fn enqueue_refresh(&self, core: Arc<Core>) {
        if self
            .refresh_queued
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && self.tx.send(DeviceTask::Refresh(core)).is_err()
        {
            self.refresh_queued.store(false, Ordering::Release);
        }
    }

    pub(super) fn enqueue_share(&self, core: Arc<Core>, peer: String, edge: String) {
        if self
            .tx
            .send(DeviceTask::Share { core, peer, edge })
            .is_err()
        {
            self.urgent
                .app
                .update(|s, _| s.devices.sharing_busy = false);
        }
    }

    pub(super) fn enqueue_stop(
        &self,
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        if self
            .tx
            .send(DeviceTask::Stop {
                core,
                peer,
                session_id,
            })
            .is_err()
        {
            self.urgent
                .app
                .update(|s, _| s.devices.sharing_busy = false);
        }
    }

    pub(super) fn enqueue_focus(&self, core: Arc<Core>, remote: bool) {
        drop(self.tx.send(DeviceTask::Focus { core, remote }));
    }

    pub(super) fn enqueue_permission(&self, core: Arc<Core>, kind: String) {
        drop(self.tx.send(DeviceTask::Permission { core, kind }));
    }

    pub(super) fn enqueue_screen_start(
        &self,
        core: Arc<Core>,
        peer: String,
        peer_label: String,
        attempt: Arc<Attempt>,
    ) {
        if self
            .tx
            .send(DeviceTask::ScreenStart {
                core,
                peer,
                peer_label,
                attempt: attempt.clone(),
            })
            .is_err()
        {
            super::worker::start_unavailable(&self.urgent.app, attempt);
        }
    }

    pub(super) fn enqueue_screen_force_keyframe(&self) {
        drop(self.tx.send(DeviceTask::ScreenForceKeyframe));
    }

    pub(super) fn enqueue_screen_stress(&self, directive: plugged_in_protocol::StressDirective) {
        if self.tx.send(DeviceTask::ScreenStress(directive)).is_err() {
            self.urgent.app.update(|s, _| {
                let _directive = s.devices.screen_viewer.waterfall.stop_stress();
            });
        }
    }

    pub(super) fn enqueue_screen_export_flight_bundle(&self) {
        drop(self.tx.send(DeviceTask::ScreenExportFlightBundle));
    }

    /// Queues a best-effort lifecycle `POST /v1/devices/presleep` (`sleep` / `wake`).
    pub(super) fn enqueue_presleep(&self, core: Arc<Core>, action: &str, reason: &str) {
        self.enqueue_presleep_owned(core, action.to_owned(), Some(reason.to_owned()));
    }

    pub(super) fn enqueue_presleep_owned(
        &self,
        core: Arc<Core>,
        action: String,
        reason: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::Presleep {
            core,
            action,
            reason,
        }));
    }
}

impl Drop for DeviceWorker {
    fn drop(&mut self) {
        self.urgent.stop(None, None);
        drop(self.tx.send(DeviceTask::Shutdown));
        if let Some(handle) = self.handle.take()
            && handle.is_finished()
        {
            drop(handle.join());
        }
    }
}

fn run_device_loop(
    app: AppHandle<AppState>,
    surface: Option<NativeSurface>,
    rx: mpsc::Receiver<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
    urgent: Arc<Urgent>,
) {
    let mut active_viewer = Weak::<ActivePinnedViewer>::new();
    let mut first_frame = None::<(Instant, Arc<Attempt>)>;
    loop {
        if active_viewer.upgrade().is_none_or(|v| v.has_first_frame()) {
            first_frame = None;
        }
        let deadline = first_frame.as_ref().map(|(at, _)| *at);
        let task = if let Some(deadline) = deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(now_monotonic())) {
                Ok(task) => task,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some((_, owner)) = first_frame.take()
                        && active_viewer
                            .upgrade()
                            .is_some_and(|v| !v.has_first_frame())
                        && !owner.cancelled()
                    {
                        let waiting = owner.waiting_message();
                        urgent.cancel(&owner, "first_frame_timeout");
                        app.update(move |state, tx| {
                            let viewer = &mut state.devices.screen_viewer;
                            if viewer
                                .attempt
                                .as_ref()
                                .is_some_and(|a| Arc::ptr_eq(a, &owner))
                            {
                                let message =
                                    format!("Timed out viewing {}. {waiting}", viewer.peer_label);
                                viewer.reset(Some(message.clone()));
                                state.sync_screen_window_transparency(tx);
                                state.devices.screen_busy = false;
                                state.set_error(message);
                            }
                        });
                    }
                    continue;
                }
            }
        } else {
            let Ok(task) = rx.recv() else { break };
            task
        };
        match task {
            DeviceTask::Refresh(core) => {
                refresh_queued.store(false, Ordering::Release);
                refresh_sync(&core, &app);
            }
            DeviceTask::Share { core, peer, edge } => match core.devices_share(peer, edge, true) {
                Ok(raw) => {
                    let msg = extract_message(&raw, "Mouse & keyboard sharing armed");
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, msg, false);
                    refresh_sync(&core, &app);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_error_detailed(&app, format_core_error("Couldn't share mouse", &err));
                    refresh_sync(&core, &app);
                }
            },
            DeviceTask::Stop {
                core,
                peer,
                session_id,
            } => match core.devices_stop(peer, session_id) {
                Ok(raw) => {
                    let msg = extract_message(&raw, "Mouse & keyboard sharing stopped");
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_notice(&app, msg, false);
                    refresh_sync(&core, &app);
                }
                Err(err) => {
                    app.update(|s, _tx| s.devices.sharing_busy = false);
                    push_error_detailed(&app, format_core_error("Couldn't stop sharing", &err));
                    refresh_sync(&core, &app);
                }
            },
            DeviceTask::Focus { core, remote } => match core.devices_focus(remote) {
                Ok(_) => {
                    push_notice(
                        &app,
                        if remote {
                            "Focus routed to remote peer".into()
                        } else {
                            "Focus returned to local seat".into()
                        },
                        false,
                    );
                    refresh_sync(&core, &app);
                }
                Err(err) => {
                    push_error_detailed(&app, format_core_error("Couldn't switch focus", &err));
                }
            },
            DeviceTask::Permission { core, kind } => {
                let is_reveal = kind == "reveal";
                match core.devices_permission(kind) {
                    Ok(_) => {
                        let msg = if is_reveal {
                            "Revealed Plugged-In Agent in Finder".into()
                        } else {
                            "Opened system privacy settings for Plugged-In Agent".into()
                        };
                        push_notice(&app, msg, false);
                        refresh_sync(&core, &app);
                    }
                    Err(err) => push_error_detailed(
                        &app,
                        format_core_error("Couldn't update permission", &err),
                    ),
                }
            }
            DeviceTask::ScreenStart {
                core,
                peer,
                peer_label,
                attempt,
            } => {
                if attempt.cancelled() {
                    attempt.finish("cancelled", None);
                    continue;
                }
                let result = if urgent
                    .retirement
                    .worker
                    .as_ref()
                    .is_none_or(JoinHandle::is_finished)
                {
                    Err("Local viewer retirement worker unavailable".into())
                } else {
                    ActivePinnedViewer::start(
                        &core,
                        &app,
                        surface.clone(),
                        peer,
                        peer_label.clone(),
                        Arc::clone(&attempt),
                        |sid| urgent.granted(&attempt, sid),
                    )
                };
                match result {
                    Ok(viewer) => {
                        let viewer = Arc::new(viewer);
                        active_viewer = Arc::downgrade(&viewer);
                        first_frame =
                            Some((now_monotonic() + FIRST_FRAME_TIMEOUT, attempt.clone()));
                        urgent.install(ActiveView::new(attempt.clone(), viewer));
                        app.update(move |s, _tx| {
                            if s.devices.screen_viewer.owns(&attempt) {
                                s.devices.screen_busy = false;
                                s.set_toast(format!("Screen viewer connecting to {peer_label}"));
                            }
                        });
                    }
                    Err(err) => {
                        attempt.finish(
                            if attempt.cancelled() {
                                "cancelled"
                            } else {
                                "start_failed"
                            },
                            None,
                        );
                        app.update(move |s, tx| {
                            if s.devices.screen_viewer.owns(&attempt) {
                                s.devices.screen_busy = false;
                                s.devices.screen_viewer.reset(Some(err.clone()));
                                s.sync_screen_window_transparency(tx);
                                s.set_error(format!("Screen sharing failed: {err}"));
                            }
                        });
                    }
                }
                refresh_sync(&core, &app);
            }
            DeviceTask::ScreenForceKeyframe => {
                if let Some(viewer) = active_viewer.upgrade() {
                    viewer.force_keyframe();
                    push_notice(&app, "Requested fresh video keyframe".into(), false);
                }
            }
            DeviceTask::ScreenStress(directive) => {
                let sent = active_viewer
                    .upgrade()
                    .is_some_and(|view| view.send_stress(directive));
                if !sent {
                    app.update(|s, _tx| {
                        let _directive = s.devices.screen_viewer.waterfall.stop_stress();
                    });
                    push_notice(
                        &app,
                        "Stress needs a live screen session with its control channel up".into(),
                        true,
                    );
                }
            }
            DeviceTask::ScreenExportFlightBundle => {
                export_flight_bundle(&app, active_viewer.upgrade().as_deref());
            }
            DeviceTask::Presleep {
                core,
                action,
                reason,
            } => presleep_sync(&core, &app, action, reason),
            DeviceTask::Shutdown => break,
        }
    }
}

/// Writes the live viewer's flight-recorder bundle next to the system temp files.
#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): user-requested diagnostics export of a flight-recorder JSON bundle to the temp dir"
)]
fn export_flight_bundle(app: &AppHandle<AppState>, viewer: Option<&ActivePinnedViewer>) {
    let note = match viewer.map(ActivePinnedViewer::export_flight_bundle_json) {
        None => "Flight-recorder export needs a live screen session".to_owned(),
        Some(json) => {
            let path = std::env::temp_dir().join(format!(
                "somewhere-flight-{}.json",
                viewer.map_or("session", ActivePinnedViewer::session_id)
            ));
            match std::fs::write(&path, json) {
                Ok(()) => format!("Flight-recorder bundle saved to {}", path.display()),
                Err(e) => format!("Couldn't save the flight-recorder bundle: {e}"),
            }
        }
    };
    let toast = note.clone();
    app.update(move |s, _tx| s.devices.screen_viewer.waterfall.last_export = Some(note));
    push_notice(app, toast, false);
}

fn extract_message(raw: &str, fallback: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| fallback.to_owned())
}

/// Best-effort presleep: an offline or older `swd` (no `/v1/devices/presleep`) is ignored, so
/// app start and quit never surface an error for it.
fn presleep_sync(core: &Core, app: &AppHandle<AppState>, action: String, reason: Option<String>) {
    let Ok(raw) = core.devices_presleep(action.clone(), reason) else {
        return;
    };
    let draining = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| v.get("draining").and_then(serde_json::Value::as_bool))
        .unwrap_or_else(|| action.eq_ignore_ascii_case("sleep"));
    app.update(move |s, _tx| s.devices.local_draining = draining);
}

fn refresh_sync(core: &Core, app: &AppHandle<AppState>) {
    match core.devices_seats_json() {
        Ok(raw) => {
            // `GET /v1/devices/status` is newer than seats: an older `swd` that refuses it
            // leaves the seats refresh intact and the route fields at their last value.
            let status = core.devices_status_json().ok();
            // `GET /v1/devices/seat/list` is Wave 6: an older `swd` keeps the last grants.
            let seat_list = core.devices_seat_list_json().ok();
            app.update(move |s, _tx| {
                if matches!(s.daemon_status, crate::model::DaemonStatus::Offline) {
                    return;
                }
                s.devices.apply_daemon_seats_json(&raw);
                if let Some(status) = status {
                    s.devices.apply_daemon_status_json(&status);
                }
                if let Some(list) = seat_list {
                    drop(s.devices.custody.apply_seat_list_json(&list));
                }
            });
        }
        Err(err) => {
            let msg = err.to_string();
            let unreachable = matches!(err, sw_client_core::CoreError::Unreachable { .. });
            app.update(move |s, _tx| {
                if unreachable {
                    s.devices.clear_on_daemon_offline(msg);
                } else {
                    s.devices.clear_on_refresh_error(msg);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    use super::*;
    use crate::backend::make_core_config;
    use crate::plugged_in::{DevicesState, PeerNetworkPath};

    use crate::backend::{BackendCommand, BackendHandle, SeatCommand, WorkerOwner};
    use crate::screen_input::ScreenInputSink;

    fn test_backend() -> (BackendHandle, mpsc::Receiver<BackendCommand>) {
        let app = rune::App::new(rune::AppSpec::new(
            "test",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let (tx, rx) = mpsc::channel();
        let owner = WorkerOwner {
            urgent: Arc::new(Urgent::new(app.handle())),
            tx: tx.clone(),
            thread: Mutex::new(None),
            done_rx: Mutex::new(None),
        };
        (
            BackendHandle {
                tx,
                _owner: Arc::new(owner),
            },
            rx,
        )
    }

    fn fake_view(control: &Urgent, sid: &str) -> (Arc<Attempt>, ScreenInputSink) {
        let attempt = Arc::new(Attempt::new("display".into(), true));
        let sink = ScreenInputSink::new();
        let release = sink.clone();
        control.install(ActiveView {
            attempt: attempt.clone(),
            peer: "peer".into(),
            sid: sid.into(),
            shutdown: Box::new(move |_, _| release.release_all_now()),
        });
        (attempt, sink)
    }

    #[cfg(unix)]
    use std::os::unix::net::{UnixListener, UnixStream};

    #[cfg(unix)]
    fn request(listener: &UnixListener, deadline: Instant) -> (UnixStream, String) {
        use std::io::{BufRead, BufReader};
        loop {
            assert!(
                now_monotonic() < deadline,
                "daemon request missed its deadline"
            );
            match listener.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(deadline.saturating_duration_since(now_monotonic())))
                        .unwrap();
                    let mut line = String::new();
                    BufReader::new(&socket).read_line(&mut line).unwrap();
                    return (socket, line);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
                Err(e) => panic!("accept: {e}"),
            }
        }
    }

    #[cfg(unix)]
    fn hung_backend() -> (tempfile::TempDir, UnixListener, BackendHandle) {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let core = Core::new(make_core_config(
            socket.display().to_string(),
            &dir.path().join("db"),
        ))
        .unwrap();
        let (backend, _) = test_backend();
        assert!(backend._owner.urgent.core.set(core).is_ok());
        (dir, listener, backend)
    }

    #[test]
    fn deadline_delivers_once_and_keeps_blocked_socket_in_flight() {
        let pool = UrgentPool::new();
        let (release, wait) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        pool.submit(
            Request::Keyboard,
            move || {
                wait.recv().unwrap();
                Ok(String::new())
            },
            move |answer| tx.send(answer).unwrap(),
        );
        pool.flights
            .lock()
            .unwrap()
            .get_mut(&Request::Keyboard)
            .unwrap()
            .deadline = now_monotonic();
        let _wake = pool.wake.try_send(());
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        assert!(
            pool.flights
                .lock()
                .unwrap()
                .contains_key(&Request::Keyboard)
        );
        let (tx, duplicate) = mpsc::channel();
        pool.submit(
            Request::Keyboard,
            || panic!("duplicate RPC"),
            move |r| tx.send(r).unwrap(),
        );
        assert!(
            duplicate
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("still running")
        );
        release.send(()).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_urgent_burst_is_bounded_and_coalesces_duplicate_calls() {
        let (_dir, listener, backend) = hung_backend();
        let urgent = &backend._owner.urgent;
        let gate = std::sync::Barrier::new(32);
        std::thread::scope(|scope| {
            for i in 0..32 {
                let backend = &backend;
                let gate = &gate;
                scope.spawn(move || {
                    let command = if i % 2 == 0 {
                        BackendCommand::DeviceSeat(SeatCommand::Lockdown { locked: true })
                    } else {
                        BackendCommand::DeviceScreenStop {
                            peer: None,
                            session_id: Some("same".into()),
                        }
                    };
                    gate.wait();
                    let start = now_monotonic();
                    assert!(backend.send(command));
                    assert!(start.elapsed() < Duration::from_millis(50));
                });
            }
        });
        let deadline = now_monotonic() + Duration::from_secs(2);
        let mut held: Vec<_> = (0..4).map(|_| request(&listener, deadline)).collect();
        assert_eq!(urgent.pool.flights.lock().unwrap().len(), 4);
        for i in 0..32 {
            let start = now_monotonic();
            urgent.stop(None, Some(format!("unique-{i}")));
            assert!(start.elapsed() < Duration::from_millis(50));
        }
        held.extend((4..MAX_URGENT_IN_FLIGHT).map(|_| request(&listener, deadline)));
        assert_eq!(
            urgent.pool.flights.lock().unwrap().len(),
            MAX_URGENT_IN_FLIGHT
        );
        assert_eq!(urgent.pool.workers.len(), MAX_URGENT_IN_FLIGHT);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let (tx, rx) = mpsc::channel();
        urgent.pool.submit(
            Request::Screen(Some("overflow".into())),
            || panic!("overloaded"),
            move |r| tx.send(r).unwrap(),
        );
        assert!(rx.try_recv().unwrap().unwrap_err().contains("not sent"));
    }

    #[cfg(unix)]
    #[test]
    fn stop_between_grant_and_install_retires_once_and_preserves_successor() {
        let (_dir, listener, backend) = hung_backend();
        let urgent = &backend._owner.urgent;
        let attempt = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &attempt);
        urgent.granted(&attempt, "s1");
        urgent.stop(Some("peer".into()), Some("s1".into()));
        assert!(attempt.cancelled());
        let (socket, line) = request(&listener, now_monotonic() + Duration::from_secs(2));
        assert!(line.starts_with("POST /v1/devices/screen/stop "));
        drop(socket);
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        let next = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &next);
        let sink = ScreenInputSink::new();
        let release = sink.clone();
        urgent.install(ActiveView {
            attempt,
            peer: "peer".into(),
            sid: "s1".into(),
            shutdown: Box::new(move |_, _| release.release_all_now()),
        });
        assert_eq!(sink.release_all_count(), 1);
        assert!(urgent.slots().active.is_none());
        assert!(
            urgent
                .slots()
                .pending
                .as_ref()
                .unwrap()
                .1
                .ptr_eq(&Arc::downgrade(&next))
        );
        assert!(urgent.pool.flights.lock().unwrap().is_empty());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn host_stop_completion_clears_busy_during_reverse_connection() {
        let (backend, _) = test_backend();
        let urgent = &backend._owner.urgent;
        let mut state = AppState::scene_devices_starting();
        assert!(state.devices.screen_viewer.connecting && state.devices.screen_busy);
        urgent.stop(None, Some("sid-host".into()));
        urgent.drain_until(now_monotonic() + Duration::from_secs(3));
        Urgent::finish_stop(&mut state, &urgent.slots);
        assert!(!state.devices.screen_busy);
        assert!(state.devices.screen_viewer.connecting);
        let owner = state.devices.screen_viewer.attempt.clone().unwrap();
        urgent.register("peer".into(), &owner);
        state.devices.screen_busy = true;
        Urgent::finish_stop(&mut state, &urgent.slots);
        assert!(state.devices.screen_busy);
    }

    #[test]
    fn retirement_worker_owns_final_drop_after_transient_upgrade() {
        struct Probe(mpsc::Sender<String>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0
                    .send(std::thread::current().name().unwrap_or_default().into())
                    .unwrap();
            }
        }
        let (backend, _) = test_backend();
        let urgent = &backend._owner.urgent;
        let (tx, rx) = mpsc::channel();
        let viewer = Arc::new(Probe(tx));
        let weak = Arc::downgrade(&viewer);
        urgent.install(ActiveView {
            attempt: Arc::new(Attempt::new("display".into(), true)),
            peer: "peer".into(),
            sid: "s1".into(),
            shutdown: Box::new(move |retirement, drain| {
                retirement.enqueue(viewer, |_| true, drain)
            }),
        });
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let transient = weak.upgrade().unwrap();
                barrier.wait();
                barrier.wait();
                drop(transient);
            });
            barrier.wait();
            urgent.stop(None, Some("s1".into()));
            barrier.wait();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "somewhere-viewer-retirement"
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_lockdown_still_stops_hosted_screen_without_local_viewer() {
        use std::io::Write;
        let (_dir, listener, backend) = hung_backend();
        assert!(
            backend.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
                locked: true
            }))
        );
        let deadline = now_monotonic() + Duration::from_secs(2);
        let mut lines = Vec::new();
        for _ in 0..3 {
            let (mut socket, line) = request(&listener, deadline);
            socket
                .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            lines.push(line);
        }
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("POST /v1/devices/seat/lockdown "))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("POST /v1/devices/screen/stop "))
        );
    }

    #[cfg(unix)]
    #[test]
    fn b08_urgent_commands_bypass_blocked_refresh_and_backend_queue() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let core = Core::new(make_core_config(
            socket.display().to_string(),
            &dir.path().join("db"),
        ))
        .unwrap();
        let (backend, queue) = test_backend();
        let urgent = &backend._owner.urgent;
        assert!(urgent.core.set(core.clone()).is_ok());
        let devices = DeviceWorker::start(urgent.app.clone(), None, urgent.clone());
        devices.enqueue_refresh(core);
        // Keep the accepted socket open without answering. The actual device
        // worker cannot advance, and nobody is draining the main queue.
        let (blocked, line) = request(&listener, now_monotonic() + Duration::from_secs(3));
        assert!(line.starts_with("GET /v1/devices/seats "));
        let pending = Arc::new(Attempt::new("display".into(), true));
        assert!(backend.send(BackendCommand::DeviceScreenStart {
            peer: "peer".into(),
            peer_label: "Peer".into(),
            attempt: pending.clone()
        }));
        let deadline = now_monotonic() + Duration::from_millis(250);
        assert!(backend.send(BackendCommand::DeviceScreenCancel(pending.clone())));
        assert!(pending.cancelled());
        let (cancelled, input) = fake_view(urgent, "cancelled");
        assert!(backend.send(BackendCommand::DeviceScreenCancel(cancelled.clone())));
        assert!(cancelled.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (first, input) = fake_view(urgent, "first");
        assert!(backend.send(BackendCommand::DeviceScreenStop {
            peer: Some("peer".into()),
            session_id: Some("first".into())
        }));
        assert!(first.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (second, input) = fake_view(urgent, "second");
        let blocked_start = Arc::new(Attempt::new("display".into(), true));
        urgent.register("peer".into(), &blocked_start);
        assert!(
            backend.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
                locked: true
            }))
        );
        assert!(second.cancelled());
        assert!(blocked_start.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let requests: Vec<_> = (0..6).map(|_| request(&listener, deadline)).collect();
        assert!(now_monotonic() < deadline);
        assert_eq!(
            requests
                .iter()
                .filter(|(_, l)| l.starts_with("POST /v1/devices/screen/stop "))
                .count(),
            4
        );
        assert!(
            requests
                .iter()
                .any(|(_, l)| l.starts_with("POST /v1/devices/seat/lockdown "))
        );
        assert!(
            requests
                .iter()
                .any(|(_, l)| l.starts_with("POST /v1/devices/stop "))
        );
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::DeviceScreenStart { .. })
        ));
        assert!(queue.try_recv().is_err());
        drop(devices);
        drop(blocked);
    }

    #[test]
    fn stop_and_disconnect_claim_once_and_leave_successor_live() {
        let (backend, _queue) = test_backend();
        let urgent = &backend._owner.urgent;
        let (old, input) = fake_view(urgent, "old");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                backend.send(BackendCommand::DeviceScreenCancel(old.clone()));
            });
            barrier.wait();
            backend.send(BackendCommand::DeviceScreenStop {
                peer: Some("peer".into()),
                session_id: Some("old".into()),
            });
        });
        assert!(old.cancelled());
        assert_eq!(input.release_all_count(), 1);
        let (new, next_input) = fake_view(urgent, "new");
        backend.send(BackendCommand::DeviceScreenCancel(old));
        backend.send(BackendCommand::DeviceScreenStop {
            peer: Some("peer".into()),
            session_id: Some("old".into()),
        });
        assert!(!new.cancelled());
        assert_eq!(next_input.release_all_count(), 0);
    }

    #[test]
    fn offline_clears_peers_and_reconnect_queues_one_seat_refresh() {
        let (backend, queue) = test_backend();
        let mut state = AppState::scene_devices();
        state.backend = Some(backend);
        assert!(!state.devices.federated_peers.is_empty());
        state
            .devices
            .clear_on_refresh_error("Invalid seats response".into());
        assert!(!state.devices.federated_peers.is_empty());
        crate::backend::daemon_offline(&mut state);
        assert!(state.devices.federated_peers.is_empty());
        crate::backend::daemon_connected(&mut state);
        crate::backend::daemon_connected(&mut state);
        assert!(matches!(
            queue.try_recv(),
            Ok(BackendCommand::RefreshDeviceSeats)
        ));
        assert!(queue.try_recv().is_err());
    }

    #[test]
    fn fake_daemon_status_and_presleep_round_trip_into_devices_state() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-dev-status-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let desk = "dmn_00000000000000000000000002";
        let travel = "dmn_00000000000000000000000003";
        let seats = serde_json::json!({
            "local": { "agent_running": false },
            "peers": [
                { "daemon": desk, "display_name": "Desk", "reachable": true, "readiness": "ready" },
                { "daemon": travel, "display_name": "Travel", "reachable": true, "readiness": "needs_consent" }
            ]
        })
        .to_string();
        let mut st = DevicesState::default();
        st.apply_daemon_seats_json(&seats);
        st.local_draining = true;

        let status = core.devices_status_json().expect("fake devices status");
        st.apply_daemon_status_json(&status);
        assert!(!st.local_draining, "fake local.draining is false");
        let find = |d: &str| {
            st.federated_peers
                .iter()
                .find(|p| p.daemon == d)
                .expect("peer")
                .clone()
        };
        let desk_row = find(desk);
        assert_eq!(desk_row.network_path, PeerNetworkPath::DirectLan);
        assert!(!desk_row.draining);
        assert!(desk_row.remediation_hints.is_empty());
        let travel_row = find(travel);
        assert_eq!(
            travel_row.network_path,
            PeerNetworkPath::TailscaleDerp {
                region: "fra".into()
            }
        );
        assert!(travel_row.draining);
        assert_eq!(travel_row.remediation_hints.len(), 1);
        assert!(
            travel_row.remediation_hints[0]
                .title
                .contains("going to sleep")
        );

        for (action, draining) in [("sleep", true), ("wake", false)] {
            let raw = core
                .devices_presleep(action.into(), Some("desktop-test".into()))
                .expect("fake presleep");
            let v: serde_json::Value = serde_json::from_str(&raw).expect("presleep json");
            assert_eq!(v["action"], action);
            assert_eq!(v["draining"], draining);
        }
        assert!(
            core.devices_presleep("nap".into(), None).is_err(),
            "invalid action refused client-side"
        );
        drop(fake);
    }
}

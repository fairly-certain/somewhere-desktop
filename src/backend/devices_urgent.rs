//! Bounded urgent control lane for screen cancel/stop/lockdown RPCs and lock-free viewer retirement.

use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rune::AppHandle;
use sw_client_core::Core;

use super::{push_notice, worker::now_monotonic};
use crate::errors::format_core_error;
use crate::screen_viewer::ActivePinnedViewer;
use crate::screen_viewer::attempt::Attempt;
use crate::state::AppState;

// The device API uses CoreConfig::request_timeout_ms per read/write (10 s by
// default), not an overall deadline. Never join a stuck socket or native drop
// on the UI. A timeout is an unknown outcome, not permission to retry.
const URGENT_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) const MAX_URGENT_IN_FLIGHT: usize = 8;
pub(super) type Answer = Result<String, String>;
type Job = Box<dyn FnOnce() + Send>;
type Completion = Box<dyn FnOnce(Answer) + Send>;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Request {
    Screen(Option<String>),
    Keyboard,
    Lockdown(bool),
}

pub(super) struct InFlight {
    pub(super) deadline: Instant,
    complete: Option<Completion>,
}

type Flights = Arc<Mutex<std::collections::HashMap<Request, InFlight>>>;

// A deadline consumes the callback, never the capacity. Only returning from
// the socket frees a slot, even if all eight requests time out together.
pub(super) struct UrgentPool {
    calls: mpsc::Sender<Job>,
    pub(super) wake: mpsc::SyncSender<()>,
    pub(super) flights: Flights,
    pub(super) workers: Vec<JoinHandle<()>>,
    supervisor: Option<JoinHandle<()>>,
}

impl UrgentPool {
    #[expect(
        clippy::disallowed_methods,
        reason = "fixed urgent pool exits on channel close, without joining blocked sockets"
    )]
    pub(super) fn new() -> Self {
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

    pub(super) fn submit(
        &self,
        key: Request,
        call: impl FnOnce() -> Answer + Send + 'static,
        complete: impl FnOnce(Answer) + Send + 'static,
    ) {
        self.submit_with_accept(key, || {}, call, complete);
    }

    pub(super) fn submit_with_accept(
        &self,
        key: Request,
        on_accepted: impl FnOnce(),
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
        on_accepted();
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

pub(super) struct Retirement {
    tx: mpsc::Sender<RetireJob>,
    pub(super) worker: Option<JoinHandle<()>>,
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

    pub(super) fn enqueue<T: Send + Sync + 'static>(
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

pub(super) type Shutdown = Box<dyn FnOnce(&Retirement, mpsc::Sender<()>) + Send>;

pub(super) struct ActiveView {
    pub(super) attempt: Arc<Attempt>,
    pub(super) peer: String,
    pub(super) sid: String,
    pub(super) shutdown: Shutdown,
}

impl ActiveView {
    pub(super) fn new(attempt: Arc<Attempt>, viewer: Arc<ActivePinnedViewer>) -> Self {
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
pub(super) struct Slots {
    closing: bool,
    pub(super) pending: Option<(String, Weak<Attempt>, Option<String>)>,
    // Only the serial DeviceWorker can be between grant publication and install.
    stopped_before_install: Option<u64>,
    pub(super) active: Option<ActiveView>,
    retired_sid: Option<String>,
    // Keep diagnostics for recent failed exact stops across a reopen.
    // The daemon owns durable cleanup. This queue never schedules a retry.
    stop_history: std::collections::VecDeque<(String, Arc<Attempt>)>,
    draining: Vec<mpsc::Receiver<()>>,
}

/// Shared before either worker queue. The mutex only protects ownership transfers.
/// No calls, viewer drops or Rune updates run with it held.
pub(super) struct Urgent {
    pub(super) app: AppHandle<AppState>,
    pub(super) core: OnceLock<Arc<Core>>,
    pub(super) screens: OnceLock<super::devices::ScreenQueue>,
    pub(super) screen_barriers: std::sync::atomic::AtomicUsize,
    pub(super) slots: Arc<Mutex<Slots>>,
    pub(super) pool: UrgentPool,
    pub(super) retirement: Retirement,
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
            screens: OnceLock::new(),
            screen_barriers: Default::default(),
            slots: Arc::default(),
            pool: UrgentPool::new(),
            retirement: Retirement::new(),
        }
    }

    pub(super) fn slots(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn close(&self) {
        self.slots().closing = true;
        self.stop(None, None);
    }

    pub(super) fn register(&self, peer: String, attempt: &Arc<Attempt>) -> bool {
        let mut slots = self.slots();
        if slots.closing {
            attempt.cancel();
            return false;
        }
        if let Some((_, old, _)) = slots.pending.replace((peer, Arc::downgrade(attempt), None))
            && let Some(old) = old.upgrade()
        {
            old.cancel();
        }
        true
    }

    pub(super) fn granted(&self, attempt: &Arc<Attempt>, sid: &str) {
        let mut slots = self.slots();
        if let Some((_, owner, granted)) = &mut slots.pending
            && owner.ptr_eq(&Arc::downgrade(attempt))
        {
            *granted = Some(sid.to_owned());
        }
    }

    pub(super) fn install(&self, view: ActiveView) {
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
        let stop_seq = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let owner_for_accept = owner.as_ref().map(|(a, _)| Arc::clone(a));
        let seq_for_accept = Arc::clone(&stop_seq);
        let late_app = app.clone();
        let owner_for_call = owner.as_ref().map(|(a, _)| Arc::clone(a));
        let seq_for_call = Arc::clone(&stop_seq);
        let seq_for_complete = Arc::clone(&stop_seq);
        self.pool.submit_with_accept(
            Request::Screen(sid.clone()),
            move || {
                if let Some(attempt) = &owner_for_accept {
                    seq_for_accept.store(
                        attempt.begin_stop_attempt(),
                        std::sync::atomic::Ordering::Release,
                    );
                }
            },
            move || {
                let seq = seq_for_call.load(std::sync::atomic::Ordering::Acquire);
                let Some(core) = core else {
                    if let Some(attempt) = &owner_for_call
                        && seq != 0
                    {
                        attempt.record_stop_result_for(
                            seq,
                            crate::screen_viewer::attempt::StopConfirmation::Failed(
                                crate::screen_viewer::attempt::StopFailureKind::DaemonOffline,
                            ),
                            true,
                        );
                    }
                    return Err("Local daemon is offline".to_owned());
                };
                let res = core.devices_screen_stop(peer, sid);
                if let Some(attempt) = &owner_for_call
                    && seq != 0
                {
                    let result =
                        crate::screen_viewer::attempt::StopConfirmation::from_core_result(&res);
                    attempt.record_stop_result_for(seq, result, true);
                    // The deadline may already have consumed the only callback.
                    // Refresh seat status without resetting a newer viewer.
                    if attempt.outcome().is_some() && result.is_acknowledged() == Some(true) {
                        late_app.update(|s, _| {
                            if let Some(worker) = &s.backend {
                                worker.send(super::BackendCommand::RefreshDeviceSeats);
                            }
                        });
                    }
                }
                res.map(|_| String::new())
                    .map_err(|e| format_core_error("Couldn't stop screen sharing", &e).0)
            },
            move |answer| {
                let failed_owner = owner.as_ref().map(|(a, _)| Arc::clone(a));
                if let Some((attempt, reason)) = owner {
                    let seq = seq_for_complete.load(std::sync::atomic::Ordering::Acquire);
                    if let Err(err) = &answer
                        && (seq != 0 || attempt.cleanup_state().attempts == 0)
                    {
                        attempt.record_stop_result_for(
                            seq,
                            crate::screen_viewer::attempt::StopConfirmation::Failed(
                                crate::screen_viewer::attempt::StopFailureKind::from_error_message(
                                    err,
                                ),
                            ),
                            false,
                        );
                    }
                    attempt.finish_with_stop(reason, None);
                }
                if let Err(err) = answer
                    && !failed_owner
                        .as_ref()
                        .is_some_and(|a| a.cleanup_state().stop.is_acknowledged() == Some(true))
                {
                    // A failed host stop must remain retryable after the socket returns, and a
                    // subsequent retry must still locate this exact Attempt owner.
                    let mut slots = control.lock().unwrap_or_else(|e| e.into_inner());
                    slots
                        .retired_sid
                        .take_if(|sid| Some(&*sid) == requested_sid.as_ref());
                    if let (Some(sid), Some(attempt)) = (requested_sid.as_ref(), failed_owner) {
                        slots.stop_history.retain(|(saved, _)| saved != sid);
                        if slots.stop_history.len() == MAX_URGENT_IN_FLIGHT {
                            slots.stop_history.pop_front();
                        }
                        slots.stop_history.push_back((sid.clone(), attempt));
                    }
                    drop(slots);
                    push_notice(&app, err, true);
                } else if let Some(sid) = requested_sid.as_ref() {
                    let mut slots = control.lock().unwrap_or_else(|e| e.into_inner());
                    slots.stop_history.retain(|(saved, _)| saved != sid);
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

    pub(super) fn finish_stop(s: &mut AppState, control: &Mutex<Slots>) {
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
        let retry_owner = if view.is_none() && pending.is_none() {
            slots
                .stop_history
                .iter()
                .find(|(saved, _)| Some(saved) == sid.as_ref())
                .map(|(_, a)| Arc::clone(a))
        } else {
            None
        };
        // A timeout leaves the worker running. Its eventual acknowledgement
        // belongs only to this session, even after another view is installed.
        let confirmed = retry_owner
            .as_ref()
            .is_some_and(|a| a.cleanup_state().stop.is_acknowledged() == Some(true));
        let duplicate = confirmed || (sid.is_some() && sid == slots.retired_sid);
        if sid.is_some() && !duplicate {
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
            let stop_owner = pending.clone().or(retry_owner);
            self.remote_stop(peer, sid, stop_owner.map(|a| (a, "stop")));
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

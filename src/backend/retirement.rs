use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use super::worker::now_monotonic;

// Keep ownership even when a reader outlives the close budget. Revisit
// outstanding readers together so one slow reader cannot block later drops.
type RetireJob = Box<dyn FnMut() -> bool + Send>;

struct RetirementInner {
    tx: Option<mpsc::Sender<RetireJob>>,
    worker: Option<JoinHandle<()>>,
}

pub(super) struct Retirement {
    inner: Mutex<RetirementInner>,
}

impl Retirement {
    pub(super) fn new() -> Self {
        Self {
            inner: Mutex::new(RetirementInner {
                tx: None,
                worker: None,
            }),
        }
    }

    pub(crate) fn ensure_started(&self) -> bool {
        self.ensure_tx().is_some()
    }

    #[cfg(test)]
    pub(super) fn has_worker(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker
            .is_some()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "one decoder retirement worker drains until its owner closes the channel"
    )]
    fn ensure_tx(&self) -> Option<mpsc::Sender<RetireJob>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref worker) = inner.worker
            && worker.is_finished()
        {
            return None;
        }
        if let Some(ref tx) = inner.tx {
            return Some(tx.clone());
        }
        let (tx, rx) = mpsc::channel::<RetireJob>();
        // ast-grep-ignore: no-bare-thread-spawn-backend -- home(singleton non-blocking viewer retirement drain thread)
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
            .ok()?;
        inner.worker = Some(worker);
        inner.tx = Some(tx.clone());
        Some(tx)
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
        let job: RetireJob = Box::new(move || {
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
        let Some(tx) = self.ensure_tx() else {
            eprintln!(
                "Local viewer retirement worker unavailable. Retaining the decoder until exit."
            );
            std::mem::forget(job);
            return;
        };
        if let Err(failed) = tx.send(job) {
            // A panicked retirement worker must never move a native join onto the caller.
            eprintln!("Local viewer retirement worker stopped. Retaining the decoder until exit.");
            std::mem::forget(failed.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_spawns_lazily_on_ensure_started_and_enqueue() {
        let retirement = Retirement::new();
        assert!(!retirement.has_worker());
        assert!(retirement.ensure_started());
        assert!(retirement.has_worker());
        let (ticket, done) = mpsc::channel();
        let value = Arc::new(42u8);
        retirement.enqueue(value, |_| true, ticket);
        assert_eq!(
            done.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

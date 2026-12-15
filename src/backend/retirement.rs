use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use super::worker::now_monotonic;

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
    pub(super) fn new() -> Self {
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

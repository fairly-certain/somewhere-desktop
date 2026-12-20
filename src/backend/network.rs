//! A single background reader for owner-only Tailscale observations. A slow
//! LocalAPI must never queue behind, or hold up, focus changes or Stop.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use rune::AppHandle;
use sw_client_core::Core;

use crate::network_setup::Snapshot;
use crate::state::AppState;

pub(super) struct Observer {
    tx: Option<mpsc::SyncSender<Arc<Core>>>,
    handle: Option<JoinHandle<()>>,
}

impl Observer {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        // At most one in flight plus one pending. Results are delivered in
        // order. A click revalidates the plan with a fresh read before submit.
        let (tx, rx) = mpsc::sync_channel::<Arc<Core>>(1);
        #[expect(clippy::disallowed_methods, reason = "owned and joined by Observer")]
        let handle = std::thread::Builder::new()
            .name("somewhere-network-setup".into())
            .spawn(move || {
                while let Ok(core) = rx.recv() {
                    let setup = core
                        .host_tailscale_status_json()
                        .ok()
                        .and_then(|raw| Snapshot::decode(&raw));
                    app.update_if(move |s, _| s.network_setup.observe_changed(setup));
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            handle,
        }
    }

    pub(super) fn check(&self, core: &Arc<Core>) {
        if let Some(tx) = &self.tx {
            drop(tx.try_send(Arc::clone(core)));
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(thread) = self.handle.take() {
            drop(thread.join());
        }
    }
}

//! Serialise read-only device snapshots independently of viewer commands.
use super::{AppHandle, AppState, Arc, Core, mpsc};
use std::sync::atomic::{AtomicU64, Ordering};

// A seats snapshot can wait on several remote peers. Keep at most one
// in flight and one queued, independently of screen startup and watchdogs.
#[derive(Clone)]
pub(super) struct Refresh {
    tx: mpsc::SyncSender<Arc<Core>>,
    generation: Arc<AtomicU64>,
}

impl Refresh {
    pub(super) fn start(app: AppHandle<AppState>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Arc<Core>>(1);
        let generation = Arc::new(AtomicU64::new(0));
        let current = Arc::downgrade(&generation);
        #[expect(
            clippy::disallowed_methods,
            reason = "Device snapshots may outlive shutdown while waiting on a daemon RPC"
        )]
        let worker = std::thread::Builder::new()
            .name("somewhere-device-snapshots".into())
            .spawn(move || {
                while let Ok(core) = rx.recv() {
                    let Some(version) = current.upgrade().map(|g| g.load(Ordering::Acquire)) else {
                        break;
                    };
                    let token = current.clone();
                    refresh_sync(&core, &app, move || {
                        token
                            .upgrade()
                            .is_some_and(|g| g.load(Ordering::Acquire) == version)
                    });
                }
            });
        if let Err(err) = worker {
            eprintln!("Cannot start device snapshot worker: {err}");
        }
        Self { tx, generation }
    }

    pub(super) fn request(&self, core: Arc<Core>) {
        // A pending refresh will read the current generation when it starts.
        let _ = self.tx.try_send(core);
    }

    pub(super) fn after_action(&self, core: Arc<Core>) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.request(core);
    }
}

fn refresh_sync(
    core: &Core,
    app: &AppHandle<AppState>,
    current: impl Fn() -> bool + Send + Sync + 'static,
) {
    match core.devices_seats_json() {
        Ok(raw) => {
            // `GET /v1/devices/status` is newer than seats: an older `swd` that refuses it
            // leaves the seats refresh intact and the route fields at their last value.
            if !current() {
                return;
            }
            let status = core.devices_status_json().ok();
            // `GET /v1/devices/seat/list` is Wave 6: an older `swd` keeps the last grants.
            if !current() {
                return;
            }
            let seat_list = core.devices_seat_list_json().ok();
            app.update(move |s, _tx| {
                if !current() {
                    return;
                }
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
                if !current() {
                    return;
                }
                if unreachable {
                    s.devices.clear_on_daemon_offline(msg);
                } else {
                    s.devices.clear_on_refresh_error(msg);
                }
            });
        }
    }
}

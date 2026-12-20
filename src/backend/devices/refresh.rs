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
        drop(self.tx.try_send(core));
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
            let status = core
                .devices_status_json()
                .ok()
                .and_then(|s| crate::plugged_in::decode_daemon_status_json(&s));
            // `GET /v1/devices/seat/list` is Wave 6: an older `swd` keeps the last grants.
            if !current() {
                return;
            }
            let seat_list = core
                .devices_seat_list_json()
                .ok()
                .and_then(|s| crate::seat_custody::decode_seat_list_json(&s).ok());
            // Decode seats JSON (including SeatDescriptor) off the UI thread.
            let seats = crate::plugged_in::decode_daemon_seats_json(&raw);
            app.update_if(move |s, _tx| {
                if !current() {
                    return false;
                }
                if matches!(s.daemon_status, crate::model::DaemonStatus::Offline) {
                    return false;
                }
                let mut changed = s.devices.apply_daemon_poll_decoded(seats, status);
                if let Some(list) = seat_list {
                    changed |= s.devices.custody.apply_seat_list_decoded(list);
                }
                changed
            });
        }
        Err(err) => {
            let msg = err.to_string();
            let unreachable = matches!(err, sw_client_core::CoreError::Unreachable { .. });
            app.update_if(move |s, _tx| {
                if !current() {
                    return false;
                }
                if unreachable {
                    s.devices.clear_on_daemon_offline_changed(msg)
                } else {
                    s.devices.clear_on_refresh_error_changed(msg)
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unchanged_decoded_device_polls_report_false() {
        let mut devices = crate::plugged_in::DevicesState::default();
        let seats_raw = r#"{
            "local": { "agent_running": false },
            "peers": [{ "daemon": "dmn_1", "display_name": "mac", "reachable": true, "os": "macos" }]
        }"#;
        let status_raw = r#"{
            "local": { "draining": false },
            "peers": [{ "daemon": "dmn_1", "draining": false, "network_path": { "kind": "direct_lan" } }]
        }"#;
        let list_raw = r#"{ "locked": false, "grants": [] }"#;

        let seats = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats");
        assert!(devices.apply_daemon_seats_decoded(seats.clone()));
        assert!(
            !devices.apply_daemon_seats_decoded(seats),
            "identical seats poll must not trigger UI rebuild"
        );

        let status = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status");
        assert!(devices.apply_daemon_status_decoded(status.clone()));
        assert!(
            !devices.apply_daemon_status_decoded(status),
            "identical status poll must not trigger UI rebuild"
        );

        let list = crate::seat_custody::decode_seat_list_json(list_raw).expect("list");
        assert!(
            !devices.custody.apply_seat_list_decoded(list),
            "identical seat list poll must not trigger UI rebuild"
        );
    }

    #[test]
    fn repeated_combined_seats_status_polls_and_malformed_descriptors_report_false() {
        let mut devices = crate::plugged_in::DevicesState::default();
        // Repeated combined poll where seats carries error=null/roles=[] and status overrides them.
        let seats_raw = r#"{
            "local": { "agent_running": true, "descriptor": { "bad": true } },
            "peers": [{ "daemon": "dmn_1", "display_name": "mac", "reachable": true, "roles": [], "os": "macos" }]
        }"#;
        let status_raw = r#"{
            "local": { "draining": false },
            "peers": [{
                "daemon": "dmn_1",
                "reachable": true,
                "roles": ["screen_source"],
                "error": "degraded link",
                "network_path": { "kind": "tailscale_derp", "region": "fra" }
            }]
        }"#;

        let seats1 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats1");
        let status1 = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status1");
        assert!(
            devices.apply_daemon_poll_decoded(Ok(seats1), Some(status1)),
            "first combined poll must report changed"
        );
        let seats2 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats2");
        let status2 = crate::plugged_in::decode_daemon_status_json(status_raw).expect("status2");
        assert!(
            !devices.apply_daemon_poll_decoded(Ok(seats2), Some(status2)),
            "identical repeated combined seats+status poll must not trigger UI rebuild"
        );

        // Repeated malformed descriptor alone (standalone seats apply) must also report false.
        let seats3 = crate::plugged_in::decode_daemon_seats_json(seats_raw).expect("seats3");
        let mut isolated = crate::plugged_in::DevicesState::default();
        assert!(isolated.apply_daemon_seats_decoded(seats3.clone()));
        assert!(
            !isolated.apply_daemon_seats_decoded(seats3),
            "repeated malformed descriptor must not trigger UI rebuild"
        );
    }
}

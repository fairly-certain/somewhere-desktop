//! Dedicated owned worker thread for `/v1/devices/*` seat RPCs and the in-process zero-copy
//! GPU pinned screen viewer so multi-second Tailscale handshakes never stall the primary
//! `BackendCommand` worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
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

struct ActiveView {
    attempt: Arc<Attempt>,
    viewer: ActivePinnedViewer,
    core: Arc<Core>,
    first_frame_deadline: Option<Instant>,
}

impl ActiveView {
    fn stop(self, reason: &'static str) {
        self.viewer.shutdown();
        let result = self.core.devices_screen_stop(
            Some(self.viewer.peer_daemon().to_owned()),
            Some(self.viewer.session_id().to_owned()),
        );
        self.attempt.finish(reason, Some(result.is_ok()));
        if let Err(err) = result {
            eprintln!("[somewhere-desktop] Could not stop remote screen session: {err}");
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
    ScreenCancel(Arc<Attempt>),
    ScreenStop {
        core: Option<Arc<Core>>,
        peer: Option<String>,
        session_id: Option<String>,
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
    pub(super) network: super::network::Observer,
    tx: mpsc::Sender<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DeviceWorker {
    pub(super) fn start(app: AppHandle<AppState>, surface: Option<NativeSurface>) -> Self {
        let network = super::network::Observer::start(app.clone());
        let (tx, rx) = mpsc::channel();
        let refresh_queued = Arc::new(AtomicBool::new(false));
        let rq_thread = Arc::clone(&refresh_queued);
        #[allow(clippy::disallowed_methods)] // owned and joined in DeviceWorker::drop
        let handle = std::thread::Builder::new()
            .name("somewhere-devices-worker".into())
            .spawn(move || run_device_loop(app, surface, rx, rq_thread))
            .ok();
        Self {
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
        drop(self.tx.send(DeviceTask::Share { core, peer, edge }));
    }

    pub(super) fn enqueue_stop(
        &self,
        core: Arc<Core>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::Stop {
            core,
            peer,
            session_id,
        }));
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
        drop(self.tx.send(DeviceTask::ScreenStart {
            core,
            peer,
            peer_label,
            attempt,
        }));
    }

    pub(super) fn enqueue_screen_cancel(&self, attempt: Arc<Attempt>) {
        drop(self.tx.send(DeviceTask::ScreenCancel(attempt)));
    }

    pub(super) fn enqueue_screen_stop(
        &self,
        core: Option<Arc<Core>>,
        peer: Option<String>,
        session_id: Option<String>,
    ) {
        drop(self.tx.send(DeviceTask::ScreenStop {
            core,
            peer,
            session_id,
        }));
    }

    pub(super) fn enqueue_screen_force_keyframe(&self) {
        drop(self.tx.send(DeviceTask::ScreenForceKeyframe));
    }

    pub(super) fn enqueue_screen_stress(&self, directive: plugged_in_protocol::StressDirective) {
        drop(self.tx.send(DeviceTask::ScreenStress(directive)));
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
        drop(self.tx.send(DeviceTask::Shutdown));
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

fn should_stop_local_viewer(
    viewer: &ActivePinnedViewer,
    peer: Option<&str>,
    session_id: Option<&str>,
) -> bool {
    match (peer, session_id) {
        (None, None) => true,
        (_, Some(sid)) => viewer.session_id() == sid,
        (Some(p), None) => viewer.peer_daemon() == p,
    }
}

fn run_device_loop(
    app: AppHandle<AppState>,
    surface: Option<NativeSurface>,
    rx: mpsc::Receiver<DeviceTask>,
    refresh_queued: Arc<AtomicBool>,
) {
    let mut active_viewer: Option<ActiveView> = None;

    loop {
        let deadline = active_viewer.as_mut().and_then(|view| {
            if view.first_frame_deadline.is_some() && view.viewer.has_first_frame() {
                view.first_frame_deadline = None;
            }
            view.first_frame_deadline
        });
        let task = if let Some(deadline) = deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(now_monotonic())) {
                Ok(task) => task,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if active_viewer
                        .as_ref()
                        .is_some_and(|view| !view.viewer.has_first_frame())
                        && let Some(view) = active_viewer.take()
                    {
                        let owner = Arc::clone(&view.attempt);
                        let waiting = view.attempt.waiting_message();
                        app.update(move |state, tx| {
                            let viewer = &mut state.devices.screen_viewer;
                            if viewer.owns(&owner) {
                                let message =
                                    format!("Timed out viewing {}. {waiting}", viewer.peer_label);
                                viewer.reset(Some(message.clone()));
                                state.sync_screen_window_transparency(tx);
                                state.devices.screen_busy = false;
                                state.set_error(message);
                            }
                        });
                        view.stop("first_frame_timeout");
                        if let Some(ref surface) = surface {
                            surface.clear();
                        }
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
                if let Some(prev) = active_viewer.take() {
                    prev.stop("replaced");
                }
                if let Some(ref surf) = surface {
                    surf.clear();
                }
                match ActivePinnedViewer::start(
                    &core,
                    &app,
                    surface.clone(),
                    peer,
                    peer_label.clone(),
                    Arc::clone(&attempt),
                ) {
                    Ok(viewer) => {
                        let view = ActiveView {
                            attempt: Arc::clone(&attempt),
                            viewer,
                            core: Arc::clone(&core),
                            first_frame_deadline: Some(now_monotonic() + FIRST_FRAME_TIMEOUT),
                        };
                        if attempt.cancelled() {
                            view.stop("cancelled");
                            if let Some(ref surf) = surface {
                                surf.clear();
                            }
                            continue;
                        }
                        active_viewer = Some(view);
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
            DeviceTask::ScreenCancel(attempt) => {
                // A queued cancellation can arrive after rollback or after a retry.
                // Never fall back to stopping a peer or a daemon-wide session.
                if active_viewer
                    .as_ref()
                    .is_some_and(|view| Arc::ptr_eq(&view.attempt, &attempt))
                    && let Some(view) = active_viewer.take()
                {
                    view.stop("cancelled");
                    if let Some(ref surf) = surface {
                        surf.clear();
                    }
                }
            }
            DeviceTask::ScreenStop {
                mut core,
                peer,
                session_id,
            } => {
                let mut stop_peer = peer;
                let mut stop_sid = session_id;
                let mut stopped = None;
                let stop_local = active_viewer.as_ref().is_some_and(|v| {
                    should_stop_local_viewer(&v.viewer, stop_peer.as_deref(), stop_sid.as_deref())
                });
                if stop_local && let Some(prev) = active_viewer.take() {
                    if stop_peer.is_none() {
                        stop_peer = Some(prev.viewer.peer_daemon().to_owned());
                    }
                    if stop_sid.is_none() {
                        stop_sid = Some(prev.viewer.session_id().to_owned());
                    }
                    prev.viewer.shutdown();
                    let owner = Arc::clone(&prev.attempt);
                    stopped = Some(Arc::clone(&owner));
                    if core.is_none() {
                        core = Some(Arc::clone(&prev.core));
                    }
                    drop(prev);
                    if let Some(ref surf) = surface {
                        surf.clear();
                    }
                    app.update(move |s, tx| {
                        if !s.devices.screen_viewer.owns(&owner) {
                            return;
                        }
                        let prev_err = s.devices.screen_viewer.error.clone();
                        s.devices.screen_viewer.reset(prev_err);
                        s.sync_screen_window_transparency(tx);
                    });
                }

                if let Some(core) = core {
                    let result = core.devices_screen_stop(stop_peer, stop_sid);
                    if let Some(attempt) = stopped {
                        attempt.finish("stop", Some(result.is_ok()));
                    }
                    match result {
                        Ok(raw) => {
                            let msg = extract_message(&raw, "Screen sharing stopped");
                            app.update(|s, _tx| s.devices.screen_busy = false);
                            push_notice(&app, msg, false);
                            refresh_sync(&core, &app);
                        }
                        Err(err) => {
                            app.update(|s, _tx| s.devices.screen_busy = false);
                            push_error_detailed(
                                &app,
                                format_core_error("Couldn't stop screen sharing", &err),
                            );
                            refresh_sync(&core, &app);
                        }
                    }
                } else {
                    app.update(|s, _tx| s.devices.screen_busy = false);
                    push_notice(&app, "Screen viewer stopped".into(), false);
                }
            }
            DeviceTask::ScreenForceKeyframe => {
                if let Some(ref viewer) = active_viewer {
                    viewer.viewer.force_keyframe();
                    push_notice(&app, "Requested fresh video keyframe".into(), false);
                }
            }
            DeviceTask::ScreenStress(directive) => {
                let sent = active_viewer
                    .as_ref()
                    .is_some_and(|view| view.viewer.send_stress(directive));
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
                export_flight_bundle(&app, active_viewer.as_ref().map(|view| &view.viewer));
            }
            DeviceTask::Presleep {
                core,
                action,
                reason,
            } => presleep_sync(&core, &app, action, reason),
            DeviceTask::Shutdown => break,
        }
    }

    if let Some(viewer) = active_viewer.take() {
        viewer.stop("shutdown");
    }
    if let Some(ref surf) = surface {
        surf.clear();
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
            app.update(move |s, _tx| {
                s.devices.clear_on_refresh_error(msg);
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

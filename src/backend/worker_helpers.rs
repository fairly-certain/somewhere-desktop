//! Offline hygiene and lazy `Core` initialisation helpers for the backend worker.

use std::sync::{Arc, OnceLock, mpsc};

use rune::AppHandle;
use sw_client_core::{Core, CoreConfig, Subscription};

use super::{BackendCommand, daemon_offline, probe_and_refresh, push_notice, repair, views};
use crate::model::DaemonStatus;
use crate::state::AppState;

pub(super) fn sweep_offline(s: &mut AppState) -> bool {
    if !matches!(s.daemon_status, DaemonStatus::Offline) {
        return false;
    }
    if !s.devices.federated_peers.is_empty()
        || s.devices.local_agent_running
        || s.devices.active_session.is_some()
        || s.devices.active_screen_session.is_some()
    {
        daemon_offline(s);
    }
    true
}

pub(super) fn ensure_core(
    config: &CoreConfig,
    core_slot: &OnceLock<Arc<Core>>,
    view_subs: &mut Vec<(&'static str, Arc<Subscription>)>,
    app: &AppHandle<AppState>,
    worker_tx: &mpsc::Sender<BackendCommand>,
) -> Option<Arc<Core>> {
    if let Some(existing) = core_slot.get() {
        views::attach_view_subs(existing, app, worker_tx, view_subs);
        return Some(existing.clone());
    }
    match repair::open_core_with_recovery(config) {
        Ok((core, migrated)) => {
            let host_snap =
                crate::host_config::load_host_config_dir(&crate::host_config::resolve_config_dir());
            if !host_snap.active_context.is_empty() {
                drop(core.set_context(Some(host_snap.active_context)));
            }
            core.set_all_contexts(true);
            if migrated {
                push_notice(
                    app,
                    "Migrated legacy client cache database automatically.".into(),
                    false,
                );
            }
            drop(core_slot.set(core.clone()));
            probe_and_refresh(&core, app);
            views::attach_view_subs(&core, app, worker_tx, view_subs);
            Some(core)
        }
        Err(err) => {
            push_notice(app, format!("Client core init failed: {err}"), true);
            app.update(|s, _tx| {
                daemon_offline(s);
                s.initial_load_pending = false;
                s.refreshing = false;
            });
            None
        }
    }
}

pub(super) fn start_unavailable(
    app: &AppHandle<AppState>,
    attempt: Arc<crate::screen_viewer::attempt::Attempt>,
) {
    attempt.finish(
        if attempt.cancelled() {
            "cancelled"
        } else {
            "offline"
        },
        None,
    );
    app.update(move |s, tx| reset_offline_start(s, tx, &attempt));
}

pub(super) fn reset_offline_start(
    s: &mut AppState,
    tx: &mut rune::Tx,
    attempt: &Arc<crate::screen_viewer::attempt::Attempt>,
) {
    if s.devices.screen_viewer.owns(attempt) {
        s.devices.screen_busy = false;
        s.devices
            .screen_viewer
            .reset(Some("Local daemon is offline".into()));
        s.sync_screen_window_transparency(tx);
    }
}

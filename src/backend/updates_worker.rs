//! The owned self-update thread: detects the install method and cleans up after an earlier
//! update at startup, then downloads, verifies and stages releases, applies a staged one, and
//! drives the coupled "Update Host & Desktop" flow, all without blocking the main worker.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::{Core, HostUpgradeRequest, Outcome};

use super::views;
use crate::state::AppState;
use crate::updater::download::{HttpsFetcher, fetch_release};
use crate::updater::stage::{self, Platform};
use crate::updater::verify::{TrustAnchors, run_tool};
use crate::updater::{CoupledEvent, InstallMethod, SelfUpdatePhase, StagedRelease, fsops};
use crate::updates::{DesktopUpdate, Presence, UPDATES_VIEW, UpdatesState, client_id_path};

/// How long the coupled flow waits for the host upgrade Operation, then for `swd` to return.
const HOST_OP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const HOST_RELOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_secs(1);
/// Progress is pushed to the UI at most once per this many bytes.
const PROGRESS_STEP: u64 = 512 * 1024;

enum Task {
    Stage(DesktopUpdate),
    Apply(StagedRelease),
    Coupled {
        core: Arc<Core>,
        request: HostUpgradeRequest,
    },
    Shutdown,
}

/// The self-update thread, joined on drop.
pub(super) struct UpdateWorker {
    tx: mpsc::Sender<Task>,
    stop_tx: mpsc::Sender<()>,
    handle: Option<JoinHandle<()>>,
}

impl UpdateWorker {
    pub(super) fn start(app: AppHandle<AppState>, store_path: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "owned by UpdateWorker and joined in its Drop"
        )]
        let handle = std::thread::Builder::new()
            .name("somewhere-updater".into())
            .spawn(move || run(&app, &rx, &stop_rx, &store_path))
            .ok();
        Self {
            tx,
            stop_tx,
            handle,
        }
    }

    pub(super) fn stage(&self, update: DesktopUpdate) {
        drop(self.tx.send(Task::Stage(update)));
    }

    pub(super) fn apply(&self, staged: StagedRelease) {
        drop(self.tx.send(Task::Apply(staged)));
    }

    pub(super) fn coupled(&self, core: Arc<Core>, request: HostUpgradeRequest) {
        drop(self.tx.send(Task::Coupled { core, request }));
    }
}

impl Drop for UpdateWorker {
    fn drop(&mut self) {
        let _stopped = self.stop_tx.send(()).is_ok();
        drop(self.tx.send(Task::Shutdown));
        if let Some(handle) = self.handle.take() {
            drop(handle.join());
        }
    }
}

fn run(
    app: &AppHandle<AppState>,
    rx: &mpsc::Receiver<Task>,
    stop: &mpsc::Receiver<()>,
    store: &std::path::Path,
) {
    let install = InstallMethod::current();
    if let Some(platform) = Platform::current() {
        drop(stage::startup_cleanup(&install, platform));
    }
    let shown = install.clone();
    app.update(move |s, _tx| s.updates.self_update.install = shown);
    while let Ok(task) = rx.recv() {
        match task {
            Task::Stage(update) => {
                drop(stage_desktop(app, &install, &update));
            }
            Task::Apply(staged) => apply(app, &staged),
            Task::Coupled { core, request } => coupled(app, &install, &core, request, stop, store),
            Task::Shutdown => break,
        }
    }
}

fn set_phase(app: &AppHandle<AppState>, phase: SelfUpdatePhase) {
    app.update(move |s, _tx| s.updates.self_update.phase = phase);
}

/// Downloads, verifies and stages `update`, reporting each phase to the UI.
fn stage_desktop(
    app: &AppHandle<AppState>,
    install: &InstallMethod,
    update: &DesktopUpdate,
) -> Result<(), String> {
    let version = update.version.clone();
    let result = (|| {
        let platform = Platform::current().ok_or("This platform can't update itself.")?;
        // Held until the release is staged: another launch's cleanup skips this install.
        let lock = stage::lock(install, platform)?;
        let scratch = stage::scratch_dir(install, platform)?;
        set_phase(
            app,
            SelfUpdatePhase::Downloading {
                version: version.clone(),
                bytes_done: 0,
                bytes_total: update.download.size,
            },
        );
        let mut last = 0u64;
        let mut progress = |done: u64, total: Option<u64>| {
            if done >= last + PROGRESS_STEP || total == Some(done) {
                last = done;
                set_phase(
                    app,
                    SelfUpdatePhase::Downloading {
                        version: version.clone(),
                        bytes_done: done,
                        bytes_total: total.or(update.download.size),
                    },
                );
            }
        };
        let staged = fetch_release(
            &HttpsFetcher::new(),
            &update.download,
            &scratch,
            &mut progress,
        )
        .and_then(|fetched| {
            set_phase(
                app,
                SelfUpdatePhase::Verifying {
                    version: version.clone(),
                },
            );
            stage::stage_release(
                install,
                platform,
                &version,
                &fetched,
                &TrustAnchors::pinned(),
                &run_tool,
                &lock,
            )
        });
        drop(fsops::remove_any(&scratch));
        staged
    })();
    match result {
        Ok(staged) => {
            let (v, path) = (staged.version.clone(), staged.staged_path.clone());
            app.update(move |s, _tx| {
                s.updates.self_update.phase = SelfUpdatePhase::Staged {
                    version: v.clone(),
                    staged_path: path,
                };
                s.updates.self_update.staged = Some(staged);
                s.set_toast(format!(
                    "Somewhere Desktop {v} is ready. Restart to update."
                ));
            });
            Ok(())
        }
        Err(error) => {
            let (v, e) = (version, error.clone());
            app.update(move |s, _tx| {
                s.updates.self_update.phase = SelfUpdatePhase::Failed {
                    version: v,
                    error: e.clone(),
                };
                s.set_error(format!("Desktop update failed: {e}"));
            });
            Err(error)
        }
    }
}

/// Flips to the staged release, starts the relaunch helper and quits the app.
fn apply(app: &AppHandle<AppState>, staged: &StagedRelease) {
    set_phase(
        app,
        SelfUpdatePhase::Applying {
            version: staged.version.clone(),
        },
    );
    match stage::apply(staged, std::process::id(), &stage::spawn_detached) {
        Ok(()) => app.quit(),
        Err(error) => {
            let (v, e) = (staged.version.clone(), error);
            app.update(move |s, _tx| {
                s.updates.self_update.phase = SelfUpdatePhase::Failed {
                    version: v,
                    error: e.clone(),
                };
                s.set_error(format!("Couldn't apply the update: {e}"));
            });
        }
    }
}

fn advance(app: &AppHandle<AppState>, event: CoupledEvent) {
    app.update(move |s, _tx| {
        s.updates.self_update.coupled = s.updates.self_update.coupled.advance(event);
    });
}

/// Waits `POLL`; `true` when the worker is shutting down.
fn stopped(stop: &mpsc::Receiver<()>) -> bool {
    !matches!(
        stop.recv_timeout(POLL),
        Err(mpsc::RecvTimeoutError::Timeout)
    )
}

/// `host.upgrade.v1` → wait for the Operation → wait for `swd` on the new release → stage the
/// desktop release the catalogue now offers this client.
fn coupled(
    app: &AppHandle<AppState>,
    install: &InstallMethod,
    core: &Core,
    request: HostUpgradeRequest,
    stop: &mpsc::Receiver<()>,
    store: &std::path::Path,
) {
    let target = request.target_version.trim().to_owned();
    let op_id = match core.submit_host_upgrade(&request, None) {
        Ok(sub) if sub.outcome == Outcome::Accepted => {
            sub.operation.map(|op| op.id).unwrap_or_default()
        }
        Ok(sub) => {
            let msg = sub
                .refusal
                .map_or_else(|| format!("ended with {:?}", sub.outcome), |r| r.message);
            return advance(
                app,
                CoupledEvent::Abort(format!("The host refused the upgrade: {msg}")),
            );
        }
        Err(err) => {
            return advance(
                app,
                CoupledEvent::Abort(format!("Host upgrade failed: {err}")),
            );
        }
    };
    advance(
        app,
        CoupledEvent::HostSubmitted {
            target_version: target.clone(),
            op_id: op_id.clone(),
        },
    );
    // The Operation may not survive `swd`'s restart; an unreadable op is a restart in progress.
    let mut waited = Duration::ZERO;
    while !op_id.is_empty() {
        if let Ok(op) = core.operation(op_id.clone())
            && op.terminal
        {
            let ok = op.state.eq_ignore_ascii_case("succeeded");
            let (error, _, _) = super::decode::decode_operation_details(&op);
            advance(
                app,
                CoupledEvent::HostSettled {
                    succeeded: ok,
                    error: error.map(|(m, _)| m),
                },
            );
            if !ok {
                return;
            }
            break;
        }
        waited += POLL;
        if waited > HOST_OP_TIMEOUT || stopped(stop) {
            return advance(
                app,
                CoupledEvent::Abort("Timed out waiting for the host upgrade.".into()),
            );
        }
    }
    if op_id.is_empty() {
        advance(
            app,
            CoupledEvent::HostSettled {
                succeeded: true,
                error: None,
            },
        );
    }
    let client_id =
        crate::updates::load_or_create_client_id(&client_id_path(store)).unwrap_or_default();
    let mut waited = Duration::ZERO;
    let desktop = loop {
        if let Some(found) = host_reloaded(core, &target, &client_id) {
            break found;
        }
        waited += POLL;
        if waited > HOST_RELOAD_TIMEOUT || stopped(stop) {
            return advance(
                app,
                CoupledEvent::Abort("swd did not come back on the new release.".into()),
            );
        }
    };
    super::updates::refresh(core, app);
    advance(
        app,
        CoupledEvent::HostReloaded {
            desktop_version: desktop.as_ref().map(|d| d.version.clone()),
        },
    );
    if let Some(update) = desktop {
        match stage_desktop(app, install, &update) {
            Ok(()) => advance(app, CoupledEvent::DesktopStaged),
            Err(e) => advance(app, CoupledEvent::DesktopFailed(e)),
        }
    }
}

/// `Some(desktop update)` once `swd` reports `target` (or asks this desktop to reload).
fn host_reloaded(core: &Core, target: &str, client_id: &str) -> Option<Option<DesktopUpdate>> {
    let api = core.probe().ok()?.api_max;
    let page = views::read_full_view(core, UPDATES_VIEW, None).ok()?;
    let mut state = UpdatesState::default();
    state.my_client_id = client_id.to_owned();
    state.presence = Presence::Registered;
    state.apply_page(&page).ok()?;
    let on_target = state
        .host_version()
        .is_some_and(|v| v.trim_start_matches('v') == target.trim_start_matches('v'));
    (on_target || state.reload.is_some()).then(|| state.available_desktop_download(api))
}

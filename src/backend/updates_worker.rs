//! The owned self-update thread: detects the install method and cleans up after an earlier
//! update at startup, then downloads, verifies and stages releases, applies a staged one, and
//! drives the coupled "Update Host & Desktop" flow, all without blocking the main worker.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use rune::AppHandle;
use sw_client_core::{Core, HostUpgradeRequest};

use crate::state::AppState;
use crate::updater::download::{HttpsFetcher, fetch_release};
use crate::updater::stage::{self, Platform};
use crate::updater::verify::{TrustAnchors, run_tool};
use crate::updater::{InstallMethod, SelfUpdatePhase, StagedRelease, fsops};
use crate::updates::DesktopUpdate;

/// Progress is pushed to the UI at most once per this many bytes.
const PROGRESS_STEP: u64 = 512 * 1024;

enum Task {
    Stage(DesktopUpdate),
    Apply(StagedRelease),
    Coupled {
        core: Arc<Core>,
        request: HostUpgradeRequest,
        request_id: u64,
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
    pub(super) fn start(
        app: AppHandle<AppState>,
        store_path: PathBuf,
        view_cache: Arc<super::views::ViewSnapshotCache>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "owned by UpdateWorker and joined in its Drop"
        )]
        let handle = std::thread::Builder::new()
            .name("somewhere-updater".into())
            .spawn(move || run(&app, &rx, &stop_rx, &store_path, &view_cache))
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

    /// Hands the coupled flow to the thread; `false` when the thread has stopped.
    pub(super) fn coupled(
        &self,
        core: Arc<Core>,
        request: HostUpgradeRequest,
        request_id: u64,
    ) -> bool {
        self.tx
            .send(Task::Coupled {
                core,
                request,
                request_id,
            })
            .is_ok()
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
    view_cache: &Arc<super::views::ViewSnapshotCache>,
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
                drop(stage_desktop(app, &install, &update, None));
            }
            Task::Apply(staged) => apply(app, &staged),
            Task::Coupled {
                core,
                request,
                request_id,
            } => super::updates_coupled::run(
                app,
                &install,
                &core,
                &super::updates_coupled::Coupled {
                    request,
                    request_id,
                },
                stop,
                store,
                view_cache,
            ),
            Task::Shutdown => break,
        }
    }
}

fn set_phase(app: &AppHandle<AppState>, phase: SelfUpdatePhase) {
    app.update(move |s, _tx| s.updates.self_update.phase = phase);
}

/// Downloads, verifies and stages `update`, reporting each phase to the UI. With `deadline`,
/// every HTTPS call (signature and artifact) shares that single absolute monotonic deadline,
/// recalculating its remaining timeout before each request.
pub(super) fn stage_desktop(
    app: &AppHandle<AppState>,
    install: &InstallMethod,
    update: &DesktopUpdate,
    deadline: Option<std::time::Instant>,
) -> Result<(), String> {
    let version = update.version.clone();
    let fetcher = deadline.map_or_else(HttpsFetcher::new, HttpsFetcher::with_deadline);
    fetcher.remaining_timeout(super::worker::now_monotonic())?;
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
        let staged = fetch_release(&fetcher, &update.download, &scratch, &mut progress).and_then(
            |fetched| {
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
            },
        );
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

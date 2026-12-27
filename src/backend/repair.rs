//! Client-store migration recovery (`SW_STORE_FOREIGN`) and one-click local daemon start/repair.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use rune::AppHandle;
use sw_client_core::{Core, CoreConfig};

use crate::backend::{BackendCommand, probe_and_refresh_cached, push_notice, views};
use crate::host_config::{
    HostConfigValues, SavedApprovalRule, enable_local_runtime_toml, load_host_config_dir,
    resolve_config_dir, save_host_config_toml, write_saved_approvals,
};
use crate::model::{DaemonStatus, ResolvedPreview};
use crate::state::AppState;

/// Returns true when a `Core::new` error indicates a legacy/foreign client cache DB
/// (e.g., an older Forge `0x46524745` `desktop-core.db` after upgrading to Somewhere).
#[must_use]
pub(crate) fn is_foreign_store_error(err: &str) -> bool {
    err.contains("SW_STORE_FOREIGN") || err.contains("belongs to another application")
}

/// Moves aside a foreign/legacy client cache SQLite DB and clears its WAL/SHM/lock sidecars.
#[expect(
    clippy::disallowed_methods,
    reason = "rotates a foreign legacy client-side cache DB (SW_STORE_FOREIGN) outside sw-store"
)]
pub(crate) fn reset_client_store(store_path: &Path) -> Result<(), String> {
    if store_path.exists() {
        let backup = PathBuf::from(format!("{}.legacy", store_path.display()));
        if backup.exists() {
            drop(std::fs::remove_file(&backup));
        }
        std::fs::rename(store_path, &backup)
            .or_else(|_| std::fs::remove_file(store_path))
            .map_err(|e| format!("reset legacy client store {}: {e}", store_path.display()))?;
    }
    for suffix in ["-wal", "-shm", ".lock"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", store_path.display()));
        if sidecar.exists() {
            drop(std::fs::remove_file(&sidecar));
        }
    }
    Ok(())
}

/// Opens `sw-client-core`, automatically migrating away a legacy/foreign local cache DB if needed.
///
/// Returns `(core, migrated)` where `migrated == true` means a stale foreign cache DB was rotated.
pub(crate) fn open_core_with_recovery(config: &CoreConfig) -> Result<(Arc<Core>, bool), String> {
    match Core::new(config.clone()) {
        Ok(core) => Ok((core, false)),
        Err(err) => {
            let msg = err.to_string();
            if is_foreign_store_error(&msg) {
                reset_client_store(Path::new(&config.store_path))?;
                let core = Core::new(config.clone()).map_err(|e| e.to_string())?;
                return Ok((core, true));
            }
            Err(msg)
        }
    }
}

/// Locates the local `somewhere` or `sw` CLI binary even when launched from a GUI app bundle
/// whose inherited `PATH` omits `~/.local/bin` or Homebrew.
#[must_use]
pub(crate) fn find_somewhere_cli() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        candidates.push(h.join(".local").join("bin").join("somewhere"));
        candidates.push(h.join(".local").join("bin").join("sw"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/somewhere"));
    candidates.push(PathBuf::from("/opt/homebrew/bin/sw"));
    candidates.push(PathBuf::from("/usr/local/bin/somewhere"));
    candidates.push(PathBuf::from("/usr/local/bin/sw"));
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            candidates.push(dir.join("somewhere"));
            candidates.push(dir.join("sw"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn enriched_path() -> String {
    let mut entries: Vec<String> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        entries.push(format!("{home}/.local/bin"));
    }
    entries.push("/opt/homebrew/bin".into());
    entries.push("/opt/homebrew/sbin".into());
    entries.push("/usr/local/bin".into());
    entries.push("/usr/local/sbin".into());
    entries.push("/usr/bin".into());
    entries.push("/bin".into());
    entries.push("/usr/sbin".into());
    entries.push("/sbin".into());
    if let Ok(existing) = std::env::var("PATH")
        && !existing.is_empty()
    {
        entries.push(existing);
    }
    entries.join(":")
}

/// Installs/starts or repairs the local `swd` daemon via `somewhere admin daemon install`.
#[expect(
    clippy::disallowed_methods,
    reason = "desktop client invokes local somewhere CLI to install/start swd when the daemon is stopped"
)]
pub(crate) fn start_or_repair_daemon(store_path: &str) -> Result<String, String> {
    let cli = find_somewhere_cli().ok_or_else(|| {
        "Could not find `somewhere` or `sw` CLI in ~/.local/bin, /opt/homebrew/bin, or PATH. Install Somewhere CLI first."
            .to_owned()
    })?;
    let output = Command::new(&cli)
        .args(["admin", "daemon", "install", "--non-interactive"])
        .env("PATH", enriched_path())
        .output()
        .map_err(|e| format!("Failed to launch {}: {e}", cli.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if detail.is_empty() {
            format!("{} exited with {}", cli.display(), output.status)
        } else {
            format!("Daemon repair failed: {detail}")
        });
    }
    // If a stale foreign client cache existed, clear it before reconnecting.
    let path = Path::new(store_path);
    if path.exists() && is_foreign_sqlite_header(path) {
        reset_client_store(path)?;
    }
    Ok("Started local Somewhere daemon".into())
}

fn is_foreign_sqlite_header(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    // SQLite 3 application_id sits at big-endian bytes 68..72; legacy Forge used 0x46524745 ("FRGE").
    bytes.len() >= 72 && &bytes[68..72] == b"FRGE"
}

impl AppState {
    /// Launches or repairs the local `swd` daemon and reconnects the desktop client.
    pub(crate) fn repair_daemon(&mut self) {
        self.daemon_status = DaemonStatus::Reconnecting;
        self.refreshing = true;
        self.last_error = None;
        self.set_toast("Starting / repairing local Somewhere daemon…");
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::RepairDaemon);
        }
    }
}

pub(crate) fn load_host_config_into(app: &AppHandle<AppState>) {
    let dir = resolve_config_dir();
    let snap = load_host_config_dir(&dir);
    // ast-grep-ignore: no-unconditional-ui-update -- initial host config load applies snapshot and active context
    app.update(move |s, _tx| {
        if !s.context_from_view && !snap.active_context.is_empty() {
            s.context_name = snap.active_context.clone();
        }
        s.host_config.apply_snapshot(snap);
    });
}

pub(crate) fn save_host_config_from_worker(
    app: &AppHandle<AppState>,
    values: &HostConfigValues,
    restart_daemon: bool,
    worker_tx: &std::sync::mpsc::Sender<BackendCommand>,
) {
    let dir = resolve_config_dir();
    let path = dir.join("config.toml");
    match save_host_config_toml(&path, values) {
        Ok(()) => {
            let snap = load_host_config_dir(&dir);
            // ast-grep-ignore: no-unconditional-ui-update -- saved config.toml applies new snapshot and clears error
            app.update(move |s, _tx| {
                if !snap.active_context.is_empty() {
                    s.context_name = snap.active_context.clone();
                }
                s.host_config.apply_snapshot(snap);
                s.host_config.error = None;
                s.host_config.restart_recommended = !restart_daemon;
            });
            if restart_daemon {
                drop(worker_tx.send(BackendCommand::RepairDaemon));
            } else {
                push_notice(
                    app,
                    "Saved config.toml (restart daemon to apply)".into(),
                    false,
                );
            }
        }
        Err(err) => {
            let inline = err.clone();
            // ast-grep-ignore: no-unconditional-ui-update -- config.toml save error clears saving flag and surfaces inline error
            app.update(move |s, _tx| {
                s.host_config.saving = false;
                s.host_config.error = Some(inline);
            });
            push_notice(app, err, true);
        }
    }
}

/// Atomically appends a local compute runtime to `config.toml` and asks `swd` to reload
/// via `kernel.operation.give-way.v1` so socket activation picks up the new provider.
pub(crate) fn enable_local_runtime_from_worker(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    kind: &str,
    worker_tx: &std::sync::mpsc::Sender<BackendCommand>,
    view_cache: &Arc<views::ViewSnapshotCache>,
) {
    let dir = resolve_config_dir();
    let path = dir.join("config.toml");
    let wrote = match enable_local_runtime_toml(&path, kind) {
        Ok(wrote) => wrote,
        Err(err) => {
            app.update_if(|s, _tx| s.enabling_runtime.take().is_some());
            push_notice(app, format!("Could not update config.toml: {err}"), true);
            return;
        }
    };
    let snap = load_host_config_dir(&dir);
    // ast-grep-ignore: no-unconditional-ui-update -- enabling runtime applies reloaded config snapshot and clears error
    app.update(move |s, _tx| {
        s.host_config.apply_snapshot(snap);
        s.host_config.error = None;
    });
    if !wrote {
        app.update_if(|s, _tx| s.enabling_runtime.take().is_some());
        push_notice(
            app,
            "config.toml already declares a compute backend or [[instances]]; preserved existing configuration and refreshing daemon…".into(),
            false,
        );
        probe_and_refresh_cached(core, app, view_cache);
        return;
    }
    match core.give_way() {
        Ok(_) => {
            app.update_if(|s, _tx| s.enabling_runtime.take().is_some());
            push_notice(
                app,
                format!("Enabled local {kind} runtime — reloading Somewhere daemon…"),
                false,
            );
            drop(worker_tx.send(BackendCommand::ProbeAndRefresh));
        }
        Err(err) => {
            app.update_if(|s, _tx| {
                let cleared = s.enabling_runtime.take().is_some();
                let marked = !std::mem::replace(&mut s.host_config.restart_recommended, true);
                cleared || marked
            });
            push_notice(
                app,
                format!(
                    "Wrote local {kind} runtime to config.toml, but daemon reload failed ({err}). Use Start / Repair daemon in Settings."
                ),
                true,
            );
        }
    }
}

pub(crate) fn save_approvals_from_worker(app: &AppHandle<AppState>, rules: &[SavedApprovalRule]) {
    let dir = resolve_config_dir();
    let path = dir.join("saved-approvals.yaml");
    match write_saved_approvals(&path, rules) {
        Ok(()) => {
            let snap = load_host_config_dir(&dir);
            // ast-grep-ignore: no-unconditional-ui-update -- saved approvals apply new snapshot and mark restart recommended
            app.update(move |s, _tx| {
                s.host_config.apply_snapshot(snap);
                s.host_config.restart_recommended = true;
            });
            push_notice(
                app,
                "Saved daemon approvals (restart daemon to apply)".into(),
                false,
            );
        }
        Err(err) => {
            app.update_if(|s, _tx| std::mem::replace(&mut s.host_config.saving, false));
            push_notice(app, err, true);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal worker preview resolution helper"
)]
pub(crate) fn handle_resolve_preview(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &std::sync::mpsc::Sender<BackendCommand>,
    machine_key: String,
    machine: String,
    port: u16,
    instance: Option<String>,
    open_in_browser: bool,
) {
    match core.preview_url(machine.clone(), port, instance.clone()) {
        Ok(preview) => {
            if preview.requires_forward {
                let mut fwd_args = serde_json::json!({
                    "machine": machine,
                    "guest_port": port,
                    "listen_port": 0,
                });
                if let Some(ref inst) = instance {
                    fwd_args["instance"] = serde_json::Value::String(inst.clone());
                }
                let clean = preview.url.clone();
                let mk_clone = machine_key.clone();
                let m_clone = machine.clone();
                let inst_clone = instance.clone();
                // ast-grep-ignore: no-unconditional-ui-update -- preview resolution records forward preview and shows toast
                app.update(move |s, _tx| {
                    s.resolved_preview = Some(ResolvedPreview {
                        machine_key: mk_clone,
                        machine: m_clone,
                        instance: inst_clone,
                        port,
                        url: clean,
                        access: "forward".into(),
                    });
                    s.set_toast(format!("Starting loopback proxy for :{port}…"));
                });
                drop(worker_tx.send(BackendCommand::SubmitIntent {
                    capability: sw_names::MACHINE_FORWARD_V1.into(),
                    arguments_json: fwd_args.to_string(),
                    summary: format!("Forward {machine} :{port}"),
                    machine: Some(machine_key),
                    context: None,
                    forward_port: Some(port),
                    open_when_ready: open_in_browser,
                }));
            } else {
                let clean = preview.url.clone();
                let access = preview.access.clone();
                let target_open = preview.launch_url.unwrap_or_else(|| clean.clone());
                if !crate::ingress::is_http_or_https_url(&target_open)
                    || (!clean.is_empty() && !crate::ingress::is_http_or_https_url(&clean))
                {
                    push_notice(
                        app,
                        format!(
                            "Refused preview URL with unsupported scheme for {machine}:{port} (only http:// and https:// are allowed)"
                        ),
                        true,
                    );
                    return;
                }
                let mk_clone = machine_key;
                let m_clone = machine;
                let inst_clone = instance;
                // ast-grep-ignore: no-unconditional-ui-update -- preview resolution records URL, optionally opens browser, and shows toast
                app.update(move |s, tx| {
                    s.resolved_preview = Some(ResolvedPreview {
                        machine_key: mk_clone,
                        machine: m_clone,
                        instance: inst_clone,
                        port,
                        url: clean.clone(),
                        access,
                    });
                    if open_in_browser {
                        if crate::ingress::open_validated_url(s, tx, &target_open) {
                            s.set_toast(format!("Opened {clean}"));
                        }
                    } else {
                        s.set_toast(format!("Resolved {clean}"));
                    }
                });
            }
        }
        Err(err) => {
            push_notice(app, format!("Could not open {machine}:{port}: {err}"), true);
        }
    }
}

/// Triggers host Tailscale LocalAPI `login-interactive` via `POST /v1/host/tailscale/reauth`
/// and opens the returned ephemeral `https://` `auth_url` in the system browser.
pub(crate) fn handle_reauth_tailscale(
    core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &std::sync::mpsc::Sender<BackendCommand>,
) {
    match core.host_tailscale_reauth() {
        Ok(raw) => {
            let parsed = serde_json::from_str::<serde_json::Value>(&raw).ok();
            let auth_url = parsed
                .as_ref()
                .and_then(|v| v.get("auth_url"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            if !auth_url.starts_with("https://") {
                app.update_if(|s, _tx| std::mem::replace(&mut s.tailscale_reauth_busy, false));
                push_notice(
                    app,
                    "Tailscale did not return a valid https:// login URL; try `sudo tailscale up --force-reauth` in a terminal."
                        .into(),
                    true,
                );
                return;
            }
            // ast-grep-ignore: no-unconditional-ui-update -- Tailscale reauth opens login URL, clears busy flag, and shows toast
            app.update(move |s, tx| {
                s.tailscale_reauth_busy = false;
                if crate::ingress::open_validated_url(s, tx, &auth_url) {
                    s.set_toast(
                        "Opened Tailscale login in your browser. Complete sign-in, then click Check daemon.",
                    );
                }
            });
            drop(worker_tx.send(BackendCommand::RefreshReadiness {
                subject: "daemon".into(),
                instance: None,
            }));
        }
        Err(err) => {
            app.update_if(|s, _tx| std::mem::replace(&mut s.tailscale_reauth_busy, false));
            push_notice(
                app,
                format!("Tailscale re-authentication failed: {err}"),
                true,
            );
        }
    }
}

/// Resolves the macOS Apple `container` CLI, preferring `/usr/local/bin/container`.
#[cfg(target_os = "macos")]
fn find_apple_container_cli() -> PathBuf {
    let preferred = PathBuf::from("/usr/local/bin/container");
    if preferred.is_file() {
        preferred
    } else {
        PathBuf::from("container")
    }
}

/// Starts the local macOS Apple container service (`container system start`) with a bounded
/// timeout, then refreshes providers, machines, readiness, and issues on success.
pub(crate) fn handle_start_apple_container(
    _core: &Arc<Core>,
    app: &AppHandle<AppState>,
    worker_tx: &std::sync::mpsc::Sender<BackendCommand>,
    instance: Option<String>,
) {
    #[cfg(target_os = "macos")]
    {
        let cli = find_apple_container_cli();
        let path_env = enriched_path();
        let result = super::repair_worker::run_command_with_timeout(
            &cli,
            &["system", "start"],
            &path_env,
            super::repair_worker::APPLE_CONTAINER_START_TIMEOUT,
        );
        app.update_if(|s, _tx| std::mem::replace(&mut s.apple_container_start_busy, false));
        match result {
            Ok(_) => {
                push_notice(
                    app,
                    "Apple container service started. Refreshing providers…".into(),
                    false,
                );
                drop(worker_tx.send(BackendCommand::RefreshProviderHealth { instance }));
            }
            Err(err) => {
                push_notice(
                    app,
                    format!("Could not start Apple container service: {err}"),
                    true,
                );
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (worker_tx, instance);
        app.update_if(|s, _tx| std::mem::replace(&mut s.apple_container_start_busy, false));
        push_notice(
            app,
            "Apple container service is only available on macOS.".into(),
            true,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::make_core_config;

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "test intentionally corrupts SQLite header bytes to simulate legacy Forge 0x46524745 DB"
    )]
    fn recovers_automatically_from_legacy_forge_client_cache_db() {
        let dir = tempfile::Builder::new()
            .prefix("sw-repair-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let cfg = make_core_config(sock.display().to_string(), &store);

        // Create a valid DB, close it, then stamp legacy Forge application_id (0x46524745 = "FRGE").
        {
            let _core = Core::new(cfg.clone()).expect("create initial store");
        }
        let mut raw = std::fs::read(&store).expect("read sqlite db");
        assert!(raw.len() >= 72);
        raw[68..72].copy_from_slice(b"FRGE");
        std::fs::write(&store, &raw).expect("stamp legacy application_id");

        let direct_err = Core::new(cfg.clone())
            .expect_err("direct open must fail with SW_STORE_FOREIGN")
            .to_string();
        assert!(
            is_foreign_store_error(&direct_err),
            "unexpected error: {direct_err}"
        );

        let (_core, migrated) =
            open_core_with_recovery(&cfg).expect("recovery should rotate legacy DB and reopen");
        assert!(migrated, "expected migrated == true");
        assert!(
            PathBuf::from(format!("{}.legacy", store.display())).exists(),
            "legacy cache should be moved aside cleanly"
        );
    }
}

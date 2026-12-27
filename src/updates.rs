//! Desktop update and fleet-convergence state folded from `swd`'s `updates` View.
//!
//! The View carries the host's release row (with the per-client download catalogue), one
//! presence row per registered thin client, and the release quarantines and decision snoozes
//! Fleet Convergence uses. This module decodes it through
//! [`UpdatesConvergenceSnapshot`], picks this desktop's own presence row, and answers the
//! questions the UI asks: is a desktop or host update available, is this build compatible with
//! the daemon, did `swd` ask this desktop to reload (`client.reload_requested`), and is a
//! privileged host step pending. The self-updater that acts on these answers lives in [`crate::updater`].

use std::path::{Path, PathBuf};

use serde_json::Value;
use sw_client_core::{
    ClientDownload, ClientPresence, ClientPresenceInput, OperationRecord, UpdateState,
    UpdatesConvergenceSnapshot, ViewPage,
};

/// The `client_kind` this desktop registers as, and its key in the release catalogue.
pub(crate) const CLIENT_KIND: &str = "somewhere-desktop";
/// The `updates` View name.
pub(crate) const UPDATES_VIEW: &str = sw_client_core::updates::UPDATES_VIEW;
/// Deterministic client ID used by fixtures and previews (never written to disk).
pub(crate) const FIXTURE_CLIENT_ID: &str = "desk_00000000000000000000000000000001";
/// What a person runs when a staged host release changed its root-owned helper.
const DEFAULT_PRIVILEGED_COMMAND: &str = "sudo somewhere update finalize-privileged";
const CLIENT_ID_FILE: &str = "desktop-client-id";
const CLIENT_ID_PREFIX: &str = "desk_";

/// Whether `swd` knows this desktop is connected (`updates.client.register.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Presence {
    #[default]
    Unregistered,
    Submitting,
    Pending(String),
    Registered,
    /// An older `swd` without presence: registration is skipped quietly.
    Unsupported,
    Failed(String),
}

/// A reload `swd` asked of this desktop (`updates.client.reload.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadRequest {
    pub(crate) reason: String,
    pub(crate) target_version: Option<String>,
}

use crate::updates_inventory::{
    DevOverrideInfo, InstalledComponentRow, ReturnToChannelTarget, decode_components,
    decode_local_host_inventory, decode_pending_privileged, local_release_row,
    parse_cursor_authority, resolve_desktop_channel, resolve_return_channel_target, warning_count,
};

/// A newer desktop build this host's catalogue offers for this platform and client ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesktopUpdate {
    pub(crate) version: String,
    pub(crate) channel: String,
    pub(crate) required: bool,
    pub(crate) notes_url: Option<String>,
    pub(crate) download: ClientDownload,
}

/// The desktop's update and fleet-convergence view state.
#[derive(Debug, Clone, Default)]
pub(crate) struct UpdatesState {
    pub(crate) snapshot: UpdatesConvergenceSnapshot,
    /// True once a page of the `updates` View decoded (false on daemons without it).
    pub(crate) loaded: bool,
    pub(crate) my_client_id: String,
    pub(crate) presence: Presence,
    pub(crate) reload: Option<ReloadRequest>,
    /// Last reload request that already raised a toast, preventing duplicate toasts.
    last_toasted_reload: Option<ReloadRequest>,
    /// Monotonic `(daemon:epoch, seq)` cursor of the newest `updates` View page applied.
    last_cursor: Option<(String, u64)>,
    /// The command a person runs to finish a host update that needs root (from View or op).
    pub(crate) pending_privileged: Option<String>,
    /// Privileged hint captured from a `host.upgrade.v1` / `fleet.converge.v1` operation output.
    op_pending_privileged: Option<String>,
    /// Active local-override lease reported on the `host` row (calm neutral badge only).
    pub(crate) dev_override: Option<DevOverrideInfo>,
    /// Whether returning to the configured release channel is available.
    pub(crate) return_to_channel_available: bool,
    /// Exact signed release version to submit when returning from `dev_override`.
    pub(crate) return_to_channel_version: Option<String>,
    /// Manifest digest matching `return_to_channel_version`, when reported by `swd`.
    pub(crate) return_to_channel_manifest_digest: Option<String>,
    /// Explicit signed release channel for the desktop package on the local host row.
    pub(crate) desktop_release_channel: Option<String>,
    /// Installed component rows decoded from `component:*` rows.
    pub(crate) components: Vec<InstalledComponentRow>,
    /// An `updates.check.v1` request is in flight.
    pub(crate) checking: bool,
    /// The self-updater: install method, download/stage phase and the coupled host flow.
    pub(crate) self_update: crate::updater::SelfUpdater,
}

impl UpdatesState {
    pub(crate) fn settle_registration(&mut self, operation: &str, state: &str) {
        if matches!(&self.presence, Presence::Pending(id) if id == operation) {
            self.presence = if state.eq_ignore_ascii_case("succeeded") {
                Presence::Registered
            } else {
                Presence::Failed(format!("Restart notices were not enabled ({state})."))
            };
        }
    }

    /// Folds one complete `updates` View page. Returns `Ok(true)` when the page newly raises a
    /// reload request for this desktop. Older out-of-order pages for the same daemon epoch and
    /// pages that do not decode leave the state unchanged.
    pub(crate) fn apply_page(&mut self, page: &ViewPage) -> Result<bool, String> {
        let decoded = decode_updates_page(page)?;
        Ok(self.apply_decoded_page(decoded).1)
    }

    /// Folds a pre-decoded `updates` View snapshot off the UI thread.
    /// Returns `(state_changed, newly_raised_reload)`.
    pub(crate) fn apply_decoded_page(&mut self, decoded: DecodedUpdatesPage) -> (bool, bool) {
        let parsed_cursor = decoded.cursor;
        if let (Some((cur_epoch, cur_seq)), Some((new_epoch, new_seq))) =
            (&self.last_cursor, &parsed_cursor)
            && cur_epoch == new_epoch
            && *new_seq < *cur_seq
        {
            return (false, false);
        }
        let mut changed = false;
        // The daemon keeps presence in memory. A network reconnect preserves it,
        // but a different daemon or a host restart needs a fresh opt-in.
        if !decoded.cached
            && let (Some((previous, _)), Some((current, _))) = (&self.last_cursor, &parsed_cursor)
            && previous != current
        {
            if self.presence != Presence::Unregistered
                || self.reload.is_some()
                || self.last_toasted_reload.is_some()
            {
                changed = true;
            }
            self.presence = Presence::Unregistered;
            self.reload = None;
            self.last_toasted_reload = None;
        }
        if parsed_cursor.is_some() && self.last_cursor != parsed_cursor {
            self.last_cursor = parsed_cursor;
            changed = true;
        }
        if self.snapshot != decoded.snapshot {
            self.snapshot = decoded.snapshot;
            changed = true;
        }
        if !self.loaded {
            self.loaded = true;
            changed = true;
        }
        let prev_priv = self.pending_privileged.clone();
        let prev_op_priv = self.op_pending_privileged.clone();
        match decoded.pending_privileged {
            Some(Some(cmd)) => self.pending_privileged = Some(cmd),
            Some(None) => {
                self.op_pending_privileged = None;
                self.pending_privileged = None;
            }
            None => self.pending_privileged = self.op_pending_privileged.clone(),
        }
        if self.pending_privileged != prev_priv || self.op_pending_privileged != prev_op_priv {
            changed = true;
        }
        if self.dev_override != decoded.dev_override {
            self.dev_override = decoded.dev_override;
            changed = true;
        }
        if self.return_to_channel_available != decoded.return_to_channel_available {
            self.return_to_channel_available = decoded.return_to_channel_available;
            changed = true;
        }
        if self.return_to_channel_version != decoded.return_to_channel_version {
            self.return_to_channel_version = decoded.return_to_channel_version;
            changed = true;
        }
        if self.return_to_channel_manifest_digest != decoded.return_to_channel_manifest_digest {
            self.return_to_channel_manifest_digest = decoded.return_to_channel_manifest_digest;
            changed = true;
        }
        if self.desktop_release_channel != decoded.desktop_release_channel {
            self.desktop_release_channel = decoded.desktop_release_channel;
            changed = true;
        }
        if self.components != decoded.components {
            self.components = decoded.components;
            changed = true;
        }
        let prev_reload = self.reload.clone();
        let raised = self.refresh_reload();
        if self.reload != prev_reload || raised {
            changed = true;
        }
        (changed, raised)
    }

    /// Applies `pending_privileged` extracted from a settled `host.upgrade.v1` or
    /// `fleet.converge.v1` operation output.
    pub(crate) fn apply_operation_pending_privileged(&mut self, update: Option<Option<String>>) {
        if let Some(cmd) = update {
            self.op_pending_privileged = cmd.clone();
            self.pending_privileged = cmd;
        }
    }

    /// Recomputes the reload request from this desktop's row; returns true only on a new
    /// request that has not already toasted.
    ///
    /// The row is authoritative only after this process registered: registering clears any
    /// reload asked of an earlier run, so a stale row never prompts a fresh launch to reload.
    pub(crate) fn refresh_reload(&mut self) -> bool {
        if self.presence != Presence::Registered {
            return false;
        }
        let current = current_desktop_version();
        self.reload = self
            .my_client_row()
            .filter(|row| row.reload_requested && row.version == current)
            .map(|row| ReloadRequest {
                reason: row.reload_reason.clone().unwrap_or_default(),
                target_version: row.reload_target_version.clone(),
            });
        match &self.reload {
            Some(req) if self.last_toasted_reload.as_ref() != Some(req) => {
                self.last_toasted_reload = Some(req.clone());
                true
            }
            Some(_) => false,
            None => {
                self.last_toasted_reload = None;
                false
            }
        }
    }

    /// Error message when the host's last update check failed (`state == Error` or `error` set).
    pub(crate) fn host_check_error(&self) -> Option<String> {
        let host = self.snapshot.host.as_ref()?;
        if let Some(err) = &host.error {
            let msg = err.message.trim();
            if !msg.is_empty() {
                return Some(msg.to_owned());
            }
            let reason = err.reason.trim();
            if !reason.is_empty() {
                return Some(reason.to_owned());
            }
        }
        (host.state == UpdateState::Error).then(|| "Manifest check returned an error.".to_owned())
    }

    /// This desktop's presence row, once registered and folded.
    pub(crate) fn my_client_row(&self) -> Option<&ClientPresence> {
        if self.my_client_id.is_empty() {
            return None;
        }
        self.snapshot
            .clients
            .iter()
            .find(|c| c.client_id == self.my_client_id && c.client_kind == CLIENT_KIND)
    }

    /// Actionable component warnings (`restart_pending`, `path_shadow`); excludes `dev_override`.
    #[must_use]
    pub(crate) fn component_warning_count(&self) -> usize {
        warning_count(&self.components)
    }

    /// Exact signed release target to offer on "Return to `<channel>`" while `dev_override` is
    /// active, or `None` unless every prerequisite holds.
    #[must_use]
    pub(crate) fn return_channel_target(&self) -> Option<ReturnToChannelTarget> {
        resolve_return_channel_target(
            self.dev_override.as_ref(),
            self.return_to_channel_available,
            self.return_to_channel_version.as_deref(),
            self.return_to_channel_manifest_digest.as_deref(),
        )
    }

    /// The host release `swd` can move to, when it reports one.
    pub(crate) fn host_update_available(&self) -> Option<&str> {
        self.snapshot
            .host
            .as_ref()
            .filter(|h| h.update_available && !h.available_version.is_empty())
            .map(|h| h.available_version.as_str())
    }

    /// The host release `swd` is running, when it reports one.
    pub(crate) fn host_version(&self) -> Option<&str> {
        self.snapshot
            .host
            .as_ref()
            .map(|h| h.current_version.as_str())
            .filter(|v| !v.is_empty())
    }

    /// True when `swd` marked this desktop's row incompatible: the `api_version` it registered
    /// is not the daemon's contract version. (Client core already refuses a daemon whose API
    /// range excludes this build, and a catalogue release's `min_daemon_api` gates
    /// [`Self::desktop_update_for`].)
    pub(crate) fn incompatible_with_daemon(&self) -> bool {
        self.my_client_row().is_some_and(|row| !row.compatible)
    }

    /// A newer desktop download for this host's platform target, if the catalogue offers one.
    pub(crate) fn available_desktop_download(
        &self,
        daemon_api: Option<u32>,
    ) -> Option<DesktopUpdate> {
        self.desktop_update_for(host_target_key()?, daemon_api)
    }

    /// A newer desktop download for catalogue `target`: in rollout for this client ID (or
    /// required), within the daemon's API, and with a valid HTTPS URL, SHA-256 and signature
    /// pair (`UpdateClientCatalogEntry::download` drops anything else).
    pub(crate) fn desktop_update_for(
        &self,
        target: &str,
        daemon_api: Option<u32>,
    ) -> Option<DesktopUpdate> {
        if self.my_client_id.is_empty() {
            return None;
        }
        let host = self.snapshot.host.as_ref()?;
        let entry = host.clients.get(CLIENT_KIND)?;
        if !version_is_newer(&entry.version, current_desktop_version())
            || !entry.in_rollout(&self.my_client_id)
        {
            return None;
        }
        if let Some(min) = entry.min_daemon_api {
            let api = daemon_api?;
            if min > u64::from(api) {
                return None;
            }
        }
        Some(DesktopUpdate {
            version: entry.version.clone(),
            channel: resolve_desktop_channel(
                self.desktop_release_channel.as_deref(),
                host.channel.as_str(),
                self.dev_override.as_ref(),
                self.return_to_channel_available,
            ),
            required: entry.required == Some(true),
            notes_url: entry.notes_url.clone(),
            download: entry.download(target)?,
        })
    }

    /// Preview data: a host with a desktop release out, a reload request, and a privileged step.
    #[must_use]
    pub(crate) fn fixture() -> Self {
        let mut state = Self {
            my_client_id: FIXTURE_CLIENT_ID.into(),
            presence: Presence::Registered,
            ..Self::default()
        };
        let page = ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_fixture:1:42".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: fixture_body().to_string(),
        };
        drop(state.apply_page(&page));
        state
    }
}

fn fixture_body() -> Value {
    let sha = "a".repeat(64);
    let target = |name: &str| {
        serde_json::json!({
            "url": format!("https://downloads.example.invalid/somewhere-desktop-0.3.0-{name}"),
            "sha256": sha,
            "sig_url": format!("https://downloads.example.invalid/somewhere-desktop-0.3.0-{name}.sig"),
            "sig_sha256": "b".repeat(64),
        })
    };
    let targets: serde_json::Map<String, Value> = [
        "macos-arm64",
        "macos-x64",
        "linux-x64",
        "linux-arm64",
        "windows-x64",
        "windows-arm64",
    ]
    .into_iter()
    .map(|k| (k.to_owned(), target(k)))
    .collect();
    serde_json::json!({ "rows": [
        { "key": "host", "kind": "release", "channel": "stable", "current_version": "0.44.0",
          "available_version": "0.45.0", "update_available": true, "state": "staged",
          "pending_privileged": true, "privileged_hint": DEFAULT_PRIVILEGED_COMMAND,
          "clients": { CLIENT_KIND: { "version": "0.3.0", "archive": "somewhere-desktop-0.3.0.tar.zst",
              "archive_sha256": sha, "targets": targets, "rollout_percent": 100 } } },
        { "key": format!("client:{FIXTURE_CLIENT_ID}"), "kind": "client", "client_id": FIXTURE_CLIENT_ID,
          "client_kind": CLIENT_KIND, "version": current_desktop_version(), "platform": daemon_platform_label(),
          "update_driver": "source", "compatible": true, "reload_requested": true,
          "reload_reason": "Host updated to 0.45.0", "reload_target_version": "0.3.0",
          "available_version": "0.3.0", "last_seen": "2026-12-10T12:00:00Z" }
    ]})
}

/// Pre-decoded `updates` View snapshot (parsed off the UI thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedUpdatesPage {
    pub(crate) cursor: Option<(String, u64)>,
    pub(crate) cached: bool,
    pub(crate) snapshot: UpdatesConvergenceSnapshot,
    pub(crate) pending_privileged: Option<Option<String>>,
    pub(crate) dev_override: Option<DevOverrideInfo>,
    pub(crate) return_to_channel_available: bool,
    pub(crate) return_to_channel_version: Option<String>,
    pub(crate) return_to_channel_manifest_digest: Option<String>,
    pub(crate) desktop_release_channel: Option<String>,
    pub(crate) components: Vec<InstalledComponentRow>,
}

/// Decodes one complete `updates` View page off the UI thread.
pub(crate) fn decode_updates_page(page: &ViewPage) -> Result<DecodedUpdatesPage, String> {
    let mut snapshot =
        UpdatesConvergenceSnapshot::from_view_page(page).map_err(|e| e.to_string())?;
    let body: Value = serde_json::from_str(&page.body).map_err(|e| e.to_string())?;
    let local_authority = page.cursor.as_deref().and_then(parse_cursor_authority);
    // Keep `snapshot.host` strictly pinned to the local release row so replicated peer rows
    // never overwrite local release metadata in merged catalogue views.
    snapshot.host = local_release_row(&body, local_authority)
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let inv = decode_local_host_inventory(&body, local_authority);
    Ok(DecodedUpdatesPage {
        cursor: page.cursor.as_deref().and_then(parse_cursor_seq),
        cached: page.cached,
        snapshot,
        pending_privileged: decode_pending_privileged(
            &body,
            local_authority,
            DEFAULT_PRIVILEGED_COMMAND,
        ),
        dev_override: inv.dev_override,
        return_to_channel_available: inv.return_to_channel_available,
        return_to_channel_version: inv.return_to_channel_version,
        return_to_channel_manifest_digest: inv.return_to_channel_manifest_digest,
        desktop_release_channel: inv.desktop_release_channel,
        components: decode_components(&body, local_authority),
    })
}

/// Extracts `pending_privileged` from a settled `host.upgrade.v1` or `fleet.converge.v1`
/// operation output so real host upgrades surface the privileged step immediately.
pub(crate) fn decode_operation_pending_privileged(op: &OperationRecord) -> Option<Option<String>> {
    if !op.terminal {
        return None;
    }
    let cap = op.capability.as_deref()?;
    if cap != sw_names::HOST_UPGRADE_V1 && cap != sw_names::FLEET_CONVERGE_V1 {
        return None;
    }
    let val: Value = serde_json::from_str(&op.body).ok()?;
    let result = val.get("result")?;
    let output = result.get("output").unwrap_or(result);
    if output.get("pending_privileged").and_then(Value::as_bool) == Some(true) {
        let hint = output
            .get("privileged_hint")
            .or_else(|| output.get("next_action"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|h| !h.is_empty());
        return Some(Some(hint.unwrap_or(DEFAULT_PRIVILEGED_COMMAND).to_owned()));
    }
    if output.get("pending_privileged").and_then(Value::as_bool) == Some(false) {
        return Some(None);
    }
    None
}

fn parse_cursor_seq(cursor: &str) -> Option<(String, u64)> {
    let (epoch_prefix, seq_str) = cursor.rsplit_once(':')?;
    let seq = seq_str.parse::<u64>().ok()?;
    Some((epoch_prefix.to_owned(), seq))
}

/// This build's version, as registered and compared against the catalogue.
#[must_use]
pub(crate) fn current_desktop_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The release catalogue target key for this host (`linux-x64`, `macos-arm64`, ...).
#[must_use]
pub(crate) fn host_target_key() -> Option<&'static str> {
    target_key_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// The platform label `swd` uses for this host (`linux-amd64`, `darwin-arm64`, ...).
#[must_use]
pub(crate) fn daemon_platform_label() -> &'static str {
    platform_label_for(std::env::consts::OS, std::env::consts::ARCH).unwrap_or("unknown")
}

pub(crate) fn target_key_for(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-x64",
        ("windows", "aarch64") => "windows-arm64",
        _ => return None,
    })
}

pub(crate) fn platform_label_for(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-amd64",
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-amd64",
        ("windows", "aarch64") => "windows-arm64",
        _ => return None,
    })
}

/// How this desktop gets updated (`self`, `brew`, `deb`, `rpm`, `nix`, `source`,
/// `download-only`, `unknown`, ...), from [`crate::updater::install`]'s detection.
#[must_use]
pub(crate) fn detect_update_driver() -> &'static str {
    crate::updater::InstallMethod::current().update_driver()
}

/// The `updates.client.register.v1` arguments for this desktop.
#[must_use]
pub(crate) fn presence_input(client_id: &str) -> ClientPresenceInput {
    ClientPresenceInput {
        client_id: client_id.to_owned(),
        client_kind: CLIENT_KIND.to_owned(),
        version: current_desktop_version().to_owned(),
        platform: daemon_platform_label().to_owned(),
        update_driver: detect_update_driver().to_owned(),
        api_version: Some(sw_client_core::session::CONTRACT_VERSION),
    }
}

/// True when `candidate` is a strictly newer `MAJOR.MINOR.PATCH[-pre]` than `current`.
/// A leading `v` is ignored; pre-release dot-separated identifiers compare numerically per
/// SemVer 2.0.0 §11.4 (e.g. `beta.10 > beta.2`); unparseable is never newer.
pub(crate) fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<([u64; 3], Option<&str>)> {
        let v = v.trim().trim_start_matches('v');
        let v_no_build = v.split('+').next()?;
        let (core, pre) = match v_no_build.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
            Some(_) => return None,
            None => (v_no_build, None),
        };
        let mut parts = core.split('.').map(|n| n.parse::<u64>().ok());
        let triple = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some((triple, pre))
    }
    fn cmp_pre(a: &str, b: &str) -> std::cmp::Ordering {
        let mut ia = a.split('.');
        let mut ib = b.split('.');
        loop {
            match (ia.next(), ib.next()) {
                (None, None) => return std::cmp::Ordering::Equal,
                (None, Some(_)) => return std::cmp::Ordering::Less,
                (Some(_), None) => return std::cmp::Ordering::Greater,
                (Some(sa), Some(sb)) => {
                    let na = sa.parse::<u64>().ok();
                    let nb = sb.parse::<u64>().ok();
                    let ord = match (na, nb) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => sa.cmp(sb),
                    };
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }
    let (Some((cand, cand_pre)), Some((cur, cur_pre))) = (parse(candidate), parse(current)) else {
        return false;
    };
    match cand.cmp(&cur) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (cand_pre, cur_pre) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => cmp_pre(a, b) == std::cmp::Ordering::Greater,
            _ => false,
        },
    }
}

/// Where this desktop keeps its stable client ID: next to its client-core store.
#[must_use]
pub(crate) fn client_id_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(CLIENT_ID_FILE)
}

/// Reads and validates an existing client ID file without following symlinks and enforcing
/// owner-only (`0600`) permissions on Unix.
fn read_verified_client_id(path: &Path) -> Result<Option<String>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "Couldn't inspect the client ID at {}: {err}",
                path.display()
            ));
        }
    };
    if !meta.file_type().is_file() {
        return Err(format!(
            "Refusing non-regular file or symlink for client ID at {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if (meta.permissions().mode() & 0o077) != 0 {
            return Err(format!(
                "Refusing overly permissive client ID file at {} (expected owner-only 0600)",
                path.display()
            ));
        }
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Couldn't read the client ID at {}: {e}", path.display()))?;
    let trimmed = text.trim();
    if is_valid_client_id(trimmed) {
        Ok(Some(trimmed.to_owned()))
    } else {
        Err(format!("Malformed client ID at {}", path.display()))
    }
}

/// Loads this desktop's client ID, or publishes one atomically (`desk_` + 32 hex digits, 0600)
/// via a temp file + `hard_link` so concurrent launches never observe a half-written file.
pub(crate) fn load_or_create_client_id(path: &Path) -> Result<String, String> {
    if let Some(id) = read_verified_client_id(path)? {
        return Ok(id);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("Couldn't make a client ID: {e}"))?;
    let id: String = std::iter::once(CLIENT_ID_PREFIX.to_owned())
        .chain(bytes.iter().map(|b| format!("{b:02x}")))
        .collect();
    match publish_new_private(path, id.as_bytes()) {
        Ok(()) => Ok(id),
        // Another process won the atomic link race: validate and adopt its ID.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            read_verified_client_id(path)?.ok_or_else(|| {
                format!(
                    "Client ID disappeared after concurrent creation at {}",
                    path.display()
                )
            })
        }
        Err(err) => Err(format!(
            "Couldn't save the client ID at {}: {err}",
            path.display()
        )),
    }
}

fn is_valid_client_id(id: &str) -> bool {
    id.strip_prefix(CLIENT_ID_PREFIX)
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): desktop client atomically publishes its 0600 client ID via temp file + hard_link"
)]
fn publish_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|e| std::io::Error::other(e.to_string()))?;
    let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = parent.join(format!(".{CLIENT_ID_FILE}.tmp.{hex}"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(err) = write_res {
        drop(std::fs::remove_file(&tmp));
        return Err(err);
    }
    let link_res = std::fs::hard_link(&tmp, path);
    drop(std::fs::remove_file(&tmp));
    link_res
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sw_client_core::rollout_bucket;

    use super::*;

    fn hex(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn page(rows: Value) -> ViewPage {
        ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_test:1:7".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: json!({ "rows": rows }).to_string(),
        }
    }

    fn desktop_entry(extra: Value) -> Value {
        let mut entry = json!({
            "version": "9.0.0",
            "archive": "somewhere-desktop-9.0.0.tar.zst",
            "archive_sha256": hex('a'),
            "targets": {
                "linux-x64": { "url": "https://dl.example.invalid/d-linux-x64.tar.zst", "sha256": hex('b') },
                "linux-x64-sig": { "url": "https://dl.example.invalid/d-linux-x64.tar.zst.sig", "sha256": hex('c') },
                "macos-arm64": { "url": "https://dl.example.invalid/d-macos-arm64.zip", "sha256": hex('d'), "size": 41 },
                "windows-x64": { "url": "http://dl.example.invalid/d-windows-x64.zip", "sha256": hex('e') }
            }
        });
        if let (Some(obj), Some(more)) = (entry.as_object_mut(), extra.as_object()) {
            obj.extend(more.clone());
        }
        entry
    }

    fn host_row(entry: Value, extra: Value) -> Value {
        let mut row = json!({
            "key": "host", "kind": "release", "channel": "stable",
            "current_version": "0.44.0", "available_version": "0.45.0",
            "update_available": true, "state": "available",
            "clients": { CLIENT_KIND: entry, "mac-app": { "version": "1.0.0" } }
        });
        if let (Some(obj), Some(more)) = (row.as_object_mut(), extra.as_object()) {
            obj.extend(more.clone());
        }
        row
    }

    fn client_row(id: &str, version: &str, compatible: bool, reload: bool) -> Value {
        json!({
            "key": format!("client:{id}"), "kind": "client", "client_id": id,
            "client_kind": CLIENT_KIND, "version": version, "platform": "linux-amd64",
            "update_driver": "source", "compatible": compatible, "reload_requested": reload,
            "reload_reason": if reload { json!("Host updated") } else { Value::Null },
            "reload_target_version": if reload { json!("9.0.0") } else { Value::Null },
            "last_seen": "2026-12-10T12:00:00Z"
        })
    }

    fn registered(id: &str) -> UpdatesState {
        UpdatesState {
            my_client_id: id.into(),
            presence: Presence::Registered,
            ..UpdatesState::default()
        }
    }

    #[test]
    fn decodes_host_clients_quarantines_and_snoozes() {
        let mut state = registered("desk_me");
        let rows = json!([
            host_row(desktop_entry(json!({})), json!({})),
            client_row("desk_me", current_desktop_version(), true, false),
            { "current": client_row("desk_other", "0.1.0", false, false) },
            { "key": "quarantine:0.45.0", "kind": "quarantine", "version": "0.45.0", "quarantined": true, "reason": "canary failed", "updated_at": "2026-12-10T00:00:00Z" },
            { "key": "snooze:op_1", "kind": "snooze", "operation": "op_1", "until": "2026-12-11T00:00:00Z", "snoozed_at": "2026-12-10T00:00:00Z", "reason": "later" },
            { "key": "future", "kind": "future_row" }
        ]);
        assert_eq!(state.apply_page(&page(rows)), Ok(false));
        assert!(state.loaded);
        let snap = &state.snapshot;
        assert_eq!(snap.cursor.as_deref(), Some("dmn_test:1:7"));
        assert_eq!(
            snap.host.as_ref().map(|h| h.current_version.as_str()),
            Some("0.44.0")
        );
        assert_eq!(snap.clients.len(), 2);
        assert_eq!(snap.quarantines.len(), 1);
        assert_eq!(snap.snoozes.len(), 1);
        assert_eq!(snap.ignored_rows, 1);
        assert_eq!(
            state.my_client_row().map(|r| r.client_id.as_str()),
            Some("desk_me")
        );
        assert_eq!(state.host_update_available(), Some("0.45.0"));
        assert_eq!(state.host_version(), Some("0.44.0"));
        assert_eq!(state.pending_privileged, None);
    }

    #[test]
    fn a_page_that_is_not_json_keeps_the_last_snapshot() {
        let mut state = registered("desk_me");
        state
            .apply_page(&page(json!([host_row(
                desktop_entry(json!({})),
                json!({})
            )])))
            .unwrap();
        let mut bad = page(json!([]));
        bad.body = "not json".into();
        assert!(state.apply_page(&bad).is_err());
        assert_eq!(state.host_version(), Some("0.44.0"));
    }

    #[test]
    fn selects_the_platform_target_and_its_signature() {
        let mut state = registered("desk_me");
        state
            .apply_page(&page(json!([host_row(
                desktop_entry(json!({})),
                json!({})
            )])))
            .unwrap();

        let linux = state
            .desktop_update_for("linux-x64", None)
            .expect("linux-x64");
        assert_eq!(linux.version, "9.0.0");
        assert!(!linux.required);
        assert_eq!(
            linux.download.url,
            "https://dl.example.invalid/d-linux-x64.tar.zst"
        );
        assert_eq!(linux.download.sha256, hex('b'));
        assert_eq!(
            linux.download.signature_url.as_deref(),
            Some("https://dl.example.invalid/d-linux-x64.tar.zst.sig")
        );
        assert_eq!(linux.download.signature_sha256, Some(hex('c')));

        let mac = state
            .desktop_update_for("macos-arm64", None)
            .expect("macos-arm64");
        assert_eq!(mac.download.size, Some(41));
        assert_eq!(mac.download.signature_url, None);

        // A plain-HTTP target is dropped, and a platform without a target gets nothing.
        assert_eq!(state.desktop_update_for("windows-x64", None), None);
        assert_eq!(state.desktop_update_for("linux-arm64", None), None);
    }

    #[test]
    fn rollout_required_and_min_daemon_api_gate_the_download() {
        let id_in = (0..1000)
            .map(|i| format!("desk_{i}"))
            .find(|id| rollout_bucket(id) < 10)
            .unwrap();
        let id_out = (0..1000)
            .map(|i| format!("desk_{i}"))
            .find(|id| rollout_bucket(id) >= 10)
            .unwrap();
        let rows = |extra: Value| page(json!([host_row(desktop_entry(extra), json!({}))]));

        let mut inside = registered(&id_in);
        inside
            .apply_page(&rows(json!({ "rollout_percent": 10 })))
            .unwrap();
        assert!(inside.desktop_update_for("linux-x64", None).is_some());

        let mut outside = registered(&id_out);
        outside
            .apply_page(&rows(json!({ "rollout_percent": 10 })))
            .unwrap();
        assert_eq!(outside.desktop_update_for("linux-x64", None), None);

        outside
            .apply_page(&rows(json!({ "rollout_percent": 0, "required": true })))
            .unwrap();
        let required = outside
            .desktop_update_for("linux-x64", None)
            .expect("required ignores rollout");
        assert!(required.required);

        outside
            .apply_page(&rows(json!({ "rollout_percent": 0 })))
            .unwrap();
        assert_eq!(outside.desktop_update_for("linux-x64", None), None);

        inside
            .apply_page(&rows(json!({ "min_daemon_api": 12 })))
            .unwrap();
        assert_eq!(inside.desktop_update_for("linux-x64", Some(9)), None);
        assert!(inside.desktop_update_for("linux-x64", Some(12)).is_some());
        assert_eq!(inside.desktop_update_for("linux-x64", None), None);

        // Not newer than this build: nothing to offer.
        inside
            .apply_page(&rows(json!({ "version": current_desktop_version() })))
            .unwrap();
        assert_eq!(inside.desktop_update_for("linux-x64", None), None);
    }

    #[test]
    fn compatible_false_on_this_desktops_row_is_incompatible() {
        let mut state = registered("desk_me");
        state
            .apply_page(&page(json!([client_row("desk_me", "0.2.0", true, false)])))
            .unwrap();
        assert!(!state.incompatible_with_daemon());

        state
            .apply_page(&page(json!([client_row("desk_me", "0.2.0", false, false)])))
            .unwrap();
        assert!(state.incompatible_with_daemon());

        // Another client's incompatibility is not ours.
        let mut other = registered("desk_me");
        other
            .apply_page(&page(json!([client_row(
                "desk_other",
                "0.2.0",
                false,
                false
            )])))
            .unwrap();
        assert!(!other.incompatible_with_daemon());
    }

    #[test]
    fn restart_notices_require_matching_success_and_expire_with_daemon_epoch() {
        let mut state = UpdatesState {
            presence: Presence::Pending("op_register".into()),
            ..UpdatesState::default()
        };
        state.settle_registration("other", "succeeded");
        assert!(matches!(state.presence, Presence::Pending(_)));
        state.settle_registration("op_register", "denied");
        assert!(matches!(state.presence, Presence::Failed(_)));
        state.presence = Presence::Pending("op_next".into());
        state.settle_registration("op_next", "succeeded");
        let mut view = page(json!([]));
        state.apply_page(&view).unwrap();
        state.apply_page(&view).unwrap();
        assert_eq!(state.presence, Presence::Registered);
        view.cursor = Some("dmn_test:2:1".into());
        state.apply_page(&view).unwrap();
        assert_eq!(state.presence, Presence::Unregistered);
    }

    #[test]
    fn reload_requested_raises_once_and_clears() {
        let me = current_desktop_version();
        let mut state = UpdatesState {
            my_client_id: "desk_me".into(),
            ..UpdatesState::default()
        };
        // Before this run registers, a row left by an earlier run never prompts a reload.
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, true)]))),
            Ok(false)
        );
        assert_eq!(state.reload, None);

        state.presence = Presence::Registered;
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, false)]))),
            Ok(false)
        );
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, true)]))),
            Ok(true)
        );
        let reload = state.reload.clone().expect("reload");
        assert_eq!(reload.reason, "Host updated");
        assert_eq!(reload.target_version.as_deref(), Some("9.0.0"));
        // Still requested on the next page: no second notice.
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, true)]))),
            Ok(false)
        );
        assert!(state.reload.is_some());
        // A row from an older build of this client ID is not this run's request.
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", "0.0.1", true, true)]))),
            Ok(false)
        );
        assert_eq!(state.reload, None);
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, true)]))),
            Ok(true)
        );
        assert_eq!(
            state.apply_page(&page(json!([client_row("desk_me", me, true, false)]))),
            Ok(false)
        );
        assert_eq!(state.reload, None);
    }

    #[test]
    fn pending_privileged_comes_from_the_host_row() {
        let mut state = registered("desk_me");
        let entry = desktop_entry(json!({}));
        state
            .apply_page(&page(json!([host_row(
                entry.clone(),
                json!({ "pending_privileged": true })
            )])))
            .unwrap();
        assert_eq!(
            state.pending_privileged.as_deref(),
            Some(DEFAULT_PRIVILEGED_COMMAND)
        );

        let hinted = json!({ "pending_privileged": true, "privileged_hint": "sudo sw finalize" });
        state
            .apply_page(&page(
                json!([{ "current": host_row(entry.clone(), hinted) }]),
            ))
            .unwrap();
        assert_eq!(
            state.pending_privileged.as_deref(),
            Some("sudo sw finalize")
        );

        state
            .apply_page(&page(json!([host_row(
                entry,
                json!({ "pending_privileged": false })
            )])))
            .unwrap();
        assert_eq!(state.pending_privileged, None);
    }

    #[test]
    fn platform_keys_and_labels_cover_every_shipped_target() {
        let cases = [
            ("macos", "aarch64", "macos-arm64", "darwin-arm64"),
            ("macos", "x86_64", "macos-x64", "darwin-amd64"),
            ("linux", "x86_64", "linux-x64", "linux-amd64"),
            ("linux", "aarch64", "linux-arm64", "linux-arm64"),
            ("windows", "x86_64", "windows-x64", "windows-amd64"),
            ("windows", "aarch64", "windows-arm64", "windows-arm64"),
        ];
        for (os, arch, key, label) in cases {
            assert_eq!(target_key_for(os, arch), Some(key));
            assert_eq!(platform_label_for(os, arch), Some(label));
        }
        assert_eq!(target_key_for("freebsd", "x86_64"), None);
        assert_eq!(platform_label_for("linux", "riscv64"), None);
        assert!(host_target_key().is_some());
        assert_ne!(daemon_platform_label(), "unknown");
    }

    #[test]
    fn presence_input_names_this_build() {
        let input = presence_input("desk_me");
        assert_eq!(input.client_kind, "somewhere-desktop");
        assert_eq!(input.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            input.api_version,
            Some(sw_client_core::session::CONTRACT_VERSION)
        );
        // Tests run a debug build from `target/`.
        assert_eq!(detect_update_driver(), "source");
    }

    #[test]
    fn version_ordering() {
        assert!(version_is_newer("0.3.0", "0.2.0"));
        assert!(version_is_newer("v1.0.0", "0.9.9"));
        assert!(version_is_newer("0.2.0", "0.2.0-beta.1"));
        assert!(version_is_newer("0.2.0-beta.2", "0.2.0-beta.1"));
        assert!(!version_is_newer("0.2.0", "0.2.0"));
        assert!(!version_is_newer("0.2.0-beta.1", "0.2.0"));
        assert!(!version_is_newer("0.1.9", "0.2.0"));
        assert!(!version_is_newer("garbage", "0.2.0"));
        assert!(!version_is_newer("1.2", "0.2.0"));
    }

    #[test]
    fn client_id_is_made_once_then_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = client_id_path(&dir.path().join("desktop-core.db"));
        assert!(path.ends_with(CLIENT_ID_FILE));
        let first = load_or_create_client_id(&path).unwrap();
        assert!(is_valid_client_id(&first), "{first}");
        assert_eq!(load_or_create_client_id(&path).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // Malformed file is refused (not blindly unlinked).
        std::fs::remove_file(&path).unwrap();
        publish_new_private(&path, b"garbage").unwrap();
        assert!(load_or_create_client_id(&path).is_err());

        // Symlink and overly permissive files are refused.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt as _, symlink};
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(load_or_create_client_id(&path).is_err());
            std::fs::remove_file(&path).unwrap();
            let target = dir.path().join("other-id");
            publish_new_private(&target, first.as_bytes()).unwrap();
            symlink(&target, &path).unwrap();
            assert!(load_or_create_client_id(&path).is_err());
        }
    }

    #[test]
    fn semver_prerelease_compares_numeric_segments_and_prerequisites_fail_closed() {
        assert!(version_is_newer("0.2.0-beta.10", "0.2.0-beta.2"));
        assert!(!version_is_newer("0.2.0-beta.2", "0.2.0-beta.10"));
        assert!(version_is_newer("0.2.0", "0.2.0-beta.10"));

        // Empty client_id must not hash "" into rollout bucket 37.
        let mut state = UpdatesState::default();
        let entry = desktop_entry(json!({ "rollout_percent": 50, "min_daemon_api": 9 }));
        state
            .apply_page(&page(json!([host_row(entry, json!({}))])))
            .unwrap();
        assert!(state.desktop_update_for("linux-x64", Some(9)).is_none());

        // With client ID set, unknown daemon_api (None) must fail closed when min_daemon_api is set.
        state.my_client_id = "desk_00000000000000000000000000000001".into();
        let entry_all = desktop_entry(json!({ "rollout_percent": 100, "min_daemon_api": 9 }));
        state
            .apply_page(&page(json!([host_row(entry_all, json!({}))])))
            .unwrap();
        assert!(state.desktop_update_for("linux-x64", None).is_none());
        assert!(state.desktop_update_for("linux-x64", Some(9)).is_some());
    }

    #[test]
    fn host_check_error_and_operation_pending_privileged_and_cursor_monotonicity() {
        let mut state = UpdatesState {
            my_client_id: FIXTURE_CLIENT_ID.into(),
            presence: Presence::Registered,
            ..UpdatesState::default()
        };
        let err_page = ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_test:1:10".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: json!({
                "rows": [{
                    "key": "host", "kind": "release", "state": "error",
                    "error": { "reason": "SW_UPDATES_MANIFEST_UNREADABLE", "message": "manifest fetch failed" }
                }]
            })
            .to_string(),
        };
        assert_eq!(state.apply_page(&err_page), Ok(false));
        assert_eq!(
            state.host_check_error().as_deref(),
            Some("manifest fetch failed")
        );

        // Older cursor for the same daemon epoch is ignored.
        let stale_page = ViewPage {
            cursor: Some("dmn_test:1:9".into()),
            ..page(json!([host_row(desktop_entry(json!({})), json!({}))]))
        };
        assert_eq!(state.apply_page(&stale_page), Ok(false));
        assert_eq!(
            state.host_check_error().as_deref(),
            Some("manifest fetch failed")
        );

        // Operation output pending_privileged survives View refreshes that omit the field.
        let op = OperationRecord {
            id: "op_1".into(),
            capability: Some(sw_names::HOST_UPGRADE_V1.into()),
            authority: None,
            state: "succeeded".into(),
            terminal: true,
            cancel_requested: false,
            cursor: None,
            epoch: None,
            body: json!({
                "result": {
                    "pending_privileged": true,
                    "privileged_hint": "sudo sw update finalize-privileged"
                }
            })
            .to_string(),
        };
        let priv_update = decode_operation_pending_privileged(&op);
        assert_eq!(
            priv_update,
            Some(Some("sudo sw update finalize-privileged".into()))
        );
        state.apply_operation_pending_privileged(priv_update);
        let newer_page = ViewPage {
            cursor: Some("dmn_test:1:11".into()),
            ..page(json!([host_row(desktop_entry(json!({})), json!({}))]))
        };
        assert_eq!(state.apply_page(&newer_page), Ok(false));
        assert_eq!(
            state.pending_privileged.as_deref(),
            Some("sudo sw update finalize-privileged")
        );
    }

    #[test]
    fn decodes_dev_override_return_channel_and_components_without_inflating_warnings() {
        let mut state = registered("desk_me");
        let rows = json!([
            host_row(
                desktop_entry(json!({})),
                json!({
                    "channel": "canary",
                    "state": "dev_override",
                    "return_to_channel_available": true,
                    "return_to_channel_version": "v0.2.0-canary.42.abcdef1",
                    "return_to_channel_manifest_digest": "sha256:1111222233334444",
                    "dev_override": {
                        "active": true,
                        "version": "0.45.0-dev",
                        "commit": "fdf718e7",
                        "dirty": false,
                        "installed_at": "2026-12-27T12:15:00Z",
                        "return_channel": "canary"
                    }
                })
            ),
            {
                "key": "component:swd",
                "kind": "component",
                "component": "swd",
                "version": "0.45.0",
                "commit": "fdf718e7",
                "channel": "local",
                "dev_override": true,
                "state": "dev_override",
                "installed_path": "/home/me/.local/share/somewhere/current/swd",
                "service_unit": "swd.service"
            },
            {
                "current": {
                    "key": "component:sw-artifact-cache",
                    "kind": "component",
                    "component": "sw-artifact-cache",
                    "version": "0.44.0",
                    "commit": "aaaa1111",
                    "channel": "canary",
                    "dev_override": false,
                    "state": "restart_pending",
                    "installed_path": "/home/me/.local/share/somewhere/current/sw-artifact-cache",
                    "service_unit": "sw-artifact-cache.service",
                    "detail": "Running PID 412 still executes previous binary."
                }
            },
            {
                "key": "component:sw",
                "kind": "component",
                "component": "sw",
                "version": "0.45.0",
                "commit": "fdf718e7",
                "channel": "canary",
                "dev_override": false,
                "state": "path_shadow",
                "installed_path": "/home/me/.local/bin/sw",
                "shadow_path": "/usr/local/bin/sw"
            },
            {
                "key": "component:io-fabric",
                "kind": "component",
                "component": "io-fabric",
                "version": "0.1.0",
                "commit": "1234567",
                "channel": "canary",
                "dev_override": false,
                "state": "ok",
                "installed_path": "/home/me/.local/bin/io-fabric"
            }
        ]);
        assert_eq!(state.apply_page(&page(rows)), Ok(false));
        let ov = state.dev_override.as_ref().expect("dev_override");
        assert!(ov.active);
        assert_eq!(ov.commit, "fdf718e7");
        assert_eq!(ov.return_channel.as_deref(), Some("canary"));
        assert!(state.return_to_channel_available);
        assert_eq!(
            state.return_channel_target(),
            Some(ReturnToChannelTarget {
                channel: "canary".into(),
                version: "v0.2.0-canary.42.abcdef1".into(),
                manifest_digest: "sha256:1111222233334444".into(),
            })
        );
        assert_eq!(state.components.len(), 4);
        // Only restart_pending and path_shadow count as warnings; dev_override and ok do not.
        assert_eq!(state.component_warning_count(), 2);

        // A host with only dev_override components has zero warnings.
        let mut calm = registered("desk_me");
        calm.apply_page(&page(json!([{
            "key": "component:somewhere-desktop",
            "kind": "component",
            "component": "somewhere-desktop",
            "version": "0.2.0",
            "commit": "77c8f0f",
            "channel": "local",
            "dev_override": true,
            "state": "dev_override",
            "installed_path": "/Applications/Somewhere.app/Contents/MacOS/somewhere-desktop"
        }])))
        .unwrap();
        assert_eq!(calm.component_warning_count(), 0);
    }

    #[test]
    fn return_channel_target_refuses_unavailable_local_channel_or_dev_version() {
        let mut state = registered("desk_me");
        state.dev_override = Some(DevOverrideInfo {
            active: true,
            version: Some("dev-20261227T010000Z-abcdef1".into()),
            commit: "abcdef1".into(),
            dirty: false,
            installed_at: "2026-12-27T01:00:00Z".into(),
            return_channel: Some("canary".into()),
        });
        state.return_to_channel_version = Some("v0.2.0-canary.42.abcdef1".into());
        state.return_to_channel_manifest_digest = Some("sha256:deadbeef".into());

        // Unavailable must refuse even with return_channel and version populated.
        state.return_to_channel_available = false;
        assert_eq!(state.return_channel_target(), None);

        // Available with valid signed channel, version, and digest succeeds.
        state.return_to_channel_available = true;
        assert_eq!(
            state.return_channel_target(),
            Some(ReturnToChannelTarget {
                channel: "canary".into(),
                version: "v0.2.0-canary.42.abcdef1".into(),
                manifest_digest: "sha256:deadbeef".into(),
            })
        );

        // Missing or blank manifest digest must disable Return to channel.
        state.return_to_channel_manifest_digest = None;
        assert_eq!(state.return_channel_target(), None);
        state.return_to_channel_manifest_digest = Some(String::new());
        assert_eq!(state.return_channel_target(), None);
        state.return_to_channel_manifest_digest = Some("   ".into());
        assert_eq!(state.return_channel_target(), None);
        state.return_to_channel_manifest_digest = Some("sha256:deadbeef".into());

        // Local dev-* version must be rejected.
        state.return_to_channel_version = Some("dev-20261227T010000Z-abcdef1".into());
        assert_eq!(state.return_channel_target(), None);

        // Empty version must be rejected.
        state.return_to_channel_version = Some("   ".into());
        assert_eq!(state.return_channel_target(), None);

        // Non-signed return channels ("local", "") must be rejected.
        state.return_to_channel_version = Some("v0.2.0-canary.42.abcdef1".into());
        if let Some(ov) = state.dev_override.as_mut() {
            ov.return_channel = Some("local".into());
        }
        assert_eq!(state.return_channel_target(), None);
        if let Some(ov) = state.dev_override.as_mut() {
            ov.return_channel = Some(String::new());
        }
        assert_eq!(state.return_channel_target(), None);

        // Inactive override must be rejected.
        if let Some(ov) = state.dev_override.as_mut() {
            ov.return_channel = Some("stable".into());
            ov.active = false;
        }
        assert_eq!(state.return_channel_target(), None);
    }

    #[test]
    fn preserves_per_host_component_identity_and_counts_peer_warnings() {
        let mut state = registered("desk_me");
        let rows = json!([
            {
                "owner": "peer-b",
                "current": {
                    "key": "component:swd",
                    "kind": "component",
                    "component": "swd",
                    "version": "0.44.0",
                    "commit": "bbbb2222",
                    "channel": "canary",
                    "state": "restart_pending",
                    "installed_path": "/home/me/.local/share/somewhere/current/swd",
                    "service_unit": "swd.service"
                }
            },
            {
                "key": "component:swd",
                "kind": "component",
                "component": "swd",
                "version": "0.45.0",
                "commit": "aaaa1111",
                "channel": "canary",
                "state": "ok",
                "installed_path": "/home/me/.local/share/somewhere/current/swd",
                "service_unit": "swd.service"
            },
            {
                "origin": "local",
                "current": {
                    "key": "component:sw",
                    "kind": "component",
                    "component": "sw",
                    "version": "0.45.0",
                    "commit": "aaaa1111",
                    "channel": "canary",
                    "state": "ok",
                    "installed_path": "/home/me/.local/bin/sw"
                }
            },
            {
                "key": "component:io-fabric",
                "kind": "component",
                "host": "peer-a",
                "component": "io-fabric",
                "version": "0.1.0",
                "commit": "1111aaaa",
                "channel": "canary",
                "state": "ok",
                "installed_path": "/home/me/.local/bin/io-fabric"
            }
        ]);
        assert_eq!(state.apply_page(&page(rows)), Ok(false));
        let keys: Vec<(Option<&str>, &str)> = state
            .components
            .iter()
            .map(|c| (c.host.as_deref(), c.component.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                (None, "sw"),
                (None, "swd"),
                (Some("peer-a"), "io-fabric"),
                (Some("peer-b"), "swd"),
            ]
        );
        assert_eq!(state.component_warning_count(), 1);
    }

    #[test]
    fn local_release_row_ignores_replicated_peer_rows_in_any_order() {
        let peer_row = json!({
            "owner": "dmn_peer",
            "origin": "dmn_peer",
            "current": host_row(
                desktop_entry(json!({})),
                json!({
                    "channel": "canary",
                    "current_version": "0.99.0",
                    "available_version": "1.0.0",
                    "pending_privileged": true,
                    "privileged_hint": "sudo peer-cmd",
                    "return_to_channel_available": true,
                    "return_to_channel_version": "v9.9.9-canary.1",
                    "return_to_channel_manifest_digest": "sha256:peer",
                    "dev_override": {
                        "active": true,
                        "version": "dev-peer",
                        "commit": "deadbeef",
                        "dirty": false,
                        "installed_at": "2026-12-27T01:00:00Z",
                        "return_channel": "canary"
                    }
                })
            )
        });
        let local_row = json!({
            "owner": "dmn_test",
            "origin": "dmn_test",
            "current": host_row(
                desktop_entry(json!({})),
                json!({
                    "channel": "beta",
                    "current_version": "0.44.0",
                    "available_version": "0.45.0",
                    "return_to_channel_available": true,
                    "return_to_channel_version": "v0.45.0-beta.2",
                    "return_to_channel_manifest_digest": "sha256:local",
                    "dev_override": {
                        "active": true,
                        "version": "dev-local",
                        "commit": "1234567",
                        "dirty": false,
                        "installed_at": "2026-12-27T02:00:00Z",
                        "return_channel": "beta"
                    }
                })
            )
        });
        let expected_target = Some(ReturnToChannelTarget {
            channel: "beta".into(),
            version: "v0.45.0-beta.2".into(),
            manifest_digest: "sha256:local".into(),
        });

        // Both row orders must select the local row only.
        for rows in [
            json!([peer_row.clone(), local_row.clone()]),
            json!([local_row, peer_row.clone()]),
        ] {
            let mut state = registered("desk_me");
            assert_eq!(state.apply_page(&page(rows)), Ok(false));
            assert_eq!(state.host_version(), Some("0.44.0"));
            assert_eq!(state.pending_privileged, None);
            assert_eq!(state.return_channel_target(), expected_target);
        }

        // Peer row spoofing `current.host = "local"` must still be rejected.
        let spoofed_peer = json!({
            "owner": "dmn_peer",
            "origin": "dmn_peer",
            "current": host_row(
                desktop_entry(json!({})),
                json!({
                    "host": "local",
                    "return_to_channel_available": true,
                    "return_to_channel_version": "v9.9.9-canary.1",
                    "return_to_channel_manifest_digest": "sha256:spoof",
                    "dev_override": {
                        "active": true,
                        "version": "dev-spoof",
                        "commit": "bad0000",
                        "dirty": false,
                        "installed_at": "2026-12-27T01:00:00Z",
                        "return_channel": "canary"
                    }
                })
            )
        });
        for rows in [json!([peer_row]), json!([spoofed_peer])] {
            let mut state = registered("desk_me");
            assert_eq!(state.apply_page(&page(rows)), Ok(false));
            assert_eq!(state.snapshot.host, None);
            assert_eq!(state.dev_override, None);
            assert!(!state.return_to_channel_available);
            assert_eq!(state.return_to_channel_version, None);
            assert_eq!(state.return_to_channel_manifest_digest, None);
            assert_eq!(state.pending_privileged, None);
            assert_eq!(state.return_channel_target(), None);
        }
    }

    #[test]
    fn desktop_update_channel_prefers_signed_channel_over_local() {
        // Host on `local` with active `dev_override.return_channel = "canary"`.
        let mut via_override = registered("desk_me");
        let rows = json!([host_row(
            desktop_entry(json!({})),
            json!({
                "channel": "local",
                "return_to_channel_available": true,
                "return_to_channel_version": "v0.2.0-canary.42",
                "return_to_channel_manifest_digest": "sha256:canary",
                "dev_override": {
                    "active": true,
                    "version": "dev-local",
                    "commit": "abcdef1",
                    "dirty": false,
                    "installed_at": "2026-12-27T01:00:00Z",
                    "return_channel": "canary"
                }
            })
        )]);
        assert_eq!(via_override.apply_page(&page(rows)), Ok(false));
        let update = via_override
            .desktop_update_for("linux-x64", None)
            .expect("desktop update");
        assert_eq!(update.channel, "canary");

        // Explicit signed `clients["somewhere-desktop"]["channel"]` wins even without override.
        let mut via_entry = registered("desk_me");
        let rows_entry = json!([host_row(
            desktop_entry(json!({ "channel": "canary" })),
            json!({ "channel": "local" })
        )]);
        assert_eq!(via_entry.apply_page(&page(rows_entry)), Ok(false));
        let update_entry = via_entry
            .desktop_update_for("linux-x64", None)
            .expect("desktop update");
        assert_eq!(update_entry.channel, "canary");

        // Explicit signed `manifest_channel` on host row resolves when entry omits `channel`.
        let mut via_manifest = registered("desk_me");
        let rows_manifest = json!([host_row(
            desktop_entry(json!({})),
            json!({ "channel": "local", "manifest_channel": "beta" })
        )]);
        assert_eq!(via_manifest.apply_page(&page(rows_manifest)), Ok(false));
        let update_manifest = via_manifest
            .desktop_update_for("linux-x64", None)
            .expect("desktop update");
        assert_eq!(update_manifest.channel, "beta");

        // Stable host with active canary override AND confirmed canary return manifest
        // must record `canary` (not `stable`).
        let mut stable_with_canary_return = registered("desk_me");
        let rows_stable_return = json!([host_row(
            desktop_entry(json!({})),
            json!({
                "channel": "stable",
                "return_to_channel_available": true,
                "return_to_channel_version": "v0.2.0-canary.42",
                "return_to_channel_manifest_digest": "sha256:canary",
                "dev_override": {
                    "active": true,
                    "version": "dev-local",
                    "commit": "abcdef1",
                    "dirty": false,
                    "installed_at": "2026-12-27T01:00:00Z",
                    "return_channel": "canary"
                }
            })
        )]);
        assert_eq!(
            stable_with_canary_return.apply_page(&page(rows_stable_return)),
            Ok(false)
        );
        let update_confirmed = stable_with_canary_return
            .desktop_update_for("linux-x64", None)
            .expect("desktop update");
        assert_eq!(update_confirmed.channel, "canary");

        // Stable host with active canary override but unconfirmed return manifest
        // (`return_to_channel_available == false`, meaning `swd` served a `stable` manifest)
        // must keep `stable`.
        let mut stable_without_canary_return = registered("desk_me");
        let rows_stable_only = json!([host_row(
            desktop_entry(json!({})),
            json!({
                "channel": "stable",
                "return_to_channel_available": false,
                "dev_override": {
                    "active": true,
                    "version": "dev-local",
                    "commit": "abcdef1",
                    "dirty": false,
                    "installed_at": "2026-12-27T01:00:00Z",
                    "return_channel": "canary"
                }
            })
        )]);
        assert_eq!(
            stable_without_canary_return.apply_page(&page(rows_stable_only)),
            Ok(false)
        );
        let update_unconfirmed = stable_without_canary_return
            .desktop_update_for("linux-x64", None)
            .expect("desktop update");
        assert_eq!(update_unconfirmed.channel, "stable");
    }

    #[test]
    fn local_authority_component_row_maps_to_local_host() {
        let mut state = UpdatesState::default();
        let rows = json!([
            {
                "owner": "dmn_local",
                "current": {
                    "key": "component:swd",
                    "kind": "component",
                    "component": "swd",
                    "version": "0.2.0",
                    "state": "ok"
                }
            },
            {
                "owner": "dmn_peer",
                "current": {
                    "key": "component:swd",
                    "kind": "component",
                    "component": "swd",
                    "version": "0.2.0",
                    "state": "restart_pending"
                }
            }
        ]);
        let mut view = page(rows);
        view.cursor = Some("dmn_local:1:20".into());
        assert_eq!(state.apply_page(&view), Ok(false));
        assert_eq!(state.components.len(), 2);
        assert_eq!(state.components[0].host, None);
        assert_eq!(state.components[0].component, "swd");
        assert_eq!(state.components[1].host.as_deref(), Some("dmn_peer"));
    }

    #[test]
    fn fixture_shows_every_signal() {
        let state = UpdatesState::fixture();
        assert!(state.loaded);
        assert!(state.reload.is_some());
        assert!(state.pending_privileged.is_some());
        assert_eq!(state.host_update_available(), Some("0.45.0"));
        assert!(state.available_desktop_download(None).is_some());
        assert!(!state.incompatible_with_daemon());
    }
}

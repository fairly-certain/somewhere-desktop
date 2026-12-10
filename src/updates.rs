//! Desktop update and fleet-convergence state folded from `swd`'s `updates` View.
//!
//! The View carries the host's release row (with the per-client download catalogue), one
//! presence row per registered thin client, and the release quarantines and decision snoozes
//! Fleet Convergence uses. This module decodes it through
//! [`UpdatesConvergenceSnapshot`], picks this desktop's own presence row, and answers the
//! questions the UI asks: is a desktop or host update available, is this build compatible with
//! the daemon, did `swd` ask this desktop to reload (`client.reload_requested`), and is a
//! privileged host step pending. The self-updater that acts on these answers is Phase 3.

use std::path::{Path, PathBuf};

use serde_json::Value;
use sw_client_core::{
    ClientDownload, ClientPresence, ClientPresenceInput, UpdatesConvergenceSnapshot, ViewPage,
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

/// A newer desktop build this host's catalogue offers for this platform and client ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesktopUpdate {
    pub(crate) version: String,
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
    /// The command a person runs to finish a host update that needs root.
    pub(crate) pending_privileged: Option<String>,
    /// An `updates.check.v1` request is in flight.
    pub(crate) checking: bool,
}

impl UpdatesState {
    /// Folds one complete `updates` View page. Returns `Ok(true)` when the page newly raises a
    /// reload request for this desktop. A page that does not decode leaves the state unchanged.
    pub(crate) fn apply_page(&mut self, page: &ViewPage) -> Result<bool, String> {
        let snapshot =
            UpdatesConvergenceSnapshot::from_view_page(page).map_err(|e| e.to_string())?;
        self.snapshot = snapshot;
        self.loaded = true;
        self.pending_privileged = decode_pending_privileged(page);
        Ok(self.refresh_reload())
    }

    /// Recomputes the reload request from this desktop's row; returns true on a new request.
    ///
    /// The row is authoritative only after this process registered: registering clears any
    /// reload asked of an earlier run, so a stale row never prompts a fresh launch to reload.
    pub(crate) fn refresh_reload(&mut self) -> bool {
        if self.presence != Presence::Registered {
            return false;
        }
        let was_requested = self.reload.is_some();
        let current = current_desktop_version();
        self.reload = self
            .my_client_row()
            .filter(|row| row.reload_requested && row.version == current)
            .map(|row| ReloadRequest {
                reason: row.reload_reason.clone().unwrap_or_default(),
                target_version: row.reload_target_version.clone(),
            });
        !was_requested && self.reload.is_some()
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
        let entry = self.snapshot.host.as_ref()?.clients.get(CLIENT_KIND)?;
        if !version_is_newer(&entry.version, current_desktop_version())
            || !entry.in_rollout(&self.my_client_id)
        {
            return None;
        }
        if let (Some(min), Some(api)) = (entry.min_daemon_api, daemon_api)
            && min > u64::from(api)
        {
            return None;
        }
        Some(DesktopUpdate {
            version: entry.version.clone(),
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

/// Reads `pending_privileged` and its command from the host release row, when `swd` reports it.
fn decode_pending_privileged(page: &ViewPage) -> Option<String> {
    let body: Value = serde_json::from_str(&page.body).ok()?;
    let host = body.get("rows")?.as_array()?.iter().rev().find_map(|row| {
        let cur = row.get("current").unwrap_or(row);
        (cur.get("kind").and_then(Value::as_str) == Some("release")).then_some(cur)
    })?;
    if host.get("pending_privileged").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let hint = host
        .get("privileged_hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|h| !h.is_empty());
    Some(hint.unwrap_or(DEFAULT_PRIVILEGED_COMMAND).to_owned())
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

/// How this desktop gets updated. Phase 3 replaces this with full install-method detection;
/// until then a debug build or a binary inside a Cargo `target/` directory is `source` and
/// anything else is `unknown`.
#[must_use]
pub(crate) fn detect_update_driver() -> &'static str {
    let exe = std::env::current_exe().ok();
    update_driver_for(exe.as_deref(), cfg!(debug_assertions))
}

pub(crate) fn update_driver_for(exe: Option<&Path>, debug_build: bool) -> &'static str {
    let in_cargo_target = exe.is_some_and(|p| p.components().any(|c| c.as_os_str() == "target"));
    if debug_build || in_cargo_target {
        "source"
    } else {
        "unknown"
    }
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
/// A leading `v` is ignored; a release outranks its pre-releases; unparseable is never newer.
pub(crate) fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<([u64; 3], Option<&str>)> {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v.split('+').next()?, None),
        };
        let mut parts = core.split('.').map(|n| n.parse::<u64>().ok());
        let triple = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some((triple, pre))
    }
    let (Some((cand, cand_pre)), Some((cur, cur_pre))) = (parse(candidate), parse(current)) else {
        return false;
    };
    match cand.cmp(&cur) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (cand_pre, cur_pre) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => a > b,
            _ => false,
        },
    }
}

/// Where this desktop keeps its stable client ID: next to its client-core store.
#[must_use]
pub(crate) fn client_id_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(CLIENT_ID_FILE)
}

/// Loads this desktop's client ID, or makes one (`desk_` + 32 hex digits, owner-only).
pub(crate) fn load_or_create_client_id(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if is_valid_client_id(text.trim()) => return Ok(text.trim().to_owned()),
        Ok(_) => std::fs::remove_file(path).map_err(|e| {
            format!(
                "Couldn't replace the malformed client ID at {}: {e}",
                path.display()
            )
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "Couldn't read the client ID at {}: {err}",
                path.display()
            ));
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("Couldn't make a client ID: {e}"))?;
    let id: String = std::iter::once(CLIENT_ID_PREFIX.to_owned())
        .chain(bytes.iter().map(|b| format!("{b:02x}")))
        .collect();
    match write_new_private(path, id.as_bytes()) {
        Ok(()) => Ok(id),
        // Another process won the race: use what it wrote.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::read_to_string(path)
                .map(|t| t.trim().to_owned())
                .map_err(|e| format!("Couldn't read the client ID at {}: {e}", path.display()))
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
    reason = "debt(files): desktop client creates its 0600 client ID once with create_new + sync_all"
)]
fn write_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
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
        assert!(inside.desktop_update_for("linux-x64", None).is_some());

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
        assert_eq!(
            update_driver_for(
                Some(Path::new("/repo/target/debug/somewhere-desktop")),
                false
            ),
            "source"
        );
        assert_eq!(
            update_driver_for(Some(Path::new("/opt/somewhere/somewhere-desktop")), true),
            "source"
        );
        assert_eq!(
            update_driver_for(Some(Path::new("/opt/somewhere/somewhere-desktop")), false),
            "unknown"
        );
        assert_eq!(update_driver_for(None, false), "unknown");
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
        std::fs::remove_file(&path).unwrap();
        write_new_private(&path, b"garbage").unwrap();
        let replaced = load_or_create_client_id(&path).unwrap();
        assert!(is_valid_client_id(&replaced));
        assert_ne!(replaced, first);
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

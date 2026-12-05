//! Host configuration (`~/.config/somewhere/config.toml`) and daemon saved-approvals
//! (`~/.config/somewhere/saved-approvals.yaml`) models, comment-preserving persistence, and UI form state.

use std::path::{Path, PathBuf};

use rune::TextEdit;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use crate::backend::BackendCommand;
pub(crate) use crate::host_approvals::{
    SavedApprovalRule, infer_local_principal, parse_saved_approvals, write_private_atomic,
    write_saved_approvals,
};
use crate::state::AppState;

pub(crate) const UPDATE_CHANNELS: &[&str] = &["stable", "beta", "canary", "local"];
pub(crate) const VPN_PLACEMENTS: &[(&str, &str)] =
    &[("", "Unset"), ("remote", "Remote"), ("native", "Native")];
/// Default Docker workspace image matching `DefaultDockerWorkspaceImage` in the `somewhere` CLI.
pub(crate) const DEFAULT_DOCKER_WORKSPACE_IMAGE: &str =
    "ubuntu:24.04@sha256:68ee22004a9109b44973313b02ff7b1de250f1de0f5ecb628d73f579aaff33ac";

/// Typed snapshot of common user-editable Somewhere host settings from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostConfigValues {
    pub(crate) default_context: String,
    pub(crate) machines_idle_timeout: String,
    pub(crate) machines_memory_mib: String,
    pub(crate) machines_mirror_refresh: String,
    pub(crate) updates_channel: String,
    pub(crate) updates_check_interval: String,
    pub(crate) updates_idle_auto_apply: bool,
    pub(crate) allowance_max_usd_per_run: String,
    pub(crate) allowance_max_usd_per_day: String,
    pub(crate) allowance_max_concurrent: String,
    pub(crate) vpn_placement: String,
    pub(crate) network_propagate_proxy: bool,
    pub(crate) network_ca_bundle_path: String,
}

/// Snapshot loaded from `~/.config/somewhere/` by the background worker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostConfigSnapshot {
    pub(crate) config_dir: PathBuf,
    pub(crate) config_path: PathBuf,
    pub(crate) config_exists: bool,
    pub(crate) approvals_path: PathBuf,
    pub(crate) policy_exists: bool,
    pub(crate) default_principal: String,
    pub(crate) active_context: String,
    pub(crate) values: HostConfigValues,
    pub(crate) saved_approvals: Vec<SavedApprovalRule>,
}

/// Editable UI state for Somewhere host settings and saved approvals in Settings.
#[derive(Debug, Clone, Default)]
pub(crate) struct HostConfigState {
    pub(crate) loaded: bool,
    pub(crate) saving: bool,
    pub(crate) restart_recommended: bool,
    pub(crate) config_path: PathBuf,
    pub(crate) approvals_path: PathBuf,
    pub(crate) policy_exists: bool,
    pub(crate) default_principal: String,
    pub(crate) saved_approvals: Vec<SavedApprovalRule>,
    pub(crate) error: Option<String>,
    // Form buffers for `config.toml`
    pub(crate) default_context: TextEdit,
    pub(crate) idle_timeout: TextEdit,
    pub(crate) memory_mib: TextEdit,
    pub(crate) mirror_refresh: TextEdit,
    pub(crate) update_channel_idx: usize,
    pub(crate) update_check_interval: TextEdit,
    pub(crate) idle_auto_apply: bool,
    pub(crate) max_usd_per_run: TextEdit,
    pub(crate) max_usd_per_day: TextEdit,
    pub(crate) max_concurrent: TextEdit,
    pub(crate) vpn_placement_idx: usize,
    pub(crate) propagate_proxy: bool,
    pub(crate) ca_bundle_path: TextEdit,
    // Form buffer for adding a saved approval rule
    pub(crate) new_approval_action: TextEdit,
}

impl HostConfigState {
    pub(crate) fn apply_snapshot(&mut self, snap: HostConfigSnapshot) {
        self.loaded = true;
        self.saving = false;
        self.config_path = snap.config_path;
        self.approvals_path = snap.approvals_path;
        self.policy_exists = snap.policy_exists;
        self.default_principal = snap.default_principal;
        self.saved_approvals = snap.saved_approvals;
        self.default_context.text = snap.values.default_context;
        self.idle_timeout.text = snap.values.machines_idle_timeout;
        self.memory_mib.text = snap.values.machines_memory_mib;
        self.mirror_refresh.text = snap.values.machines_mirror_refresh;
        self.update_channel_idx = UPDATE_CHANNELS
            .iter()
            .position(|c| *c == snap.values.updates_channel)
            .unwrap_or(0);
        self.update_check_interval.text = snap.values.updates_check_interval;
        self.idle_auto_apply = snap.values.updates_idle_auto_apply;
        self.max_usd_per_run.text = snap.values.allowance_max_usd_per_run;
        self.max_usd_per_day.text = snap.values.allowance_max_usd_per_day;
        self.max_concurrent.text = snap.values.allowance_max_concurrent;
        self.vpn_placement_idx = VPN_PLACEMENTS
            .iter()
            .position(|(slug, _)| *slug == snap.values.vpn_placement)
            .unwrap_or(0);
        self.propagate_proxy = snap.values.network_propagate_proxy;
        self.ca_bundle_path.text = snap.values.network_ca_bundle_path;
    }

    #[must_use]
    pub(crate) fn to_values(&self) -> HostConfigValues {
        HostConfigValues {
            default_context: self.default_context.text.trim().to_owned(),
            machines_idle_timeout: self.idle_timeout.text.trim().to_owned(),
            machines_memory_mib: self.memory_mib.text.trim().to_owned(),
            machines_mirror_refresh: self.mirror_refresh.text.trim().to_owned(),
            updates_channel: UPDATE_CHANNELS
                .get(self.update_channel_idx)
                .copied()
                .unwrap_or("stable")
                .to_owned(),
            updates_check_interval: self.update_check_interval.text.trim().to_owned(),
            updates_idle_auto_apply: self.idle_auto_apply,
            allowance_max_usd_per_run: self.max_usd_per_run.text.trim().to_owned(),
            allowance_max_usd_per_day: self.max_usd_per_day.text.trim().to_owned(),
            allowance_max_concurrent: self.max_concurrent.text.trim().to_owned(),
            vpn_placement: VPN_PLACEMENTS
                .get(self.vpn_placement_idx)
                .map_or("", |(slug, _)| *slug)
                .to_owned(),
            network_propagate_proxy: self.propagate_proxy,
            network_ca_bundle_path: self.ca_bundle_path.text.trim().to_owned(),
        }
    }
}

/// Resolves `~/.config/somewhere` (honoring `XDG_CONFIG_HOME` on Linux).
#[must_use]
pub(crate) fn resolve_config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("somewhere");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".config").join("somewhere");
    }
    PathBuf::from(".config").join("somewhere")
}

/// Resolves the active workspace context from `SOMEWHERE_CONTEXT`, `<dir>/active-context`,
/// `default_context` in `config.toml`, or `"default"`.
#[must_use]
pub(crate) fn resolve_active_context(dir: &Path, default_context: &str) -> String {
    if let Ok(env_ctx) = std::env::var("SOMEWHERE_CONTEXT") {
        let trimmed = env_ctx.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("active-context")) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let trimmed_default = default_context.trim();
    if !trimmed_default.is_empty() {
        return trimmed_default.to_owned();
    }
    "default".into()
}

/// Loads `~/.config/somewhere/config.toml` and `saved-approvals.yaml`.
#[must_use]
pub(crate) fn load_host_config_dir(dir: &Path) -> HostConfigSnapshot {
    let config_path = dir.join("config.toml");
    let approvals_path = dir.join("saved-approvals.yaml");
    let policy_exists = dir.join("policy.yaml").is_file();
    let config_exists = config_path.is_file();
    let values = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|raw| parse_host_config_toml(&raw).ok())
        .unwrap_or_default();
    let active_context = resolve_active_context(dir, &values.default_context);
    let saved_approvals = std::fs::read_to_string(&approvals_path)
        .ok()
        .map(|raw| parse_saved_approvals(&raw))
        .unwrap_or_default();
    let default_principal = saved_approvals
        .iter()
        .find(|r| !r.principal.is_empty())
        .map(|r| r.principal.clone())
        .unwrap_or_else(infer_local_principal);
    HostConfigSnapshot {
        config_dir: dir.to_path_buf(),
        config_path,
        config_exists,
        approvals_path,
        policy_exists,
        default_principal,
        active_context,
        values,
        saved_approvals,
    }
}

fn str_item(item: Option<&Item>) -> String {
    item.and_then(Item::as_str).unwrap_or("").to_owned()
}

fn num_item(item: Option<&Item>) -> String {
    if let Some(i) = item.and_then(Item::as_integer) {
        return i.to_string();
    }
    if let Some(f) = item.and_then(Item::as_float) {
        return format!("{f}");
    }
    String::new()
}

fn bool_item(item: Option<&Item>) -> bool {
    item.and_then(Item::as_bool).unwrap_or(false)
}

/// Parses common host settings from `config.toml`.
pub(crate) fn parse_host_config_toml(raw: &str) -> Result<HostConfigValues, String> {
    let doc: DocumentMut = raw.parse().map_err(|e| format!("parse config.toml: {e}"))?;
    let machines = doc.get("machines").and_then(Item::as_table);
    let updates = doc.get("updates").and_then(Item::as_table);
    let placement = doc.get("placement").and_then(Item::as_table);
    let allowance = placement
        .and_then(|p| p.get("allowance"))
        .and_then(Item::as_table);
    let vpn = doc.get("vpn").and_then(Item::as_table);
    let network = doc.get("network").and_then(Item::as_table);

    Ok(HostConfigValues {
        default_context: str_item(doc.get("default_context")),
        machines_idle_timeout: str_item(machines.and_then(|t| t.get("idle_timeout"))),
        machines_memory_mib: num_item(machines.and_then(|t| t.get("memory_mib"))),
        machines_mirror_refresh: str_item(machines.and_then(|t| t.get("mirror_refresh"))),
        updates_channel: {
            let c = str_item(updates.and_then(|t| t.get("channel")));
            if c.is_empty() { "stable".into() } else { c }
        },
        updates_check_interval: str_item(updates.and_then(|t| t.get("check_interval"))),
        updates_idle_auto_apply: bool_item(updates.and_then(|t| t.get("idle_auto_apply"))),
        allowance_max_usd_per_run: num_item(allowance.and_then(|t| t.get("max_usd_per_run"))),
        allowance_max_usd_per_day: num_item(allowance.and_then(|t| t.get("max_usd_per_day"))),
        allowance_max_concurrent: num_item(
            allowance.and_then(|t| t.get("max_concurrent_sandboxes")),
        ),
        vpn_placement: str_item(vpn.and_then(|t| t.get("placement"))),
        network_propagate_proxy: bool_item(network.and_then(|t| t.get("propagate_proxy"))),
        network_ca_bundle_path: str_item(network.and_then(|t| t.get("ca_bundle_path"))),
    })
}

fn validate_duration_opt(field: &str, raw: &str) -> Result<(), String> {
    let t = raw.trim();
    if t.is_empty() || t == "0" {
        return Ok(());
    }
    let valid = t
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, 's' | 'm' | 'h' | 'd'))
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars()
            .last()
            .is_some_and(|c| matches!(c, 's' | 'm' | 'h' | 'd'));
    if !valid {
        return Err(format!(
            "{field} must be a duration like 15m, 1h30m, or 0 (got {t:?})"
        ));
    }
    Ok(())
}

/// Validates user-entered host settings before mutating `config.toml`.
pub(crate) fn validate_host_config(v: &HostConfigValues) -> Result<(), String> {
    validate_duration_opt("machines.idle_timeout", &v.machines_idle_timeout)?;
    validate_duration_opt("machines.mirror_refresh", &v.machines_mirror_refresh)?;
    validate_duration_opt("updates.check_interval", &v.updates_check_interval)?;
    if !v.machines_memory_mib.is_empty() {
        let mem: u64 = v
            .machines_memory_mib
            .parse()
            .map_err(|_| "machines.memory_mib must be a positive integer (MiB)".to_owned())?;
        if mem < 256 {
            return Err("machines.memory_mib must be at least 256 MiB".into());
        }
    }
    if !v.updates_channel.is_empty() && !UPDATE_CHANNELS.contains(&v.updates_channel.as_str()) {
        return Err(format!(
            "updates.channel must be one of {}",
            UPDATE_CHANNELS.join(", ")
        ));
    }
    for (name, raw) in [
        (
            "placement.allowance.max_usd_per_run",
            &v.allowance_max_usd_per_run,
        ),
        (
            "placement.allowance.max_usd_per_day",
            &v.allowance_max_usd_per_day,
        ),
    ] {
        if !raw.is_empty() {
            let n: f64 = raw
                .parse()
                .map_err(|_| format!("{name} must be a non-negative number"))?;
            if !n.is_finite() || n < 0.0 {
                return Err(format!("{name} must be finite and >= 0"));
            }
        }
    }
    if !v.allowance_max_concurrent.is_empty() {
        let n: u32 = v.allowance_max_concurrent.parse().map_err(|_| {
            "placement.allowance.max_concurrent_sandboxes must be a positive integer".to_owned()
        })?;
        if n == 0 {
            return Err("placement.allowance.max_concurrent_sandboxes must be >= 1".into());
        }
    }
    if !v.vpn_placement.is_empty() && !matches!(v.vpn_placement.as_str(), "remote" | "native") {
        return Err("vpn.placement must be remote, native, or empty".into());
    }
    Ok(())
}

fn ensure_table<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut Table, String> {
    if !doc.get(name).is_some_and(Item::is_table) {
        let mut tbl = Table::new();
        tbl.set_implicit(false);
        doc[name] = Item::Table(tbl);
    }
    doc.get_mut(name)
        .and_then(Item::as_table_mut)
        .ok_or_else(|| format!("config.toml key '{name}' could not be opened as a table"))
}

fn set_or_remove_str(tbl: &mut Table, key: &str, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        tbl.remove(key);
    } else {
        tbl[key] = value(trimmed);
    }
}

fn read_optional_toml(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(raw),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

/// Applies `values` to `config.toml` while preserving all comments and unrelated tables.
pub(crate) fn save_host_config_toml(path: &Path, values: &HostConfigValues) -> Result<(), String> {
    validate_host_config(values)?;
    let existing = read_optional_toml(path)?;
    let mut doc: DocumentMut = existing
        .parse()
        .map_err(|e| format!("parse {}: {e}", path.display()))?;

    if values.default_context.trim().is_empty() {
        doc.remove("default_context");
    } else {
        doc["default_context"] = value(values.default_context.trim());
    }

    if !values.machines_idle_timeout.is_empty()
        || !values.machines_memory_mib.is_empty()
        || !values.machines_mirror_refresh.is_empty()
        || doc.contains_key("machines")
    {
        let m = ensure_table(&mut doc, "machines")?;
        set_or_remove_str(m, "idle_timeout", &values.machines_idle_timeout);
        if values.machines_memory_mib.is_empty() {
            m.remove("memory_mib");
        } else if let Ok(n) = values.machines_memory_mib.parse::<i64>() {
            m["memory_mib"] = value(n);
        }
        set_or_remove_str(m, "mirror_refresh", &values.machines_mirror_refresh);
    }

    if values.updates_channel != "stable"
        || !values.updates_check_interval.is_empty()
        || values.updates_idle_auto_apply
        || doc.contains_key("updates")
    {
        let u = ensure_table(&mut doc, "updates")?;
        set_or_remove_str(u, "channel", &values.updates_channel);
        set_or_remove_str(u, "check_interval", &values.updates_check_interval);
        if values.updates_idle_auto_apply {
            u["idle_auto_apply"] = value(true);
        } else {
            u.remove("idle_auto_apply");
        }
    }

    if !values.allowance_max_usd_per_run.is_empty()
        || !values.allowance_max_usd_per_day.is_empty()
        || !values.allowance_max_concurrent.is_empty()
        || doc
            .get("placement")
            .and_then(Item::as_table)
            .is_some_and(|p| p.contains_key("allowance"))
    {
        let p = ensure_table(&mut doc, "placement")?;
        if !p.contains_key("allowance") {
            let mut t = Table::new();
            t.set_implicit(false);
            p["allowance"] = Item::Table(t);
        }
        if let Some(a) = p["allowance"].as_table_mut() {
            if values.allowance_max_usd_per_run.is_empty() {
                a.remove("max_usd_per_run");
            } else if let Ok(n) = values.allowance_max_usd_per_run.parse::<f64>() {
                a["max_usd_per_run"] = value(n);
            }
            if values.allowance_max_usd_per_day.is_empty() {
                a.remove("max_usd_per_day");
            } else if let Ok(n) = values.allowance_max_usd_per_day.parse::<f64>() {
                a["max_usd_per_day"] = value(n);
            }
            if values.allowance_max_concurrent.is_empty() {
                a.remove("max_concurrent_sandboxes");
            } else if let Ok(n) = values.allowance_max_concurrent.parse::<i64>() {
                a["max_concurrent_sandboxes"] = value(n);
            }
        }
    }

    if !values.vpn_placement.is_empty() || doc.contains_key("vpn") {
        let v = ensure_table(&mut doc, "vpn")?;
        set_or_remove_str(v, "placement", &values.vpn_placement);
    }

    if values.network_propagate_proxy
        || !values.network_ca_bundle_path.is_empty()
        || doc.contains_key("network")
    {
        let n = ensure_table(&mut doc, "network")?;
        if values.network_propagate_proxy {
            n["propagate_proxy"] = value(true);
        } else {
            n.remove("propagate_proxy");
        }
        set_or_remove_str(n, "ca_bundle_path", &values.network_ca_bundle_path);
    }

    write_private_atomic(path, doc.to_string().as_bytes())
}

/// Atomically appends a local compute provider (`[[instances]] id = "local" kind = "apple"|"docker"`)
/// to `config.toml` while preserving all comments and existing sections.
///
/// Never clobbers an existing `[firecracker]`, `[apple]`, `backend`, or existing `[[instances]]`
/// entry, and refuses to create `config.toml` when a sibling `config.yaml`/`config.yml` exists
/// so it can never shadow an existing YAML config. Returns `Ok(true)` when a new `[[instances]]`
/// entry was written, or `Ok(false)` when a local runtime is already configured.
pub(crate) fn enable_local_runtime_toml(path: &Path, kind: &str) -> Result<bool, String> {
    if !matches!(kind, "apple" | "docker") {
        return Err(format!("unsupported local runtime kind: {kind}"));
    }
    let path_missing = matches!(
        std::fs::symlink_metadata(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    );
    if path_missing && let Some(parent) = path.parent() {
        for legacy in ["config.yaml", "config.yml"] {
            let legacy_path = parent.join(legacy);
            if std::fs::symlink_metadata(&legacy_path).is_ok() {
                return Err(format!(
                    "refusing to create {} because {} already exists; migrate or edit {} directly so it is not shadowed",
                    path.display(),
                    legacy_path.display(),
                    legacy
                ));
            }
        }
    }
    let existing = read_optional_toml(path)?;
    let mut doc: DocumentMut = existing
        .parse()
        .map_err(|e| format!("parse {}: {e}", path.display()))?;

    // Never clobber or shadow an existing `[firecracker]`, `[apple]`, `backend`, or `[[instances]]`
    // section (`sw-config` gives `[[instances]]` precedence over legacy backend tables).
    if doc.contains_key("firecracker")
        || doc.contains_key("apple")
        || doc.contains_key("backend")
        || doc.contains_key("instances")
    {
        return Ok(false);
    }

    let mut entry = Table::new();
    entry["id"] = value("local");
    entry["kind"] = value(kind);
    if kind == "docker" {
        let mut cfg = Table::new();
        cfg["image"] = value(DEFAULT_DOCKER_WORKSPACE_IMAGE);
        entry["configuration"] = Item::Table(cfg);
    }
    let mut arr = ArrayOfTables::new();
    arr.push(entry);
    doc["instances"] = Item::ArrayOfTables(arr);

    write_private_atomic(path, doc.to_string().as_bytes())?;
    Ok(true)
}

impl AppState {
    /// Enables a local compute runtime (`"apple"` or `"docker"`) in `config.toml` and reloads `swd`.
    pub(crate) fn enable_local_runtime(&mut self, kind: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; reconnect before enabling a local runtime.");
            return;
        }
        if let Some(backend) = &self.backend {
            self.enabling_runtime = Some(kind.to_owned());
            backend.send(BackendCommand::EnableLocalRuntime {
                kind: kind.to_owned(),
            });
            self.set_toast(format!(
                "Enabling local {kind} runtime and reloading daemon…"
            ));
        } else {
            let owner = self.self_daemon_id().unwrap_or("local").to_owned();
            if !self
                .providers
                .iter()
                .any(|p| p.instance == "local" && p.owner == owner)
            {
                self.providers.push(crate::model::ProviderItem {
                    key: format!("{owner}:local"),
                    owner,
                    source: "providers".into(),
                    reachable: true,
                    locality: Some("local".into()),
                    instance: "local".into(),
                    kind: kind.to_owned(),
                    health: "ok".into(),
                    primary: true,
                    resources: 0,
                    memory_label: "host managed".into(),
                    cost_label: "local".into(),
                });
            }
            self.set_toast(format!("Enabled local {kind} runtime"));
        }
    }
    pub(crate) fn reload_host_config(&mut self) {
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::LoadHostConfig);
            self.set_toast("Reloading host configuration…");
        } else {
            self.host_config.error = None;
            self.set_toast("Reloaded host configuration");
        }
    }

    pub(crate) fn save_host_config(&mut self, restart_daemon: bool) {
        let values = self.host_config.to_values();
        if let Err(err) = validate_host_config(&values) {
            self.host_config.error = Some(err.clone());
            self.set_error(err);
            return;
        }
        self.host_config.error = None;
        if let Some(backend) = &self.backend {
            self.host_config.saving = true;
            backend.send(BackendCommand::SaveHostConfig {
                values,
                restart_daemon,
            });
            self.set_toast(if restart_daemon {
                "Saving config.toml and restarting daemon…"
            } else {
                "Saving config.toml…"
            });
        } else {
            self.host_config.restart_recommended = !restart_daemon;
            self.set_toast(if restart_daemon {
                "Saved config.toml and restarted daemon"
            } else {
                "Saved config.toml (restart daemon to apply)"
            });
        }
    }

    pub(crate) fn add_saved_approval_rule(&mut self, action: &str) {
        let trimmed = action.trim();
        if trimmed.is_empty() {
            self.set_error("Approval action pattern must not be empty.");
            return;
        }
        let principal = if self.host_config.default_principal.is_empty() {
            infer_local_principal()
        } else {
            self.host_config.default_principal.clone()
        };
        if self
            .host_config
            .saved_approvals
            .iter()
            .any(|r| r.action == trimmed && r.principal == principal)
        {
            self.set_toast(format!("Approval rule '{trimmed}' is already saved"));
            self.host_config.new_approval_action = TextEdit::default();
            return;
        }
        self.host_config.saved_approvals.push(SavedApprovalRule {
            scope: "user".into(),
            principal,
            action: trimmed.to_owned(),
            resources: vec!["*".into()],
            context: "*".into(),
        });
        self.host_config.new_approval_action = TextEdit::default();
        self.host_config.restart_recommended = true;
        let rules = self.host_config.saved_approvals.clone();
        if let Some(backend) = &self.backend {
            self.host_config.saving = true;
            backend.send(BackendCommand::SaveApprovals { rules });
        } else {
            self.set_toast(format!("Added saved approval '{trimmed}'"));
        }
    }

    pub(crate) fn remove_saved_approval_rule(&mut self, idx: usize) {
        if idx >= self.host_config.saved_approvals.len() {
            return;
        }
        let removed = self.host_config.saved_approvals.remove(idx);
        self.host_config.restart_recommended = true;
        let rules = self.host_config.saved_approvals.clone();
        if let Some(backend) = &self.backend {
            self.host_config.saving = true;
            backend.send(BackendCommand::SaveApprovals { rules });
        } else {
            self.set_toast(format!("Removed saved approval '{}'", removed.action));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip_preserves_comments_and_unrelated_tables() {
        let dir = tempfile::Builder::new()
            .prefix("sw-cfg-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        let original = r#"# User header comment
[[instances]]
id = "local"
kind = "firecracker"

[contexts.work]
accounts_namespace = "work"
"#;
        write_private_atomic(&cfg_path, original.as_bytes()).expect("write initial");

        let values = HostConfigValues {
            default_context: "work".into(),
            machines_idle_timeout: "45m".into(),
            machines_memory_mib: "8192".into(),
            machines_mirror_refresh: "15m".into(),
            updates_channel: "beta".into(),
            updates_check_interval: "30m".into(),
            updates_idle_auto_apply: true,
            allowance_max_usd_per_run: "2.5".into(),
            allowance_max_usd_per_day: "15".into(),
            allowance_max_concurrent: "4".into(),
            vpn_placement: "native".into(),
            network_propagate_proxy: true,
            network_ca_bundle_path: "/etc/ssl/corp.pem".into(),
        };
        save_host_config_toml(&cfg_path, &values).expect("save config");
        let written = std::fs::read_to_string(&cfg_path).expect("read back");
        assert!(written.contains("# User header comment"));
        assert!(written.contains("[[instances]]"));
        assert!(written.contains("[contexts.work]"));

        let parsed = parse_host_config_toml(&written).expect("parse back");
        assert_eq!(parsed.default_context, "work");
        assert_eq!(parsed.machines_idle_timeout, "45m");
        assert_eq!(parsed.machines_memory_mib, "8192");
        assert_eq!(parsed.updates_channel, "beta");
        assert!(parsed.updates_idle_auto_apply);
        assert_eq!(parsed.allowance_max_concurrent, "4");
        assert_eq!(parsed.vpn_placement, "native");
        assert!(parsed.network_propagate_proxy);
        assert_eq!(parsed.network_ca_bundle_path, "/etc/ssl/corp.pem");
    }

    #[test]
    fn saved_approvals_round_trip_parses_and_writes_cleanly() {
        let dir = tempfile::Builder::new()
            .prefix("sw-appr-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let path = dir.path().join("saved-approvals.yaml");
        let rules = vec![
            SavedApprovalRule {
                scope: "user".into(),
                principal: "alice@mac".into(),
                action: "machine.*".into(),
                resources: vec!["*".into()],
                context: "*".into(),
            },
            SavedApprovalRule {
                scope: "user".into(),
                principal: "alice@mac".into(),
                action: "vpn.*".into(),
                resources: vec!["*".into()],
                context: "*".into(),
            },
        ];
        write_saved_approvals(&path, &rules).expect("write");
        let raw = std::fs::read_to_string(&path).expect("read");
        let loaded = parse_saved_approvals(&raw);
        assert_eq!(loaded, rules);
    }

    #[test]
    fn validation_rejects_bad_duration_and_low_memory() {
        let bad_dur = HostConfigValues {
            machines_idle_timeout: "bogus".into(),
            ..HostConfigValues::default()
        };
        assert!(validate_host_config(&bad_dur).is_err());

        let low_mem = HostConfigValues {
            machines_memory_mib: "64".into(),
            ..HostConfigValues::default()
        };
        assert!(validate_host_config(&low_mem).is_err());
    }

    #[test]
    fn enable_local_runtime_writes_fresh_and_never_clobbers_existing_backends() {
        let dir = tempfile::Builder::new()
            .prefix("sw-onboard-")
            .tempdir_in("/tmp")
            .expect("tempdir");

        // Fresh host with comments only -> appends [[instances]] preserving comments.
        let fresh = dir.path().join("fresh.toml");
        write_private_atomic(
            &fresh,
            b"# Fresh host config\n[updates]\nchannel = \"stable\"\n",
        )
        .expect("write fresh");
        assert!(enable_local_runtime_toml(&fresh, "apple").expect("enable apple"));
        let out = std::fs::read_to_string(&fresh).expect("read fresh");
        assert!(out.contains("# Fresh host config"));
        assert!(out.contains("[updates]"));
        assert!(out.contains("[[instances]]"));
        assert!(out.contains("id = \"local\""));
        assert!(out.contains("kind = \"apple\""));

        // Re-running on already-configured [[instances]] is a safe no-op.
        assert!(!enable_local_runtime_toml(&fresh, "docker").expect("noop instances"));
        assert_eq!(std::fs::read_to_string(&fresh).expect("unchanged"), out);

        // Existing [firecracker], [apple], or backend must NEVER be clobbered or shadowed.
        for (name, content) in [
            ("fc.toml", "[firecracker]\nsocket = \"/run/fc.sock\"\n"),
            ("apple.toml", "[apple]\nimage = \"local/base\"\n"),
            ("backend.toml", "backend = \"firecracker\"\n"),
        ] {
            let p = dir.path().join(name);
            write_private_atomic(&p, content.as_bytes()).expect("write legacy");
            assert!(
                !enable_local_runtime_toml(&p, "docker").expect("preserve legacy"),
                "must not clobber {name}"
            );
            assert_eq!(std::fs::read_to_string(&p).expect("read legacy"), content);
        }
        // Docker bootstrap seeds configuration.image matching DefaultDockerWorkspaceImage.
        let docker_cfg = dir.path().join("docker.toml");
        assert!(enable_local_runtime_toml(&docker_cfg, "docker").expect("enable docker"));
        let docker_raw = std::fs::read_to_string(&docker_cfg).expect("read docker cfg");
        let docker_doc: DocumentMut = docker_raw.parse().expect("parse docker cfg");
        let instances = docker_doc["instances"]
            .as_array_of_tables()
            .expect("instances array");
        assert_eq!(instances.len(), 1);
        let first = instances.get(0).expect("first instance");
        assert_eq!(first["id"].as_str(), Some("local"));
        assert_eq!(first["kind"].as_str(), Some("docker"));
        assert_eq!(
            first["configuration"]["image"].as_str(),
            Some(DEFAULT_DOCKER_WORKSPACE_IMAGE)
        );

        // Existing config.yaml / config.yml without config.toml must be refused so YAML is not shadowed.
        for yaml_name in ["config.yaml", "config.yml"] {
            let yaml_dir = tempfile::Builder::new()
                .prefix("sw-yaml-")
                .tempdir_in("/tmp")
                .expect("yaml tempdir");
            write_private_atomic(&yaml_dir.path().join(yaml_name), b"backend: firecracker\n")
                .expect("write yaml");
            let toml_path = yaml_dir.path().join("config.toml");
            let err = enable_local_runtime_toml(&toml_path, "docker")
                .expect_err("must refuse creating config.toml beside config.yaml/yml");
            assert!(err.contains(yaml_name), "unexpected error: {err}");
            assert!(!toml_path.exists(), "config.toml must not be created");
        }

        // Non-NotFound read errors (e.g. target path is a directory) must propagate instead of overwriting.
        let err = enable_local_runtime_toml(dir.path(), "docker")
            .expect_err("reading a directory path must return an error");
        assert!(err.contains("read "), "unexpected error: {err}");
    }

    #[test]
    fn active_context_resolves_active_file_then_default_context_then_default() {
        let dir = tempfile::Builder::new()
            .prefix("sw-ctx-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        // Only assert file/default fallback when SOMEWHERE_CONTEXT env isn't set.
        if std::env::var("SOMEWHERE_CONTEXT")
            .ok()
            .is_none_or(|v| v.trim().is_empty())
        {
            assert_eq!(resolve_active_context(dir.path(), ""), "default");
            assert_eq!(resolve_active_context(dir.path(), "work"), "work");
            write_private_atomic(&dir.path().join("active-context"), b"client-a\n")
                .expect("write active-context");
            assert_eq!(resolve_active_context(dir.path(), "work"), "client-a");
        }
    }
}

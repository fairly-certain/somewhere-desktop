//! Typed view-model structs folded from `forge-client-core` Views, Operations, and raw output.
//!
//! Every wire enum preserves unknown values gracefully rather than guessing or dropping them,
//! matching the Forge thin-client contract (`docs/proposals/clients/README.md`).

/// Maximum log lines retained in the in-memory raw-output ring buffer.
pub(crate) const MAX_LOG_LINES: usize = 5_000;

/// Maximum recent Operations displayed in the desktop journal list.
pub(crate) const MAX_OPERATIONS: usize = 500;

/// High-level daemon socket status reflected from `forge-client-core`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DaemonStatus {
    Connected,
    Reconnecting,
    Offline,
}

impl DaemonStatus {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected to daemon socket",
            Self::Reconnecting => "Reconnecting (cached views read-only)",
            Self::Offline => "Offline (cached views read-only)",
        }
    }

    #[must_use]
    pub(crate) const fn short_label(self) -> &'static str {
        match self {
            Self::Connected => "Live",
            Self::Reconnecting => "Reconnecting",
            Self::Offline => "Offline",
        }
    }

    #[must_use]
    pub(crate) const fn is_live(self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// Decoded `daemon` View summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DaemonInfoView {
    pub(crate) id: String,
    pub(crate) build: String,
    pub(crate) epoch: i64,
    pub(crate) api_min: Option<u32>,
    pub(crate) api_max: Option<u32>,
    pub(crate) cached: bool,
    pub(crate) age_ms: u64,
}

impl DaemonInfoView {
    #[must_use]
    pub(crate) fn contract_label(&self) -> String {
        match (self.api_min, self.api_max) {
            (Some(min), Some(max)) if min == max => format!("v{max} (epoch {})", self.epoch),
            (Some(min), Some(max)) => format!("v{min}–v{max} (epoch {})", self.epoch),
            (None, Some(max)) => format!("v{max} (epoch {})", self.epoch),
            (Some(min), None) => format!("v{min}+ (epoch {})", self.epoch),
            (None, None) => format!("unknown API (epoch {})", self.epoch),
        }
    }
}

/// Live in-flight lifecycle state for one machine, folded from pending submissions,
/// active Operations, and pending policy/confirmation Decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MachineActivity {
    /// Short pill text for the machine list row and status strip (`"starting…"`, `"needs approval"`).
    pub(crate) pill: String,
    /// Human-readable phase summary shown inline below machine controls.
    pub(crate) detail: String,
    /// Active non-terminal Operation ID once accepted by `forged` (enables inline Cancel).
    pub(crate) operation_id: Option<String>,
    /// Capability currently in flight (e.g. `machine.start.v1`).
    pub(crate) capability: String,
    /// True when the Operation is paused awaiting a human Decision/confirmation.
    pub(crate) needs_approval: bool,
    /// True once cancel has been requested for the active Operation.
    pub(crate) cancel_requested: bool,
}

/// Live in-flight transition state for Work VPN actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnActivity {
    pub(crate) pill: String,
    pub(crate) detail: String,
    pub(crate) operation_id: Option<String>,
    pub(crate) capability: String,
    pub(crate) needs_code: bool,
    pub(crate) cancel_requested: bool,
}

/// One deduplicated attention item folded from `swd`'s common `issues` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IssueItem {
    pub(crate) id: String,
    pub(crate) category: String,
    pub(crate) severity: String,
    pub(crate) host: Option<String>,
    pub(crate) instance: Option<String>,
    pub(crate) machine: Option<String>,
    pub(crate) context: Option<String>,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) hint: Option<String>,
    pub(crate) remediation: Option<String>,
    pub(crate) technical_detail: Option<String>,
    pub(crate) stale: bool,
}

/// One coverage warning emitted on the `machines` View (e.g. unreachable federated peer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MachineCoverageWarning {
    pub(crate) source: String,
    pub(crate) status: String,
    pub(crate) freshness: String,
    pub(crate) detail: String,
}

/// One clean browser endpoint advertised on a `machines` View row (never carries tokens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MachineEndpointInfo {
    pub(crate) label: String,
    pub(crate) port: u16,
    pub(crate) url: String,
    /// `"direct"`, `"resolve"`, `"token_url"`, or `"forward"`.
    pub(crate) access: String,
}

/// An attached device as observed by the machine owner.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct MachineEmulatorInfo {
    pub(crate) id: String,
    pub(crate) platform: String,
    pub(crate) serial: String,
    #[serde(default)]
    pub(crate) boot_id: String,
    pub(crate) state: String,
    pub(crate) headless: bool,
    pub(crate) controller: String,
    pub(crate) adb_port: Option<std::num::NonZeroU16>,
    pub(crate) stream_port: Option<std::num::NonZeroU16>,
    pub(crate) app_package: Option<String>,
    pub(crate) apk_sha256: Option<String>,
    pub(crate) js_revision: Option<String>,
    pub(crate) updated_at: Option<String>,
}

/// One machine row folded from the `machines` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MachineInfo {
    pub(crate) key: String,
    /// View source identifier (`"local"` or `<peer-daemon-id>/<instance>`).
    pub(crate) source: String,
    /// Qualified machine target (e.g. `apple/int-9313`).
    pub(crate) machine: String,
    /// Display name (e.g. `int-9313`).
    pub(crate) name: String,
    pub(crate) provider: String,
    pub(crate) provider_instance: String,
    pub(crate) host: String,
    /// Owning workspace context (`None` for legacy/default untagged rows).
    pub(crate) context: Option<String>,
    pub(crate) platform: String,
    pub(crate) observed: String,
    pub(crate) owner: String,
    pub(crate) owner_freshness: String,
    pub(crate) reachable: bool,
    pub(crate) last_seen: String,
    pub(crate) generation: u64,
    pub(crate) can_wake: bool,
    pub(crate) can_sleep: bool,
    pub(crate) ticket: Option<String>,
    pub(crate) frontend_url: Option<String>,
    pub(crate) mis_url: Option<String>,
    pub(crate) endpoints: Vec<MachineEndpointInfo>,
    pub(crate) emulators: Vec<MachineEmulatorInfo>,
    pub(crate) preview_capable: bool,
    pub(crate) folder_root: Option<String>,
    pub(crate) folder_mode: Option<String>,
}

fn url_authority(raw: &str) -> &str {
    let rest = raw
        .trim()
        .strip_prefix("https://")
        .or_else(|| raw.trim().strip_prefix("http://"))
        .unwrap_or(raw.trim());
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

fn is_localhost_url(raw: &str) -> bool {
    let auth = url_authority(raw);
    let host = auth
        .rsplit_once(':')
        .map_or(auth, |(h, _)| h)
        .trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost")
}

fn infer_url_port(raw: &str, default_port: u16) -> u16 {
    let auth = url_authority(raw);
    if let Some((_, p)) = auth.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
        && port > 0
    {
        return port;
    }
    default_port
}

impl MachineInfo {
    /// Display label for the machine's owning workspace context (`"default"` when untagged).
    #[must_use]
    pub(crate) fn context_label(&self) -> &str {
        self.context
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
    }
    /// Unique federated composite key distinguishing identical machine names across peers.
    #[must_use]
    pub(crate) fn unique_key(&self) -> String {
        format!("{}:{}", self.owner, self.machine)
    }

    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.observed.eq_ignore_ascii_case("running")
    }

    #[must_use]
    pub(crate) fn is_folder(&self) -> bool {
        self.provider.eq_ignore_ascii_case("hostdir")
            || self.provider_instance.eq_ignore_ascii_case("hostdir")
            || self
                .provider_instance
                .to_ascii_lowercase()
                .starts_with("hostdir-")
            || self
                .folder_mode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("enrolled"))
            || self.folder_root.is_some()
    }

    /// Returns the enrolled folder root, abbreviating the current `$HOME` prefix to `~`.
    #[allow(dead_code, reason = "consumed by Wave 2B Machines UI")]
    #[must_use]
    pub(crate) fn display_folder_root(&self) -> Option<String> {
        let root = self.folder_root.as_deref()?.trim();
        if root.is_empty() {
            return None;
        }
        if let Some(home) = std::env::var_os("HOME")
            .and_then(|v| v.into_string().ok())
            .map(|h| h.trim_end_matches('/').to_owned())
            .filter(|h| !h.is_empty())
        {
            if root == home {
                return Some("~".into());
            }
            if let Some(rest) = root.strip_prefix(&home)
                && rest.starts_with('/')
            {
                return Some(format!("~{rest}"));
            }
        }
        Some(root.to_owned())
    }

    #[must_use]
    pub(crate) fn is_stale(&self) -> bool {
        !self.reachable || !self.owner_freshness.eq_ignore_ascii_case("current")
    }

    /// True when this machine is owned by the local daemon (so `<machine>.localhost` links
    /// reach this host's web proxy rather than a remote peer's).
    #[must_use]
    pub(crate) fn is_local_owner(&self, self_daemon_id: Option<&str>) -> bool {
        if self.source.contains('/') {
            return false;
        }
        if let Some(self_id) = self_daemon_id
            && !self.owner.is_empty()
            && self.owner != "local"
            && self.owner != self_id
        {
            return false;
        }
        true
    }

    /// Server-advertised endpoints reachable from this host.
    ///
    /// Matches `offHostLinks` in `cli/internal/cli/fleet_view.go`: `<machine>.localhost` URLs
    /// only work on the owning host and are never fabricated or kept for remote peer machines.
    #[must_use]
    pub(crate) fn access_endpoints(
        &self,
        self_daemon_id: Option<&str>,
    ) -> Vec<MachineEndpointInfo> {
        let local_owner = self.is_local_owner(self_daemon_id);
        let mut out: Vec<MachineEndpointInfo> = self
            .endpoints
            .iter()
            .filter(|ep| local_owner || !is_localhost_url(&ep.url))
            .cloned()
            .collect();
        if let Some(url) = &self.frontend_url
            && (local_owner || !is_localhost_url(url))
            && !out.iter().any(|ep| ep.url == *url)
        {
            out.push(MachineEndpointInfo {
                label: "Frontend".into(),
                port: infer_url_port(url, 30000),
                url: url.clone(),
                access: "direct".into(),
            });
        }
        if let Some(url) = &self.mis_url
            && (local_owner || !is_localhost_url(url))
            && !out.iter().any(|ep| ep.url == *url)
        {
            out.push(MachineEndpointInfo {
                label: "MIS".into(),
                port: infer_url_port(url, 8080),
                url: url.clone(),
                access: "direct".into(),
            });
        }
        out
    }
}

/// Interaction kind in a `decisions` row; unknown kinds are preserved and never answerable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InteractionKindView {
    CodeEntry,
    Confirm,
    Browser,
    OsPrompt,
    Unknown(String),
}

impl InteractionKindView {
    #[must_use]
    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw {
            "code_entry" => Self::CodeEntry,
            "confirm" => Self::Confirm,
            "browser" => Self::Browser,
            "os_prompt" => Self::OsPrompt,
            other => Self::Unknown(other.to_owned()),
        }
    }
}

/// Interaction metadata attached to a `decisions` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecisionInteraction {
    pub(crate) kind: InteractionKindView,
    pub(crate) place: String,
    pub(crate) account: String,
    pub(crate) purpose: String,
    pub(crate) attempt: String,
    pub(crate) secret_path: Option<String>,
}

/// One pending ask or interaction folded from the `decisions` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecisionItem {
    pub(crate) operation: String,
    pub(crate) tree_root: String,
    pub(crate) action: String,
    pub(crate) subject: String,
    pub(crate) summary: String,
    pub(crate) answer_key: String,
    pub(crate) asked_at: String,
    pub(crate) deadline: String,
    pub(crate) on_expiry: String,
    pub(crate) replies: Vec<String>,
    pub(crate) save_pattern: Option<String>,
    /// The principal this ask is addressed to (`to` in the `decisions` View), when reported.
    pub(crate) addressed_to: Option<String>,
    pub(crate) interaction: Option<DecisionInteraction>,
}

impl DecisionItem {
    #[must_use]
    pub(crate) fn is_code_entry(&self) -> bool {
        self.interaction
            .as_ref()
            .is_some_and(|i| i.kind == InteractionKindView::CodeEntry)
    }

    #[must_use]
    pub(crate) fn attempt_key(&self) -> &str {
        if !self.answer_key.is_empty() {
            &self.answer_key
        } else if let Some(i) = &self.interaction {
            &i.attempt
        } else {
            "attempt-1"
        }
    }
}

/// Optional remediation action on a `readiness` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadinessFix {
    pub(crate) kind: String,
    pub(crate) title: String,
    pub(crate) args: Vec<String>,
}

/// One step from `readiness` View (`subject=vpn|machine|daemon`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadinessStep {
    pub(crate) step: String,
    pub(crate) subject: String,
    pub(crate) holds: bool,
    pub(crate) detail: String,
    pub(crate) freshness: String,
    pub(crate) checked_at: String,
    pub(crate) fix: Option<ReadinessFix>,
}

/// One compute provider instance from the `providers` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderItem {
    /// Unique federated composite key (`format!("{owner}:{instance}")`).
    pub(crate) key: String,
    pub(crate) owner: String,
    pub(crate) source: String,
    pub(crate) reachable: bool,
    pub(crate) locality: Option<String>,
    pub(crate) instance: String,
    pub(crate) kind: String,
    pub(crate) health: String,
    pub(crate) primary: bool,
    pub(crate) resources: u64,
    pub(crate) memory_label: String,
    pub(crate) cost_label: String,
}

impl ProviderItem {
    /// True when this provider instance is owned by the local daemon.
    #[must_use]
    pub(crate) fn is_local_owner(&self, self_daemon_id: Option<&str>) -> bool {
        if self.source.contains('/') {
            return false;
        }
        if let Some(self_id) = self_daemon_id
            && !self.owner.is_empty()
            && self.owner != "local"
            && self.owner != self_id
        {
            return false;
        }
        true
    }

    /// Returns true only when both the provider row is reachable and reports `"ok"` health.
    #[must_use]
    pub(crate) fn is_healthy(&self) -> bool {
        self.reachable && self.health.eq_ignore_ascii_case("ok")
    }
}

/// Decoded peer summary from the `peers` View.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PeerSummary {
    pub(crate) daemon: String,
    pub(crate) display_name: String,
    pub(crate) is_self: bool,
    pub(crate) reachable: bool,
}

/// Most recently resolved preview URL for a specific federated machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedPreview {
    pub(crate) machine_key: String,
    pub(crate) machine: String,
    pub(crate) instance: Option<String>,
    pub(crate) port: u16,
    pub(crate) url: String,
    pub(crate) access: String,
}

/// One tracked Operation submitted or observed by this client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OperationItem {
    pub(crate) id: String,
    pub(crate) capability: String,
    pub(crate) state: String,
    pub(crate) terminal: bool,
    pub(crate) cancel_requested: bool,
    pub(crate) summary: String,
    pub(crate) stages: Vec<String>,
    pub(crate) error: Option<String>,
    pub(crate) machine: Option<String>,
    /// Workspace context targeted by this background intent (`"default"`, `"vsware"`, etc.).
    pub(crate) context: Option<String>,
    /// Host or peer owning the targeted machine/intent.
    pub(crate) owner_label: Option<String>,
    pub(crate) forward_port: Option<u16>,
    pub(crate) forward_listen: Option<String>,
    /// True when a proxy-backed `Resolve & open` started this forward and should open the browser once bound.
    pub(crate) open_when_ready: bool,
}

/// Result of `machine.proxy.status.v1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProxyStatusView {
    pub(crate) checked: bool,
    pub(crate) running: bool,
    pub(crate) detail: String,
}

/// One line from `GET /v1/output/{machine}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogLine {
    pub(crate) component: String,
    pub(crate) timestamp: String,
    pub(crate) text: String,
}

/// Bounded raw-output streaming state for the selected machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LogStreamState {
    pub(crate) machine: Option<String>,
    pub(crate) active: bool,
    pub(crate) follow: bool,
    pub(crate) status_note: String,
    pub(crate) lines: Vec<LogLine>,
    /// Stream sequence number of `lines[0]`: lines dropped or cleared so far. Keys rows stably
    /// (`first_seq + i`) so the virtual log list appends without rekeying and never reuses a key.
    pub(crate) first_seq: u64,
}

impl LogStreamState {
    pub(crate) fn push_line(&mut self, line: LogLine) {
        if self.lines.len() >= MAX_LOG_LINES {
            let overflow = self.lines.len() + 1 - MAX_LOG_LINES;
            self.lines.drain(0..overflow);
            self.first_seq += overflow as u64;
        }
        self.lines.push(line);
    }

    /// Drops every line while keeping row keys unique across the cleared and new lines.
    pub(crate) fn clear_lines(&mut self) {
        self.first_seq += self.lines.len() as u64;
        self.lines.clear();
    }

    /// Stable virtual-row key for line `i`.
    #[must_use]
    pub(crate) fn row_key(&self, i: usize) -> String {
        format!("log-{}", self.first_seq + i as u64)
    }
}

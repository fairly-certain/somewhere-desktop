//! Zero-trust seat custody state for the Devices pane (ADR-006, Wave 6):
//! - Source Mode selector (`Automatic`, `Monitor`, `Virtual display`), sent as
//!   `source_mode` (`auto` | `display` | `virtual`) on every screen start
//! - Per-source readiness from `SeatDescriptor.sources` (`ready`, `display_asleep`, `locked`,
//!   `needs_consent`, `token_persisted`) resolved with `plugged-in`'s `resolve_source_mode`
//! - Grants on this host from `GET /v1/devices/seat/list` (`Unattended 90d/30d sliding`,
//!   `View Only`, `Interactive`), revoked with `POST /v1/devices/seat/revoke`
//! - `sw://pair?daemon=…&token=…&tls_pin=…&addrs=…&iroh=…&relays=…` minting and redemption
//!   through `sw-client-core`'s `seat_auth`
//! - Emergency Seat Lockdown (`POST /v1/devices/seat/lockdown`): closes every session and
//!   revokes every unattended lease on `swd`
//!
//! Pure state: no I/O. The backend decodes daemon answers into it.

use std::collections::BTreeMap;

use plugged_in_protocol::{
    SourceMode as WireSourceMode, SourceReadiness as WireReadiness, SourceResolution,
    resolve_source_mode,
};
use rune::{Pixels, TextEdit};
use serde_json::{Value, json};
use sw_client_core::SeatPairUri;
use sw_client_core::seat_auth::parse_seat_pair_uri;

use crate::plugged_in::FederatedDevicePeer;

#[path = "seat_custody_federated.rs"]
mod federated;
#[cfg(test)]
pub(crate) use federated::verification_code_for_spki;
pub(crate) use federated::{
    KnownPeerController, PendingAccessRequest, access_request_submit_json,
    dismiss_access_request_json, grant_device_request_json,
};

/// Key for the inline copy button next to a minted pairing link.
pub(crate) const PAIRING_COPY_MINTED_KEY: &str = "devices-pairing-copy-minted";

/// `swd` endpoint that tears down every seat and revokes every unattended lease in `< 1 s`.
#[cfg(test)]
pub(crate) const LOCKDOWN_ENDPOINT: &str = "/v1/devices/seat/lockdown";
/// Sliding unattended lease window for personal hosts.
pub(crate) const PERSONAL_LEASE_DAYS: u64 = 90;
/// Sliding unattended lease window for organisation hosts.
pub(crate) const ORG_LEASE_DAYS: u64 = 30;
const SECONDS_PER_DAY: u64 = 86_400;
/// Pairing links this desktop mints live 10 minutes (`swd` allows up to an hour).
pub(crate) const PAIR_TTL_S: i64 = 600;

/// Wall-clock seconds for signed pairing redemption and lease display (UI handlers only).
#[expect(
    clippy::disallowed_methods,
    reason = "debt(time): signed pairing redemption timestamp and lease countdown in the desktop UI"
)]
#[must_use]
pub(crate) fn now_unix_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Which screen the host captures for a remote session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SourceMode {
    /// The host picks: physical display when awake, virtual display when asleep or headless.
    #[default]
    Auto,
    PhysicalDisplay,
    VirtualDisplay,
}

impl SourceMode {
    pub(crate) const ALL: [Self; 3] = [Self::Auto, Self::PhysicalDisplay, Self::VirtualDisplay];

    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::PhysicalDisplay => "Monitor",
            Self::VirtualDisplay => "Virtual display",
        }
    }

    #[must_use]
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Auto => "devices-source-mode-auto",
            Self::PhysicalDisplay => "devices-source-mode-display",
            Self::VirtualDisplay => "devices-source-mode-virtual",
        }
    }

    /// The `plugged-in` wire mode.
    #[must_use]
    pub(crate) const fn to_wire(self) -> WireSourceMode {
        match self {
            Self::Auto => WireSourceMode::Auto,
            Self::PhysicalDisplay => WireSourceMode::Display,
            Self::VirtualDisplay => WireSourceMode::Virtual,
        }
    }

    /// `source_mode` for `POST /v1/devices/screen/start`.
    #[must_use]
    pub(crate) const fn wire(self) -> &'static str {
        self.to_wire().as_str()
    }
}

/// A diagnostic prediction only. The host authorises both viewing and input at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScreenDecision {
    pub(crate) requested: SourceMode,
    pub(crate) observed: Option<plugged_in_protocol::SeatSourceStatus>,
    pub(crate) request_input: bool,
    pub(crate) outcome: ScreenOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenOutcome {
    ReportedReady,
    Unknown,
    SavedToken,
    Lockdown,
    Busy,
    Unreachable,
    AgentStopped,
    NoScreenRole,
    NeedsConsent,
    DisplayAsleep,
    Locked,
    NoGuiSession,
    Unsupported,
}

impl ScreenOutcome {
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::ReportedReady => "Host reports ready",
            Self::Unknown => "Screen availability checked at start.",
            Self::SavedToken => "Saved permission checked at start.",
            Self::Lockdown => "End lockdown on this computer first.",
            Self::Busy => "Screen request in progress. Wait and retry.",
            Self::Unreachable => "Check the other computer’s connection.",
            Self::AgentStopped => "Start Plugged In on the other computer.",
            Self::NoScreenRole => "Enable screen sharing on the other computer.",
            Self::NeedsConsent => "Approve screen sharing on the other computer.",
            Self::DisplayAsleep => "Wake the other computer’s screen.",
            Self::Locked => "Unlock the other computer.",
            Self::NoGuiSession => "Sign in on the other computer.",
            Self::Unsupported => "Choose a different display.",
        }
    }
}

impl ScreenDecision {
    #[must_use]
    pub(crate) fn for_peer(
        peer: &FederatedDevicePeer,
        requested: SourceMode,
        custody: &SeatCustodyState,
        busy: bool,
        request_input: bool,
    ) -> Self {
        // Only Auto may select another source. Keep the actual observation even when
        // the protocol resolver considers a saved token sufficient to try a start.
        let find = |mode| peer.sources.iter().find(|row| row.mode == mode).copied();
        let observed = match requested {
            SourceMode::Auto => {
                match resolve_source_mode(requested.to_wire(), &peer.sources, false) {
                    SourceResolution::Use(mode) => find(mode),
                    SourceResolution::Refuse(reason) => {
                        [WireSourceMode::Display, WireSourceMode::Virtual]
                            .into_iter()
                            .filter_map(find)
                            .find(|row| row.readiness == reason)
                    }
                }
            }
            _ => find(requested.to_wire()),
        };
        let outcome = if custody.lockdown.locked || custody.lockdown.busy {
            ScreenOutcome::Lockdown
        } else if busy {
            ScreenOutcome::Busy
        } else if !peer.reachable {
            ScreenOutcome::Unreachable
        } else if !peer.agent_running {
            if peer.readiness == "no_gui_session" {
                ScreenOutcome::NoGuiSession
            } else {
                ScreenOutcome::AgentStopped
            }
        } else if !peer.roles.is_empty() && !peer.supports_screen_source() {
            ScreenOutcome::NoScreenRole
        } else {
            match observed.map(|row| row.readiness) {
                None => ScreenOutcome::Unknown,
                Some(WireReadiness::Ready) if observed.is_some_and(|row| row.token_persisted) => {
                    ScreenOutcome::SavedToken
                }
                Some(WireReadiness::Ready) => ScreenOutcome::ReportedReady,
                Some(WireReadiness::NeedsConsent) => ScreenOutcome::NeedsConsent,
                Some(WireReadiness::DisplayAsleep) => ScreenOutcome::DisplayAsleep,
                Some(WireReadiness::Locked) => ScreenOutcome::Locked,
                Some(WireReadiness::NoGuiSession) => ScreenOutcome::NoGuiSession,
                Some(WireReadiness::Unsupported) => ScreenOutcome::Unsupported,
            }
        };
        Self {
            requested,
            observed,
            request_input: request_input && peer.supports_input_sink(),
            outcome,
        }
    }

    /// Keep Auto on the wire so the host can resolve it against live diagnostics.
    pub(crate) const fn wire_source(self) -> Option<&'static str> {
        match self.outcome {
            ScreenOutcome::ReportedReady | ScreenOutcome::Unknown | ScreenOutcome::SavedToken => {
                Some(self.requested.wire())
            }
            _ => None,
        }
    }
}

/// Unattended lease scope (sets the sliding window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaseScope {
    Personal,
    Org,
}

impl LeaseScope {
    #[must_use]
    pub(crate) const fn window_days(self) -> u64 {
        match self {
            Self::Personal => PERSONAL_LEASE_DAYS,
            Self::Org => ORG_LEASE_DAYS,
        }
    }

    fn from_context(context_kind: &str) -> Self {
        if context_kind == "org" {
            Self::Org
        } else {
            Self::Personal
        }
    }
}

/// A grant's status on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantStatus {
    Unattended(LeaseScope),
    UnattendedViewOnly(LeaseScope),
    Interactive,
    ViewOnly,
    Revoked,
}

impl GrantStatus {
    #[must_use]
    pub(crate) const fn unattended_scope(self) -> Option<LeaseScope> {
        match self {
            Self::Unattended(scope) | Self::UnattendedViewOnly(scope) => Some(scope),
            Self::Interactive | Self::ViewOnly | Self::Revoked => None,
        }
    }

    #[must_use]
    pub(crate) const fn is_unattended(self) -> bool {
        self.unattended_scope().is_some()
    }

    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Unattended(LeaseScope::Personal) => "Unattended · 90 days",
            Self::Unattended(LeaseScope::Org) => "Unattended · 30 days",
            Self::UnattendedViewOnly(LeaseScope::Personal) => "View only · 90 days",
            Self::UnattendedViewOnly(LeaseScope::Org) => "View only · 30 days",
            Self::Interactive => "Can control",
            Self::ViewOnly => "View only",
            Self::Revoked => "Revoked",
        }
    }
}

/// One grant: a `p256:<sha256(SPKI)>` controller (or a daemon) bound to a seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceGrant {
    /// `sgr_…` on the host, `None` for a grant this desktop only knows locally.
    pub(crate) grant_id: Option<String>,
    pub(crate) controller_id: String,
    pub(crate) principal_kind: String,
    pub(crate) principal_spki_b64: Option<String>,
    pub(crate) label: String,
    pub(crate) status: GrantStatus,
    pub(crate) lease_expires_at_unix_s: Option<u64>,
}

impl DeviceGrant {
    #[must_use]
    pub(crate) fn default_principal_kind(controller_id: &str) -> String {
        if controller_id.starts_with("p256:") {
            "device".to_owned()
        } else {
            "daemon".to_owned()
        }
    }

    #[must_use]
    pub(crate) fn unattended(controller_id: &str, scope: LeaseScope, now_unix_s: u64) -> Self {
        let mut g = Self {
            grant_id: None,
            controller_id: controller_id.to_owned(),
            principal_kind: Self::default_principal_kind(controller_id),
            principal_spki_b64: None,
            label: String::new(),
            status: GrantStatus::Unattended(scope),
            lease_expires_at_unix_s: None,
        };
        g.renew(now_unix_s);
        g
    }

    /// Slide an unattended lease forward to `now + window`. No-op for other grants.
    pub(crate) fn renew(&mut self, now_unix_s: u64) {
        if let Some(scope) = self.status.unattended_scope() {
            self.lease_expires_at_unix_s =
                Some(now_unix_s.saturating_add(scope.window_days() * SECONDS_PER_DAY));
        }
    }

    /// Decodes one `GET /v1/devices/seat/list` grant row, keyed by its principal.
    fn from_list_row(row: &Value) -> Option<(String, Self)> {
        let principal = row.get("principal_id").and_then(Value::as_str)?.to_owned();
        let str_of = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default();
        let unix = |k: &str| {
            row.get(k)
                .and_then(Value::as_i64)
                .and_then(|v| u64::try_from(v).ok())
        };
        let active = row.get("active").and_then(Value::as_bool).unwrap_or(true);
        let input = row
            .pointer("/capabilities/input")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status = if !active || unix("revoked_at_unix_s").is_some() {
            GrantStatus::Revoked
        } else if str_of("presence") == "standing_unattended" {
            let scope = LeaseScope::from_context(str_of("context_kind"));
            if input {
                GrantStatus::Unattended(scope)
            } else {
                GrantStatus::UnattendedViewOnly(scope)
            }
        } else if input {
            GrantStatus::Interactive
        } else {
            GrantStatus::ViewOnly
        };
        let hard = unix("hard_expires_at_unix_s");
        let lease_expires_at_unix_s = match status {
            GrantStatus::Revoked => None,
            GrantStatus::Unattended(_) | GrantStatus::UnattendedViewOnly(_) => {
                match (unix("lease_expires_at_unix_s"), hard) {
                    (Some(lease), Some(hard)) => Some(lease.min(hard)),
                    (lease, hard) => lease.or(hard),
                }
            }
            GrantStatus::Interactive | GrantStatus::ViewOnly => hard,
        };
        let principal_kind = row
            .get("principal_kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| Self::default_principal_kind(&principal), str::to_owned);
        let principal_spki_b64 = row
            .get("principal_spki_b64")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let grant = Self {
            grant_id: row
                .get("grant_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            controller_id: principal.clone(),
            principal_kind,
            principal_spki_b64,
            label: str_of("label").to_owned(),
            status,
            lease_expires_at_unix_s,
        };
        Some((principal, grant))
    }
}

/// SSH command that mints a `sw://pair?...` link on `host` over an authenticated channel.
#[must_use]
pub(crate) fn ssh_pair_command(host: &str) -> String {
    format!("ssh {host} sw admin seat pair")
}

/// Body of `POST /v1/devices/seat/pair` for a link this desktop mints.
#[must_use]
pub(crate) fn pair_request_json(caps_preset: &str) -> String {
    json!({
        "seat": "host",
        "caps_preset": caps_preset,
        "presence": "standing_unattended",
        "ttl_s": PAIR_TTL_S,
    })
    .to_string()
}

/// Body of `POST /v1/devices/seat/revoke` for one grant.
#[must_use]
pub(crate) fn revoke_request_json(grant_id: &str) -> String {
    json!({ "grant_id": grant_id }).to_string()
}

/// Pre-rendered scannable QR image for a minted pairing link.
#[derive(Clone)]
pub(crate) struct MintedPairQr {
    pub(crate) pixels: Pixels,
    pub(crate) side: u32,
}

impl std::fmt::Debug for MintedPairQr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedPairQr")
            .field("side", &self.side)
            .finish()
    }
}

/// A pairing link minted on this host.
#[derive(Debug, Clone)]
pub(crate) struct MintedPair {
    pub(crate) uri: String,
    pub(crate) expires_at_unix_s: i64,
    pub(crate) qr: Option<MintedPairQr>,
}

impl PartialEq for MintedPair {
    fn eq(&self, other: &Self) -> bool {
        self.uri == other.uri && self.expires_at_unix_s == other.expires_at_unix_s
    }
}

impl Eq for MintedPair {}

impl MintedPair {
    /// Decodes a `POST /v1/devices/seat/pair` answer.
    pub(crate) fn from_answer(raw: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(raw).map_err(|e| format!("unreadable pairing answer: {e}"))?;
        let uri = v
            .get("pair_uri")
            .and_then(Value::as_str)
            .ok_or("the pairing answer has no pair_uri")?;
        parse_seat_pair_uri(uri.to_owned())
            .map_err(|e| format!("swd minted an invalid pairing link: {e}"))?;
        let qr = crate::qr::QrCode::encode(uri, crate::qr::QrLevel::Low)
            .ok()
            .and_then(|code| code.to_pixels(crate::qr::QUIET_MODULES))
            .map(|(pixels, side)| MintedPairQr { pixels, side });
        Ok(Self {
            uri: uri.to_owned(),
            expires_at_unix_s: v
                .get("expires_at_unix_s")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            qr,
        })
    }
}

/// Pairing modal: mint a link on this host, redeem a pasted one, or copy the SSH command.
#[derive(Debug, Clone, Default)]
pub(crate) struct PairingModal {
    pub(crate) open: bool,
    pub(crate) busy: bool,
    pub(crate) uri_input: TextEdit,
    pub(crate) ssh_host: Option<String>,
    pub(crate) verified: Option<SeatPairUri>,
    pub(crate) minted: Option<MintedPair>,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
}

/// What `swd` reported for a lockdown call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LockdownOutcome {
    pub(crate) locked: bool,
    pub(crate) sessions_closed: u64,
    pub(crate) leases_revoked: u64,
}

impl LockdownOutcome {
    /// Decodes `{ locked, sessions_closed, leases_revoked }`.
    pub(crate) fn from_answer(raw: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(raw).map_err(|e| format!("unreadable lockdown answer: {e}"))?;
        let count = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Ok(Self {
            locked: v
                .get("locked")
                .and_then(Value::as_bool)
                .ok_or("the lockdown answer has no locked flag")?,
            sessions_closed: count("sessions_closed"),
            leases_revoked: count("leases_revoked"),
        })
    }

    #[must_use]
    pub(crate) fn summary(self) -> String {
        if self.locked {
            format!(
                "Lockdown active. Sessions closed: {}. Unattended permissions revoked: {}. New sessions are blocked.",
                self.sessions_closed, self.leases_revoked
            )
        } else {
            "Lockdown ended. Only devices with permission can connect.".into()
        }
    }
}

/// Emergency Seat Lockdown state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LockdownState {
    pub(crate) busy: bool,
    pub(crate) locked: bool,
    pub(crate) summary: Option<String>,
}

/// All custody state the Devices pane renders.
/// Pre-decoded `GET /v1/devices/seat/list` snapshot (parsed off the UI thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedSeatList {
    pub(crate) grants: BTreeMap<String, DeviceGrant>,
    pub(crate) pending_access_requests: Vec<PendingAccessRequest>,
    pub(crate) locked: Option<bool>,
}

/// Parses `GET /v1/devices/seat/list` off the UI thread.
pub(crate) fn decode_seat_list_json(raw: &str) -> Result<DecodedSeatList, String> {
    let v: Value =
        serde_json::from_str(raw).map_err(|e| format!("Could not read device permissions: {e}"))?;
    let mut grants: BTreeMap<String, DeviceGrant> = BTreeMap::new();
    if let Some(rows) = v.get("grants").and_then(Value::as_array) {
        // swd lists newest first. Show an active grant ahead of revoked history.
        for (principal, grant) in rows.iter().filter_map(DeviceGrant::from_list_row) {
            if grants.get(&principal).is_none_or(|current| {
                current.status == GrantStatus::Revoked && grant.status != GrantStatus::Revoked
            }) {
                let _previous = grants.insert(principal, grant);
            }
        }
    }
    let pending_access_requests = v
        .get("pending_access_requests")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(PendingAccessRequest::from_row)
                .collect()
        })
        .unwrap_or_default();
    let locked = v
        .get("locked")
        .or_else(|| v.get("locked_down"))
        .and_then(Value::as_bool);
    Ok(DecodedSeatList {
        grants,
        pending_access_requests,
        locked,
    })
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SeatCustodyState {
    pub(crate) source_mode: SourceMode,
    /// Grants keyed by principal (`p256:…` controller key ID or peer daemon ID).
    pub(crate) grants: BTreeMap<String, DeviceGrant>,
    /// Pending access requests sent by federated peers awaiting local approval.
    pub(crate) pending_access_requests: Vec<PendingAccessRequest>,
    pub(crate) pairing: PairingModal,
    pub(crate) lockdown: LockdownState,
}

/// Formats a seat-custody pairing validation error without leaking internal crate prefixes.
#[must_use]
pub(crate) fn format_pairing_validation_error(err: &str) -> String {
    let trimmed = err.trim();
    let detail = trimmed
        .strip_prefix("invalid seat custody input: ")
        .unwrap_or(trimmed);
    format!("Not a valid pairing link: {detail}")
}

impl SeatCustodyState {
    #[must_use]
    pub(crate) fn grant_for(&self, principal: &str) -> Option<&DeviceGrant> {
        self.grants.get(principal)
    }

    /// Validate the pasted pairing link with `sw-client-core` and keep it for redemption.
    pub(crate) fn verify_pairing_input(&mut self) -> bool {
        match parse_seat_pair_uri(self.pairing.uri_input.text.clone()) {
            Ok(uri) => {
                self.pairing.verified = Some(uri);
                self.pairing.error = None;
                true
            }
            Err(err) => {
                self.pairing.verified = None;
                self.pairing.error = Some(format_pairing_validation_error(&err.to_string()));
                false
            }
        }
    }

    pub(crate) fn open_pairing(&mut self, ssh_host: Option<String>) {
        self.pairing = PairingModal {
            open: true,
            ssh_host,
            ..PairingModal::default()
        };
    }

    /// Fold a `GET /v1/devices/seat/list` answer: the host's grants and lockdown flag.
    #[cfg(test)]
    pub(crate) fn apply_seat_list_json(&mut self, raw: &str) -> Result<(), String> {
        let decoded = decode_seat_list_json(raw)?;
        let _ = self.apply_seat_list_decoded(decoded);
        Ok(())
    }

    /// Applies pre-decoded `GET /v1/devices/seat/list` state and returns `true` only when
    /// grants, pending access requests, or lockdown state actually changed.
    pub(crate) fn apply_seat_list_decoded(&mut self, decoded: DecodedSeatList) -> bool {
        let mut changed = false;
        if self.grants != decoded.grants {
            self.grants = decoded.grants;
            changed = true;
        }
        if self.pending_access_requests != decoded.pending_access_requests {
            self.pending_access_requests = decoded.pending_access_requests;
            changed = true;
        }
        if !self.lockdown.busy
            && let Some(locked) = decoded.locked
            && self.lockdown.locked != locked
        {
            self.lockdown.locked = locked;
            changed = true;
        }
        changed
    }

    /// Mark lockdown as in flight (`< 1 s` budget on the host).
    pub(crate) fn begin_lockdown(&mut self) {
        self.lockdown.busy = true;
    }

    /// Apply a finished lockdown: every grant is revoked locally and new sessions are refused.
    pub(crate) fn finish_lockdown(&mut self, summary: String) {
        for grant in self.grants.values_mut() {
            grant.status = GrantStatus::Revoked;
            grant.lease_expires_at_unix_s = None;
        }
        self.lockdown = LockdownState {
            busy: false,
            locked: true,
            summary: Some(summary),
        };
    }

    /// Apply what `swd` reported for an engage or a clear.
    pub(crate) fn apply_lockdown(&mut self, outcome: LockdownOutcome) {
        if outcome.locked {
            self.finish_lockdown(outcome.summary());
        } else {
            self.lockdown = LockdownState {
                busy: false,
                locked: false,
                summary: Some(outcome.summary()),
            };
        }
    }

    /// A lockdown call failed: nothing changed on the host.
    pub(crate) fn fail_lockdown(&mut self, error: String) {
        self.lockdown.busy = false;
        self.lockdown.summary = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugged_in::PeerNetworkPath;
    use plugged_in_protocol::{Edge, SeatSourceStatus};

    const NOW: u64 = 1_796_832_000;
    const PIN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    fn peer(readiness: &str, draining: bool, screen: bool) -> FederatedDevicePeer {
        FederatedDevicePeer {
            daemon: "01HOST".into(),
            display_name: "host".into(),
            reachable: true,
            agent_running: true,
            readiness: readiness.into(),
            os: "macos".into(),
            form_factor: "desktop".into(),
            roles: if screen {
                vec!["screen_source".into()]
            } else {
                vec!["input_sink".into()]
            },
            remembered_edge: Edge::Right,
            error: None,
            draining,
            network_path: PeerNetworkPath::DirectLan,
            remediation_hints: Vec::new(),
            sources: Vec::new(),
            known_controllers: Vec::new(),
        }
    }

    fn source(mode: WireSourceMode, readiness: WireReadiness, token: bool) -> SeatSourceStatus {
        SeatSourceStatus {
            mode,
            readiness,
            token_persisted: token,
        }
    }

    #[test]
    fn source_modes_go_on_the_wire_as_auto_display_virtual() {
        assert_eq!(SourceMode::default().wire(), "auto");
        assert_eq!(SourceMode::PhysicalDisplay.wire(), "display");
        assert_eq!(SourceMode::VirtualDisplay.wire(), "virtual");
    }

    fn decide(p: &FederatedDevicePeer, mode: SourceMode) -> ScreenDecision {
        ScreenDecision::for_peer(p, mode, &SeatCustodyState::default(), false, true)
    }

    #[test]
    fn missing_diagnostics_defer_to_host_without_claiming_capture() {
        let mut p = peer("ready", true, true);
        p.network_path = PeerNetworkPath::TailscaleDerp {
            region: "fra".into(),
        };
        for mode in SourceMode::ALL {
            let d = decide(&p, mode);
            assert_eq!(d.outcome, ScreenOutcome::Unknown);
            assert_eq!(d.wire_source(), Some(mode.wire()));
            assert!(!d.request_input);
        }
        p.sources = vec![source(WireSourceMode::Display, WireReadiness::Ready, true)];
        assert_eq!(
            decide(&p, SourceMode::VirtualDisplay).outcome,
            ScreenOutcome::Unknown
        );
        let d = decide(&p, SourceMode::Auto);
        assert_eq!(d.outcome, ScreenOutcome::SavedToken);
        assert_eq!(d.wire_source(), Some("auto"));
    }

    #[test]
    fn explicit_sources_are_independent_and_tokens_do_not_override_blockers() {
        let mut p = peer("ready", false, true);
        for (fact, expected) in [
            (WireReadiness::Locked, ScreenOutcome::Locked),
            (WireReadiness::NeedsConsent, ScreenOutcome::NeedsConsent),
            (WireReadiness::DisplayAsleep, ScreenOutcome::DisplayAsleep),
            (WireReadiness::Unsupported, ScreenOutcome::Unsupported),
            (WireReadiness::NoGuiSession, ScreenOutcome::NoGuiSession),
        ] {
            p.sources = vec![
                source(WireSourceMode::Display, fact, true),
                source(WireSourceMode::Virtual, WireReadiness::Ready, false),
            ];
            let display = decide(&p, SourceMode::PhysicalDisplay);
            assert_eq!(display.outcome, expected);
            assert_eq!(display.wire_source(), None);
            assert_eq!(
                decide(&p, SourceMode::VirtualDisplay).wire_source(),
                Some("virtual")
            );
            let auto = decide(&p, SourceMode::Auto);
            assert_eq!(auto.observed, Some(p.sources[1]));
            assert_eq!(auto.wire_source(), Some("auto"));
        }
        p.sources = vec![
            source(WireSourceMode::Display, WireReadiness::Ready, false),
            source(WireSourceMode::Virtual, WireReadiness::NeedsConsent, false),
        ];
        assert_eq!(
            decide(&p, SourceMode::PhysicalDisplay).wire_source(),
            Some("display")
        );
        assert_eq!(decide(&p, SourceMode::VirtualDisplay).wire_source(), None);
    }

    #[test]
    fn common_blockers_apply_to_every_action() {
        let mut p = peer("ready", false, false);
        for mode in SourceMode::ALL {
            assert_eq!(decide(&p, mode).outcome, ScreenOutcome::NoScreenRole);
            p.agent_running = false;
            assert_eq!(decide(&p, mode).outcome, ScreenOutcome::AgentStopped);
            p.readiness = "no_gui_session".into();
            assert_eq!(decide(&p, mode).outcome, ScreenOutcome::NoGuiSession);
            p.readiness = "ready".into();
            p.reachable = false;
            assert_eq!(decide(&p, mode).outcome, ScreenOutcome::Unreachable);
            let d = ScreenDecision::for_peer(&p, mode, &SeatCustodyState::default(), true, false);
            assert_eq!(d.outcome, ScreenOutcome::Busy);
            assert_eq!(d.wire_source(), None);
            p.reachable = true;
            p.agent_running = true;
        }
    }

    #[test]
    fn revoked_grant_on_this_host_leaves_peer_source_available_until_lockdown() {
        let mut custody = SeatCustodyState::default();
        custody
            .apply_seat_list_json(
                r#"{"locked": false, "grants": [{"principal_id": "01HOST", "active": false}]}"#,
            )
            .expect("decodes");
        let host = peer("ready", false, true);
        assert_eq!(
            ScreenDecision::for_peer(&host, SourceMode::Auto, &custody, false, false).wire_source(),
            Some("auto")
        );

        custody.finish_lockdown(String::new());
        let locked = ScreenDecision::for_peer(&host, SourceMode::Auto, &custody, false, false);
        assert_eq!(locked.outcome, ScreenOutcome::Lockdown);
        assert_eq!(locked.wire_source(), None);
    }

    #[test]
    fn unattended_leases_slide_90d_personal_30d_org() {
        let day = SECONDS_PER_DAY;
        let mut personal = DeviceGrant::unattended("p256:ab", LeaseScope::Personal, NOW);
        assert_eq!(personal.lease_expires_at_unix_s, Some(NOW + 90 * day));
        assert_eq!(personal.status.label(), "Unattended · 90 days");
        personal.renew(NOW + 10 * day);
        assert_eq!(personal.lease_expires_at_unix_s, Some(NOW + 100 * day));

        let org = DeviceGrant::unattended("p256:cd", LeaseScope::Org, NOW);
        assert_eq!(org.lease_expires_at_unix_s, Some(NOW + 30 * day));
        assert_eq!(org.status.label(), "Unattended · 30 days");
    }

    #[test]
    fn seat_list_rows_become_grants_and_lockdown() {
        let raw = json!({
            "locked": false,
            "grants": [
                { "grant_id": "sgr_a", "principal_kind": "device", "principal_id": "p256:aa",
                  "label": "Laptop", "presence": "standing_unattended", "context_kind": "org",
                  "capabilities": { "view": true, "input": true }, "active": true,
                  "lease_expires_at_unix_s": 2_000 },
                { "grant_id": "sgr_b", "principal_kind": "daemon", "principal_id": "dmn_peer",
                  "presence": "ephemeral", "capabilities": { "view": true, "input": false },
                  "active": true, "hard_expires_at_unix_s": 900 },
                { "grant_id": "sgr_c", "principal_id": "p256:cc", "presence": "ask_authority",
                  "capabilities": { "view": true, "input": true }, "active": true },
                { "grant_id": "sgr_d", "principal_id": "p256:dd", "active": false,
                  "revoked_at_unix_s": 5 },
                { "grant_id": "sgr_old_b", "principal_id": "dmn_peer", "active": false,
                  "revoked_at_unix_s": 5 },
                { "grant_id": "no-principal" }
            ]
        })
        .to_string();
        let mut custody = SeatCustodyState::default();
        custody.apply_seat_list_json(&raw).expect("decodes");
        assert_eq!(custody.grants.len(), 4);
        let g = |k: &str| custody.grant_for(k).expect(k).clone();
        assert_eq!(
            g("p256:aa").status,
            GrantStatus::Unattended(LeaseScope::Org)
        );
        assert_eq!(g("p256:aa").lease_expires_at_unix_s, Some(2_000));
        assert_eq!(g("p256:aa").grant_id.as_deref(), Some("sgr_a"));
        assert_eq!(g("dmn_peer").status, GrantStatus::ViewOnly);
        assert_eq!(g("dmn_peer").grant_id.as_deref(), Some("sgr_b"));
        assert_eq!(g("dmn_peer").lease_expires_at_unix_s, Some(900));
        assert_eq!(g("p256:cc").status, GrantStatus::Interactive);
        assert_eq!(g("p256:dd").status, GrantStatus::Revoked);
        assert!(!custody.lockdown.locked);
        custody
            .apply_seat_list_json(r#"{"locked_down": true, "grants": []}"#)
            .expect("decodes");
        assert!(custody.lockdown.locked);
        assert!(custody.grants.is_empty());
        assert!(custody.apply_seat_list_json("nope").is_err());
    }

    #[test]
    fn lockdown_answer_revokes_every_grant() {
        let mut custody = SeatCustodyState::default();
        let _prev = custody.grants.insert(
            "a".into(),
            DeviceGrant::unattended("p256:a", LeaseScope::Personal, NOW),
        );
        custody.begin_lockdown();
        assert!(custody.lockdown.busy);
        let outcome = LockdownOutcome::from_answer(
            r#"{"locked":true,"locked_down":true,"sessions_closed":2,"leases_revoked":3}"#,
        )
        .expect("decodes");
        custody.apply_lockdown(outcome);
        assert!(!custody.lockdown.busy);
        assert!(custody.lockdown.locked);
        assert!(
            custody
                .grants
                .values()
                .all(|g| g.status == GrantStatus::Revoked && g.lease_expires_at_unix_s.is_none())
        );
        let summary = custody.lockdown.summary.clone().unwrap_or_default();
        assert!(summary.contains("Sessions closed: 2"), "{summary}");
        assert!(
            summary.contains("Unattended permissions revoked: 3"),
            "{summary}"
        );

        custody
            .apply_lockdown(LockdownOutcome::from_answer(r#"{"locked":false}"#).expect("decodes"));
        assert!(!custody.lockdown.locked);
        assert!(LockdownOutcome::from_answer("{}").is_err());
        assert_eq!(LOCKDOWN_ENDPOINT, "/v1/devices/seat/lockdown");
    }

    #[test]
    fn wave6_pair_uris_parse_and_old_ones_are_refused() {
        let raw = format!(
            "sw://pair?daemon=dmn_01HOST&token=tok123&tls_pin={PIN}&addrs=100.64.0.7:7443,[fd7a::7]:7443&relays=https://relay.example.org"
        );
        let mut custody = SeatCustodyState::default();
        custody.open_pairing(Some("maybe".into()));
        assert!(custody.pairing.open);
        custody.pairing.uri_input = TextEdit::new(raw);
        assert!(custody.verify_pairing_input());
        let uri = custody.pairing.verified.clone().expect("verified");
        assert_eq!(uri.daemon, "dmn_01HOST");
        assert_eq!(uri.token, "tok123");
        assert_eq!(uri.tls_pin.as_deref(), Some(PIN));
        assert_eq!(uri.addrs.len(), 2);
        assert_eq!(uri.relays, vec!["https://relay.example.org".to_owned()]);

        for bad in [
            "".to_owned(),
            "nope".to_owned(),
            "sw://pair?host=01HOST&code=ABCD2345&exp=1&fp=deadbeef".to_owned(),
            "sw://pair?daemon=dmn_01HOST".to_owned(),
            "sw://pair?daemon=dmn_01HOST&token=t&tls_pin=xyz".to_owned(),
        ] {
            custody.pairing.uri_input = TextEdit::new(bad.clone());
            assert!(!custody.verify_pairing_input(), "accepted {bad}");
            let err = custody.pairing.error.as_deref().expect("error");
            assert!(
                !err.contains("invalid seat custody input:"),
                "leaked internal prefix for {bad:?}: {err}"
            );
            assert!(custody.pairing.verified.is_none());
        }
        assert_eq!(
            format_pairing_validation_error("invalid seat custody input: pairing link is empty"),
            "Not a valid pairing link: pairing link is empty"
        );
        assert_eq!(ssh_pair_command("maybe"), "ssh maybe sw admin seat pair");
    }

    #[test]
    fn pair_and_revoke_bodies_and_minted_answer() {
        let pair: Value = serde_json::from_str(&pair_request_json("interactive")).expect("json");
        assert_eq!(pair["caps_preset"], "interactive");
        assert_eq!(pair["presence"], "standing_unattended");
        assert_eq!(pair["ttl_s"], PAIR_TTL_S);
        let revoke: Value = serde_json::from_str(&revoke_request_json("sgr_a")).expect("json");
        assert_eq!(revoke["grant_id"], "sgr_a");

        let minted = MintedPair::from_answer(
            &json!({
                "pair_uri": format!("sw://pair?daemon=dmn_x&token=t1&tls_pin={PIN}&addrs=&iroh=&relays="),
                "expires_at_unix_s": 600
            })
            .to_string(),
        )
        .expect("minted");
        assert!(minted.uri.starts_with("sw://pair?daemon=dmn_x"));
        assert_eq!(minted.expires_at_unix_s, 600);
        assert!(MintedPair::from_answer(r#"{"pair_uri":"sw://pair?host=x"}"#).is_err());
    }

    #[test]
    fn seat_list_decodes_pending_access_requests_principal_kind_and_spki() {
        let raw = json!({
            "locked": false,
            "grants": [
                {
                    "grant_id": "sgr_dev",
                    "principal_kind": "device",
                    "principal_id": "p256:0123456789abcdef",
                    "principal_spki_b64": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEtest",
                    "label": "iPhone 17",
                    "presence": "standing_unattended",
                    "context_kind": "personal",
                    "capabilities": { "view": true, "input": true },
                    "active": true,
                    "lease_expires_at_unix_s": 5_000
                },
                {
                    "grant_id": "sgr_legacy_dev",
                    "principal_id": "p256:fedcba9876543210",
                    "label": "Old Daemon Device",
                    "presence": "ask_authority",
                    "capabilities": { "view": true, "input": false },
                    "active": true
                },
                {
                    "grant_id": "sgr_legacy_daemon",
                    "principal_id": "dmn_peer_1",
                    "presence": "ephemeral",
                    "capabilities": { "view": true, "input": true },
                    "active": true
                }
            ],
            "pending_access_requests": [
                {
                    "controller_key_id": "p256:aaaaaaaaaaaaaaaa",
                    "controller_spki_b64": "SPKI_REQ_1",
                    "label": "iPad Pro",
                    "requested_by_daemon": "dmn_mac",
                    "requested_by_label": "MacBook",
                    "requested_at_unix_s": 1_000,
                    "expires_at_unix_s": 87_400
                },
                {
                    "controller_key_id": "",
                    "controller_spki_b64": "BAD"
                }
            ]
        })
        .to_string();

        let decoded = decode_seat_list_json(&raw).expect("decodes");
        assert_eq!(decoded.grants.len(), 3);
        let dev = decoded.grants.get("p256:0123456789abcdef").expect("dev");
        assert_eq!(dev.principal_kind, "device");
        assert_eq!(
            dev.principal_spki_b64.as_deref(),
            Some("MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEtest")
        );
        let legacy_dev = decoded
            .grants
            .get("p256:fedcba9876543210")
            .expect("legacy dev");
        assert_eq!(legacy_dev.principal_kind, "device");
        assert_eq!(legacy_dev.principal_spki_b64, None);
        let legacy_daemon = decoded.grants.get("dmn_peer_1").expect("legacy daemon");
        assert_eq!(legacy_daemon.principal_kind, "daemon");

        assert_eq!(decoded.pending_access_requests.len(), 1);
        let req = &decoded.pending_access_requests[0];
        assert_eq!(req.controller_key_id, "p256:aaaaaaaaaaaaaaaa");
        assert_eq!(req.controller_spki_b64, "SPKI_REQ_1");
        assert_eq!(req.label, "iPad Pro");
        assert_eq!(req.requested_by_daemon, "dmn_mac");
        assert_eq!(req.requested_by_label, "MacBook");
        assert_eq!(req.requested_at_unix_s, 1_000);
        assert_eq!(req.expires_at_unix_s, 87_400);
        assert!(!req.controller_signed);
        assert_eq!(req.verification_code, "");

        let mut custody = SeatCustodyState::default();
        assert!(custody.apply_seat_list_decoded(decoded.clone()));
        assert!(
            !custody.apply_seat_list_decoded(decoded.clone()),
            "identical poll must report false"
        );
        let mut without_req = decoded;
        without_req.pending_access_requests.clear();
        assert!(
            custody.apply_seat_list_decoded(without_req),
            "removing a pending request must report true"
        );
    }

    #[test]
    fn federated_request_json_builders_match_wire_contract() {
        let grant: Value = serde_json::from_str(&grant_device_request_json(
            "p256:11223344",
            "SPKI_B64",
            "My Phone",
            "interactive",
        ))
        .expect("grant json");
        assert_eq!(grant["principal_kind"], "device");
        assert_eq!(grant["principal_id"], "p256:11223344");
        assert_eq!(grant["principal_spki_b64"], "SPKI_B64");
        assert_eq!(grant["label"], "My Phone");
        assert_eq!(grant["target_seat"], "host");
        assert_eq!(grant["caps_preset"], "interactive");
        assert_eq!(grant["presence"], "standing_unattended");
        assert_eq!(grant["context_kind"], "personal");

        let req: Value =
            serde_json::from_str(&access_request_submit_json("dmn_peer", "p256:11223344"))
                .expect("access request json");
        assert_eq!(req["peer"], "dmn_peer");
        assert_eq!(req["controller_key_id"], "p256:11223344");

        let dismiss: Value = serde_json::from_str(&dismiss_access_request_json("p256:11223344"))
            .expect("dismiss json");
        assert_eq!(dismiss["controller_key_id"], "p256:11223344");
    }

    #[test]
    fn standing_unattended_view_only_preserves_capability_and_sliding_lease() {
        let day = SECONDS_PER_DAY;
        let raw = json!({
            "locked": false,
            "grants": [
                {
                    "grant_id": "sgr_view_personal",
                    "principal_kind": "device",
                    "principal_id": "p256:viewpersonal",
                    "label": "Travel iPad",
                    "presence": "standing_unattended",
                    "context_kind": "personal",
                    "capabilities": { "view": true, "input": false },
                    "active": true,
                    "lease_expires_at_unix_s": 5_000
                },
                {
                    "grant_id": "sgr_view_org",
                    "principal_kind": "device",
                    "principal_id": "p256:vieworg",
                    "label": "Audit Tablet",
                    "presence": "standing_unattended",
                    "context_kind": "org",
                    "capabilities": { "view": true, "input": false },
                    "active": true,
                    "lease_expires_at_unix_s": 4_000,
                    "hard_expires_at_unix_s": 3_500
                },
                {
                    "grant_id": "sgr_ctrl_personal",
                    "principal_kind": "device",
                    "principal_id": "p256:ctrlpersonal",
                    "label": "My Phone",
                    "presence": "standing_unattended",
                    "context_kind": "personal",
                    "capabilities": { "view": true, "input": true },
                    "active": true,
                    "lease_expires_at_unix_s": 6_000
                }
            ]
        })
        .to_string();

        let decoded = decode_seat_list_json(&raw).expect("decodes");

        let mut personal_view = decoded
            .grants
            .get("p256:viewpersonal")
            .expect("personal view")
            .clone();
        assert_eq!(
            personal_view.status,
            GrantStatus::UnattendedViewOnly(LeaseScope::Personal)
        );
        assert_eq!(personal_view.status.label(), "View only · 90 days");
        assert!(personal_view.status.is_unattended());
        assert_eq!(personal_view.lease_expires_at_unix_s, Some(5_000));
        personal_view.renew(NOW);
        assert_eq!(
            personal_view.lease_expires_at_unix_s,
            Some(NOW + PERSONAL_LEASE_DAYS * day)
        );

        let mut org_view = decoded
            .grants
            .get("p256:vieworg")
            .expect("org view")
            .clone();
        assert_eq!(
            org_view.status,
            GrantStatus::UnattendedViewOnly(LeaseScope::Org)
        );
        assert_eq!(org_view.status.label(), "View only · 30 days");
        assert!(org_view.status.is_unattended());
        assert_eq!(org_view.lease_expires_at_unix_s, Some(3_500));
        org_view.renew(NOW);
        assert_eq!(
            org_view.lease_expires_at_unix_s,
            Some(NOW + ORG_LEASE_DAYS * day)
        );

        let personal_ctrl = decoded
            .grants
            .get("p256:ctrlpersonal")
            .expect("personal ctrl");
        assert_eq!(
            personal_ctrl.status,
            GrantStatus::Unattended(LeaseScope::Personal)
        );
        assert_eq!(personal_ctrl.status.label(), "Unattended · 90 days");
        assert_eq!(personal_ctrl.lease_expires_at_unix_s, Some(6_000));
    }

    #[test]
    fn access_request_and_known_controller_decode_verification_code_and_signed_flag() {
        let identity =
            sw_client_core::seat_auth::SoftwareP256Identity::generate().expect("identity");
        let valid_spki =
            sw_client_core::seat_auth::ControllerKey::new(std::sync::Arc::new(identity))
                .expect("controller key")
                .spki_b64();
        let expected_code = verification_code_for_spki(&valid_spki);
        assert_eq!(expected_code.len(), 14);
        assert_eq!(expected_code.as_bytes()[4], b'-');
        assert_eq!(expected_code.as_bytes()[9], b'-');
        assert_eq!(verification_code_for_spki("not-valid-spki"), "");

        // Derives verification_code from SPKI when omitted; controller_signed defaults false.
        let fallback_req = PendingAccessRequest::from_row(&json!({
            "controller_key_id": "p256:fallback00112233",
            "controller_spki_b64": valid_spki,
            "label": "Fallback Phone",
            "requested_by_daemon": "dmn_peer",
            "requested_by_label": "Studio Mac",
            "requested_at_unix_s": 100,
            "expires_at_unix_s": 900
        }))
        .expect("fallback pending request");
        assert!(!fallback_req.controller_signed);
        assert_eq!(fallback_req.verification_code, expected_code);

        // Spoofed wire verification_code must be IGNORED and recomputed from controller_spki_b64.
        let signed_req = PendingAccessRequest::from_row(&json!({
            "controller_key_id": "p256:signed0011223344",
            "controller_spki_b64": valid_spki,
            "label": "Signed Phone",
            "requested_by_daemon": "dmn_peer",
            "requested_by_label": "Studio Mac",
            "requested_at_unix_s": 100,
            "expires_at_unix_s": 900,
            "controller_signed": true,
            "verification_code": "FAKE-CODE-1234"
        }))
        .expect("signed pending request");
        assert!(signed_req.controller_signed);
        assert_eq!(signed_req.verification_code, expected_code);
        assert_ne!(signed_req.verification_code, "FAKE-CODE-1234");

        let known_fallback = KnownPeerController::from_row(&json!({
            "controller_key_id": "p256:known00112233445",
            "controller_spki_b64": valid_spki,
            "label": "Known Tablet"
        }))
        .expect("known fallback");
        assert_eq!(known_fallback.verification_code, expected_code);

        let known_spoofed = KnownPeerController::from_row(&json!({
            "controller_key_id": "p256:known00112233446",
            "controller_spki_b64": valid_spki,
            "label": "Known Phone",
            "verification_code": "FAKE-CODE-1234"
        }))
        .expect("known spoofed");
        assert_eq!(known_spoofed.verification_code, expected_code);
        assert_ne!(known_spoofed.verification_code, "FAKE-CODE-1234");
    }
}

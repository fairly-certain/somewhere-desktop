//! Zero-trust seat custody state for the Devices pane (ADR-006, Wave 6):
//! - Source Mode selector (`Auto (Unattended)`, `Physical Display`, `Virtual Display`), sent as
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
use rune::TextEdit;
use serde_json::{Value, json};
use sw_client_core::SeatPairUri;
use sw_client_core::seat_auth::parse_seat_pair_uri;

use crate::plugged_in::FederatedDevicePeer;

/// `swd` endpoint that tears down every seat and revokes every unattended lease in `< 1 s`.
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
            Self::Auto => "Auto (Unattended)",
            Self::PhysicalDisplay => "Physical Display",
            Self::VirtualDisplay => "Virtual Display",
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

/// Readiness of a peer's screen source for the selected [`SourceMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceReadiness {
    Ready,
    /// `Auto` will capture a virtual display because the physical one is not ready.
    DisplayAsleepAutoVirtual,
    DisplayAsleep,
    NeedsConsent,
    Locked,
    NoGuiSession,
    Unsupported,
}

impl SourceReadiness {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::DisplayAsleepAutoVirtual => "Display Asleep → Auto Virtual",
            Self::DisplayAsleep => "Display Asleep",
            Self::NeedsConsent => "Needs Consent",
            Self::Locked => "Locked",
            Self::NoGuiSession => "No GUI Session",
            Self::Unsupported => "Unsupported",
        }
    }

    const fn from_wire(readiness: WireReadiness) -> Self {
        match readiness {
            WireReadiness::Ready => Self::Ready,
            WireReadiness::NeedsConsent => Self::NeedsConsent,
            WireReadiness::DisplayAsleep => Self::DisplayAsleep,
            WireReadiness::Locked => Self::Locked,
            WireReadiness::NoGuiSession => Self::NoGuiSession,
            WireReadiness::Unsupported => Self::Unsupported,
        }
    }

    /// Derive readiness from the peer row, the selected mode and the custody state. A peer
    /// that reports `sources` is resolved exactly as its host will; an older one falls back
    /// to its seat readiness and drain flag.
    #[must_use]
    pub(crate) fn for_peer(
        peer: &FederatedDevicePeer,
        mode: SourceMode,
        custody: &SeatCustodyState,
    ) -> Self {
        // The peer host authorises requests to view its screen.
        if custody.lockdown.locked {
            return Self::Locked;
        }
        if !peer.sources.is_empty() {
            return match resolve_source_mode(mode.to_wire(), &peer.sources, false) {
                SourceResolution::Use(WireSourceMode::Virtual) if mode == SourceMode::Auto => {
                    Self::DisplayAsleepAutoVirtual
                }
                SourceResolution::Use(_) => Self::Ready,
                SourceResolution::Refuse(readiness) => Self::from_wire(readiness),
            };
        }
        if peer.readiness == "needs_consent" || !peer.supports_screen_source() {
            return Self::NeedsConsent;
        }
        if peer.draining && mode == SourceMode::Auto {
            return Self::DisplayAsleepAutoVirtual;
        }
        Self::Ready
    }

    /// Wire `source_mode` for `POST /v1/devices/screen/start`, or `None` when locked. `Auto`
    /// stays `auto`: the host resolves it against its own live sources.
    #[must_use]
    pub(crate) const fn wire_source(self, mode: SourceMode) -> Option<&'static str> {
        match self {
            Self::Locked => None,
            _ => Some(mode.wire()),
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
    Interactive,
    ViewOnly,
    Revoked,
}

impl GrantStatus {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Unattended(LeaseScope::Personal) => "Unattended 90d sliding",
            Self::Unattended(LeaseScope::Org) => "Unattended 30d sliding",
            Self::Interactive => "Interactive",
            Self::ViewOnly => "View Only",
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
    pub(crate) label: String,
    pub(crate) status: GrantStatus,
    pub(crate) lease_expires_at_unix_s: Option<u64>,
}

impl DeviceGrant {
    #[must_use]
    pub(crate) fn unattended(controller_id: &str, scope: LeaseScope, now_unix_s: u64) -> Self {
        let mut g = Self {
            grant_id: None,
            controller_id: controller_id.to_owned(),
            label: String::new(),
            status: GrantStatus::Unattended(scope),
            lease_expires_at_unix_s: None,
        };
        g.renew(now_unix_s);
        g
    }

    /// Slide an unattended lease forward to `now + window`. No-op for other grants.
    pub(crate) fn renew(&mut self, now_unix_s: u64) {
        if let GrantStatus::Unattended(scope) = self.status {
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
            GrantStatus::Unattended(LeaseScope::from_context(str_of("context_kind")))
        } else if input {
            GrantStatus::Interactive
        } else {
            GrantStatus::ViewOnly
        };
        let hard = unix("hard_expires_at_unix_s");
        let lease_expires_at_unix_s = match status {
            GrantStatus::Revoked => None,
            GrantStatus::Unattended(_) => match (unix("lease_expires_at_unix_s"), hard) {
                (Some(lease), Some(hard)) => Some(lease.min(hard)),
                (lease, hard) => lease.or(hard),
            },
            GrantStatus::Interactive | GrantStatus::ViewOnly => hard,
        };
        let grant = Self {
            grant_id: row
                .get("grant_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            controller_id: principal.clone(),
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

/// A pairing link minted on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MintedPair {
    pub(crate) uri: String,
    pub(crate) expires_at_unix_s: i64,
}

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
        Ok(Self {
            uri: uri.to_owned(),
            expires_at_unix_s: v
                .get("expires_at_unix_s")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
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
                "Closed {} session(s) and revoked {} unattended lease(s). New sessions are refused until the lockdown is cleared.",
                self.sessions_closed, self.leases_revoked
            )
        } else {
            "Lockdown cleared. Seats accept granted controllers again.".into()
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
#[derive(Debug, Clone, Default)]
pub(crate) struct SeatCustodyState {
    pub(crate) source_mode: SourceMode,
    /// Grants keyed by principal (`p256:…` controller key ID or peer daemon ID).
    pub(crate) grants: BTreeMap<String, DeviceGrant>,
    pub(crate) pairing: PairingModal,
    pub(crate) lockdown: LockdownState,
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
                self.pairing.error = Some(format!("Not a valid pairing link: {err}"));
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
    pub(crate) fn apply_seat_list_json(&mut self, raw: &str) -> Result<(), String> {
        let v: Value =
            serde_json::from_str(raw).map_err(|e| format!("unreadable seat list: {e}"))?;
        self.grants.clear();
        if let Some(rows) = v.get("grants").and_then(Value::as_array) {
            // swd lists newest first. Show an active grant ahead of revoked history.
            for (principal, grant) in rows.iter().filter_map(DeviceGrant::from_list_row) {
                if self.grants.get(&principal).is_none_or(|current| {
                    current.status == GrantStatus::Revoked && grant.status != GrantStatus::Revoked
                }) {
                    let _previous = self.grants.insert(principal, grant);
                }
            }
        }
        if !self.lockdown.busy
            && let Some(locked) = v
                .get("locked")
                .or_else(|| v.get("locked_down"))
                .and_then(Value::as_bool)
        {
            self.lockdown.locked = locked;
        }
        Ok(())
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
        let custody = SeatCustodyState::default();
        let ready =
            SourceReadiness::for_peer(&peer("ready", false, true), SourceMode::Auto, &custody);
        assert_eq!(ready.wire_source(SourceMode::Auto), Some("auto"));
        assert_eq!(
            ready.wire_source(SourceMode::VirtualDisplay),
            Some("virtual")
        );
    }

    #[test]
    fn legacy_peers_fall_back_to_drain_and_consent() {
        let custody = SeatCustodyState::default();
        let asleep =
            SourceReadiness::for_peer(&peer("ready", true, true), SourceMode::Auto, &custody);
        assert_eq!(asleep, SourceReadiness::DisplayAsleepAutoVirtual);
        assert_eq!(asleep.label(), "Display Asleep → Auto Virtual");
        assert_eq!(
            SourceReadiness::for_peer(
                &peer("ready", true, true),
                SourceMode::PhysicalDisplay,
                &custody
            ),
            SourceReadiness::Ready
        );
        assert_eq!(
            SourceReadiness::for_peer(
                &peer("needs_consent", false, true),
                SourceMode::Auto,
                &custody
            ),
            SourceReadiness::NeedsConsent
        );
        assert_eq!(
            SourceReadiness::for_peer(&peer("ready", false, false), SourceMode::Auto, &custody),
            SourceReadiness::NeedsConsent
        );
    }

    #[test]
    fn reported_sources_resolve_like_the_host() {
        let custody = SeatCustodyState::default();
        let mut p = peer("ready", false, true);
        p.sources = vec![
            source(WireSourceMode::Display, WireReadiness::DisplayAsleep, false),
            source(WireSourceMode::Virtual, WireReadiness::Ready, false),
        ];
        let at = |mode| SourceReadiness::for_peer(&p, mode, &custody);
        assert_eq!(
            at(SourceMode::Auto),
            SourceReadiness::DisplayAsleepAutoVirtual
        );
        assert_eq!(
            at(SourceMode::PhysicalDisplay),
            SourceReadiness::DisplayAsleep
        );
        assert_eq!(at(SourceMode::VirtualDisplay), SourceReadiness::Ready);

        p.sources = vec![
            source(WireSourceMode::Display, WireReadiness::Locked, false),
            source(WireSourceMode::Virtual, WireReadiness::NeedsConsent, true),
        ];
        let at = |mode| SourceReadiness::for_peer(&p, mode, &custody);
        // A persisted portal token makes the virtual source usable unattended.
        assert_eq!(
            at(SourceMode::Auto),
            SourceReadiness::DisplayAsleepAutoVirtual
        );
        assert_eq!(at(SourceMode::PhysicalDisplay), SourceReadiness::Locked);

        p.sources = vec![source(
            WireSourceMode::Display,
            WireReadiness::NeedsConsent,
            false,
        )];
        assert_eq!(
            SourceReadiness::for_peer(&p, SourceMode::Auto, &custody),
            SourceReadiness::NeedsConsent
        );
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
            SourceReadiness::for_peer(&host, SourceMode::Auto, &custody)
                .wire_source(SourceMode::Auto),
            Some("auto")
        );

        custody.finish_lockdown(String::new());
        let locked = SourceReadiness::for_peer(&host, SourceMode::Auto, &custody);
        assert_eq!(locked, SourceReadiness::Locked);
        assert_eq!(locked.wire_source(SourceMode::Auto), None);
    }

    #[test]
    fn unattended_leases_slide_90d_personal_30d_org() {
        let day = SECONDS_PER_DAY;
        let mut personal = DeviceGrant::unattended("p256:ab", LeaseScope::Personal, NOW);
        assert_eq!(personal.lease_expires_at_unix_s, Some(NOW + 90 * day));
        assert_eq!(personal.status.label(), "Unattended 90d sliding");
        personal.renew(NOW + 10 * day);
        assert_eq!(personal.lease_expires_at_unix_s, Some(NOW + 100 * day));

        let org = DeviceGrant::unattended("p256:cd", LeaseScope::Org, NOW);
        assert_eq!(org.lease_expires_at_unix_s, Some(NOW + 30 * day));
        assert_eq!(org.status.label(), "Unattended 30d sliding");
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
        assert!(summary.contains("Closed 2 session(s)"), "{summary}");
        assert!(
            summary.contains("revoked 3 unattended lease(s)"),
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
            "nope".to_owned(),
            "sw://pair?host=01HOST&code=ABCD2345&exp=1&fp=deadbeef".to_owned(),
            "sw://pair?daemon=dmn_01HOST".to_owned(),
            "sw://pair?daemon=dmn_01HOST&token=t&tls_pin=xyz".to_owned(),
        ] {
            custody.pairing.uri_input = TextEdit::new(bad.clone());
            assert!(!custody.verify_pairing_input(), "accepted {bad}");
            assert!(custody.pairing.error.is_some());
            assert!(custody.pairing.verified.is_none());
        }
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
}

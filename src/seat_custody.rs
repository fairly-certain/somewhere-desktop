//! Zero-trust seat custody state for the Devices pane (ADR-006):
//! - Source Mode selector (`Auto (Unattended)`, `Physical Display`, `Virtual Display`)
//! - Per-source readiness badges (`Ready`, `Display Asleep → Auto Virtual`, `Needs Consent`, `Locked`)
//! - Per-device grant status (`Unattended 90d/30d sliding`, `View Only`, `Interactive`)
//! - `sw://pair?...` pairing URI redemption and SSH pairing command
//! - Emergency Seat Lockdown (`POST /v1/devices/seat/lockdown`)
//!
//! Pure state: no I/O. Callers pass `now_unix_s` (UI handlers read it once via [`now_unix_s`]).

use std::collections::BTreeMap;

use rune::TextEdit;

use crate::plugged_in::FederatedDevicePeer;

/// `swd` endpoint that tears down every seat and revokes every unattended lease in `< 1 s`.
pub(crate) const LOCKDOWN_ENDPOINT: &str = "/v1/devices/seat/lockdown";
/// Live lockdown summary while the pinned client can only close sessions, not revoke leases.
pub(crate) const LOCKDOWN_PARTIAL_SUMMARY: &str = "Closed every seat and screen session on this host. Lease revocation needs a Somewhere daemon that serves POST /v1/devices/seat/lockdown.";
/// Live pairing redemption message while the daemon has no pairing endpoint.
pub(crate) const PAIR_REDEEM_UNSUPPORTED: &str = "link verified, but this Somewhere daemon cannot redeem pairing links yet; update swd and try again";
/// Sliding unattended lease window for personal hosts.
pub(crate) const PERSONAL_LEASE_DAYS: u64 = 90;
/// Sliding unattended lease window for organisation hosts.
pub(crate) const ORG_LEASE_DAYS: u64 = 30;
const SECONDS_PER_DAY: u64 = 86_400;
/// Pairing codes are single-use and live at most 10 minutes.
pub(crate) const PAIR_CODE_MAX_TTL_S: u64 = 600;

/// Wall-clock seconds for pairing expiry and lease display (UI handlers only).
#[expect(
    clippy::disallowed_methods,
    reason = "debt(time): display-side pairing expiry and lease countdown in the desktop UI"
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
    /// Physical display when awake, virtual display when asleep or headless. No host clicks.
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
}

/// Readiness of a peer's screen source for the selected [`SourceMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceReadiness {
    Ready,
    DisplayAsleepAutoVirtual,
    NeedsConsent,
    Locked,
}

impl SourceReadiness {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::DisplayAsleepAutoVirtual => "Display Asleep → Auto Virtual",
            Self::NeedsConsent => "Needs Consent",
            Self::Locked => "Locked",
        }
    }

    /// Derive readiness from the peer row, the selected mode and the custody state.
    #[must_use]
    pub(crate) fn for_peer(
        peer: &FederatedDevicePeer,
        mode: SourceMode,
        custody: &SeatCustodyState,
    ) -> Self {
        if custody.lockdown.locked
            || custody
                .grant_for(&peer.daemon)
                .is_some_and(|g| g.status == GrantStatus::Revoked)
        {
            return Self::Locked;
        }
        if peer.readiness == "needs_consent" || !peer.supports_screen_source() {
            return Self::NeedsConsent;
        }
        if peer.draining && mode == SourceMode::Auto {
            return Self::DisplayAsleepAutoVirtual;
        }
        Self::Ready
    }

    /// Wire `source_mode` for `POST /v1/devices/screen/start`, or `None` when locked.
    #[must_use]
    pub(crate) const fn wire_source(self, mode: SourceMode) -> Option<&'static str> {
        match (self, mode) {
            (Self::Locked, _) => None,
            (_, SourceMode::VirtualDisplay) | (Self::DisplayAsleepAutoVirtual, _) => {
                Some("virtual")
            }
            _ => Some("display"),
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
}

/// Per-device grant held by this controller.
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

/// One grant: a `p256:<sha256(SPKI)>` controller bound to a host device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceGrant {
    pub(crate) controller_id: String,
    pub(crate) status: GrantStatus,
    pub(crate) lease_expires_at_unix_s: Option<u64>,
}

impl DeviceGrant {
    #[must_use]
    pub(crate) fn unattended(controller_id: &str, scope: LeaseScope, now_unix_s: u64) -> Self {
        let mut g = Self {
            controller_id: controller_id.to_owned(),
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
}

/// Parsed `sw://pair?host=<device_id>&code=<base32>&exp=<unix_s>&fp=<sha256-prefix>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairUri {
    pub(crate) host: String,
    pub(crate) code: String,
    pub(crate) exp_unix_s: u64,
    pub(crate) fingerprint: String,
}

impl PairUri {
    /// Parse and validate a pairing URI against `now_unix_s`.
    pub(crate) fn parse(raw: &str, now_unix_s: u64) -> Result<Self, String> {
        let query = raw
            .trim()
            .strip_prefix("sw://pair?")
            .ok_or_else(|| "Pairing link must start with sw://pair?".to_owned())?;
        let mut fields: BTreeMap<&str, &str> = BTreeMap::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| format!("Malformed pairing field {pair:?}"))?;
            if fields.insert(k, v).is_some() {
                return Err(format!("Duplicate pairing field {k:?}"));
            }
        }
        let field = |k: &str| {
            fields
                .get(k)
                .copied()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("Pairing link is missing {k}"))
        };
        let host = field("host")?;
        if !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("Pairing host must be a device id".into());
        }
        let code = field("code")?;
        if code.len() < 8
            || !code
                .chars()
                .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
        {
            return Err("Pairing code must be at least 8 base32 characters".into());
        }
        let exp_unix_s: u64 = field("exp")?
            .parse()
            .map_err(|_| "Pairing expiry must be a unix timestamp".to_owned())?;
        if exp_unix_s <= now_unix_s {
            return Err("Pairing link has expired; ask the host for a new one".into());
        }
        if exp_unix_s > now_unix_s.saturating_add(PAIR_CODE_MAX_TTL_S) {
            return Err("Pairing link expiry is too far in the future (max 10 minutes)".into());
        }
        let fingerprint = field("fp")?;
        if fingerprint.len() < 8 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("Pairing fingerprint must be at least 8 hex characters".into());
        }
        Ok(Self {
            host: host.to_owned(),
            code: code.to_owned(),
            exp_unix_s,
            fingerprint: fingerprint.to_ascii_lowercase(),
        })
    }

    /// Canonical link text (used to round-trip parsing in tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn to_uri(&self) -> String {
        format!(
            "sw://pair?host={}&code={}&exp={}&fp={}",
            self.host, self.code, self.exp_unix_s, self.fingerprint
        )
    }
}

/// SSH pairing command that mints a `sw://pair?...` link on `host` over an authenticated channel.
#[must_use]
pub(crate) fn ssh_pair_command(host: &str) -> String {
    format!("sw devices pair --ssh {host}")
}

/// Pairing modal (redeem a link or copy the SSH command).
#[derive(Debug, Clone, Default)]
pub(crate) struct PairingModal {
    pub(crate) open: bool,
    pub(crate) uri_input: TextEdit,
    pub(crate) ssh_host: Option<String>,
    pub(crate) verified: Option<PairUri>,
    pub(crate) error: Option<String>,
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
    pub(crate) grants: BTreeMap<String, DeviceGrant>,
    pub(crate) pairing: PairingModal,
    pub(crate) lockdown: LockdownState,
}

impl SeatCustodyState {
    #[must_use]
    pub(crate) fn grant_for(&self, daemon: &str) -> Option<&DeviceGrant> {
        self.grants.get(daemon)
    }

    /// Validate the pasted pairing link and keep it for redemption.
    pub(crate) fn verify_pairing_input(&mut self, now_unix_s: u64) -> bool {
        match PairUri::parse(&self.pairing.uri_input.text, now_unix_s) {
            Ok(uri) => {
                self.pairing.verified = Some(uri);
                self.pairing.error = None;
                true
            }
            Err(err) => {
                self.pairing.verified = None;
                self.pairing.error = Some(err);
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugged_in::PeerNetworkPath;
    use plugged_in_protocol::Edge;

    const NOW: u64 = 1_796_832_000;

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
        }
    }

    #[test]
    fn auto_mode_falls_back_to_virtual_when_display_asleep() {
        let custody = SeatCustodyState::default();
        assert_eq!(custody.source_mode, SourceMode::Auto);
        let asleep =
            SourceReadiness::for_peer(&peer("ready", true, true), SourceMode::Auto, &custody);
        assert_eq!(asleep, SourceReadiness::DisplayAsleepAutoVirtual);
        assert_eq!(asleep.wire_source(SourceMode::Auto), Some("virtual"));
        assert_eq!(asleep.label(), "Display Asleep → Auto Virtual");

        let awake =
            SourceReadiness::for_peer(&peer("ready", false, true), SourceMode::Auto, &custody);
        assert_eq!(awake, SourceReadiness::Ready);
        assert_eq!(awake.wire_source(SourceMode::Auto), Some("display"));
        assert_eq!(
            awake.wire_source(SourceMode::VirtualDisplay),
            Some("virtual")
        );
        assert_eq!(
            SourceReadiness::for_peer(
                &peer("ready", true, true),
                SourceMode::PhysicalDisplay,
                &custody
            ),
            SourceReadiness::Ready
        );
    }

    #[test]
    fn consent_and_lockdown_readiness() {
        let mut custody = SeatCustodyState::default();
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
        custody.finish_lockdown("closed 1".into());
        let locked =
            SourceReadiness::for_peer(&peer("ready", false, true), SourceMode::Auto, &custody);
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

        let mut view_only = DeviceGrant {
            controller_id: "p256:ef".into(),
            status: GrantStatus::ViewOnly,
            lease_expires_at_unix_s: None,
        };
        view_only.renew(NOW);
        assert_eq!(view_only.lease_expires_at_unix_s, None);
        assert_eq!(view_only.status.label(), "View Only");
    }

    #[test]
    fn lockdown_revokes_every_grant() {
        let mut custody = SeatCustodyState::default();
        custody.grants.insert(
            "a".into(),
            DeviceGrant::unattended("p256:a", LeaseScope::Personal, NOW),
        );
        custody.begin_lockdown();
        assert!(custody.lockdown.busy);
        custody.finish_lockdown("2 sessions closed".into());
        assert!(!custody.lockdown.busy);
        assert!(custody.lockdown.locked);
        assert!(
            custody
                .grants
                .values()
                .all(|g| g.status == GrantStatus::Revoked && g.lease_expires_at_unix_s.is_none())
        );
        assert_eq!(LOCKDOWN_ENDPOINT, "/v1/devices/seat/lockdown");
    }

    #[test]
    fn pair_uri_roundtrip_and_rejections() {
        let raw = format!(
            "sw://pair?host=01HOST&code=ABCD2345&exp={}&fp=DEADBEEF00",
            NOW + 300
        );
        let uri = PairUri::parse(&raw, NOW).expect("valid");
        assert_eq!(uri.host, "01HOST");
        assert_eq!(uri.fingerprint, "deadbeef00");
        assert_eq!(PairUri::parse(&uri.to_uri(), NOW), Ok(uri));

        let cases = [
            "https://pair?host=a&code=ABCD2345&exp=1&fp=deadbeef".to_owned(),
            format!(
                "sw://pair?host=01HOST&code=abc&exp={}&fp=deadbeef",
                NOW + 60
            ),
            format!(
                "sw://pair?host=01HOST&code=ABCD2345&exp={}&fp=deadbeef",
                NOW
            ),
            format!(
                "sw://pair?host=01HOST&code=ABCD2345&exp={}&fp=deadbeef",
                NOW + 3_600
            ),
            format!(
                "sw://pair?host=01HOST&code=ABCD2345&exp={}&fp=xyz",
                NOW + 60
            ),
            format!(
                "sw://pair?host=a/b&code=ABCD2345&exp={}&fp=deadbeef",
                NOW + 60
            ),
            format!(
                "sw://pair?host=a&host=b&code=ABCD2345&exp={}&fp=deadbeef",
                NOW + 60
            ),
            "sw://pair?host=01HOST&code=ABCD2345&fp=deadbeef".to_owned(),
        ];
        for case in cases {
            assert!(PairUri::parse(&case, NOW).is_err(), "accepted {case}");
        }
        assert_eq!(ssh_pair_command("maybe"), "sw devices pair --ssh maybe");
    }

    #[test]
    fn verify_pairing_input_sets_error_or_verified() {
        let mut custody = SeatCustodyState::default();
        custody.open_pairing(Some("maybe".into()));
        assert!(custody.pairing.open);
        custody.pairing.uri_input = TextEdit::new("nope");
        assert!(!custody.verify_pairing_input(NOW));
        assert!(custody.pairing.error.is_some());
        custody.pairing.uri_input = TextEdit::new(format!(
            "sw://pair?host=01HOST&code=ABCD2345&exp={}&fp=deadbeef",
            NOW + 60
        ));
        assert!(custody.verify_pairing_input(NOW));
        assert!(custody.pairing.verified.is_some());
        assert!(custody.pairing.error.is_none());
    }
}

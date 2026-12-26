//! Local desktop preferences (`desktop-prefs.json`).
//!
//! Stores purely client-side UX settings (appearance override and Desktop-only
//! auto-approval mode). Never touches daemon SQLite state or core policy rules.

use std::io::Write;
use std::path::Path;

use rune::ColorScheme;
use serde::{Deserialize, Serialize};

use crate::format::is_destructive_capability;
use crate::model::{DecisionItem, InteractionKindView};

/// Client-side desktop auto-approval level while Somewhere Desktop is open.
///
/// Core's full skip-permission mode is tracked separately; this setting only
/// lets the desktop client automatically answer daemon approval prompts.
/// MFA (`code_entry`) and unknown interaction kinds are NEVER auto-approved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AutoApproveMode {
    /// Always show approval prompts inline and wait for an explicit click.
    #[default]
    Off,
    /// Automatically approve policy/confirmation prompts for operations triggered from Somewhere Desktop.
    Triggered,
    /// Automatically approve non-destructive lifecycle, observe, VPN, and readiness prompts.
    Safe,
    /// Automatically approve all policy/confirmation prompts except MFA and unknown kinds.
    All,
}

impl AutoApproveMode {
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Triggered => 1,
            Self::Safe => 2,
            Self::All => 3,
        }
    }

    #[must_use]
    pub(crate) const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Triggered,
            2 => Self::Safe,
            3 => Self::All,
            _ => Self::Off,
        }
    }

    #[must_use]
    pub(crate) const fn badge_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Triggered => "My actions",
            Self::Safe => "Safe",
            Self::All => "All non-MFA",
        }
    }

    #[must_use]
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Off => "Every daemon approval prompt waits for your explicit confirmation.",
            Self::Triggered => {
                "Auto-accepts policy and confirmation prompts for operations you trigger directly from Somewhere Desktop (including child steps). External agent/CLI prompts and 2FA codes still ask."
            }
            Self::Safe => {
                "Applies to future prompts only: auto-approves non-destructive actions (machine lifecycle, VPN profile connect/disconnect, Split-DNS reconcile, port forward, readiness). Existing queued prompts, deletions, reverts, and MFA still ask."
            }
            Self::All => {
                "Applies to future prompts only: auto-approves all policy and confirmation prompts (including deletions and reverts) while Desktop is open. Existing queued prompts and one-shot MFA codes still require manual action."
            }
        }
    }

    /// Returns the JSON reply arguments when this mode permits auto-answering `item`.
    #[must_use]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn auto_answer_json(self, item: &DecisionItem) -> Option<String> {
        self.auto_answer_json_for(item, false, false)
    }

    /// Returns the JSON reply arguments when this mode permits auto-answering `item`.
    ///
    /// Guarantees:
    /// - `CodeEntry` (MFA) is NEVER auto-approved.
    /// - `Unknown`, `Browser`, and `OsPrompt` interactions are NEVER auto-approved.
    /// - `Off` never auto-approves.
    /// - `Triggered` auto-approves only operations submitted by Somewhere Desktop (`triggered_by_desktop == true`).
    /// - `Safe` refuses destructive capabilities (`*.delete.*`, `*.revert.*`, `*.revoke.*`).
    #[must_use]
    pub(crate) fn auto_answer_json_for(
        self,
        item: &DecisionItem,
        triggered_by_desktop: bool,
        save_always: bool,
    ) -> Option<String> {
        if self == Self::Off || item.action == crate::network_setup::ENROLL {
            return None;
        }
        if let Some(inter) = &item.interaction {
            match inter.kind {
                InteractionKindView::Confirm => {}
                InteractionKindView::CodeEntry
                | InteractionKindView::Browser
                | InteractionKindView::OsPrompt
                | InteractionKindView::Unknown(_) => return None,
            }
        }
        match self {
            Self::Off => return None,
            Self::Triggered if !triggered_by_desktop => return None,
            Self::Safe if !is_safe_auto_approve_action(&item.action) => return None,
            Self::Triggered | Self::Safe | Self::All => {}
        }
        if let Some(inter) = &item.interaction
            && inter.kind == InteractionKindView::Confirm
        {
            return Some(serde_json::json!({ "confirmed": true }).to_string());
        }
        if save_always && item.replies.iter().any(|r| r == "always") {
            return Some(serde_json::json!({ "reply": "always" }).to_string());
        }
        if item.replies.iter().any(|r| r == "once") {
            return Some(serde_json::json!({ "reply": "once" }).to_string());
        }
        None
    }
}

#[must_use]
fn is_safe_auto_approve_action(action: &str) -> bool {
    if is_destructive_capability(action) {
        return false;
    }
    matches!(
        action,
        sw_names::MACHINE_START_V1
            | sw_names::MACHINE_STOP_V1
            | sw_names::MACHINE_REFRESH_V1
            | sw_names::MACHINE_PROVISION_V1
            | sw_names::MACHINE_CHECKPOINT_V1
            | sw_names::MACHINE_FORWARD_V1
            | sw_names::MACHINE_PROXY_STATUS_V1
            | sw_names::MACHINE_URL_V1
            | sw_names::INGRESS_OBSERVE_V1
            | sw_names::INGRESS_PERSONAS_OBSERVE_V1
            | sw_names::INGRESS_PIN_V1
            | sw_names::INGRESS_UNPIN_V1
            | sw_names::INGRESS_PERSONA_SET_V1
            | sw_names::INGRESS_PERSONA_CLEAR_V1
            | sw_names::INVENTORY_OBSERVE_V1
            | sw_names::VPN_PROFILES_OBSERVE_V1
            | sw_names::VPN_PROFILES_DISCOVER_V1
            | sw_names::VPN_PROFILE_UPSERT_V1
            | sw_names::VPN_PROFILE_CONNECT_V1
            | sw_names::VPN_PROFILE_DISCONNECT_V1
            | sw_names::VPN_PROFILE_SWITCH_DEFAULT_V1
            | sw_names::VPN_PACKS_OBSERVE_V1
            | sw_names::VPN_GATEWAY_RECONCILE_V1
            | crate::vpn_gateway_setup::CAP_VPN_GATEWAY_VERIFY
            | sw_names::READINESS_CHECK_DAEMON_V1
            | sw_names::READINESS_CHECK_MACHINE_V1
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavedAppearance {
    #[default]
    System,
    Light,
    Dark,
}

impl From<ColorScheme> for SavedAppearance {
    fn from(value: ColorScheme) -> Self {
        match value {
            ColorScheme::Light => Self::Light,
            ColorScheme::Dark => Self::Dark,
            ColorScheme::System => Self::System,
        }
    }
}

impl From<SavedAppearance> for ColorScheme {
    fn from(value: SavedAppearance) -> Self {
        match value {
            SavedAppearance::Light => Self::Light,
            SavedAppearance::Dark => Self::Dark,
            SavedAppearance::System => Self::System,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct DesktopPrefsFile {
    #[serde(default)]
    appearance: SavedAppearance,
    #[serde(default)]
    auto_approve: AutoApproveMode,
    #[serde(default)]
    auto_approve_save_always: bool,
    #[serde(default)]
    dismissed_network_accounts: std::collections::BTreeSet<String>,
}

/// Persisted client-only preferences loaded on startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesktopPrefs {
    pub(crate) appearance: ColorScheme,
    pub(crate) auto_approve: AutoApproveMode,
    pub(crate) auto_approve_save_always: bool,
    pub(crate) dismissed_network_accounts: std::collections::BTreeSet<String>,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            appearance: ColorScheme::System,
            auto_approve: AutoApproveMode::Off,
            auto_approve_save_always: false,
            dismissed_network_accounts: Default::default(),
        }
    }
}

/// Loads local desktop preferences, returning defaults if missing or invalid.
#[must_use]
pub(crate) fn load_prefs(path: &Path) -> DesktopPrefs {
    let Ok(bytes) = std::fs::read(path) else {
        return DesktopPrefs::default();
    };
    let Ok(parsed) = serde_json::from_slice::<DesktopPrefsFile>(&bytes) else {
        return DesktopPrefs::default();
    };
    DesktopPrefs {
        appearance: parsed.appearance.into(),
        auto_approve: parsed.auto_approve,
        auto_approve_save_always: parsed.auto_approve_save_always,
        dismissed_network_accounts: parsed.dismissed_network_accounts,
    }
}

/// Persists local desktop preferences atomically via temp file + rename.
#[expect(
    clippy::disallowed_methods,
    reason = "desktop client is outside daemon forge-store workspace; writes client-only prefs atomically via temp file + sync_all + rename"
)]
pub(crate) fn save_prefs(path: &Path, prefs: DesktopPrefs) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = DesktopPrefsFile {
        appearance: prefs.appearance.into(),
        auto_approve: prefs.auto_approve,
        auto_approve_save_always: prefs.auto_approve_save_always,
        dismissed_network_accounts: prefs.dismissed_network_accounts,
    };
    let json = serde_json::to_string_pretty(&file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    let write_res = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(json.as_bytes())?;
        f.sync_all()
    });
    if let Err(err) = write_res {
        drop(std::fs::remove_file(&tmp));
        return Err(err);
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DecisionInteraction;

    fn policy_decision(action: &str) -> DecisionItem {
        DecisionItem {
            operation: "op_test".into(),
            tree_root: "op_test".into(),
            action: action.into(),
            subject: "apple/int-9313".into(),
            summary: "Approve action?".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-11-27T15:30:00Z".into(),
            deadline: "2026-11-27T15:35:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "always".into(), "reject".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        }
    }

    #[test]
    fn network_setup_never_auto_approves_a_new_peer() {
        let ask = policy_decision(crate::network_setup::ENROLL);
        for mode in [
            AutoApproveMode::Triggered,
            AutoApproveMode::Safe,
            AutoApproveMode::All,
        ] {
            assert_eq!(mode.auto_answer_json_for(&ask, true, true), None);
        }
    }

    #[test]
    fn auto_approve_never_approves_mfa_or_unknown_interactions() {
        let mut mfa = policy_decision(sw_names::VPN_PROFILE_CONNECT_V1);
        mfa.interaction = Some(DecisionInteraction {
            kind: InteractionKindView::CodeEntry,
            place: "app".into(),
            account: "vpn".into(),
            purpose: "Enter code".into(),
            attempt: "attempt-1".into(),
            secret_path: Some("stdin_once".into()),
        });
        assert_eq!(AutoApproveMode::All.auto_answer_json(&mfa), None);
        assert_eq!(AutoApproveMode::Safe.auto_answer_json(&mfa), None);
        assert_eq!(
            AutoApproveMode::Triggered.auto_answer_json_for(&mfa, true, true),
            None
        );

        let mut unknown = policy_decision(sw_names::MACHINE_START_V1);
        unknown.interaction = Some(DecisionInteraction {
            kind: InteractionKindView::Unknown("hardware_key".into()),
            place: "device".into(),
            account: String::new(),
            purpose: "Touch key".into(),
            attempt: "attempt-1".into(),
            secret_path: None,
        });
        assert_eq!(AutoApproveMode::All.auto_answer_json(&unknown), None);
        assert_eq!(
            AutoApproveMode::Triggered.auto_answer_json_for(&unknown, true, true),
            None
        );
    }

    #[test]
    fn safe_mode_allows_start_but_blocks_delete_while_all_mode_allows_both() {
        let start = policy_decision(sw_names::MACHINE_START_V1);
        let vpn_connect = policy_decision(sw_names::VPN_PROFILE_CONNECT_V1);
        let gw_reconcile = policy_decision(sw_names::VPN_GATEWAY_RECONCILE_V1);
        let delete = policy_decision(sw_names::MACHINE_DELETE_V1);

        assert_eq!(AutoApproveMode::Off.auto_answer_json(&start), None);
        assert!(AutoApproveMode::Safe.auto_answer_json(&start).is_some());
        assert!(
            AutoApproveMode::Safe
                .auto_answer_json(&vpn_connect)
                .is_some()
        );
        assert!(
            AutoApproveMode::Safe
                .auto_answer_json(&gw_reconcile)
                .is_some()
        );
        assert_eq!(AutoApproveMode::Safe.auto_answer_json(&delete), None);
        assert!(AutoApproveMode::All.auto_answer_json(&delete).is_some());
    }

    #[test]
    fn triggered_mode_only_approves_desktop_triggered_operations_and_respects_save_always() {
        let vpn_disconnect = policy_decision(sw_names::VPN_PROFILE_DISCONNECT_V1);
        assert_eq!(
            AutoApproveMode::Triggered.auto_answer_json_for(&vpn_disconnect, false, false),
            None
        );
        assert_eq!(
            AutoApproveMode::Triggered
                .auto_answer_json_for(&vpn_disconnect, true, false)
                .as_deref(),
            Some(r#"{"reply":"once"}"#)
        );
        assert_eq!(
            AutoApproveMode::Triggered
                .auto_answer_json_for(&vpn_disconnect, true, true)
                .as_deref(),
            Some(r#"{"reply":"always"}"#)
        );
    }

    #[test]
    fn prefs_round_trip_on_disk() {
        let dir = tempfile::Builder::new()
            .prefix("sw-prefs-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let path = dir.path().join("desktop-prefs.json");
        let saved = DesktopPrefs {
            appearance: ColorScheme::Dark,
            auto_approve: AutoApproveMode::Triggered,
            auto_approve_save_always: true,
            dismissed_network_accounts: ["hash".to_string()].into(),
        };
        save_prefs(&path, saved.clone()).expect("save prefs");
        assert_eq!(load_prefs(&path), saved);
    }
}

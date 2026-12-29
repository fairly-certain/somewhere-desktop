//! Top-level navigation sections, Settings sub-panes, Machine detail tabs, and confirmation actions.

/// Top-level navigation sections in the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Section {
    Overview,
    Machines,
    Sharing,
    Vpn,
    Routing,
    Operations,
    Secrets,
    Devices,
    Updates,
    Settings,
}

impl Section {
    /// Visual order is independent of the existing keyboard shortcuts.
    pub(crate) const PRIMARY: [Self; 9] = [
        Self::Overview,
        Self::Machines,
        Self::Devices,
        Self::Vpn,
        Self::Routing,
        Self::Sharing,
        Self::Secrets,
        Self::Operations,
        Self::Updates,
    ];

    #[cfg(test)]
    pub(crate) const ALL: &[Self] = &[
        Self::Overview,
        Self::Machines,
        Self::Devices,
        Self::Vpn,
        Self::Routing,
        Self::Sharing,
        Self::Secrets,
        Self::Operations,
        Self::Updates,
        Self::Settings,
    ];

    #[must_use]
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Overview => "nav-overview",
            Self::Machines => "nav-machines",
            Self::Sharing => "nav-sharing",
            Self::Vpn => "nav-vpn",
            Self::Routing => "nav-routing",
            Self::Operations => "nav-operations",
            Self::Secrets => "nav-secrets",
            Self::Devices => "nav-devices",
            Self::Updates => "nav-updates",
            Self::Settings => "nav-settings",
        }
    }

    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Home",
            Self::Machines => "Machines",
            Self::Sharing => "Sharing",
            Self::Vpn => "VPN",
            Self::Routing => "Routing & DNS",
            Self::Operations => "Activity",
            Self::Secrets => "Secrets",
            Self::Devices => "Devices",
            Self::Updates => "Updates",
            Self::Settings => "Settings",
        }
    }

    #[must_use]
    pub(crate) const fn subtitle(self) -> &'static str {
        match self {
            Self::Overview => {
                "What needs your attention across machines, VPN, shared links and approvals"
            }
            Self::Machines => "Start and stop machines, open ports, read logs and check health",
            Self::Sharing => {
                "Links that open a machine's port, and short-lived browser access for agents"
            }
            Self::Vpn => "Connect VPNs, import configs and enter verification codes",
            Self::Routing => {
                "Send work domains through Tailscale, review managed domains and routes, and check DNS"
            }
            Self::Operations => {
                "Requests waiting for your approval, actions in progress and recent history"
            }
            Self::Secrets => {
                "Connect password managers and point to secrets. Somewhere never stores secret values."
            }
            Self::Devices => {
                "View another screen, share your mouse and keyboard, or manage access to this computer"
            }
            Self::Updates => {
                "Update this desktop and its host, and roll one release out across your machines"
            }
            Self::Settings => {
                "Appearance, approval rules, host setup, compute providers and diagnostics"
            }
        }
    }

    /// The sidebar group this section sits in; `None` for rows above every group heading
    /// (Home) or outside the grouped list (Settings, pinned to the footer).
    #[must_use]
    pub(crate) const fn group(self) -> Option<NavGroup> {
        match self {
            Self::Overview | Self::Settings => None,
            Self::Machines | Self::Devices => Some(NavGroup::Workspace),
            Self::Vpn | Self::Routing => Some(NavGroup::Network),
            Self::Sharing | Self::Secrets => Some(NavGroup::Access),
            Self::Operations | Self::Updates => Some(NavGroup::System),
        }
    }

    #[must_use]
    pub(crate) const fn shortcut_digit(self) -> char {
        match self {
            Self::Overview => '1',
            Self::Machines => '2',
            Self::Sharing => '3',
            Self::Vpn => '4',
            Self::Routing => '5',
            Self::Operations => '6',
            Self::Secrets => '7',
            Self::Devices => '8',
            Self::Updates => '9',
            Self::Settings => ',',
        }
    }
}

/// Contextual heading over a run of related sidebar rows.
///
/// Keep shortcut bindings stable when regrouping sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NavGroup {
    /// Machines and computers.
    Workspace,
    /// VPN connections, split routing and DNS.
    Network,
    /// Shared links and credentials.
    Access,
    /// Activity, approvals and updates.
    System,
}

impl NavGroup {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::Network => "Network",
            Self::Access => "Access",
            Self::System => "System",
        }
    }
}

/// Active category pane inside the two-column Settings view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsPane {
    General,
    Approvals,
    Host,
    Compute,
    Diagnostics,
}

impl SettingsPane {
    pub(crate) const ALL: &[Self] = &[
        Self::General,
        Self::Approvals,
        Self::Host,
        Self::Compute,
        Self::Diagnostics,
    ];

    #[must_use]
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::General => "settings-pane-general",
            Self::Approvals => "settings-pane-approvals",
            Self::Host => "settings-pane-host",
            Self::Compute => "settings-pane-compute",
            Self::Diagnostics => "settings-pane-diagnostics",
        }
    }

    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Approvals => "Approvals",
            Self::Host => "Host config",
            Self::Compute => "Compute",
            Self::Diagnostics => "Diagnostics",
        }
    }
}

/// Active sub-tab in the Machines detail panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MachineDetailTab {
    Controls,
    Access,
    Logs,
    Readiness,
}

impl MachineDetailTab {
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Controls => 0,
            Self::Access => 1,
            Self::Logs => 2,
            Self::Readiness => 3,
        }
    }

    #[must_use]
    pub(crate) const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Access,
            2 => Self::Logs,
            3 => Self::Readiness,
            _ => Self::Controls,
        }
    }
}

/// Two-step confirmation target for destructive or high-impact actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfirmAction {
    DeleteMachine(String),
    #[allow(dead_code, reason = "consumed by Wave 2B Machines UI")]
    RemoveFolder(String),
    DeleteVpnProfile(String),
    DeleteSecretProvider(String),
    UnbindSecret(String),
    EnableAllAutoApprove,
    /// `host.upgrade.v1` to `target`; `coupled` also stages and restarts the desktop.
    UpgradeHost {
        target: String,
        coupled: bool,
    },
    /// `fleet.converge.v1` with exactly this plan: the dialog previews it and confirming
    /// submits it unchanged.
    ConvergeFleet(Box<crate::fleet::FleetPlan>),
}

#[cfg(test)]
mod tests {
    use super::{NavGroup, Section};

    /// Each group is one unbroken run of rows, so a heading never repeats.
    #[test]
    fn nav_groups_are_contiguous_in_visual_order() {
        let mut seen: Vec<NavGroup> = Vec::new();
        let mut last = None;
        assert_eq!(Section::PRIMARY, &Section::ALL[..Section::ALL.len() - 1]);
        for section in Section::PRIMARY {
            let group = section.group();
            if group != last
                && let Some(g) = group
            {
                assert!(!seen.contains(&g), "{g:?} split by {section:?}");
                seen.push(g);
            }
            last = group;
        }
        assert_eq!(
            seen,
            [
                NavGroup::Workspace,
                NavGroup::Network,
                NavGroup::Access,
                NavGroup::System
            ]
        );
    }
}

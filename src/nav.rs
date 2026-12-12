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
    #[cfg(test)]
    pub(crate) const ALL: &[Self] = &[
        Self::Overview,
        Self::Machines,
        Self::Sharing,
        Self::Vpn,
        Self::Routing,
        Self::Operations,
        Self::Secrets,
        Self::Devices,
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
                "Your machines, VPN connections, active shares, and pending approvals"
            }
            Self::Machines => "Start, stop, open ports, stream logs, and check machine health",
            Self::Sharing => {
                "Active HTTPS shares and scoped agent browser grants across your fleet"
            }
            Self::Vpn => "Manage VPN connections, import configs, and enter verification codes",
            Self::Routing => {
                "Share work domains over Tailscale, inspect managed domains & routes, and check DNS health"
            }
            Self::Operations => "Pending approvals, running actions, and recent daemon activity",
            Self::Secrets => {
                "Connect password managers and manage secret pointers — Somewhere never stores secret values"
            }
            Self::Devices => {
                "Embedded Plugged-In KVM peer link, focus routing, and sub-millisecond input telemetry"
            }
            Self::Updates => {
                "Desktop and host releases, and rolling one release out across your fleet"
            }
            Self::Settings => {
                "Appearance, approval rules, host configuration, compute providers, and diagnostics"
            }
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

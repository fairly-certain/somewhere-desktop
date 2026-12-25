//! Thin wrapper state for the shared `io-fabric` peripheral routing panel in the Devices section.

pub(crate) use plugged_in_desktop_io_fabric::{
    IoFabricAction, IoFabricPanelState, default_socket_path,
};

/// Embedded `io-fabric` routing panel state owned by [`crate::plugged_in::DevicesState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IoRoutingState {
    pub(crate) panel: IoFabricPanelState,
}

impl Default for IoRoutingState {
    fn default() -> Self {
        let socket_label = default_socket_path()
            .map_or_else(|| "io-fabric.sock".to_owned(), |p| p.display().to_string());
        Self {
            panel: IoFabricPanelState {
                socket_label,
                ..IoFabricPanelState::default()
            },
        }
    }
}

impl IoRoutingState {
    /// Deterministic multi-device desk fixture for headless `--snap` scenes and UI tests.
    #[must_use]
    pub(crate) fn sample_desk() -> Self {
        Self {
            panel: IoFabricPanelState::sample_desk(),
        }
    }
}

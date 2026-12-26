//! Thin wrapper state for the shared `io-fabric` peripheral routing panel in the Devices section.

pub(crate) use plugged_in_desktop_io_fabric::{
    IoFabricAction, IoFabricPanelState, PeerId, default_socket_path, resolve_focus_peer_id,
};

/// Embedded `io-fabric` routing panel state owned by [`crate::plugged_in::DevicesState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IoRoutingState {
    pub(crate) panel: IoFabricPanelState,
    pub(crate) last_kvm_focus: Option<(bool, String)>,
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
            last_kvm_focus: None,
        }
    }
}

impl IoRoutingState {
    /// Deterministic multi-device desk fixture for headless `--snap` scenes and UI tests.
    #[must_use]
    pub(crate) fn sample_desk() -> Self {
        Self {
            panel: IoFabricPanelState::sample_desk(),
            last_kvm_focus: None,
        }
    }

    pub(crate) fn clear_kvm_focus(&mut self) {
        self.last_kvm_focus = None;
    }

    pub(crate) fn sync_kvm_focus_target(
        &mut self,
        focus_remote: bool,
        peer_label: Option<&str>,
        peer_daemon_id: Option<&str>,
    ) -> Option<PeerId> {
        if !self.panel.follow_mouse_focus {
            self.last_kvm_focus = None;
            return None;
        }
        let peer_key = peer_daemon_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| peer_label.map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or("")
            .to_owned();
        let transition = (focus_remote, peer_key);
        if self.last_kvm_focus.as_ref() == Some(&transition) {
            return None;
        }
        let status = self.panel.status.as_ref()?;
        let peer_id = resolve_focus_peer_id(status, focus_remote, peer_label, peer_daemon_id)?;
        let was_unsynced = self.last_kvm_focus.is_none();
        self.last_kvm_focus = Some(transition);
        // Only suppress a redundant RPC on initial sync when no prior FocusPeer could be in flight.
        if was_unsynced && status.focused_peer == peer_id {
            return None;
        }
        Some(peer_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_kvm_focus_target_respects_toggle_and_deduplicates_transitions() {
        let mut routing = IoRoutingState::sample_desk();

        // Disabled -> None and leaves last_kvm_focus empty.
        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("mac"), Some("dmn_mac")),
            None
        );
        assert_eq!(routing.last_kvm_focus, None);

        // Enable follow_mouse_focus -> resolves remote peer and deduplicates identical call.
        routing.panel.follow_mouse_focus = true;
        let mac = PeerId::new("mac").expect("valid peer id");
        let local = PeerId::new("actuallymaybe-linux").expect("valid peer id");

        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("mac"), Some("  dmn_mac  ")),
            Some(mac.clone())
        );
        assert_eq!(routing.last_kvm_focus, Some((true, "dmn_mac".to_owned())));
        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("mac"), Some("dmn_mac")),
            None
        );

        // Transition back to local after remote focus fires once even before `status` refreshes
        // (avoiding stranding focus on remote when returning while an earlier FocusPeer is in flight).
        assert_eq!(
            routing.sync_kvm_focus_target(false, Some("mac"), Some("dmn_mac")),
            Some(local.clone())
        );
        assert_eq!(
            routing.sync_kvm_focus_target(false, Some("mac"), Some("dmn_mac")),
            None
        );

        // Clearing cached focus while daemon is already on `local` suppresses redundant initial RPC,
        // and fires once if daemon focus differs.
        routing.clear_kvm_focus();
        assert_eq!(
            routing.sync_kvm_focus_target(false, Some("mac"), Some("dmn_mac")),
            None
        );
        if let Some(st) = routing.panel.status.as_mut() {
            st.focused_peer = mac;
        }
        routing.clear_kvm_focus();
        assert_eq!(
            routing.sync_kvm_focus_target(false, Some("mac"), Some("dmn_mac")),
            Some(local)
        );

        // Disabling clears cached focus and suppresses output.
        routing.panel.follow_mouse_focus = false;
        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("mac"), Some("dmn_mac")),
            None
        );
        assert_eq!(routing.last_kvm_focus, None);
    }

    #[test]
    fn sync_kvm_focus_target_waits_for_status_and_uses_label_fallback() {
        let mut routing = IoRoutingState::default();
        routing.panel.follow_mouse_focus = true;

        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("  mac  "), Some("   ")),
            None
        );
        assert_eq!(routing.last_kvm_focus, None);

        routing.panel.status = IoRoutingState::sample_desk().panel.status;
        assert_eq!(
            routing.sync_kvm_focus_target(true, Some("  mac  "), Some("   ")),
            Some(PeerId::new("mac").expect("valid peer id"))
        );
        assert_eq!(routing.last_kvm_focus, Some((true, "mac".to_owned())));
    }
}

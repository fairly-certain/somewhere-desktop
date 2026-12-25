//! Mount wrapper for the shared `plugged-in-desktop-io-fabric` Rune I/O Routing card inside
//! Somewhere Desktop's **Devices** section.

use plugged_in_desktop_io_fabric::{IoFabricAction, io_routing_panel};
use rune::El;

use crate::backend::BackendCommand;
use crate::state::AppState;
use crate::theme::Paint;

fn dispatch_action(state: &mut AppState, action: IoFabricAction) {
    if state
        .devices
        .io_routing
        .panel
        .apply_local_ui_action(&action)
    {
        if matches!(action, IoFabricAction::ToggleFollowMouseFocus) {
            state.devices.io_routing.clear_kvm_focus();
            if state.devices.io_routing.panel.follow_mouse_focus {
                let active_target = state.devices.active_session.as_ref().map(|active| {
                    (
                        active.focus_remote,
                        active.peer_label.clone(),
                        active.peer_daemon_id.clone(),
                    )
                });
                if let Some((focus_remote, peer_label, peer_daemon_id)) = active_target
                    && let Some(peer_id) = state.devices.io_routing.sync_kvm_focus_target(
                        focus_remote,
                        Some(peer_label.as_str()),
                        peer_daemon_id.as_deref(),
                    )
                {
                    let focus_action = IoFabricAction::FocusPeer(peer_id);
                    if state.devices.scene_preview {
                        state
                            .devices
                            .io_routing
                            .panel
                            .apply_preview_action(&focus_action);
                    } else if let Some(backend) = &state.backend {
                        let _sent = backend.send(BackendCommand::IoRouting(focus_action));
                    }
                }
            }
        }
        return;
    }
    if state.devices.scene_preview {
        state.devices.io_routing.panel.apply_preview_action(&action);
        return;
    }
    if let Some(backend) = &state.backend {
        state.devices.io_routing.panel.busy = true;
        let _sent = backend.send(BackendCommand::IoRouting(action));
    }
}

/// Renders the shared **I/O Routing** card bound to `state.devices.io_routing`.
pub(crate) fn view(state: &AppState, p: Paint) -> El {
    io_routing_panel(&state.devices.io_routing.panel, p.dark, dispatch_action)
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::dispatch_action;
    use crate::io_routing::IoFabricAction;
    use crate::state::AppState;
    use crate::theme::METRICS;

    #[test]
    fn devices_scene_renders_io_routing_card() {
        let state = AppState::scene_devices();
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, 900.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(
            rt.presented("io-fabric-routing-card").is_some(),
            "Devices section should render the shared io-fabric routing card"
        );
    }

    #[test]
    fn local_toggles_apply_synchronously_and_follow_focus_syncs_preview() {
        let mut state = AppState::scene_devices();
        state.devices.scene_preview = false;
        assert!(!state.devices.io_routing.panel.bidirectional);
        assert!(state.devices.io_routing.panel.adaptive);
        assert!(!state.devices.io_routing.panel.fec);
        assert!(!state.devices.io_routing.panel.busy);

        dispatch_action(&mut state, IoFabricAction::ToggleBidirectional);
        dispatch_action(&mut state, IoFabricAction::ToggleAdaptive);
        dispatch_action(&mut state, IoFabricAction::ToggleFec);

        assert!(state.devices.io_routing.panel.bidirectional);
        assert!(!state.devices.io_routing.panel.adaptive);
        assert!(state.devices.io_routing.panel.fec);
        assert!(!state.devices.io_routing.panel.busy);

        state.devices.scene_preview = true;
        if let Some(active) = state.devices.active_session.as_mut() {
            active.focus_remote = true;
        }
        assert_eq!(
            state
                .devices
                .io_routing
                .panel
                .status
                .as_ref()
                .map(|s| s.focused_peer.as_str()),
            Some("actuallymaybe-linux")
        );

        dispatch_action(&mut state, IoFabricAction::ToggleFollowMouseFocus);
        assert!(state.devices.io_routing.panel.follow_mouse_focus);
        assert!(!state.devices.io_routing.panel.busy);
        assert_eq!(
            state
                .devices
                .io_routing
                .panel
                .status
                .as_ref()
                .map(|s| s.focused_peer.as_str()),
            Some("mac")
        );
    }
}

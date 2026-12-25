//! Mount wrapper for the shared `plugged-in-desktop-io-fabric` Rune I/O Routing card inside
//! Somewhere Desktop's **Devices** section.

use plugged_in_desktop_io_fabric::{IoFabricAction, io_routing_panel};
use rune::El;

use crate::backend::BackendCommand;
use crate::state::AppState;
use crate::theme::Paint;

fn dispatch_action(state: &mut AppState, action: IoFabricAction) {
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
}

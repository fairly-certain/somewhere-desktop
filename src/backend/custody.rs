//! Worker-side handlers for zero-trust seat custody commands (ADR-006).

use std::sync::Arc;

use rune::AppHandle;
use sw_client_core::Core;

use crate::backend::devices::DeviceWorker;
use crate::seat_custody::{LOCKDOWN_PARTIAL_SUMMARY, PAIR_REDEEM_UNSUPPORTED, PairUri};
use crate::state::AppState;

/// Emergency Seat Lockdown. The pinned `sw-client-core` has no lockdown call yet, so this
/// closes every local seat and screen session through the existing stop calls and says
/// what is still missing (lease revocation on the host).
pub(super) fn lockdown(
    device_worker: &DeviceWorker,
    core: Option<Arc<Core>>,
    app: &AppHandle<AppState>,
) {
    device_worker.enqueue_screen_stop(core.clone(), None, None);
    if let Some(core) = core {
        device_worker.enqueue_stop(core, None, None);
    }
    app.update(|s, _tx| {
        s.devices
            .custody
            .finish_lockdown(LOCKDOWN_PARTIAL_SUMMARY.into());
        s.set_toast("Emergency lockdown: all seat and screen sessions closed");
    });
}

/// Pairing redemption. The daemon has no pairing endpoint at the pinned revision.
pub(super) fn pair_redeem(app: &AppHandle<AppState>, uri: PairUri) {
    app.update(move |s, _tx| {
        s.devices.custody.pairing.error = Some(format!("{} ({PAIR_REDEEM_UNSUPPORTED})", uri.host));
    });
}

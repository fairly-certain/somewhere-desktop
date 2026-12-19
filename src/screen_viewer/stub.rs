//! Stub [`ActivePinnedViewer`] compiled when `plugged-in-live` is disabled.

use std::path::PathBuf;
use std::sync::Arc;

use plugged_in_protocol::StressDirective;
use rune::{AppHandle, NativeSurface};
use sw_client_core::Core;

use super::attempt::Attempt;
use crate::state::AppState;

#[derive(Debug)]
pub(crate) struct ActivePinnedViewer(std::convert::Infallible);

impl Drop for ActivePinnedViewer {
    fn drop(&mut self) {}
}

impl ActivePinnedViewer {
    #[expect(
        clippy::too_many_arguments,
        reason = "negotiation needs core, swd socket path, UI handles, peer info, attempt, and grant publisher"
    )]
    pub(crate) fn start(
        _c: &Core,
        _socket_path: &str,
        _a: &AppHandle<AppState>,
        _s: Option<NativeSurface>,
        _d: String,
        _l: String,
        _attempt: Arc<Attempt>,
        _publish: impl FnOnce(&str),
    ) -> Result<Self, String> {
        Err("Live QUIC screen viewing requires `--features plugged-in-live`.".into())
    }

    #[must_use]
    pub(crate) fn session_id(&self) -> &str {
        match self.0 {}
    }

    #[must_use]
    pub(crate) fn peer_daemon(&self) -> &str {
        match self.0 {}
    }

    pub(crate) fn force_keyframe(&self) {}

    #[allow(dead_code)]
    pub(crate) fn send_file_drop(
        &self,
        _attempt_id: u64,
        _paths: Vec<PathBuf>,
        _x_norm: u16,
        _y_norm: u16,
        _app: AppHandle<AppState>,
    ) {
        match self.0 {}
    }

    pub(crate) fn send_stress(&self, _directive: StressDirective) -> bool {
        match self.0 {}
    }

    #[must_use]
    pub(crate) fn export_flight_bundle_json(&self) -> String {
        match self.0 {}
    }

    pub(crate) fn shutdown(&self) {}

    pub(crate) fn handle_idle(&self) -> bool {
        match self.0 {}
    }
}

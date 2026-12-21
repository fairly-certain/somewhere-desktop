use std::sync::Arc;

use plugged_in_session::{PinnedViewerConfig, PinnedViewerHandle, spawn_pinned_viewer};

use crate::screen_viewer_host::SomewhereScreenHost;

pub(super) fn spawn(
    cfg: PinnedViewerConfig,
    host: Arc<SomewhereScreenHost>,
    source: &str,
) -> PinnedViewerHandle {
    if matches!(source, "virtual" | "synthetic") {
        spawn_pinned_viewer(cfg, host)
    } else {
        let track = plugged_in_session::audio::desktop_track(&cfg.session_binding_token);
        match plugged_in_session::audio::desktop_playback(track) {
            Ok(audio) => {
                plugged_in_session::spawn_pinned_viewer_with_audio(cfg, host, audio.wait_for_user())
            }
            Err(error) => {
                eprintln!("Screen audio playback unavailable: {error}");
                plugged_in_session::spawn_pinned_viewer_audio_unavailable(cfg, host)
            }
        }
    }
}

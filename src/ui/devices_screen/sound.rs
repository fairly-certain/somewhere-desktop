use super::{AppState, Button, ButtonVariant, El, Paint, text};

fn sound_handle(
    state: &AppState,
) -> Option<std::sync::Arc<plugged_in_session::PinnedViewerHandle>> {
    state.devices.screen_viewer.input_sink.sound_handle()
}

pub(super) fn sound_controls(state: &AppState, p: Paint) -> Option<(Option<El>, Option<El>)> {
    let handle = sound_handle(state)?;
    let sound = if !cfg!(feature = "screen-benchmark")
        && matches!(
            state.devices.screen_viewer.source_mode.as_str(),
            "virtual" | "synthetic"
        ) {
        plugged_in_session::audio::SoundState::Unavailable
    } else {
        handle.sound_state()?
    };
    let controls = sound.controls();
    let button = controls.action.map(|action| {
        // Old UI callbacks must neither retain a disconnected viewer nor target its replacement.
        let original = std::sync::Arc::downgrade(&handle);
        Button::new(action.label)
            .variant(ButtonVariant::Neutral)
            .on_press(move |state: &mut AppState| {
                if let Some(current) = sound_handle(state)
                    && original.ptr_eq(&std::sync::Arc::downgrade(&current))
                    && current
                        .sound_state()
                        .and_then(|s| s.controls().action)
                        .is_some_and(|now| now.muted == action.muted)
                {
                    if matches!(
                        sound,
                        plugged_in_session::audio::SoundState::Waiting
                            | plugged_in_session::audio::SoundState::AwaitingHost
                    ) {
                        current.cancel_sound_request();
                    } else {
                        current.set_audio_muted(action.muted);
                    }
                }
            })
            .build(p.k)
            .key("screen-computer-sound")
    });
    let hint = controls.hint.map(|line| {
        text(line)
            .key("screen-sound-status")
            .role("status")
            .live_region(rune::LiveRegion::Polite)
            .font(p.k.ty.small)
            .color(p.text())
            .wrap()
            .w_full()
    });
    Some((button, hint))
}

//! Fresh-host onboarding card for 1-click local compute runtime enablement (`SD-ONBOARD-01`).

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::platform::HostOs;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, neutral_badge};

/// Renders an OS-aware 1-click local runtime bootstrap card when connected to `swd` with zero providers.
#[must_use]
pub(crate) fn zero_provider_bootstrap_card(state: &AppState, key_prefix: &str, p: Paint) -> El {
    let live = state.is_live();
    let enabling = state.enabling_runtime.as_deref();
    let busy = enabling.is_some();

    let (headline, guidance) = match state.capabilities.os {
        HostOs::MacOs => (
            "Enable a local container runtime",
            "No compute providers are configured yet. Enable Apple's native container runtime or local Docker to start creating machines — Somewhere writes [[instances]] to config.toml and reloads swd automatically.",
        ),
        HostOs::Linux => (
            "Enable a local compute runtime",
            "No compute providers are configured yet. Enable local Docker in one click (writes [[instances]] to config.toml and reloads swd) or configure Firecracker / cloud providers in Host config.",
        ),
        HostOs::Windows => (
            "Enable a local Docker runtime",
            "No compute providers are configured yet. Enable local Docker or enroll a remote Tailnet peer in config.toml to start running machines.",
        ),
    };

    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm);

    if state.capabilities.os == HostOs::MacOs {
        let apple_label = if enabling == Some("apple") {
            "Enabling Apple runtime…"
        } else {
            "Enable Apple container runtime"
        };
        actions = actions.child(
            Button::new(apple_label)
                .variant(ButtonVariant::Contrast)
                .icon(&icons::PLAY)
                .disabled(!live || busy)
                .on_press(|s: &mut AppState| s.enable_local_runtime("apple"))
                .build(p.k)
                .key(format!("{key_prefix}-enable-apple")),
        );
    }

    let docker_label = if enabling == Some("docker") {
        "Enabling Docker runtime…"
    } else {
        "Enable local Docker runtime"
    };
    actions = actions.child(
        Button::new(docker_label)
            .variant(if state.capabilities.os == HostOs::MacOs {
                ButtonVariant::Outline
            } else {
                ButtonVariant::Contrast
            })
            .icon(&icons::PLAY)
            .disabled(!live || busy)
            .on_press(|s: &mut AppState| s.enable_local_runtime("docker"))
            .build(p.k)
            .key(format!("{key_prefix}-enable-docker")),
    );

    card(p)
        .key(format!("{key_prefix}-bootstrap-card"))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    // Level 3: both hosts (Overview's Machines card, the Machines pane) title
                    // their own area with a level-2 heading above this card.
                    text(headline)
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(neutral_badge("Fresh host", p)),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(METRICS.gap_sm)
                .child(
                    text(guidance)
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                )
                .child(actions),
        )
}

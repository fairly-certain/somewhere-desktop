//! Route diagnostics for the Devices pane, folded from `swd`'s read-only
//! `GET /v1/devices/status`: truthful six-state route badges, pre-sleep draining badges,
//! and expandable priority-ordered remediation hints for degraded (DERP / unavailable) peers.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::BackendCommand;
use crate::plugged_in::{FederatedDevicePeer, PeerNetworkPath};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{neutral_badge, status_pill};

/// Hint shown under expanded remediation steps, pointing at the full CLI diagnostics.
const CLI_POINTER: &str = "Run sw devices status -o json for full diagnostics";

/// Route badge for one of the six canonical `network_path` states. `Idle` is healthy and
/// stays neutral; only a DERP relay is a warning.
#[must_use]
pub(crate) fn route_badge(path: &PeerNetworkPath, p: Paint) -> El {
    let label = path.display_label();
    match path {
        PeerNetworkPath::DirectLan | PeerNetworkPath::TailscaleDirect => {
            status_pill(&label, p.success_colors(), p)
        }
        PeerNetworkPath::TailscalePeerRelay => status_pill(&label, p.info_colors(), p),
        PeerNetworkPath::TailscaleDerp { .. } => status_pill(&label, p.warning_colors(), p),
        PeerNetworkPath::Idle | PeerNetworkPath::Unavailable => neutral_badge(&label, p),
    }
}

/// Route badge for a peer row: an `Unavailable` route escalates to a warning when the peer
/// also reports an error.
#[must_use]
pub(crate) fn peer_route_badge(peer: &FederatedDevicePeer, p: Paint) -> El {
    let path = &peer.network_path;
    let badge = if *path == PeerNetworkPath::Unavailable && peer.error.is_some() {
        status_pill(&path.display_label(), p.warning_colors(), p)
    } else {
        route_badge(path, p)
    };
    badge
        .key(format!(
            "devices-peer-route-{}-{}",
            peer.daemon,
            path.slug()
        ))
        .label(format!(
            "{} route: {}",
            peer.display_name,
            path.display_label()
        ))
}

/// Badge for a host that signalled a pre-sleep drain.
#[must_use]
pub(crate) fn draining_badge(p: Paint) -> El {
    status_pill("Draining", p.warning_colors(), p)
}

/// Local header controls while this host is draining: the badge plus a best-effort wake.
#[must_use]
pub(crate) fn local_draining_controls(state: &AppState, p: Paint) -> Option<El> {
    if !state.devices.local_draining {
        return None;
    }
    let wake = Button::new("Mark Awake")
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut AppState| {
            if let Some(worker) = &s.backend {
                worker.send(BackendCommand::DevicePresleep {
                    action: "wake".into(),
                    reason: Some("desktop-user".into()),
                });
                s.set_toast("Telling peers this device is awake...");
            } else if s.devices.scene_preview {
                s.devices.local_draining = false;
                s.set_toast("Marked this device awake (preview)");
            }
        })
        .build(p.k)
        .key("devices-local-wake")
        .label("Tell peers this device is awake");
    Some(
        row()
            .key("devices-local-draining")
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_xs)
            .child(
                draining_badge(p)
                    .role("status")
                    .label("This device is draining before sleep"),
            )
            .child(wake),
    )
}

/// Compact warning strip with the top remediation hint and an inline expandable list of every
/// priority-ordered hint. `None` unless the route is degraded and `swd` attached hints, so a
/// healthy or idle peer never shows a DERP warning.
#[must_use]
pub(crate) fn peer_remediation_section(
    state: &AppState,
    peer: &FederatedDevicePeer,
    p: Paint,
) -> Option<El> {
    if !peer.network_path.is_degraded() {
        return None;
    }
    let top = peer.remediation_hints.first()?;
    let warn = p.warning_colors();
    let expanded = state.devices.peer_hints_expanded(&peer.daemon);
    let toggle_label = if expanded {
        "Hide details".to_owned()
    } else {
        format!("Show details ({})", peer.remediation_hints.len())
    };
    let daemon = peer.daemon.clone();
    let toggle = Button::new(toggle_label)
        .variant(ButtonVariant::Neutral)
        .on_press(move |s: &mut AppState| s.devices.toggle_peer_hints(&daemon))
        .build(p.k)
        .key(format!("devices-peer-hints-toggle-{}", peer.daemon))
        .label(format!(
            "{} remediation steps for {}",
            if expanded { "Hide" } else { "Show" },
            peer.display_name
        ));

    let header = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(&top.title)
                .font(p.k.ty.small_medium)
                .color(warn.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(toggle);

    let mut section = col()
        .key(format!("devices-peer-hints-{}", peer.daemon))
        .w_full()
        .gap(METRICS.gap_xs)
        .padding(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(warn.bg)
        .border(1.0, warn.border)
        .child(header);
    if !expanded {
        return Some(section);
    }
    for (idx, hint) in peer.remediation_hints.iter().enumerate() {
        let mut item = col()
            .key(format!("devices-peer-hint-{}-{}", peer.daemon, hint.id))
            .w_full()
            .gap(METRICS.gap_xs)
            .child(
                text(format!("{}. {}", idx + 1, hint.title))
                    .font(p.k.ty.small_medium)
                    .color(p.text())
                    .wrap()
                    .w_full(),
            );
        if !hint.detail.is_empty() {
            item = item.child(
                text(&hint.detail)
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
        section = section.child(item);
    }
    Some(
        section.child(
            text(CLI_POINTER)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        ),
    )
}

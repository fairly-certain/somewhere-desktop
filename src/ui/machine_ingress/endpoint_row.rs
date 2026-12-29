//! Endpoint row rendering for `sw://views/endpoints` (machines, folders, and attached ports).

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::ingress::{IngressEndpointRow, open_validated_url};
use crate::model::MachineInfo;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{copy_button, neutral_badge, status_pill};

fn unavailable_note(ep: &IngressEndpointRow) -> Option<String> {
    match (ep.pin_unavailable_reason(), ep.share_unavailable_reason()) {
        (Some(pin), Some(share)) => Some(format!("{pin} {share}")),
        (Some(pin), None) => Some(pin.to_owned()),
        (None, Some(share)) => Some(share.to_owned()),
        (None, None) => None,
    }
}

fn endpoint_row_inner(
    state: &AppState,
    ep: &IngressEndpointRow,
    machine_for_actions: Option<&MachineInfo>,
    idx: usize,
    live: bool,
    p: Paint,
) -> Option<El> {
    let self_id = state.self_daemon_id();
    let direct_url = ep.projected_url(self_id, &state.peer_labels);
    let projected =
        ep.preferred_browser_url(self_id, &state.peer_labels, &state.ingress_runtime)?;
    let requires_mux = ep.requires_mux_url();
    let using_mux = direct_url.as_deref().is_some_and(|d| d != projected);
    let local_ep = ep.is_local_owner(self_id);
    let mux_url = ep.projected_mux_url(self_id, &state.peer_labels, state.ingress_runtime.mux_port);
    let pinned_url = ep.pinned_url(self_id);

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(format!("{} (:{})", ep.service, ep.port))
                .font(p.k.ty.ui_medium)
                .color(p.text()),
        )
        .child(if ep.observed {
            neutral_badge("Attached", p)
        } else if local_ep {
            neutral_badge("*.sw.localhost", p)
        } else {
            status_pill("Tailnet peer", p.info_colors(), p)
        });

    if !ep.state.is_empty()
        && !ep.state.eq_ignore_ascii_case("running")
        && !ep.state.eq_ignore_ascii_case("observed")
    {
        header = header.child(status_pill(&ep.state, p.warning_colors(), p));
    }
    if ep.pinned_localhost {
        header = header.child(status_pill(
            &format!("Pinned :{}", ep.port),
            p.success_colors(),
            p,
        ));
    }
    if ep.host_rewrite.eq_ignore_ascii_case("localhost") {
        header = header.child(neutral_badge("Host→localhost", p));
    }

    let mut info = col().grow(1.0).min_w(0.0).gap(2.0).child(header).child(
        text(&projected)
            .font(p.k.ty.mono)
            .color(p.muted())
            .truncate_middle(),
    );

    if !requires_mux {
        if let Some(pin_u) = pinned_url {
            info = info.child(
                text(format!("Bare localhost: {pin_u}"))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .truncate_middle(),
            );
        } else if using_mux && let Some(direct_u) = direct_url {
            info = info.child(
                text(format!("Direct (port {} unbound): {direct_u}", ep.port))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .truncate_middle(),
            );
        } else if let Some(mux_u) = mux_url {
            info = info.child(
                text(format!("Mux: {mux_u}"))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .truncate_middle(),
            );
        }
    }

    if let Some(ts_url) = ep.tailscale_peer_mux_url(
        self_id,
        state.local_tailscale_peer.as_deref(),
        &state.ingress_runtime,
    ) {
        info = info.child(
            col()
                .w_full()
                .min_w(0.0)
                .pt(METRICS.gap_xs)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .flex_wrap()
                        .gap(METRICS.gap_sm)
                        .child(
                            text("From your other computers (requires swd)")
                                .font(p.k.ty.small_medium)
                                .color(p.muted())
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(copy_button(
                            state,
                            &format!("machine-ts-url-copy-{idx}"),
                            ts_url.clone(),
                            p,
                        )),
                )
                .child(
                    text(&ts_url)
                        .font(p.k.ty.mono)
                        .color(p.muted())
                        .truncate_middle(),
                )
                .child(
                    text("Assumes mux port 7480 on the other computer. Phones: use Share below.")
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        );
    }

    let open_url = projected.clone();
    let mut action_bar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm);

    if local_ep {
        let port = ep.port;
        if let Some(m) = machine_for_actions {
            if ep.pin_unavailable_reason().is_none() {
                let machine_name = m.name.clone();
                if ep.pinned_localhost {
                    action_bar = action_bar.child(
                        Button::new("Unpin")
                            .variant(ButtonVariant::Outline)
                            .disabled(!live)
                            .on_press(move |s: &mut AppState| s.submit_ingress_unpin(port))
                            .build(p.k)
                            .key(format!("ingress-ep-unpin-{idx}")),
                    );
                } else {
                    action_bar = action_bar.child(
                        Button::new("Pin")
                            .variant(ButtonVariant::Outline)
                            .disabled(!live || !m.is_running())
                            .on_press(move |s: &mut AppState| {
                                s.submit_ingress_pin(&machine_name, port, false);
                            })
                            .build(p.k)
                            .key(format!("ingress-ep-pin-{idx}")),
                    );
                }
            }

            if ep.share_unavailable_reason().is_none() {
                let share_machine = m.name.clone();
                let share_service = ep.service.clone();
                action_bar = action_bar.child(
                    Button::new("Share")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live || !m.is_running())
                        .on_press(move |s: &mut AppState| {
                            s.submit_ingress_share(
                                &share_machine,
                                Some(&share_service),
                                Some(port),
                            );
                        })
                        .build(p.k)
                        .key(format!("ingress-ep-share-{idx}")),
                );
            }
        }

        if ep.observed {
            let stop_machine = ep.machine.clone();
            let stop_service = ep.service.clone();
            action_bar = action_bar.child(
                Button::new("Stop routing port")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| {
                        s.submit_stop_routing_port(&stop_machine, &stop_service);
                    })
                    .build(p.k)
                    .key(format!("ingress-ep-stop-{idx}")),
            );
        }
    }

    action_bar = action_bar
        .child(copy_button(
            state,
            &format!("machine-url-copy-{idx}"),
            projected,
            p,
        ))
        .child(
            Button::new("Open")
                .variant(if idx == 0 {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .icon(&icons::EXTERNAL)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    open_validated_url(s, tx, &open_url);
                })
                .build(p.k)
                .key(format!("machine-url-open-{idx}")),
        );

    let mut container = col()
        .w_full()
        .min_w(0.0)
        .py(METRICS.gap_xs)
        .gap(METRICS.gap_xs)
        .child(info)
        .child(action_bar);

    if local_ep {
        let mut notes: Vec<String> = Vec::new();
        if ep.observed {
            notes.push("Your server keeps running.".to_owned());
        }
        if let Some(reason) = unavailable_note(ep) {
            notes.push(reason);
        }
        if !notes.is_empty() {
            container = container.child(
                text(notes.join(" "))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
    }

    Some(container)
}

/// Renders one `IngressEndpointRow` attached to a machine or enrolled host folder.
#[must_use]
pub(crate) fn ingress_endpoint_row(
    state: &AppState,
    m: &MachineInfo,
    ep: &IngressEndpointRow,
    idx: usize,
    live: bool,
    p: Paint,
) -> Option<El> {
    endpoint_row_inner(state, ep, Some(m), idx, live, p)
}

/// Renders one standalone `_observed` `IngressEndpointRow` in the Attached ports detail pane.
#[must_use]
pub(crate) fn standalone_endpoint_row(
    state: &AppState,
    ep: &IngressEndpointRow,
    idx: usize,
    live: bool,
    p: Paint,
) -> Option<El> {
    endpoint_row_inner(state, ep, None, idx, live, p)
}

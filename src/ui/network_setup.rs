//! An optional path from Overview and Settings to the owner-only connection flow.
use rune::{El, Tx, row, text};
use rune_kit::{Button, ButtonVariant, TextInput};

use crate::backend::BackendCommand;
use crate::network_setup::{Candidate, Snapshot};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, field_group, neutral_badge};

fn actions() -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
}

fn note(message: &str, p: Paint) -> El {
    text(message.to_owned())
        .font(p.k.ty.ui)
        .color(p.muted())
        .wrap()
        .w_full()
}

pub(super) fn offer(state: &AppState, overview: bool, p: Paint) -> El {
    let mut buttons = actions().child(
        Button::new("Connect a device")
            .variant(if overview {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Outline
            })
            .disabled(!state.is_live())
            .on_press(|s: &mut AppState, tx: &mut Tx| s.open_device_setup(tx))
            .build(p.k)
            .key("network-setup-open"),
    );
    if overview {
        buttons = buttons.child(
            Button::new("Maybe later")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.dismiss_device_setup())
                .build(p.k)
                .key("network-setup-dismiss"),
        );
    }
    card(p).key("network-setup-offer")
        .child(text("Connect another computer").font(p.card_title()).color(p.text()))
        .child(note("Use Tailscale to reach another computer running Somewhere. You choose which device to trust.", p))
        .child(buttons)
}

pub(super) fn panel(state: &AppState, p: Paint) -> El {
    let setup = &state.network_setup;
    let expanded = setup.expanded || state.devices.federated_peers.is_empty();
    let mut header = actions().child(
        text("Connect a device")
            .font(p.card_title())
            .color(p.text())
            .grow(1.0),
    );
    if expanded {
        header = header.child(
            Button::new("Refresh")
                .variant(ButtonVariant::Neutral)
                .disabled(!state.is_live())
                .on_press(|s: &mut AppState| {
                    if let Some(worker) = &s.backend {
                        worker.send(BackendCommand::RefreshDeviceSeats);
                    }
                })
                .build(p.k)
                .key("network-setup-refresh")
                .label("Refresh Tailscale devices"),
        );
    }
    if !state.devices.federated_peers.is_empty() {
        header = header.child(
            Button::new(if expanded { "Close" } else { "Choose device" })
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if expanded {
                        s.network_setup.expanded = false;
                    } else {
                        s.open_device_setup(tx);
                    }
                })
                .build(p.k)
                .key("network-setup-toggle"),
        );
    }
    let mut body = card(p).key("network-setup").child(header);
    if !expanded {
        return body;
    }
    if !state.is_live() {
        return body.child(note(
            "Reconnect to the local daemon to check your devices.",
            p,
        ));
    }
    let Some(snapshot) = &setup.snapshot else {
        return body.child(note(if setup.checked {
            "Device setup is unavailable. Check Tailscale and update the local daemon, then refresh."
        } else {
            "Checking Tailscale…"
        }, p));
    };
    if snapshot.state != "ready" {
        body = body.child(note(&snapshot.message, p));
        if snapshot.state == "sign_in" {
            body = body.child(
                actions().child(
                    Button::new("Sign in to Tailscale")
                        .variant(ButtonVariant::Contrast)
                        .disabled(state.tailscale_reauth_busy)
                        .on_press(|s: &mut AppState| s.reauth_tailscale())
                        .build(p.k)
                        .key("network-setup-sign-in"),
                ),
            );
        }
        return body;
    }
    if let Some(peer) = setup.selected() {
        return review(body, state, snapshot, peer, p);
    }
    body = body.child(note(&snapshot.message, p));
    let search = &setup.search;
    if snapshot.candidates.len() > 5 || !search.text.is_empty() {
        body = body.child(field_group(
            "Find a device",
            TextInput::new(search)
                .label("Find a device")
                .placeholder("Tailscale name")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.network_setup.search)
                .build(p.k)
                .key("network-setup-search")
                .w_full(),
            p,
        ));
    }
    let filter = search.text.trim().to_ascii_lowercase();
    let mut found = 0;
    for peer in snapshot
        .candidates
        .iter()
        .filter(|c| c.dns_name.to_ascii_lowercase().contains(&filter))
    {
        if found == 5 {
            return body.child(note("Search by name to find more devices.", p));
        }
        let id = peer.node_id.clone();
        let account = snapshot.local_node_id.clone();
        let badge = match peer.state.as_str() {
            "connected" => "Connected",
            "enrolled" => "Enrolled",
            "available" => "Online",
            "offline" => "Offline",
            _ => "Check access",
        };
        body = body.child(
            actions()
                .child(
                    text(peer.dns_name.clone())
                        .font(p.k.ty.ui)
                        .color(p.text())
                        .min_w(0.0)
                        .grow(1.0)
                        .wrap(),
                )
                .child(neutral_badge(badge, p))
                .child(
                    Button::new("Review")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| {
                            if s.network_setup
                                .snapshot
                                .as_ref()
                                .is_some_and(|snapshot| snapshot.local_node_id == account)
                            {
                                s.network_setup.selected = Some(id.clone());
                                s.network_setup.expanded = true;
                                s.network_setup.operation = None;
                            }
                        })
                        .build(p.k)
                        .key(format!("network-review-{}", peer.node_id))
                        .label(format!("Review connection to {}", peer.dns_name)),
                ),
        );
        found += 1;
    }
    if found == 0 && !filter.is_empty() {
        body = body.child(note("No devices match that name.", p));
    }
    body
}

fn review(mut body: El, state: &AppState, setup: &Snapshot, peer: &Candidate, p: Paint) -> El {
    let busy = state.enrollment_busy();
    body = body
        .child(
            actions()
                .child(
                    text(peer.dns_name.clone())
                        .font(p.k.ty.ui_medium)
                        .color(p.text())
                        .min_w(0.0)
                        .grow(1.0)
                        .wrap(),
                )
                .child(
                    Button::new("Change device")
                        .variant(ButtonVariant::Neutral)
                        .disabled(busy)
                        .on_press(|s: &mut AppState| s.network_setup.selected = None)
                        .build(p.k)
                        .key("network-setup-back"),
                ),
        )
        .child(
            note(&peer.message, p)
                .role("status")
                .key("network-setup-status"),
        );

    if busy {
        return body.child(note("Connecting… Check for an approval above.", p));
    }
    if setup.enrollment(&peer.node_id).is_some()
        || setup.reviewed(&peer.node_id, "catalogue").is_some()
    {
        body = body.child(note("Either choice lets this device request private previews and tunnels, subject to access checks. Screen sharing and control need separate approval.", p));
    }
    if let Some(plan) = setup.enrollment(&peer.node_id).cloned() {
        body = body.child(note("To see its machines here, connect to this device. On the other computer, choose Allow fleet access for this one.", p))
            .child(actions().child(Button::new("Connect")
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut AppState| s.connect_device(&plan))
                .build(p.k).key("network-setup-connect")
                .label(format!("Connect to {}",peer.dns_name))));
    }
    if let Some(plan) = setup.reviewed(&peer.node_id, "catalogue").cloned() {
        body = body.child(note("To share your local fleet information with this device, allow it to read your fleet. On the other computer, choose Connect.", p))
            .child(actions().child(Button::new("Allow fleet access")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| s.connect_device(&plan))
                .build(p.k).key("network-setup-catalogue")
                .label(format!("Allow {} to read this fleet", peer.dns_name))));
    }
    if let Some(grant) = setup.grant(&peer.node_id) {
        body = body.child(note("If policy blocks this connection, copy the proposed grant for your administrator to review. This changes no settings.",p))
            .child(actions().child(Button::new("Copy access request")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(setup) = &s.network_setup.snapshot
                        && let Some(id) = &s.network_setup.selected
                        && setup.grant(id).as_ref() == Some(&grant) {
                        tx.copy(grant.clone());
                        s.set_toast("Copied the proposed Tailscale grant");
                    }
                }).build(p.k).key("network-setup-request")));
    }
    body
}

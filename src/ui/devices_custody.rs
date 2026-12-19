//! Zero-trust seat custody controls for the Devices pane (ADR-006), shown to people as
//! "Remote control access": the screen source selector, per-device access badges, devices
//! that can control this host (with revoke), the `sw://pair?...` pairing dialog (create and
//! redeem), and one-click emergency lockdown.

use rune::{El, LiveRegion, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, TextInput};

use crate::backend::{BackendCommand, SeatCommand};
use crate::link_hud::LinkRoute;
use crate::plugged_in::FederatedDevicePeer;
use crate::seat_custody::{
    DeviceGrant, GrantStatus, LOCKDOWN_ENDPOINT, LockdownOutcome, SourceMode, ssh_pair_command,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, neutral_badge, status_pill};

pub(super) fn source_mode_selector(state: &AppState, p: Paint) -> El {
    let current = state.devices.custody.source_mode;
    let mut selector = row()
        .key("devices-source-mode")
        .role("radiogroup")
        .label("Screen source")
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(text("Screen source").font(p.field_label()).color(p.muted()));
    for mode in SourceMode::ALL {
        let active = mode == current;
        selector = selector.child(
            Button::new(mode.label())
                .variant(if active {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .on_press(move |s: &mut AppState| {
                    s.devices.custody.source_mode = mode;
                    s.set_toast(format!("New screen sessions use {}", mode.label()));
                })
                .build(p.k)
                .key(mode.key())
                .label(format!("Use {} as the screen source", mode.label())),
        );
    }
    selector
}

fn grant_pill(grant: Option<&DeviceGrant>, p: Paint) -> El {
    match grant.map(|g| g.status) {
        None => neutral_badge("No access", p),
        Some(status @ GrantStatus::Unattended(_)) => {
            status_pill(status.label(), p.success_colors(), p)
        }
        Some(status @ GrantStatus::Interactive) => status_pill(status.label(), p.info_colors(), p),
        Some(status @ GrantStatus::ViewOnly) => neutral_badge(status.label(), p),
        Some(status @ GrantStatus::Revoked) => status_pill(status.label(), p.danger_colors(), p),
    }
}

fn device_custody_row(state: &AppState, peer: &FederatedDevicePeer, p: Paint) -> El {
    let custody = &state.devices.custody;
    let grant = custody.grant_for(&peer.daemon);
    let mut line = row()
        .key(format!("devices-custody-{}", peer.daemon))
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(
            text(peer.display_name.clone())
                .font(p.k.ty.small_medium)
                .color(p.text())
                .grow(1.0),
        )
        .child(grant_pill(grant, p));
    if let Some(label) =
        LinkRoute::from_peer_path(&peer.network_path).and_then(LinkRoute::recovery_pill)
    {
        line = line.child(status_pill(label, p.warning_colors(), p));
    }
    if let Some(g) = grant {
        line = line.child(
            text(g.controller_id.clone())
                .min_w(0.0)
                .wrap_anywhere()
                .font(p.k.ty.mono)
                .color(p.muted()),
        );
    }
    line
}

/// Emergency lockdown (Emergency Seat Lockdown): closes every session and revokes every unattended lease.
pub(crate) fn dispatch_lockdown(s: &mut AppState) {
    if s.backend.is_some() {
        let _flushed = s.flush_screen_viewer_input();
        if let Some(attempt) = &s.devices.screen_viewer.attempt {
            attempt.cancel();
            s.devices.screen_busy = false;
        }
        // Always clear terminal disconnect errors and saved reconnect targets on lockdown,
        // even when no live attempt is active.
        s.devices.screen_viewer.reset(None);
        s.devices.custody.begin_lockdown();
        if let Some(worker) = &s.backend {
            worker.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
                locked: true,
            }));
        }
        s.set_toast("Starting emergency lockdown…");
    } else if s.devices.scene_preview {
        let _flushed = s.flush_screen_viewer_input();
        let sessions = usize::from(s.devices.screen_viewer.active)
            + usize::from(s.devices.active_session.is_some())
            + usize::from(s.devices.active_screen_session.is_some());
        let leases = s
            .devices
            .custody
            .grants
            .values()
            .filter(|g| matches!(g.status, GrantStatus::Unattended(_)))
            .count();
        if let Some(attempt) = &s.devices.screen_viewer.attempt {
            attempt.cancel();
        }
        s.devices.screen_busy = false;
        s.devices.screen_viewer.reset(None);
        s.devices.active_session = None;
        s.devices.active_screen_session = None;
        s.devices.custody.finish_lockdown(format!(
            "Preview. Sessions closed: {sessions}. Unattended permissions revoked: {leases}."
        ));
        s.set_toast("Emergency lockdown complete (preview)");
    }
}

/// Clears the lockdown (only this host's local socket may).
fn dispatch_clear_lockdown(s: &mut AppState) {
    if let Some(worker) = &s.backend {
        s.devices.custody.begin_lockdown();
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Lockdown {
            locked: false,
        }));
        s.set_toast("Ending the lockdown…");
    } else if s.devices.scene_preview {
        s.devices.custody.apply_lockdown(LockdownOutcome {
            locked: false,
            sessions_closed: 0,
            leases_revoked: 0,
        });
    }
}

fn revoke_grant(s: &mut AppState, grant_id: &str) {
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Revoke {
            grant_id: grant_id.to_owned(),
        }));
        s.set_toast(format!("Revoking access {grant_id}…"));
    } else if s.devices.scene_preview
        && let Some(grant) = s
            .devices
            .custody
            .grants
            .values_mut()
            .find(|g| g.grant_id.as_deref() == Some(grant_id))
    {
        grant.status = GrantStatus::Revoked;
        grant.lease_expires_at_unix_s = None;
    }
}

/// One grant held on this host, with its revoke button.
fn host_grant_row(grant: &DeviceGrant, p: Paint) -> El {
    let name = if grant.label.is_empty() {
        grant.controller_id.clone()
    } else {
        format!("{} · {}", grant.label, grant.controller_id)
    };
    let mut line = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(
            text(name)
                .font(p.k.ty.mono)
                .color(p.text())
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(grant_pill(Some(grant), p));
    if let Some(grant_id) = grant.grant_id.clone()
        && grant.status != GrantStatus::Revoked
    {
        let key = format!("devices-grant-revoke-{grant_id}");
        let label = format!("Revoke access for {} ({grant_id})", grant.controller_id);
        line = line.child(
            Button::new("Revoke")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| revoke_grant(s, &grant_id))
                .build(p.k)
                .key(key)
                .label(label),
        );
    }
    line
}

/// "Remote control access" card (seat custody): source mode, per-device grants, pairing and
/// lockdown.
#[must_use]
pub(crate) fn custody_card(state: &AppState, p: Paint) -> El {
    let custody = &state.devices.custody;
    let paired_count = custody
        .grants
        .values()
        .filter(|g| g.status != GrantStatus::Revoked)
        .count();
    let (status_label, status_colors) = if custody.lockdown.locked {
        ("Locked".to_owned(), p.danger_colors())
    } else if custody.lockdown.busy {
        ("Locking…".to_owned(), p.warning_colors())
    } else if paired_count > 0 {
        (
            if paired_count == 1 {
                "Paired".to_owned()
            } else {
                format!("{paired_count} paired")
            },
            p.success_colors(),
        )
    } else {
        ("Pairing required".to_owned(), p.info_colors())
    };
    let header = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text("Remote control access")
                .font(p.card_title())
                .color(p.text())
                .grow(1.0),
        )
        .child(
            status_pill(&status_label, status_colors, p)
                .role("status")
                .label(format!("Remote control status: {status_label}")),
        );

    let ssh_host = state
        .devices
        .federated_peers
        .first()
        .map(|peer| peer.display_name.clone());
    let actions = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Pair a device…")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState| {
                    s.devices.custody.open_pairing(ssh_host.clone());
                })
                .build(p.k)
                .key("devices-pairing-open")
                .label("Pair a device that can control this computer, with a sw://pair link or over SSH"),
        )
        .child(
            Button::new("Emergency lockdown")
                .variant(ButtonVariant::Danger)
                .disabled(custody.lockdown.busy)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    dispatch_lockdown(s);
                    s.sync_screen_window_transparency(tx);
                })
                .build(p.k)
                .key("devices-seat-lockdown")
                .label(format!(
                    "Emergency lockdown: end every remote session and revoke all unattended access ({LOCKDOWN_ENDPOINT})"
                )),
        )
        .children(custody.lockdown.locked.then(|| {
            Button::new("End lockdown")
                .variant(ButtonVariant::Outline)
                .disabled(custody.lockdown.busy)
                .on_press(dispatch_clear_lockdown)
                .build(p.k)
                .key("devices-seat-lockdown-clear")
                .label("End the emergency lockdown on this computer")
        }));

    let mut body = card(p)
        .key("devices-seat-custody")
        .child(header)
        .child(
            text("Pair devices before they can control this computer. Signing in to the same account is not enough. Each use renews unattended access for 90 days on personal devices or 30 days on organisation devices.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        ;
    for peer in &state.devices.federated_peers {
        body = body.child(device_custody_row(state, peer, p));
    }
    let peer_ids: Vec<&str> = state
        .devices
        .federated_peers
        .iter()
        .map(|peer| peer.daemon.as_str())
        .collect();
    let host_grants: Vec<&DeviceGrant> = custody
        .grants
        .iter()
        .filter(|(principal, _)| !peer_ids.contains(&principal.as_str()))
        .map(|(_, grant)| grant)
        .collect();
    if !host_grants.is_empty() {
        let mut list = col()
            .key("devices-host-grants")
            .role("list")
            .label("Device permissions")
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                text("Device permissions")
                    .font(p.field_label())
                    .color(p.text()),
            );
        for grant in host_grants {
            list = list.child(host_grant_row(grant, p));
        }
        body = body.child(list);
    }
    if let Some(summary) = &custody.lockdown.summary {
        body = body.child(
            text(summary.clone())
                .role("status")
                .live_region(LiveRegion::Polite)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    body.child(actions)
}

fn redeem_pairing(s: &mut AppState) {
    if !s.devices.custody.verify_pairing_input() {
        return;
    }
    let Some(uri) = s.devices.custody.pairing.verified.clone() else {
        return;
    };
    if let Some(worker) = &s.backend {
        let host = if s.devices.local_host_name.is_empty() {
            "desktop"
        } else {
            s.devices.local_host_name.as_str()
        };
        let label = format!("Somewhere.app on {host}");
        s.devices.custody.pairing.busy = true;
        s.devices.custody.pairing.notice = None;
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Redeem {
            uri: uri.clone(),
            label,
        }));
        s.set_toast(format!("Pairing with {}…", uri.daemon));
    } else if s.devices.scene_preview {
        let _prev = s.devices.custody.grants.insert(
            uri.daemon.clone(),
            DeviceGrant {
                grant_id: None,
                controller_id: uri.daemon.clone(),
                label: "preview".into(),
                status: GrantStatus::Interactive,
                lease_expires_at_unix_s: None,
            },
        );
        s.devices.custody.pairing.open = false;
        s.set_toast(format!("Paired with {} (preview)", uri.daemon));
    }
}

/// Mints a single-use link on this host for another controller to redeem.
fn mint_pairing(s: &mut AppState) {
    if let Some(worker) = &s.backend {
        s.devices.custody.pairing.busy = true;
        s.devices.custody.pairing.error = None;
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Pair {
            caps_preset: "interactive".into(),
        }));
    } else if s.devices.scene_preview {
        s.devices.custody.pairing.error =
            Some("Preview: creating a link needs Somewhere running on this computer".into());
    }
}

fn pairing_body(state: &AppState, p: Paint) -> El {
    let pairing = &state.devices.custody.pairing;
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            text("Paste or scan a pairing link from the computer you want to control. Each link works once and expires within 10 minutes. Pairing signs the link with this desktop's hardware-backed key.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            TextInput::new(&pairing.uri_input)
                .label("Pairing link")
                .placeholder("sw://pair?daemon=…&token=…&tls_pin=…&addrs=…")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.devices.custody.pairing.uri_input)
                .build(p.k)
                .key("devices-pairing-uri")
                .w_full(),
        );
    if let Some(err) = &pairing.error {
        body = body.child(
            text(err.clone())
                .role("alert")
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    } else if let Some(note) = &pairing.notice {
        body = body.child(
            text(note.clone())
                .role("status")
                .font(p.k.ty.small)
                .color(p.success_colors().fg)
                .wrap()
                .w_full(),
        );
    } else if let Some(uri) = &pairing.verified {
        let pin = uri
            .tls_pin
            .as_deref()
            .map_or("no TLS pin".to_owned(), |pin| {
                format!("TLS pin {}…", pin.get(..12).unwrap_or(pin))
            });
        let route = if uri.addrs.is_empty() {
            uri.iroh
                .as_ref()
                .map_or("no route".to_owned(), |_| "iroh".to_owned())
        } else {
            uri.addrs.join(", ")
        };
        body = body.child(
            text(format!("Verified host {} · {pin} · {route}", uri.daemon))
                .key("devices-pairing-verified")
                .font(p.k.ty.small)
                .color(p.success_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    if let Some(minted) = &pairing.minted {
        body = body.child(
            col()
                .key("devices-pairing-minted")
                .w_full()
                .min_w(0.0)
                .gap(METRICS.gap_xs)
                .child(
                    text("One-time link for another device (expires in 10 minutes):")
                        .font(p.field_label())
                        .color(p.text()),
                )
                .child(
                    text(minted.uri.clone())
                        .font(p.k.ty.mono)
                        .color(p.text())
                        .wrap()
                        .w_full(),
                ),
        );
    }
    let ssh_host = pairing.ssh_host.as_deref().unwrap_or("<host>");
    body.child(
        text("Or create a link on that computer over SSH:")
            .key("devices-pairing-ssh-label")
            .font(p.field_label())
            .color(p.text()),
    )
    .child(
        text(ssh_pair_command(ssh_host))
            .key("devices-pairing-ssh-command")
            .font(p.k.ty.mono)
            .color(p.text())
            .wrap()
            .w_full(),
    )
    .child(
        row()
            .key("devices-pairing-actions")
            .w_full()
            .justify_end()
            .gap(METRICS.gap_sm)
            .child(
                Button::new("Close")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| {
                        s.devices.custody.pairing.open = false;
                        s.clear_error();
                    })
                    .build(p.k)
                    .key("devices-pairing-close"),
            )
            .child(
                Button::new("Create link here")
                    .variant(ButtonVariant::Neutral)
                    .disabled(pairing.busy)
                    .on_press(mint_pairing)
                    .build(p.k)
                    .key("devices-pairing-mint")
                    .label("Create a one-time pairing link on this computer"),
            )
            .child(
                Button::new("Verify and pair")
                    .variant(ButtonVariant::Contrast)
                    .disabled(pairing.busy)
                    .on_press(redeem_pairing)
                    .build(p.k)
                    .key("devices-pairing-redeem")
                    .label("Verify the pairing link and pair this desktop"),
            ),
    )
}

/// Mounts the pairing Dialog when open.
pub(crate) fn mount_pairing_modal(state: &AppState, p: Paint, layer: &mut Vec<El>) {
    if !state.devices.custody.pairing.open {
        return;
    }
    Dialog::new("devices-pairing-dialog", "Pair a device")
        .open(true)
        .fit()
        .width(540.0)
        .body_padded(true)
        .child(pairing_body(state, p))
        .on_close(|s: &mut AppState| {
            s.devices.custody.pairing.open = false;
            s.clear_error();
        })
        .build(p.k, layer);
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::link_hud::RELAYED_LOW_BANDWIDTH_LABEL;
    use crate::seat_custody::{GrantStatus, SourceMode};
    use crate::state::AppState;
    use crate::theme::METRICS;
    use crate::ui::view;

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 2600.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected element key {key:?}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn source_mode_defaults_to_auto_and_selector_switches_modes() {
        let mut rt = runtime(AppState::scene_devices());
        assert_eq!(rt.state.devices.custody.source_mode, SourceMode::Auto);
        for key in [
            "devices-seat-custody",
            "devices-source-mode",
            "devices-custody-01MAYBEPEER0000000000000000",
            "devices-seat-lockdown",
            "devices-pairing-open",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        click(&mut rt, "devices-source-mode-virtual");
        assert_eq!(
            rt.state.devices.custody.source_mode,
            SourceMode::VirtualDisplay
        );
        click(&mut rt, "devices-source-mode-display");
        assert_eq!(
            rt.state.devices.custody.source_mode,
            SourceMode::PhysicalDisplay
        );
    }

    #[test]
    fn mixed_readiness_explains_monitor_and_allows_keyed_sidecar_control() {
        let mut rt = runtime(AppState::scene_devices_mixed());
        let tree = rt.a11y_json();
        assert!(tree.contains("Approve screen sharing on the other computer."));
        assert!(tree.contains("Extra display · Host reports ready"));
        click(
            &mut rt,
            "devices-peer-view-screen-01MAYBEPEER0000000000000000",
        );
        assert!(!rt.state.devices.screen_viewer.active);
        click(&mut rt, "devices-peer-sidecar-01MAYBEPEER0000000000000000");
        assert_eq!(rt.state.devices.screen_viewer.source_mode, "virtual");
        assert!(rt.state.devices.screen_viewer.can_send_input());
        click(&mut rt, "devices-screen-toggle-control");
        assert!(rt.state.devices.screen_viewer.input_paused);
        click(&mut rt, "devices-screen-stop-viewing");
        assert!(!rt.state.devices.screen_viewer.active);
    }

    #[test]
    fn permission_to_view_does_not_imply_an_input_sink() {
        let mut state = AppState::scene_devices();
        state.devices.federated_peers[0]
            .roles
            .retain(|role| role != "input_sink");
        let mut rt = runtime(state);
        click(&mut rt, "devices-peer-sidecar-01MAYBEPEER0000000000000000");
        assert!(rt.state.devices.screen_viewer.active);
        assert!(!rt.state.devices.screen_viewer.allow_input);
    }

    #[test]
    fn emergency_lockdown_closes_sessions_revokes_leases_and_locks_view_buttons() {
        let mut rt = runtime(AppState::scene_devices_screen());
        assert!(rt.state.devices.screen_viewer.active);
        click(&mut rt, "devices-seat-lockdown");
        let devices = &rt.state.devices;
        assert!(devices.custody.lockdown.locked);
        assert!(!devices.screen_viewer.active);
        assert!(devices.active_session.is_none());
        assert!(devices.active_screen_session.is_none());
        assert!(
            devices
                .custody
                .grants
                .values()
                .all(|g| g.status == GrantStatus::Revoked)
        );
        let summary = devices.custody.lockdown.summary.clone().unwrap_or_default();
        assert!(
            summary.contains("Unattended permissions revoked: 2"),
            "{summary}"
        );
        let before = rt.state.devices.screen_viewer.clone();
        click(
            &mut rt,
            "devices-peer-view-screen-01STUDIOMAC0000000000000000",
        );
        assert_eq!(rt.state.devices.screen_viewer.active, before.active);
        assert!(!rt.state.devices.screen_viewer.connecting);
    }

    #[test]
    fn pairing_dialog_rejects_bad_links() {
        let mut rt = runtime(AppState::scene_devices());
        click(&mut rt, "devices-pairing-open");
        assert!(rt.state.devices.custody.pairing.open);
        assert!(rt.find("devices-pairing-uri").is_some());
        click(&mut rt, "devices-pairing-redeem");
        assert!(rt.state.devices.custody.pairing.error.is_some());
        assert!(rt.state.devices.custody.pairing.open);
        click(&mut rt, "devices-pairing-close");
        assert!(!rt.state.devices.custody.pairing.open);
    }

    #[test]
    fn relayed_scene_shows_pill_carrier_and_waterfall_hud() {
        let mut rt = runtime(AppState::scene_devices_relayed());
        let sv = &rt.state.devices.screen_viewer;
        assert_eq!(sv.route.recovery_pill(), Some(RELAYED_LOW_BANDWIDTH_LABEL));
        assert_eq!(sv.waterfall.summary().cap_breaches, 0);
        for key in [
            "devices-screen-relayed-pill",
            "devices-screen-carrier-tier",
            "devices-screen-waterfall-hud",
            "devices-screen-waterfall-bitrate",
            "devices-screen-waterfall-fps",
            "devices-screen-waterfall-rtt",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        click(&mut rt, "devices-screen-waterfall-toggle");
        assert!(!rt.state.devices.screen_viewer.waterfall.visible);
        assert!(rt.find("devices-screen-waterfall-hud").is_none());
    }

    #[test]
    fn direct_scene_has_no_relayed_pill_and_waterfall_starts_hidden() {
        let rt = runtime(AppState::scene_devices_screen());
        assert!(rt.find("devices-screen-carrier-tier").is_some());
        assert!(rt.find("devices-screen-relayed-pill").is_none());
        assert!(rt.find("devices-screen-waterfall-hud").is_none());
        assert!(rt.find("devices-screen-waterfall-toggle").is_some());
    }
}

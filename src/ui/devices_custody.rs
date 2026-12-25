//! Zero-trust seat custody controls for the Devices pane (ADR-006), shown to people as
//! "Remote control access": the screen source selector, per-device access badges, devices
//! that can control this host (with revoke), the `sw://pair?...` pairing dialog (create and
//! redeem), and one-click emergency lockdown.

use rune::{El, LiveRegion, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::{BackendCommand, SeatCommand};
use crate::link_hud::LinkRoute;
use crate::plugged_in::FederatedDevicePeer;
use crate::seat_custody::{DeviceGrant, GrantStatus, LockdownOutcome, SourceMode, now_unix_s};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::devices_custody_federated::{
    discovered_controllers_section, grant_peer_access_matrix, pending_access_requests_section,
};
pub(crate) use crate::ui::devices_pairing::mount_pairing_modal;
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
        Some(status @ (GrantStatus::UnattendedViewOnly(_) | GrantStatus::ViewOnly)) => {
            neutral_badge(status.label(), p)
        }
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
            .filter(|g| g.status.is_unattended())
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

/// One grant held on this host, with its revoke button and per-peer access matrix.
fn host_grant_row(state: &AppState, grant: &DeviceGrant, now_s: u64, p: Paint) -> El {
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
    if let Some(matrix) = grant_peer_access_matrix(state, grant, now_s, p) {
        col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(line)
            .child(matrix)
    } else {
        line
    }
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
                .label(
                    "Emergency lockdown: end every remote session and revoke all unattended access",
                ),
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

    let now_s = now_unix_s();
    let mut body = card(p)
        .key("devices-seat-custody")
        .child(header)
        .child(
            text("Pair devices before they can control this computer. Signing in to the same account is not enough. Allowing a device grants remote screen and seat access only (never full owner API or intents access). Each use renews unattended access for 90 days on personal devices or 30 days on organisation devices. Revoking or locking down removes its enrolment.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    if let Some(pending) = pending_access_requests_section(custody, now_s, p) {
        body = body.child(pending);
    }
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
            list = list.child(host_grant_row(state, grant, now_s, p));
        }
        body = body.child(list);
    }
    if let Some(discovered) = discovered_controllers_section(state, now_s, p) {
        body = body.child(discovered);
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

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::link_hud::RELAYED_LOW_BANDWIDTH_LABEL;
    use crate::seat_custody::{GrantStatus, PAIRING_COPY_MINTED_KEY, SourceMode};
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
        let tree = crate::ui::a11y_text(&rt.a11y_json());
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
    fn emergency_lockdown_preview_counts_and_revokes_unattended_view_only_grants() {
        let mut state = AppState::scene_devices_screen();
        let _prev = state.devices.custody.grants.insert(
            "p256:viewonlystanding".into(),
            crate::seat_custody::DeviceGrant {
                grant_id: Some("sgr_view_standing".into()),
                controller_id: "p256:viewonlystanding".into(),
                principal_kind: "device".into(),
                principal_spki_b64: Some("SPKI_VIEW".into()),
                label: "Observer Tablet".into(),
                status: GrantStatus::UnattendedViewOnly(crate::seat_custody::LeaseScope::Personal),
                lease_expires_at_unix_s: Some(1_900_000_000),
            },
        );
        let mut rt = runtime(state);
        let tree = crate::ui::a11y_text(&rt.a11y_json());
        assert!(tree.contains("View only · 90 days"), "{tree}");

        click(&mut rt, "devices-seat-lockdown");
        let summary = rt
            .state
            .devices
            .custody
            .lockdown
            .summary
            .clone()
            .unwrap_or_default();
        assert!(
            summary.contains("Unattended permissions revoked: 3"),
            "{summary}"
        );
        let revoked = rt
            .state
            .devices
            .custody
            .grant_for("p256:viewonlystanding")
            .expect("grant present");
        assert_eq!(revoked.status, GrantStatus::Revoked);
        assert_eq!(revoked.lease_expires_at_unix_s, None);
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
    fn pairing_dialog_renders_scannable_qr_and_copy_action_when_minted() {
        let mut state = AppState::scene_devices();
        state.devices.custody.pairing.open = true;
        state.devices.custody.pairing.minted = Some(
            crate::seat_custody::MintedPair::from_answer(
                r#"{"pair_uri":"sw://pair?daemon=dmn_01H&token=tok_1&tls_pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&addrs=192.168.1.10:7777&iroh=&relays=","expires_at_unix_s":1800000000}"#,
            )
            .expect("minted pair"),
        );
        let mut rt = runtime(state);
        let (qr_rect, _) = rt
            .presented("devices-pairing-qr")
            .expect("minted pairing QR bitmap must render");
        assert!(qr_rect[2] >= 120.0 && (qr_rect[2] - qr_rect[3]).abs() < 0.5);
        assert!(rt.find(PAIRING_COPY_MINTED_KEY).is_some());
        assert!(rt.find("devices-pairing-copy-ssh").is_some());
        click(&mut rt, PAIRING_COPY_MINTED_KEY);
        assert!(rt.state.is_copied(PAIRING_COPY_MINTED_KEY));
        click(&mut rt, "devices-pairing-mint");
        assert!(!rt.state.is_copied(PAIRING_COPY_MINTED_KEY));
    }

    #[test]
    fn pairing_dialog_wraps_long_uri_and_keeps_footer_visible_at_720p() {
        let long_relays = (0..18)
            .map(|i| format!("https://relay-{i:02}.example.internal:443"))
            .collect::<Vec<_>>()
            .join(",");
        let uri = format!(
            "sw://pair?daemon=dmn_01H&token=tok_1&tls_pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&addrs=192.168.1.10:7777,100.64.0.12:7777&iroh=abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789&relays={long_relays}"
        );
        assert!(uri.len() >= 800, "test URI should exceed 800 bytes");
        let answer = format!(r#"{{"pair_uri":"{uri}","expires_at_unix_s":1800000000}}"#);
        let mut state = AppState::scene_devices();
        state.devices.custody.pairing.open = true;
        state.devices.custody.pairing.minted =
            Some(crate::seat_custody::MintedPair::from_answer(&answer).expect("minted"));
        let mut rt = Runtime::new(state, view, (1120.0, 720.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let (close_rect, _) = rt
            .presented("devices-pairing-close")
            .expect("Close button must render");
        assert!(
            close_rect[1] + close_rect[3] <= 720.0,
            "Close button bottom {} exceeds 720p viewport",
            close_rect[1] + close_rect[3]
        );
        let (uri_rect, _) = rt
            .presented("devices-pairing-minted-uri")
            .expect("minted URI text must render");
        assert!(
            uri_rect[2] <= 540.0,
            "minted URI text width {} overflows 540px dialog",
            uri_rect[2]
        );
    }

    #[test]
    fn pairing_dialog_hides_scan_prompt_when_qr_unavailable() {
        let mut state = AppState::scene_devices();
        state.devices.custody.pairing.open = true;
        state.devices.custody.pairing.minted = Some(crate::seat_custody::MintedPair {
            uri: "sw://pair?daemon=dmn_01H&token=tok_1".into(),
            expires_at_unix_s: 1_800_000_000,
            qr: None,
        });
        let rt = runtime(state);
        assert!(rt.find("devices-pairing-qr").is_none());
        assert!(rt.find("devices-pairing-minted-heading-scan").is_none());
        assert!(rt.find("devices-pairing-minted-heading-copy").is_some());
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

//! Federated seat access controls for **Devices → Remote control access**:
//! - Pending access requests sent from federated peers (Allow 90d / View only / Dismiss)
//! - Per-peer access matrix under each active local paired device grant
//! - Auto-discovered controller devices paired on the user's other computers

use std::collections::BTreeMap;

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::backend::{BackendCommand, SeatCommand};
use crate::plugged_in::FederatedDevicePeer;
use crate::seat_custody::{
    DeviceGrant, GrantStatus, LeaseScope, PendingAccessRequest, SeatCustodyState, now_unix_s,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{neutral_badge, status_pill};

/// One controller device discovered on one or more federated peers, not yet granted or pending here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredPeerController {
    pub(crate) controller_key_id: String,
    pub(crate) controller_spki_b64: String,
    pub(crate) label: String,
    pub(crate) peer_names: Vec<String>,
    pub(crate) verification_code: String,
}

/// Formats a `p256:<hex>` controller key ID as `p256:xxxxxxxx…` for compact display.
#[must_use]
pub(crate) fn short_key_id(key_id: &str) -> String {
    if let Some(rest) = key_id.strip_prefix("p256:") {
        if rest.chars().count() > 8 {
            let prefix: String = rest.chars().take(8).collect();
            return format!("p256:{prefix}…");
        }
        return key_id.to_owned();
    }
    if key_id.chars().count() > 16 {
        let prefix: String = key_id.chars().take(13).collect();
        return format!("{prefix}…");
    }
    key_id.to_owned()
}

/// Returns unexpired pending access requests at `now_unix_s`.
#[must_use]
pub(crate) fn active_pending_requests(
    custody: &SeatCustodyState,
    now_unix_s: i64,
) -> Vec<&PendingAccessRequest> {
    custody
        .pending_access_requests
        .iter()
        .filter(|req| req.expires_at_unix_s >= now_unix_s)
        .collect()
}

/// Returns `true` when `peer` advertises an unexpired `known_controllers` entry for `controller_id`.
#[must_use]
pub(crate) fn peer_has_active_controller(
    peer: &FederatedDevicePeer,
    controller_id: &str,
    now_unix_s: u64,
) -> bool {
    peer.known_controllers.iter().any(|ctrl| {
        ctrl.controller_key_id.eq_ignore_ascii_case(controller_id)
            && ctrl
                .lease_expires_at_unix_s
                .is_none_or(|exp| exp >= now_unix_s)
    })
}

/// Collects unexpired controllers advertised by federated peers, deduplicated by
/// `controller_key_id`, excluding controllers already granted locally or already pending approval.
#[must_use]
pub(crate) fn collect_discovered_controllers(
    custody: &SeatCustodyState,
    peers: &[FederatedDevicePeer],
    now_unix_s: u64,
) -> Vec<DiscoveredPeerController> {
    let now_i64 = i64::try_from(now_unix_s).unwrap_or(i64::MAX);
    let pending = active_pending_requests(custody, now_i64);
    let mut by_key: BTreeMap<String, DiscoveredPeerController> = BTreeMap::new();

    for peer in peers {
        for ctrl in &peer.known_controllers {
            if ctrl
                .lease_expires_at_unix_s
                .is_some_and(|exp| exp < now_unix_s)
            {
                continue;
            }
            let locally_granted = custody.grants.values().any(|g| {
                g.status != GrantStatus::Revoked
                    && g.controller_id
                        .eq_ignore_ascii_case(&ctrl.controller_key_id)
            });
            if locally_granted {
                continue;
            }
            let already_pending = pending.iter().any(|req| {
                req.controller_key_id
                    .eq_ignore_ascii_case(&ctrl.controller_key_id)
            });
            if already_pending {
                continue;
            }
            let key_norm = ctrl.controller_key_id.to_ascii_lowercase();
            let entry = by_key
                .entry(key_norm)
                .or_insert_with(|| DiscoveredPeerController {
                    controller_key_id: ctrl.controller_key_id.clone(),
                    controller_spki_b64: ctrl.controller_spki_b64.clone(),
                    label: ctrl.label.clone(),
                    peer_names: Vec::new(),
                    verification_code: ctrl.verification_code.clone(),
                });
            if entry.label.is_empty() && !ctrl.label.is_empty() {
                entry.label = ctrl.label.clone();
            }
            if entry.verification_code.is_empty() && !ctrl.verification_code.is_empty() {
                entry.verification_code = ctrl.verification_code.clone();
            }
            if !entry.peer_names.iter().any(|n| n == &peer.display_name) {
                entry.peer_names.push(peer.display_name.clone());
            }
        }
    }

    by_key.into_values().collect()
}

fn display_name_for(label: &str, controller_key_id: &str) -> String {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        short_key_id(controller_key_id)
    } else {
        trimmed.to_owned()
    }
}

fn apply_preview_grant(
    s: &mut AppState,
    controller_key_id: String,
    controller_spki_b64: String,
    label: String,
    caps_preset: &str,
    display: &str,
) {
    s.devices.custody.pending_access_requests.retain(|req| {
        !req.controller_key_id
            .eq_ignore_ascii_case(&controller_key_id)
    });
    let is_view = caps_preset == "view";
    let status = if is_view {
        GrantStatus::UnattendedViewOnly(LeaseScope::Personal)
    } else {
        GrantStatus::Unattended(LeaseScope::Personal)
    };
    let grant_id = format!(
        "sgr_preview_{}",
        controller_key_id
            .strip_prefix("p256:")
            .unwrap_or(&controller_key_id)
            .chars()
            .take(8)
            .collect::<String>()
    );
    let mut grant = DeviceGrant {
        grant_id: Some(grant_id),
        controller_id: controller_key_id.clone(),
        principal_kind: "device".into(),
        principal_spki_b64: Some(controller_spki_b64),
        label,
        status,
        lease_expires_at_unix_s: None,
    };
    grant.renew(now_unix_s());
    let _prev = s.devices.custody.grants.insert(controller_key_id, grant);
    if is_view {
        s.set_toast(format!("Allowed {display} (view only)"));
    } else {
        s.set_toast(format!("Allowed {display} for 90 days"));
    }
}

fn dispatch_grant_device(
    s: &mut AppState,
    controller_key_id: String,
    controller_spki_b64: String,
    label: String,
    caps_preset: String,
) {
    let display = display_name_for(&label, &controller_key_id);
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::GrantDevice {
            controller_key_id,
            controller_spki_b64,
            label,
            caps_preset,
        }));
        s.set_toast(format!("Allowing {display}…"));
    } else if s.devices.scene_preview {
        apply_preview_grant(
            s,
            controller_key_id,
            controller_spki_b64,
            label,
            &caps_preset,
            &display,
        );
    }
}

fn dispatch_dismiss_access_request(s: &mut AppState, controller_key_id: String) {
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(
            SeatCommand::DismissAccessRequest { controller_key_id },
        ));
        s.set_toast("Dismissing access request…");
    } else if s.devices.scene_preview {
        s.devices.custody.pending_access_requests.retain(|req| {
            !req.controller_key_id
                .eq_ignore_ascii_case(&controller_key_id)
        });
        s.set_toast("Dismissed access request");
    }
}

fn dispatch_request_peer_access(
    s: &mut AppState,
    peer_daemon: String,
    peer_label: String,
    controller_key_id: String,
    label: String,
) {
    let display = display_name_for(&label, &controller_key_id);
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::RequestPeerAccess {
            peer_daemon,
            peer_label: peer_label.clone(),
            controller_key_id,
            label,
        }));
        s.set_toast(format!("Requesting access on {peer_label} for {display}…"));
    } else if s.devices.scene_preview {
        s.set_toast(format!(
            "Requested access on {peer_label} for {display}. Approve it in Somewhere on {peer_label}."
        ));
    }
}

fn verification_code_pill(code: &str, key_id: &str, p: Paint) -> El {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return text(short_key_id(key_id))
            .font(p.k.ty.mono)
            .color(p.muted());
    }
    row()
        .h_fit()
        .self_center()
        .px(METRICS.gap_sm)
        .py(METRICS.gap_xs)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(p.bg_subtle())
        .border(1.0, p.border())
        .child(
            text(format!("Code: {trimmed}"))
                .font(p.k.ty.mono)
                .color(p.text()),
        )
}

fn controller_info_block(
    title: &str,
    subtitle: String,
    key_id: &str,
    verification_code: &str,
    provenance: Option<El>,
    p: Paint,
) -> El {
    let mut meta = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(text(subtitle).font(p.k.ty.small).color(p.muted()).wrap())
        .child(verification_code_pill(verification_code, key_id, p));
    if let Some(badge) = provenance {
        meta = meta.child(badge);
    }
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.to_owned())
                .font(p.k.ty.small_medium)
                .color(p.text())
                .wrap()
                .w_full(),
        )
        .child(meta)
}

fn allow_and_view_buttons(
    key_prefix: &str,
    controller_key_id: &str,
    controller_spki_b64: &str,
    label: &str,
    allow_variant: ButtonVariant,
    view_variant: ButtonVariant,
    p: Paint,
) -> El {
    let title = display_name_for(label, controller_key_id);
    let make_btn = |text_label: &str,
                    preset: &'static str,
                    variant: ButtonVariant,
                    suffix: &str| {
        let key_id = controller_key_id.to_owned();
        let spki = controller_spki_b64.to_owned();
        let lbl = label.to_owned();
        let (a11y, help_text) = if preset == "view" {
            (
                format!("Allow {title} view-only access"),
                "Grants remote screen view access only (no input control, owner API, or intents access). Revoking or locking down removes its enrolment.",
            )
        } else {
            (
                format!("Allow {title} interactive access for 90 days"),
                "Grants remote screen and seat access only (never full owner API or intents access). Revoking or locking down removes its enrolment.",
            )
        };
        Button::new(text_label)
            .variant(variant)
            .on_press(move |s: &mut AppState| {
                dispatch_grant_device(s, key_id.clone(), spki.clone(), lbl.clone(), preset.into());
            })
            .build(p.k)
            .key(format!("{key_prefix}-{suffix}-{controller_key_id}"))
            .label(a11y)
            .help(help_text)
    };
    row()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(make_btn(
            "Allow (90d)",
            "interactive",
            allow_variant,
            "allow",
        ))
        .child(make_btn("View only", "view", view_variant, "view"))
}

/// Renders pending access requests awaiting local approval on this host.
#[must_use]
pub(super) fn pending_access_requests_section(
    custody: &SeatCustodyState,
    now_unix_s: u64,
    p: Paint,
) -> Option<El> {
    let now_i64 = i64::try_from(now_unix_s).unwrap_or(i64::MAX);
    let requests = active_pending_requests(custody, now_i64);
    if requests.is_empty() {
        return None;
    }
    let mut section = col()
        .key("devices-access-requests")
        .role("list")
        .label("Access requests")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_xs)
        .child(
            text("Access requests")
                .font(p.field_label())
                .color(p.text()),
        );
    for req in requests {
        let title = display_name_for(&req.label, &req.controller_key_id);
        let from_label = if req.requested_by_label.is_empty() {
            &req.requested_by_daemon
        } else {
            &req.requested_by_label
        };
        let dismiss_key_id = req.controller_key_id.clone();
        let buttons = allow_and_view_buttons(
            "devices-access-request",
            &req.controller_key_id,
            &req.controller_spki_b64,
            &req.label,
            ButtonVariant::Contrast,
            ButtonVariant::Neutral,
            p,
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| {
                    dispatch_dismiss_access_request(s, dismiss_key_id.clone());
                })
                .build(p.k)
                .key(format!(
                    "devices-access-request-dismiss-{}",
                    req.controller_key_id
                ))
                .label(format!("Dismiss access request from {title}")),
        );
        let provenance = if req.controller_signed {
            status_pill("Key verified · compare code", p.info_colors(), p)
        } else {
            status_pill(&format!("Suggested by {from_label}"), p.warning_colors(), p)
        };
        let item = row()
            .key(format!("devices-access-request-{}", req.controller_key_id))
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .padding(METRICS.pad_card)
            .radius(p.k.radius.sm)
            .fill(p.bg_panel())
            .border(1.0, p.info_colors().border)
            .child(controller_info_block(
                &title,
                format!("Requested from {from_label}"),
                &req.controller_key_id,
                &req.verification_code,
                Some(provenance),
                p,
            ))
            .child(buttons);
        section = section.child(item);
    }
    Some(section)
}

/// Renders a wrapped per-peer access matrix below an active local paired device grant.
#[must_use]
pub(super) fn grant_peer_access_matrix(
    state: &AppState,
    grant: &DeviceGrant,
    now_unix_s: u64,
    p: Paint,
) -> Option<El> {
    if grant.status == GrantStatus::Revoked
        || grant.principal_kind != "device"
        || grant.principal_spki_b64.is_none()
        || state.devices.federated_peers.is_empty()
    {
        return None;
    }
    let mut matrix = row()
        .key(format!("devices-grant-peers-{}", grant.controller_id))
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs);
    for peer in &state.devices.federated_peers {
        if !peer.reachable {
            matrix = matrix.child(
                neutral_badge(&format!("{} · Offline", peer.display_name), p).key(format!(
                    "devices-grant-peer-{}-{}",
                    grant.controller_id, peer.daemon
                )),
            );
        } else if peer_has_active_controller(peer, &grant.controller_id, now_unix_s) {
            matrix = matrix.child(
                status_pill(
                    &format!("{} · Allowed", peer.display_name),
                    p.success_colors(),
                    p,
                )
                .key(format!(
                    "devices-grant-peer-{}-{}",
                    grant.controller_id, peer.daemon
                )),
            );
        } else {
            let peer_daemon = peer.daemon.clone();
            let peer_label = peer.display_name.clone();
            let controller_key_id = grant.controller_id.clone();
            let label = grant.label.clone();
            let device_display = display_name_for(&grant.label, &grant.controller_id);
            matrix = matrix
                .child(
                    neutral_badge(&format!("{} · No access", peer.display_name), p).key(format!(
                        "devices-grant-peer-{}-{}",
                        grant.controller_id, peer.daemon
                    )),
                )
                .child(
                    Button::new(format!("Request on {}", peer.display_name))
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| {
                            dispatch_request_peer_access(
                                s,
                                peer_daemon.clone(),
                                peer_label.clone(),
                                controller_key_id.clone(),
                                label.clone(),
                            );
                        })
                        .build(p.k)
                        .key(format!(
                            "devices-grant-request-{}-{}",
                            grant.controller_id, peer.daemon
                        ))
                        .label(format!(
                            "Request access for {device_display} on {}",
                            peer.display_name
                        )),
                );
        }
    }
    Some(matrix)
}

/// Renders paired controller devices discovered on the user's other federated computers.
#[must_use]
pub(super) fn discovered_controllers_section(
    state: &AppState,
    now_unix_s: u64,
    p: Paint,
) -> Option<El> {
    let discovered = collect_discovered_controllers(
        &state.devices.custody,
        &state.devices.federated_peers,
        now_unix_s,
    );
    if discovered.is_empty() {
        return None;
    }
    let mut section = col()
        .key("devices-discovered-controllers")
        .role("list")
        .label("Devices on your other computers")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_xs)
        .child(
            text("Devices on your other computers")
                .font(p.field_label())
                .color(p.text()),
        );
    for ctrl in discovered {
        let title = display_name_for(&ctrl.label, &ctrl.controller_key_id);
        let item = row()
            .key(format!("devices-discovered-{}", ctrl.controller_key_id))
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(controller_info_block(
                &title,
                format!("Paired on {}", ctrl.peer_names.join(", ")),
                &ctrl.controller_key_id,
                &ctrl.verification_code,
                None,
                p,
            ))
            .child(allow_and_view_buttons(
                "devices-discovered",
                &ctrl.controller_key_id,
                &ctrl.controller_spki_b64,
                &ctrl.label,
                ButtonVariant::Neutral,
                ButtonVariant::Outline,
                p,
            ));
        section = section.child(item);
    }
    Some(section)
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::Edge;
    use rune::{Env, Runtime};

    use super::*;
    use crate::plugged_in::PeerNetworkPath;
    use crate::seat_custody::KnownPeerController;
    use crate::ui::view;

    const NOW: u64 = 1_800_000_000;

    fn sample_peer(
        daemon: &str,
        name: &str,
        reachable: bool,
        controllers: Vec<KnownPeerController>,
    ) -> FederatedDevicePeer {
        FederatedDevicePeer {
            daemon: daemon.into(),
            display_name: name.into(),
            reachable,
            agent_running: reachable,
            readiness: "ready".into(),
            os: "macos".into(),
            form_factor: "desktop".into(),
            roles: vec!["screen_source".into()],
            remembered_edge: Edge::Left,
            error: None,
            draining: false,
            network_path: PeerNetworkPath::DirectLan,
            remediation_hints: Vec::new(),
            sources: Vec::new(),
            known_controllers: controllers,
        }
    }

    fn ctrl(
        key: &str,
        spki: &str,
        label: &str,
        exp: Option<u64>,
        code: &str,
    ) -> KnownPeerController {
        KnownPeerController {
            controller_key_id: key.into(),
            controller_spki_b64: spki.into(),
            label: label.into(),
            lease_expires_at_unix_s: exp,
            verification_code: code.into(),
        }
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
    fn short_key_id_truncates_p256_keys() {
        assert_eq!(short_key_id("p256:0123456789abcdef"), "p256:01234567…");
        assert_eq!(short_key_id("p256:12345678"), "p256:12345678");
    }

    #[test]
    fn discovery_deduplicates_and_filters_granted_pending_and_expired() {
        let mut custody = SeatCustodyState::default();
        // Locally granted (active) -> hidden from discovery
        let _ = custody.grants.insert(
            "p256:aaaa1111bbbb2222".into(),
            DeviceGrant {
                grant_id: Some("sgr_1".into()),
                controller_id: "p256:aaaa1111bbbb2222".into(),
                principal_kind: "device".into(),
                principal_spki_b64: Some("SPKI_A".into()),
                label: "My Phone".into(),
                status: GrantStatus::Unattended(LeaseScope::Personal),
                lease_expires_at_unix_s: Some(NOW + 1000),
            },
        );
        // Locally revoked -> SHOULD appear in discovery again
        let _ = custody.grants.insert(
            "p256:revoked00112233".into(),
            DeviceGrant {
                grant_id: Some("sgr_rev".into()),
                controller_id: "p256:revoked00112233".into(),
                principal_kind: "device".into(),
                principal_spki_b64: Some("SPKI_REV".into()),
                label: "Revoked Tablet".into(),
                status: GrantStatus::Revoked,
                lease_expires_at_unix_s: None,
            },
        );
        // Unexpired pending request -> hidden from discovery
        custody.pending_access_requests.push(PendingAccessRequest {
            controller_key_id: "p256:pend111122223333".into(),
            controller_spki_b64: "SPKI_PEND".into(),
            label: "Pending Phone".into(),
            requested_by_daemon: "dmn_mac".into(),
            requested_by_label: "macbook".into(),
            requested_at_unix_s: (NOW - 60) as i64,
            expires_at_unix_s: (NOW + 3600) as i64,
            controller_signed: true,
            verification_code: "PEND-1234".into(),
        });
        // Expired pending request -> NOT active, so discovery still surfaces it
        custody.pending_access_requests.push(PendingAccessRequest {
            controller_key_id: "p256:exppend11223344".into(),
            controller_spki_b64: "SPKI_EXPPEND".into(),
            label: "Expired Pending".into(),
            requested_by_daemon: "dmn_mac".into(),
            requested_by_label: "macbook".into(),
            requested_at_unix_s: (NOW - 7200) as i64,
            expires_at_unix_s: (NOW - 10) as i64,
            controller_signed: false,
            verification_code: "EXPP-5678".into(),
        });

        let peers = vec![
            sample_peer(
                "dmn_mac",
                "macbook",
                true,
                vec![
                    ctrl(
                        "p256:aaaa1111bbbb2222",
                        "SPKI_A",
                        "My Phone",
                        Some(NOW + 500),
                        "AAAA-1111",
                    ),
                    ctrl(
                        "p256:pend111122223333",
                        "SPKI_PEND",
                        "Pending Phone",
                        Some(NOW + 500),
                        "PEND-1234",
                    ),
                    ctrl(
                        "p256:expired11223344",
                        "SPKI_OLD",
                        "Old Phone",
                        Some(NOW - 1),
                        "OLD1-2345",
                    ),
                    ctrl(
                        "p256:shared1122334455",
                        "SPKI_SH",
                        "",
                        Some(NOW + 500),
                        "SHAR-9999",
                    ),
                    ctrl(
                        "p256:revoked00112233",
                        "SPKI_REV",
                        "Revoked Tablet",
                        None,
                        "REV0-1122",
                    ),
                    ctrl(
                        "p256:exppend11223344",
                        "SPKI_EXPPEND",
                        "Expired Pending",
                        Some(NOW + 10),
                        "EXPP-5678",
                    ),
                ],
            ),
            sample_peer(
                "dmn_linux",
                "workstation",
                true,
                vec![ctrl(
                    "p256:shared1122334455",
                    "SPKI_SH",
                    "iPad Mini",
                    Some(NOW + 900),
                    "SHAR-9999",
                )],
            ),
        ];

        let discovered = collect_discovered_controllers(&custody, &peers, NOW);
        let keys: Vec<&str> = discovered
            .iter()
            .map(|c| c.controller_key_id.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "p256:exppend11223344",
                "p256:revoked00112233",
                "p256:shared1122334455",
            ]
        );
        let shared = discovered
            .iter()
            .find(|c| c.controller_key_id == "p256:shared1122334455")
            .expect("shared");
        assert_eq!(shared.label, "iPad Mini");
        assert_eq!(shared.peer_names, vec!["macbook", "workstation"]);
    }

    #[test]
    fn custody_card_renders_and_dispatches_federated_controls_in_preview() {
        let mut state = AppState::scene_devices();
        let future_s = now_unix_s().saturating_add(7_200);
        let past_i64 = i64::try_from(now_unix_s().saturating_sub(60)).unwrap_or(0);
        let future_i64 = i64::try_from(future_s).unwrap_or(i64::MAX);

        // Local paired phone with SPKI so per-peer matrix renders.
        let _ = state.devices.custody.grants.insert(
            "p256:localphone001122".into(),
            DeviceGrant {
                grant_id: Some("sgr_local_phone".into()),
                controller_id: "p256:localphone001122".into(),
                principal_kind: "device".into(),
                principal_spki_b64: Some("SPKI_LOCAL".into()),
                label: "iPhone 17".into(),
                status: GrantStatus::Unattended(LeaseScope::Personal),
                lease_expires_at_unix_s: Some(future_s),
            },
        );
        // Active (signed + peer-suggested) + expired pending access requests.
        state.devices.custody.pending_access_requests = vec![
            PendingAccessRequest {
                controller_key_id: "p256:reqactive112233".into(),
                controller_spki_b64: "SPKI_REQ".into(),
                label: "Work iPad".into(),
                requested_by_daemon: "01MAYBEPEER0000000000000000".into(),
                requested_by_label: "maybe".into(),
                requested_at_unix_s: past_i64,
                expires_at_unix_s: future_i64,
                controller_signed: true,
                verification_code: "ABCD-2345".into(),
            },
            PendingAccessRequest {
                controller_key_id: "p256:reqsuggested112".into(),
                controller_spki_b64: "SPKI_SUGG".into(),
                label: "Relay Phone".into(),
                requested_by_daemon: "01MAYBEPEER0000000000000000".into(),
                requested_by_label: "maybe".into(),
                requested_at_unix_s: past_i64,
                expires_at_unix_s: future_i64,
                controller_signed: false,
                verification_code: "WXYZ-6789".into(),
            },
            PendingAccessRequest {
                controller_key_id: "p256:reqstale1122334".into(),
                controller_spki_b64: "SPKI_STALE".into(),
                label: "Stale Device".into(),
                requested_by_daemon: "01MAYBEPEER0000000000000000".into(),
                requested_by_label: "maybe".into(),
                requested_at_unix_s: past_i64 - 100,
                expires_at_unix_s: past_i64,
                controller_signed: false,
                verification_code: "STAL-0000".into(),
            },
        ];
        // Peer 0 (`maybe`, reachable): already allows local phone + advertises discovered tablet.
        state.devices.federated_peers[0].known_controllers = vec![
            ctrl(
                "p256:localphone001122",
                "SPKI_LOCAL",
                "iPhone 17",
                Some(future_s),
                "LOCA-1111",
            ),
            ctrl(
                "p256:discovered112233",
                "SPKI_DISC",
                "Travel iPad",
                Some(future_s),
                "DISC-4321",
            ),
        ];
        // Peer 1 (`studio-mac`, reachable, no access for local phone).
        state.devices.federated_peers.push(sample_peer(
            "01STUDIOMAC",
            "studio-mac",
            true,
            Vec::new(),
        ));
        // Peer 2 (`offline-box`, unreachable).
        state.devices.federated_peers.push(sample_peer(
            "01OFFLINEBOX",
            "offline-box",
            false,
            Vec::new(),
        ));

        let mut rt = Runtime::new(state, view, (METRICS.window_w, 3200.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let a11y = crate::ui::a11y_text(&rt.a11y_json());
        assert!(a11y.contains("Access requests"));
        assert!(a11y.contains("Requested from maybe"));
        assert!(a11y.contains("Code: ABCD-2345"));
        assert!(a11y.contains("Key verified · compare code"));
        assert!(a11y.contains("Code: WXYZ-6789"));
        assert!(a11y.contains("Suggested by maybe"));
        assert!(a11y.contains("Devices on your other computers"));
        assert!(a11y.contains("Paired on maybe"));
        assert!(a11y.contains("Code: DISC-4321"));
        assert!(a11y.contains("remote screen and seat access only"));
        assert!(a11y.contains("maybe · Allowed"));
        assert!(a11y.contains("studio-mac · No access"));
        assert!(a11y.contains("offline-box · Offline"));
        assert!(
            rt.find("devices-access-request-p256:reqactive112233")
                .is_some()
        );
        assert!(
            rt.find("devices-access-request-p256:reqsuggested112")
                .is_some()
        );
        assert!(
            rt.find("devices-access-request-p256:reqstale1122334")
                .is_none()
        );

        // Request access on studio-mac for local phone.
        click(
            &mut rt,
            "devices-grant-request-p256:localphone001122-01STUDIOMAC",
        );
        assert!(
            rt.state
                .toast
                .as_deref()
                .is_some_and(|t| t.contains("Requested access on studio-mac for iPhone 17"))
        );

        // Allow signed pending request (90d) and dismiss peer-suggested pending request.
        click(&mut rt, "devices-access-request-allow-p256:reqactive112233");
        assert!(
            rt.state
                .devices
                .custody
                .grants
                .contains_key("p256:reqactive112233")
        );
        assert!(
            rt.find("devices-access-request-p256:reqsuggested112")
                .is_some()
        );
        click(
            &mut rt,
            "devices-access-request-dismiss-p256:reqsuggested112",
        );
        assert!(rt.find("devices-access-requests").is_none());

        // Dismiss a pending access request in preview.
        rt.update(|s, _| {
            s.devices
                .custody
                .pending_access_requests
                .push(PendingAccessRequest {
                    controller_key_id: "p256:reqdismiss11223".into(),
                    controller_spki_b64: "SPKI_DISM".into(),
                    label: "Guest Phone".into(),
                    requested_by_daemon: "01MAYBEPEER0000000000000000".into(),
                    requested_by_label: "maybe".into(),
                    requested_at_unix_s: past_i64,
                    expires_at_unix_s: future_i64,
                    controller_signed: false,
                    verification_code: "DISM-0001".into(),
                });
        });
        rt.frame(0.0);
        assert!(
            rt.find("devices-access-request-dismiss-p256:reqdismiss11223")
                .is_some()
        );
        click(
            &mut rt,
            "devices-access-request-dismiss-p256:reqdismiss11223",
        );
        assert_eq!(rt.state.toast.as_deref(), Some("Dismissed access request"));
        assert!(rt.find("devices-access-requests").is_none());

        // Allow discovered device (view only) — must match live standing_unattended + input:false.
        click(&mut rt, "devices-discovered-view-p256:discovered112233");
        let granted = rt
            .state
            .devices
            .custody
            .grant_for("p256:discovered112233")
            .expect("discovered granted");
        assert_eq!(
            granted.status,
            GrantStatus::UnattendedViewOnly(LeaseScope::Personal)
        );
        assert_eq!(granted.status.label(), "View only · 90 days");
        assert!(granted.lease_expires_at_unix_s.is_some());
        let live_raw = serde_json::json!({
            "locked": false,
            "grants": [{
                "grant_id": "sgr_live_view",
                "principal_kind": "device",
                "principal_id": "p256:discovered112233",
                "principal_spki_b64": "SPKI_DISC",
                "label": "Travel iPad",
                "presence": "standing_unattended",
                "context_kind": "personal",
                "capabilities": { "view": true, "input": false },
                "active": true,
                "lease_expires_at_unix_s": granted.lease_expires_at_unix_s,
            }]
        })
        .to_string();
        let live =
            crate::seat_custody::decode_seat_list_json(&live_raw).expect("decode live view grant");
        let live_grant = live
            .grants
            .get("p256:discovered112233")
            .expect("live grant present");
        assert_eq!(granted.status, live_grant.status);
        assert_eq!(granted.status.label(), live_grant.status.label());
        assert!(rt.a11y_json().contains("View only · 90 days"));
        assert!(rt.find("devices-discovered-controllers").is_none());
    }
}

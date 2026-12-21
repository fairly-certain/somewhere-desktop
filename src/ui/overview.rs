//! Actionable Overview launchpad: quick machine actions, one-click VPN control, and pending approvals.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider};

use crate::format::{format_count, format_status_pill};
use crate::ingress::{is_direct_open_access, open_validated_url};
use crate::model::MachineInfo;
use crate::state::{AppState, MachineDetailTab, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::overview_attention::attention_card;
use crate::ui::shared::{card, neutral_badge, status_pill};
use crate::ui::{decisions, icons, onboarding};

/// Narrowest the VPN and activity cards get before they stack.
const OVERVIEW_CARD_MIN_W: f32 = 320.0;
/// Width a machine's name column claims before its status and actions wrap below it.
const QUICK_ROW_INFO_BASIS: f32 = 200.0;

fn machine_quick_row(state: &AppState, m: &MachineInfo, live: bool, p: Paint) -> El {
    let activity = state.machine_activity(m);
    let busy = activity.is_some();
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let pill = if !live {
        neutral_badge("Cached", p)
    } else if !reachable {
        status_pill("Unreachable", p.warning_colors(), p)
    } else if let Some(act) = &activity {
        let colors = if act.needs_approval {
            p.warning_colors()
        } else {
            p.info_colors()
        };
        status_pill(&act.pill, colors, p)
    } else if m.is_running() {
        status_pill(&format_status_pill(&m.observed), p.success_colors(), p)
    } else {
        neutral_badge(&format_status_pill(&m.observed), p)
    };

    let unique_key = m.unique_key();
    let target_open = unique_key.clone();
    let key_toggle = unique_key.clone();
    let target_toggle = m.machine.clone();
    let instance_toggle = m.provider_instance.clone();
    let is_running = m.is_running();
    let ambiguous = state.machine_ambiguous_for_local_intent(m);
    let actionable = live && reachable && !busy && !ambiguous;
    let is_local = m.is_local_owner(state.self_daemon_id());
    let host_label = if is_local {
        m.host.clone()
    } else {
        state.peer_display_name(&m.owner)
    };

    let quick_btn = if is_running {
        if let Some(ep) = state.primary_open_endpoint(m) {
            let needs_resolve = !is_direct_open_access(&ep.access);
            let ep_label = format!("Open {}", ep.label);
            let ep_url = ep.url;
            let ep_port = ep.port;
            let mk_res = unique_key.clone();
            let m_res = m.machine.clone();
            let inst_res = Some(m.provider_instance.clone());
            if needs_resolve {
                Button::new(ep_label)
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::EXTERNAL)
                    .disabled(!live || !reachable || ambiguous)
                    .on_press(move |s: &mut AppState| {
                        s.resolve_preview_url(
                            mk_res.clone(),
                            m_res.clone(),
                            ep_port,
                            inst_res.clone(),
                            true,
                        );
                    })
                    .build(p.k)
                    .key(format!("overview-machine-url-{unique_key}"))
            } else {
                Button::new(ep_label)
                    .variant(ButtonVariant::Neutral)
                    .icon(&icons::EXTERNAL)
                    .disabled(!live || !reachable)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        open_validated_url(s, tx, &ep_url);
                    })
                    .build(p.k)
                    .key(format!("overview-machine-url-{unique_key}"))
            }
        } else {
            let m_ports = unique_key.clone();
            Button::new("Ports")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::EXTERNAL)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.selected_machine = Some(m_ports.clone());
                    s.machine_tab = MachineDetailTab::Access;
                    s.set_section(Section::Machines, tx);
                })
                .build(p.k)
                .key(format!("overview-machine-ports-{unique_key}"))
        }
    } else {
        Button::new("Start")
            .variant(ButtonVariant::Contrast)
            .icon(&icons::PLAY)
            .disabled(!actionable)
            .on_press(move |s: &mut AppState| {
                let mut payload = serde_json::json!({ "machine": target_toggle });
                if !instance_toggle.is_empty() {
                    payload["instance"] = serde_json::Value::String(instance_toggle.clone());
                }
                s.submit_intent(
                    sw_names::MACHINE_START_V1,
                    payload.to_string(),
                    format!("Start {target_toggle}"),
                    Some(key_toggle.clone()),
                    None,
                );
            })
            .build(p.k)
            .key(format!("overview-machine-start-{unique_key}"))
    };

    let mut subtitle = format!("{} · {}", m.provider, host_label);
    if let Some(act) = &activity {
        subtitle.push_str(" · ");
        subtitle.push_str(&act.detail);
    }
    let row_el = row()
        .role("group")
        .label(format!("{} on {host_label}", m.name))
        .w_full()
        .min_w(0.0)
        .min_h(METRICS.row_h)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            // A fixed basis, not the text's full width, decides when actions wrap below.
            col()
                .w(QUICK_ROW_INFO_BASIS)
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(&m.name).font(p.k.ty.mono).color(p.text()).truncate())
                .child(
                    text(subtitle)
                        .font(p.k.ty.small)
                        .color(p.muted())
                        .truncate(),
                ),
        );
    // Status and actions stay together and drop below the name when the row is narrow.
    let mut trailing = row()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm);
    if state.workspace_filter.is_none() {
        trailing = trailing.child(neutral_badge(m.context_label(), p));
    }
    let manage_label = format!("Manage {}", m.name);
    row_el.child(
        trailing.child(pill).child(quick_btn).child(
            Button::new("Manage")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.selected_machine = Some(target_open.clone());
                    s.machine_tab = MachineDetailTab::Controls;
                    s.set_section(Section::Machines, tx);
                })
                .build(p.k)
                .key(format!("overview-machine-manage-{unique_key}"))
                .label(manage_label),
        ),
    )
}

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);

    if let Some(banner) = decisions::urgent_banner(state, p) {
        root = root.child(banner);
    }
    if let Some(attention) = attention_card(state, p) {
        root = root.child(attention);
    }

    if live && state.network_setup.offer() && state.devices.federated_peers.is_empty() {
        root = root.child(super::network_setup::offer(state, true, p));
    }

    // Hero 1: Actionable Machines launchpad card (full fleet by default, or scoped by header filter).
    let shortlist = state.overview_machines();
    let shortlist_running = shortlist.iter().filter(|m| m.is_running()).count();
    let machines_title = match (live, state.workspace_filter.as_deref()) {
        (true, Some(ws)) => format!(
            "Machines · {ws} ({} of {} · {shortlist_running} running)",
            shortlist.len(),
            state.machines.len()
        ),
        (false, Some(ws)) => format!(
            "Machines · {ws} (last known: {} of {} · {shortlist_running} running)",
            shortlist.len(),
            state.machines.len()
        ),
        (true, None) => format!(
            "Machines ({}/{} running)",
            state.running_machine_count(),
            state.machines.len()
        ),
        (false, None) => format!(
            "Machines (last known: {}/{} running)",
            state.running_machine_count(),
            state.machines.len()
        ),
    };
    let mut machines_card = card(p).child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                text(machines_title)
                    .font(p.card_title())
                    .color(p.text())
                    .role("heading")
                    .level(2)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new(if state.refreshing {
                    "Refreshing…"
                } else {
                    "Refresh"
                })
                .variant(ButtonVariant::Neutral)
                .icon(&icons::REFRESH)
                .disabled(state.refreshing)
                .on_press(|s: &mut AppState| s.refresh_all())
                .build(p.k)
                .key("overview-refresh"),
            )
            .child(
                Button::new("All machines")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(Section::Machines, tx))
                    .build(p.k)
                    .key("overview-open-machines"),
            ),
    );
    machines_card = machines_card.child(Divider::horizontal().build(p.k));

    if state.initial_load_pending && state.machines.is_empty() {
        machines_card = machines_card.child(
            text("Loading machines from daemon…")
                .font(p.k.ty.ui)
                .color(p.muted()),
        );
    } else if state.machines.is_empty() && state.providers.is_empty() && live {
        machines_card = machines_card.child(onboarding::zero_provider_bootstrap_card(
            state, "overview", p,
        ));
    } else if state.machines.is_empty() {
        machines_card = machines_card.child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("No machines yet.")
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .grow(1.0),
                )
                .child(
                    Button::new("Create machine")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::PLUS)
                        .disabled(!live)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.show_create_machine = true;
                            s.set_section(Section::Machines, tx);
                        })
                        .build(p.k)
                        .key("overview-create-machine"),
                ),
        );
    } else if shortlist.is_empty() {
        let ws_label = state
            .workspace_filter
            .as_deref()
            .unwrap_or("this workspace");
        machines_card = machines_card.child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(format!("No machines in {ws_label}."))
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .grow(1.0),
                )
                .child(
                    Button::new("Show all workspaces")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.set_workspace_filter(None))
                        .build(p.k)
                        .key("overview-workspace-reset"),
                ),
        );
    } else {
        for m in shortlist.iter().take(4) {
            machines_card = machines_card.child(machine_quick_row(state, m, live, p));
        }
        if shortlist.len() > 4 {
            machines_card = machines_card.child(
                text(format!(
                    "Showing 4 of {} machines — open All machines for the full fleet.",
                    shortlist.len()
                ))
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
            );
        }
    }

    // Hero 2: Side-by-side Multi-VPN quick toggle + Operations / Activity card.
    let vpn_busy = state.vpn_activity().is_some();
    let connected_profiles = state
        .vpn_profiles
        .iter()
        .filter(|pr| pr.is_connected())
        .count();
    let any_profile_attention = state.vpn_profiles.iter().any(|pr| pr.needs_attention());
    let any_profile_recovering = state.vpn_profiles.iter().any(|pr| pr.is_recovering());
    let any_profile_attaching = state.vpn_profiles.iter().any(|pr| pr.is_attaching());
    let primary_profile = state
        .vpn_profiles
        .iter()
        .find(|pr| pr.default)
        .or_else(|| state.vpn_profiles.first());
    let vpn_pill = if !live {
        neutral_badge("Cached", p)
    } else if state.pending_code_decision().is_some() {
        status_pill("Needs code", p.warning_colors(), p)
    } else if connected_profiles > 0 && any_profile_attention {
        status_pill("Needs attention", p.warning_colors(), p)
    } else if connected_profiles > 0 && any_profile_recovering {
        status_pill("Reconnecting…", p.info_colors(), p)
    } else if connected_profiles > 0 && any_profile_attaching {
        status_pill("Attaching…", p.info_colors(), p)
    } else if connected_profiles > 0 {
        status_pill("Connected", p.success_colors(), p)
    } else {
        neutral_badge("Off", p)
    };

    let vpn_summary = if !state.vpn_profiles.is_empty() {
        let gw_note = if state.vpn_gateway.placement == "off" {
            "Tailscale sharing off"
        } else if state.vpn_gateway.healthy {
            "Tailscale sharing healthy"
        } else {
            "Tailscale sharing needs attention"
        };
        format!(
            "{}/{} VPN connections active · {gw_note}",
            connected_profiles,
            state.vpn_profiles.len(),
        )
    } else {
        "No VPN profiles configured yet. Import an OpenVPN or WireGuard config in VPN.".into()
    };

    let vpn_action_btn = if state.pending_code_decision().is_some() {
        Button::new("Enter MFA code")
            .variant(ButtonVariant::Contrast)
            .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(Section::Vpn, tx))
            .build(p.k)
            .key("overview-vpn-code")
    } else if let Some(prof) = primary_profile {
        let id = prof.id.clone();
        if prof.is_connected() {
            Button::new(if vpn_busy { "Working…" } else { "Disconnect" })
                .variant(ButtonVariant::Neutral)
                .disabled(!live || vpn_busy)
                .on_press(move |s: &mut AppState| s.submit_vpn_profile_disconnect(&id))
                .build(p.k)
                .key("overview-vpn-disconnect")
        } else {
            Button::new(if vpn_busy {
                "Connecting…"
            } else {
                "Connect VPN"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(!live || vpn_busy)
            .on_press(move |s: &mut AppState| s.submit_vpn_profile_connect(&id))
            .build(p.k)
            .key("overview-vpn-connect")
        }
    } else {
        Button::new("Import VPN")
            .variant(ButtonVariant::Contrast)
            .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(Section::Vpn, tx))
            .build(p.k)
            .key("overview-vpn-import")
    };

    let vpn_card = card(p)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("VPN")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(2)
                        .grow(1.0),
                )
                .child(vpn_pill),
        )
        .child(Divider::horizontal().build(p.k))
        .child(
            text(vpn_summary)
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(vpn_action_btn)
                .child(
                    Button::new("Manage VPN")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(Section::Vpn, tx))
                        .build(p.k)
                        .key("overview-open-vpn"),
                ),
        );

    let scoped_ops = state.filtered_operations();
    let active_fwds = scoped_ops
        .iter()
        .filter(|o| o.capability == sw_names::MACHINE_FORWARD_V1 && !o.terminal)
        .count();
    let active_ops = scoped_ops.iter().filter(|o| !o.terminal).count();

    let activity_summary = format!(
        "{}{} · {} · {}",
        if live { "" } else { "Last known: " },
        format_count(
            state.decisions.len() as u64,
            "action required",
            "actions required"
        ),
        format_count(active_ops as u64, "active operation", "active operations"),
        format_count(
            active_fwds as u64,
            "active port forward",
            "active port forwards"
        ),
    );
    let mut activity_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Activity & approvals")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    if !live {
        activity_header = activity_header.child(neutral_badge("Cached", p));
    }
    activity_header = activity_header.child(
        Button::new("Open")
            .variant(ButtonVariant::Outline)
            .on_press(|s: &mut AppState, tx: &mut Tx| s.set_section(Section::Operations, tx))
            .build(p.k)
            .key("overview-open-operations"),
    );

    let activity_card = card(p)
        .child(activity_header)
        .child(Divider::horizontal().build(p.k))
        .child(
            text(activity_summary)
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text(format!(
                        "Desktop auto-approve: {}",
                        state.auto_approve.badge_label()
                    ))
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    Button::new("Settings")
                        .variant(ButtonVariant::Neutral)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.set_section(Section::Settings, tx);
                        })
                        .build(p.k)
                        .key("overview-open-settings"),
                ),
        );

    // Side by side when there is room; stacked near the minimum window width.
    let lower_row = col()
        .key("overview-lower")
        .w_full()
        .min_w(0.0)
        .auto_fit_columns(OVERVIEW_CARD_MIN_W)
        .gap(METRICS.gap_md)
        .child(vpn_card.min_w(0.0))
        .child(activity_card.min_w(0.0));

    root.child(machines_card).child(lower_row)
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn a11y_json(state: AppState) -> String {
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.a11y_json()
    }

    #[test]
    fn overview_vpn_pill_shows_needs_attention_for_degraded_connected_profile() {
        let mut state = AppState {
            section: Section::Overview,
            ..AppState::scene_vpn()
        };
        if let Some(prof) = state.vpn_profiles.first_mut() {
            prof.state = "connected".into();
            prof.routing_mode = "split_gateway".into();
            prof.domains = vec!["corp.example".into()];
            prof.local_routing_state = Some("degraded".into());
            prof.local_routing_problem = Some("local DNS unresponsive".into());
        }
        let json = a11y_json(state);
        assert!(json.contains("\"Needs attention\""), "{json}");
        assert!(json.contains("\"Disconnect\""), "{json}");
        assert!(!json.contains("\"Connected\""), "{json}");
    }

    #[test]
    fn overview_vpn_pill_honours_recovering_and_captive_portal() {
        let mut state = AppState {
            section: Section::Overview,
            ..AppState::scene_vpn()
        };
        if let Some(prof) = state.vpn_profiles.first_mut() {
            prof.state = "connected".into();
            prof.routing_mode = "split_gateway".into();
            prof.domains = vec!["corp.example".into()];
            prof.local_routing_state = Some("recovering".into());
            prof.local_routing_problem = None;
        }
        let json = a11y_json(state.clone());
        assert!(json.contains("\"Reconnecting…\""), "{json}");
        assert!(!json.contains("\"Connected\""), "{json}");

        state.vpn_profiles[0].local_routing_state = Some("captive_portal".into());
        let json = a11y_json(state);
        assert!(json.contains("\"Needs attention\""), "{json}");
        assert!(!json.contains("\"Connected\""), "{json}");
    }
}

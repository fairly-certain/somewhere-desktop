//! Machine detail header, create-machine drawer, and lifecycle controls tab.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::format::{format_status_pill, is_destructive_capability};
use crate::model::{DecisionItem, MachineActivity, MachineInfo};
use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{
    activity_strip, card, field_group, kv_row, neutral_badge, status_pill, warning_banner,
};
use crate::ui::{decisions, icons, onboarding};

fn submit_create_machine(s: &mut AppState) {
    let name = s.create_machine_name.text.trim().to_owned();
    if name.is_empty() {
        s.set_error("Enter a machine name to create.");
        return;
    }
    let instance = s.create_machine_provider.text.trim().to_owned();
    let mut payload = serde_json::json!({ "machine": name });
    if !instance.is_empty() {
        payload["instance"] = serde_json::Value::String(instance.clone());
    }
    let track_target = if !name.contains('/') && !instance.is_empty() {
        format!("{instance}/{name}")
    } else {
        name.clone()
    };
    s.create_machine_name = rune::TextEdit::default();
    s.show_create_machine = false;
    s.submit_intent(
        sw_names::MACHINE_CREATE_V1,
        payload.to_string(),
        format!("Create {name}"),
        Some(track_target),
        None,
    );
}

pub(crate) fn create_machine_drawer(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    if live && !state.initial_load_pending && state.providers.is_empty() {
        return onboarding::zero_provider_bootstrap_card(state, "create-drawer", p);
    }
    let mut box_el = card(p)
        .key("create-machine-form")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Create machine")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .grow(1.0),
                )
                .child(neutral_badge(
                    &format!("Workspace: {}", state.effective_create_workspace()),
                    p,
                )),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Machine name",
                        TextInput::new(&state.create_machine_name)
                            .label("Machine name")
                            .placeholder("e.g. dev-box or ticket-123")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.create_machine_name)
                            .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_create_machine(s))
                            .build(p.k)
                            .key("create-machine-name")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(field_group(
                    "Provider (optional)",
                    TextInput::new(&state.create_machine_provider)
                        .label("Provider instance")
                        .placeholder("auto")
                        .width(Some(190.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.create_machine_provider)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_create_machine(s))
                        .build(p.k)
                        .key("create-machine-provider"),
                    p,
                ))
                .child(
                    Button::new("Create")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::PLUS)
                        .disabled(!live)
                        .on_press(submit_create_machine)
                        .build(p.k)
                        .key("create-machine-submit"),
                ),
        );

    if !state.providers.is_empty() {
        let self_id = state.self_daemon_id();
        let mut has_remote_provider = false;
        let mut chips = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_xs)
            .child(text("Quick pick:").font(p.k.ty.small).color(p.muted()));
        for prov in state.providers.iter().take(8) {
            let inst = prov.instance.clone();
            let reachable = state.is_peer_reachable(&prov.owner, prov.reachable);
            let is_local = prov.is_local_owner(self_id);
            let active = is_local && state.create_machine_provider.text.trim() == inst;
            let mut label = if is_local {
                format!("{} ({} · {})", prov.instance, prov.kind, prov.cost_label)
            } else {
                has_remote_provider = true;
                format!(
                    "{} · {} ({} · remote host)",
                    prov.instance,
                    state.peer_display_name(&prov.owner),
                    prov.kind
                )
            };
            if !reachable {
                label.push_str(" · offline");
            }
            chips = chips.child(
                Button::new(label)
                    .variant(if active {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    })
                    .disabled(!is_local || !reachable)
                    .on_press(move |s: &mut AppState| {
                        if is_local {
                            s.create_machine_provider.text = inst.clone();
                        }
                    })
                    .build(p.k)
                    .key(format!("create-provider-chip-{}", prov.key)),
            );
        }
        box_el = box_el.child(chips);
        if has_remote_provider {
            box_el = box_el.child(
                text("Remote host providers are read-only here — create machines directly on that host.")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            );
        }
    }

    box_el
}

fn machine_args_json(m: &MachineInfo, include_generation: bool) -> String {
    let mut payload = serde_json::json!({ "machine": m.machine });
    if !m.provider_instance.is_empty() {
        payload["instance"] = serde_json::Value::String(m.provider_instance.clone());
    }
    if include_generation && m.generation > 0 {
        payload["resource_generation"] = serde_json::json!(m.generation);
    }
    payload.to_string()
}

pub(crate) fn selected_machine_header(
    state: &AppState,
    m: &MachineInfo,
    activity: Option<&MachineActivity>,
    live: bool,
    p: Paint,
) -> El {
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let is_local = m.is_local_owner(state.self_daemon_id());
    let peer_name = state.peer_display_name(&m.owner);
    let host_label = if is_local {
        m.host.as_str()
    } else {
        peer_name.as_str()
    };
    let pill = if !live {
        neutral_badge("Cached", p)
    } else if !reachable {
        status_pill("Unreachable", p.warning_colors(), p)
    } else if let Some(act) = activity {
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

    let mut header = row()
        .key("machine-detail-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(&m.name)
                        .font(p.detail_title())
                        .color(p.text())
                        .role("heading")
                        .level(2),
                )
                .child(
                    text(if m.is_folder() {
                        format!(
                            "Folder · {} · {}",
                            m.display_folder_root().as_deref().unwrap_or(host_label),
                            m.platform
                        )
                    } else {
                        format!("{} · {} · {}", m.provider, host_label, m.platform)
                    })
                    .font(p.k.ty.small)
                    .color(p.muted()),
                ),
        );

    if !is_local {
        header = header.child(neutral_badge(&peer_name, p));
    }
    header = header.child(neutral_badge(m.context_label(), p));
    if let Some(ticket) = &m.ticket {
        header = header.child(neutral_badge(ticket, p));
    }
    header.child(pill)
}

pub(crate) fn controls_tab(
    state: &AppState,
    m: &MachineInfo,
    activity: Option<&MachineActivity>,
    machine_decisions: &[&DecisionItem],
    p: Paint,
) -> El {
    let live = state.is_live();
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let ambiguous = state.machine_ambiguous_for_local_intent(m);
    let actionable = live && reachable && !ambiguous;
    let busy = activity.is_some();
    let is_starting = activity.is_some_and(|a| a.capability == sw_names::MACHINE_START_V1);
    let is_stopping = activity.is_some_and(|a| a.capability == sw_names::MACHINE_STOP_V1);
    let unique_key = m.unique_key();
    let key_start = unique_key.clone();
    let target_start = m.machine.clone();
    let start_args = machine_args_json(m, false);
    let key_stop = unique_key.clone();
    let target_stop = m.machine.clone();
    let stop_args = machine_args_json(m, true);
    let key_refresh = unique_key.clone();
    let target_refresh = m.machine.clone();
    let refresh_args = machine_args_json(m, false);
    let key_prov = unique_key.clone();
    let target_prov = m.machine.clone();
    let prov_args = machine_args_json(m, false);
    let key_ckpt = unique_key.clone();
    let target_ckpt = m.machine.clone();
    let ckpt_args = machine_args_json(m, false);
    let key_rev = unique_key.clone();
    let target_rev = m.machine.clone();
    let rev_args = machine_args_json(m, false);
    let key_del = unique_key.clone();

    let peer_name = state.peer_display_name(&m.owner);
    if m.is_folder() {
        let remove_key = unique_key;
        let folder_path = m.display_folder_root().unwrap_or_else(|| m.machine.clone());
        let mut folder_card = card(p)
            .key("folder-controls-card")
            .child(
                text("Folder")
                    .font(p.card_title())
                    .color(p.text())
                    .role("heading")
                    .level(3),
            )
            .child(Divider::horizontal().build(p.k));
        if !reachable {
            folder_card = folder_card.child(warning_banner(
                "machine-unreachable-banner",
                &format!(
                    "Peer {peer_name} ({}) is currently unreachable (freshness: {}). Controls are disabled until this peer reconnects.",
                    m.host, m.owner_freshness
                ),
                p,
            ));
        } else if ambiguous {
            folder_card = folder_card.child(warning_banner(
                "machine-ambiguous-banner",
                &state.ambiguous_remote_machine_notice(m),
                p,
            ));
        }
        folder_card = folder_card
            .child(kv_row("Path", &folder_path, p))
            .child(kv_row("Host", &format!("{peer_name} · {}", m.platform), p))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(METRICS.gap_sm)
                    .child(
                        text("Files stay on disk. Processes Somewhere started here will stop.")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        Button::new("Remove folder…")
                            .variant(ButtonVariant::Danger)
                            .icon(&icons::TRASH)
                            .disabled(!actionable || busy)
                            .on_press(move |s: &mut AppState| {
                                s.confirm_action =
                                    Some(ConfirmAction::RemoveFolder(remove_key.clone()));
                            })
                            .build(p.k)
                            .key("folder-action-remove"),
                    ),
            );
        let mut body = col()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_md)
            .child(folder_card);
        for dec in machine_decisions {
            body = body.child(decisions::decision_card(state, dec, p));
        }
        return body;
    }

    let primary_row = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            Button::new(if is_starting { "Starting…" } else { "Start" })
                .variant(if !m.is_running() && !busy {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .icon(&icons::PLAY)
                .disabled(!actionable || busy || m.is_running())
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_START_V1,
                        start_args.clone(),
                        format!("Start {target_start}"),
                        Some(key_start.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-start"),
        )
        .child(
            Button::new(if is_stopping { "Stopping…" } else { "Stop" })
                .variant(if m.is_running() && !busy {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .icon(&icons::STOP)
                .disabled(!actionable || busy || !m.is_running())
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_STOP_V1,
                        stop_args.clone(),
                        format!("Stop {target_stop}"),
                        Some(key_stop.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-stop"),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Neutral)
                .icon(&icons::REFRESH)
                .disabled(!actionable || busy)
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_REFRESH_V1,
                        refresh_args.clone(),
                        format!("Refresh {target_refresh}"),
                        Some(key_refresh.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-refresh"),
        )
        .child(
            Button::new("Provision")
                .variant(ButtonVariant::Neutral)
                .disabled(!actionable || busy)
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_PROVISION_V1,
                        prov_args.clone(),
                        format!("Provision {target_prov}"),
                        Some(key_prov.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-provision"),
        );

    let secondary_row = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            Button::new("Checkpoint")
                .variant(ButtonVariant::Outline)
                .disabled(!actionable || busy)
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_CHECKPOINT_V1,
                        ckpt_args.clone(),
                        format!("Checkpoint {target_ckpt}"),
                        Some(key_ckpt.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-checkpoint"),
        )
        .child(
            Button::new("Revert")
                .variant(if is_destructive_capability(sw_names::MACHINE_REVERT_V1) {
                    ButtonVariant::Warning
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!actionable || busy)
                .on_press(move |s: &mut AppState| {
                    s.submit_intent(
                        sw_names::MACHINE_REVERT_V1,
                        rev_args.clone(),
                        format!("Revert {target_rev}"),
                        Some(key_rev.clone()),
                        None,
                    );
                })
                .build(p.k)
                .key("machine-action-revert"),
        )
        .child(spacer())
        .child(
            Button::new("Delete…")
                .variant(ButtonVariant::Danger)
                .icon(&icons::TRASH)
                .disabled(!actionable || busy)
                .on_press(move |s: &mut AppState| {
                    s.confirm_action = Some(ConfirmAction::DeleteMachine(key_del.clone()));
                })
                .build(p.k)
                .key("machine-action-delete"),
        );

    let mut controls_card = card(p)
        .child(
            text("Lifecycle controls")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3),
        )
        .child(Divider::horizontal().build(p.k));

    if !reachable {
        let msg = if let Some(warn) = state.coverage_warning_for(m) {
            if warn.detail.starts_with("Syncing catalogue")
                || warn.detail.starts_with("Refreshing catalogue")
            {
                format!(
                    "Connected to {peer_name} ({}). {} Controls re-enable once synchronisation completes.",
                    m.host, warn.detail
                )
            } else if warn.detail.starts_with("Replication blocked") {
                format!(
                    "Peer {peer_name} ({}) replication is blocked: {} Controls are disabled until replication recovers.",
                    m.host, warn.detail
                )
            } else {
                format!(
                    "Peer {peer_name} ({}) is {}: {} Controls are disabled until this peer reconnects.",
                    m.host, warn.status, warn.detail
                )
            }
        } else {
            format!(
                "Peer {peer_name} ({}) is currently unreachable (freshness: {}). Showing last known row; controls are disabled until this peer reconnects.",
                m.host, m.owner_freshness
            )
        };
        controls_card = controls_card.child(warning_banner("machine-unreachable-banner", &msg, p));
    } else if ambiguous {
        let msg = state.ambiguous_remote_machine_notice(m);
        controls_card = controls_card.child(warning_banner("machine-ambiguous-banner", &msg, p));
    }

    controls_card = controls_card.child(primary_row).child(secondary_row);

    if let Some(act) = activity {
        let cancel = if act.cancel_requested {
            None
        } else {
            act.operation_id
                .clone()
                .map(|id| (id, "machine-activity-cancel"))
        };
        controls_card = controls_card.child(activity_strip(
            "machine-activity-strip",
            &act.pill,
            &act.detail,
            act.needs_approval,
            cancel,
            live,
            p,
        ));
    }

    let mut details_card = card(p)
        .child(
            text("Machine details")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3),
        )
        .child(Divider::horizontal().build(p.k))
        .child(kv_row("Target", &m.machine, p))
        .child(kv_row(
            "Provider / instance",
            &format!("{} ({})", m.provider, m.provider_instance),
            p,
        ))
        .child(kv_row(
            "Host / platform",
            &format!("{} · {}", m.host, m.platform),
            p,
        ))
        .child(kv_row(
            "Owner / freshness",
            &format!("{peer_name} · {}", m.owner_freshness),
            p,
        ))
        .child(kv_row("Generation", &format!("gen {}", m.generation), p));
    if let Some(ticket) = &m.ticket {
        details_card = details_card.child(kv_row("Ticket", ticket, p));
    }

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(controls_card);
    for dec in machine_decisions {
        body = body.child(decisions::decision_card(state, dec, p));
    }
    body.child(details_card)
}

//! Machines pane: searchable master-detail split view with independent scroll panes.

use std::collections::BTreeMap;

use rune::{El, Key, KeyEvent, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, SegmentedControl, TextInput};

use crate::format::format_status_pill;
use crate::model::{MachineActivity, MachineInfo};
use crate::state::{AppState, MachineDetailTab};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{
    card, field_group, neutral_badge, readiness_card, scroll_pane, selection_bar, status_pill,
    warning_banner,
};
use crate::ui::{
    decisions, icons, machine_controls, machine_ingress, machine_logs, machine_tabs, onboarding,
};

fn machine_list_row(
    state: &AppState,
    m: &MachineInfo,
    activity: Option<&MachineActivity>,
    selected: bool,
    live: bool,
    p: Paint,
) -> El {
    let fill = if selected {
        p.bg_elevated()
    } else {
        p.bg_subtle()
    };
    let border = if selected {
        p.border_strong()
    } else {
        p.border()
    };
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let state_pill = if !live {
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
    let unique_key = m.unique_key();
    let target = unique_key.clone();
    let is_local = m.is_local_owner(state.self_daemon_id());
    let host_label = if is_local {
        m.host.clone()
    } else {
        state.peer_display_name(&m.owner)
    };
    let mut meta = if m.is_folder() {
        format!(
            "Folder · {} · {}",
            m.display_folder_root().as_deref().unwrap_or(&host_label),
            m.platform
        )
    } else {
        format!("{} · {}", m.provider, host_label)
    };
    if !reachable {
        meta.push_str(" · unreachable");
    } else if m.is_stale() {
        meta.push_str(" · stale");
    }
    if let Some(act) = activity {
        meta.push_str(" · ");
        meta.push_str(&act.pill);
    }

    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(&m.name).font(p.k.ty.mono).color(p.text()).truncate())
        .child(text(meta).font(p.k.ty.small).color(p.muted()).truncate());
    let mut label = format!("Select machine {} on {}", m.name, host_label);
    if let Some(badge) = super::machine_emulators::badge(m) {
        label.push_str(&format!(", {badge}"));
        info = info.child(
            row().child(neutral_badge(&badge, p).key(format!("emulator-badge-{unique_key}"))),
        );
    }
    row()
        .key(format!("machine-row-{unique_key}"))
        .role("button")
        .label(label)
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 1.0, p.focus_ring())
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(fill)
        .hover_fill(p.bg_elevated())
        .border(1.0, border)
        .on_press(move |s: &mut AppState| {
            s.selected_machine = Some(target.clone());
            s.selected_attached_port = None;
            s.check_emulator();
            s.interactive_emulator = None;
            if s.current_machine().is_some_and(|m| !m.emulators.is_empty()) {
                s.machine_tab = MachineDetailTab::Access;
            }
            s.confirm_action = None;
        })
        .on_key(
            |s: &mut AppState, ev: &KeyEvent, _tx: &mut Tx| match ev.key {
                Key::Up => {
                    s.select_adjacent_machine(-1);
                    true
                }
                Key::Down => {
                    s.select_adjacent_machine(1);
                    true
                }
                _ => false,
            },
        )
        .child(selection_bar(selected, p))
        .child(info)
        .child(state_pill)
}

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let filtered = state.filtered_machines();
    let filtered_running = filtered.iter().filter(|m| m.is_running()).count();
    let has_local_filter =
        !state.machine_search_input.text.trim().is_empty() || state.machine_filter_running_only;
    let toolbar_title = match state.workspace_filter.as_deref() {
        Some(ws) => format!(
            "{} of {} machines · {ws} ({filtered_running} running)",
            filtered.len(),
            state.machines.len()
        ),
        None if has_local_filter => format!(
            "{} of {} machines ({filtered_running} running)",
            filtered.len(),
            state.machines.len()
        ),
        None => format!(
            "{} machines ({} running)",
            state.machines.len(),
            state.running_machine_count()
        ),
    };

    let mut root = col()
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .gap(METRICS.gap_md);

    let (folder_btn, port_btn) = machine_ingress::attach::lane_toolbar_buttons(state, live, p);
    let toolbar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(toolbar_title)
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(folder_btn)
        .child(port_btn)
        .child(
            Button::new(if state.show_create_machine {
                "Close"
            } else {
                "New machine"
            })
            .variant(ButtonVariant::Neutral)
            .icon(if state.show_create_machine {
                &icons::CLOSE
            } else {
                &icons::PLUS
            })
            .disabled(!live)
            .on_press(|s: &mut AppState| {
                let open = !s.show_create_machine;
                s.show_create_machine = open;
                if open {
                    s.lane_forms.add_folder.open = false;
                    s.lane_forms.attach_port.open = false;
                }
            })
            .build(p.k)
            .key("machines-toggle-create"),
        )
        .child(
            Button::new("Refresh inventory")
                .variant(ButtonVariant::Outline)
                .icon(&icons::REFRESH)
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    s.submit_intent(
                        sw_names::INVENTORY_OBSERVE_V1,
                        "{}".into(),
                        "Refresh fleet inventory",
                        None,
                        None,
                    );
                })
                .build(p.k)
                .key("machines-refresh-inventory"),
        );

    root = root.child(toolbar);
    if state.show_create_machine {
        root = root.child(machine_controls::create_machine_drawer(state, p));
    } else if state.lane_forms.add_folder.open {
        root = root.child(machine_ingress::attach::add_folder_drawer(state, p));
    } else if state.lane_forms.attach_port.open {
        root = root.child(machine_ingress::attach::attach_port_drawer(state, p));
    }

    let filter_controls = col()
        .w_full()
        .gap(METRICS.gap_xs)
        .child(field_group(
            "Search machines",
            TextInput::new(&state.machine_search_input)
                .label("Search machines")
                .placeholder("Name, workspace, ticket, or host…")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.machine_search_input)
                .build(p.k)
                .key("machines-search-input")
                .w_full(),
            p,
        ))
        .child(
            SegmentedControl::new(
                &["All", "Running"],
                Some(usize::from(state.machine_filter_running_only)),
            )
            .label("Filter machines by status")
            .width(None)
            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                s.machine_filter_running_only = idx == 1;
            })
            .build(p.k)
            .key("machines-status-filter"),
        );

    let selected_in_filtered = state.selected_machine.as_deref().is_some_and(|sel| {
        filtered
            .iter()
            .any(|m| m.unique_key() == sel || m.machine == sel)
    });
    let mut rows_col = col().key("machines-list").w_full().gap(METRICS.gap_xs);
    if state.initial_load_pending && state.machines.is_empty() {
        rows_col = rows_col.child(
            card(p).child(
                text("Loading machines from daemon…")
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            ),
        );
    } else if state.machines.is_empty() && state.providers.is_empty() && live {
        rows_col = rows_col.child(
            card(p).child(
                text("No compute runtime enabled yet. Enable a local runtime on the right to start creating machines.")
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            ),
        );
    } else if state.machines.is_empty() {
        rows_col = rows_col.child(
            card(p).child(
                col()
                    .gap(METRICS.gap_sm)
                    .child(
                        text("No machines yet.")
                            .font(p.k.ty.ui)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        Button::new("New machine")
                            .variant(ButtonVariant::Contrast)
                            .icon(&icons::PLUS)
                            .disabled(!live)
                            .on_press(|s: &mut AppState| s.show_create_machine = true)
                            .build(p.k)
                            .key("machines-empty-create"),
                    ),
            ),
        );
    } else if filtered.is_empty() {
        let (empty_msg, reset_label) = match state.workspace_filter.as_deref() {
            Some(ws) if !has_local_filter => {
                (format!("No machines in {ws}."), "Show all workspaces")
            }
            Some(ws) => (
                format!("No machines in {ws} match the current filter."),
                "Clear filters",
            ),
            None => (
                "No machines match the current search or filter.".to_owned(),
                "Clear filters",
            ),
        };
        rows_col = rows_col.child(
            card(p).child(
                col()
                    .gap(METRICS.gap_sm)
                    .child(
                        text(empty_msg)
                            .font(p.k.ty.ui)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        Button::new(reset_label)
                            .variant(ButtonVariant::Outline)
                            .on_press(AppState::clear_machine_filters)
                            .build(p.k)
                            .key("machines-empty-clear-filter"),
                    ),
            ),
        );
    } else if state.workspace_filter.is_none() && state.has_multiple_workspaces() {
        let mut groups: BTreeMap<&str, Vec<&MachineInfo>> = BTreeMap::new();
        for m in filtered {
            groups.entry(m.context_label()).or_default().push(m);
        }
        for (idx, (ws, group)) in groups.into_iter().enumerate() {
            let mut header_row = row()
                .key(format!("machines-group-{ws}"))
                .w_full()
                .px(METRICS.gap_xs)
                .pb(2.0);
            if idx > 0 {
                header_row = header_row.pt(METRICS.gap_sm);
            }
            rows_col = rows_col.child(
                header_row.child(
                    text(format!("{} · {}", ws.to_ascii_uppercase(), group.len()))
                        .font(p.k.ty.small_medium)
                        .color(p.muted())
                        .role("heading")
                        .level(3)
                        .label(format!(
                            "{ws}, {}",
                            crate::format::format_count(group.len() as u64, "machine", "machines")
                        )),
                ),
            );
            for m in group {
                let unique_key = m.unique_key();
                let selected = state.selected_machine.as_deref() == Some(unique_key.as_str())
                    || state.selected_machine.as_deref() == Some(m.machine.as_str());
                let act = state.machine_activity(m);
                rows_col =
                    rows_col.child(machine_list_row(state, m, act.as_ref(), selected, live, p));
            }
        }
    } else {
        for m in filtered {
            let unique_key = m.unique_key();
            let selected = state.selected_machine.as_deref() == Some(unique_key.as_str())
                || state.selected_machine.as_deref() == Some(m.machine.as_str());
            let act = state.machine_activity(m);
            rows_col = rows_col.child(machine_list_row(state, m, act.as_ref(), selected, live, p));
        }
    }

    rows_col = machine_ingress::attach::append_attached_ports_section(state, rows_col, p);

    let list_col = col()
        .w(METRICS.list_w)
        .h_full()
        .min_h(0.0)
        .gap(METRICS.gap_sm)
        .child(filter_controls)
        .child(scroll_pane(
            "machines-list-area",
            "machines-list-scroll",
            rows_col,
            p,
        ));

    let detail_col = if let Some(group) = state.selected_attached_group() {
        machine_ingress::attach::standalone_attached_detail(state, &group, p)
    } else if let Some(m) = state.current_machine() {
        let activity = state.machine_activity(m);
        let machine_decisions = state.decisions_for_machine(m);
        let tabs = SegmentedControl::new(
            &["Controls", "Access", "Logs", "Readiness"],
            Some(state.machine_tab.index()),
        )
        .label("Machine detail tab")
        .width(None)
        .as_tabs()
        .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
            s.machine_tab = MachineDetailTab::from_index(idx);
            s.check_emulator();
        })
        .build(p.k)
        .key("machine-detail-tabs");

        let tab_body = match state.machine_tab {
            MachineDetailTab::Controls => {
                machine_controls::controls_tab(state, m, activity.as_ref(), &machine_decisions, p)
            }
            MachineDetailTab::Access => machine_tabs::access_tab(state, m, p),
            MachineDetailTab::Logs => machine_logs::logs_tab(state, m, p),
            MachineDetailTab::Readiness => {
                let is_local = m.is_local_owner(state.self_daemon_id());
                let instance = m.provider_instance.clone();
                let scoped_key = format!("{}:{}", m.owner, m.provider_instance);
                let peer_name = state.peer_display_name(&m.owner);
                let steps = state.readiness_for_machine(m);
                let card_el = readiness_card(
                    &format!("Host readiness ({})", m.provider_instance),
                    steps,
                    "Run check",
                    "machine-readiness-check",
                    move |s: &mut AppState| {
                        if !is_local {
                            s.set_error(format!(
                                "Readiness checks run locally on {peer_name}; remote host checks cannot be invoked from this host."
                            ));
                            return;
                        }
                        let args = serde_json::json!({ "instance": instance }).to_string();
                        s.submit_intent(
                            sw_names::READINESS_CHECK_MACHINE_V1,
                            args,
                            format!("Check machine readiness ({instance})"),
                            None,
                            None,
                        );
                        s.refresh_readiness("machine", Some(scoped_key.clone()));
                    },
                    live && is_local,
                    p,
                );
                if is_local {
                    card_el
                } else {
                    let msg = format!(
                        "Host readiness checks run locally on {}. Remote peer readiness cannot be invoked from this host.",
                        state.peer_display_name(&m.owner)
                    );
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(METRICS.gap_sm)
                        .child(warning_banner("machine-readiness-remote-banner", &msg, p))
                        .child(card_el)
                }
            }
        };

        let mut scroll_inner = col().w_full().min_w(0.0).gap(METRICS.gap_md);
        if state.machine_tab != MachineDetailTab::Controls {
            for dec in machine_decisions {
                scroll_inner = scroll_inner.child(decisions::decision_card(state, dec, p));
            }
        }
        scroll_inner = scroll_inner.child(tab_body);

        let mut detail_col_inner = col()
            .key("machine-detail")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .gap(METRICS.gap_sm)
            .child(machine_controls::selected_machine_header(
                state,
                m,
                activity.as_ref(),
                live,
                p,
            ));
        if !selected_in_filtered {
            detail_col_inner = detail_col_inner.child(
                Callout::info()
                    .description(format!(
                        "Showing {} — currently hidden by your list filter.",
                        m.name
                    ))
                    .role("status")
                    .trailing(
                        Button::new("Clear filter")
                            .variant(ButtonVariant::Outline)
                            .on_press(AppState::clear_machine_filters)
                            .build(p.k)
                            .key("machine-clear-filter-btn"),
                    )
                    .build(p.k)
                    .key("machine-selection-filtered-banner")
                    .min_w(0.0),
            );
        }
        detail_col_inner.child(tabs).child(scroll_pane(
            "machine-detail-area",
            "machine-detail-scroll",
            scroll_inner,
            p,
        ))
    } else if state.providers.is_empty() && live && !state.initial_load_pending {
        if state.show_create_machine {
            // `create_machine_drawer` already renders the bootstrap card above the split view.
            col().grow(1.0).min_w(0.0)
        } else {
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(onboarding::zero_provider_bootstrap_card(
                    state, "machines", p,
                ))
        }
    } else {
        let empty_detail = if state.machines.is_empty() {
            if live {
                "Create a machine to inspect controls, URLs, logs, and readiness."
            } else {
                "Connect to the daemon to view or create machines."
            }
        } else {
            "Select a machine on the left to inspect controls, URLs, logs, and readiness."
        };
        col().grow(1.0).min_w(0.0).child(
            card(p).child(
                text(empty_detail)
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            ),
        )
    };

    root.child(
        row()
            .grow(1.0)
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .gap(METRICS.gap_md)
            .child(list_col)
            .child(detail_col),
    )
}

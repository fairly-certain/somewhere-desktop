//! Machine detail live log sub-tab: stream controls plus a virtualised, append-only log list.
//!
//! The list mounts only the rows near the viewport (`El::virtual_rows`), keyed by stream
//! sequence number (`LogStreamState::row_key`), so each streamed chunk lays out only the
//! appended rows however long the buffer grows.

use std::borrow::Cow;

use rune::{El, GrowthSpec, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, TextInput};

use crate::model::{LogLine, MachineInfo};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, field_group, labelled_switch, warning_banner};

/// Estimated height of one unwrapped mono log row (line height plus row gap).
const LOG_ROW_ESTIMATE: f32 = 22.0;
pub(crate) const LOG_ROWS_KEY: &str = "machine-log-rows";
const LOG_COPY_KEY: &str = "log-copy-btn";

fn format_line(line: &LogLine) -> String {
    if line.timestamp.is_empty() {
        format!("[{}] {}", line.component, line.text)
    } else {
        format!("{} [{}] {}", line.timestamp, line.component, line.text)
    }
}

/// One mounted log row; the list builds it lazily from state by index.
fn log_row(s: &AppState, i: usize, p: Paint) -> El {
    let Some(line) = s.logs.lines.get(i) else {
        return col();
    };
    text(format_line(line))
        .font(p.k.ty.mono)
        .color(p.text())
        .wrap()
        .w_full()
        .pb(METRICS.gap_xs)
}

/// Copies the whole buffer, joined only when pressed rather than on every streamed frame.
fn copy_all_button(state: &AppState, p: Paint) -> El {
    let copied = state.is_copied(LOG_COPY_KEY);
    Button::new(if copied { "Copied" } else { "Copy" })
        .variant(ButtonVariant::Neutral)
        .icon(if copied { &icons::CHECK } else { &icons::COPY })
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            let all = s.logs.lines.iter().map(format_line).collect::<Vec<_>>();
            tx.copy(all.join("\n"));
            s.mark_copied(LOG_COPY_KEY.to_owned());
        })
        .build(p.k)
        .key(LOG_COPY_KEY)
        .help("Copy every buffered log line")
}

fn log_viewport(state: &AppState, has_lines: bool, p: Paint) -> El {
    let viewport = col()
        .w_full()
        .min_w(0.0)
        .h(METRICS.log_h)
        .padding(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(p.bg_shell())
        .border(1.0, p.border())
        .scroll(ScrollSpec::stick_bottom())
        .scroll_edge_fade(12.0);
    if !has_lines {
        return viewport.gap(METRICS.gap_xs).child(
            text("Click Stream logs (or press Enter) to follow live output from this machine.")
                .font(p.k.ty.mono)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    viewport.child(
        col()
            .key(LOG_ROWS_KEY)
            .w_full()
            .min_w(0.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                state.logs.lines.len(),
                LOG_ROW_ESTIMATE,
                |s: &AppState, i| Cow::Owned(s.logs.row_key(i)),
                move |s: &AppState, i| log_row(s, i, p),
            )
            // Keys are `first_seq + i`: appends keep every key; a dropped head bumps `first_seq`.
            .virtual_rows_version(state.logs.first_seq)
            .virtual_rows_append_only(),
    )
}

pub(crate) fn logs_tab(state: &AppState, m: &MachineInfo, p: Paint) -> El {
    let live = state.is_live();
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let ambiguous = state.machine_ambiguous_for_local_intent(m);
    let can_stream = live && reachable && !ambiguous;
    let unique_key = m.unique_key();
    let key_for_comp = unique_key.clone();
    let key_for_filter = unique_key.clone();
    let key_for_btn = unique_key.clone();
    let machine_name = m.machine.clone();
    let machine_for_comp = m.machine.clone();
    let machine_for_filter = m.machine.clone();
    let same_machine = state.logs.machine.as_deref() == Some(unique_key.as_str());
    let streaming = same_machine && state.logs.active;
    let has_lines = same_machine && !state.logs.lines.is_empty();

    let controls = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Components (optional)",
                        TextInput::new(&state.log_components_input)
                            .label("Log components")
                            .placeholder("e.g. web,api")
                            .width(None)
                            .disabled(!can_stream)
                            .on_edit(|s: &mut AppState| &mut s.log_components_input)
                            .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                                let follow = s.log_follow_input;
                                s.start_logs(
                                    key_for_comp.clone(),
                                    machine_for_comp.clone(),
                                    follow,
                                );
                            })
                            .build(p.k)
                            .key("log-components-input")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(
                    field_group(
                        "Filter",
                        TextInput::new(&state.log_filter_input)
                            .label("Log filter")
                            .placeholder("Substring filter…")
                            .width(None)
                            .disabled(!can_stream)
                            .on_edit(|s: &mut AppState| &mut s.log_filter_input)
                            .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                                let follow = s.log_follow_input;
                                s.start_logs(
                                    key_for_filter.clone(),
                                    machine_for_filter.clone(),
                                    follow,
                                );
                            })
                            .build(p.k)
                            .key("log-filter-input")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    labelled_switch(
                        "log-follow-switch",
                        "Follow",
                        if streaming {
                            state.logs.follow
                        } else {
                            state.log_follow_input
                        },
                        !can_stream || streaming,
                        |s: &mut AppState| s.log_follow_input = !s.log_follow_input,
                        p,
                    )
                    .help("Off fetches the current backlog once; on keeps following live output"),
                )
                .child(rune::el().grow(1.0))
                .child(if streaming {
                    Button::new("Stop")
                        .variant(ButtonVariant::Neutral)
                        .icon(&icons::STOP)
                        .on_press(|s: &mut AppState| s.stop_logs())
                        .build(p.k)
                        .key("log-stop-btn")
                } else {
                    Button::new("Stream logs")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::TERMINAL)
                        .disabled(!can_stream)
                        .on_press(move |s: &mut AppState| {
                            let follow = s.log_follow_input;
                            s.start_logs(key_for_btn.clone(), machine_name.clone(), follow);
                        })
                        .build(p.k)
                        .key("log-start-btn")
                }),
        );

    let note = if same_machine && !state.logs.status_note.is_empty() {
        state.logs.status_note.as_str()
    } else {
        "Idle"
    };

    let mut header_row = row()
        .w_full()
        .items_center()
        .gap(METRICS.gap_sm)
        .child(
            text("Live output")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3)
                .grow(1.0),
        )
        .child(text(note).font(p.k.ty.small).color(p.muted()));

    if has_lines {
        header_row = header_row.child(copy_all_button(state, p)).child(
            Button::new("Clear")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.clear_logs())
                .build(p.k)
                .key("log-clear-btn"),
        );
    }

    let log_area = rune_kit::scroll_bar(
        p.k,
        "machine-log-area",
        "machine-log-viewport",
        log_viewport(state, has_lines, p),
    )
    .w_full()
    .h(METRICS.log_h);

    let mut box_el = card(p).child(header_row);
    if ambiguous {
        box_el = box_el.child(warning_banner(
            "machine-logs-ambiguous-banner",
            &state.ambiguous_remote_machine_notice(m),
            p,
        ));
    }
    box_el.child(controls).child(log_area)
}

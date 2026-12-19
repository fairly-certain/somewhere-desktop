//! Operations & Approvals pane: pending decisions and live session activity history.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use rune::{El, GrowthSpec, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader};

use crate::format::{format_operation_stages, format_status_pill, is_undoable_capability};
use crate::model::OperationItem;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::decisions;
use crate::ui::shared::{card, neutral_badge, status_pill};

/// Estimated height of one operation row (summary, meta line, padding and border).
const OP_ROW_ESTIMATE: f32 = 64.0;
pub(crate) const OPS_ROWS_KEY: &str = "ops-rows";

/// Recent operations as a virtual list windowed by the page scroll: only rows near the
/// viewport mount, so hundreds of recorded operations lay out in bounded time.
fn operations_list(state: &AppState, show_context: bool, live: bool, p: Paint) -> El {
    // Indices into `state.operations` of the rows in scope, in display order.
    let scoped: Rc<[usize]> = state
        .operations
        .iter()
        .enumerate()
        .filter(|(_, op)| state.operation_in_scope(op))
        .map(|(i, _)| i)
        .collect();
    let mut ids = DefaultHasher::new();
    for &i in scoped.iter() {
        state.operations[i].id.hash(&mut ids);
    }
    let count = scoped.len();
    let keys = Rc::clone(&scoped);
    col()
        .key(OPS_ROWS_KEY)
        .w_full()
        .min_w(0.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            OP_ROW_ESTIMATE,
            move |s: &AppState, i| {
                keys.get(i)
                    .and_then(|&at| s.operations.get(at))
                    .map_or(Cow::Owned(format!("op-row-missing-{i}")), |op| {
                        Cow::Owned(format!("op-row-{}", op.id))
                    })
            },
            move |s: &AppState, i| {
                let Some(op) = scoped.get(i).and_then(|&at| s.operations.get(at)) else {
                    return col();
                };
                let row = operation_row(op, show_context, live, p);
                if i + 1 < count {
                    col().w_full().min_w(0.0).pb(METRICS.gap_sm).child(row)
                } else {
                    row
                }
            },
        )
        // Keys change only when the scoped ids do (insert, truncate, filter switch).
        .virtual_rows_version(ids.finish())
}

fn operation_row(op: &OperationItem, show_context: bool, live: bool, p: Paint) -> El {
    let status_label = format_status_pill(&op.state);
    let badge = match op.state.as_str() {
        "succeeded" => status_pill(&status_label, p.success_colors(), p),
        "running" | "accepted" | "waiting" | "completing" => {
            status_pill(&status_label, p.info_colors(), p)
        }
        "failed" | "faulted" | "outcome_unknown" => {
            status_pill(&status_label, p.danger_colors(), p)
        }
        _ => neutral_badge(&status_label, p),
    };

    let mut controls = row().items_center().gap(METRICS.gap_xs);
    if !op.terminal {
        let cancel_id = op.id.clone();
        controls = controls.child(
            Button::new(if op.cancel_requested {
                "Cancelling…"
            } else {
                "Cancel"
            })
            .variant(ButtonVariant::Outline)
            .disabled(!live || op.cancel_requested)
            .on_press(move |s: &mut AppState| s.cancel_operation(&cancel_id))
            .build(p.k)
            .key(format!("op-cancel-{}", op.id))
            .label(format!("Cancel {}", op.summary)),
        );
    } else if op.state == "succeeded" && is_undoable_capability(&op.capability) {
        let undo_id = op.id.clone();
        controls = controls.child(
            Button::new("Undo")
                .variant(ButtonVariant::Neutral)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.undo_operation(&undo_id))
                .build(p.k)
                .key(format!("op-undo-{}", op.id))
                .label(format!("Undo {}", op.summary)),
        );
    }

    let mut meta = op.id.clone();
    if !op.capability.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&op.capability);
    }
    let stage_trail = format_operation_stages(&op.stages);
    if !stage_trail.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&stage_trail);
    }

    let mut top = row().w_full().min_w(0.0).items_center().gap(METRICS.gap_sm);
    if !op.terminal {
        top = top.child(
            Loader::new()
                .size(14.0)
                .color(p.info_colors().fg)
                .build(p.k),
        );
    }
    top = top.child(
        text(&op.summary)
            .font(p.k.ty.ui_medium)
            .color(p.text())
            .grow(1.0)
            .min_w(0.0),
    );
    if show_context && let Some(ctx) = op.context.as_deref().filter(|s| !s.is_empty()) {
        top = top.child(neutral_badge(ctx, p));
    }
    if let Some(owner) = op.owner_label.as_deref().filter(|s| !s.is_empty()) {
        top = top.child(neutral_badge(owner, p));
    }
    top = top.child(badge).child(controls);

    let mut box_el = col()
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_xs)
        .radius(p.k.radius.sm)
        .fill(p.bg_panel())
        .border(1.0, p.border())
        .child(top)
        .child(
            text(meta)
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );

    if let Some(listen) = &op.forward_listen {
        box_el = box_el.child(
            text(format!("Listening on {listen}"))
                .font(p.k.ty.mono)
                .color(p.text()),
        );
    }

    if let Some(err) = &op.error {
        box_el = box_el.child(
            text(err)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    box_el
}

pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let mut root = col().w_full().min_w(0.0).gap(METRICS.gap_md);

    if !state.decisions.is_empty() {
        root = root.child(
            text(format!("Action required ({})", state.decisions.len()))
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2),
        );
        for item in &state.decisions {
            root = root.child(decisions::decision_card(state, item, p));
        }
    }

    let scoped_ops = state.filtered_operations();
    let count_label = match state.workspace_filter.as_deref() {
        Some(ws) => format!("{} of {} · {ws}", scoped_ops.len(), state.operations.len()),
        None => format!("{} recorded", scoped_ops.len()),
    };
    let mut ops_card = card(p).child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                text("Recent activity")
                    .font(p.card_title())
                    .color(p.text())
                    .role("heading")
                    .level(2)
                    .grow(1.0),
            )
            .child(text(count_label).font(p.k.ty.mono).color(p.muted())),
    );
    ops_card = ops_card.child(Divider::horizontal().build(p.k));

    if state.operations.is_empty() {
        ops_card = ops_card.child(
            text("Actions you run in this session appear here with live progress, cancel, and undo where supported.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else if scoped_ops.is_empty() {
        let ws = state
            .workspace_filter
            .as_deref()
            .unwrap_or("this workspace");
        ops_card = ops_card.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text(format!("No recent activity in {ws}."))
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new("Show all workspaces")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.set_workspace_filter(None))
                        .build(p.k)
                        .key("ops-empty-clear-workspace"),
                ),
        );
    } else {
        let show_context = state.workspace_filter.is_none();
        ops_card = ops_card.child(operations_list(state, show_context, live, p));
    }

    root.child(ops_card)
}

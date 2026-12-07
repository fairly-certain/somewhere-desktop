//! Operations & Approvals pane: pending decisions and live session activity history.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader};

use crate::format::{format_status_pill, is_undoable_capability};
use crate::model::OperationItem;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::decisions;
use crate::ui::shared::{card, neutral_badge, status_pill};

fn operation_row(op: &OperationItem, live: bool, p: Paint) -> El {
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
            .key(format!("op-cancel-{}", op.id)),
        );
    } else if op.state == "succeeded" && is_undoable_capability(&op.capability) {
        let undo_id = op.id.clone();
        controls = controls.child(
            Button::new("Undo")
                .variant(ButtonVariant::Neutral)
                .disabled(!live)
                .on_press(move |s: &mut AppState| s.undo_operation(&undo_id))
                .build(p.k)
                .key(format!("op-undo-{}", op.id)),
        );
    }

    let mut meta = op.id.clone();
    if !op.capability.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&op.capability);
    }
    if !op.stages.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&op.stages.join(" → "));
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
    if let Some(ctx) = op.context.as_deref().filter(|s| !s.is_empty()) {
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
                .color(p.text()),
        );
        for item in &state.decisions {
            root = root.child(decisions::decision_card(state, item, p));
        }
    }

    let mut ops_card = card(p).child(
        row()
            .w_full()
            .items_center()
            .child(
                text("Recent activity")
                    .font(p.card_title())
                    .color(p.text())
                    .grow(1.0),
            )
            .child(
                text(format!("{} recorded", state.operations.len()))
                    .font(p.k.ty.mono)
                    .color(p.muted()),
            ),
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
    } else {
        for op in &state.operations {
            ops_card = ops_card.child(operation_row(op, live, p));
        }
    }

    root.child(ops_card)
}

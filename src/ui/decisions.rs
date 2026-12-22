//! Pending Decisions and one-shot MFA code entry surfaces.
//!
//! Unknown interaction kinds and places are shown read-only and never offer an answer action.
//! One-shot codes are validated before clearing the input field and never written to SQLite or logs.

use rune::{El, Tx, row, text};
use rune_kit::{Button, ButtonVariant, Divider, Loader, TextInput};

use crate::format::{format_deadline_label, human_capability_title, is_destructive_capability};
use crate::model::{DecisionItem, InteractionKindView};
use crate::state::{AppState, MachineDetailTab, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{card, field_group, neutral_badge, status_pill};

/// A selection can change while an ask is waiting. Only the matching operation
/// carries the direction and name that Desktop reviewed before submission.
fn approval_summary<'a>(state: &'a AppState, item: &'a DecisionItem) -> &'a str {
    if item.interaction.is_some() {
        return &item.summary;
    }
    if item.action == crate::network_setup::ENROLL {
        if state.network_setup.operation.as_ref() == Some(&item.operation)
            && let Some(op) = state
                .operations
                .iter()
                .find(|op| op.id == item.operation && op.capability == item.action && !op.terminal)
        {
            return &op.summary;
        }
        return "Review the device and permissions where you started setup.";
    }
    if item.action == sw_names::UPDATES_CLIENT_REGISTER_V1 {
        return "Register a client’s version and platform for restart requests from this host.";
    }
    &item.summary
}

// Older versions submitted restart registrations on every reconnect. Keep those
// asks in Activity and Updates without interrupting unrelated work on startup.
fn inline_decisions(state: &AppState) -> impl Iterator<Item = &DecisionItem> {
    state.decisions.iter().filter(|ask| {
        ask.action != sw_names::UPDATES_CLIENT_REGISTER_V1
            || ask.interaction.is_some()
            || state.section == Section::Updates
            || state.triggered_operations.contains(&ask.operation)
    })
}

/// Global inline approval tray mounted below the page header on every section whenever
/// `swd` awaits a reply — lets the person approve/deny right from Secrets, VPN, Routing, or
/// Settings without losing their place.
#[must_use]
pub(crate) fn global_approval_tray(state: &AppState, p: Paint) -> Option<El> {
    if state.section == Section::Operations {
        return None;
    }
    // Prefer decisions triggered from this Desktop session first, then earliest waiting.
    let first = inline_decisions(state)
        .find(|d| state.triggered_operations.contains(&d.operation))
        .or_else(|| inline_decisions(state).next())?;
    let count = inline_decisions(state).count();
    // On VPN, the full MFA card is already mounted at the top of the pane.
    if first.is_code_entry() && state.section == Section::Vpn && count == 1 {
        return None;
    }
    // On Machines, skip the top tray when the selected machine already renders the exact same
    // approval card inline below.
    if state.section == Section::Machines
        && count == 1
        && state.current_machine().is_some_and(|m| {
            state
                .decisions_for_machine(m)
                .iter()
                .any(|d| d.operation == first.operation)
        })
    {
        return None;
    }
    let live = state.is_live();
    let sending = state.pending_decision_answers.contains(&first.operation);
    let colors = p.warning_colors();
    let title = human_capability_title(&first.action);
    let summary = approval_summary(state, first);
    let headline = if first.is_code_entry() {
        format!("MFA code required — {}", first.summary)
    } else if count == 1 {
        format!("Approval needed — {title}: {summary}")
    } else {
        format!("Approval needed (1 of {count}) — {title}: {summary}")
    };

    let mut actions = row().items_center().flex_wrap().gap(METRICS.gap_xs);
    if first.is_code_entry() {
        actions = actions.child(
            Button::new("Enter code")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| s.set_section(Section::Vpn, tx))
                .build(p.k)
                .key("global-approval-enter-code"),
        );
    } else if first.interaction.is_none() && !first.replies.is_empty() {
        let op_id = first.operation.clone();
        let attempt = first.attempt_key().to_owned();
        if first.replies.iter().any(|r| r == "once") {
            let op_once = op_id.clone();
            let att_once = attempt.clone();
            actions = actions.child(
                Button::new(if sending {
                    "Approving…"
                } else {
                    "Allow once"
                })
                .variant(ButtonVariant::Contrast)
                .disabled(!live || sending)
                .on_press(move |s: &mut AppState| {
                    s.submit_policy_answer(&op_once, &att_once, "once");
                })
                .build(p.k)
                .key("global-approval-once"),
            );
        }
        if first.action != crate::network_setup::ENROLL
            && first.replies.iter().any(|r| r == "always")
        {
            let op_always = op_id.clone();
            let att_always = attempt.clone();
            actions = actions.child(
                Button::new("Always allow")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live || sending)
                    .on_press(move |s: &mut AppState| {
                        s.submit_policy_answer(&op_always, &att_always, "always");
                    })
                    .build(p.k)
                    .key("global-approval-always"),
            );
        }
        if first.replies.iter().any(|r| r == "reject") {
            let op_deny = op_id;
            let att_deny = attempt;
            actions = actions.child(
                Button::new("Deny")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live || sending)
                    .on_press(move |s: &mut AppState| {
                        s.submit_policy_answer(&op_deny, &att_deny, "reject");
                    })
                    .build(p.k)
                    .key("global-approval-reject"),
            );
        }
    } else {
        actions = actions.child(
            Button::new("Review in Activity")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.set_section(Section::Operations, tx);
                })
                .build(p.k)
                .key("global-approval-review"),
        );
    }
    if count > 1 {
        actions = actions.child(
            Button::new(format!("All ({count})"))
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.set_section(Section::Operations, tx);
                })
                .build(p.k)
                .key("global-approval-all"),
        );
    }

    Some(
        row()
            .key("global-approval-tray")
            .role("status")
            .w_full()
            .min_w(0.0)
            .padding(METRICS.gap_sm)
            .gap(METRICS.gap_sm)
            .items_center()
            .flex_wrap()
            .radius(p.k.radius.md)
            .fill(colors.bg)
            .border(1.0, colors.border)
            .child(
                text(headline)
                    .font(p.k.ty.small_medium)
                    .color(colors.fg)
                    .wrap()
                    .grow(1.0)
                    .min_w(200.0),
            )
            .child(actions),
    )
}

/// Compact alert bar shown on Overview when any Decision awaits a reply.
#[must_use]
pub(crate) fn urgent_banner(state: &AppState, p: Paint) -> Option<El> {
    let first = inline_decisions(state).next()?;
    let colors = p.warning_colors();
    let count = inline_decisions(state).count();
    let title = human_capability_title(&first.action);
    let summary = approval_summary(state, first);
    let headline = if first.is_code_entry() {
        format!("MFA code required ({}): {}", first.subject, first.summary)
    } else if count == 1 {
        format!("Action required — {title}: {summary}")
    } else {
        format!("{count} actions waiting — earliest: {summary}")
    };
    let jump_label = if first.is_code_entry() {
        "Enter code"
    } else if first.action.starts_with("machine.") {
        "Review in Machines"
    } else {
        "Review actions"
    };
    let is_machine = !first.is_code_entry() && first.action.starts_with("machine.");
    let target = if first.is_code_entry() && state.section != Section::Vpn {
        Section::Vpn
    } else if is_machine {
        Section::Machines
    } else {
        Section::Operations
    };
    let subject_for_jump = first.subject.clone();

    Some(
        row()
            .key("decision-urgent-banner")
            .role("status")
            .w_full()
            .min_w(0.0)
            .padding(METRICS.gap_sm)
            .gap(METRICS.gap_sm)
            .items_center()
            .flex_wrap()
            .radius(p.k.radius.md)
            .fill(colors.bg)
            .border(1.0, colors.border)
            .child(
                text(headline)
                    .font(p.k.ty.ui_medium)
                    .color(colors.fg)
                    .wrap()
                    .w(240.0)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new(jump_label)
                    .variant(ButtonVariant::Contrast)
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        if is_machine {
                            let suffix = format!("/{subject_for_jump}");
                            if let Some(found) = s.machines.iter().find(|m| {
                                m.machine == subject_for_jump
                                    || m.name == subject_for_jump
                                    || m.key == subject_for_jump
                                    || subject_for_jump.ends_with(&format!("/{}", m.name))
                                    || m.machine.ends_with(&suffix)
                            }) {
                                s.selected_machine = Some(found.unique_key());
                            }
                            s.machine_tab = MachineDetailTab::Controls;
                        }
                        s.set_section(target, tx);
                    })
                    .build(p.k)
                    .key("decision-banner-open"),
            ),
    )
}

/// Interactive card for one pending Decision (code entry, policy approval, or read-only notice).
#[must_use]
pub(crate) fn decision_card(state: &AppState, item: &DecisionItem, p: Paint) -> El {
    let live = state.is_live();
    let sending = state.pending_decision_answers.contains(&item.operation);
    let error_key = (item.operation.clone(), item.attempt_key().to_owned());
    let inline_error = state.decision_errors.get(&error_key);
    let destructive = is_destructive_capability(&item.action);
    let title = human_capability_title(&item.action);
    let (deadline_text, expired) =
        format_deadline_label(&item.deadline, &item.asked_at, state.backend.is_some());
    let expiry_effect = match item.on_expiry.as_str() {
        "deny" => "denies if unanswered",
        "fail" => "fails if unanswered",
        other => other,
    };
    let actionable = live && !sending && !expired;

    let mut box_el = card(p)
        .key(format!("decision-{}", item.operation))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(title)
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(neutral_badge(&item.subject, p))
                .child(status_pill(
                    if expired {
                        "Expired"
                    } else if sending {
                        "Sending…"
                    } else if item.is_code_entry() {
                        "Code entry"
                    } else if destructive {
                        "High-impact approval"
                    } else {
                        "Awaiting reply"
                    },
                    if expired || destructive {
                        p.danger_colors()
                    } else if sending {
                        p.info_colors()
                    } else {
                        p.warning_colors()
                    },
                    p,
                )),
        )
        .child(
            text(approval_summary(state, item))
                .font(p.k.ty.ui)
                .color(p.text())
                .wrap()
                .w_full(),
        )
        .child(
            text(match item.addressed_to.as_deref() {
                Some(to) if !to.is_empty() => format!(
                    "{deadline_text} · {expiry_effect} · {} · for {to}",
                    item.operation
                ),
                _ => format!("{deadline_text} · {expiry_effect} · {}", item.operation),
            })
            .font(p.k.ty.small)
            .color(if expired {
                p.danger_colors().fg
            } else {
                p.muted()
            })
            .wrap()
            .w_full(),
        );

    if state.is_addressed_to_other_principal(item)
        && let Some(to) = item.addressed_to.as_deref()
    {
        box_el = box_el.child(
            text(format!(
                "Addressed to {to}. Answer this prompt on that host."
            ))
            .font(p.k.ty.small)
            .color(p.warning_colors().fg)
            .wrap()
            .w_full(),
        );
    }

    if let Some(err) = inline_error {
        box_el = box_el.child(
            text(err)
                .font(p.k.ty.small)
                .color(p.danger_colors().fg)
                .wrap()
                .w_full(),
        );
    }

    box_el = box_el.child(Divider::horizontal().build(p.k));

    if sending {
        box_el = box_el.child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    Loader::new()
                        .size(14.0)
                        .color(p.info_colors().fg)
                        .build(p.k),
                )
                .child(
                    text("Sending reply to daemon…")
                        .font(p.k.ty.ui)
                        .color(p.muted()),
                ),
        );
        return box_el;
    }

    if let Some(inter) = &item.interaction {
        match &inter.kind {
            InteractionKindView::CodeEntry => {
                let op_submit = item.operation.clone();
                let att_submit = item.attempt_key().to_owned();
                let op_btn = item.operation.clone();
                let att_btn = item.attempt_key().to_owned();

                if !inter.purpose.is_empty() && inter.purpose != item.summary {
                    box_el = box_el.child(
                        text(&inter.purpose)
                            .font(p.k.ty.ui)
                            .color(p.text())
                            .wrap()
                            .w_full(),
                    );
                }

                let input = TextInput::new(&state.code_input)
                    .label("Verification code")
                    .placeholder("Enter 6-digit code…")
                    .width(None)
                    .disabled(!actionable)
                    .on_edit(|s: &mut AppState| &mut s.code_input)
                    .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                        s.submit_code_answer(&op_submit, &att_submit);
                    })
                    .build(p.k)
                    .key("vpn-code-input")
                    .w_full();

                let submit = Button::new("Submit code")
                    .variant(ButtonVariant::Contrast)
                    .disabled(!actionable)
                    .on_press(move |s: &mut AppState| {
                        s.submit_code_answer(&op_btn, &att_btn);
                    })
                    .build(p.k)
                    .key("vpn-code-submit");

                let mut answer = row()
                    .w_full()
                    .min_w(0.0)
                    .items_end()
                    .gap(METRICS.gap_sm)
                    .child(field_group("One-time verification code", input, p).grow(1.0))
                    .child(submit);
                // The profile's codes come from a password manager, which was asked and gave none.
                let saved = item.subject.strip_prefix("vpn:").and_then(|id| {
                    state
                        .vpn_profiles
                        .iter()
                        .find(|p| p.id == id && p.otp_binding.is_some())
                });
                if let Some(profile) = saved {
                    let (op, id) = (item.operation.clone(), profile.id.clone());
                    answer = answer.child(
                        Button::new("Get code automatically")
                            .variant(ButtonVariant::Outline)
                            .disabled(!actionable)
                            .on_press(move |s: &mut AppState| s.restart_vpn_sign_in(&op, &id))
                            .build(p.k)
                            .key("vpn-code-retry"),
                    );
                }
                box_el = box_el
                    .child(answer)
                    .child(
                        text("Cleared from the input field on send and never written to local SQLite or logs.")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    );
            }
            InteractionKindView::Browser => {
                box_el = box_el.child(
                    text(format!(
                        "This action requires completing authentication in your browser ({}). Finish the browser prompt to continue.",
                        inter.place
                    ))
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
                );
            }
            InteractionKindView::OsPrompt => {
                box_el = box_el.child(
                    text(format!(
                        "Waiting on an operating-system prompt ({}). Complete the OS dialog to continue.",
                        inter.place
                    ))
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
                );
            }
            InteractionKindView::Confirm => {
                let op_yes = item.operation.clone();
                let att_yes = item.attempt_key().to_owned();
                let op_no = item.operation.clone();
                let att_no = item.attempt_key().to_owned();
                box_el = box_el.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(METRICS.gap_sm)
                        .child(
                            Button::new("Confirm")
                                .variant(if destructive {
                                    ButtonVariant::Danger
                                } else {
                                    ButtonVariant::Contrast
                                })
                                .disabled(!actionable)
                                .on_press(move |s: &mut AppState| {
                                    s.submit_confirm_answer(&op_yes, &att_yes);
                                })
                                .build(p.k)
                                .key(format!("decision-confirm-{}", item.operation)),
                        )
                        .child(
                            Button::new("Reject")
                                .variant(ButtonVariant::Neutral)
                                .disabled(!actionable)
                                .on_press(move |s: &mut AppState| {
                                    s.submit_policy_answer(&op_no, &att_no, "reject");
                                })
                                .build(p.k)
                                .key(format!("decision-reject-{}", item.operation)),
                        ),
                );
            }
            InteractionKindView::Unknown(kind) => {
                box_el = box_el.child(
                    text(format!(
                        "Prompt type '{kind}' is newer than this version of Somewhere Desktop. Answer it in the CLI or update the app."
                    ))
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
                );
            }
        }
        return box_el;
    }

    // Policy approval ask (`replies`: once / always / reject).
    if item.replies.is_empty() {
        box_el = box_el.child(
            text("No recognised reply choices offered by this daemon.")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
        return box_el;
    }

    let mut actions = row().w_full().items_center().gap(METRICS.gap_sm);
    for reply in &item.replies {
        if reply == "always" && item.action == crate::network_setup::ENROLL {
            continue;
        }
        let label = match reply.as_str() {
            "once" => "Allow once",
            "always" => "Always allow",
            "reject" => "Deny",
            other => other,
        };
        let variant = match reply.as_str() {
            "once" if destructive => ButtonVariant::Danger,
            "once" => ButtonVariant::Contrast,
            "always" => ButtonVariant::Neutral,
            _ => ButtonVariant::Outline,
        };
        let op = item.operation.clone();
        let att = item.attempt_key().to_owned();
        let rep = reply.clone();
        let key = format!("decision-{}-{}", item.operation, reply);
        actions = actions.child(
            Button::new(label)
                .variant(variant)
                .disabled(!actionable)
                .on_press(move |s: &mut AppState| s.submit_policy_answer(&op, &att, &rep))
                .build(p.k)
                .key(key),
        );
    }
    box_el = box_el.child(actions);

    if item.action != crate::network_setup::ENROLL
        && item.replies.iter().any(|r| r == "always")
        && let Some(pattern) = &item.save_pattern
        && !pattern.trim().is_empty()
    {
        box_el = box_el.child(
            text(format!("Always allow saves rule: {pattern}"))
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }

    box_el
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_registration_stays_in_activity_without_displacing_a_setup_approval() {
        let mut state = AppState::scene_operations();
        let mut old = state.decisions.pop().unwrap();
        old.action = sw_names::UPDATES_CLIENT_REGISTER_V1.into();
        let id = old.operation.clone();
        state.decisions = vec![old];
        let mut state = AppState {
            section: Section::Vpn,
            ..state
        };
        assert_eq!(inline_decisions(&state).count(), 0);
        assert_eq!(state.decisions.len(), 1);
        let mut setup = AppState::scene_operations().decisions.pop().unwrap();
        setup.action = crate::network_setup::ENROLL.into();
        setup.operation = "op_setup".into();
        state.decisions.push(setup);
        assert_eq!(
            inline_decisions(&state).next().unwrap().operation,
            "op_setup"
        );
        let state = AppState {
            section: Section::Updates,
            ..state
        };
        assert_eq!(inline_decisions(&state).count(), 2);
        let mut state = AppState {
            section: Section::Vpn,
            ..state
        };
        state.triggered_operations.insert(id);
        assert_eq!(inline_decisions(&state).count(), 2);
    }

    #[test]
    fn device_approval_uses_only_the_reviewed_operation_not_the_current_selection() {
        let mut state = AppState::scene_operations();
        let mut ask = state.decisions.pop().unwrap();
        ask.action = crate::network_setup::ENROLL.into();
        ask.summary = format!("{}.", ask.action);
        state.network_setup.selected = Some("unrelated".into());
        state.network_setup.operation = Some(ask.operation.clone());
        let op = &mut state.operations[0];
        op.id = ask.operation.clone();
        op.capability = ask.action.clone();
        for summary in [
            "Trust mac.example.ts.net to provide fleet information",
            "Allow mac.example.ts.net to read this computer’s fleet",
        ] {
            state.operations[0].summary = summary.into();
            assert_eq!(approval_summary(&state, &ask), summary);
        }
        ask.operation = "other".into();
        assert!(!approval_summary(&state, &ask).contains("mac.example"));
        ask.operation = state.operations[0].id.clone();
        state.operations[0].terminal = true;
        assert!(!approval_summary(&state, &ask).contains("mac.example"));
        ask.action = sw_names::MACHINE_DELETE_V1.into();
        ask.summary = "Delete sandbox?".into();
        assert_eq!(approval_summary(&state, &ask), "Delete sandbox?");
    }
}

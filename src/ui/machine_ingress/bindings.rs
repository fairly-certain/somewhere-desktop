//! Directed service binding cards (**Backends** and **Used by**) for the Access tab.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, SegmentedControl, State, TextInput};

use crate::bindings::{
    BindTargetOption, ServiceBindingRow, ServiceWitnessView, binding_status_display,
    witness_status_label,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{
    card, card_header, copy_button, field_group, muted_note, neutral_badge, status_pill,
};

fn mode_badge(b: &ServiceBindingRow, p: Paint) -> El {
    let label = if b.is_pinned() {
        "Pinned to process"
    } else {
        "Follows restarts"
    };
    neutral_badge(label, p)
}

fn wrap_row() -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
}

fn binding_count_badge(count: usize, has_broken: bool, p: Paint) -> Option<El> {
    (count > 0).then(|| {
        if has_broken {
            status_pill(&count.to_string(), p.warning_colors(), p)
        } else {
            neutral_badge(&count.to_string(), p)
        }
    })
}

fn witness_block(w: &ServiceWitnessView, p: Paint) -> El {
    let label = witness_status_label(w);
    let badge = match w.epistemic_status.as_str() {
        "independently_confirmed" => status_pill(&label, p.success_colors(), p),
        "observed" if matches!(w.probe_status, Some(200..=299) | None) => neutral_badge(&label, p),
        "declared" => neutral_badge(&label, p),
        _ => status_pill(&label, p.warning_colors(), p),
    };
    let mut header = wrap_row().child(badge);
    if !w.observed_at.is_empty() {
        header = header.child(text(&w.observed_at).font(p.k.ty.small).color(p.muted()));
    }
    let mut box_el = col().w_full().min_w(0.0).gap(2.0).child(header);
    if !w.reason.is_empty() {
        box_el = box_el.child(muted_note(w.reason.as_str(), p));
    }
    if w.revision_match == Some(false) {
        let exp = w.expected_revision.as_deref().unwrap_or("unknown");
        let got = w.responding_revision.as_deref().unwrap_or("unknown");
        box_el = box_el.child(
            text(format!("Revision mismatch: expected {exp}, got {got}."))
                .font(p.k.ty.small)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    if w.fixture_match == Some(false) {
        let exp = w.fixture_ref.as_deref().unwrap_or("unknown");
        let got = w.responding_fixture_ref.as_deref().unwrap_or("unknown");
        box_el = box_el.child(
            text(format!("Fixture mismatch: expected {exp}, got {got}."))
                .font(p.k.ty.small)
                .color(p.warning_colors().fg)
                .wrap()
                .w_full(),
        );
    }
    box_el
}

fn parse_optional_listen_port(raw: &str) -> Result<Option<u16>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<u16>() {
        Ok(port) if port >= 1024 => Ok(Some(port)),
        _ => Err("Enter a listen port between 1024 and 65535, or leave blank for auto."),
    }
}

fn connect_backend_form(state: &AppState, scope_name: &str, p: Paint) -> El {
    let live = state.is_live();
    let targets = state.local_bind_targets();
    let form = &state.lane_forms.connect_backend;
    let selected: Option<&BindTargetOption> = targets
        .iter()
        .find(|t| t.key == form.target_key)
        .or_else(|| targets.first());
    let can_pin = selected.is_some_and(|t| state.can_pin_target(t));
    let pin_selected = can_pin && form.mode_pin;

    let mut form_el = col()
        .key("connect-backend-form")
        .w_full()
        .min_w(0.0)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.sm)
        .fill(p.bg_elevated())
        .border(1.0, p.border());

    if targets.is_empty() {
        form_el = form_el.child(muted_note(
            "Attach a port or start a local service first.",
            p,
        ));
    } else {
        let mut chips = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_xs);
        for target in &targets {
            let active = selected.is_some_and(|s| s.key == target.key);
            let t_clone = target.clone();
            let chip_key = format!("connect-target-{}", target.key);
            let chip_label = format!("{}/{} (:{})", target.machine, target.service, target.port);
            chips = chips.child(
                Button::new(chip_label)
                    .variant(if active {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    })
                    .on_press(move |s: &mut AppState| {
                        let allow_pin = s.can_pin_target(&t_clone);
                        let f = &mut s.lane_forms.connect_backend;
                        f.target_key = t_clone.key.clone();
                        f.target_port_override = t_clone.observed.then_some(t_clone.port);
                        if !allow_pin {
                            f.mode_pin = false;
                        }
                    })
                    .build(p.k)
                    .key(chip_key),
            );
        }
        form_el = form_el.child(field_group("Local target", chips, p));
    }

    let mut mode_seg = SegmentedControl::new(
        &["Follow restarts", "Pin to this process"],
        Some(usize::from(pin_selected)),
    )
    .label("Backend binding mode")
    .width(None)
    .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
        s.lane_forms.connect_backend.mode_pin = idx == 1 && can_pin;
    });
    if !can_pin && selected.is_some() {
        mode_seg = mode_seg.segment_state(1, State::Disabled);
    }

    let mode_note = if !can_pin && selected.is_some() {
        "Pin to this process is unavailable on macOS for attached ports without restart detection."
    } else if pin_selected {
        "Stops working if the backend restarts, so a test cannot mix two builds."
    } else {
        "Keeps working when the backend restarts."
    };

    let submit_target = selected.cloned();
    let default_scope = scope_name.to_owned();
    let actions = wrap_row()
        .child(
            Button::new("Connect")
                .variant(ButtonVariant::Contrast)
                .disabled(!live || submit_target.is_none())
                .on_press(move |s: &mut AppState| {
                    let Some(target) = submit_target.as_ref() else {
                        return;
                    };
                    let listen_port = match parse_optional_listen_port(
                        &s.lane_forms.connect_backend.listen_port.text,
                    ) {
                        Ok(lp) => lp,
                        Err(msg) => {
                            s.set_error(msg);
                            return;
                        }
                    };
                    let raw = s.lane_forms.connect_backend.consumer_scope.text.trim();
                    let consumer = if raw.is_empty() {
                        default_scope.clone()
                    } else {
                        raw.to_owned()
                    };
                    let pin = s.can_pin_target(target) && s.lane_forms.connect_backend.mode_pin;
                    let target_port = if target.observed {
                        Some(target.port)
                    } else {
                        s.lane_forms.connect_backend.target_port_override
                    };
                    s.submit_ingress_bind(
                        &target.machine,
                        &target.service,
                        &consumer,
                        pin,
                        target_port,
                        listen_port,
                    );
                    s.lane_forms.connect_backend.open = false;
                    s.lane_forms.connect_backend.listen_port = rune::TextEdit::default();
                })
                .build(p.k)
                .key("connect-backend-submit"),
        )
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.lane_forms.connect_backend.open = false)
                .build(p.k)
                .key("connect-backend-cancel"),
        );

    form_el
        .child(field_group(
            "Mode",
            mode_seg.build(p.k).key("connect-backend-mode"),
            p,
        ))
        .child(muted_note(mode_note, p))
        .child(field_group(
            "Listen port (optional)",
            TextInput::new(&form.listen_port)
                .label("Listen port")
                .placeholder("auto")
                .width(Some(160.0))
                .disabled(!live)
                .on_edit(|s: &mut AppState| &mut s.lane_forms.connect_backend.listen_port)
                .build(p.k)
                .key("connect-backend-listen-port"),
            p,
        ))
        .child(actions)
}

fn binding_actions(b: &ServiceBindingRow, prefix: &str, include_rebind: bool, p: Paint) -> El {
    let mut actions = wrap_row();
    if include_rebind && b.status.eq_ignore_ascii_case("incarnation_mismatch") {
        let id = b.binding_id.clone();
        let obs = b.observed_incarnation.clone();
        actions = actions.child(
            Button::new("Use new process")
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut AppState| {
                    s.submit_ingress_rebind(&id, obs.as_deref(), None)
                })
                .build(p.k)
                .key(format!("{prefix}-rebind-{}", b.binding_id)),
        );
    }
    let check_id = b.binding_id.clone();
    let unbind_id = b.binding_id.clone();
    actions = actions.child(
        Button::new("Check")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState| s.submit_ingress_witness(&check_id))
            .build(p.k)
            .key(format!("{prefix}-check-{}", b.binding_id)),
    );
    if include_rebind {
        let extend_id = b.binding_id.clone();
        actions = actions.child(
            Button::new("Extend")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState| {
                    s.submit_ingress_rebind(&extend_id, None, Some(14_400))
                })
                .build(p.k)
                .key(format!("{prefix}-extend-{}", b.binding_id)),
        );
    }
    actions.child(
        Button::new("Disconnect")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState| s.submit_ingress_unbind(&unbind_id))
            .build(p.k)
            .key(format!("{prefix}-disconnect-{}", b.binding_id)),
    )
}

/// Renders the **Backends** card showing bindings consumed by `scope_name`.
#[must_use]
pub(crate) fn backends_card(
    state: &AppState,
    scope_name: &str,
    is_local: bool,
    owner: &str,
    p: Paint,
) -> El {
    let live = state.is_live();
    let self_id = state.self_daemon_id();
    let bindings = state.bindings_consumed_by(scope_name, is_local, owner);
    let has_broken = bindings.iter().any(|b| b.is_broken());
    let mut header = card_header(
        "Backends",
        binding_count_badge(bindings.len(), has_broken, p),
        3,
        true,
        METRICS.gap_sm,
        p,
    );

    if is_local {
        let scope_prefill = scope_name.to_owned();
        let form_open = state.lane_forms.connect_backend.open;
        header = header.child(
            Button::new(if form_open {
                "Close"
            } else {
                "Connect backend…"
            })
            .variant(ButtonVariant::Neutral)
            .disabled(!live)
            .on_press(move |s: &mut AppState| {
                let opening = !s.lane_forms.connect_backend.open;
                s.lane_forms.connect_backend.open = opening;
                if opening {
                    let targets = s.local_bind_targets();
                    let current_ok = targets
                        .iter()
                        .any(|t| t.key == s.lane_forms.connect_backend.target_key);
                    let f = &mut s.lane_forms.connect_backend;
                    f.consumer_scope.text = scope_prefill.clone();
                    f.listen_port = rune::TextEdit::default();
                    if !current_ok && let Some(t) = targets.first() {
                        f.target_key = t.key.clone();
                        f.target_port_override = t.observed.then_some(t.port);
                    }
                    if let Some(sel) = targets
                        .iter()
                        .find(|t| t.key == s.lane_forms.connect_backend.target_key)
                        .cloned()
                        && !s.can_pin_target(&sel)
                    {
                        s.lane_forms.connect_backend.mode_pin = false;
                    }
                }
            })
            .build(p.k)
            .key("bindings-toggle-connect"),
        );
    }

    let mut box_el = card(p)
        .key("backends-card")
        .child(header)
        .child(Divider::horizontal().build(p.k));
    if is_local && state.lane_forms.connect_backend.open {
        box_el = box_el.child(connect_backend_form(state, scope_name, p));
    }
    if bindings.is_empty() {
        let msg = if is_local {
            "No backends connected. Connect a local backend to give this scope a fixed loopback address."
        } else {
            "No backends observed for this peer scope."
        };
        return box_el.child(muted_note(msg, p));
    }

    for b in bindings {
        let shared = b.shared_target || b.consumer_count > 1;
        let mut head = wrap_row()
            .child(
                text(format!("{} on {}", b.service, b.machine))
                    .font(p.k.ty.ui_medium)
                    .color(p.text()),
            )
            .child(mode_badge(b, p));
        if shared {
            head = head.child(neutral_badge(
                &format!("Shared by {}", b.consumer_count.max(2)),
                p,
            ));
        }
        if let Some((lbl, true)) = binding_status_display(&b.status) {
            head = head.child(status_pill(lbl, p.warning_colors(), p));
        }
        let listen_row = wrap_row()
            .child(
                text(&b.listen_url)
                    .font(p.k.ty.mono)
                    .color(p.text())
                    .truncate_middle()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(copy_button(
                state,
                &format!("binding-copy-{}", b.binding_id),
                b.listen_url.clone(),
                p,
            ));

        let mut item = col()
            .key(format!("binding-row-{}", b.binding_id))
            .w_full()
            .min_w(0.0)
            .py(METRICS.gap_xs)
            .gap(METRICS.gap_xs)
            .child(head)
            .child(listen_row);
        if shared {
            item = item.child(muted_note("These frontends share one database.", p));
        }
        if b.status.eq_ignore_ascii_case("unavailable")
            && let Some(err) = &b.last_error
        {
            item = item.child(
                text(err)
                    .font(p.k.ty.small)
                    .color(p.warning_colors().fg)
                    .wrap()
                    .w_full(),
            );
        }
        if let Some(w) = state.binding_witnesses.get(&b.binding_id) {
            item = item.child(witness_block(w, p));
        }
        if live && b.is_local_owner(self_id) {
            item = item.child(binding_actions(b, "binding", true, p));
        }
        box_el = box_el.child(item);
    }
    box_el
}

/// Renders the **Used by** card showing bindings targeting this machine, folder, or attached port.
#[must_use]
pub(crate) fn used_by_card(
    state: &AppState,
    target_name: &str,
    target_qualified: &str,
    is_local: bool,
    owner: &str,
    always_show: bool,
    p: Paint,
) -> Option<El> {
    let bindings = state.bindings_targeting(target_name, target_qualified, is_local, owner);
    if bindings.is_empty() && !always_show {
        return None;
    }
    let live = state.is_live();
    let self_id = state.self_daemon_id();
    let has_broken = bindings.iter().any(|b| b.is_broken());
    let mut box_el = card(p)
        .key("used-by-card")
        .child(card_header(
            "Used by",
            binding_count_badge(bindings.len(), has_broken, p),
            3,
            true,
            METRICS.gap_sm,
            p,
        ))
        .child(Divider::horizontal().build(p.k));

    if bindings.is_empty() {
        return Some(box_el.child(muted_note("No frontends are connected to this target.", p)));
    }
    let is_shared = bindings.len() > 1
        || bindings
            .iter()
            .any(|b| b.shared_target || b.consumer_count > 1);
    if is_shared {
        let count = bindings
            .iter()
            .map(|b| b.consumer_count)
            .max()
            .unwrap_or(0)
            .max(bindings.len());
        box_el = box_el.child(
            text(format!(
                "Shared by {count} · These frontends share one database."
            ))
            .font(p.k.ty.small_medium)
            .color(p.warning_colors().fg)
            .wrap()
            .w_full(),
        );
    }
    for b in bindings {
        let mut head = wrap_row()
            .child(
                text(&b.consumer_scope)
                    .font(p.k.ty.ui_medium)
                    .color(p.text()),
            )
            .child(neutral_badge(&b.service, p))
            .child(mode_badge(b, p));
        if let Some((lbl, true)) = binding_status_display(&b.status) {
            head = head.child(status_pill(lbl, p.warning_colors(), p));
        }
        let mut item = col()
            .key(format!("used-by-row-{}", b.binding_id))
            .w_full()
            .min_w(0.0)
            .py(METRICS.gap_xs)
            .gap(METRICS.gap_xs)
            .child(head)
            .child(
                text(&b.listen_url)
                    .font(p.k.ty.mono)
                    .color(p.muted())
                    .truncate_middle(),
            );
        if let Some(w) = state.binding_witnesses.get(&b.binding_id) {
            item = item.child(witness_block(w, p));
        }
        if live && b.is_local_owner(self_id) {
            item = item.child(binding_actions(b, "used-by", false, p));
        }
        box_el = box_el.child(item);
    }
    Some(box_el)
}

//! Fleet Convergence: drift across enrolled hosts (each peer's `PeerClaimV2.release`) and
//! connected thin clients, the five-wave rollout builder with a local host dry run and a
//! two-step confirmed live run (preview and submit share one [`crate::fleet::FleetPlan`]), quarantine and snooze controls, and the running or recent
//! `host.upgrade.v1` / `fleet.converge.v1` Operations.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Field, SegmentedControl, TextInput};

use crate::fleet::{CHANNELS, CanaryPick, Drift, drift};
use crate::model::{DecisionItem, OperationItem};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{
    card, field_group, kv_row, labelled_switch, neutral_badge, status_pill, warning_banner,
};

/// The canary picker's last option: an explicit, acknowledged Wave 1 skip.
const SKIP_CANARY: &str = "No canary (skip Wave 1)";

const FLEET_CAPS: [&str; 3] = [
    sw_names::HOST_UPGRADE_V1,
    sw_names::FLEET_CONVERGE_V1,
    sw_names::RELEASE_QUARANTINE_V1,
];

/// The Fleet Convergence block of the Updates section.
#[must_use]
pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let mut out = col()
        .key("fleet-convergence")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(drift_card(state, p));
    if !state.updates.components.is_empty() {
        out = out.child(crate::ui::updates_components::fleet_components_card(
            &state.updates.components,
            state.updates.component_warning_count(),
            p,
        ));
    }
    out.child(rollout_card(state, p))
        .child(clients_card(state, p))
        .child(quarantine_card(state, p))
        .child(operations_card(state, p))
}

fn title(t: &str, badge: Option<El>, p: Paint) -> El {
    let mut r = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_md)
        .child(
            text(t)
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2)
                .grow(1.0),
        );
    if let Some(b) = badge {
        r = r.child(b);
    }
    r
}

fn caption(t: impl Into<String>, p: Paint) -> El {
    text(t.into())
        .font(p.k.ty.small)
        .color(p.muted())
        .wrap()
        .w_full()
}

fn drift_pill(d: Drift, p: Paint) -> El {
    let colors = match d {
        Drift::Current => p.success_colors(),
        Drift::Behind => p.warning_colors(),
        Drift::Ahead => p.info_colors(),
        Drift::Unknown => return neutral_badge(d.label(), p),
    };
    status_pill(d.label(), colors, p)
}

fn line_row(key: String, label: String, detail: String, trailing: El, p: Paint) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .min_h(METRICS.row_h)
        .items_center()
        .gap(METRICS.gap_md)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(label).font(p.k.ty.ui_medium).color(p.text()))
                .child(
                    text(detail)
                        .font(p.k.ty.mono)
                        .color(p.muted())
                        .wrap()
                        .w_full(),
                ),
        )
        .child(trailing)
}

fn drift_card(state: &AppState, p: Paint) -> El {
    let target = state.fleet.target(state.updates.host_update_available());
    let peers = &state.fleet.peers;
    let badge = (!target.is_empty() && !peers.is_empty()).then(|| {
        let behind = state.fleet.drifting(&target);
        let on = peers.len() - behind;
        let colors = if behind == 0 {
            p.success_colors()
        } else {
            p.warning_colors()
        };
        status_pill(&format!("{on} of {} on {target}", peers.len()), colors, p)
    });
    let mut c = card(p)
        .key("fleet-drift")
        .child(title("Fleet drift", badge, p));
    if peers.is_empty() {
        c = c.child(caption("No enrolled hosts reported a release yet.", p));
    }
    for peer in peers {
        let d = drift(peer.version.as_deref(), &target);
        let detail = [
            peer.version
                .clone()
                .unwrap_or_else(|| "version unknown".into()),
            peer.last_error
                .clone()
                .map(|e| format!("last error: {e}"))
                .unwrap_or_default(),
            peer.channel.clone().unwrap_or_default(),
            peer.platform.clone().unwrap_or_default(),
            peer.manifest_digest
                .clone()
                .map(|m| m.chars().take(19).collect())
                .unwrap_or_default(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let name = if peer.is_self {
            format!("{} (this host)", peer.name)
        } else {
            peer.name.clone()
        };
        c = c.child(line_row(
            format!("fleet-peer-{}", peer.daemon),
            name,
            detail,
            drift_pill(d, p),
            p,
        ));
    }
    c
}

fn clients_card(state: &AppState, p: Paint) -> El {
    let clients = &state.updates.snapshot.clients;
    let mut c = card(p)
        .key("fleet-clients")
        .child(title("Connected clients", None, p));
    if clients.is_empty() {
        c = c.child(caption(
            "No thin clients have registered with this host.",
            p,
        ));
    }
    for client in clients {
        let status = if !client.compatible {
            status_pill("Incompatible", p.warning_colors(), p)
        } else if client.reload_requested {
            status_pill("Reload asked", p.info_colors(), p)
        } else {
            drift_pill(
                drift(
                    Some(&client.version),
                    client
                        .available_version
                        .as_deref()
                        .unwrap_or(&client.version),
                ),
                p,
            )
        };
        let detail = format!(
            "{} · {} · {}",
            client.version, client.platform, client.update_driver
        );
        c = c.child(line_row(
            format!("fleet-client-{}", client.client_id),
            client.client_kind.clone(),
            detail,
            status,
            p,
        ));
    }
    c
}

fn rollout_card(state: &AppState, p: Paint) -> El {
    let form = &state.fleet.form;
    let live = state.is_live();
    let placeholder = state
        .updates
        .host_update_available()
        .unwrap_or("e.g. 0.45.0")
        .to_owned();
    let shown = state.fleet.peers.len().min(4);
    let mut canary_labels: Vec<String> = state
        .fleet
        .peers
        .iter()
        .take(shown)
        .map(|p| {
            if p.is_self {
                format!("{} (this host)", p.name)
            } else {
                p.name.clone()
            }
        })
        .collect();
    canary_labels.push(SKIP_CANARY.to_owned());
    let canary_idx = state
        .fleet
        .canary()
        .and_then(|c| {
            state
                .fleet
                .peers
                .iter()
                .take(shown)
                .position(|p| p.daemon == c)
        })
        .unwrap_or(shown);
    let canary_refs: Vec<&str> = canary_labels.iter().map(String::as_str).collect();
    let plan = state.fleet_plan();

    let mut c = card(p)
        .key("fleet-rollout")
        .child(title("Converge the fleet", None, p))
        .child(caption("Rolls one release out wave by wave. Each wave must pass its health gate before the next starts; a failure halts and quarantines the release.", p))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(METRICS.gap_md)
                .items_end()
                .flex_wrap()
                .child(field_group(
                    "Target version",
                    TextInput::new(&form.target_version)
                        .label("Target version")
                        .placeholder(placeholder)
                        .width(Some(180.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.fleet.form.target_version)
                        .build(p.k)
                        .key("fleet-target-version"),
                    p,
                ))
                .child(field_group(
                    "Channel",
                    {
                        let mut seg = SegmentedControl::new(&CHANNELS, Some(form.channel_idx))
                            .label("Release channel")
                            .width(Some(320.0))
                            .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                                s.fleet.form.channel_idx = idx;
                            });
                        if !live {
                            for i in 0..CHANNELS.len() {
                                seg = seg.segment_state(i, rune_kit::State::Disabled);
                            }
                        }
                        seg.build(p.k).key("fleet-channel")
                    },
                    p,
                ))
                .child(batch_size_field(state, p)),
        )
        .child(field_group(
            "Canary host",
            {
                let mut seg = SegmentedControl::new(&canary_refs, Some(canary_idx))
                    .label("Canary host")
                    .width(None)
                    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| {
                        s.fleet.form.canary = s
                            .fleet
                            .peers
                            .iter()
                            .take(4)
                            .nth(idx)
                            .map_or(CanaryPick::Skip, |p| CanaryPick::Host(p.daemon.clone()));
                    });
                if !live {
                    for i in 0..canary_refs.len() {
                        seg = seg.segment_state(i, rune_kit::State::Disabled);
                    }
                }
                seg.build(p.k).key("fleet-canary")
            },
            p,
        ));
    if state.fleet.canary().is_none() {
        c = c.child(
            Checkbox::new(form.skip_canary_ack)
                .label("Roll out with no canary: Wave 1 is skipped and no host proves the release first")
                .disabled(!live)
                .on_toggle(|s: &mut AppState| s.fleet.form.skip_canary_ack = !s.fleet.form.skip_canary_ack)
                .build(p.k)
                .key("fleet-skip-canary-ack"),
        );
    }
    match &plan {
        Ok(plan) => {
            let mut waves = row().w_full().min_w(0.0).gap(METRICS.gap_sm).flex_wrap();
            for (i, (label, n)) in plan.wave_counts().waves().into_iter().enumerate() {
                let chip = if n == 0 {
                    neutral_badge(&format!("{label}: 0"), p)
                } else {
                    status_pill(&format!("{label}: {n}"), p.info_colors(), p)
                };
                waves = waves.child(chip.key(format!("fleet-wave-{}", i + 1)));
            }
            c = c.child(waves);
        }
        Err(err) => {
            let key = if state.fleet.canary_is_local() {
                "fleet-canary-local"
            } else {
                "fleet-plan-error"
            };
            c = c.child(warning_banner(key, err, p));
        }
    }
    let defer = labelled_switch(
        "fleet-defer-offline",
        "Defer offline hosts until they reconnect",
        form.defer_offline,
        !live,
        |s: &mut AppState| s.fleet.form.defer_offline = !s.fleet.form.defer_offline,
        p,
    );
    let target_set = !state
        .fleet
        .target(state.updates.host_update_available())
        .is_empty();
    // `fleet.converge.v1` has no dry run: this checks the release on this host alone.
    let dry = Button::new(if form.dry_run_pending {
        "Checking…"
    } else {
        "Check local host (dry run)"
    })
    .variant(ButtonVariant::Outline)
    .disabled(!live || !target_set || form.dry_run_pending)
    .on_press(|s: &mut AppState| s.check_local_host_dry_run())
    .build(p.k)
    .key("fleet-dry-run");
    let converge = Button::new("Converge fleet")
        .variant(ButtonVariant::Danger)
        .disabled(!live || plan.is_err())
        .on_press(|s: &mut AppState| s.confirm_fleet_converge())
        .build(p.k)
        .key("fleet-converge");
    c.child(defer).child(
        row()
            .w_full()
            .justify_end()
            .gap(METRICS.gap_sm)
            .child(dry)
            .child(converge),
    )
}

/// Batch size as a `Field`: an invalid entry marks the input and shows the reason under it.
fn batch_size_field(state: &AppState, p: Paint) -> El {
    let error = state.fleet.batch_size().err();
    let input = TextInput::new(&state.fleet.form.batch_size)
        .label("Sandbox batch size")
        .placeholder("auto")
        .width(Some(90.0))
        .invalid(error.is_some())
        .on_edit(|s: &mut AppState| &mut s.fleet.form.batch_size)
        .build(p.k)
        .key("fleet-batch-size");
    // Labelled like its sibling fields; Field adds the inline error and its live region.
    let field = Field::new()
        .control(input)
        .error_opt(error)
        .build(p.k)
        .w(180.0)
        .key("fleet-batch-size-field");
    field_group("Batch size", field, p)
}

fn pending_convergence_decisions(state: &AppState) -> Vec<&DecisionItem> {
    let fleet_ops: Vec<&str> = fleet_operations(state)
        .iter()
        .map(|o| o.id.as_str())
        .collect();
    state
        .decisions
        .iter()
        .filter(|d| {
            fleet_ops.contains(&d.tree_root.as_str())
                || fleet_ops.contains(&d.operation.as_str())
                || ["upgrade", "converge", "release"]
                    .iter()
                    .any(|w| d.action.contains(w))
        })
        .collect()
}

fn quarantine_card(state: &AppState, p: Paint) -> El {
    let snap = &state.updates.snapshot;
    let live = state.is_live();
    let active: Vec<_> = snap.quarantines.iter().filter(|q| q.quarantined).collect();
    let mut c = card(p)
        .key("fleet-quarantine")
        .child(title("Quarantine & snooze", None, p));
    if active.is_empty() {
        c = c.child(caption("No release is quarantined.", p));
    }
    for q in active {
        let version = q.version.clone();
        let clear = Button::new("Clear quarantine")
            .variant(ButtonVariant::Outline)
            .disabled(!live)
            .on_press(move |s: &mut AppState| s.submit_quarantine(&version, "", true))
            .build(p.k)
            .key(format!("fleet-quarantine-clear-{}", q.version));
        c = c.child(line_row(
            format!("fleet-quarantine-{}", q.version),
            q.version.clone(),
            q.reason.clone(),
            clear,
            p,
        ));
    }
    let form = &state.fleet.form;
    c = c.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_sm)
            .items_end()
            .flex_wrap()
            .child(
                TextInput::new(&form.quarantine_version)
                    .label("Release version to quarantine")
                    .placeholder("Version")
                    .width(Some(120.0))
                    .on_edit(|s: &mut AppState| &mut s.fleet.form.quarantine_version)
                    .build(p.k)
                    .key("fleet-quarantine-version"),
            )
            .child(
                TextInput::new(&form.quarantine_reason)
                    .label("Quarantine reason")
                    .placeholder("Reason")
                    .width(Some(220.0))
                    .on_edit(|s: &mut AppState| &mut s.fleet.form.quarantine_reason)
                    .build(p.k)
                    .key("fleet-quarantine-reason"),
            )
            .child(
                Button::new("Quarantine release")
                    .variant(ButtonVariant::Warning)
                    .disabled(!live)
                    .on_press(|s: &mut AppState| {
                        let (v, r) = (
                            s.fleet.form.quarantine_version.text.clone(),
                            s.fleet.form.quarantine_reason.text.clone(),
                        );
                        s.submit_quarantine(&v, &r, false);
                    })
                    .build(p.k)
                    .key("fleet-quarantine-submit"),
            ),
    );
    for snooze in &snap.snoozes {
        c = c.child(kv_row(
            &format!("Snoozed {}", snooze.operation),
            &format!("until {}", snooze.until),
            p,
        ));
    }
    for d in pending_convergence_decisions(state) {
        let (op1, op2) = (d.operation.clone(), d.operation.clone());
        let buttons = row()
            .gap(METRICS.gap_xs)
            .child(
                Button::new("Snooze 1h")
                    .variant(ButtonVariant::Ghost)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_snooze(&op1, 3_600))
                    .build(p.k)
                    .key(format!("fleet-snooze-{}-1h", d.operation)),
            )
            .child(
                Button::new("Snooze 1d")
                    .variant(ButtonVariant::Ghost)
                    .disabled(!live)
                    .on_press(move |s: &mut AppState| s.submit_snooze(&op2, 86_400))
                    .build(p.k)
                    .key(format!("fleet-snooze-{}-1d", d.operation)),
            );
        let summary = if d.summary.is_empty() {
            d.action.clone()
        } else {
            d.summary.clone()
        };
        c = c.child(line_row(
            format!("fleet-decision-{}", d.operation),
            summary,
            d.operation.clone(),
            buttons,
            p,
        ));
    }
    c
}

fn fleet_operations(state: &AppState) -> Vec<&OperationItem> {
    state
        .operations
        .iter()
        .filter(|o| FLEET_CAPS.contains(&o.capability.as_str()))
        .take(8)
        .collect()
}

fn operations_card(state: &AppState, p: Paint) -> El {
    let ops = fleet_operations(state);
    let mut c = card(p)
        .key("fleet-operations")
        .child(title("Convergence activity", None, p));
    if ops.is_empty() {
        c = c.child(caption(
            "No host upgrade or fleet convergence has run from this desktop yet.",
            p,
        ));
    }
    for op in ops {
        let halted = op.terminal && !op.state.eq_ignore_ascii_case("succeeded");
        let colors = if halted {
            p.warning_colors()
        } else if op.terminal {
            p.success_colors()
        } else {
            p.info_colors()
        };
        let pill = status_pill(&crate::format::format_status_pill(&op.state), colors, p);
        c = c.child(line_row(
            format!("fleet-op-{}", op.id),
            op.summary.clone(),
            op.id.clone(),
            pill,
            p,
        ));
        if let Some(err) = &op.error {
            let next = "Check the canary's logs, quarantine the release if it is bad, then run a dry run before converging again.";
            c = c.child(warning_banner(
                format!("fleet-op-error-{}", op.id),
                &format!("Halted: {err} {next}"),
                p,
            ));
        }
    }
    c
}

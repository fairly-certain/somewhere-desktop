//! Machine detail URL/Port access sub-tab (live logs live in `machine_logs`).

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::ingress::{is_direct_open_access, is_http_or_https_url, open_validated_url};
use crate::model::MachineInfo;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::machine_ingress;
use crate::ui::shared::{card, copy_button, field_group, kv_row, warning_banner};

fn submit_preview_port(
    s: &mut AppState,
    machine_key: &str,
    machine: &str,
    instance: Option<String>,
) {
    let port: u16 = match s.preview_port_input.text.trim().parse() {
        Ok(p) if p > 0 => p,
        _ => {
            s.set_error("Enter a valid port number (1–65535).");
            return;
        }
    };
    s.resolve_preview_url(
        machine_key.to_owned(),
        machine.to_owned(),
        port,
        instance,
        true,
    );
}

fn submit_forward_port(s: &mut AppState, machine_key: &str, machine: &str, instance: &str) {
    if let Some(m) = s.find_machine_by_key(machine_key).cloned()
        && s.machine_ambiguous_for_local_intent(&m)
    {
        s.set_error(s.ambiguous_remote_machine_notice(&m));
        return;
    }
    let port: u16 = match s.forward_port_input.text.trim().parse() {
        Ok(p) if p > 0 => p,
        _ => {
            s.set_error("Enter a valid port number (1–65535).");
            return;
        }
    };
    let mut payload = serde_json::json!({
        "machine": machine,
        "guest_port": port,
        "listen_port": 0,
    });
    if !instance.is_empty() {
        payload["instance"] = serde_json::Value::String(instance.to_owned());
    }
    s.submit_intent(
        sw_names::MACHINE_FORWARD_V1,
        payload.to_string(),
        format!("Forward {machine} :{port}"),
        Some(machine_key.to_owned()),
        Some(port),
    );
}

pub(crate) fn access_tab(state: &AppState, m: &MachineInfo, p: Paint) -> El {
    let live = state.is_live();
    let reachable = state.is_peer_reachable(&m.owner, m.reachable);
    let ambiguous = state.machine_ambiguous_for_local_intent(m);
    let actionable = live && reachable && m.is_running() && !ambiguous;
    let is_local = m.is_local_owner(state.self_daemon_id());
    let ingress_eps = state.ingress_endpoints_for(m);
    let legacy_endpoints: Vec<_> = m
        .access_endpoints(state.self_daemon_id())
        .into_iter()
        .filter(|ep| !ingress_eps.iter().any(|iep| iep.port == ep.port))
        .collect();
    let has_any_endpoints = !ingress_eps.is_empty() || !legacy_endpoints.is_empty();

    let mut url_card_header = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text(if m.is_folder() {
                "Ports & URLs"
            } else {
                "Open a port in browser"
            })
            .font(p.card_title())
            .color(p.text())
            .role("heading")
            .level(3)
            .grow(1.0),
        );
    if m.is_folder() && is_local {
        let prefill_name = m.name.clone();
        url_card_header = url_card_header.child(
            Button::new("Attach port…")
                .variant(ButtonVariant::Neutral)
                .disabled(!live)
                .on_press(move |s: &mut AppState| {
                    s.show_create_machine = false;
                    s.lane_forms.add_folder.open = false;
                    let f = &mut s.lane_forms.attach_port;
                    f.open = true;
                    f.name.text = prefill_name.clone();
                    f.service = rune::TextEdit::default();
                    f.port = rune::TextEdit::default();
                    f.host_rewrite_localhost = true;
                })
                .build(p.k)
                .key("folder-attach-port"),
        );
    }
    url_card_header = url_card_header.child(
        Button::new("Refresh ingress")
            .variant(ButtonVariant::Outline)
            .icon(&icons::REFRESH)
            .disabled(!live)
            .on_press(|s: &mut AppState| {
                s.submit_ingress_observe(true);
                s.submit_ingress_bindings_observe();
            })
            .build(p.k)
            .key("machine-check-proxy"),
    );
    let mut url_card = card(p).child(url_card_header);
    url_card = url_card.child(Divider::horizontal().build(p.k));
    if ambiguous {
        url_card = url_card.child(warning_banner(
            "machine-access-ambiguous-banner",
            &state.ambiguous_remote_machine_notice(m),
            p,
        ));
    }

    if state.proxy_status.checked && !m.preview_capable {
        url_card = url_card.child(kv_row(
            "Local web proxy",
            &format!(
                "{} · {}",
                if state.proxy_status.running {
                    "Running"
                } else {
                    "Stopped"
                },
                state.proxy_status.detail
            ),
            p,
        ));
    }

    let unique_key = m.unique_key();
    let mk_submit = unique_key.clone();
    let m_submit = m.machine.clone();
    let i_submit = Some(m.provider_instance.clone());
    let mk_btn = unique_key.clone();
    let m_btn = m.machine.clone();
    let i_btn = Some(m.provider_instance.clone());

    if m.is_folder() {
        url_card = url_card.child(
            text("Ports attached to this folder open through the local mux URL without restarting your terminal server.")
                .font(p.k.ty.small)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        url_card = url_card
            .child(
                text("Enter any web port running inside this machine. Somewhere automatically chooses direct proxy, Tailnet tunnel, or cloud preview.")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_end()
                    .gap(METRICS.gap_sm)
                    .child(
                        field_group(
                            "Port",
                            TextInput::new(&state.preview_port_input)
                                .label("Preview port")
                                .placeholder("e.g. 3000, 8080, 30000")
                                .width(None)
                                .disabled(!actionable)
                                .on_edit(|s: &mut AppState| &mut s.preview_port_input)
                                .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                                    submit_preview_port(s, &mk_submit, &m_submit, i_submit.clone());
                                })
                                .build(p.k)
                                .key("machine-preview-port-input")
                                .w_full(),
                            p,
                        )
                        .grow(1.0),
                    )
                    .child(
                        Button::new("Resolve & open")
                            .variant(if !has_any_endpoints {
                                ButtonVariant::Contrast
                            } else {
                                ButtonVariant::Neutral
                            })
                            .icon(&icons::EXTERNAL)
                            .disabled(!actionable)
                            .on_press(move |s: &mut AppState| {
                                submit_preview_port(s, &mk_btn, &m_btn, i_btn.clone());
                            })
                            .build(p.k)
                            .key("machine-preview-resolve-open"),
                    ),
            );
    }

    if let Some(res) = &state.resolved_preview
        && (res.machine_key == unique_key
            || (is_local && !res.machine_key.contains(':') && res.machine == m.machine))
    {
        let self_id = state.self_daemon_id();
        let shown_in_endpoints = ingress_eps.iter().any(|ep| {
            ep.preferred_browser_url(self_id, &state.peer_labels, &state.ingress_runtime)
                .as_deref()
                == Some(res.url.as_str())
        }) || legacy_endpoints.iter().any(|ep| ep.url == res.url);
        if !shown_in_endpoints {
            url_card = url_card.child(machine_ingress::resolved_preview_row(
                state,
                res,
                live && !ambiguous,
                p,
            ));
        }
    }

    if !has_any_endpoints {
        let peer_name = state.peer_display_name(&m.owner);
        let empty_msg = if !m.reachable {
            format!(
                "Host {peer_name} is currently unreachable — reconnect this peer before opening ports."
            )
        } else if !m.is_running() {
            "Start this machine to advertise endpoints or open a port.".into()
        } else if !is_local && !m.preview_capable {
            format!(
                "This machine runs on {peer_name}. Enter a port above and press Enter or Resolve & open to tunnel straight into it over your Tailnet."
            )
        } else {
            "No endpoints advertised yet. Enter any port above and press Enter to open it in your browser.".into()
        };
        url_card = url_card.child(
            text(empty_msg)
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    } else {
        url_card = url_card.child(Divider::horizontal().build(p.k));
        let mut row_idx = 0usize;
        for ep in &ingress_eps {
            if let Some(el) = machine_ingress::ingress_endpoint_row(state, m, ep, row_idx, live, p)
            {
                url_card = url_card.child(el);
                row_idx += 1;
            }
        }
        for ep in legacy_endpoints {
            let idx = row_idx;
            row_idx += 1;
            let copy_u = ep.url.clone();
            let open_u = ep.url.clone();
            let needs_resolve = !is_direct_open_access(&ep.access);
            let res_mk = unique_key.clone();
            let res_machine = m.machine.clone();
            let res_inst = Some(m.provider_instance.clone());
            let ep_port = ep.port;
            let access_pill = machine_ingress::preview_access_pill(&ep.access, p);

            let btn_variant = if idx == 0 {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Neutral
            };
            let base_btn = Button::new("Open")
                .variant(btn_variant)
                .icon(&icons::EXTERNAL);
            let open_btn = if needs_resolve {
                base_btn
                    .disabled(!live || !reachable || ambiguous)
                    .on_press(move |s: &mut AppState| {
                        s.resolve_preview_url(
                            res_mk.clone(),
                            res_machine.clone(),
                            ep_port,
                            res_inst.clone(),
                            true,
                        );
                    })
                    .build(p.k)
                    .key(format!("machine-url-open-{idx}"))
            } else {
                base_btn
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        open_validated_url(s, tx, &open_u);
                    })
                    .build(p.k)
                    .key(format!("machine-url-open-{idx}"))
            };

            url_card = url_card.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .min_h(METRICS.row_h)
                    .items_center()
                    .gap(METRICS.gap_sm)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .items_center()
                                    .gap(METRICS.gap_sm)
                                    .child(
                                        text(format!("{} (:{})", ep.label, ep.port))
                                            .font(p.k.ty.ui_medium)
                                            .color(p.text()),
                                    )
                                    .child(access_pill),
                            )
                            .child(
                                text(ep.url)
                                    .font(p.k.ty.mono)
                                    .color(p.muted())
                                    .truncate_middle(),
                            ),
                    )
                    .child(copy_button(
                        state,
                        &format!("machine-url-copy-{idx}"),
                        copy_u,
                        p,
                    ))
                    .child(open_btn),
            );
        }
    }

    let active_fwds: Vec<_> = state
        .operations
        .iter()
        .filter(|o| {
            o.capability == sw_names::MACHINE_FORWARD_V1
                && !o.terminal
                && o.machine.as_deref().is_some_and(|om| {
                    om == unique_key || (is_local && !om.contains(':') && om == m.machine)
                })
        })
        .collect();
    let fwd_expanded = state.show_advanced_forward || !active_fwds.is_empty();

    let mut fwd_card = card(p).child(
        row()
            .w_full()
            .items_center()
            .gap(METRICS.gap_sm)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Advanced: Local TCP port forwarding")
                            .font(p.card_title())
                            .color(p.text())
                            .role("heading")
                            .level(3),
                    )
                    .child(
                        text("Bind a guest port to 127.0.0.1 on this computer for non-HTTP tools (databases, Redis, SSH).")
                            .font(p.k.ty.small)
                            .color(p.muted())
                            .wrap()
                            .w_full(),
                    ),
            )
            .child(
                Button::new(if fwd_expanded { "Hide" } else { "Show" })
                    .variant(ButtonVariant::Outline)
                    .icon(if fwd_expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    })
                    .on_press(|s: &mut AppState| {
                        s.show_advanced_forward = !s.show_advanced_forward;
                    })
                    .build(p.k)
                    .key("machine-forward-toggle"),
            ),
    );

    if fwd_expanded {
        let mk_fwd_submit = unique_key.clone();
        let m_fwd_submit = m.machine.clone();
        let i_fwd_submit = m.provider_instance.clone();
        let mk_fwd_btn = unique_key;
        let m_fwd_btn = m.machine.clone();
        let i_fwd_btn = m.provider_instance.clone();

        fwd_card = fwd_card.child(Divider::horizontal().build(p.k)).child(
            row()
                .w_full()
                .min_w(0.0)
                .items_end()
                .gap(METRICS.gap_sm)
                .child(field_group(
                    "Guest port",
                    TextInput::new(&state.forward_port_input)
                        .label("Guest port")
                        .placeholder("e.g. 5432, 6379, 8080")
                        .width(Some(200.0))
                        .disabled(!actionable)
                        .on_edit(|s: &mut AppState| &mut s.forward_port_input)
                        .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                            submit_forward_port(s, &mk_fwd_submit, &m_fwd_submit, &i_fwd_submit);
                        })
                        .build(p.k)
                        .key("machine-forward-port-input"),
                    p,
                ))
                .child(
                    Button::new("Forward port")
                        .variant(ButtonVariant::Neutral)
                        .disabled(!actionable)
                        .on_press(move |s: &mut AppState| {
                            submit_forward_port(s, &mk_fwd_btn, &m_fwd_btn, &i_fwd_btn);
                        })
                        .build(p.k)
                        .key("machine-forward-start"),
                ),
        );

        for op in active_fwds {
            let op_id = op.id.clone();
            let listen = op
                .forward_listen
                .clone()
                .unwrap_or_else(|| "Binding loopback…".into());
            let open_listen = listen.clone();
            let mut r = row()
                .w_full()
                .min_w(0.0)
                .min_h(METRICS.row_h)
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text(format!(":{} → {}", op.forward_port.unwrap_or(0), listen))
                        .font(p.k.ty.mono)
                        .color(p.text())
                        .truncate_middle()
                        .grow(1.0)
                        .min_w(0.0),
                );
            if is_http_or_https_url(&open_listen) {
                r = r.child(
                    Button::new("Open")
                        .variant(ButtonVariant::Neutral)
                        .icon(&icons::EXTERNAL)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            open_validated_url(s, tx, &open_listen);
                        })
                        .build(p.k)
                        .key(format!("fwd-open-{}", op.id)),
                );
            }
            r = r.child(
                Button::new("Stop forward")
                    .variant(ButtonVariant::Outline)
                    .disabled(!live || op.cancel_requested)
                    .on_press(move |s: &mut AppState| s.cancel_operation(&op_id))
                    .build(p.k)
                    .key(format!("fwd-stop-{}", op.id)),
            );
            fwd_card = fwd_card.child(r);
        }
    }

    let mut stack = col().w_full().min_w(0.0).gap(METRICS.gap_md);
    if !m.emulators.is_empty() {
        stack = stack.child(super::machine_emulators::section(state, m, p));
    }
    stack = stack
        .child(url_card)
        .child(machine_ingress::bindings::backends_card(
            state, &m.name, is_local, &m.owner, p,
        ));
    if let Some(used_by) = machine_ingress::bindings::used_by_card(
        state,
        &m.name,
        &m.machine,
        is_local,
        &m.owner,
        m.is_folder(),
        p,
    ) {
        stack = stack.child(used_by);
    }
    stack = stack.child(machine_ingress::shares_card(state, m, p));
    if is_local || state.active_persona_for(m).is_some() {
        stack = stack.child(machine_ingress::persona_card(state, m, p));
    }
    if let Some(grants_el) = machine_ingress::grants_card(state, m, p) {
        stack = stack.child(grants_el);
    }
    if m.is_folder() {
        stack
    } else {
        stack.child(fwd_card)
    }
}

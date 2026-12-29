//! Drawers for enrolling host folders, attaching running ports, and viewing standalone ports.

use rune::{El, FileDialogOptions, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Divider, TextInput};

use crate::bindings::{AddFolderForm, AttachPortForm, AttachedPortGroup};
use crate::ingress::sanitize_dns_label;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::machine_ingress::{bindings, listeners, standalone_endpoint_row};
use crate::ui::shared::{card, field_group, neutral_badge, scroll_pane, selection_bar};

fn parse_routes(raw: &str) -> Vec<String> {
    raw.split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn choose_folder(tx: &mut Tx) {
    let opts = FileDialogOptions {
        title: "Choose a folder to add".into(),
        ..FileDialogOptions::default()
    };
    tx.open_folder(opts, |s: &mut AppState, picked, _tx| {
        if let Ok(Some(path)) = picked {
            let path_str = path.to_string_lossy().into_owned();
            if s.lane_forms.add_folder.name.text.trim().is_empty()
                && let Some(base) = path.file_name().and_then(|n| n.to_str())
            {
                let suggested = sanitize_dns_label(base);
                if !suggested.is_empty() {
                    s.lane_forms.add_folder.name.text = suggested;
                }
            }
            s.lane_forms.add_folder.path.text = path_str;
        }
    });
}

fn submit_add_folder(s: &mut AppState) {
    let path = s.lane_forms.add_folder.path.text.trim().to_owned();
    if path.is_empty() {
        s.set_error("Choose a folder path to add.");
        return;
    }
    let name_raw = s.lane_forms.add_folder.name.text.trim().to_owned();
    let name = (!name_raw.is_empty()).then_some(name_raw.as_str());
    let routes = parse_routes(&s.lane_forms.add_folder.routes.text);
    s.submit_machine_enroll(&path, name, &routes);
    s.lane_forms.add_folder = AddFolderForm::default();
}

/// Renders the inline **Add folder…** drawer below the Machines toolbar.
#[must_use]
pub(crate) fn add_folder_drawer(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.lane_forms.add_folder;

    card(p)
        .key("add-folder-form")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(METRICS.gap_sm)
                .child(
                    text("Add folder")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .grow(1.0),
                )
                .child(
                    Button::new("Choose folder…")
                        .variant(ButtonVariant::Outline)
                        .disabled(!live)
                        .on_press(|_s: &mut AppState, tx: &mut Tx| choose_folder(tx))
                        .build(p.k)
                        .key("add-folder-choose"),
                ),
        )
        .child(
            text("Register a local folder so Somewhere can route ports and track backend connections without starting a VM.")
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
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    field_group(
                        "Folder path",
                        TextInput::new(&form.path)
                            .label("Folder path")
                            .placeholder("/path/to/project")
                            .width(None)
                            .disabled(!live)
                            .on_edit(|s: &mut AppState| &mut s.lane_forms.add_folder.path)
                            .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_add_folder(s))
                            .build(p.k)
                            .key("add-folder-path")
                            .w_full(),
                        p,
                    )
                    .grow(1.0),
                )
                .child(field_group(
                    "Name",
                    TextInput::new(&form.name)
                        .label("Folder name")
                        .placeholder("e.g. web-app")
                        .width(Some(180.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.lane_forms.add_folder.name)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_add_folder(s))
                        .build(p.k)
                        .key("add-folder-name"),
                    p,
                )),
        )
        .child(field_group(
            "Routes (optional)",
            TextInput::new(&form.routes)
                .label("Declared routes")
                .placeholder("e.g. web=5173, api=8080")
                .width(None)
                .disabled(!live)
                .on_edit(|s: &mut AppState| &mut s.lane_forms.add_folder.routes)
                .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_add_folder(s))
                .build(p.k)
                .key("add-folder-routes")
                .w_full(),
            p,
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    Button::new("Add folder")
                        .variant(ButtonVariant::Contrast)
                        .disabled(!live)
                        .on_press(submit_add_folder)
                        .build(p.k)
                        .key("add-folder-submit"),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.lane_forms.add_folder.open = false;
                        })
                        .build(p.k)
                        .key("add-folder-cancel"),
                ),
        )
}

fn submit_attach_port(s: &mut AppState) {
    let name = s.lane_forms.attach_port.name.text.trim().to_owned();
    let service = s.lane_forms.attach_port.service.text.trim().to_owned();
    if name.is_empty() {
        s.set_error("Enter a name for this attached port.");
        return;
    }
    if service.is_empty() {
        s.set_error("Enter a service name (for example web or api).");
        return;
    }
    let port: u16 = match s.lane_forms.attach_port.port.text.trim().parse() {
        Ok(p) if p >= 1024 => p,
        _ => {
            s.set_error("Enter a valid port number (1024–65535).");
            return;
        }
    };
    let rewrite = s.lane_forms.attach_port.host_rewrite_localhost;
    s.submit_ingress_attach(&name, &service, port, rewrite);
    s.lane_forms.attach_port = AttachPortForm::default();
}

/// Renders the inline **Attach port…** drawer below the Machines toolbar.
#[must_use]
pub(crate) fn attach_port_drawer(state: &AppState, p: Paint) -> El {
    let live = state.is_live();
    let form = &state.lane_forms.attach_port;
    let rewrite_on = form.host_rewrite_localhost;

    let mut drawer = card(p)
        .key("attach-port-form")
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(
                    text("Attach port")
                        .font(p.card_title())
                        .color(p.text())
                        .role("heading")
                        .level(3)
                        .grow(1.0),
                )
                .child(listeners::scan_ports_button(state, live, p)),
        )
        .child(
            text("Expose a server you already started in your terminal through the local mux URL.")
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
                .flex_wrap()
                .gap(METRICS.gap_sm)
                .child(field_group(
                    "Name",
                    TextInput::new(&form.name)
                        .label("Name")
                        .placeholder("e.g. web-app")
                        .width(Some(180.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.lane_forms.attach_port.name)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_attach_port(s))
                        .build(p.k)
                        .key("attach-port-name"),
                    p,
                ))
                .child(field_group(
                    "Service",
                    TextInput::new(&form.service)
                        .label("Service")
                        .placeholder("web")
                        .width(Some(160.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.lane_forms.attach_port.service)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_attach_port(s))
                        .build(p.k)
                        .key("attach-port-service"),
                    p,
                ))
                .child(field_group(
                    "Port",
                    TextInput::new(&form.port)
                        .label("Port")
                        .placeholder("5173")
                        .width(Some(120.0))
                        .disabled(!live)
                        .on_edit(|s: &mut AppState| &mut s.lane_forms.attach_port.port)
                        .on_submit(|s: &mut AppState, _tx: &mut Tx| submit_attach_port(s))
                        .build(p.k)
                        .key("attach-port-number"),
                    p,
                )),
        );
    if let Some(picker) = listeners::discovered_ports_picker(state, live, p) {
        drawer = drawer.child(picker);
    }
    drawer.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .child(
                Button::new(if rewrite_on {
                    "Host → localhost: On"
                } else {
                    "Host → localhost: Off"
                })
                .variant(if rewrite_on {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!live)
                .on_press(|s: &mut AppState| {
                    s.lane_forms.attach_port.host_rewrite_localhost =
                        !s.lane_forms.attach_port.host_rewrite_localhost;
                })
                .build(p.k)
                .key("attach-port-host-rewrite"),
            )
            .child(
                Button::new("Attach port")
                    .variant(ButtonVariant::Contrast)
                    .disabled(!live)
                    .on_press(submit_attach_port)
                    .build(p.k)
                    .key("attach-port-submit"),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| {
                        s.lane_forms.attach_port.open = false;
                    })
                    .build(p.k)
                    .key("attach-port-cancel"),
            ),
    )
}

/// Appends the `ATTACHED PORTS · N` section to the Machines list pane when present.
pub(crate) fn append_attached_ports_section(state: &AppState, mut rows_col: El, p: Paint) -> El {
    let attached_groups = state.standalone_attached_groups();
    if attached_groups.is_empty() {
        return rows_col;
    }
    rows_col = rows_col.child(
        row()
            .key("machines-group-attached-ports")
            .w_full()
            .px(METRICS.gap_xs)
            .pt(METRICS.gap_sm)
            .pb(2.0)
            .child(
                text(format!("ATTACHED PORTS · {}", attached_groups.len()))
                    .font(p.k.ty.small_medium)
                    .color(p.muted())
                    .role("heading")
                    .level(3),
            ),
    );
    for group in &attached_groups {
        let selected = state.selected_attached_port.as_deref() == Some(group.key.as_str());
        let (fill, border) = if selected {
            (p.bg_elevated(), p.border_strong())
        } else {
            (p.bg_subtle(), p.border())
        };
        let host_label = if group.local {
            "local".to_owned()
        } else {
            state.peer_display_name(&group.owner)
        };
        let ports_summary = group
            .endpoints
            .iter()
            .map(|ep| format!("{} :{}", ep.service, ep.port))
            .collect::<Vec<_>>()
            .join(", ");
        let sel_key = group.key.clone();
        rows_col = rows_col.child(
            row()
                .key(format!("attached-row-{}", group.key))
                .role("button")
                .label(format!("Select attached port group {}", group.machine))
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
                    s.selected_attached_port = Some(sel_key.clone());
                    s.selected_machine = None;
                    s.confirm_action = None;
                })
                .child(selection_bar(selected, p))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(&group.machine)
                                .font(p.k.ty.mono)
                                .color(p.text())
                                .truncate(),
                        )
                        .child(
                            text(format!("{ports_summary} · {host_label}"))
                                .font(p.k.ty.small)
                                .color(p.muted())
                                .truncate(),
                        ),
                )
                .child(neutral_badge("Attached", p)),
        );
    }
    rows_col
}

/// Toolbar action buttons for adding a folder or attaching a running port.
pub(crate) fn lane_toolbar_buttons(state: &AppState, live: bool, p: Paint) -> (El, El) {
    let folder_btn = Button::new(if state.lane_forms.add_folder.open {
        "Close folder"
    } else {
        "Add folder…"
    })
    .variant(ButtonVariant::Outline)
    .disabled(!live)
    .on_press(|s: &mut AppState| {
        let open = !s.lane_forms.add_folder.open;
        s.lane_forms.add_folder.open = open;
        if open {
            s.show_create_machine = false;
            s.lane_forms.attach_port.open = false;
        }
    })
    .build(p.k)
    .key("machines-toggle-add-folder");

    let port_btn = Button::new(if state.lane_forms.attach_port.open {
        "Close port"
    } else {
        "Attach port…"
    })
    .variant(ButtonVariant::Outline)
    .disabled(!live)
    .on_press(|s: &mut AppState| {
        let open = !s.lane_forms.attach_port.open;
        s.lane_forms.attach_port.open = open;
        if open {
            s.show_create_machine = false;
            s.lane_forms.add_folder.open = false;
            s.lane_forms.attach_port.host_rewrite_localhost = true;
        }
    })
    .build(p.k)
    .key("machines-toggle-attach-port");

    (folder_btn, port_btn)
}

/// Renders the detail pane for a standalone `_observed` attached-port group.
#[must_use]
pub(crate) fn standalone_attached_detail(
    state: &AppState,
    group: &AttachedPortGroup,
    p: Paint,
) -> El {
    let live = state.is_live();
    let host_label = if group.local {
        "local".to_owned()
    } else {
        state.peer_display_name(&group.owner)
    };

    let mut header = row()
        .key("attached-detail-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(&group.machine)
                        .font(p.detail_title())
                        .color(p.text())
                        .role("heading")
                        .level(2),
                )
                .child(
                    text(format!("Attached port · {host_label}"))
                        .font(p.k.ty.small)
                        .color(p.muted()),
                ),
        )
        .child(neutral_badge("Attached port", p));
    if !group.local {
        header = header.child(neutral_badge(&host_label, p));
    }

    let mut ports_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Ports & URLs")
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(3)
                .grow(1.0),
        );
    if group.local {
        let prefill_name = group.machine.clone();
        ports_header = ports_header.child(
            Button::new("Attach another port…")
                .variant(ButtonVariant::Outline)
                .disabled(!live)
                .on_press(move |s: &mut AppState| {
                    s.show_create_machine = false;
                    s.lane_forms.add_folder.open = false;
                    let f = &mut s.lane_forms.attach_port;
                    f.open = true;
                    f.name.text = prefill_name.clone();
                    f.service = TextEdit::default();
                    f.port = TextEdit::default();
                    f.host_rewrite_localhost = true;
                })
                .build(p.k)
                .key("attached-add-another-port"),
        );
    }

    let mut ports_card = card(p)
        .key("attached-ports-card")
        .child(ports_header)
        .child(Divider::horizontal().build(p.k));

    for (idx, ep) in group.endpoints.iter().enumerate() {
        if let Some(el) = standalone_endpoint_row(state, ep, idx, live, p) {
            ports_card = ports_card.child(el);
        }
    }

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_md)
        .child(ports_card)
        .child(bindings::backends_card(
            state,
            &group.machine,
            group.local,
            &group.owner,
            p,
        ));
    if let Some(used_by) = bindings::used_by_card(
        state,
        &group.machine,
        &group.machine,
        group.local,
        &group.owner,
        true,
        p,
    ) {
        body = body.child(used_by);
    }

    col()
        .key("attached-detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .gap(METRICS.gap_sm)
        .child(header)
        .child(scroll_pane(
            "attached-detail-area",
            "attached-detail-scroll",
            body,
            p,
        ))
}

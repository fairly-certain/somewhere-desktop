//! On-demand local listening TCP port picker for the **Attach port…** drawer.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;

const MAX_LISTENER_CHIPS: usize = 12;

/// On-demand scan button shown in the **Attach port…** drawer header.
#[must_use]
pub(crate) fn scan_ports_button(state: &AppState, live: bool, p: Paint) -> El {
    let scanning = state.lane_forms.attach_port.scanning;
    Button::new(if scanning {
        "Scanning…"
    } else {
        "Scan local ports"
    })
    .variant(ButtonVariant::Outline)
    .icon(&icons::REFRESH)
    .disabled(!live || scanning)
    .on_press(|s: &mut AppState| s.submit_ingress_listeners_observe())
    .build(p.k)
    .key("attach-port-scan")
}

/// Renders discovered local listening port quick-pick chips or the empty-scan hint.
#[must_use]
pub(crate) fn discovered_ports_picker(state: &AppState, live: bool, p: Paint) -> Option<El> {
    let form = &state.lane_forms.attach_port;
    if form.discovered.is_empty() {
        if form.scanned_once && !form.scanning {
            return Some(
                text("No local listening TCP ports (>= 1024) found. Enter a port manually above.")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full()
                    .key("attach-port-empty-scan"),
            );
        }
        return None;
    }

    let current_port = form.port.text.trim();
    let mut chips = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs);
    for item in form.discovered.iter().take(MAX_LISTENER_CHIPS) {
        let port_str = item.port.to_string();
        let active = current_port == port_str;
        let suggested = item.suggested_label();
        let hint_suffix = suggested
            .as_deref()
            .map_or_else(String::new, |h| format!(" · {h}"));
        let label = format!(
            ":{} · {}{}{}",
            item.port,
            item.process_name,
            hint_suffix,
            if item.attached { " (attached)" } else { "" }
        );
        chips = chips.child(
            Button::new(label)
                .variant(if active {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .disabled(!live)
                .on_press(move |s: &mut AppState| {
                    let f = &mut s.lane_forms.attach_port;
                    f.port.text = port_str.clone();
                    if f.name.text.trim().is_empty()
                        && let Some(ref hint) = suggested
                    {
                        f.name.text = hint.clone();
                    }
                    if f.service.text.trim().is_empty() {
                        f.service.text = "web".into();
                    }
                })
                .build(p.k)
                .key(format!("attach-port-pick-{}-{}", item.port, item.pid)),
        );
    }

    Some(
        col()
            .key("attach-port-discovered")
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .child(
                text("Detected local ports")
                    .font(p.field_label())
                    .color(p.muted()),
            )
            .child(chips)
            .child(
                text("Folder names are suggestions from the process working directory, not ownership.")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            ),
    )
}

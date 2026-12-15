//! Access badges and actions for resolved machine previews.
use crate::ingress::{is_direct_open_access, open_validated_url};
use crate::model::ResolvedPreview;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{copy_button, neutral_badge, status_pill};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant};

/// Semantic access badge for preview and legacy endpoints (`SD-PREVIEW-01`).
#[must_use]
pub(crate) fn preview_access_pill(access: &str, p: Paint) -> El {
    match access {
        "resolve" | "token_url" => status_pill("Token preview", p.info_colors(), p),
        "tailnet_tunnel" => status_pill("Tailnet tunnel", p.info_colors(), p),
        "local_cloud_ingress_mux" => status_pill("Cloud ingress (mux)", p.info_colors(), p),
        s if s.starts_with("local_cloud_ingress") => {
            status_pill("Cloud ingress", p.info_colors(), p)
        }
        "tailnet_ingress_mux" => status_pill("Tailnet ingress (mux)", p.info_colors(), p),
        s if s.starts_with("tailnet_ingress") => status_pill("Tailnet ingress", p.info_colors(), p),
        "forward" => status_pill("Loopback proxy", p.warning_colors(), p),
        _ => neutral_badge("Direct", p),
    }
}

/// Renders the most recently resolved preview URL with inline `Copy` and `Open` buttons.
#[must_use]
pub(crate) fn resolved_preview_row(
    state: &AppState,
    res: &ResolvedPreview,
    live: bool,
    p: Paint,
) -> El {
    let copy_url = res.url.clone();
    let direct_open = is_direct_open_access(&res.access) || res.access == "forward";
    let open_btn = if direct_open {
        let open_u = res.url.clone();
        Button::new("Open")
            .variant(ButtonVariant::Neutral)
            .icon(&icons::EXTERNAL)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                open_validated_url(s, tx, &open_u);
            })
            .build(p.k)
            .key("machine-resolved-preview-open")
    } else {
        let mk = res.machine_key.clone();
        let m = res.machine.clone();
        let inst = res.instance.clone();
        let port = res.port;
        Button::new("Open")
            .variant(ButtonVariant::Neutral)
            .icon(&icons::EXTERNAL)
            .disabled(!live)
            .on_press(move |s: &mut AppState| {
                s.resolve_preview_url(mk.clone(), m.clone(), port, inst.clone(), true);
            })
            .build(p.k)
            .key("machine-resolved-preview-open")
    };

    row()
        .key("machine-resolved-preview-row")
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
                        .flex_wrap()
                        .gap(METRICS.gap_sm)
                        .child(
                            text(format!("Last resolved (:{})", res.port))
                                .font(p.k.ty.ui_medium)
                                .color(p.text()),
                        )
                        .child(preview_access_pill(&res.access, p)),
                )
                .child(
                    text(&res.url)
                        .font(p.k.ty.mono)
                        .color(p.muted())
                        .truncate_middle(),
                ),
        )
        .child(copy_button(
            state,
            "machine-resolved-preview-copy",
            copy_url,
            p,
        ))
        .child(open_btn)
}

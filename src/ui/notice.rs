//! Floating bottom-right notification & error alert overlay (`notice_banner` and `overlay_toast_region`).
//!
//! Uses an explicit bounded card width + `.shrink()` column + `.wrap_anywhere().max_lines(4)` so
//! info toasts never collapse to zero width and arbitrarily long daemon refusal strings, hex IDs,
//! or UUIDs never overflow past the card or viewport bounds.

use rune::{El, LiveRegion, Spring, SpringPair, Transition, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::copy_button;

const MAX_SPLIT_TITLE_CHARS: usize = 48;
const NOTICE_SPRING: Spring = Spring::snappy(0.28, 0.0);

/// Splits `"Action title: detailed body"` when the prefix before `": "` is concise (`<= 48` chars).
#[must_use]
fn split_notice_title_body(message: &str, is_error: bool) -> (Option<&str>, &str) {
    if let Some((head, tail)) = message.split_once(": ") {
        let head = head.trim();
        let tail = tail.trim();
        if !head.is_empty() && !tail.is_empty() && head.chars().count() <= MAX_SPLIT_TITLE_CHARS {
            return (Some(head), tail);
        }
    }
    if is_error {
        (Some("Something went wrong"), message)
    } else {
        (None, message)
    }
}

/// Returns true when an error message only restates that `swd` is unreachable/offline.
#[must_use]
pub(crate) fn is_daemon_unreachable_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("swd is not answering")
        || lower.contains("daemon unreachable")
        || lower.contains("daemon is offline")
        || lower.contains("local daemon is offline")
}

/// Floating bottom-right overlay container pinned on left, right, and bottom edges so cards
/// stay bounded inside narrow viewports and never cover page headers, banners, or tab bars
/// (`pin` signature is `left, top, right, bottom`).
#[must_use]
pub(crate) fn overlay_toast_region(items: Vec<El>) -> El {
    col()
        .key("overlay-toast-region")
        .role("region")
        .label("Notifications")
        .pin(
            Some(METRICS.notice_inset),
            None,
            Some(20.0),
            Some(METRICS.notice_inset),
        )
        .items_end()
        .gap(METRICS.gap_xs)
        .children(items)
}

/// Elevated bottom-right notification or error alert card.
#[must_use]
pub(crate) fn notice_banner(state: &AppState, message: &str, is_error: bool, p: Paint) -> El {
    let colors = if is_error {
        p.danger_colors()
    } else {
        p.info_colors()
    };
    let (title, body) = split_notice_title_body(message, is_error);

    let mut text_col = col().grow(1.0).shrink().min_w(0.0).gap(2.0);
    if let Some(title_str) = title {
        text_col = text_col.child(
            text(title_str)
                .key("notice-title")
                .font(p.k.ty.ui_medium)
                .color(colors.fg)
                .truncate()
                .w_full(),
        );
    }
    text_col = text_col.child(
        text(body)
            .key("notice-message")
            .font(p.k.ty.small)
            .color(p.text())
            .wrap_anywhere()
            .max_lines(4)
            .selectable(true)
            .w_full(),
    );

    let dismiss_btn = Button::new("")
        .variant(ButtonVariant::Ghost)
        .icon(&icons::CLOSE)
        .on_press(move |s: &mut AppState| {
            if is_error {
                s.last_error = None;
                s.last_error_detail = None;
            } else {
                s.toast = None;
            }
        })
        .build(p.k)
        .key("dismiss-banner")
        .label("Dismiss notification")
        .help("Dismiss");

    let top_row = row()
        .key("notice-top")
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .items_start()
        .child(
            el().key("notice-accent")
                .w(METRICS.accent_bar_w)
                .self_stretch()
                .min_h(16.0)
                .radius(2.0)
                .fill(colors.fg),
        )
        .child(text_col)
        .child(dismiss_btn);

    let mut card = col()
        .key(if is_error {
            "error-banner"
        } else {
            "toast-banner"
        })
        .role(if is_error { "alert" } else { "status" })
        .live_region(if is_error {
            LiveRegion::Assertive
        } else {
            LiveRegion::Polite
        })
        .label(message)
        .min_w(0.0)
        .padding(METRICS.gap_md)
        .gap(METRICS.gap_sm)
        .radius(p.k.radius.md)
        .fill(p.bg_elevated())
        .border(1.0, colors.border)
        .clip_rounded(p.k.radius.md)
        // Rises in subtly on a short spring when a click raises it. Rune lands it at
        // once under Reduce Motion and for commits no input caused (polls, headless snaps).
        .transition(
            Transition::offset(0.0, 8.0)
                .combined(Transition::opacity())
                .springs(SpringPair::new(NOTICE_SPRING, NOTICE_SPRING)),
        );

    // Use a bounded full width (not `w_fit()`) so `text_col`'s `grow(1).shrink().min_w(0)`
    // never collapses to ~0 px in Rune flex layout.
    card = if is_error {
        card.w_full().max_w(METRICS.notice_error_w)
    } else {
        card.w_full().max_w(METRICS.notice_info_w)
    };
    card = card.child(top_row);

    if is_error {
        let copy_payload = state
            .last_error_detail
            .as_deref()
            .unwrap_or(message)
            .to_owned();
        let actions = row()
            .key("notice-actions")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(METRICS.gap_sm)
            .pl(METRICS.accent_bar_w + METRICS.gap_sm)
            .child(copy_button(state, "copy-error-banner", copy_payload, p));
        card = card.child(actions);
    }

    p.k.elevate(card, &p.k.elevation.floating)
}

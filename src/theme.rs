//! Semantic design tokens and layout metrics for `somewhere-desktop`.
//!
//! All colours, typography, radii, and elevation come from `rune-theme-opencode`'s
//! `Kit` data layer so light/dark adaptation and accessibility contrast stay
//! centralised. View modules never introduce raw colour literals or off-scale
//! spacing numbers (enforced by `scripts/check-design-tokens.py`).

use rune::{Color, TextStyle};
use rune_kit::{Kit, StateColors};

/// 4 pt spatial scale and named structural dimensions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Metrics {
    pub(crate) sidebar_w: f32,
    pub(crate) sidebar_top_mac: f32,
    pub(crate) window_w: f32,
    pub(crate) window_h: f32,
    pub(crate) list_w: f32,
    pub(crate) kv_label_w: f32,
    pub(crate) log_h: f32,
    pub(crate) pad_outer: f32,
    pub(crate) pad_card: f32,
    pub(crate) gap_xs: f32,
    pub(crate) gap_sm: f32,
    pub(crate) gap_md: f32,
    pub(crate) row_h: f32,
    pub(crate) nav_row_h: f32,
    pub(crate) dot_size: f32,
    pub(crate) accent_bar_w: f32,
    pub(crate) notice_error_w: f32,
    pub(crate) notice_info_w: f32,
    pub(crate) notice_inset: f32,
}

pub(crate) const METRICS: Metrics = Metrics {
    sidebar_w: 204.0,
    sidebar_top_mac: 34.0,
    window_w: 1120.0,
    window_h: 720.0,
    list_w: 228.0,
    kv_label_w: 148.0,
    log_h: 248.0,
    pad_outer: 16.0,
    pad_card: 16.0,
    gap_xs: 4.0,
    gap_sm: 8.0,
    gap_md: 16.0,
    row_h: 30.0,
    nav_row_h: 32.0,
    dot_size: 8.0,
    accent_bar_w: 3.0,
    notice_error_w: 420.0,
    notice_info_w: 360.0,
    notice_inset: 16.0,
};

/// Resolved theme tokens for a single frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Paint {
    pub(crate) k: &'static Kit,
    pub(crate) dark: bool,
}

impl Paint {
    #[must_use]
    pub(crate) fn new(dark: bool) -> Self {
        Self {
            k: themed_kit(dark),
            dark,
        }
    }

    #[must_use]
    pub(crate) fn bg_shell(self) -> Color {
        self.k.c.bg_deep
    }

    /// Translucent sidebar tint (`alpha < 1.0`) over [`rune::SystemMaterial::Sidebar`], so
    /// Wayland compositor blur, Windows 11 Acrylic, and macOS vibrancy activate while keeping
    /// sidebar text readable over varied wallpapers.
    #[must_use]
    pub(crate) fn bg_sidebar_material(self) -> Color {
        self.k.c.bg_deep.alpha(if self.dark { 0.80 } else { 0.86 })
    }

    #[must_use]
    pub(crate) fn bg_panel(self) -> Color {
        self.k.c.bg_base
    }

    #[must_use]
    pub(crate) fn bg_subtle(self) -> Color {
        self.k.c.layer_01
    }

    #[must_use]
    pub(crate) fn bg_elevated(self) -> Color {
        self.k.c.layer_02
    }

    #[must_use]
    pub(crate) fn border(self) -> Color {
        self.k.c.border_muted
    }

    #[must_use]
    pub(crate) fn border_strong(self) -> Color {
        self.k.c.border_strong
    }

    /// Contrasting outline for off-state switches (>= 3:1 WCAG 1.4.11 non-text contrast
    /// against both `bg_panel` and `bg_subtle` in light and dark themes).
    #[must_use]
    pub(crate) fn switch_off_border(self) -> Color {
        self.k.c.text_muted
    }

    #[must_use]
    pub(crate) fn focus_ring(self) -> Color {
        self.k.c.border_focus
    }

    #[must_use]
    pub(crate) fn text(self) -> Color {
        self.k.c.text_base
    }

    #[must_use]
    pub(crate) fn muted(self) -> Color {
        self.k.c.text_muted
    }

    #[must_use]
    pub(crate) fn accent(self) -> Color {
        rune_theme_opencode::scale("amber", self.dark, 9)
    }

    // Rune mixes in linear light. Cap the luminance of light-mode status ink
    // without changing the hue or washing out the background and border.
    fn status(self, mut colors: StateColors) -> StateColors {
        let luminance = colors.fg.luminance();
        if !self.dark && luminance > 0.13 {
            colors.fg = colors.fg.mix(Color::BLACK, 1.0 - 0.13 / luminance);
        }
        colors
    }

    #[must_use]
    pub(crate) fn success_colors(self) -> StateColors {
        self.status(self.k.c.success)
    }

    #[must_use]
    pub(crate) fn warning_colors(self) -> StateColors {
        self.status(self.k.c.warning)
    }

    #[must_use]
    pub(crate) fn danger_colors(self) -> StateColors {
        self.status(self.k.c.danger)
    }

    #[must_use]
    pub(crate) fn info_colors(self) -> StateColors {
        self.status(self.k.c.info)
    }

    /// Distinct top-level page heading (H1, 20 / 26).
    #[must_use]
    pub(crate) fn page_title(self) -> TextStyle {
        TextStyle {
            size: 20.0,
            tracking: -0.25,
            ..self.k.ty.body_medium
        }
        .lh(26.0)
    }

    /// Detail-pane object heading (H2, 16 / 22), e.g. selected machine name.
    #[must_use]
    pub(crate) fn detail_title(self) -> TextStyle {
        TextStyle {
            size: 16.0,
            tracking: -0.15,
            ..self.k.ty.body_medium
        }
        .lh(22.0)
    }

    /// Card section heading (H3, 13 / 20 medium).
    #[must_use]
    pub(crate) fn card_title(self) -> TextStyle {
        self.k.ty.ui_medium
    }

    /// Persistent visible form-field label (11 / 16 medium).
    #[must_use]
    pub(crate) fn field_label(self) -> TextStyle {
        self.k.ty.small_medium.lh(16.0)
    }
}

fn themed_kit(dark: bool) -> &'static Kit {
    static DARK: std::sync::LazyLock<Kit> = std::sync::LazyLock::new(|| build_kit(true));
    static LIGHT: std::sync::LazyLock<Kit> = std::sync::LazyLock::new(|| build_kit(false));
    if dark { &DARK } else { &LIGHT }
}

fn build_kit(dark: bool) -> Kit {
    use rune::theme::hex;
    let mut k = rune_theme_opencode::kit(dark).clone();
    if dark {
        // Override muted dark-mode defaults: upstream opencode uses `#5c5c5c` for `bg_contrast`,
        // `#ffffff0f` for neutral/danger buttons, and `#282828` for unchecked checkbox borders.
        k.c.bg_contrast = hex("#f2f2f4").unwrap_or(Color::WHITE);
        k.c.text_contrast = hex("#141416").unwrap_or(Color::BLACK);
        k.c.icon_contrast = hex("#141416").unwrap_or(Color::BLACK);
        k.c.contrast_hover = Color::BLACK.alpha(0.09);
        k.c.contrast_pressed = Color::BLACK.alpha(0.17);
        k.c.bg_button_neutral = hex("#2c2c32").unwrap_or(k.c.bg_button_neutral);
        k.c.danger.fg = hex("#ff8a86").unwrap_or(k.c.danger.fg);
        k.c.border_weak = hex("#8a8a92").unwrap_or(k.c.text_muted);
    } else {
        // Ensure unchecked checkboxes remain clearly outlined (>= 3:1) on light card surfaces.
        k.c.border_weak = hex("#74747c").unwrap_or(k.c.text_muted);
    }
    k
}

#[cfg(test)]
mod status_tests {
    use super::*;

    fn contrast_ratio(fg: Color, bg: Color) -> f32 {
        let l1 = fg.luminance();
        let l2 = bg.luminance();
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn status_text_has_contrast_on_cards_and_tinted_badges() {
        for dark in [false, true] {
            let p = Paint::new(dark);
            for colors in [
                p.success_colors(),
                p.warning_colors(),
                p.danger_colors(),
                p.info_colors(),
            ] {
                for base in [p.bg_panel(), p.bg_subtle()] {
                    let bg = base.mix(colors.bg, colors.bg.a);
                    let ratio = contrast_ratio(colors.fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "dark={dark}, ink={}, contrast={ratio}",
                        colors.fg.hex()
                    );
                }
            }
        }
    }

    #[test]
    fn buttons_and_unchecked_checkboxes_meet_contrast_in_both_themes() {
        for dark in [false, true] {
            let p = Paint::new(dark);
            let primary = contrast_ratio(p.k.c.text_contrast, p.k.c.bg_contrast);
            assert!(
                primary >= 7.0,
                "dark={dark}: primary button contrast too low ({primary:.2})"
            );
            for base in [p.bg_panel(), p.bg_subtle()] {
                let neutral_bg = base.mix(p.k.c.bg_button_neutral, p.k.c.bg_button_neutral.a);
                let danger = contrast_ratio(p.k.c.danger.fg, neutral_bg);
                assert!(
                    danger >= 4.5,
                    "dark={dark}: danger button contrast too low ({danger:.2})"
                );
                let checkbox_edge = contrast_ratio(p.k.c.border_weak, base);
                assert!(
                    checkbox_edge >= 3.0,
                    "dark={dark}: unchecked checkbox border contrast too low ({checkbox_edge:.2})"
                );
            }
        }
    }
}

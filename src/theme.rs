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
            k: rune_theme_opencode::kit(dark),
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

    #[must_use]
    pub(crate) fn success_colors(self) -> StateColors {
        let mut c = self.k.c.success;
        // Strengthen light-theme pill foreground from ~3.97:1 to >5.5:1 (WCAG 2.2 AA 4.5:1).
        if !self.dark {
            c.fg = c.fg.mix(Color::BLACK, 0.35);
        }
        c
    }

    #[must_use]
    pub(crate) fn warning_colors(self) -> StateColors {
        let mut c = self.k.c.warning;
        if !self.dark {
            c.fg = c.fg.mix(Color::BLACK, 0.25);
        }
        c
    }

    #[must_use]
    pub(crate) fn danger_colors(self) -> StateColors {
        let mut c = self.k.c.danger;
        if !self.dark {
            c.fg = c.fg.mix(Color::BLACK, 0.20);
        }
        c
    }

    #[must_use]
    pub(crate) fn info_colors(self) -> StateColors {
        let mut c = self.k.c.info;
        if !self.dark {
            c.fg = c.fg.mix(Color::BLACK, 0.20);
        }
        c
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

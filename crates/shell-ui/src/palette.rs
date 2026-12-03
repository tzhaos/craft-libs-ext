//! Canonical ArtCraft Suite dual-theme semantic palette (`S01`: Studio Light × Neutral Graphite Dark).

use egui::{Color32, CornerRadius, Stroke, Visuals};

/// Unified ArtCraft Suite visual tokens shared across LoreCraft, ZipCraft, and TextCraft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CraftPalette {
    pub is_dark: bool,
    /// Continuous window background & seamless titlebar floor (`#ECEFF4` Light / `#111216` Dark).
    pub floor: Color32,
    /// Elevated floating island surface (`#FFFFFF` Light / `#191A1F` Dark).
    pub panel: Color32,
    /// Subtle sub-header strip inside an island (`#F7F9FB` Light / `#1D1E24` Dark).
    pub panel_hdr: Color32,
    /// Neutral chip / input background (`#F2F4F7` Light / `#202229` Dark).
    pub chip: Color32,
    /// Subtle hover fill.
    pub hover: Color32,
    /// Selected list row / active option fill (`#ECF0F9` Light / `#232632` Dark).
    pub selected: Color32,
    /// Selected outline (`#C5D2EA` Light / `#363C52` Dark).
    pub selected_border: Color32,
    /// 1px structural island & control border (`#D8DDE6` Light / `#282A33` Dark).
    pub border: Color32,
    /// 1px internal hairline divider (`#E8ECF3` Light / `#22242C` Dark).
    pub divider: Color32,
    /// Primary text ink (`#181C24` Light / `#EBECEF` Dark).
    pub text: Color32,
    /// Secondary text ink (`#525B6D` Light / `#9A9CA8` Dark).
    pub text_sec: Color32,
    /// Muted metadata / caption ink (`#838D9F` Light / `#666875` Dark).
    pub text_muted: Color32,
    /// Inverted monochrome active pill fill (`#1F2430` Light / `#E4E6EC` Dark).
    pub active_bg: Color32,
    /// Inverted monochrome active pill foreground (`#FFFFFF` Light / `#111216` Dark).
    pub active_fg: Color32,
    /// Sole primary brand CTA accent (`#2B458F` Light / `#465EA8` Dark).
    pub accent: Color32,
    /// Readable accent ink on panel backgrounds.
    pub accent_text: Color32,
    /// Soft tinted accent fill (`#EDF2FA` Light / `#1C2438` Dark).
    pub accent_soft: Color32,
    /// Soft accent hairline border (`#C4D3EE` Light / `#314166` Dark).
    pub accent_border: Color32,
    /// Foreground on primary accent CTA (`#FFFFFF`).
    pub on_accent: Color32,
    /// Calibrated dark optical stage for image comparison.
    pub optical_bg: Color32,
    // Mineral semantic status tokens (ok / warn / err / info / fx)
    pub ok: Color32,
    pub ok_bg: Color32,
    pub ok_wash: Color32,
    pub ok_border: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub warn_wash: Color32,
    pub warn_border: Color32,
    pub err: Color32,
    pub err_bg: Color32,
    pub err_wash: Color32,
    pub err_border: Color32,
    pub info: Color32,
    pub info_bg: Color32,
    pub info_border: Color32,
    pub fx: Color32,
    pub fx_bg: Color32,
    pub fx_wash: Color32,
    pub fx_border: Color32,
    pub conflict_fg: Color32,
    pub conflict_bg: Color32,
    pub conflict_border: Color32,
    // Syntax highlight tokens
    pub syn_kw: Color32,
    pub syn_str: Color32,
    pub syn_num: Color32,
    pub syn_fn: Color32,
    pub syn_cmt: Color32,
}

impl CraftPalette {
    /// Returns the canonical Studio Light or Neutral Graphite Dark suite palette.
    #[must_use]
    pub const fn new(is_dark: bool) -> Self {
        if is_dark { Self::dark() } else { Self::light() }
    }

    /// Studio Light palette (`#ECEFF4` floor + `#FFFFFF` floating islands + `#2B458F` primary CTA).
    #[must_use]
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            floor: Color32::from_rgb(0xEC, 0xEF, 0xF4),
            panel: Color32::WHITE,
            panel_hdr: Color32::from_rgb(0xF7, 0xF9, 0xFB),
            chip: Color32::from_rgb(0xF2, 0xF4, 0xF7),
            hover: Color32::from_rgb(0xE8, 0xEC, 0xF3),
            selected: Color32::from_rgb(0xEC, 0xF0, 0xF9),
            selected_border: Color32::from_rgb(0xC5, 0xD2, 0xEA),
            border: Color32::from_rgb(0xD8, 0xDD, 0xE6),
            divider: Color32::from_rgb(0xE8, 0xEC, 0xF3),
            text: Color32::from_rgb(0x18, 0x1C, 0x24),
            text_sec: Color32::from_rgb(0x52, 0x5B, 0x6D),
            text_muted: Color32::from_rgb(0x83, 0x8D, 0x9F),
            active_bg: Color32::from_rgb(0x1F, 0x24, 0x30),
            active_fg: Color32::WHITE,
            accent: Color32::from_rgb(0x2B, 0x45, 0x8F),
            accent_text: Color32::from_rgb(0x2B, 0x45, 0x8F),
            accent_soft: Color32::from_rgb(0xED, 0xF2, 0xFA),
            accent_border: Color32::from_rgb(0xC4, 0xD3, 0xEE),
            on_accent: Color32::WHITE,
            optical_bg: Color32::from_rgb(0x16, 0x18, 0x1D),
            ok: Color32::from_rgb(0x2E, 0x73, 0x53),
            ok_bg: Color32::from_rgb(0xF0, 0xF6, 0xF3),
            ok_wash: Color32::from_rgb(0xF5, 0xFA, 0xF7),
            ok_border: Color32::from_rgb(0xCB, 0xE0, 0xD5),
            warn: Color32::from_rgb(0x8E, 0x68, 0x29),
            warn_bg: Color32::from_rgb(0xF7, 0xF3, 0xEB),
            warn_wash: Color32::from_rgb(0xFB, 0xF9, 0xF3),
            warn_border: Color32::from_rgb(0xE3, 0xD6, 0xBC),
            err: Color32::from_rgb(0xA8, 0x3B, 0x44),
            err_bg: Color32::from_rgb(0xF8, 0xEF, 0xEF),
            err_wash: Color32::from_rgb(0xFB, 0xF6, 0xF6),
            err_border: Color32::from_rgb(0xE6, 0xCC, 0xCC),
            info: Color32::from_rgb(0x3B, 0x5E, 0x8C),
            info_bg: Color32::from_rgb(0xEF, 0xF3, 0xF8),
            info_border: Color32::from_rgb(0xCA, 0xD7, 0xE8),
            fx: Color32::from_rgb(0x49, 0x52, 0x9A),
            fx_bg: Color32::from_rgb(0xEF, 0xF0, 0xF8),
            fx_wash: Color32::from_rgb(0xF5, 0xF6, 0xFB),
            fx_border: Color32::from_rgb(0xD2, 0xD6, 0xEB),
            conflict_fg: Color32::from_rgb(0x9E, 0x4E, 0x1F),
            conflict_bg: Color32::from_rgb(0xFA, 0xF0, 0xE8),
            conflict_border: Color32::from_rgb(0xDF, 0xBC, 0xA4),
            syn_kw: Color32::from_rgb(0x1A, 0x56, 0xB0),
            syn_str: Color32::from_rgb(0x18, 0x79, 0x4E),
            syn_num: Color32::from_rgb(0xA1, 0x5C, 0x00),
            syn_fn: Color32::from_rgb(0x6E, 0x3E, 0xC4),
            syn_cmt: Color32::from_rgb(0x83, 0x8D, 0x9F),
        }
    }

    /// Neutral Graphite Dark palette (`#111216` floor + `#191A1F` floating islands + `#465EA8` primary CTA).
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            floor: Color32::from_rgb(0x11, 0x12, 0x16),
            panel: Color32::from_rgb(0x19, 0x1A, 0x1F),
            panel_hdr: Color32::from_rgb(0x1D, 0x1E, 0x24),
            chip: Color32::from_rgb(0x20, 0x22, 0x29),
            hover: Color32::from_rgb(0x26, 0x28, 0x32),
            selected: Color32::from_rgb(0x23, 0x26, 0x32),
            selected_border: Color32::from_rgb(0x36, 0x3C, 0x52),
            border: Color32::from_rgb(0x28, 0x2A, 0x33),
            divider: Color32::from_rgb(0x22, 0x24, 0x2C),
            text: Color32::from_rgb(0xEB, 0xEC, 0xEF),
            text_sec: Color32::from_rgb(0x9A, 0x9C, 0xA8),
            text_muted: Color32::from_rgb(0x66, 0x68, 0x75),
            active_bg: Color32::from_rgb(0xE4, 0xE6, 0xEC),
            active_fg: Color32::from_rgb(0x11, 0x12, 0x16),
            accent: Color32::from_rgb(0x46, 0x5E, 0xA8),
            accent_text: Color32::from_rgb(0x8E, 0xA5, 0xE8),
            accent_soft: Color32::from_rgb(0x1C, 0x24, 0x38),
            accent_border: Color32::from_rgb(0x31, 0x41, 0x66),
            on_accent: Color32::WHITE,
            optical_bg: Color32::from_rgb(0x0B, 0x0C, 0x0F),
            ok: Color32::from_rgb(0x5E, 0xA8, 0x82),
            ok_bg: Color32::from_rgb(0x18, 0x24, 0x1E),
            ok_wash: Color32::from_rgb(0x17, 0x21, 0x1C),
            ok_border: Color32::from_rgb(0x27, 0x45, 0x37),
            warn: Color32::from_rgb(0xC4, 0x9A, 0x52),
            warn_bg: Color32::from_rgb(0x25, 0x20, 0x17),
            warn_wash: Color32::from_rgb(0x21, 0x1D, 0x16),
            warn_border: Color32::from_rgb(0x44, 0x38, 0x25),
            err: Color32::from_rgb(0xC9, 0x6A, 0x70),
            err_bg: Color32::from_rgb(0x29, 0x1A, 0x1C),
            err_wash: Color32::from_rgb(0x24, 0x18, 0x1A),
            err_border: Color32::from_rgb(0x4A, 0x2B, 0x2F),
            info: Color32::from_rgb(0x7C, 0x9B, 0xC4),
            info_bg: Color32::from_rgb(0x1A, 0x22, 0x2E),
            info_border: Color32::from_rgb(0x2D, 0x3D, 0x54),
            fx: Color32::from_rgb(0x96, 0xA0, 0xE0),
            fx_bg: Color32::from_rgb(0x1F, 0x22, 0x34),
            fx_wash: Color32::from_rgb(0x1C, 0x1F, 0x2E),
            fx_border: Color32::from_rgb(0x34, 0x39, 0x57),
            conflict_fg: Color32::from_rgb(0xD9, 0x8E, 0x5F),
            conflict_bg: Color32::from_rgb(0x2B, 0x1D, 0x15),
            conflict_border: Color32::from_rgb(0x5E, 0x3C, 0x28),
            syn_kw: Color32::from_rgb(0x7C, 0xB4, 0xF5),
            syn_str: Color32::from_rgb(0x7E, 0xDF, 0x97),
            syn_num: Color32::from_rgb(0xEE, 0xBF, 0x5B),
            syn_fn: Color32::from_rgb(0xB4, 0x9B, 0xEA),
            syn_cmt: Color32::from_rgb(0x66, 0x68, 0x75),
        }
    }

    /// Applies the unified ArtCraft Suite visuals to `egui::Context`.
    pub fn apply_visuals(&self, ctx: &egui::Context) {
        let mut v = if self.is_dark { Visuals::dark() } else { Visuals::light() };
        v.panel_fill = self.floor;
        v.window_fill = self.panel;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.window_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = self.chip;
        v.faint_bg_color = self.panel_hdr;
        v.selection.bg_fill = self.selected;
        v.selection.stroke = Stroke::new(1.0, self.selected_border);
        v.widgets.noninteractive.bg_fill = self.panel;
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.divider);
        v.widgets.inactive.bg_fill = self.chip;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.hovered.bg_fill = self.hover;
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, self.selected_border);
        v.widgets.active.bg_fill = self.selected;
        v.widgets.active.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        ctx.set_visuals(v);
        let theme = if self.is_dark { egui::Theme::Dark } else { egui::Theme::Light };
        ctx.style_mut_of(theme, |s| {
            s.interaction.selectable_labels = true;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_palettes_have_distinct_floor_and_panel() {
        let l = CraftPalette::light();
        let d = CraftPalette::dark();
        assert!(!l.is_dark);
        assert!(d.is_dark);
        assert_ne!(l.floor, l.panel);
        assert_ne!(d.floor, d.panel);
        assert_ne!(l.active_bg, l.active_fg);
        assert_ne!(d.active_bg, d.active_fg);
    }
}

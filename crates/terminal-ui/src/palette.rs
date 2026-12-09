//! Antigravity-aligned Light and Dark terminal color themes and 256-color ANSI resolver.

use craft_terminal::TerminalColor;
use egui::Color32;
use serde::{Deserialize, Serialize};

/// Built-in curated terminal color schemes for TermCraft and FileCraft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalThemePreset {
    #[default]
    FluentDark,
    FluentLight,
    OneDark,
    TokyoNight,
    Campbell,
}

impl TerminalThemePreset {
    #[must_use]
    pub const fn all() -> [Self; 5] {
        [Self::FluentDark, Self::FluentLight, Self::OneDark, Self::TokyoNight, Self::Campbell]
    }

    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::FluentDark => "Fluent 深色",
            Self::FluentLight => "Fluent 浅色",
            Self::OneDark => "One Dark",
            Self::TokyoNight => "Tokyo Night",
            Self::Campbell => "Windows Campbell",
        }
    }

    #[must_use]
    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::FluentLight)
    }
}

/// Complete color palette for rendering a [`crate::TerminalWidget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTheme {
    pub is_dark: bool,
    pub background: Color32,
    pub foreground: Color32,
    pub cursor: Color32,
    pub cursor_text: Color32,
    pub selection_bg: Color32,
    pub match_bg: Color32,
    pub active_match_bg: Color32,
    pub scrollbar_track: Color32,
    pub scrollbar_thumb: Color32,
    pub overlay_bg: Color32,
    pub overlay_border: Color32,
    pub muted_text: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub ansi: [Color32; 16],
}

impl TerminalTheme {
    #[must_use]
    pub fn for_dark(is_dark: bool) -> Self {
        if is_dark { Self::antigravity_dark() } else { Self::antigravity_light() }
    }

    #[must_use]
    pub fn from_preset(preset: TerminalThemePreset) -> Self {
        match preset {
            TerminalThemePreset::FluentDark => Self::antigravity_dark(),
            TerminalThemePreset::FluentLight => Self::antigravity_light(),
            TerminalThemePreset::OneDark => Self::one_dark(),
            TerminalThemePreset::TokyoNight => Self::tokyo_night(),
            TerminalThemePreset::Campbell => Self::campbell(),
        }
    }

    /// Fluent 2 Studio Light terminal palette (`#FAFBFD` recessed paper canvas, crisp ink).
    #[must_use]
    pub fn antigravity_light() -> Self {
        Self {
            is_dark: false,
            background: Color32::from_rgb(0xFA, 0xFB, 0xFD),
            foreground: Color32::from_rgb(0x1F, 0x23, 0x28),
            cursor: Color32::from_rgb(0x00, 0x5F, 0xB8),
            cursor_text: Color32::WHITE,
            selection_bg: Color32::from_rgba_unmultiplied(0x00, 0x5F, 0xB8, 0x30),
            match_bg: Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 0x45),
            active_match_bg: Color32::from_rgba_unmultiplied(0x25, 0x63, 0xEB, 0x60),
            scrollbar_track: Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x0A),
            scrollbar_thumb: Color32::from_rgba_unmultiplied(0x18, 0x1A, 0x1F, 0x38),
            overlay_bg: Color32::from_rgb(0xFA, 0xFA, 0xFA),
            overlay_border: Color32::from_rgb(0xE4, 0xE5, 0xE7),
            muted_text: Color32::from_rgb(0x6E, 0x74, 0x80),
            accent: Color32::from_rgb(0x00, 0x5F, 0xB8),
            accent_soft: Color32::from_rgb(0xEB, 0xF4, 0xFF),
            ansi: [
                Color32::from_rgb(0x1F, 0x23, 0x28), // 0 black
                Color32::from_rgb(0xC9, 0x3B, 0x36), // 1 red
                Color32::from_rgb(0x1A, 0x7F, 0x37), // 2 green
                Color32::from_rgb(0x9A, 0x67, 0x00), // 3 yellow
                Color32::from_rgb(0x25, 0x63, 0xEB), // 4 blue
                Color32::from_rgb(0x82, 0x50, 0xDF), // 5 magenta
                Color32::from_rgb(0x0B, 0x7A, 0x8C), // 6 cyan
                Color32::from_rgb(0x65, 0x6D, 0x76), // 7 white
                Color32::from_rgb(0x57, 0x60, 0x6A), // 8 bright black
                Color32::from_rgb(0xDC, 0x26, 0x26), // 9 bright red
                Color32::from_rgb(0x16, 0xA3, 0x4A), // 10 bright green
                Color32::from_rgb(0xB4, 0x53, 0x09), // 11 bright yellow
                Color32::from_rgb(0x3B, 0x82, 0xF6), // 12 bright blue
                Color32::from_rgb(0x93, 0x33, 0xEA), // 13 bright magenta
                Color32::from_rgb(0x08, 0x91, 0xB2), // 14 bright cyan
                Color32::from_rgb(0x11, 0x13, 0x17), // 15 bright white
            ],
        }
    }

    /// Fluent 2 Obsidian Dark terminal palette (`#141518` recessed canvas, vibrant accessible ANSI).
    #[must_use]
    pub fn antigravity_dark() -> Self {
        Self {
            is_dark: true,
            background: Color32::from_rgb(0x14, 0x15, 0x18),
            foreground: Color32::from_rgb(0xE8, 0xEA, 0xF0),
            cursor: Color32::from_rgb(0x60, 0xCD, 0xFF),
            cursor_text: Color32::from_rgb(0x11, 0x12, 0x15),
            selection_bg: Color32::from_rgba_unmultiplied(0x60, 0xCD, 0xFF, 0x3C),
            match_bg: Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 0x45),
            active_match_bg: Color32::from_rgba_unmultiplied(0x60, 0xA5, 0xFA, 0x78),
            scrollbar_track: Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x0C),
            scrollbar_thumb: Color32::from_rgba_unmultiplied(0xE8, 0xEA, 0xF0, 0x3C),
            overlay_bg: Color32::from_rgb(0x1D, 0x1F, 0x25),
            overlay_border: Color32::from_rgb(0x2D, 0x30, 0x3A),
            muted_text: Color32::from_rgb(0x8C, 0x93, 0xA3),
            accent: Color32::from_rgb(0x60, 0xCD, 0xFF),
            accent_soft: Color32::from_rgb(0x1D, 0x35, 0x49),
            ansi: [
                Color32::from_rgb(0x27, 0x2A, 0x34), // 0 black
                Color32::from_rgb(0xF8, 0x71, 0x71), // 1 red
                Color32::from_rgb(0x4A, 0xDE, 0x80), // 2 green
                Color32::from_rgb(0xFB, 0xBF, 0x24), // 3 yellow
                Color32::from_rgb(0x60, 0xA5, 0xFA), // 4 blue
                Color32::from_rgb(0xC0, 0x84, 0xFC), // 5 magenta
                Color32::from_rgb(0x22, 0xD3, 0xEE), // 6 cyan
                Color32::from_rgb(0xCB, 0xD5, 0xE1), // 7 white
                Color32::from_rgb(0x6B, 0x72, 0x80), // 8 bright black
                Color32::from_rgb(0xFC, 0xA5, 0xA5), // 9 bright red
                Color32::from_rgb(0x86, 0xEF, 0xAC), // 10 bright green
                Color32::from_rgb(0xFD, 0xE0, 0x47), // 11 bright yellow
                Color32::from_rgb(0x93, 0xC5, 0xFD), // 12 bright blue
                Color32::from_rgb(0xD8, 0xB4, 0xFE), // 13 bright magenta
                Color32::from_rgb(0x67, 0xE8, 0xF9), // 14 bright cyan
                Color32::from_rgb(0xF8, 0xFA, 0xFC), // 15 bright white
            ],
        }
    }

    /// Atom One Dark Pro inspired terminal palette.
    #[must_use]
    pub fn one_dark() -> Self {
        Self {
            background: Color32::from_rgb(0x1E, 0x21, 0x27),
            foreground: Color32::from_rgb(0xAB, 0xB2, 0xBF),
            cursor: Color32::from_rgb(0x52, 0x8B, 0xFF),
            accent: Color32::from_rgb(0x61, 0xAF, 0xEF),
            accent_soft: Color32::from_rgb(0x23, 0x34, 0x4B),
            ..Self::antigravity_dark()
        }
    }

    /// Tokyo Night terminal palette.
    #[must_use]
    pub fn tokyo_night() -> Self {
        Self {
            background: Color32::from_rgb(0x1A, 0x1B, 0x26),
            foreground: Color32::from_rgb(0xC0, 0xCA, 0xF5),
            cursor: Color32::from_rgb(0x7A, 0xA2, 0xF7),
            accent: Color32::from_rgb(0x7A, 0xA2, 0xF7),
            accent_soft: Color32::from_rgb(0x24, 0x2F, 0x4E),
            ..Self::antigravity_dark()
        }
    }

    /// Classic Windows Terminal Campbell palette.
    #[must_use]
    pub fn campbell() -> Self {
        Self {
            background: Color32::from_rgb(0x0C, 0x0C, 0x0C),
            foreground: Color32::from_rgb(0xCC, 0xCC, 0xCC),
            cursor: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            accent: Color32::from_rgb(0x60, 0xCD, 0xFF),
            accent_soft: Color32::from_rgb(0x1D, 0x35, 0x49),
            ..Self::antigravity_dark()
        }
    }

    /// Resolves a [`TerminalColor`] into a concrete [`Color32`].
    #[must_use]
    pub fn resolve(&self, color: TerminalColor, is_fg: bool) -> Color32 {
        match color {
            TerminalColor::Default => {
                if is_fg {
                    self.foreground
                } else {
                    self.background
                }
            }
            TerminalColor::Indexed(idx) => self.resolve_indexed(idx),
            TerminalColor::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        }
    }

    #[must_use]
    pub fn resolve_indexed(&self, idx: u8) -> Color32 {
        if idx < 16 {
            return self.ansi[usize::from(idx)];
        }
        if idx >= 232 {
            let level = 8u8.saturating_add((idx - 232).saturating_mul(10));
            return Color32::from_rgb(level, level, level);
        }
        let cube = idx - 16;
        let r = cube_component(cube / 36);
        let g = cube_component((cube % 36) / 6);
        let b = cube_component(cube % 6);
        Color32::from_rgb(r, g, b)
    }

    /// Applies dim attenuation to a foreground color.
    #[must_use]
    pub fn dim_color(&self, fg: Color32) -> Color32 {
        let [r, g, b, a] = fg.to_array();
        let [br, bg, bb, _] = self.background.to_array();
        Color32::from_rgba_unmultiplied(blend_channel(r, br), blend_channel(g, bg), blend_channel(b, bb), a)
    }
}

const fn cube_component(step: u8) -> u8 {
    match step {
        0 => 0,
        1 => 95,
        2 => 135,
        3 => 175,
        4 => 215,
        _ => 255,
    }
}

const fn blend_channel(fg: u8, bg: u8) -> u8 {
    (((fg as u16) * 6 + (bg as u16) * 4) / 10) as u8
}

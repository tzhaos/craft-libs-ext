//! Unified ArtCraft Suite Design System & Shared UI Primitives (`craft-shell-ui`).
//!
//! Provides a single source of truth across LoreCraft, ZipCraft, TextCraft, and future Craft
//! desktop workstations:
//! - [`CraftPalette`]: Studio Light (`#ECEFF4` / `#FFFFFF` / `#2B458F`) & Neutral Graphite Dark (`#111216` / `#191A1F` / `#465EA8`)
//! - [`island`]: Floating elevated rounded island panels (`radius = 8`, `1px` border, `6px` gaps), embedded `26px` footers, and draggable `6px` gutter splitters
//! - [`controls`]: Mathematically centered buttons, inverted monochrome filter/tab pills, hairline metadata chips, segmented toggles, and underline tabs
//! - [`overlays`]: Anchored floating dropdown frames, compact auto-height command palette, modal scrim, and two-column settings shell

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod controls;
pub mod island;
pub mod overlays;
pub mod palette;
pub mod toast;
pub mod updater_ui;

pub use crate::controls::{
    ButtonSpec, ButtonTone, CheckState, ChipStyle, centered_row, craft_button, intent_checkbox, inverted_filter_chip, paint_hairline,
    paint_hairline_chip, segmented_toggle, underline_tabs,
};
pub use crate::island::{
    CRAFT_FOOTER_H, CRAFT_GAP, CRAFT_ISLAND_RADIUS, CRAFT_TITLE_H, IslandFooterSpec, SplitGutterSpec, island_frame, show_craft_island,
    show_island_footer, show_split_gutter,
};
pub use crate::overlays::{
    CommandPaletteItem, SettingsNavItem, dismiss_dropdown_on_outside_click, dropdown_frame, modal_scrim, settings_option_pill,
    show_command_palette_card, show_settings_shell,
};
pub use crate::palette::CraftPalette;
pub use crate::toast::{ToastItem, ToastManager, ToastTone, show_toast_stack};
pub use crate::updater_ui::{
    UpdateActionButton, UpdateBannerModel, UpdateBannerTone, UpdatePrefsDraft, UpdateProgressBar, UpdateSettingsCopy, UpdateSettingsOutcome,
    UpdateSettingsState, UpdateUiAction, show_update_settings_section, show_update_toast,
};

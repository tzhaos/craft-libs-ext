//! Reusable ArtCraft `egui` terminal emulator widget (`craft-terminal-ui`).
//!
//! Renders any [`craft_terminal::TerminalSession`] with Antigravity Light/Dark palettes,
//! full ANSI 16/256/TrueColor support, CJK double-width alignment, mouse text selection,
//! scrollback indicator, inline search overlay, and VT100/xterm keyboard forwarding.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod palette;
pub mod render;
pub mod state;
pub mod widget;

pub use crate::palette::{TerminalTheme, TerminalThemePreset};
pub use crate::render::CellMetrics;
pub use crate::state::{TerminalAction, TerminalViewState};
pub use crate::widget::TerminalWidget;

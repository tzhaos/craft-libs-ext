//! Core headless terminal data types: grid dimensions, colors, styled cells, cursor, and snapshots.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::input::MouseProtocolMode;
use crate::osc::ShellPromptPhase;

/// Logical terminal grid dimensions in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl TerminalSize {
    pub const MIN_COLS: u16 = 8;
    pub const MIN_ROWS: u16 = 2;

    #[must_use]
    pub const fn new(cols: u16, rows: u16) -> Self {
        let clamped_cols = if cols < Self::MIN_COLS { Self::MIN_COLS } else { cols };
        let clamped_rows = if rows < Self::MIN_ROWS { Self::MIN_ROWS } else { rows };
        Self { cols: clamped_cols, rows: clamped_rows }
    }
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { cols: 120, rows: 32 }
    }
}

/// Color specification emitted by the VT parser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalColor {
    #[default]
    Default,
    /// Standard ANSI 0..15 or 256-color xterm palette index.
    Indexed(u8),
    /// 24-bit TrueColor RGB.
    Rgb(u8, u8, u8),
}

impl TerminalColor {
    #[must_use]
    pub(crate) const fn from_vt(color: vt100::Color) -> Self {
        match color {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(idx) => Self::Indexed(idx),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

/// Styling flags and colors for a single terminal cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellStyle {
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

/// Snapshot of a single rendered cell in the visible terminal viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellSnapshot {
    pub text: String,
    pub style: CellStyle,
    pub is_wide: bool,
    pub is_wide_continuation: bool,
}

impl CellSnapshot {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// Snapshot of a single terminal row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSnapshot {
    pub cells: Vec<CellSnapshot>,
    pub wrapped: bool,
}

impl RowSnapshot {
    /// Extracts trimmed plain text for this row, skipping wide continuation cells.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut out = String::with_capacity(self.cells.len());
        for cell in &self.cells {
            if cell.is_wide_continuation {
                continue;
            }
            if cell.text.is_empty() {
                out.push(' ');
            } else {
                out.push_str(&cell.text);
            }
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out
    }
}

/// Visual cursor shape preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Bar,
    Block,
    Underline,
}

/// Cursor position and visibility snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CursorSnapshot {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

/// Lifecycle state of a terminal session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalState {
    Running,
    Exited(Option<i32>),
    Static,
    Failed(String),
}

impl TerminalState {
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Immutable snapshot of the current terminal screen for lock-free UI rendering.
#[derive(Clone, Debug)]
pub struct ScreenSnapshot {
    pub size: TerminalSize,
    pub rows: Vec<RowSnapshot>,
    pub cursor: CursorSnapshot,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub prompt_phase: ShellPromptPhase,
    pub last_exit_code: Option<i32>,
    pub scrollback_len: usize,
    pub scroll_offset: usize,
    pub alternate_screen: bool,
    pub bracketed_paste: bool,
    pub application_cursor: bool,
    pub mouse_mode: MouseProtocolMode,
    pub mouse_sgr: bool,
    pub focus_reporting: bool,
    pub generation: u64,
    pub state: TerminalState,
}

impl ScreenSnapshot {
    #[must_use]
    pub const fn is_scrolled_up(&self) -> bool {
        self.scroll_offset > 0
    }
}

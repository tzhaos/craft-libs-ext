//! Headless ConPTY / VT100 terminal emulator engine (`craft-terminal`) for ArtCraft applications.
//!
//! Zero GUI framework dependencies (`#![forbid(unsafe_code)]`, panic-free):
//! - [`TerminalSession`]: Live Windows ConPTY (`portable-pty`) + `vt100` parser with background reader,
//!   immediate wake callbacks, scrollback, resize, and clean shutdown on drop; plus deterministic static
//!   buffers for tests and visual-QA fixtures.
//! - [`discover_shell_profiles`]: Automatic Windows shell discovery (`PowerShell 7`, `Windows PowerShell`,
//!   `Command Prompt`, `Git Bash`).
//! - [`encode_key`] / [`encode_paste`]: Full xterm / VT100 keyboard and bracketed-paste encoding.
//! - [`TextSelection`] / [`find_viewport_matches`]: Cell selection, word/line selection, and search.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod input;
pub mod links;
pub mod model;
pub mod osc;
pub mod profile;
pub mod selection;
pub mod session;

pub use crate::input::{
    KeyModifiers, MouseProtocolMode, TerminalKey, TerminalMouseButton, TerminalMouseEventKind, encode_focus_event, encode_key, encode_mouse_event,
    encode_paste,
};
pub use crate::links::{DetectedLink, LinkTarget, detect_row_links, link_at_column};
pub use crate::model::{
    CellSnapshot, CellStyle, CursorShape, CursorSnapshot, RowSnapshot, ScreenSnapshot, TerminalColor, TerminalSize, TerminalState,
};
pub use crate::osc::{OscEvent, OscStreamScanner, ShellPromptPhase};
pub use crate::profile::{ShellKind, ShellProfile, default_shell_profile, discover_shell_profiles, encode_cd_command, quote_path_for_shell};
pub use crate::selection::{GridPoint, ScrollbackSearchMatch, SearchMatch, TextSelection, find_viewport_matches};
pub use crate::session::{SessionConfig, TerminalError, TerminalSession, WakeCallback};

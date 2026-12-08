//! Live ConPTY terminal session backed by `portable-pty` and `vt100`, plus deterministic static sessions.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;

use crate::input::{
    KeyModifiers, MouseProtocolMode, TerminalKey, TerminalMouseButton, TerminalMouseEventKind, encode_focus_event, encode_key, encode_mouse_event,
    encode_paste,
};
use crate::model::{CellSnapshot, CellStyle, CursorSnapshot, RowSnapshot, ScreenSnapshot, TerminalColor, TerminalSize, TerminalState};
use crate::osc::{OscEvent, OscStreamScanner, ShellPromptPhase};
use crate::profile::{ShellProfile, default_shell_profile, encode_cd_command};
use crate::selection::{ScrollbackSearchMatch, find_row_matches};

/// Wake notification callback invoked from the PTY reader thread whenever new output arrives.
pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Errors returned while spawning or interacting with a terminal session.
#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("failed to open PTY pair: {0}")]
    OpenPty(String),
    #[error("failed to spawn shell `{program}`: {reason}")]
    Spawn { program: String, reason: String },
    #[error("failed to obtain PTY reader/writer: {0}")]
    IoHandle(String),
    #[error("failed to write to PTY: {0}")]
    Write(String),
    #[error("failed to resize PTY: {0}")]
    Resize(String),
}

/// Configuration used to launch a new [`TerminalSession`].
#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub profile: ShellProfile,
    pub cwd: Option<PathBuf>,
    pub size: TerminalSize,
    pub scrollback_lines: usize,
    pub env: BTreeMap<String, String>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            profile: default_shell_profile(),
            cwd: std::env::current_dir().ok(),
            size: TerminalSize::default(),
            scrollback_lines: 4000,
            env: BTreeMap::new(),
        }
    }
}

struct ParserState {
    parser: vt100::Parser,
    osc: OscStreamScanner,
    scrollback_limit: usize,
    scroll_offset: usize,
    max_scrollback: usize,
    size: TerminalSize,
    title: String,
    cwd: Option<PathBuf>,
    prompt_phase: ShellPromptPhase,
    last_exit_code: Option<i32>,
    focus_reporting: bool,
    state: TerminalState,
}

impl ParserState {
    fn new(size: TerminalSize, scrollback_lines: usize, title: String, cwd: Option<PathBuf>, state: TerminalState) -> Self {
        Self {
            parser: vt100::Parser::new(size.rows, size.cols, scrollback_lines),
            osc: OscStreamScanner::default(),
            scrollback_limit: scrollback_lines,
            scroll_offset: 0,
            max_scrollback: 0,
            size,
            title,
            cwd,
            prompt_phase: ShellPromptPhase::Unknown,
            last_exit_code: None,
            focus_reporting: false,
            state,
        }
    }

    fn process_bytes(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut replies = Vec::new();
        for ev in self.osc.feed(bytes) {
            match ev {
                OscEvent::Title(new_title) => self.title = new_title,
                OscEvent::Cwd(dir) => self.cwd = Some(dir),
                OscEvent::PromptPhase { phase, exit_code } => {
                    self.prompt_phase = phase;
                    if exit_code.is_some() {
                        self.last_exit_code = exit_code;
                    }
                }
                OscEvent::FocusReporting(enabled) => self.focus_reporting = enabled,
                OscEvent::QueryCursorPosition => {
                    let (r, c) = self.parser.screen().cursor_position();
                    replies.push(format!("\x1b[{};{}R", r.saturating_add(1), c.saturating_add(1)).into_bytes());
                }
                OscEvent::QueryDeviceStatus => {
                    replies.push(b"\x1b[0n".to_vec());
                }
                OscEvent::QueryPrimaryDeviceAttrs => {
                    replies.push(b"\x1b[?62;22c".to_vec());
                }
                OscEvent::Hyperlink(_) => {}
            }
        }
        self.parser.process(bytes);
        self.refresh_max_scrollback();
        replies
    }

    fn refresh_max_scrollback(&mut self) {
        let prev = self.scroll_offset;
        self.parser.screen_mut().set_scrollback(usize::MAX);
        self.max_scrollback = self.parser.screen().scrollback();
        self.scroll_offset = prev.min(self.max_scrollback);
        self.parser.screen_mut().set_scrollback(self.scroll_offset);
    }

    fn set_scroll_offset(&mut self, offset: usize) {
        self.scroll_offset = offset.min(self.max_scrollback);
        self.parser.screen_mut().set_scrollback(self.scroll_offset);
    }

    fn resize(&mut self, size: TerminalSize) {
        self.size = size;
        self.parser.screen_mut().set_size(size.rows, size.cols);
        self.refresh_max_scrollback();
    }

    fn snapshot(&self, generation: u64) -> ScreenSnapshot {
        let screen = self.parser.screen();
        let (rows_count, cols_count) = screen.size();
        let mut rows = Vec::with_capacity(usize::from(rows_count));
        for r in 0..rows_count {
            rows.push(extract_row(screen, r, cols_count));
        }
        let (cur_row, cur_col) = screen.cursor_position();
        let (mouse_mode, mouse_sgr) = decode_vt_mouse_protocol(screen);
        ScreenSnapshot {
            size: TerminalSize::new(cols_count, rows_count),
            rows,
            cursor: CursorSnapshot { row: cur_row, col: cur_col, visible: !screen.hide_cursor() && self.scroll_offset == 0 },
            title: self.title.clone(),
            cwd: self.cwd.clone(),
            prompt_phase: self.prompt_phase,
            last_exit_code: self.last_exit_code,
            scrollback_len: self.max_scrollback,
            scroll_offset: self.scroll_offset,
            alternate_screen: screen.alternate_screen(),
            bracketed_paste: screen.bracketed_paste(),
            application_cursor: screen.application_cursor(),
            mouse_mode,
            mouse_sgr,
            focus_reporting: self.focus_reporting,
            generation,
            state: self.state.clone(),
        }
    }

    fn search_scrollback(&mut self, query: &str, case_sensitive: bool) -> Vec<ScrollbackSearchMatch> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        let saved_offset = self.scroll_offset;
        let max_sb = self.max_scrollback;
        let (rows_count, cols_count) = self.parser.screen().size();
        let mut results = Vec::new();

        // Scan history lines (oldest -> newest) at row 0 for each historical line above the live screen.
        for offset in (1..=max_sb).rev() {
            self.parser.screen_mut().set_scrollback(offset);
            let row = extract_row(self.parser.screen(), 0, cols_count);
            for m in find_row_matches(&row, 0, query, case_sensitive) {
                results.push(ScrollbackSearchMatch { scroll_offset: offset, row: 0, start_col: m.start_col, end_col: m.end_col });
            }
        }
        // Scan all live viewport rows at scroll_offset = 0.
        self.parser.screen_mut().set_scrollback(0);
        for r in 0..rows_count {
            let row = extract_row(self.parser.screen(), r, cols_count);
            for m in find_row_matches(&row, r, query, case_sensitive) {
                results.push(ScrollbackSearchMatch { scroll_offset: 0, row: r, start_col: m.start_col, end_col: m.end_col });
            }
        }

        self.parser.screen_mut().set_scrollback(saved_offset);
        results
    }
}

fn decode_vt_mouse_protocol(screen: &vt100::Screen) -> (MouseProtocolMode, bool) {
    let mode = match screen.mouse_protocol_mode() {
        vt100::MouseProtocolMode::None => MouseProtocolMode::None,
        vt100::MouseProtocolMode::Press => MouseProtocolMode::Press,
        vt100::MouseProtocolMode::PressRelease => MouseProtocolMode::PressRelease,
        vt100::MouseProtocolMode::ButtonMotion => MouseProtocolMode::ButtonMotion,
        vt100::MouseProtocolMode::AnyMotion => MouseProtocolMode::AnyMotion,
    };
    let sgr = matches!(screen.mouse_protocol_encoding(), vt100::MouseProtocolEncoding::Sgr);
    (mode, sgr)
}

fn extract_row(screen: &vt100::Screen, row: u16, cols_count: u16) -> RowSnapshot {
    let mut cells = Vec::with_capacity(usize::from(cols_count));
    for c in 0..cols_count {
        cells.push(extract_cell(screen, row, c));
    }
    RowSnapshot { cells, wrapped: screen.row_wrapped(row) }
}

fn extract_cell(screen: &vt100::Screen, row: u16, col: u16) -> CellSnapshot {
    let Some(cell) = screen.cell(row, col) else {
        return CellSnapshot { text: String::new(), style: CellStyle::default(), is_wide: false, is_wide_continuation: false };
    };
    CellSnapshot {
        text: cell.contents().to_owned(),
        style: CellStyle {
            fg: TerminalColor::from_vt(cell.fgcolor()),
            bg: TerminalColor::from_vt(cell.bgcolor()),
            bold: cell.bold(),
            dim: cell.dim(),
            italic: cell.italic(),
            underline: cell.underline(),
            inverse: cell.inverse(),
        },
        is_wide: cell.is_wide(),
        is_wide_continuation: cell.is_wide_continuation(),
    }
}

struct LivePty {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    _reader_thread: Option<JoinHandle<()>>,
}

/// Interactive or deterministic headless terminal session.
pub struct TerminalSession {
    profile: ShellProfile,
    cwd: Option<PathBuf>,
    state: Arc<Mutex<ParserState>>,
    generation: Arc<AtomicU64>,
    live: Option<LivePty>,
}

impl TerminalSession {
    /// Spawns a real OS ConPTY / PTY session using `config`.
    pub fn spawn(config: SessionConfig, on_wake: Option<WakeCallback>) -> Result<Self, TerminalError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows: config.size.rows, cols: config.size.cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|err| TerminalError::OpenPty(err.to_string()))?;

        let mut cmd = CommandBuilder::new(&config.profile.program);
        for arg in &config.profile.args {
            cmd.arg(arg);
        }
        if let Some(dir) = &config.cwd {
            cmd.cwd(dir);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &config.env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| TerminalError::Spawn { program: config.profile.program.display().to_string(), reason: err.to_string() })?;
        drop(pair.slave);

        let reader = pair.master.try_clone_reader().map_err(|err| TerminalError::IoHandle(err.to_string()))?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer().map_err(|err| TerminalError::IoHandle(err.to_string()))?));

        let state = Arc::new(Mutex::new(ParserState::new(
            config.size,
            config.scrollback_lines,
            config.profile.name.clone(),
            config.cwd.clone(),
            TerminalState::Running,
        )));
        let generation = Arc::new(AtomicU64::new(1));

        let reader_state = Arc::clone(&state);
        let reader_gen = Arc::clone(&generation);
        let reader_writer = Arc::clone(&writer);
        let reader_thread = thread::Builder::new()
            .name(format!("craft-pty-{}", config.profile.id))
            .spawn(move || read_pty_loop(reader, reader_writer, reader_state, reader_gen, on_wake))
            .ok();

        Ok(Self {
            profile: config.profile,
            cwd: config.cwd,
            state,
            generation,
            live: Some(LivePty { master: Mutex::new(pair.master), writer, child: Mutex::new(child), _reader_thread: reader_thread }),
        })
    }

    /// Creates a deterministic, in-memory terminal session populated with raw VT/ANSI bytes.
    ///
    /// Useful for headless unit tests and offscreen visual-QA fixtures without spawning a shell.
    #[must_use]
    pub fn from_static_buffer(cols: u16, rows: u16, scrollback_lines: usize, initial_bytes: &[u8]) -> Self {
        let size = TerminalSize::new(cols, rows);
        let profile = default_shell_profile();
        let initial_cwd = std::env::current_dir().ok();
        let mut parser_state = ParserState::new(size, scrollback_lines, profile.name.clone(), initial_cwd.clone(), TerminalState::Static);
        parser_state.process_bytes(initial_bytes);
        Self { profile, cwd: initial_cwd, state: Arc::new(Mutex::new(parser_state)), generation: Arc::new(AtomicU64::new(1)), live: None }
    }

    /// Feeds raw VT/ANSI bytes directly into a static session (no-op for live sessions).
    pub fn feed_static_bytes(&self, bytes: &[u8]) {
        if self.live.is_some() {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.process_bytes(bytes);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    #[must_use]
    pub fn profile(&self) -> &ShellProfile {
        &self.profile
    }

    /// Returns the most recent known working directory (live OSC-7 / OSC-9;9 CWD, falling back to spawn CWD).
    #[must_use]
    pub fn current_cwd(&self) -> Option<PathBuf> {
        self.state.lock().ok().and_then(|g| g.cwd.clone()).or_else(|| self.cwd.clone())
    }

    #[must_use]
    pub fn cwd(&self) -> Option<&PathBuf> {
        self.cwd.as_ref()
    }

    /// Sends a mouse event to the PTY if the running application negotiated mouse reporting.
    pub fn send_mouse_event(
        &self,
        button: TerminalMouseButton,
        kind: TerminalMouseEventKind,
        row: u16,
        col: u16,
        mods: KeyModifiers,
    ) -> Result<bool, TerminalError> {
        let (mode, sgr) = self.state.lock().map(|g| decode_vt_mouse_protocol(g.parser.screen())).unwrap_or((MouseProtocolMode::None, false));
        if !mode.is_active() {
            return Ok(false);
        }
        let allowed = match kind {
            TerminalMouseEventKind::Press => true,
            TerminalMouseEventKind::Release => !matches!(mode, MouseProtocolMode::Press),
            TerminalMouseEventKind::Drag => matches!(mode, MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion),
        };
        if !allowed {
            return Ok(false);
        }
        let bytes = encode_mouse_event(button, kind, row, col, mods, sgr);
        self.write_bytes(&bytes)?;
        Ok(true)
    }

    /// Sends focus-in / focus-out sequences when the running app enabled DECSET `?1004`.
    pub fn send_focus(&self, focused: bool) -> Result<(), TerminalError> {
        let enabled = self.state.lock().map(|g| g.focus_reporting).unwrap_or(false);
        if enabled {
            self.write_bytes(&encode_focus_event(focused))?;
        }
        Ok(())
    }

    /// Changes directory in a live shell using profile-appropriate quoting (`FileCraft -> TermCraft` CWD sync).
    pub fn sync_cwd(&self, dir: &std::path::Path) -> Result<(), TerminalError> {
        let cmd = encode_cd_command(self.profile.kind, dir);
        self.write_str(&cmd)
    }

    /// Searches across the entire scrollback history + visible viewport.
    #[must_use]
    pub fn search_scrollback(&self, query: &str, case_sensitive: bool) -> Vec<ScrollbackSearchMatch> {
        self.state.lock().map(|mut g| g.search_scrollback(query, case_sensitive)).unwrap_or_default()
    }

    /// Monotonically increasing counter incremented on every screen mutation.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Writes raw bytes to the live PTY stdin.
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let Some(live) = &self.live else {
            return Ok(());
        };
        let mut writer = live.writer.lock().map_err(|_| TerminalError::Write("PTY writer mutex poisoned".to_owned()))?;
        writer.write_all(bytes).map_err(|err| TerminalError::Write(err.to_string()))?;
        writer.flush().map_err(|err| TerminalError::Write(err.to_string()))?;
        Ok(())
    }

    /// Writes UTF-8 text directly to the live PTY stdin.
    pub fn write_str(&self, text: &str) -> Result<(), TerminalError> {
        self.write_bytes(text.as_bytes())
    }

    /// Encodes and sends a logical key press, auto-scrolling to bottom first.
    pub fn send_key(&self, key: TerminalKey, mods: KeyModifiers) -> Result<(), TerminalError> {
        let app_cursor = self.state.lock().map(|g| g.parser.screen().application_cursor()).unwrap_or(false);
        self.scroll_to_bottom();
        let bytes = encode_key(key, mods, app_cursor);
        self.write_bytes(&bytes)
    }

    /// Pastes clipboard text honoring the active bracketed-paste mode.
    pub fn paste_text(&self, text: &str) -> Result<(), TerminalError> {
        let bracketed = self.state.lock().map(|g| g.parser.screen().bracketed_paste()).unwrap_or(false);
        self.scroll_to_bottom();
        let bytes = encode_paste(text, bracketed);
        self.write_bytes(&bytes)
    }

    /// Resizes both the VT parser grid and the underlying OS ConPTY.
    pub fn resize(&self, size: TerminalSize) -> Result<(), TerminalError> {
        let clamped = TerminalSize::new(size.cols, size.rows);
        if let Ok(mut guard) = self.state.lock() {
            if guard.size == clamped {
                return Ok(());
            }
            guard.resize(clamped);
            self.generation.fetch_add(1, Ordering::Release);
        }
        if let Some(live) = &self.live {
            let master = live.master.lock().map_err(|_| TerminalError::Resize("PTY master mutex poisoned".to_owned()))?;
            master
                .resize(PtySize { rows: clamped.rows, cols: clamped.cols, pixel_width: 0, pixel_height: 0 })
                .map_err(|err| TerminalError::Resize(err.to_string()))?;
        }
        Ok(())
    }

    /// Scrolls the viewport by `delta` lines (positive scrolls up into history, negative scrolls down).
    pub fn scroll_lines(&self, delta: isize) {
        if let Ok(mut guard) = self.state.lock() {
            let next = if delta >= 0 {
                guard.scroll_offset.saturating_add(delta.unsigned_abs())
            } else {
                guard.scroll_offset.saturating_sub(delta.unsigned_abs())
            };
            guard.set_scroll_offset(next);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn set_scroll_offset(&self, offset: usize) {
        if let Ok(mut guard) = self.state.lock() {
            guard.set_scroll_offset(offset);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn scroll_to_bottom(&self) {
        self.set_scroll_offset(0);
    }

    /// Clears the screen and scrollback buffer locally (`Ctrl+L` / clear action).
    pub fn clear_screen(&self) {
        if let Ok(mut guard) = self.state.lock() {
            let size = guard.size;
            let limit = guard.scrollback_limit;
            let state = guard.state.clone();
            guard.parser = vt100::Parser::new(size.rows, size.cols, limit);
            guard.osc.reset();
            guard.scroll_offset = 0;
            guard.max_scrollback = 0;
            guard.state = state;
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    /// Polls child exit status and captures a fresh immutable [`ScreenSnapshot`].
    #[must_use]
    pub fn snapshot(&self) -> ScreenSnapshot {
        self.poll_child_exit();
        let gen_id = self.generation();
        if let Ok(guard) = self.state.lock() {
            guard.snapshot(gen_id)
        } else {
            ScreenSnapshot {
                size: TerminalSize::default(),
                rows: Vec::new(),
                cursor: CursorSnapshot::default(),
                title: self.profile.name.clone(),
                cwd: self.cwd.clone(),
                prompt_phase: ShellPromptPhase::Unknown,
                last_exit_code: None,
                scrollback_len: 0,
                scroll_offset: 0,
                alternate_screen: false,
                bracketed_paste: false,
                application_cursor: false,
                mouse_mode: MouseProtocolMode::None,
                mouse_sgr: false,
                focus_reporting: false,
                generation: gen_id,
                state: TerminalState::Failed("terminal state mutex poisoned".to_owned()),
            }
        }
    }

    /// Returns whether the child process is still running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.poll_child_exit();
        self.state.lock().map(|g| g.state.is_running()).unwrap_or(false)
    }

    /// Terminates the live child process if still running.
    pub fn kill(&self) {
        let Some(live) = &self.live else {
            return;
        };
        if let Ok(mut child) = live.child.lock() {
            let _ = child.kill();
        }
        if let Ok(mut guard) = self.state.lock()
            && guard.state.is_running()
        {
            guard.state = TerminalState::Exited(None);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    fn poll_child_exit(&self) {
        let Some(live) = &self.live else {
            return;
        };
        let exit_status = live.child.lock().ok().and_then(|mut c| c.try_wait().ok().flatten());
        if let Some(status) = exit_status {
            let code = i32::try_from(status.exit_code()).ok();
            if let Ok(mut guard) = self.state.lock()
                && guard.state.is_running()
            {
                guard.state = TerminalState::Exited(code);
                self.generation.fetch_add(1, Ordering::Release);
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.kill();
    }
}

fn read_pty_loop(
    mut reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    state: Arc<Mutex<ParserState>>,
    generation: Arc<AtomicU64>,
    on_wake: Option<WakeCallback>,
) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if let Ok(mut guard) = state.lock()
                    && guard.state.is_running()
                {
                    guard.state = TerminalState::Exited(None);
                }
                generation.fetch_add(1, Ordering::Release);
                if let Some(wake) = &on_wake {
                    wake();
                }
                break;
            }
            Ok(n) => {
                let replies = if let Ok(mut guard) = state.lock() { guard.process_bytes(&buf[..n]) } else { Vec::new() };
                if !replies.is_empty()
                    && let Ok(mut w) = writer.lock()
                {
                    for reply in replies {
                        let _ = w.write_all(&reply);
                    }
                    let _ = w.flush();
                }
                generation.fetch_add(1, Ordering::Release);
                if let Some(wake) = &on_wake {
                    wake();
                }
            }
            Err(_) => {
                if let Ok(mut guard) = state.lock()
                    && guard.state.is_running()
                {
                    guard.state = TerminalState::Exited(None);
                }
                generation.fetch_add(1, Ordering::Release);
                if let Some(wake) = &on_wake {
                    wake();
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::profile::ShellKind;

    #[test]
    fn parses_ansi_colors_cjk_and_scrollback() {
        let mut payload = Vec::new();
        for i in 0..20 {
            payload.extend_from_slice(format!("\x1b[32mline-{i:02}\x1b[0m 中文测试\r\n").as_bytes());
        }
        let session = TerminalSession::from_static_buffer(60, 5, 200, &payload);
        let snap = session.snapshot();
        assert!(snap.scrollback_len > 0);
        assert_eq!(snap.scroll_offset, 0);

        session.scroll_lines(5);
        let scrolled = session.snapshot();
        assert_eq!(scrolled.scroll_offset, 5);
        assert!(scrolled.is_scrolled_up());

        session.scroll_to_bottom();
        assert!(!session.snapshot().is_scrolled_up());

        // Full scrollback search finds matches buried in history AND on visible screen!
        let all_hits = session.search_scrollback("line-00", false);
        assert_eq!(all_hits.len(), 1);
        assert!(all_hits[0].scroll_offset > 0);
    }

    #[test]
    fn tracks_chunked_osc_cwd_title_and_shell_integration() {
        let session = TerminalSession::from_static_buffer(80, 10, 100, b"");
        session.feed_static_bytes(b"\x1b]0;Build");
        session.feed_static_bytes(b"ing\x07\x1b]9;9;\"F:\\Workspace\\Crafts\"\x07");
        session.feed_static_bytes(b"\x1b]133;A\x07PS> \x1b]133;B\x07");
        let snap = session.snapshot();
        assert_eq!(snap.title, "Building");
        assert_eq!(snap.cwd, Some(PathBuf::from(r"F:\Workspace\Crafts")));
        assert!(snap.prompt_phase.is_idle_at_prompt());
        assert_eq!(session.current_cwd(), Some(PathBuf::from(r"F:\Workspace\Crafts")));

        session.feed_static_bytes(b"\x1b]133;C\x07running...\r\n\x1b]133;D;0\x07");
        let snap2 = session.snapshot();
        assert_eq!(snap2.prompt_phase, ShellPromptPhase::CommandFinished);
        assert_eq!(snap2.last_exit_code, Some(0));
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_conpty_echo_roundtrip() {
        let profile = ShellProfile {
            id: "cmd-test".to_owned(),
            name: "CMD Test".to_owned(),
            kind: ShellKind::Cmd,
            program: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            args: vec!["/C".to_owned(), "echo CODECRAFT_CONPTY_OK".to_owned()],
        };
        let cfg = SessionConfig {
            profile,
            cwd: std::env::current_dir().ok(),
            size: TerminalSize::new(80, 12),
            scrollback_lines: 200,
            env: BTreeMap::new(),
        };
        let session = TerminalSession::spawn(cfg, None);
        assert!(session.is_ok());
        if let Ok(sess) = session {
            let deadline = Instant::now() + Duration::from_secs(6);
            let mut saw_marker = false;
            while Instant::now() < deadline {
                let snap = sess.snapshot();
                if snap.rows.iter().any(|r| r.plain_text().contains("CODECRAFT_CONPTY_OK")) {
                    saw_marker = true;
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
            if !saw_marker {
                let snap = sess.snapshot();
                let dump: Vec<String> = snap.rows.iter().map(RowSnapshot::plain_text).collect();
                assert!(
                    saw_marker,
                    "expected ConPTY output to contain CODECRAFT_CONPTY_OK; state={:?}, gen={}, rows={:?}",
                    snap.state, snap.generation, dump
                );
            }
        }
    }
}

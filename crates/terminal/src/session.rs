//! Live ConPTY terminal session backed by `portable-pty` and `vt100`, plus deterministic static sessions.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;

use crate::input::{KeyModifiers, TerminalKey, encode_key, encode_paste};
use crate::model::{CellSnapshot, CellStyle, CursorSnapshot, RowSnapshot, ScreenSnapshot, TerminalColor, TerminalSize, TerminalState};
use crate::profile::{ShellProfile, default_shell_profile};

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
    scroll_offset: usize,
    max_scrollback: usize,
    size: TerminalSize,
    title: String,
    state: TerminalState,
}

impl ParserState {
    fn new(size: TerminalSize, scrollback_lines: usize, title: String, state: TerminalState) -> Self {
        Self { parser: vt100::Parser::new(size.rows, size.cols, scrollback_lines), scroll_offset: 0, max_scrollback: 0, size, title, state }
    }

    fn process_bytes(&mut self, bytes: &[u8]) {
        if let Some(new_title) = extract_osc_title(bytes) {
            self.title = new_title;
        }
        self.parser.process(bytes);
        self.refresh_max_scrollback();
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
            let mut cells = Vec::with_capacity(usize::from(cols_count));
            for c in 0..cols_count {
                cells.push(extract_cell(screen, r, c));
            }
            rows.push(RowSnapshot { cells, wrapped: screen.row_wrapped(r) });
        }
        let (cur_row, cur_col) = screen.cursor_position();
        ScreenSnapshot {
            size: TerminalSize::new(cols_count, rows_count),
            rows,
            cursor: CursorSnapshot { row: cur_row, col: cur_col, visible: !screen.hide_cursor() && self.scroll_offset == 0 },
            title: self.title.clone(),
            scrollback_len: self.max_scrollback,
            scroll_offset: self.scroll_offset,
            alternate_screen: screen.alternate_screen(),
            bracketed_paste: screen.bracketed_paste(),
            application_cursor: screen.application_cursor(),
            generation,
            state: self.state.clone(),
        }
    }
}

fn extract_osc_title(bytes: &[u8]) -> Option<String> {
    let mut last_title = None;
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b']' && matches!(bytes[i + 2], b'0' | b'2') && bytes[i + 3] == b';' {
            let start = i + 4;
            let mut end = start;
            while end < bytes.len() {
                if bytes[end] == 0x07 || (bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\') {
                    let candidate = String::from_utf8_lossy(&bytes[start..end]).trim().to_owned();
                    if !candidate.is_empty() {
                        last_title = Some(candidate);
                    }
                    i = end;
                    break;
                }
                end += 1;
            }
        }
        i += 1;
    }
    last_title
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
    writer: Mutex<Box<dyn Write + Send>>,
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
        let writer = pair.master.take_writer().map_err(|err| TerminalError::IoHandle(err.to_string()))?;

        let state = Arc::new(Mutex::new(ParserState::new(config.size, config.scrollback_lines, config.profile.name.clone(), TerminalState::Running)));
        let generation = Arc::new(AtomicU64::new(1));

        let reader_state = Arc::clone(&state);
        let reader_gen = Arc::clone(&generation);
        let reader_thread = thread::Builder::new()
            .name(format!("craft-pty-{}", config.profile.id))
            .spawn(move || read_pty_loop(reader, reader_state, reader_gen, on_wake))
            .ok();

        Ok(Self {
            profile: config.profile,
            cwd: config.cwd,
            state,
            generation,
            live: Some(LivePty {
                master: Mutex::new(pair.master),
                writer: Mutex::new(writer),
                child: Mutex::new(child),
                _reader_thread: reader_thread,
            }),
        })
    }

    /// Creates a deterministic, in-memory terminal session populated with raw VT/ANSI bytes.
    ///
    /// Useful for headless unit tests and offscreen visual-QA fixtures without spawning a shell.
    #[must_use]
    pub fn from_static_buffer(cols: u16, rows: u16, scrollback_lines: usize, initial_bytes: &[u8]) -> Self {
        let size = TerminalSize::new(cols, rows);
        let profile = default_shell_profile();
        let mut parser_state = ParserState::new(size, scrollback_lines, profile.name.clone(), TerminalState::Static);
        parser_state.process_bytes(initial_bytes);
        Self {
            profile,
            cwd: std::env::current_dir().ok(),
            state: Arc::new(Mutex::new(parser_state)),
            generation: Arc::new(AtomicU64::new(1)),
            live: None,
        }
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

    #[must_use]
    pub fn cwd(&self) -> Option<&PathBuf> {
        self.cwd.as_ref()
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
            let state = guard.state.clone();
            guard.parser = vt100::Parser::new(size.rows, size.cols, 4000);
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
                scrollback_len: 0,
                scroll_offset: 0,
                alternate_screen: false,
                bracketed_paste: false,
                application_cursor: false,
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
        if let Ok(mut guard) = self.state.lock() {
            if guard.state.is_running() {
                guard.state = TerminalState::Exited(None);
                self.generation.fetch_add(1, Ordering::Release);
            }
        }
    }

    fn poll_child_exit(&self) {
        let Some(live) = &self.live else {
            return;
        };
        let exit_status = live.child.lock().ok().and_then(|mut c| c.try_wait().ok().flatten());
        if let Some(status) = exit_status {
            let code = i32::try_from(status.exit_code()).ok();
            if let Ok(mut guard) = self.state.lock() {
                if guard.state.is_running() {
                    guard.state = TerminalState::Exited(code);
                    self.generation.fetch_add(1, Ordering::Release);
                }
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.kill();
    }
}

fn read_pty_loop(mut reader: Box<dyn Read + Send>, state: Arc<Mutex<ParserState>>, generation: Arc<AtomicU64>, on_wake: Option<WakeCallback>) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if let Ok(mut guard) = state.lock() {
                    if guard.state.is_running() {
                        guard.state = TerminalState::Exited(None);
                    }
                }
                generation.fetch_add(1, Ordering::Release);
                if let Some(wake) = &on_wake {
                    wake();
                }
                break;
            }
            Ok(n) => {
                if let Ok(mut guard) = state.lock() {
                    guard.process_bytes(&buf[..n]);
                }
                generation.fetch_add(1, Ordering::Release);
                if let Some(wake) = &on_wake {
                    wake();
                }
            }
            Err(_) => {
                if let Ok(mut guard) = state.lock() {
                    if guard.state.is_running() {
                        guard.state = TerminalState::Exited(None);
                    }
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
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_conpty_echo_roundtrip() {
        let profile = ShellProfile {
            id: "cmd-test".to_owned(),
            name: "CMD Test".to_owned(),
            kind: ShellKind::Cmd,
            program: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            args: vec!["/Q".to_owned()],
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
            let _ = sess.write_str("echo CODECRAFT_CONPTY_OK\r\nexit\r\n");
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
            assert!(saw_marker, "expected ConPTY output to contain CODECRAFT_CONPTY_OK");
        }
    }
}

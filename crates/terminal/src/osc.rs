//! Streaming OSC (Operating System Command) & DEC private-mode scanner.
//!
//! Handles arbitrary PTY `read()` chunk boundaries without ever dropping split escape sequences:
//! - **OSC 0 / 2**: Window / tab title updates
//! - **OSC 7**: Standard shell CWD (`file://host/C:/Users/...`)
//! - **OSC 9;9**: Windows Terminal / PowerShell CWD (`ESC ] 9;9;"F:\Workspace" BEL`)
//! - **OSC 133**: FinalTerm / VSCode / Windows Terminal Shell Integration (`A` / `B` / `C` / `D[;exit]`)
//! - **OSC 8**: Explicit terminal hyperlinks (`ESC ] 8;params;URI ST`)
//! - **CSI ? 1004 h/l**: Focus reporting mode tracking

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const MAX_OSC_BUFFER_BYTES: usize = 4096;
const MAX_CSI_BUFFER_BYTES: usize = 64;

/// Current shell integration prompt lifecycle phase (OSC 133).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellPromptPhase {
    #[default]
    Unknown,
    /// `OSC 133 ; A`: Shell began printing the prompt.
    PromptStart,
    /// `OSC 133 ; B`: Prompt finished; shell is idle waiting for user input (safe for auto-`cd`!).
    CommandInput,
    /// `OSC 133 ; C`: Command is actively executing.
    CommandRunning,
    /// `OSC 133 ; D [; exit_code]`: Command completed.
    CommandFinished,
}

impl ShellPromptPhase {
    /// Returns `true` when the shell explicitly signaled it is idle at the command prompt.
    #[must_use]
    pub const fn is_idle_at_prompt(self) -> bool {
        matches!(self, Self::CommandInput | Self::PromptStart)
    }
}

/// High-level semantic events extracted from the live VT byte stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OscEvent {
    Title(String),
    Cwd(PathBuf),
    PromptPhase {
        phase: ShellPromptPhase,
        exit_code: Option<i32>,
    },
    Hyperlink(Option<String>),
    FocusReporting(bool),
    /// `CSI 6 n` — ConPTY / TUI cursor position query (must reply `ESC [ row ; col R`).
    QueryCursorPosition,
    /// `CSI 5 n` — Operating status query (must reply `ESC [ 0 n`).
    QueryDeviceStatus,
    /// `CSI c` / `CSI 0 c` — Primary Device Attributes query (reply VT220/xterm).
    QueryPrimaryDeviceAttrs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanMode {
    Ground,
    Escape,
    Osc,
    OscEsc,
    Csi,
}

/// Streaming, chunk-boundary-safe scanner for OSC & focus-mode sequences.
#[derive(Clone, Debug)]
pub struct OscStreamScanner {
    mode: ScanMode,
    buf: Vec<u8>,
}

impl Default for OscStreamScanner {
    fn default() -> Self {
        Self { mode: ScanMode::Ground, buf: Vec::with_capacity(256) }
    }
}

impl OscStreamScanner {
    /// Feeds raw PTY output bytes (may split escape sequences across any byte boundary)
    /// and returns every decoded [`OscEvent`] in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<OscEvent> {
        let mut events = Vec::new();
        for &b in bytes {
            self.step(b, &mut events);
        }
        events
    }

    pub fn reset(&mut self) {
        self.mode = ScanMode::Ground;
        self.buf.clear();
    }

    fn step(&mut self, b: u8, events: &mut Vec<OscEvent>) {
        match self.mode {
            ScanMode::Ground => {
                if b == 0x1b {
                    self.mode = ScanMode::Escape;
                }
            }
            ScanMode::Escape => match b {
                b']' => {
                    self.buf.clear();
                    self.mode = ScanMode::Osc;
                }
                b'[' => {
                    self.buf.clear();
                    self.mode = ScanMode::Csi;
                }
                0x1b => {}
                _ => {
                    self.mode = ScanMode::Ground;
                }
            },
            ScanMode::Osc => {
                if b == 0x07 {
                    self.finish_osc(events);
                } else if b == 0x1b {
                    self.mode = ScanMode::OscEsc;
                } else if self.buf.len() < MAX_OSC_BUFFER_BYTES {
                    self.buf.push(b);
                } else {
                    self.reset();
                }
            }
            ScanMode::OscEsc => {
                if b == b'\\' {
                    self.finish_osc(events);
                } else if b == b']' {
                    self.buf.clear();
                    self.mode = ScanMode::Osc;
                } else {
                    self.reset();
                }
            }
            ScanMode::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.finish_csi(b, events);
                } else if self.buf.len() < MAX_CSI_BUFFER_BYTES {
                    self.buf.push(b);
                } else {
                    self.reset();
                }
            }
        }
    }

    fn finish_osc(&mut self, events: &mut Vec<OscEvent>) {
        let raw = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        self.mode = ScanMode::Ground;
        if let Some(ev) = parse_osc_payload(&raw) {
            events.push(ev);
        }
    }

    fn finish_csi(&mut self, final_byte: u8, events: &mut Vec<OscEvent>) {
        match (self.buf.as_slice(), final_byte) {
            (b"?1004", b'h' | b'l') => {
                events.push(OscEvent::FocusReporting(final_byte == b'h'));
            }
            (b"6", b'n') => events.push(OscEvent::QueryCursorPosition),
            (b"5", b'n') => events.push(OscEvent::QueryDeviceStatus),
            (b"" | b"0", b'c') => events.push(OscEvent::QueryPrimaryDeviceAttrs),
            _ => {}
        }
        self.buf.clear();
        self.mode = ScanMode::Ground;
    }
}

fn parse_osc_payload(raw: &str) -> Option<OscEvent> {
    let (code, rest) = raw.split_once(';')?;
    match code {
        "0" | "2" => {
            let trimmed = rest.trim();
            (!trimmed.is_empty()).then(|| OscEvent::Title(trimmed.to_owned()))
        }
        "7" => parse_osc7_cwd(rest).map(OscEvent::Cwd),
        "9" => parse_osc9_cwd(rest).map(OscEvent::Cwd),
        "133" => parse_osc133(rest),
        "8" => parse_osc8_hyperlink(rest),
        _ => None,
    }
}

/// Parses standard `OSC 7 ; file://[host]/path` (percent-decoded, Windows drive normalized).
pub(crate) fn parse_osc7_cwd(payload: &str) -> Option<PathBuf> {
    let trimmed = payload.trim();
    let without_scheme = trimmed.strip_prefix("file://").or_else(|| trimmed.strip_prefix("FILE://"))?;
    let slash_idx = without_scheme.find('/')?;
    let host = &without_scheme[..slash_idx];
    let raw_path = &without_scheme[slash_idx..];
    let decoded = percent_decode(raw_path);

    // Windows drive URI: `file:///C:/Users/Name` or `file://HOST/F:/Workspace` -> `C:\Users\Name`
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        let normalized = decoded[1..].replace('/', "\\");
        return Some(PathBuf::from(normalized));
    }
    // UNC path when non-local host is specified
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        let unc = format!("\\\\{}{}", host, decoded.replace('/', "\\"));
        return Some(PathBuf::from(unc));
    }
    if decoded.is_empty() { None } else { Some(PathBuf::from(decoded)) }
}

/// Parses Windows Terminal `OSC 9;9;"C:\Path"` or `OSC 9;9;C:\Path`.
fn parse_osc9_cwd(rest: &str) -> Option<PathBuf> {
    let path_raw = rest.strip_prefix("9;")?;
    let cleaned = path_raw.trim().trim_matches('"').trim();
    if cleaned.is_empty() { None } else { Some(PathBuf::from(cleaned)) }
}

fn parse_osc133(rest: &str) -> Option<OscEvent> {
    let mut parts = rest.split(';');
    let tag = parts.next()?.trim();
    match tag {
        "A" => Some(OscEvent::PromptPhase { phase: ShellPromptPhase::PromptStart, exit_code: None }),
        "B" => Some(OscEvent::PromptPhase { phase: ShellPromptPhase::CommandInput, exit_code: None }),
        "C" => Some(OscEvent::PromptPhase { phase: ShellPromptPhase::CommandRunning, exit_code: None }),
        "D" => {
            let exit_code = parts.next().and_then(|s| s.trim().parse::<i32>().ok());
            Some(OscEvent::PromptPhase { phase: ShellPromptPhase::CommandFinished, exit_code })
        }
        _ => None,
    }
}

fn parse_osc8_hyperlink(rest: &str) -> Option<OscEvent> {
    let (_, uri) = rest.split_once(';')?;
    let trimmed = uri.trim();
    if trimmed.is_empty() { Some(OscEvent::Hyperlink(None)) } else { Some(OscEvent::Hyperlink(Some(trimmed.to_owned()))) }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_chunk_split_osc_title_and_cwd() {
        let mut scanner = OscStreamScanner::default();
        // Split OSC 2 title and OSC 9;9 CWD across arbitrary chunk boundaries
        let chunk1 = b"hello \x1b]2;Term";
        let chunk2 = b"Craft\x07\x1b]9;9;\"F:\\Workspace\\Crafts\\File";
        let chunk3 = b"Craft\"\x1b\\done";

        let mut all = scanner.feed(chunk1);
        all.extend(scanner.feed(chunk2));
        all.extend(scanner.feed(chunk3));

        assert_eq!(all, vec![OscEvent::Title("TermCraft".to_owned()), OscEvent::Cwd(PathBuf::from(r"F:\Workspace\Crafts\FileCraft")),]);
    }

    #[test]
    fn parses_osc7_percent_encoded_windows_and_osc133_lifecycle() {
        let mut scanner = OscStreamScanner::default();
        let stream = concat!(
            "\x1b]7;file://DESKTOP/F:/Workspace/My%20Docs\x07",
            "\x1b]133;A\x07PS> \x1b]133;B\x07cargo test\r\n",
            "\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07",
            "\x1b[?1004h\x1b[?1004l"
        );
        let events = scanner.feed(stream.as_bytes());
        assert_eq!(
            events,
            vec![
                OscEvent::Cwd(PathBuf::from(r"F:\Workspace\My Docs")),
                OscEvent::PromptPhase { phase: ShellPromptPhase::PromptStart, exit_code: None },
                OscEvent::PromptPhase { phase: ShellPromptPhase::CommandInput, exit_code: None },
                OscEvent::PromptPhase { phase: ShellPromptPhase::CommandRunning, exit_code: None },
                OscEvent::PromptPhase { phase: ShellPromptPhase::CommandFinished, exit_code: Some(0) },
                OscEvent::FocusReporting(true),
                OscEvent::FocusReporting(false),
            ]
        );
    }
}

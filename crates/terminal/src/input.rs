//! Keyboard and paste encoding into xterm / VT100 byte sequences.

/// Modifier key bitflags for terminal input encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyModifiers {
    /// Computes xterm modifier parameter (`1 + shift + 2*alt + 4*ctrl`) when any modifier is held.
    #[must_use]
    pub const fn xterm_param(self) -> Option<u8> {
        let mut bits = 0u8;
        if self.shift {
            bits += 1;
        }
        if self.alt {
            bits += 2;
        }
        if self.ctrl {
            bits += 4;
        }
        if bits == 0 { None } else { Some(bits + 1) }
    }
}

/// Platform-agnostic logical keys accepted by [`encode_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalKey {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Function(u8),
}

/// Encodes a logical key press into UTF-8 / VT100 escape bytes suitable for PTY stdin.
#[must_use]
pub fn encode_key(key: TerminalKey, mods: KeyModifiers, app_cursor: bool) -> Vec<u8> {
    match key {
        TerminalKey::Char(ch) => encode_char(ch, mods),
        TerminalKey::Enter => {
            if mods.alt {
                vec![0x1b, b'\r']
            } else {
                vec![b'\r']
            }
        }
        TerminalKey::Tab => {
            if mods.shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        TerminalKey::Backspace => encode_backspace(mods),
        TerminalKey::Escape => vec![0x1b],
        TerminalKey::ArrowUp => encode_arrow(b'A', mods, app_cursor),
        TerminalKey::ArrowDown => encode_arrow(b'B', mods, app_cursor),
        TerminalKey::ArrowRight => encode_arrow(b'C', mods, app_cursor),
        TerminalKey::ArrowLeft => encode_arrow(b'D', mods, app_cursor),
        TerminalKey::Home => encode_home_end(b'H', mods, app_cursor),
        TerminalKey::End => encode_home_end(b'F', mods, app_cursor),
        TerminalKey::Insert => encode_tilde(2, mods),
        TerminalKey::Delete => encode_tilde(3, mods),
        TerminalKey::PageUp => encode_tilde(5, mods),
        TerminalKey::PageDown => encode_tilde(6, mods),
        TerminalKey::Function(n) => encode_function_key(n, mods),
    }
}

/// Mouse protocol mode negotiated by the running terminal application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MouseProtocolMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

impl MouseProtocolMode {
    #[must_use]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Mouse button for VT/SGR terminal mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalMouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

/// Mouse action kind for VT/SGR terminal mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalMouseEventKind {
    Press,
    Release,
    Drag,
}

/// Encodes a 0-based `(row, col)` mouse event into SGR 1006 or legacy X10 byte sequence.
#[must_use]
pub fn encode_mouse_event(
    button: TerminalMouseButton,
    kind: TerminalMouseEventKind,
    row: u16,
    col: u16,
    mods: KeyModifiers,
    sgr_1006: bool,
) -> Vec<u8> {
    let mut cb: u8 = match button {
        TerminalMouseButton::Left => 0,
        TerminalMouseButton::Middle => 1,
        TerminalMouseButton::Right => 2,
        TerminalMouseButton::WheelUp => 64,
        TerminalMouseButton::WheelDown => 65,
    };
    if kind == TerminalMouseEventKind::Drag {
        cb |= 32;
    }
    if mods.shift {
        cb |= 4;
    }
    if mods.alt {
        cb |= 8;
    }
    if mods.ctrl {
        cb |= 16;
    }
    let cx = col.saturating_add(1);
    let cy = row.saturating_add(1);
    if sgr_1006 {
        let suffix = if kind == TerminalMouseEventKind::Release { 'm' } else { 'M' };
        return format!("\x1b[<{cb};{cx};{cy}{suffix}").into_bytes();
    }
    if kind == TerminalMouseEventKind::Release {
        cb = (cb & !0b11) | 3;
    }
    let x_byte = u8::try_from(cx.min(223)).unwrap_or(223).saturating_add(32);
    let y_byte = u8::try_from(cy.min(223)).unwrap_or(223).saturating_add(32);
    vec![0x1b, b'[', b'M', cb.saturating_add(32), x_byte, y_byte]
}

/// Encodes DECSET 1004 focus-in / focus-out report bytes.
#[must_use]
pub fn encode_focus_event(focused: bool) -> Vec<u8> {
    if focused { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() }
}

/// Encodes clipboard text for pasting, wrapping in bracketed paste markers when enabled.
#[must_use]
pub fn encode_paste(text: &str, bracketed_paste: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed_paste {
        return normalized.into_bytes();
    }
    let mut out = Vec::with_capacity(normalized.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(normalized.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

fn encode_char(ch: char, mods: KeyModifiers) -> Vec<u8> {
    if mods.ctrl
        && let Some(ctrl_byte) = ctrl_char_byte(ch)
    {
        return if mods.alt { vec![0x1b, ctrl_byte] } else { vec![ctrl_byte] };
    }
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    if mods.alt {
        let mut out = Vec::with_capacity(1 + encoded.len());
        out.push(0x1b);
        out.extend_from_slice(encoded.as_bytes());
        out
    } else {
        encoded.as_bytes().to_vec()
    }
}

fn ctrl_char_byte(ch: char) -> Option<u8> {
    let lower = ch.to_ascii_lowercase();
    match lower {
        'a'..='z' => Some((lower as u8) - b'a' + 1),
        '@' | ' ' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

fn encode_backspace(mods: KeyModifiers) -> Vec<u8> {
    if mods.ctrl {
        vec![0x08]
    } else if mods.alt {
        vec![0x1b, 0x7f]
    } else {
        vec![0x7f]
    }
}

fn encode_arrow(code: u8, mods: KeyModifiers, app_cursor: bool) -> Vec<u8> {
    if let Some(m) = mods.xterm_param() {
        return format!("\x1b[1;{m}{}", code as char).into_bytes();
    }
    let prefix = if app_cursor { b'O' } else { b'[' };
    vec![0x1b, prefix, code]
}

fn encode_home_end(code: u8, mods: KeyModifiers, app_cursor: bool) -> Vec<u8> {
    if let Some(m) = mods.xterm_param() {
        return format!("\x1b[1;{m}{}", code as char).into_bytes();
    }
    let prefix = if app_cursor { b'O' } else { b'[' };
    vec![0x1b, prefix, code]
}

fn encode_tilde(code: u8, mods: KeyModifiers) -> Vec<u8> {
    if let Some(m) = mods.xterm_param() { format!("\x1b[{code};{m}~").into_bytes() } else { format!("\x1b[{code}~").into_bytes() }
}

fn encode_function_key(n: u8, mods: KeyModifiers) -> Vec<u8> {
    let m = mods.xterm_param();
    match n {
        1 => encode_ss3_or_csi(b'P', m),
        2 => encode_ss3_or_csi(b'Q', m),
        3 => encode_ss3_or_csi(b'R', m),
        4 => encode_ss3_or_csi(b'S', m),
        5 => encode_tilde(15, mods),
        6 => encode_tilde(17, mods),
        7 => encode_tilde(18, mods),
        8 => encode_tilde(19, mods),
        9 => encode_tilde(20, mods),
        10 => encode_tilde(21, mods),
        11 => encode_tilde(23, mods),
        12 => encode_tilde(24, mods),
        _ => Vec::new(),
    }
}

fn encode_ss3_or_csi(code: u8, m: Option<u8>) -> Vec<u8> {
    if let Some(param) = m { format!("\x1b[1;{param}{}", code as char).into_bytes() } else { vec![0x1b, b'O', code] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ctrl_c_and_shift_tab() {
        let ctrl_c = encode_key(TerminalKey::Char('c'), KeyModifiers { ctrl: true, ..KeyModifiers::default() }, false);
        assert_eq!(ctrl_c, vec![0x03]);
        let shift_tab = encode_key(TerminalKey::Tab, KeyModifiers { shift: true, ..KeyModifiers::default() }, false);
        assert_eq!(shift_tab, b"\x1b[Z");
    }

    #[test]
    fn encodes_arrows_normal_and_application_mode() {
        assert_eq!(encode_key(TerminalKey::ArrowUp, KeyModifiers::default(), false), b"\x1b[A");
        assert_eq!(encode_key(TerminalKey::ArrowUp, KeyModifiers::default(), true), b"\x1bOA");
        assert_eq!(encode_key(TerminalKey::ArrowRight, KeyModifiers { ctrl: true, ..KeyModifiers::default() }, false), b"\x1b[1;5C");
    }

    #[test]
    fn encodes_bracketed_paste_normalizing_crlf() {
        assert_eq!(encode_paste("a\r\nb", true), b"\x1b[200~a\rb\x1b[201~");
        assert_eq!(encode_paste("a\nb", false), b"a\rb");
    }

    #[test]
    fn encodes_sgr_mouse_and_focus_events() {
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Press, 4, 9, KeyModifiers::default(), true,),
            b"\x1b[<0;10;5M"
        );
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Left, TerminalMouseEventKind::Release, 4, 9, KeyModifiers::default(), true,),
            b"\x1b[<0;10;5m"
        );
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::WheelUp, TerminalMouseEventKind::Press, 0, 0, KeyModifiers::default(), true,),
            b"\x1b[<64;1;1M"
        );
        assert_eq!(encode_focus_event(true), b"\x1b[I");
        assert_eq!(encode_focus_event(false), b"\x1b[O");
    }
}

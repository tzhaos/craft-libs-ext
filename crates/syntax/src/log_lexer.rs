//! Zero-dependency, O(n) stateless per-line semantic lexer for `.log` files.
//!
//! Designed for instant 0 ms startup and Large File Protection Mode (>16 MiB):
//! highlights severity levels (`ERROR`/`FATAL`, `WARN`, `INFO`, `DEBUG`/`TRACE`),
//! ISO timestamps, structured `key=value` fields, quoted strings, IPv4/numeric
//! metrics, and bracketed logger targets with zero regex compilation overhead.

use crate::{HighlightRole, HighlightSpan, push_span};

/// Canonical display name for the built-in log syntax highlighter.
pub const LOG_LANGUAGE_NAME: &str = "Log";

/// Lexes a single log line into merged semantic [`HighlightSpan`]s.
#[must_use]
pub fn highlight_log_line(line: &str) -> Vec<HighlightSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut spans: Vec<HighlightSpan> = Vec::with_capacity(12);
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];

        // 1. Quoted string literal ("..." or '...')
        if b == b'"' || b == b'\'' {
            let end = scan_quoted(bytes, i, b);
            push_span(&mut spans, i, end, HighlightRole::String);
            i = end;
            continue;
        }

        // 2. ISO date/time or standalone HH:MM:SS timestamp
        if b.is_ascii_digit()
            && let Some(end) = match_timestamp(bytes, i)
        {
            push_span(&mut spans, i, end, HighlightRole::Comment);
            i = end;
            continue;
        }

        // 3. Bracketed logger target like `[http::server]` when it isn't a severity or timestamp
        if b == b'['
            && let Some((inner_end, role)) = match_bracket_tag(bytes, i)
        {
            push_span(&mut spans, i, i + 1, HighlightRole::Operator);
            push_span(&mut spans, i + 1, inner_end, role);
            push_span(&mut spans, inner_end, inner_end + 1, HighlightRole::Operator);
            i = inner_end + 1;
            continue;
        }

        // 4. ASCII word / identifier (severity level or structured `key=value`)
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-') {
                i += 1;
            }
            let word = &line[start..i];
            if let Some(role) = classify_severity(word) {
                push_span(&mut spans, start, i, role);
            } else if i < len && bytes[i] == b'=' && (i + 1 >= len || bytes[i + 1] != b'=') {
                push_span(&mut spans, start, i, HighlightRole::Function);
                push_span(&mut spans, i, i + 1, HighlightRole::Operator);
                i += 1;
            } else {
                push_span(&mut spans, start, i, HighlightRole::Plain);
            }
            continue;
        }

        // 5. Numeric literals, durations (`42ms`, `1.5s`), hex (`0x...`), and IPv4 (`127.0.0.1:8080`)
        if b.is_ascii_digit() {
            let start = i;
            let end = scan_number_or_ip(bytes, start);
            push_span(&mut spans, start, end, HighlightRole::Number);
            i = end;
            continue;
        }

        // 6. Advance by one full UTF-8 character as plain text.
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        push_span(&mut spans, i, i + ch_len, HighlightRole::Plain);
        i += ch_len;
    }

    spans
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    let len = bytes.len();
    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    len
}

fn match_timestamp(bytes: &[u8], i: usize) -> Option<usize> {
    let len = bytes.len();
    // YYYY-MM-DD or YYYY/MM/DD optionally followed by T/space + HH:MM:SS(.fff)(Z|+HH:MM)
    if i + 10 <= len
        && is_digits(&bytes[i..i + 4])
        && matches!(bytes[i + 4], b'-' | b'/')
        && is_digits(&bytes[i + 5..i + 7])
        && bytes[i + 7] == bytes[i + 4]
        && is_digits(&bytes[i + 8..i + 10])
    {
        let mut end = i + 10;
        if end + 9 <= len
            && matches!(bytes[end], b'T' | b't' | b' ')
            && let Some(time_end) = match_hms(bytes, end + 1)
        {
            end = time_end;
        }
        return Some(end);
    }
    // Standalone HH:MM:SS(.fff)(Z|+HH:MM)
    match_hms(bytes, i)
}

fn match_hms(bytes: &[u8], i: usize) -> Option<usize> {
    let len = bytes.len();
    if i + 8 > len
        || !is_digits(&bytes[i..i + 2])
        || bytes[i + 2] != b':'
        || !is_digits(&bytes[i + 3..i + 5])
        || bytes[i + 5] != b':'
        || !is_digits(&bytes[i + 6..i + 8])
    {
        return None;
    }
    let mut end = i + 8;
    // Fractional seconds: `.123456` or `,123`
    if end + 1 < len && matches!(bytes[end], b'.' | b',') && bytes[end + 1].is_ascii_digit() {
        end += 1;
        while end < len && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    // Timezone suffix: `Z` or `+08:00` / `-0500`
    if end < len && matches!(bytes[end], b'Z' | b'z') {
        end += 1;
    } else if end + 5 <= len && matches!(bytes[end], b'+' | b'-') && is_digits(&bytes[end + 1..end + 3]) {
        if end + 6 <= len && bytes[end + 3] == b':' && is_digits(&bytes[end + 4..end + 6]) {
            end += 6;
        } else if is_digits(&bytes[end + 3..end + 5]) {
            end += 5;
        }
    }
    Some(end)
}

fn match_bracket_tag(bytes: &[u8], start: usize) -> Option<(usize, HighlightRole)> {
    let len = bytes.len();
    let max_end = (start + 48).min(len);
    let mut i = start + 1;
    if i >= max_end {
        return None;
    }
    while i < max_end && bytes[i] != b']' {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/') {
            i += 1;
        } else {
            return None;
        }
    }
    if i <= start + 1 || i >= max_end || bytes[i] != b']' {
        return None;
    }
    let inner = std::str::from_utf8(&bytes[start + 1..i]).ok()?;
    if let Some(sev) = classify_severity(inner) {
        return Some((i, sev));
    }
    if inner.bytes().all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.' | b'-' | b',')) {
        return None;
    }
    Some((i, HighlightRole::Type))
}

fn scan_number_or_ip(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start;
    if i + 2 < len && bytes[i] == b'0' && matches!(bytes[i + 1], b'x' | b'X') && bytes[i + 2].is_ascii_hexdigit() {
        i += 2;
        while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
            i += 1;
        }
        return i;
    }
    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b'_') {
        i += 1;
    }
    // Optional `:port` after IPv4 (e.g. `127.0.0.1:8080`)
    if i + 1 < len && bytes[i] == b':' && bytes[i + 1].is_ascii_digit() {
        i += 1;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        return i;
    }
    // Optional short unit suffix (`ms`, `us`, `ns`, `s`, `KB`, `MB`, `GB`, `KiB`, `MiB`, `%`)
    let unit_start = i;
    while i < len && i - unit_start < 4 && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'%') {
        i += 1;
    }
    if i > unit_start && i < len && bytes[i].is_ascii_alphanumeric() {
        // Longer alphanumeric tail (e.g. `123abcde`) -> keep only the numeric prefix.
        return unit_start;
    }
    i
}

fn is_digits(slice: &[u8]) -> bool {
    !slice.is_empty() && slice.iter().all(u8::is_ascii_digit)
}

fn classify_severity(word: &str) -> Option<HighlightRole> {
    if word.len() > 10 {
        return None;
    }
    let mut upper = [0u8; 10];
    for (dst, src) in upper.iter_mut().zip(word.bytes()) {
        *dst = src.to_ascii_uppercase();
    }
    match &upper[..word.len()] {
        b"ERROR" | b"ERR" | b"FATAL" | b"CRIT" | b"CRITICAL" | b"PANIC" | b"EMERG" | b"ALERT" | b"SEVERE" | b"EXCEPTION" | b"FAIL" | b"FAILED" => {
            Some(HighlightRole::LogError)
        }
        b"WARN" | b"WARNING" | b"DEPRECATED" | b"TIMEOUT" => Some(HighlightRole::LogWarn),
        b"INFO" | b"NOTICE" | b"OK" | b"SUCCESS" | b"READY" => Some(HighlightRole::LogInfo),
        b"DEBUG" | b"TRACE" | b"VERBOSE" => Some(HighlightRole::LogDebug),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::highlight_log_line;
    use crate::HighlightRole;

    #[test]
    fn highlights_severities_timestamps_keys_and_metrics() {
        let line = "2026-11-29T18:03:01.123Z [http::server] ERROR request failed status=500 latency=42ms host=127.0.0.1:8080 msg=\"timeout\"";
        let spans = highlight_log_line(line);

        assert!(spans.iter().any(|s| s.role == HighlightRole::Comment && &line[s.start..s.end] == "2026-11-29T18:03:01.123Z"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Type && &line[s.start..s.end] == "http::server"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::LogError && &line[s.start..s.end] == "ERROR"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Function && &line[s.start..s.end] == "status"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Number && &line[s.start..s.end] == "42ms"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Number && &line[s.start..s.end] == "127.0.0.1:8080"));
        assert!(spans.iter().any(|s| s.role == HighlightRole::String && &line[s.start..s.end] == "\"timeout\""));
    }

    #[test]
    fn highlights_warn_info_debug_and_cjk_safely() {
        let warn = "18:03:01 [WARN] 连接超时 retry=3";
        let spans = highlight_log_line(warn);
        assert!(spans.iter().any(|s| s.role == HighlightRole::LogWarn && &warn[s.start..s.end] == "WARN"));

        let info = "INFO server ready";
        assert!(highlight_log_line(info).iter().any(|s| s.role == HighlightRole::LogInfo));

        let dbg = "DEBUG trace payload";
        assert!(highlight_log_line(dbg).iter().any(|s| s.role == HighlightRole::LogDebug));
    }
}

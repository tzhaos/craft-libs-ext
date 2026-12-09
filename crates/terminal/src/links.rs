//! Clickable URL & local filesystem path detector for terminal rows (`Ctrl+Click` navigation).

use std::path::{Path, PathBuf};

use crate::model::RowSnapshot;

/// Destination represented by a clickable span inside a terminal row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    Url(String),
    LocalPath { path: PathBuf, line: Option<u32>, col: Option<u32> },
}

/// Column span (`start_col..=end_col`, 0-based grid columns) of a clickable link in a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedLink {
    pub start_col: u16,
    pub end_col: u16,
    pub target: LinkTarget,
}

/// Scans a rendered [`RowSnapshot`] for clickable URLs and local file paths.
///
/// When `cwd` is supplied, relative compiler/diagnostic paths (such as `src/lib.rs:42:5`)
/// are resolved against `cwd`.
#[must_use]
pub fn detect_row_links(row: &RowSnapshot, cwd: Option<&Path>) -> Vec<DetectedLink> {
    let mut chars: Vec<(u16, char)> = Vec::with_capacity(row.cells.len());
    for (col_idx, cell) in row.cells.iter().enumerate() {
        if cell.is_wide_continuation {
            continue;
        }
        let col = u16::try_from(col_idx).unwrap_or(0);
        if cell.text.is_empty() {
            chars.push((col, ' '));
        } else {
            for ch in cell.text.chars() {
                chars.push((col, ch));
            }
        }
    }

    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].1.is_whitespace() {
            i += 1;
        }
        if let Some(link) = classify_token(&chars[start..i], cwd) {
            out.push(link);
        }
    }
    out
}

/// Finds the clickable link covering `(row, col)` if any.
#[must_use]
pub fn link_at_column(row: &RowSnapshot, col: u16, cwd: Option<&Path>) -> Option<DetectedLink> {
    detect_row_links(row, cwd).into_iter().find(|link| col >= link.start_col && col <= link.end_col)
}

fn classify_token(slice: &[(u16, char)], cwd: Option<&Path>) -> Option<DetectedLink> {
    let (trim_l, trim_r) = trim_wrapping_punctuation(slice);
    if trim_l >= trim_r {
        return None;
    }
    let sub = &slice[trim_l..trim_r];
    let token: String = sub.iter().map(|(_, c)| *c).collect();
    let start_col = sub.first()?.0;
    let end_col = sub.last()?.0;

    if token.starts_with("https://") || token.starts_with("http://") {
        if token.len() > 10 {
            return Some(DetectedLink { start_col, end_col, target: LinkTarget::Url(token) });
        }
        return None;
    }

    if let Some((path, line, col)) = parse_local_path_token(&token, cwd) {
        return Some(DetectedLink { start_col, end_col, target: LinkTarget::LocalPath { path, line, col } });
    }
    None
}

fn trim_wrapping_punctuation(slice: &[(u16, char)]) -> (usize, usize) {
    let mut l = 0;
    let mut r = slice.len();
    while l < r && matches!(slice[l].1, '(' | '[' | '{' | '<' | '\'' | '"' | '`') {
        l += 1;
    }
    while r > l && matches!(slice[r - 1].1, ')' | ']' | '}' | '>' | '\'' | '"' | '`' | ',' | ';' | '.') {
        r -= 1;
    }
    (l, r)
}

fn parse_local_path_token(token: &str, cwd: Option<&Path>) -> Option<(PathBuf, Option<u32>, Option<u32>)> {
    // Strip trailing `:line` or `:line:col` safely (without confusing `C:\` drive colon).
    let (path_part, line, col) = split_line_col_suffix(token);
    if is_windows_abs_path(path_part) || path_part.starts_with("\\\\") {
        return Some((PathBuf::from(path_part), line, col));
    }
    // Relative path with directory separator and file extension or explicit line number (e.g. `src/lib.rs:42`)
    let has_sep = path_part.contains('/') || path_part.contains('\\');
    let has_ext = Path::new(path_part).extension().is_some();
    if has_sep && (has_ext || line.is_some()) && !path_part.contains("://") {
        let resolved = match cwd {
            Some(base) => base.join(path_part),
            None => PathBuf::from(path_part),
        };
        return Some((resolved, line, col));
    }
    None
}

fn is_windows_abs_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

fn split_line_col_suffix(token: &str) -> (&str, Option<u32>, Option<u32>) {
    let min_colon_idx = if is_windows_abs_path(token) { 2 } else { 0 };
    if let Some((prefix, last)) = token.rsplit_once(':')
        && prefix.len() > min_colon_idx
        && let Ok(n1) = last.parse::<u32>()
    {
        if let Some((p2, mid)) = prefix.rsplit_once(':')
            && p2.len() > min_colon_idx
            && let Ok(n0) = mid.parse::<u32>()
        {
            return (p2, Some(n0), Some(n1));
        }
        return (prefix, Some(n1), None);
    }
    (token, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TerminalSession;

    #[test]
    fn detects_urls_windows_paths_and_relative_compiler_locations() {
        let sess = TerminalSession::from_static_buffer(
            120,
            4,
            20,
            b"Docs: (https://example.com/guide), file F:\\Workspace\\app.rs:42:9 and crates/ui/src/lib.rs:12\r\n",
        );
        let snap = sess.snapshot();
        let cwd = PathBuf::from(r"F:\Workspace\Crafts\FileCraft");
        let links = detect_row_links(&snap.rows[0], Some(&cwd));
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].target, LinkTarget::Url("https://example.com/guide".to_owned()));
        assert_eq!(links[1].target, LinkTarget::LocalPath { path: PathBuf::from(r"F:\Workspace\app.rs"), line: Some(42), col: Some(9) });
        assert_eq!(links[2].target, LinkTarget::LocalPath { path: cwd.join("crates/ui/src/lib.rs"), line: Some(12), col: None });
    }
}

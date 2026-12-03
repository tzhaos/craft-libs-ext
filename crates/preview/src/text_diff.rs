//! Content-first text diffing (side-by-side & unified) with `craft-encoding` 17-encoding
//! auto-detection, `craft-syntax` language resolution, and bounded forced-text fallback.

use std::io::Read;
use std::path::Path;

use craft_encoding::{TextEncoding, decode_auto, is_likely_binary};
use craft_syntax::fast_syntax_name_for_path;
use similar::{ChangeTag, TextDiff};

/// Maximum file size decoded eagerly as text diff (2 MiB). Larger files route to binary inspection
/// unless the user explicitly invokes [`read_bounded_text_preview`].
pub const MAX_TEXT_DIFF_BYTES: usize = 2 * 1024 * 1024;
/// Default bounded byte cap for forced "View as Text" fallback preview (256 KiB).
pub const FORCED_TEXT_PREVIEW_BYTES: usize = 256 * 1024;

/// A single row in a side-by-side diff table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideBySideRow {
    pub left_line: Option<usize>,
    pub left_text: String,
    pub left_kind: LineKind,
    pub right_line: Option<usize>,
    pub right_text: String,
    pub right_kind: LineKind,
}

/// Visual classification of a line in a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Unchanged,
    Added,
    Deleted,
    Empty,
}

/// Unified diff row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedRow {
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub kind: LineKind,
    pub text: String,
}

/// Computed text diff payload ready for rendering or CLI export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextDiffModel {
    pub added_lines: usize,
    pub deleted_lines: usize,
    pub line_ending: &'static str,
    pub encoding_label: &'static str,
    pub language: String,
    pub byte_len: usize,
    pub truncated: bool,
    /// Starting row indices of each contiguous changed hunk in `side_by_side`.
    pub hunk_starts: Vec<usize>,
    pub side_by_side: Vec<SideBySideRow>,
    pub unified: Vec<UnifiedRow>,
}

/// Sniffs whether a byte buffer appears to be binary (delegates to `craft-encoding` + `craft-sniff`).
#[must_use]
pub fn looks_binary(bytes: &[u8]) -> bool {
    is_likely_binary(bytes)
}

/// Decodes arbitrary text bytes via `craft-encoding` (UTF-8/BOM, UTF-16 LE/BE, GB18030, Big5, Shift_JIS, etc.).
#[must_use]
pub fn decode_text_bytes(bytes: &[u8]) -> (String, TextEncoding) {
    let decoded = decode_auto(bytes);
    (decoded.text, decoded.encoding)
}

/// Detects dominant line ending style.
#[must_use]
pub fn detect_line_ending(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let total_lf = text.matches('\n').count();
    if crlf > 0 && crlf * 2 >= total_lf { "CRLF" } else { "LF" }
}

/// Computes both unified and side-by-side line diffs between `old_text` and `new_text`
/// with explicit encoding and syntax language metadata.
#[must_use]
pub fn compute_text_diff_with_meta(old_text: &str, new_text: &str, encoding_label: &'static str, language: String, truncated: bool) -> TextDiffModel {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut unified = Vec::new();
    let mut side_by_side = Vec::new();
    let mut hunk_starts = Vec::new();
    let mut added_lines = 0usize;
    let mut deleted_lines = 0usize;

    let mut pending_deletes: Vec<(usize, String)> = Vec::new();
    let mut pending_inserts: Vec<(usize, String)> = Vec::new();
    let mut in_hunk = false;

    let flush_pending = |side_by_side: &mut Vec<SideBySideRow>,
                         hunk_starts: &mut Vec<usize>,
                         pending_deletes: &mut Vec<(usize, String)>,
                         pending_inserts: &mut Vec<(usize, String)>,
                         in_hunk: &mut bool| {
        if pending_deletes.is_empty() && pending_inserts.is_empty() {
            return;
        }
        if !*in_hunk {
            hunk_starts.push(side_by_side.len());
            *in_hunk = true;
        }
        let max_len = pending_deletes.len().max(pending_inserts.len());
        for i in 0..max_len {
            let left = pending_deletes.get(i);
            let right = pending_inserts.get(i);
            side_by_side.push(SideBySideRow {
                left_line: left.map(|(n, _)| *n),
                left_text: left.map(|(_, s)| s.clone()).unwrap_or_default(),
                left_kind: if left.is_some() { LineKind::Deleted } else { LineKind::Empty },
                right_line: right.map(|(n, _)| *n),
                right_text: right.map(|(_, s)| s.clone()).unwrap_or_default(),
                right_kind: if right.is_some() { LineKind::Added } else { LineKind::Empty },
            });
        }
        pending_deletes.clear();
        pending_inserts.clear();
    };

    for change in diff.iter_all_changes() {
        let text = change.to_string_lossy().trim_end_matches(['\r', '\n']).to_owned();
        let old_ln = change.old_index().map(|i| i + 1);
        let new_ln = change.new_index().map(|i| i + 1);

        match change.tag() {
            ChangeTag::Equal => {
                flush_pending(&mut side_by_side, &mut hunk_starts, &mut pending_deletes, &mut pending_inserts, &mut in_hunk);
                in_hunk = false;
                unified.push(UnifiedRow { old_line: old_ln, new_line: new_ln, kind: LineKind::Unchanged, text: text.clone() });
                side_by_side.push(SideBySideRow {
                    left_line: old_ln,
                    left_text: text.clone(),
                    left_kind: LineKind::Unchanged,
                    right_line: new_ln,
                    right_text: text,
                    right_kind: LineKind::Unchanged,
                });
            }
            ChangeTag::Delete => {
                deleted_lines += 1;
                unified.push(UnifiedRow { old_line: old_ln, new_line: None, kind: LineKind::Deleted, text: text.clone() });
                pending_deletes.push((old_ln.unwrap_or(0), text));
            }
            ChangeTag::Insert => {
                added_lines += 1;
                unified.push(UnifiedRow { old_line: None, new_line: new_ln, kind: LineKind::Added, text: text.clone() });
                pending_inserts.push((new_ln.unwrap_or(0), text));
            }
        }
    }

    flush_pending(&mut side_by_side, &mut hunk_starts, &mut pending_deletes, &mut pending_inserts, &mut in_hunk);

    let line_ending = if !new_text.is_empty() { detect_line_ending(new_text) } else { detect_line_ending(old_text) };

    TextDiffModel {
        added_lines,
        deleted_lines,
        line_ending,
        encoding_label,
        language,
        byte_len: new_text.len().max(old_text.len()),
        truncated,
        hunk_starts,
        side_by_side,
        unified,
    }
}

/// Computes both unified and side-by-side line diffs between UTF-8 `old_text` and `new_text`.
#[must_use]
pub fn compute_text_diff(old_text: &str, new_text: &str) -> TextDiffModel {
    compute_text_diff_with_meta(old_text, new_text, "UTF-8", "Plain Text".to_owned(), false)
}

/// Forced bounded read-only text preview ("View as Text" escape hatch) for large or uncommon files.
pub fn read_bounded_text_preview(repo_path: &str, file_path: &Path, max_bytes: usize) -> Result<TextDiffModel, String> {
    let mut f = std::fs::File::open(file_path).map_err(|e| format!("failed to open file: {e}"))?;
    let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::new();
    let cap = max_bytes.max(4096) as u64;
    f.by_ref().take(cap).read_to_end(&mut buf).map_err(|e| format!("failed to read file: {e}"))?;
    let truncated = total_len > buf.len() as u64;
    let (decoded, enc) = decode_text_bytes(&buf);
    let clean: String = decoded.chars().map(|c| if c == '\0' { '·' } else { c }).collect();
    let lang = fast_syntax_name_for_path(repo_path);
    Ok(compute_text_diff_with_meta(&clean, &clean, enc.label(), lang, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_modified_hunks_side_by_side() {
        let old = "a = 1\nb = 2\nc = 3\n";
        let new = "a = 1\nb = 20\nd = 4\nc = 3\n";
        let model = compute_text_diff(old, new);
        assert_eq!(model.added_lines, 2);
        assert_eq!(model.deleted_lines, 1);
        assert_eq!(model.hunk_starts, vec![1]);
        assert_eq!(model.side_by_side.len(), 4);
    }

    #[test]
    fn gbk_chinese_text_is_not_misclassified_as_binary() {
        let (gbk_bytes, had_unmappable) = craft_encoding::encode_text("中文文本配置\n参数=42\n", TextEncoding::Gb18030);
        assert!(!had_unmappable);
        assert!(!looks_binary(&gbk_bytes));
        let (decoded, enc) = decode_text_bytes(&gbk_bytes);
        assert!(decoded.contains("中文文本配置"));
        assert_eq!(enc.label(), "GB18030");
    }
}

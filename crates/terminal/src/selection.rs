//! Terminal text selection, word/line boundary expansion, plain-text extraction, and search.

use crate::model::{RowSnapshot, ScreenSnapshot};

/// Zero-based cell coordinate inside the visible viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridPoint {
    pub row: u16,
    pub col: u16,
}

impl GridPoint {
    #[must_use]
    pub const fn new(row: u16, col: u16) -> Self {
        Self { row, col }
    }
}

/// Anchor-to-focus text selection inside the visible terminal viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: GridPoint,
    pub focus: GridPoint,
}

impl TextSelection {
    #[must_use]
    pub const fn new(anchor: GridPoint, focus: GridPoint) -> Self {
        Self { anchor, focus }
    }

    /// Returns `(start, end)` ordered lexicographically by `(row, col)`.
    #[must_use]
    pub fn ordered(self) -> (GridPoint, GridPoint) {
        if self.anchor <= self.focus { (self.anchor, self.focus) } else { (self.focus, self.anchor) }
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.anchor == self.focus
    }

    /// Returns true if `(row, col)` lies within this selection (inclusive of endpoints).
    #[must_use]
    pub fn contains(self, row: u16, col: u16) -> bool {
        let (start, end) = self.ordered();
        let point = GridPoint::new(row, col);
        point >= start && point <= end
    }

    /// Extracts selected text from a [`ScreenSnapshot`], trimming trailing spaces on non-wrapped rows.
    #[must_use]
    pub fn extract_text(self, snapshot: &ScreenSnapshot) -> String {
        let (start, end) = self.ordered();
        let mut out = String::new();
        for row_idx in start.row..=end.row {
            let Some(row) = snapshot.rows.get(usize::from(row_idx)) else {
                continue;
            };
            let col_start = if row_idx == start.row { usize::from(start.col) } else { 0 };
            let col_end =
                if row_idx == end.row { usize::from(end.col).min(row.cells.len().saturating_sub(1)) } else { row.cells.len().saturating_sub(1) };
            if col_start <= col_end && col_start < row.cells.len() {
                let mut line = extract_row_slice(row, col_start, col_end);
                if row_idx < end.row && !row.wrapped {
                    while line.ends_with(' ') {
                        line.pop();
                    }
                    out.push_str(&line);
                    out.push('\n');
                } else {
                    if row_idx == end.row {
                        while line.ends_with(' ') {
                            line.pop();
                        }
                    }
                    out.push_str(&line);
                }
            } else if row_idx < end.row && !row.wrapped {
                out.push('\n');
            }
        }
        out
    }

    /// Expands a single grid point into a word selection (double-click behavior).
    #[must_use]
    pub fn word_at(snapshot: &ScreenSnapshot, point: GridPoint) -> Option<Self> {
        let row = snapshot.rows.get(usize::from(point.row))?;
        let col = usize::from(point.col).min(row.cells.len().saturating_sub(1));
        if row.cells.is_empty() {
            return None;
        }
        let target_is_word = is_word_cell(&row.cells[col].text);
        let mut left = col;
        while left > 0 && is_word_cell(&row.cells[left - 1].text) == target_is_word {
            left -= 1;
        }
        let mut right = col;
        while right + 1 < row.cells.len() && is_word_cell(&row.cells[right + 1].text) == target_is_word {
            right += 1;
        }
        Some(Self::new(
            GridPoint::new(point.row, u16::try_from(left).unwrap_or(0)),
            GridPoint::new(point.row, u16::try_from(right).unwrap_or(point.col)),
        ))
    }

    /// Selects an entire row (triple-click behavior).
    #[must_use]
    pub fn line_at(snapshot: &ScreenSnapshot, row_idx: u16) -> Option<Self> {
        let row = snapshot.rows.get(usize::from(row_idx))?;
        let last_col = row.cells.len().saturating_sub(1);
        Some(Self::new(GridPoint::new(row_idx, 0), GridPoint::new(row_idx, u16::try_from(last_col).unwrap_or(0))))
    }
}

fn extract_row_slice(row: &RowSnapshot, start_col: usize, end_col: usize) -> String {
    let mut line = String::with_capacity(end_col.saturating_sub(start_col) + 1);
    for col in start_col..=end_col {
        let Some(cell) = row.cells.get(col) else {
            break;
        };
        if cell.is_wide_continuation {
            continue;
        }
        if cell.text.is_empty() {
            line.push(' ');
        } else {
            line.push_str(&cell.text);
        }
    }
    line
}

fn is_word_cell(text: &str) -> bool {
    let Some(ch) = text.chars().next() else {
        return false;
    };
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':')
}

/// Case-insensitive substring match located in the visible terminal viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
}

/// Match located anywhere across scrollback history + visible viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbackSearchMatch {
    /// Scroll offset (`0` = live bottom screen; `> 0` = lines scrolled up into history).
    pub scroll_offset: usize,
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
}

/// Finds all occurrences of `query` in a single [`RowSnapshot`].
#[must_use]
pub fn find_row_matches(row: &RowSnapshot, row_idx: u16, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let needle_vec: Vec<char> = if case_sensitive { trimmed.chars().collect() } else { trimmed.to_lowercase().chars().collect() };
    let needle_chars = needle_vec.len();
    let mut cell_chars: Vec<(u16, char)> = Vec::with_capacity(row.cells.len());
    for (col_idx, cell) in row.cells.iter().enumerate() {
        if cell.is_wide_continuation {
            continue;
        }
        let ch = cell.text.chars().next().unwrap_or(' ');
        let col_u16 = u16::try_from(col_idx).unwrap_or(0);
        if case_sensitive {
            cell_chars.push((col_u16, ch));
        } else {
            for lc in ch.to_lowercase() {
                cell_chars.push((col_u16, lc));
            }
        }
    }
    if cell_chars.len() < needle_chars {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut i = 0;
    while i + needle_chars <= cell_chars.len() {
        let matched = (0..needle_chars).all(|k| cell_chars[i + k].1 == needle_vec[k]);
        if matched {
            let start_col = cell_chars[i].0;
            let end_col = cell_chars[i + needle_chars - 1].0;
            matches.push(SearchMatch { row: row_idx, start_col, end_col });
            i += needle_chars;
        } else {
            i += 1;
        }
    }
    matches
}

/// Finds all case-insensitive occurrences of `query` in the visible viewport rows.
#[must_use]
pub fn find_viewport_matches(snapshot: &ScreenSnapshot, query: &str) -> Vec<SearchMatch> {
    let mut matches = Vec::new();
    for (row_idx, row) in snapshot.rows.iter().enumerate() {
        if let Ok(row_u16) = u16::try_from(row_idx) {
            matches.extend(find_row_matches(row, row_u16, query, false));
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TerminalSession;

    #[test]
    fn extracts_selected_text_and_finds_matches() {
        let session = TerminalSession::from_static_buffer(40, 6, 100, b"PS F:\\CodeCraft> cargo test\r\ntest result: ok. 12 passed\r\n");
        let snap = session.snapshot();
        let sel = TextSelection::new(GridPoint::new(0, 17), GridPoint::new(0, 26));
        assert_eq!(sel.extract_text(&snap), "cargo test");

        let hits = find_viewport_matches(&snap, "TEST");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].row, 0);
        assert_eq!(hits[1].row, 1);
    }

    #[test]
    fn word_and_line_selection_work() {
        let session = TerminalSession::from_static_buffer(30, 4, 50, b"hello craft_terminal world\r\n");
        let snap = session.snapshot();
        let word = TextSelection::word_at(&snap, GridPoint::new(0, 10));
        assert!(word.is_some());
        if let Some(sel) = word {
            assert_eq!(sel.extract_text(&snap), "craft_terminal");
        }
        let line = TextSelection::line_at(&snap, 0);
        assert!(line.is_some());
        if let Some(sel) = line {
            assert_eq!(sel.extract_text(&snap), "hello craft_terminal world");
        }
    }
}

//! Structured CSV table parsing and cell-level diffing for research datasets & manifests.

use std::path::Path;

/// Maximum rows parsed for interactive table diffing.
pub const MAX_CSV_PREVIEW_ROWS: usize = 500;

/// Status of a single CSV row or cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellDiffKind {
    Unchanged,
    Modified,
    Added,
    Removed,
}

/// Diffed cell value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffCell {
    pub old_val: Option<String>,
    pub new_val: String,
    pub kind: CellDiffKind,
}

/// Diffed CSV row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvDiffRow {
    pub row_number: usize,
    pub kind: CellDiffKind,
    pub cells: Vec<DiffCell>,
}

/// Computed CSV table diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvDiffModel {
    pub headers: Vec<String>,
    pub rows: Vec<CsvDiffRow>,
    pub total_rows: usize,
    pub changed_cells: usize,
    pub truncated: bool,
}

/// Returns `true` if path ends with `.csv` or `.tsv`.
#[must_use]
pub fn is_tabular_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
    matches!(ext.to_ascii_lowercase().as_str(), "csv" | "tsv")
}

/// Maximum columns parsed per CSV/TSV record.
const MAX_CSV_PREVIEW_COLS: usize = 64;

/// Parses CSV/TSV text into rows of string cells using official `craft-csv` (RFC 4180 + delimiter sniffing).
#[must_use]
pub fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let rows = craft_csv::records(text, delimiter, '"', MAX_CSV_PREVIEW_ROWS + 2, MAX_CSV_PREVIEW_COLS);
    rows.into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect()
}

/// Computes a row-aligned cell diff between `old_text` and `new_text`.
#[must_use]
pub fn compute_csv_diff(old_text: &str, new_text: &str, is_tsv: bool) -> CsvDiffModel {
    let delim = if is_tsv {
        '\t'
    } else {
        let sample = if !new_text.trim().is_empty() { new_text } else { old_text };
        char::from(craft_csv::sniff_csv_delimiter(sample, '"'))
    };
    let old_rows = parse_delimited(old_text, delim);
    let new_rows = parse_delimited(new_text, delim);

    let headers = new_rows.first().or_else(|| old_rows.first()).cloned().unwrap_or_default();
    let old_data = old_rows.get(1..).unwrap_or(&[]);
    let new_data = new_rows.get(1..).unwrap_or(&[]);
    let total_rows = old_data.len().max(new_data.len());
    let truncated = total_rows > MAX_CSV_PREVIEW_ROWS;
    let limit = total_rows.min(MAX_CSV_PREVIEW_ROWS);
    let col_count = headers.len().max(1);

    let mut rows = Vec::with_capacity(limit);
    let mut changed_cells = 0usize;

    for idx in 0..limit {
        let old_r = old_data.get(idx);
        let new_r = new_data.get(idx);
        match (old_r, new_r) {
            (None, Some(nr)) => {
                let cells = (0..col_count)
                    .map(|c| {
                        changed_cells += 1;
                        DiffCell { old_val: None, new_val: nr.get(c).cloned().unwrap_or_default(), kind: CellDiffKind::Added }
                    })
                    .collect();
                rows.push(CsvDiffRow { row_number: idx + 1, kind: CellDiffKind::Added, cells });
            }
            (Some(or), None) => {
                let cells = (0..col_count)
                    .map(|c| {
                        changed_cells += 1;
                        DiffCell { old_val: or.get(c).cloned(), new_val: String::new(), kind: CellDiffKind::Removed }
                    })
                    .collect();
                rows.push(CsvDiffRow { row_number: idx + 1, kind: CellDiffKind::Removed, cells });
            }
            (Some(or), Some(nr)) => {
                let mut row_modified = false;
                let cells = (0..col_count)
                    .map(|c| {
                        let ov = or.get(c).map(String::as_str).unwrap_or("");
                        let nv = nr.get(c).map(String::as_str).unwrap_or("");
                        if ov == nv {
                            DiffCell { old_val: None, new_val: nv.to_owned(), kind: CellDiffKind::Unchanged }
                        } else {
                            row_modified = true;
                            changed_cells += 1;
                            DiffCell { old_val: Some(ov.to_owned()), new_val: nv.to_owned(), kind: CellDiffKind::Modified }
                        }
                    })
                    .collect();
                rows.push(CsvDiffRow {
                    row_number: idx + 1,
                    kind: if row_modified { CellDiffKind::Modified } else { CellDiffKind::Unchanged },
                    cells,
                });
            }
            (None, None) => {}
        }
    }

    CsvDiffModel { headers, rows, total_rows, changed_cells, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cell_modifications_and_added_rows() {
        let old = "id,psnr,split\nimg01,31.2,train\n";
        let new = "id,psnr,split\nimg01,34.8,train\nimg02,35.1,val\n";
        let diff = compute_csv_diff(old, new, false);
        assert_eq!(diff.headers, vec!["id", "psnr", "split"]);
        assert_eq!(diff.rows.len(), 2);
        assert_eq!(diff.rows[0].cells[1].kind, CellDiffKind::Modified);
        assert_eq!(diff.rows[1].kind, CellDiffKind::Added);
    }
}

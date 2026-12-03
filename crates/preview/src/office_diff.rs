//! UE5-Blueprint-style structural visual diff engines for PowerPoint (`.pptx`) and
//! Excel/Spreadsheets (`.xlsx`, `.xls`, `.ods`).

use std::collections::BTreeMap;

use similar::{ChangeTag, TextDiff};

use crate::doc_diff::{ChangeKind, ChartVisualDiff, compute_chart_diff_public};
use crate::document::{PresentationSlide, SpreadsheetSheet};
use crate::rich_doc::SlideElement;

/// Visual diff status for an individual element on a PowerPoint slide canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementDiffStatus {
    Unchanged,
    Added,
    Removed,
    Modified,
}

/// One human-readable entry in a slide's UE5-style element-level change drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlideElementChange {
    pub kind: ChangeKind,
    pub element_label: String,
    pub old_summary: String,
    pub new_summary: String,
}

/// Visual diff between a baseline slide and a working slide.
#[derive(Clone, Debug)]
pub struct SlideVisualDiff {
    pub slide_number: usize,
    pub status: ElementDiffStatus,
    pub old_slide: Option<PresentationSlide>,
    pub new_slide: Option<PresentationSlide>,
    pub old_elem_status: Vec<ElementDiffStatus>,
    pub new_elem_status: Vec<ElementDiffStatus>,
    pub chart_diffs: BTreeMap<usize, ChartVisualDiff>,
    pub element_changes: Vec<SlideElementChange>,
}

/// Complete deck-level visual structural diff for PowerPoint presentations.
#[derive(Clone, Debug, Default)]
pub struct PptxVisualDiff {
    pub slides: Vec<SlideVisualDiff>,
    pub added_slides: usize,
    pub removed_slides: usize,
    pub modified_slides: usize,
    pub chart_changes: usize,
    pub text_changes: usize,
    pub table_changes: usize,
}

impl PptxVisualDiff {
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.added_slides + self.removed_slides + self.modified_slides > 0
    }
}

/// Computes a slide-by-slide and element-by-element visual diff between two PowerPoint decks.
#[must_use]
pub fn compute_pptx_visual_diff(old_slides: &[PresentationSlide], new_slides: &[PresentationSlide]) -> PptxVisualDiff {
    let max_len = old_slides.len().max(new_slides.len());
    let mut out = PptxVisualDiff::default();

    for i in 0..max_len {
        match (old_slides.get(i), new_slides.get(i)) {
            (Some(old_s), Some(new_s)) => {
                let sdiff = diff_slide_pair(i + 1, old_s, new_s, &mut out);
                if sdiff.status == ElementDiffStatus::Modified {
                    out.modified_slides += 1;
                }
                out.slides.push(sdiff);
            }
            (None, Some(new_s)) => {
                out.added_slides += 1;
                let new_elem_status = vec![ElementDiffStatus::Added; new_s.elements.len()];
                out.slides.push(SlideVisualDiff {
                    slide_number: i + 1,
                    status: ElementDiffStatus::Added,
                    old_slide: None,
                    new_slide: Some(new_s.clone()),
                    old_elem_status: Vec::new(),
                    new_elem_status,
                    chart_diffs: BTreeMap::new(),
                    element_changes: vec![SlideElementChange {
                        kind: ChangeKind::Added,
                        element_label: format!("Slide {}", i + 1),
                        old_summary: String::new(),
                        new_summary: if new_s.title.is_empty() { "New slide added".to_owned() } else { new_s.title.clone() },
                    }],
                });
            }
            (Some(old_s), None) => {
                out.removed_slides += 1;
                let old_elem_status = vec![ElementDiffStatus::Removed; old_s.elements.len()];
                out.slides.push(SlideVisualDiff {
                    slide_number: i + 1,
                    status: ElementDiffStatus::Removed,
                    old_slide: Some(old_s.clone()),
                    new_slide: None,
                    old_elem_status,
                    new_elem_status: Vec::new(),
                    chart_diffs: BTreeMap::new(),
                    element_changes: vec![SlideElementChange {
                        kind: ChangeKind::Removed,
                        element_label: format!("Slide {}", i + 1),
                        old_summary: if old_s.title.is_empty() { "Slide removed".to_owned() } else { old_s.title.clone() },
                        new_summary: String::new(),
                    }],
                });
            }
            (None, None) => {}
        }
    }

    out
}

fn diff_slide_pair(slide_number: usize, old_s: &PresentationSlide, new_s: &PresentationSlide, totals: &mut PptxVisualDiff) -> SlideVisualDiff {
    let max_e = old_s.elements.len().max(new_s.elements.len());
    let mut old_elem_status = vec![ElementDiffStatus::Unchanged; old_s.elements.len()];
    let mut new_elem_status = vec![ElementDiffStatus::Unchanged; new_s.elements.len()];
    let mut chart_diffs = BTreeMap::new();
    let mut element_changes = Vec::new();

    for ei in 0..max_e {
        match (old_s.elements.get(ei), new_s.elements.get(ei)) {
            (Some(oe), Some(ne)) => {
                if !same_slide_element(oe, ne) {
                    old_elem_status[ei] = ElementDiffStatus::Modified;
                    new_elem_status[ei] = ElementDiffStatus::Modified;
                    record_modified_slide_element(ei, oe, ne, &mut chart_diffs, &mut element_changes, totals);
                }
            }
            (None, Some(ne)) => {
                new_elem_status[ei] = ElementDiffStatus::Added;
                totals.text_changes += 1;
                element_changes.push(SlideElementChange {
                    kind: ChangeKind::Added,
                    element_label: format!("+ {} #{}", element_kind_name(ne), ei + 1),
                    old_summary: String::new(),
                    new_summary: summarize_slide_element(ne),
                });
            }
            (Some(oe), None) => {
                old_elem_status[ei] = ElementDiffStatus::Removed;
                totals.text_changes += 1;
                element_changes.push(SlideElementChange {
                    kind: ChangeKind::Removed,
                    element_label: format!("− {} #{}", element_kind_name(oe), ei + 1),
                    old_summary: summarize_slide_element(oe),
                    new_summary: String::new(),
                });
            }
            (None, None) => {}
        }
    }

    let status = if element_changes.is_empty() && old_s.background == new_s.background && old_s.notes == new_s.notes {
        ElementDiffStatus::Unchanged
    } else {
        ElementDiffStatus::Modified
    };

    SlideVisualDiff {
        slide_number,
        status,
        old_slide: Some(old_s.clone()),
        new_slide: Some(new_s.clone()),
        old_elem_status,
        new_elem_status,
        chart_diffs,
        element_changes,
    }
}

fn record_modified_slide_element(
    ei: usize,
    oe: &SlideElement,
    ne: &SlideElement,
    chart_diffs: &mut BTreeMap<usize, ChartVisualDiff>,
    element_changes: &mut Vec<SlideElementChange>,
    totals: &mut PptxVisualDiff,
) {
    match (oe, ne) {
        (SlideElement::Chart { chart: oc, .. }, SlideElement::Chart { chart: nc, .. }) => {
            let cd = compute_chart_diff_public(oc, nc);
            let summary = cd
                .deltas
                .iter()
                .take(4)
                .filter_map(|pt| {
                    let (ov, nv, d) = (pt.old_val?, pt.new_val?, pt.delta?);
                    let sign = if d >= 0.0 { "+" } else { "" };
                    Some(format!("{}: {ov:.1}→{nv:.1} ({sign}{d:.1})", pt.category_name))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            totals.chart_changes += 1;
            chart_diffs.insert(ei, cd);
            element_changes.push(SlideElementChange {
                kind: ChangeKind::Modified,
                element_label: format!("~ Chart #{}", ei + 1),
                old_summary: oc.title.clone().unwrap_or_default(),
                new_summary: if summary.is_empty() { "Chart updated".to_owned() } else { summary },
            });
        }
        (SlideElement::Table { .. }, SlideElement::Table { .. }) => {
            totals.table_changes += 1;
            element_changes.push(SlideElementChange {
                kind: ChangeKind::Modified,
                element_label: format!("~ Table #{}", ei + 1),
                old_summary: summarize_slide_element(oe),
                new_summary: summarize_slide_element(ne),
            });
        }
        _ => {
            totals.text_changes += 1;
            element_changes.push(SlideElementChange {
                kind: ChangeKind::Modified,
                element_label: format!("~ {} #{}", element_kind_name(ne), ei + 1),
                old_summary: summarize_slide_element(oe),
                new_summary: summarize_slide_element(ne),
            });
        }
    }
}

fn same_slide_element(a: &SlideElement, b: &SlideElement) -> bool {
    match (a, b) {
        (SlideElement::Shape { rect: ra, fill: fa, paragraphs: pa, .. }, SlideElement::Shape { rect: rb, fill: fb, paragraphs: pb, .. }) => {
            ra == rb && fa == fb && pa == pb
        }
        (SlideElement::Chart { rect: ra, chart: ca }, SlideElement::Chart { rect: rb, chart: cb }) => ra == rb && ca == cb,
        (SlideElement::Table { rect: ra, table: ta }, SlideElement::Table { rect: rb, table: tb }) => {
            ra == rb
                && ta.rows.len() == tb.rows.len()
                && ta.rows.iter().zip(&tb.rows).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(cx, cy)| cx.text == cy.text))
        }
        (SlideElement::Image { rect: ra, bitmap: ba }, SlideElement::Image { rect: rb, bitmap: bb }) => {
            ra == rb && ba.width == bb.width && ba.height == bb.height && ba.rgba == bb.rgba
        }
        _ => false,
    }
}

fn element_kind_name(e: &SlideElement) -> &'static str {
    match e {
        SlideElement::Shape { .. } => "Shape",
        SlideElement::Image { .. } => "Image",
        SlideElement::Table { .. } => "Table",
        SlideElement::Chart { .. } => "Chart",
    }
}

fn summarize_slide_element(e: &SlideElement) -> String {
    match e {
        SlideElement::Shape { paragraphs, .. } => {
            let joined = paragraphs.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(" · ");
            if joined.chars().count() > 110 { format!("{}…", joined.chars().take(108).collect::<String>()) } else { joined }
        }
        SlideElement::Chart { chart, .. } => chart.title.clone().unwrap_or_else(|| "Chart".to_owned()),
        SlideElement::Table { table, .. } => format!("{} rows × {} cols", table.rows.len(), table.grid_weights.len()),
        SlideElement::Image { bitmap, .. } => format!("Image {}×{}", bitmap.width, bitmap.height),
    }
}

// ---------------------------------------------------------------------------
// Excel / Spreadsheet Multi-Sheet Semantic & Formula Diff
// ---------------------------------------------------------------------------

/// One changed formula record shown in the bottom Formula Diff Inspector card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormulaDiffEntry {
    pub cell_ref: String,
    pub old_formula: String,
    pub new_formula: String,
}

/// One cell inside a diffed spreadsheet row.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetDiffCell {
    pub old_val: String,
    pub new_val: String,
    pub delta: Option<f64>,
    pub old_formula: String,
    pub new_formula: String,
    pub formula_changed: bool,
    pub status: ElementDiffStatus,
}

/// One aligned row inside a diffed worksheet.
#[derive(Clone, Debug)]
pub struct SheetDiffRow {
    pub row_number: usize,
    pub status: ElementDiffStatus,
    pub cells: Vec<SheetDiffCell>,
}

/// Visual semantic diff for a single worksheet tab.
#[derive(Clone, Debug)]
pub struct SheetTabDiff {
    pub name: String,
    pub status: ElementDiffStatus,
    pub rows: Vec<SheetDiffRow>,
    pub total_cols: usize,
    pub changed_cells: usize,
    pub formula_changes: usize,
    pub added_rows: usize,
    pub removed_rows: usize,
    pub formula_diffs: Vec<FormulaDiffEntry>,
}

/// Complete workbook-level visual semantic diff across all worksheets.
#[derive(Clone, Debug, Default)]
pub struct SheetVisualDiff {
    pub sheets: Vec<SheetTabDiff>,
    pub added_sheets: usize,
    pub removed_sheets: usize,
    pub modified_sheets: usize,
    pub total_changed_cells: usize,
    pub total_formula_changes: usize,
}

impl SheetVisualDiff {
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.added_sheets + self.removed_sheets + self.modified_sheets > 0
    }
}

/// Computes a multi-sheet cell-value + formula semantic diff between two workbooks.
#[must_use]
pub fn compute_sheet_visual_diff(old_sheets: &[SpreadsheetSheet], new_sheets: &[SpreadsheetSheet]) -> SheetVisualDiff {
    let mut out = SheetVisualDiff::default();

    for new_sh in new_sheets {
        if let Some(old_sh) = old_sheets.iter().find(|s| s.name == new_sh.name) {
            let tab = diff_sheet_pair(old_sh, new_sh);
            if tab.status == ElementDiffStatus::Modified {
                out.modified_sheets += 1;
            }
            out.total_changed_cells += tab.changed_cells;
            out.total_formula_changes += tab.formula_changes;
            out.sheets.push(tab);
        } else {
            out.added_sheets += 1;
            let tab = single_side_sheet_diff(new_sh, true);
            out.total_changed_cells += tab.changed_cells;
            out.sheets.push(tab);
        }
    }

    for old_sh in old_sheets {
        if !new_sheets.iter().any(|s| s.name == old_sh.name) {
            out.removed_sheets += 1;
            let tab = single_side_sheet_diff(old_sh, false);
            out.total_changed_cells += tab.changed_cells;
            out.sheets.push(tab);
        }
    }

    out
}

fn single_side_sheet_diff(sheet: &SpreadsheetSheet, is_added: bool) -> SheetTabDiff {
    let status = if is_added { ElementDiffStatus::Added } else { ElementDiffStatus::Removed };
    let mut changed_cells = 0usize;
    let rows: Vec<SheetDiffRow> = sheet
        .rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            let f_row = sheet.formulas.get(ri);
            let cells: Vec<SheetDiffCell> = (0..sheet.total_cols)
                .map(|ci| {
                    let v = row.get(ci).cloned().unwrap_or_default();
                    let f = f_row.and_then(|r| r.get(ci)).cloned().unwrap_or_default();
                    if !v.is_empty() || !f.is_empty() {
                        changed_cells += 1;
                    }
                    SheetDiffCell {
                        old_val: if is_added { String::new() } else { v.clone() },
                        new_val: if is_added { v } else { String::new() },
                        delta: None,
                        old_formula: if is_added { String::new() } else { f.clone() },
                        new_formula: if is_added { f } else { String::new() },
                        formula_changed: false,
                        status,
                    }
                })
                .collect();
            SheetDiffRow { row_number: ri + 1, status, cells }
        })
        .collect();
    SheetTabDiff {
        name: sheet.name.clone(),
        status,
        added_rows: if is_added { rows.len() } else { 0 },
        removed_rows: if is_added { 0 } else { rows.len() },
        rows,
        total_cols: sheet.total_cols,
        changed_cells,
        formula_changes: 0,
        formula_diffs: Vec::new(),
    }
}

#[derive(Default)]
struct SheetDiffAcc {
    changed_cells: usize,
    formula_changes: usize,
    formula_diffs: Vec<FormulaDiffEntry>,
}

fn diff_sheet_pair(old_sh: &SpreadsheetSheet, new_sh: &SpreadsheetSheet) -> SheetTabDiff {
    let total_cols = old_sh.total_cols.max(new_sh.total_cols);
    let old_keys: Vec<String> = old_sh.rows.iter().map(|r| row_anchor_key(r)).collect();
    let new_keys: Vec<String> = new_sh.rows.iter().map(|r| row_anchor_key(r)).collect();
    let old_refs: Vec<&str> = old_keys.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_keys.iter().map(String::as_str).collect();

    let diff = TextDiff::from_slices(&old_refs, &new_refs);
    let mut rows = Vec::new();
    let mut acc = SheetDiffAcc::default();
    let mut added_rows = 0usize;
    let mut removed_rows = 0usize;

    let mut pending_del: Vec<usize> = Vec::new();
    let mut pending_ins: Vec<usize> = Vec::new();

    let flush_pending = |pending_del: &mut Vec<usize>,
                         pending_ins: &mut Vec<usize>,
                         rows: &mut Vec<SheetDiffRow>,
                         acc: &mut SheetDiffAcc,
                         added_rows: &mut usize,
                         removed_rows: &mut usize| {
        let paired = pending_del.len().min(pending_ins.len());
        for k in 0..paired {
            let row_num = rows.len() + 1;
            rows.push(compare_sheet_rows(row_num, total_cols, old_sh, pending_del[k], new_sh, pending_ins[k], acc));
        }
        for &oi in pending_del.iter().skip(paired) {
            *removed_rows += 1;
            let row_num = rows.len() + 1;
            rows.push(build_unmatched_sheet_row(row_num, total_cols, old_sh, oi, false, &mut acc.changed_cells));
        }
        for &ni in pending_ins.iter().skip(paired) {
            *added_rows += 1;
            let row_num = rows.len() + 1;
            rows.push(build_unmatched_sheet_row(row_num, total_cols, new_sh, ni, true, &mut acc.changed_cells));
        }
        pending_del.clear();
        pending_ins.clear();
    };

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Equal => {
                flush_pending(&mut pending_del, &mut pending_ins, &mut rows, &mut acc, &mut added_rows, &mut removed_rows);
                if let (Some(oi), Some(ni)) = (change.old_index(), change.new_index()) {
                    let row_num = rows.len() + 1;
                    rows.push(compare_sheet_rows(row_num, total_cols, old_sh, oi, new_sh, ni, &mut acc));
                }
            }
            ChangeTag::Delete => {
                if let Some(oi) = change.old_index() {
                    pending_del.push(oi);
                }
            }
            ChangeTag::Insert => {
                if let Some(ni) = change.new_index() {
                    pending_ins.push(ni);
                }
            }
        }
    }
    flush_pending(&mut pending_del, &mut pending_ins, &mut rows, &mut acc, &mut added_rows, &mut removed_rows);

    let status = if acc.changed_cells > 0 || acc.formula_changes > 0 || added_rows > 0 || removed_rows > 0 {
        ElementDiffStatus::Modified
    } else {
        ElementDiffStatus::Unchanged
    };

    SheetTabDiff {
        name: new_sh.name.clone(),
        status,
        rows,
        total_cols,
        changed_cells: acc.changed_cells,
        formula_changes: acc.formula_changes,
        added_rows,
        removed_rows,
        formula_diffs: acc.formula_diffs,
    }
}

fn compare_sheet_rows(
    row_num: usize,
    total_cols: usize,
    old_sh: &SpreadsheetSheet,
    oi: usize,
    new_sh: &SpreadsheetSheet,
    ni: usize,
    acc: &mut SheetDiffAcc,
) -> SheetDiffRow {
    let mut cells = Vec::with_capacity(total_cols);
    let mut any_mod = false;

    for ci in 0..total_cols {
        let ov = old_sh.rows.get(oi).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
        let nv = new_sh.rows.get(ni).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
        let of = old_sh.formulas.get(oi).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
        let nf = new_sh.formulas.get(ni).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
        let f_changed = of != nf && (!of.is_empty() || !nf.is_empty());
        let v_changed = ov != nv;

        let status = if v_changed || f_changed {
            any_mod = true;
            acc.changed_cells += 1;
            if f_changed {
                acc.formula_changes += 1;
                acc.formula_diffs.push(FormulaDiffEntry {
                    cell_ref: format!("{}{}", col_letter(ci), row_num),
                    old_formula: of.clone(),
                    new_formula: nf.clone(),
                });
            }
            ElementDiffStatus::Modified
        } else {
            ElementDiffStatus::Unchanged
        };
        let delta = if v_changed { parse_delta(&ov, &nv) } else { None };
        cells.push(SheetDiffCell { old_val: ov, new_val: nv, delta, old_formula: of, new_formula: nf, formula_changed: f_changed, status });
    }

    SheetDiffRow { row_number: row_num, status: if any_mod { ElementDiffStatus::Modified } else { ElementDiffStatus::Unchanged }, cells }
}

fn build_unmatched_sheet_row(
    row_num: usize,
    total_cols: usize,
    sheet: &SpreadsheetSheet,
    idx: usize,
    is_added: bool,
    changed_cells: &mut usize,
) -> SheetDiffRow {
    let status = if is_added { ElementDiffStatus::Added } else { ElementDiffStatus::Removed };
    let cells = (0..total_cols)
        .map(|ci| {
            let v = sheet.rows.get(idx).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
            let f = sheet.formulas.get(idx).and_then(|r| r.get(ci)).cloned().unwrap_or_default();
            if !v.is_empty() || !f.is_empty() {
                *changed_cells += 1;
            }
            SheetDiffCell {
                old_val: if is_added { String::new() } else { v.clone() },
                new_val: if is_added { v } else { String::new() },
                delta: None,
                old_formula: if is_added { String::new() } else { f.clone() },
                new_formula: if is_added { f } else { String::new() },
                formula_changed: false,
                status,
            }
        })
        .collect();
    SheetDiffRow { row_number: row_num, status, cells }
}

fn row_anchor_key(row: &[String]) -> String {
    let c0 = row.first().map_or("", |s| s.trim());
    let c1 = row.get(1).map_or("", |s| s.trim());
    if !c1.is_empty() && parse_number(c1).is_none() { format!("{c0}|{c1}") } else { c0.to_owned() }
}

fn parse_number(s: &str) -> Option<f64> {
    let clean = s.trim().trim_end_matches('%').replace(',', "");
    let v = clean.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn col_letter(idx: usize) -> String {
    let mut n = idx;
    let mut out = String::new();
    loop {
        let ch = char::from_u32(u32::from(b'A') + (n % 26) as u32).unwrap_or('?');
        out.insert(0, ch);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    out
}

fn parse_delta(old_s: &str, new_s: &str) -> Option<f64> {
    let clean = |s: &str| s.trim().trim_end_matches('%').replace(',', "");
    let a = clean(old_s).parse::<f64>().ok()?;
    let b = clean(new_s).parse::<f64>().ok()?;
    (a.is_finite() && b.is_finite()).then_some(b - a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_doc::{ChartKind, ChartModel, ChartSeriesData, SlideParagraph, TextAlign};

    #[test]
    fn pptx_visual_diff_tracks_modified_chart_and_added_slide() {
        let old_slide = PresentationSlide {
            index: 1,
            title: "Sem 1".to_owned(),
            paragraphs: vec!["Intro".to_owned()],
            tables: Vec::new(),
            notes: String::new(),
            width_pt: 720.0,
            height_pt: 405.0,
            background: None,
            elements: vec![
                SlideElement::Shape {
                    rect: [20.0, 20.0, 680.0, 60.0],
                    fill: None,
                    stroke: None,
                    stroke_width: 0.0,
                    rounded: false,
                    paragraphs: vec![SlideParagraph {
                        text: "Baseline Title".to_owned(),
                        font_size: 20.0,
                        bold: true,
                        italic: false,
                        color: None,
                        align: TextAlign::Left,
                        bullet: false,
                    }],
                },
                SlideElement::Chart {
                    rect: [40.0, 100.0, 320.0, 220.0],
                    chart: ChartModel {
                        kind: ChartKind::Column,
                        title: Some("PSNR".to_owned()),
                        categories: vec!["DRIVE".to_owned()],
                        series: vec![ChartSeriesData { name: "v2".to_owned(), values: vec![Some(31.2)], ..Default::default() }],
                        ..Default::default()
                    },
                },
            ],
        };

        let mut new_slide1 = old_slide.clone();
        if let Some(SlideElement::Chart { chart, .. }) = new_slide1.elements.get_mut(1) {
            chart.series[0].values[0] = Some(34.8);
        }
        let new_slide2 = PresentationSlide {
            index: 2,
            title: "Ablation".to_owned(),
            paragraphs: Vec::new(),
            tables: Vec::new(),
            notes: String::new(),
            width_pt: 720.0,
            height_pt: 405.0,
            background: None,
            elements: Vec::new(),
        };

        let diff = compute_pptx_visual_diff(&[old_slide], &[new_slide1, new_slide2]);
        assert!(diff.has_changes());
        assert_eq!(diff.modified_slides, 1);
        assert_eq!(diff.added_slides, 1);
        assert_eq!(diff.chart_changes, 1);
        assert_eq!(diff.slides[0].old_elem_status, vec![ElementDiffStatus::Unchanged, ElementDiffStatus::Modified]);
        assert!(diff.slides[0].chart_diffs.contains_key(&1));
    }

    #[test]
    fn sheet_visual_diff_tracks_values_deltas_and_formulas() {
        let old_sh = SpreadsheetSheet {
            name: "Summary".to_owned(),
            rows: vec![
                vec!["Model".to_owned(), "PSNR".to_owned(), "Agg".to_owned()],
                vec!["v2.4".to_owned(), "32.10".to_owned(), "31.50".to_owned()],
            ],
            formulas: vec![vec![String::new(), String::new(), String::new()], vec![String::new(), String::new(), "=AVERAGE(Raw!B2:B20)".to_owned()]],
            total_rows: 2,
            total_cols: 3,
            truncated: false,
        };
        let new_sh = SpreadsheetSheet {
            name: "Summary".to_owned(),
            rows: vec![
                vec!["Model".to_owned(), "PSNR".to_owned(), "Agg".to_owned()],
                vec!["v2.4".to_owned(), "34.82".to_owned(), "34.10".to_owned()],
                vec!["v2.5".to_owned(), "35.40".to_owned(), "35.00".to_owned()],
            ],
            formulas: vec![
                vec![String::new(), String::new(), String::new()],
                vec![String::new(), String::new(), "=MEDIAN(Raw!B2:B20)".to_owned()],
                vec![String::new(), String::new(), "=MEDIAN(Raw!C2:C20)".to_owned()],
            ],
            total_rows: 3,
            total_cols: 3,
            truncated: false,
        };

        let diff = compute_sheet_visual_diff(&[old_sh], &[new_sh]);
        assert!(diff.has_changes());
        assert_eq!(diff.total_formula_changes, 1);
        assert_eq!(diff.sheets.len(), 1);
        let tab = &diff.sheets[0];
        assert_eq!(tab.added_rows, 1);
        assert_eq!(tab.formula_diffs.len(), 1);
        assert_eq!(tab.formula_diffs[0].cell_ref, "C2");
        assert_eq!(tab.formula_diffs[0].old_formula, "=AVERAGE(Raw!B2:B20)");
        assert_eq!(tab.formula_diffs[0].new_formula, "=MEDIAN(Raw!B2:B20)");
        let psnr_cell = &tab.rows[1].cells[1];
        assert!((psnr_cell.delta.unwrap_or(0.0) - 2.72).abs() < 1e-6);
    }
}

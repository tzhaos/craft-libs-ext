//! UE5-Blueprint-style semantic & structural diff engine for Word and Markdown documents.
//!
//! Aligns old and new [`WordBlock`] sequences into row-locked [`AlignedBlockDiff`] entries
//! and computes domain-specific sub-diffs:
//! - Word/CJK-aware inline text diffs for paragraphs and headings
//! - Leaf-level `MNode` AST token diffs for 2D OMML / LaTeX equations
//! - Point-by-point numeric delta diffs for OOXML [`ChartModel`]s
//! - Row-aligned cell-level diffs (with numeric Δ) for [`RichTable`]s
//! - Quantitative pixel similarity metrics (PSNR / SSIM / changed %) for embedded images

use std::collections::BTreeSet;

use craft_math::math::MNode;
use similar::{ChangeTag, TextDiff};

use crate::document::WordBlock;
use crate::image_diff::build_image_diff;
use crate::rich_doc::{ChartModel, RichTable};

/// High-level semantic category of a document change, used in the top Change Summary Bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeCategory {
    Heading,
    Paragraph,
    Equation,
    Chart,
    Table,
    Image,
    Other,
}

/// Kind of structural change on an aligned row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

/// One navigable entry in the document's semantic change list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeItem {
    pub row_index: usize,
    pub category: ChangeCategory,
    pub kind: ChangeKind,
    pub label: String,
}

/// One inline token on either the old or new side of a word-diffed paragraph/heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffWordSpan {
    pub text: String,
    pub changed: bool,
}

/// Per-node AST diff indices for 2D equations (matching DFS leaf `MNode::Run` traversal order).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EquationVisualDiff {
    pub old_changed_leaves: BTreeSet<usize>,
    pub new_changed_leaves: BTreeSet<usize>,
    pub old_linear: String,
    pub new_linear: String,
}

/// One numeric delta between matching `(series, category)` entries of an OOXML chart.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartPointDelta {
    pub series_idx: usize,
    pub cat_idx: usize,
    pub series_name: String,
    pub category_name: String,
    pub old_val: Option<f64>,
    pub new_val: Option<f64>,
    pub delta: Option<f64>,
}

/// Series/point-level structural diff between an old and new [`ChartModel`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartVisualDiff {
    pub title_changed: bool,
    pub deltas: Vec<ChartPointDelta>,
}

/// Diff status of a single table cell.
#[derive(Clone, Debug, PartialEq)]
pub enum TableCellDiff {
    Same,
    Added,
    Removed,
    Modified { old_text: String, delta: Option<f64> },
}

/// Diff status of a table row on its respective side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableRowDiff {
    Same,
    Added,
    Removed,
    Modified,
}

/// Cell- and row-level diff overlay for paired old & new [`RichTable`]s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableVisualDiff {
    pub old_row_status: Vec<TableRowDiff>,
    pub new_row_status: Vec<TableRowDiff>,
    pub old_cell_status: Vec<Vec<TableCellDiff>>,
    pub new_cell_status: Vec<Vec<TableCellDiff>>,
    pub changed_cells: usize,
}

/// Quantitative pixel comparison summary for modified embedded images / MathType OLE objects.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageVisualDiff {
    pub changed_pixel_pct: Option<f64>,
    pub psnr_db: Option<f64>,
    pub ssim: Option<f64>,
}

/// Domain-specific sub-diff payload attached to [`AlignedBlockDiff::Modified`].
#[derive(Clone, Debug)]
pub enum BlockDiffDetail {
    Text { old_spans: Vec<DiffWordSpan>, new_spans: Vec<DiffWordSpan> },
    Equation(EquationVisualDiff),
    Chart(ChartVisualDiff),
    Table(TableVisualDiff),
    Image(ImageVisualDiff),
    Generic,
}

/// One horizontally locked row in the synchronized dual-pane visual diff view.
#[derive(Clone, Debug)]
pub enum AlignedBlockDiff {
    Unchanged(WordBlock),
    Removed { old: Box<WordBlock>, item: ChangeItem },
    Added { new: Box<WordBlock>, item: ChangeItem },
    Modified { old: Box<WordBlock>, new: Box<WordBlock>, detail: Box<BlockDiffDetail>, item: ChangeItem },
}

/// Complete visual structural diff model for a Word or Markdown document pair.
#[derive(Clone, Debug, Default)]
pub struct WordVisualDiff {
    pub rows: Vec<AlignedBlockDiff>,
    pub changes: Vec<ChangeItem>,
    pub added_count: usize,
    pub removed_count: usize,
    pub modified_count: usize,
    pub equation_changes: usize,
    pub chart_changes: usize,
    pub table_changes: usize,
    pub image_changes: usize,
    pub text_changes: usize,
}

impl WordVisualDiff {
    #[must_use]
    pub fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }
}

/// Computes a row-locked structural & domain visual diff between `old_blocks` and `new_blocks`.
#[must_use]
pub fn compute_word_visual_diff(old_blocks: &[WordBlock], new_blocks: &[WordBlock]) -> WordVisualDiff {
    let old_keys: Vec<String> = old_blocks.iter().map(block_fingerprint).collect();
    let new_keys: Vec<String> = new_blocks.iter().map(block_fingerprint).collect();
    let old_refs: Vec<&str> = old_keys.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_keys.iter().map(String::as_str).collect();

    let diff = TextDiff::from_slices(&old_refs, &new_refs);
    let mut rows = Vec::new();
    let mut pending_del: Vec<usize> = Vec::new();
    let mut pending_ins: Vec<usize> = Vec::new();

    for op in diff.ops() {
        for change in diff.iter_changes(op) {
            match change.tag() {
                ChangeTag::Equal => {
                    flush_pending_hunk(old_blocks, new_blocks, &mut pending_del, &mut pending_ins, &mut rows);
                    if let Some(ni) = change.new_index()
                        && let Some(blk) = new_blocks.get(ni)
                    {
                        rows.push(AlignedBlockDiff::Unchanged(blk.clone()));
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
    }
    flush_pending_hunk(old_blocks, new_blocks, &mut pending_del, &mut pending_ins, &mut rows);

    summarize_visual_diff(rows)
}

fn flush_pending_hunk(
    old_blocks: &[WordBlock],
    new_blocks: &[WordBlock],
    pending_del: &mut Vec<usize>,
    pending_ins: &mut Vec<usize>,
    rows: &mut Vec<AlignedBlockDiff>,
) {
    if pending_del.is_empty() && pending_ins.is_empty() {
        return;
    }

    let mut used_ins = vec![false; pending_ins.len()];
    for &oi in pending_del.iter() {
        let Some(old_blk) = old_blocks.get(oi) else {
            continue;
        };
        if let Some(best_j) = find_best_pairing_insert(old_blk, new_blocks, pending_ins, &used_ins) {
            used_ins[best_j] = true;
            if let Some(new_blk) = pending_ins.get(best_j).and_then(|&ni| new_blocks.get(ni)) {
                let detail = compute_block_detail(old_blk, new_blk);
                let cat = block_category(new_blk);
                let label = format_change_label(cat, ChangeKind::Modified, Some(&detail), new_blk);
                let item = ChangeItem { row_index: rows.len(), category: cat, kind: ChangeKind::Modified, label };
                rows.push(AlignedBlockDiff::Modified {
                    old: Box::new(old_blk.clone()),
                    new: Box::new(new_blk.clone()),
                    detail: Box::new(detail),
                    item,
                });
            }
        } else {
            let cat = block_category(old_blk);
            let label = format_change_label(cat, ChangeKind::Removed, None, old_blk);
            let item = ChangeItem { row_index: rows.len(), category: cat, kind: ChangeKind::Removed, label };
            rows.push(AlignedBlockDiff::Removed { old: Box::new(old_blk.clone()), item });
        }
    }

    for (j, &ni) in pending_ins.iter().enumerate() {
        if !used_ins[j]
            && let Some(new_blk) = new_blocks.get(ni)
        {
            let cat = block_category(new_blk);
            let label = format_change_label(cat, ChangeKind::Added, None, new_blk);
            let item = ChangeItem { row_index: rows.len(), category: cat, kind: ChangeKind::Added, label };
            rows.push(AlignedBlockDiff::Added { new: Box::new(new_blk.clone()), item });
        }
    }

    pending_del.clear();
    pending_ins.clear();
}

fn find_best_pairing_insert(old_blk: &WordBlock, new_blocks: &[WordBlock], pending_ins: &[usize], used_ins: &[bool]) -> Option<usize> {
    let old_cat = block_category(old_blk);
    let mut best: Option<(usize, f32)> = None;
    for (j, &ni) in pending_ins.iter().enumerate() {
        if used_ins[j] {
            continue;
        }
        let Some(new_blk) = new_blocks.get(ni) else {
            continue;
        };
        if std::mem::discriminant(old_blk) != std::mem::discriminant(new_blk) {
            continue;
        }
        let score = block_similarity(old_blk, new_blk);
        let threshold = match old_cat {
            ChangeCategory::Equation | ChangeCategory::Chart | ChangeCategory::Table | ChangeCategory::Image => 0.0,
            _ => 0.15,
        };
        if score >= threshold && best.is_none_or(|(_, s)| score > s) {
            best = Some((j, score));
        }
    }
    best.map(|(j, _)| j)
}

fn summarize_visual_diff(mut rows: Vec<AlignedBlockDiff>) -> WordVisualDiff {
    let mut out = WordVisualDiff::default();
    for (idx, row) in rows.iter_mut().enumerate() {
        let item = match row {
            AlignedBlockDiff::Unchanged(_) => continue,
            AlignedBlockDiff::Removed { item, .. } => {
                out.removed_count += 1;
                item
            }
            AlignedBlockDiff::Added { item, .. } => {
                out.added_count += 1;
                item
            }
            AlignedBlockDiff::Modified { item, .. } => {
                out.modified_count += 1;
                item
            }
        };
        item.row_index = idx;
        match item.category {
            ChangeCategory::Equation => out.equation_changes += 1,
            ChangeCategory::Chart => out.chart_changes += 1,
            ChangeCategory::Table => out.table_changes += 1,
            ChangeCategory::Image => out.image_changes += 1,
            ChangeCategory::Heading | ChangeCategory::Paragraph | ChangeCategory::Other => out.text_changes += 1,
        }
        out.changes.push(item.clone());
    }
    out.rows = rows;
    out
}

fn block_category(block: &WordBlock) -> ChangeCategory {
    match block {
        WordBlock::Heading { .. } => ChangeCategory::Heading,
        WordBlock::Paragraph { .. } | WordBlock::Quote { .. } | WordBlock::Footnote { .. } => ChangeCategory::Paragraph,
        WordBlock::Equation { .. } => ChangeCategory::Equation,
        WordBlock::Chart(_) | WordBlock::Graphic(_) => ChangeCategory::Chart,
        WordBlock::Table { .. } => ChangeCategory::Table,
        WordBlock::Image { is_ole_math: true, .. } => ChangeCategory::Equation,
        WordBlock::Image { is_ole_math: false, .. } => ChangeCategory::Image,
        WordBlock::CodeBlock { .. } | WordBlock::Rule => ChangeCategory::Other,
    }
}

fn block_fingerprint(block: &WordBlock) -> String {
    match block {
        WordBlock::Heading { level, text, .. } => format!("H{level}:{text}"),
        WordBlock::Paragraph { text, inlines, .. } => {
            let mut s = format!("P:{text}");
            for inl in inlines {
                if let crate::rich_doc::RichInline::Math { linear, .. } = inl {
                    s.push_str("|$");
                    s.push_str(linear);
                }
            }
            s
        }
        WordBlock::Equation { linear, number, .. } => format!("EQ:{}:{}", number.as_deref().unwrap_or(""), linear),
        WordBlock::Chart(c) => {
            let mut s = format!("CH:{:?}:{}", c.kind, c.title.as_deref().unwrap_or(""));
            for ser in &c.series {
                s.push('|');
                s.push_str(&ser.name);
                for v in &ser.values {
                    s.push(',');
                    if let Some(n) = v {
                        s.push_str(&format!("{n:.4}"));
                    }
                }
            }
            s
        }
        WordBlock::Graphic(g) => format!("GR:{}x{}:{}", g.width_pt as i32, g.height_pt as i32, g.items.len()),
        WordBlock::Image { bitmap, alt, .. } => {
            let hash = quick_pixel_hash(&bitmap.rgba);
            format!("IMG:{}x{}:{alt}:{hash:016x}", bitmap.width, bitmap.height)
        }
        WordBlock::Table { rows, .. } => {
            let mut s = String::from("TBL:");
            for r in rows {
                s.push_str(&r.join("\t"));
                s.push('\n');
            }
            s
        }
        WordBlock::Quote { text } => format!("Q:{text}"),
        WordBlock::CodeBlock { text } => format!("CODE:{text}"),
        WordBlock::Rule => "RULE".to_owned(),
        WordBlock::Footnote { label, text } => format!("FN:{label}:{text}"),
    }
}

fn quick_pixel_hash(rgba: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let step = (rgba.len() / 2048).max(1);
    for &b in rgba.iter().step_by(step) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn block_similarity(a: &WordBlock, b: &WordBlock) -> f32 {
    match (a, b) {
        (WordBlock::Heading { text: ta, .. }, WordBlock::Heading { text: tb, .. })
        | (WordBlock::Paragraph { text: ta, .. }, WordBlock::Paragraph { text: tb, .. })
        | (WordBlock::Quote { text: ta }, WordBlock::Quote { text: tb })
        | (WordBlock::CodeBlock { text: ta }, WordBlock::CodeBlock { text: tb }) => token_jaccard(ta, tb),
        (WordBlock::Equation { linear: la, .. }, WordBlock::Equation { linear: lb, .. }) => token_jaccard(la, lb),
        (WordBlock::Chart(ca), WordBlock::Chart(cb)) => {
            if ca.title.is_some() && ca.title == cb.title {
                1.0
            } else {
                0.6
            }
        }
        (WordBlock::Table { rows: ra, .. }, WordBlock::Table { rows: rb, .. }) => {
            let ha = ra.first().map(|r| r.join(" ")).unwrap_or_default();
            let hb = rb.first().map(|r| r.join(" ")).unwrap_or_default();
            token_jaccard(&ha, &hb).max(0.4)
        }
        _ => 0.5,
    }
}

fn token_jaccard(a: &str, b: &str) -> f32 {
    let sa: BTreeSet<String> = split_diff_tokens(a).into_iter().filter(|t| !t.trim().is_empty()).collect();
    let sb: BTreeSet<String> = split_diff_tokens(b).into_iter().filter(|t| !t.trim().is_empty()).collect();
    if sa.is_empty() && sb.is_empty() {
        return 1.0;
    }
    let inter = sa.intersection(&sb).count() as f32;
    let uni = sa.union(&sb).count().max(1) as f32;
    inter / uni
}

fn compute_block_detail(old: &WordBlock, new: &WordBlock) -> BlockDiffDetail {
    match (old, new) {
        (WordBlock::Heading { text: a, .. }, WordBlock::Heading { text: b, .. })
        | (WordBlock::Paragraph { text: a, .. }, WordBlock::Paragraph { text: b, .. })
        | (WordBlock::Quote { text: a }, WordBlock::Quote { text: b })
        | (WordBlock::Footnote { text: a, .. }, WordBlock::Footnote { text: b, .. }) => compute_text_word_diff(a, b),
        (WordBlock::Equation { nodes: na, linear: la, .. }, WordBlock::Equation { nodes: nb, linear: lb, .. }) => {
            BlockDiffDetail::Equation(compute_equation_diff(na, nb, la, lb))
        }
        (WordBlock::Chart(ca), WordBlock::Chart(cb)) => BlockDiffDetail::Chart(compute_chart_diff(ca, cb)),
        (WordBlock::Table { rich: Some(ta), .. }, WordBlock::Table { rich: Some(tb), .. }) => BlockDiffDetail::Table(compute_table_diff(ta, tb)),
        (WordBlock::Image { bitmap: ba, .. }, WordBlock::Image { bitmap: bb, .. }) => {
            let img_diff = build_image_diff(Some(ba.clone()), Some(bb.clone()));
            let detail = img_diff.metrics.map_or_else(ImageVisualDiff::default, |m| ImageVisualDiff {
                changed_pixel_pct: Some(m.changed_pixel_pct),
                psnr_db: m.psnr_db,
                ssim: Some(m.ssim),
            });
            BlockDiffDetail::Image(detail)
        }
        _ => BlockDiffDetail::Generic,
    }
}

/// Computes CJK- and word-aware inline diff spans for the left (old) and right (new) text blocks.
#[must_use]
pub fn compute_text_word_diff(old_text: &str, new_text: &str) -> BlockDiffDetail {
    let old_toks = split_diff_tokens(old_text);
    let new_toks = split_diff_tokens(new_text);
    let old_refs: Vec<&str> = old_toks.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_toks.iter().map(String::as_str).collect();

    let diff = TextDiff::from_slices(&old_refs, &new_refs);
    let mut old_spans: Vec<DiffWordSpan> = Vec::new();
    let mut new_spans: Vec<DiffWordSpan> = Vec::new();

    for change in diff.iter_all_changes() {
        let tok = change.value();
        match change.tag() {
            ChangeTag::Equal => {
                push_merged_word_span(&mut old_spans, tok, false);
                push_merged_word_span(&mut new_spans, tok, false);
            }
            ChangeTag::Delete => push_merged_word_span(&mut old_spans, tok, true),
            ChangeTag::Insert => push_merged_word_span(&mut new_spans, tok, true),
        }
    }

    BlockDiffDetail::Text { old_spans, new_spans }
}

fn push_merged_word_span(spans: &mut Vec<DiffWordSpan>, text: &str, changed: bool) {
    if let Some(last) = spans.last_mut()
        && last.changed == changed
    {
        last.text.push_str(text);
        return;
    }
    spans.push(DiffWordSpan { text: text.to_owned(), changed });
}

fn split_diff_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for ch in s.chars() {
        if is_cjk(ch) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            out.push(ch.to_string());
        } else if ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == '-' {
            word.push(ch);
        } else {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            out.push(ch.to_string());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// Collects leaf `MNode::Run` texts in exact DFS traversal order matching `math_render`.
pub fn collect_math_leaf_tokens(nodes: &[MNode], out: &mut Vec<String>) {
    for node in nodes {
        match node {
            MNode::Run(r) => out.push(r.text.clone()),
            MNode::Frac { num, den, .. } => {
                collect_math_leaf_tokens(num, out);
                collect_math_leaf_tokens(den, out);
            }
            MNode::Script { base, sub, sup, .. } => {
                collect_math_leaf_tokens(base, out);
                collect_math_leaf_tokens(sub, out);
                collect_math_leaf_tokens(sup, out);
            }
            MNode::Rad { deg, e, .. } => {
                collect_math_leaf_tokens(deg, out);
                collect_math_leaf_tokens(e, out);
            }
            MNode::Nary { sub, sup, e, .. } => {
                collect_math_leaf_tokens(sub, out);
                collect_math_leaf_tokens(sup, out);
                collect_math_leaf_tokens(e, out);
            }
            MNode::Delim { elems, .. } => {
                for el in elems {
                    collect_math_leaf_tokens(el, out);
                }
            }
            MNode::Func { name, e } => {
                collect_math_leaf_tokens(name, out);
                collect_math_leaf_tokens(e, out);
            }
            MNode::Lim { e, lim, .. } => {
                collect_math_leaf_tokens(e, out);
                collect_math_leaf_tokens(lim, out);
            }
            MNode::Acc { e, .. }
            | MNode::Bar { e, .. }
            | MNode::BorderBox { e, .. }
            | MNode::Boxed { e }
            | MNode::GroupChr { e, .. }
            | MNode::Phant { e, .. } => collect_math_leaf_tokens(e, out),
            MNode::Matrix { rows, .. } => {
                for row in rows {
                    for cell in row {
                        collect_math_leaf_tokens(cell, out);
                    }
                }
            }
            MNode::EqArr { rows } => {
                for r in rows {
                    collect_math_leaf_tokens(r, out);
                }
            }
        }
    }
}

fn compute_equation_diff(old_nodes: &[MNode], new_nodes: &[MNode], old_linear: &str, new_linear: &str) -> EquationVisualDiff {
    let mut old_leaves = Vec::new();
    let mut new_leaves = Vec::new();
    collect_math_leaf_tokens(old_nodes, &mut old_leaves);
    collect_math_leaf_tokens(new_nodes, &mut new_leaves);

    let old_refs: Vec<&str> = old_leaves.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_leaves.iter().map(String::as_str).collect();
    let diff = TextDiff::from_slices(&old_refs, &new_refs);

    let mut old_changed = BTreeSet::new();
    let mut new_changed = BTreeSet::new();
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Delete => {
                if let Some(i) = change.old_index() {
                    old_changed.insert(i);
                }
            }
            ChangeTag::Insert => {
                if let Some(i) = change.new_index() {
                    new_changed.insert(i);
                }
            }
            ChangeTag::Equal => {}
        }
    }

    EquationVisualDiff {
        old_changed_leaves: old_changed,
        new_changed_leaves: new_changed,
        old_linear: old_linear.to_owned(),
        new_linear: new_linear.to_owned(),
    }
}

pub(crate) fn compute_chart_diff_public(old: &ChartModel, new: &ChartModel) -> ChartVisualDiff {
    compute_chart_diff(old, new)
}

fn compute_chart_diff(old: &ChartModel, new: &ChartModel) -> ChartVisualDiff {
    let title_changed = old.title != new.title;
    let mut deltas = Vec::new();

    for (si, new_ser) in new.series.iter().enumerate() {
        let old_ser = old.series.iter().find(|s| s.name == new_ser.name).or_else(|| old.series.get(si));
        for (ci, &nv) in new_ser.values.iter().enumerate() {
            let cat_name = new.categories.get(ci).cloned().unwrap_or_else(|| format!("#{}", ci + 1));
            let old_ci = old.categories.iter().position(|c| c == &cat_name).unwrap_or(ci);
            let ov = old_ser.and_then(|s| s.values.get(old_ci).copied().flatten());
            let changed = match (ov, nv) {
                (Some(a), Some(b)) => (b - a).abs() > 1e-6,
                (None, None) => false,
                _ => true,
            };
            if changed {
                let delta = match (ov, nv) {
                    (Some(a), Some(b)) => Some(b - a),
                    _ => None,
                };
                deltas.push(ChartPointDelta {
                    series_idx: si,
                    cat_idx: ci,
                    series_name: new_ser.name.clone(),
                    category_name: cat_name,
                    old_val: ov,
                    new_val: nv,
                    delta,
                });
            }
        }
    }

    ChartVisualDiff { title_changed, deltas }
}

fn compute_table_diff(old: &RichTable, new: &RichTable) -> TableVisualDiff {
    let old_keys: Vec<String> = old.rows.iter().map(|r| r.first().map(|c| c.text.trim().to_owned()).unwrap_or_default()).collect();
    let new_keys: Vec<String> = new.rows.iter().map(|r| r.first().map(|c| c.text.trim().to_owned()).unwrap_or_default()).collect();
    let old_refs: Vec<&str> = old_keys.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_keys.iter().map(String::as_str).collect();

    let mut old_row_status = vec![TableRowDiff::Same; old.rows.len()];
    let mut new_row_status = vec![TableRowDiff::Same; new.rows.len()];
    let mut old_cell_status: Vec<Vec<TableCellDiff>> = old.rows.iter().map(|r| vec![TableCellDiff::Same; r.len()]).collect();
    let mut new_cell_status: Vec<Vec<TableCellDiff>> = new.rows.iter().map(|r| vec![TableCellDiff::Same; r.len()]).collect();
    let mut changed_cells = 0usize;

    let diff = TextDiff::from_slices(&old_refs, &new_refs);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Equal => {
                if let (Some(oi), Some(ni)) = (change.old_index(), change.new_index()) {
                    compare_table_row_cells(
                        &old.rows[oi],
                        &new.rows[ni],
                        &mut old_row_status[oi],
                        &mut new_row_status[ni],
                        &mut old_cell_status[oi],
                        &mut new_cell_status[ni],
                        &mut changed_cells,
                    );
                }
            }
            ChangeTag::Delete => {
                if let Some(oi) = change.old_index() {
                    old_row_status[oi] = TableRowDiff::Removed;
                    old_cell_status[oi].fill(TableCellDiff::Removed);
                    changed_cells += old_cell_status[oi].len();
                }
            }
            ChangeTag::Insert => {
                if let Some(ni) = change.new_index() {
                    new_row_status[ni] = TableRowDiff::Added;
                    new_cell_status[ni].fill(TableCellDiff::Added);
                    changed_cells += new_cell_status[ni].len();
                }
            }
        }
    }

    TableVisualDiff { old_row_status, new_row_status, old_cell_status, new_cell_status, changed_cells }
}

fn compare_table_row_cells(
    old_row: &[crate::rich_doc::RichTableCell],
    new_row: &[crate::rich_doc::RichTableCell],
    old_rs: &mut TableRowDiff,
    new_rs: &mut TableRowDiff,
    old_cs: &mut [TableCellDiff],
    new_cs: &mut [TableCellDiff],
    changed_cells: &mut usize,
) {
    let cols = old_row.len().max(new_row.len());
    let mut row_modified = false;
    for c in 0..cols {
        let ot = old_row.get(c).map_or("", |x| x.text.trim());
        let nt = new_row.get(c).map_or("", |x| x.text.trim());
        if ot != nt {
            row_modified = true;
            *changed_cells += 1;
            let delta = parse_numeric_delta(ot, nt);
            if let Some(slot) = old_cs.get_mut(c) {
                *slot = TableCellDiff::Modified { old_text: ot.to_owned(), delta };
            }
            if let Some(slot) = new_cs.get_mut(c) {
                *slot = TableCellDiff::Modified { old_text: ot.to_owned(), delta };
            }
        }
    }
    if row_modified {
        *old_rs = TableRowDiff::Modified;
        *new_rs = TableRowDiff::Modified;
    }
}

fn parse_numeric_delta(old_s: &str, new_s: &str) -> Option<f64> {
    let clean = |s: &str| s.trim().trim_end_matches('%').replace(',', "");
    let a = clean(old_s).parse::<f64>().ok()?;
    let b = clean(new_s).parse::<f64>().ok()?;
    (a.is_finite() && b.is_finite()).then_some(b - a)
}

fn format_change_label(cat: ChangeCategory, kind: ChangeKind, detail: Option<&BlockDiffDetail>, blk: &WordBlock) -> String {
    let prefix = match kind {
        ChangeKind::Added => "+",
        ChangeKind::Removed => "−",
        ChangeKind::Modified => "~",
    };
    match (cat, detail) {
        (ChangeCategory::Equation, _) => {
            if let WordBlock::Equation { number: Some(n), .. } = blk {
                format!("{prefix} Eq {n}")
            } else {
                format!("{prefix} Equation")
            }
        }
        (ChangeCategory::Chart, Some(BlockDiffDetail::Chart(cd))) => {
            format!("{prefix} Chart ({} pts)", cd.deltas.len())
        }
        (ChangeCategory::Chart, _) => format!("{prefix} Chart"),
        (ChangeCategory::Table, Some(BlockDiffDetail::Table(td))) => {
            format!("{prefix} Table ({} cells)", td.changed_cells)
        }
        (ChangeCategory::Table, _) => format!("{prefix} Table"),
        (ChangeCategory::Image, _) => format!("{prefix} Figure"),
        (ChangeCategory::Heading, _) => format!("{prefix} Heading"),
        _ => format!("{prefix} Paragraph"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_doc::{ChartKind, ChartSeriesData, TextAlign};

    #[test]
    fn word_visual_diff_pairs_equations_charts_tables_and_paragraphs() {
        let eq_old = craft_math::math_latex::parse_latex(r"\mathrm{PSNR} = 10 \log_{10}(x)");
        let eq_new = craft_math::math_latex::parse_latex(r"\mathrm{PSNR} = 20 \log_{10}(y)");

        let old = vec![
            WordBlock::Heading { level: 1, text: "Results".to_owned(), align: TextAlign::Left },
            WordBlock::Equation { nodes: eq_old, linear: "PSNR=10log(x)".to_owned(), number: Some("(1)".to_owned()) },
            WordBlock::Chart(ChartModel {
                kind: ChartKind::Column,
                title: Some("PSNR".to_owned()),
                categories: vec!["DRIVE".to_owned()],
                series: vec![ChartSeriesData { name: "v2".to_owned(), values: vec![Some(31.2)], ..Default::default() }],
                ..Default::default()
            }),
        ];
        let new = vec![
            WordBlock::Heading { level: 1, text: "Results".to_owned(), align: TextAlign::Left },
            WordBlock::Equation { nodes: eq_new, linear: "PSNR=20log(y)".to_owned(), number: Some("(1)".to_owned()) },
            WordBlock::Chart(ChartModel {
                kind: ChartKind::Column,
                title: Some("PSNR".to_owned()),
                categories: vec!["DRIVE".to_owned()],
                series: vec![ChartSeriesData { name: "v2".to_owned(), values: vec![Some(34.8)], ..Default::default() }],
                ..Default::default()
            }),
        ];

        let diff = compute_word_visual_diff(&old, &new);
        assert_eq!(diff.modified_count, 2);
        assert_eq!(diff.equation_changes, 1);
        assert_eq!(diff.chart_changes, 1);
        assert!(matches!(diff.rows[0], AlignedBlockDiff::Unchanged(_)));
        match &diff.rows[1] {
            AlignedBlockDiff::Modified { detail, .. } => match detail.as_ref() {
                BlockDiffDetail::Equation(eq) => {
                    assert!(!eq.old_changed_leaves.is_empty());
                    assert!(!eq.new_changed_leaves.is_empty());
                }
                _ => panic!("expected modified equation diff"),
            },
            _ => panic!("expected modified equation diff"),
        }
        match &diff.rows[2] {
            AlignedBlockDiff::Modified { detail, .. } => match detail.as_ref() {
                BlockDiffDetail::Chart(ch) => {
                    assert_eq!(ch.deltas.len(), 1);
                    assert!((ch.deltas[0].delta.unwrap_or(0.0) - 3.6).abs() < 1e-6);
                }
                _ => panic!("expected modified chart diff"),
            },
            _ => panic!("expected modified chart diff"),
        }
    }
}

//! Rich Word (`craft-wordmodel`) and Markdown LaTeX extraction into [`WordBlock`]s,
//! preserving 2D math ASTs (`craft-math`), embedded images / MathType 7 OLE previews,
//! OOXML charts (`ChartModel`), SmartArt vector primitives (`VectorGraphic`), merged-cell
//! tables (`RichTable`), run formatting, alignment, and footnotes.

use std::collections::BTreeMap;

use craft_math::math::{MNode, parse_linear};
use craft_math::math_latex::parse_latex;
use craft_wordmodel::para::OBJ;
use craft_wordmodel::props::{Align, CharProps, TextColor, Underline, VMerge, VertAlign};

use crate::document::{DocumentContent, MAX_TABLE_COLS, MAX_TABLE_ROWS, MAX_WORD_BLOCKS, WordBlock};
use crate::media_decode::decode_embedded_media;
use crate::rich_doc::{
    ChartKind, ChartModel, ChartSeriesData, RichInline, RichSpan, RichTable, RichTableCell, TextAlign, VectorGraphic, VectorGraphicItem,
};

/// Extracts rich blocks + plain text from a parsed [`craft_wordmodel::Document`].
#[must_use]
pub fn extract_wordmodel_rich(doc: &craft_wordmodel::Document) -> (DocumentContent, String) {
    let title = (!doc.core.title.trim().is_empty()).then(|| doc.core.title.trim().to_owned());

    let mut blocks = Vec::new();
    let mut plain_lines = Vec::new();
    let mut paragraph_count = 0usize;
    let mut table_count = 0usize;
    let mut truncated = false;
    let mut footnote_ids: Vec<(u32, String)> = Vec::new();

    for block in &doc.body {
        if blocks.len() >= MAX_WORD_BLOCKS {
            truncated = true;
            break;
        }
        match block.as_ref() {
            craft_wordmodel::Block::Para(para) => {
                extract_paragraph_blocks(doc, para, &mut blocks, &mut plain_lines, &mut paragraph_count, &mut footnote_ids);
            }
            craft_wordmodel::Block::Table(table) => {
                table_count += 1;
                let (plain_rows, rich_table) = extract_rich_table(doc, table);
                for row in &plain_rows {
                    plain_lines.push(row.join("\t"));
                }
                if !plain_rows.is_empty() {
                    blocks.push(WordBlock::Table { rows: plain_rows, rich: Some(rich_table) });
                }
            }
        }
    }

    append_document_footnotes(doc, &footnote_ids, &mut blocks, &mut plain_lines);

    let plain_text = plain_lines.join("\n");
    let word_count = craft_wordmodel::count_words(&plain_text);

    (DocumentContent::Word { title, blocks, word_count, paragraph_count, table_count, truncated }, plain_text)
}

fn extract_paragraph_blocks(
    doc: &craft_wordmodel::Document,
    para: &craft_wordmodel::Paragraph,
    blocks: &mut Vec<WordBlock>,
    plain_lines: &mut Vec<String>,
    paragraph_count: &mut usize,
    footnote_ids: &mut Vec<(u32, String)>,
) {
    let align = map_word_align(para.props.align);
    let plain = clean_word_text(&para.shown_text());

    if let Some(level) = detect_heading_level(para) {
        if !plain.is_empty() {
            *paragraph_count += 1;
            plain_lines.push(plain.clone());
            blocks.push(WordBlock::Heading { level, text: plain, align });
        }
        return;
    }

    let extracted = extract_paragraph_parts(doc, para, footnote_ids);
    if !plain.is_empty() {
        plain_lines.push(plain.clone());
    }

    if let Some(block_eq) = extracted.standalone_equation {
        *paragraph_count += 1;
        blocks.push(block_eq);
        return;
    }

    for media_block in extracted.standalone_blocks {
        blocks.push(media_block);
    }

    if extracted.has_inline_content || !plain.is_empty() {
        *paragraph_count += 1;
        let bullet = para.props.numbering.is_some();
        let indent_level = para.props.numbering.as_ref().map_or(0, |n| n.level.min(4));
        blocks.push(WordBlock::Paragraph { text: plain, spans: extracted.spans, inlines: extracted.inlines, align, bullet, indent_level });
    }
}

struct ExtractedPara {
    spans: Vec<RichSpan>,
    inlines: Vec<RichInline>,
    standalone_equation: Option<WordBlock>,
    standalone_blocks: Vec<WordBlock>,
    has_inline_content: bool,
}

fn extract_paragraph_parts(
    doc: &craft_wordmodel::Document,
    para: &craft_wordmodel::Paragraph,
    footnote_ids: &mut Vec<(u32, String)>,
) -> ExtractedPara {
    let mut spans = Vec::new();
    let mut inlines = Vec::new();
    let mut standalone_blocks = Vec::new();
    let mut display_eq: Option<(Vec<MNode>, String)> = None;
    let mut non_ws_text_chars = 0usize;
    let mut eq_number: Option<String> = None;

    let mut obj_idx = 0usize;
    let mut run_ranges = para.run_ranges().peekable();
    let mut buf = String::new();
    let mut buf_props: Option<CharProps> = None;

    let flush_buf = |buf: &mut String, buf_props: &mut Option<CharProps>, spans: &mut Vec<RichSpan>, inlines: &mut Vec<RichInline>| {
        if buf.is_empty() {
            return;
        }
        let text = std::mem::take(buf);
        let span = char_props_to_span(text, buf_props.as_ref());
        spans.push(span.clone());
        inlines.push(RichInline::Text(span));
        *buf_props = None;
    };

    for (byte_idx, ch) in para.text.char_indices() {
        while run_ranges.peek().is_some_and(|(r, _)| r.end <= byte_idx) {
            run_ranges.next();
        }
        let cur_props: Option<&CharProps> = run_ranges.peek().filter(|(r, _)| r.contains(&byte_idx)).map(|(_, p)| *p);
        if cur_props.is_some_and(|p| p.del.is_some() || p.hidden == Some(true)) {
            if ch == OBJ {
                obj_idx += 1;
            }
            continue;
        }

        if ch == OBJ {
            flush_buf(&mut buf, &mut buf_props, &mut spans, &mut inlines);
            if let Some(obj) = para.objects.get(obj_idx) {
                handle_inline_object(doc, obj, &mut inlines, &mut standalone_blocks, &mut display_eq, footnote_ids);
            }
            obj_idx += 1;
            continue;
        }

        if matches!(ch, '\u{000C}' | '\u{000E}') {
            continue;
        }
        let shown = cur_props.and_then(CharProps::shown_font).and_then(|f| craft_wordmodel::symbol_fonts::symbol_char(f, ch)).unwrap_or(ch);

        if !shown.is_whitespace() {
            non_ws_text_chars += 1;
        }
        let same_style = match (&buf_props, cur_props) {
            (None, None) => true,
            (Some(a), Some(b)) => same_visual_char_props(a, b),
            _ => false,
        };
        if !same_style {
            flush_buf(&mut buf, &mut buf_props, &mut spans, &mut inlines);
        }
        if buf_props.is_none() {
            buf_props = cur_props.cloned();
        }
        buf.push(shown);
    }
    flush_buf(&mut buf, &mut buf_props, &mut spans, &mut inlines);

    // Detect right-hand equation number like "(1)" or "(2.3)" next to a display equation.
    let trimmed_text: String = spans.iter().map(|s| s.text.as_str()).collect::<String>().trim().to_owned();
    if display_eq.is_some() && is_short_eq_number(&trimmed_text) {
        eq_number = Some(trimmed_text);
        non_ws_text_chars = 0;
    }

    let standalone_equation = match display_eq {
        Some((nodes, linear)) if non_ws_text_chars == 0 && standalone_blocks.is_empty() => {
            Some(WordBlock::Equation { nodes, linear, number: eq_number })
        }
        Some((nodes, linear)) => {
            inlines.push(RichInline::Math { nodes, linear });
            None
        }
        None => None,
    };

    let has_inline_content = inlines.iter().any(|inl| match inl {
        RichInline::Text(s) => !s.text.trim().is_empty(),
        RichInline::Math { .. } | RichInline::Image { .. } | RichInline::FootnoteRef(_) => true,
    });

    ExtractedPara { spans, inlines, standalone_equation, standalone_blocks, has_inline_content }
}

fn handle_inline_object(
    doc: &craft_wordmodel::Document,
    obj: &craft_wordmodel::InlineObject,
    inlines: &mut Vec<RichInline>,
    standalone_blocks: &mut Vec<WordBlock>,
    display_eq: &mut Option<(Vec<MNode>, String)>,
    footnote_ids: &mut Vec<(u32, String)>,
) {
    match obj {
        craft_wordmodel::InlineObject::Equation { linear, display, math } => {
            let nodes = if !math.nodes.is_empty() { math.nodes.clone() } else { parse_linear(linear) };
            if *display && display_eq.is_none() {
                *display_eq = Some((nodes, linear.clone()));
            } else {
                inlines.push(RichInline::Math { nodes, linear: linear.clone() });
            }
        }
        craft_wordmodel::InlineObject::Image { media, w, h, alt, ole, .. } => {
            if let Some(bytes) = doc.media.get(media)
                && let Some(bitmap) = decode_embedded_media(media, bytes)
            {
                let is_ole_math = ole.as_ref().is_some_and(|e| {
                    let lower = e.xml.to_ascii_lowercase();
                    lower.contains("equation") || lower.contains("mathtype") || lower.contains("dsmt")
                });
                let width_pt = if *w > 1.0 { *w } else { bitmap.width as f32 * 0.75 };
                let height_pt = if *h > 1.0 { *h } else { bitmap.height as f32 * 0.75 };
                // Small inline icons / MathType inline formulas stay inline; larger figures become block images.
                if is_ole_math && height_pt <= 42.0 {
                    inlines.push(RichInline::Image { bitmap, width_pt, height_pt, alt: alt.clone(), is_ole_math });
                } else {
                    standalone_blocks.push(WordBlock::Image { bitmap, width_pt, height_pt, alt: alt.clone(), caption: None, is_ole_math });
                }
            }
        }
        craft_wordmodel::InlineObject::Graphic { w, h, graphic, .. } => {
            if let Some(spec) = graphic.chart.as_ref() {
                standalone_blocks.push(WordBlock::Chart(chart_spec_to_model(spec, *w, *h)));
            } else if !graphic.items.is_empty() {
                standalone_blocks.push(WordBlock::Graphic(graphic_to_vector(graphic, *w, *h)));
            }
        }
        craft_wordmodel::InlineObject::Field { result, .. } if !result.trim().is_empty() => {
            inlines.push(RichInline::Text(RichSpan { text: result.clone(), ..Default::default() }));
        }
        craft_wordmodel::InlineObject::NoteRef { id, custom, .. } => {
            let label = if !custom.trim().is_empty() { custom.trim().to_owned() } else { (footnote_ids.len() + 1).to_string() };
            footnote_ids.push((*id, label.clone()));
            inlines.push(RichInline::FootnoteRef(label));
        }
        craft_wordmodel::InlineObject::Ruby { base, .. } if !base.is_empty() => {
            inlines.push(RichInline::Text(RichSpan { text: base.clone(), ..Default::default() }));
        }
        _ => {}
    }
}

fn append_document_footnotes(
    doc: &craft_wordmodel::Document,
    footnote_ids: &[(u32, String)],
    blocks: &mut Vec<WordBlock>,
    plain_lines: &mut Vec<String>,
) {
    if footnote_ids.is_empty() {
        return;
    }
    let mut emitted = false;
    for (id, label) in footnote_ids.iter().take(32) {
        let Some(part) = doc.parts.get(id) else {
            continue;
        };
        let mut parts = Vec::new();
        for b in &part.blocks {
            if let Some(p) = b.as_para() {
                let t = clean_word_text(&p.shown_text());
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
        let body = parts.join(" ");
        if body.is_empty() {
            continue;
        }
        if !emitted {
            blocks.push(WordBlock::Rule);
            emitted = true;
        }
        plain_lines.push(format!("[{label}] {body}"));
        blocks.push(WordBlock::Footnote { label: label.clone(), text: body });
    }
}

/// Converts a `craft_wordmodel::chart::ChartSpec` into our renderer-agnostic [`ChartModel`].
#[must_use]
pub fn chart_spec_to_model(spec: &craft_wordmodel::chart::ChartSpec, w_pt: f32, h_pt: f32) -> ChartModel {
    let kind = match spec.kind {
        craft_wordmodel::chart::ChartType::Column => ChartKind::Column,
        craft_wordmodel::chart::ChartType::ColumnStacked => ChartKind::ColumnStacked,
        craft_wordmodel::chart::ChartType::Bar => ChartKind::Bar,
        craft_wordmodel::chart::ChartType::BarStacked => ChartKind::BarStacked,
        craft_wordmodel::chart::ChartType::Line => ChartKind::Line,
        craft_wordmodel::chart::ChartType::Area => ChartKind::Area,
        craft_wordmodel::chart::ChartType::Pie => ChartKind::Pie,
        craft_wordmodel::chart::ChartType::Doughnut => ChartKind::Doughnut,
        craft_wordmodel::chart::ChartType::Scatter => ChartKind::Scatter,
    };
    let series = spec
        .series
        .iter()
        .map(|s| ChartSeriesData {
            name: s.name.clone(),
            values: s.values.clone(),
            x_values: Vec::new(),
            color: s.fill.map(|c| [c.0, c.1, c.2]),
            smooth: s.smooth,
            markers: s.markers.unwrap_or(kind == ChartKind::Scatter || kind == ChartKind::Line),
        })
        .collect();
    ChartModel {
        kind,
        title: spec.title.clone(),
        categories: spec.categories.clone(),
        series,
        show_legend: spec.legend.is_some(),
        show_data_labels: spec.data_labels,
        y_title: spec.val_axis.title.clone(),
        x_title: spec.cat_axis.title.clone(),
        width_pt: if w_pt > 20.0 { w_pt } else { 420.0 },
        height_pt: if h_pt > 20.0 { h_pt } else { 250.0 },
    }
}

fn graphic_to_vector(g: &craft_wordmodel::graphic::Graphic, w_pt: f32, h_pt: f32) -> VectorGraphic {
    let width_pt = if g.w > 1.0 {
        g.w
    } else if w_pt > 1.0 {
        w_pt
    } else {
        420.0
    };
    let height_pt = if g.h > 1.0 {
        g.h
    } else if h_pt > 1.0 {
        h_pt
    } else {
        240.0
    };
    let mut items = Vec::with_capacity(g.items.len());
    for it in &g.items {
        match it {
            craft_wordmodel::graphic::GraphicItem::Shape { rect, kind, fill, stroke, stroke_width, alpha } => {
                let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
                let fill_rgba = fill.map(|c| [c.0, c.1, c.2, a]);
                let stroke_rgb = stroke.map(|c| [c.0, c.1, c.2]);
                if *kind == craft_wordmodel::para::ShapeKind::Ellipse {
                    items.push(VectorGraphicItem::Ellipse { rect: *rect, fill: fill_rgba, stroke: stroke_rgb, stroke_width: *stroke_width });
                } else {
                    let round = *kind == craft_wordmodel::para::ShapeKind::RoundedRectangle;
                    items.push(VectorGraphicItem::Rect { rect: *rect, fill: fill_rgba, stroke: stroke_rgb, stroke_width: *stroke_width, round });
                }
            }
            craft_wordmodel::graphic::GraphicItem::Path { segs, fill, stroke, stroke_width } => {
                let (points, closed) = flatten_graphic_path(segs);
                if points.len() >= 2 {
                    items.push(VectorGraphicItem::Polyline {
                        points,
                        closed,
                        fill: fill.map(|c| [c.0, c.1, c.2, 255]),
                        stroke: stroke.map(|c| [c.0, c.1, c.2]),
                        stroke_width: *stroke_width,
                    });
                }
            }
            craft_wordmodel::graphic::GraphicItem::Text { rect, text, size, color, bold, align, .. } => {
                let ta = match align {
                    craft_wordmodel::graphic::TextAlign::Left => TextAlign::Left,
                    craft_wordmodel::graphic::TextAlign::Center => TextAlign::Center,
                    craft_wordmodel::graphic::TextAlign::Right => TextAlign::Right,
                };
                items.push(VectorGraphicItem::Text {
                    rect: *rect,
                    text: text.clone(),
                    size: *size,
                    color: [color.0, color.1, color.2],
                    bold: *bold,
                    align: ta,
                });
            }
            craft_wordmodel::graphic::GraphicItem::Image { .. } => {}
        }
    }
    VectorGraphic { width_pt, height_pt, items }
}

fn flatten_graphic_path(segs: &[craft_wordmodel::graphic::PathSeg]) -> (Vec<[f32; 2]>, bool) {
    let mut pts = Vec::new();
    let mut closed = false;
    let mut cur = [0.0f32, 0.0f32];
    for seg in segs {
        match *seg {
            craft_wordmodel::graphic::PathSeg::Move(x, y) => {
                cur = [x, y];
                pts.push(cur);
            }
            craft_wordmodel::graphic::PathSeg::Line(x, y) => {
                cur = [x, y];
                pts.push(cur);
            }
            craft_wordmodel::graphic::PathSeg::Cubic(x1, y1, x2, y2, x3, y3) => {
                let p0 = cur;
                for step in 1..=6 {
                    let t = step as f32 / 6.0;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * p0[0] + 3.0 * mt * mt * t * x1 + 3.0 * mt * t * t * x2 + t * t * t * x3;
                    let y = mt * mt * mt * p0[1] + 3.0 * mt * mt * t * y1 + 3.0 * mt * t * t * y2 + t * t * t * y3;
                    pts.push([x, y]);
                }
                cur = [x3, y3];
            }
            craft_wordmodel::graphic::PathSeg::Close => closed = true,
        }
    }
    (pts, closed)
}

fn extract_rich_table(doc: &craft_wordmodel::Document, table: &craft_wordmodel::Table) -> (Vec<Vec<String>>, RichTable) {
    let mut plain_rows = Vec::new();
    let mut rich_rows = Vec::new();
    let mut header_rows = 0usize;

    let three_line = table.props.borders.as_ref().is_some_and(|b| {
        let has_top = b.top.is_some_and(|x| x.is_drawn());
        let has_bot = b.bottom.is_some_and(|x| x.is_drawn());
        let no_vert = b.inside_v.is_none_or(|x| !x.is_drawn()) && b.left.is_none_or(|x| !x.is_drawn());
        has_top && has_bot && no_vert
    });

    for (r_idx, row) in table.rows.iter().take(MAX_TABLE_ROWS).enumerate() {
        if row.props.header || (r_idx == 0 && table.props.look.header_row) {
            header_rows = header_rows.max(r_idx + 1);
        }
        let mut p_cells = Vec::new();
        let mut r_cells = Vec::new();
        let mut dummy_fn = Vec::new();

        for cell in row.cells.iter().take(MAX_TABLE_COLS) {
            let mut text_parts = Vec::new();
            let mut inlines = Vec::new();
            let mut align = TextAlign::Left;
            let mut any_bold = false;

            for (bi, b) in cell.blocks.iter().enumerate() {
                if let Some(p) = b.as_para() {
                    if bi == 0 {
                        align = map_word_align(p.props.align);
                    }
                    let t = clean_word_text(&p.shown_text());
                    if !t.is_empty() {
                        text_parts.push(t);
                    }
                    let extracted = extract_paragraph_parts(doc, p, &mut dummy_fn);
                    if extracted.spans.iter().any(|s| s.bold) {
                        any_bold = true;
                    }
                    if !inlines.is_empty() && !extracted.inlines.is_empty() {
                        inlines.push(RichInline::Text(RichSpan { text: " ".to_owned(), ..Default::default() }));
                    }
                    inlines.extend(extracted.inlines);
                }
            }

            let cell_text = text_parts.join(" ");
            p_cells.push(cell_text.clone());
            r_cells.push(RichTableCell {
                text: cell_text,
                inlines,
                col_span: cell.span().max(1),
                v_merge_continue: cell.props.vmerge == VMerge::Continue,
                align,
                shading: cell.props.shading.map(|c| [c.0, c.1, c.2]),
                bold: any_bold || r_idx < header_rows,
            });
        }
        plain_rows.push(p_cells);
        rich_rows.push(r_cells);
    }

    let grid_weights = normalize_grid_weights(&table.grid, &rich_rows);
    (plain_rows, RichTable { grid_weights, rows: rich_rows, header_rows: header_rows.max(1), three_line })
}

fn normalize_grid_weights(grid: &[f32], rows: &[Vec<RichTableCell>]) -> Vec<f32> {
    let total_cols = grid.len().max(rows.iter().map(|r| r.iter().map(|c| c.col_span).sum::<usize>()).max().unwrap_or(0));
    if total_cols == 0 {
        return Vec::new();
    }
    let mut weights: Vec<f32> = (0..total_cols).map(|i| grid.get(i).copied().filter(|w| w.is_finite() && *w > 4.0).unwrap_or(72.0)).collect();
    let sum: f32 = weights.iter().sum();
    if sum > 0.0 {
        for w in &mut weights {
            *w /= sum;
        }
    }
    weights
}

/// Splits Markdown inline text spans on `$...$` inline math and `$$...$$` display math using `craft_math::math_latex::parse_latex`.
#[must_use]
pub fn parse_markdown_math_inlines(spans: &[RichSpan]) -> (Option<(Vec<MNode>, String)>, Vec<RichInline>) {
    let full: String = spans.iter().map(|s| s.text.as_str()).collect();
    let trimmed = full.trim();
    if let Some(inner) = trimmed.strip_prefix("$$").and_then(|s| s.strip_suffix("$$")) {
        let latex = inner.trim();
        if !latex.is_empty() && !latex.contains("$$") {
            let nodes = parse_latex(latex);
            if !nodes.is_empty() {
                return (Some((nodes, latex.to_owned())), Vec::new());
            }
        }
    }

    let mut out = Vec::new();
    for sp in spans {
        if sp.code || !sp.text.contains('$') {
            out.push(RichInline::Text(sp.clone()));
            continue;
        }
        split_inline_latex_dollars(sp, &mut out);
    }
    (None, out)
}

fn split_inline_latex_dollars(sp: &RichSpan, out: &mut Vec<RichInline>) {
    let bytes = sp.text.as_bytes();
    let mut i = 0usize;
    let mut seg_start = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            let is_double = i + 1 < bytes.len() && bytes[i + 1] == b'$';
            let delim_len = if is_double { 2 } else { 1 };
            let content_start = i + delim_len;
            if let Some(close_rel) = find_closing_dollar(&sp.text[content_start..], is_double) {
                let latex = sp.text[content_start..content_start + close_rel].trim();
                if !latex.is_empty() {
                    if i > seg_start {
                        let mut text_sp = sp.clone();
                        text_sp.text = sp.text[seg_start..i].to_owned();
                        out.push(RichInline::Text(text_sp));
                    }
                    let nodes = parse_latex(latex);
                    out.push(RichInline::Math { nodes, linear: latex.to_owned() });
                    i = content_start + close_rel + delim_len;
                    seg_start = i;
                    continue;
                }
            }
        }
        i += 1;
    }

    if seg_start < sp.text.len() {
        let mut tail = sp.clone();
        tail.text = sp.text[seg_start..].to_owned();
        out.push(RichInline::Text(tail));
    }
}

fn find_closing_dollar(rest: &str, is_double: bool) -> Option<usize> {
    let b = rest.as_bytes();
    let mut j = 0usize;
    while j < b.len() {
        if b[j] == b'$' && (j == 0 || b[j - 1] != b'\\') {
            if is_double {
                if j + 1 < b.len() && b[j + 1] == b'$' {
                    return Some(j);
                }
            } else if j > 0 {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}

fn char_props_to_span(text: String, props: Option<&CharProps>) -> RichSpan {
    let Some(p) = props else {
        return RichSpan { text, ..Default::default() };
    };
    let color = match p.color {
        Some(TextColor::Rgb(c)) => Some([c.0, c.1, c.2]),
        _ => None,
    };
    let highlight = p.highlight.and_then(|h| h.rgb()).or(p.shading).map(|c| [c.0, c.1, c.2]);
    let code = p.font.as_deref().is_some_and(|f| {
        let lower = f.to_ascii_lowercase();
        lower.contains("mono") || lower.contains("consolas") || lower.contains("courier") || lower.contains("fira code")
    });
    RichSpan {
        text,
        bold: p.bold.unwrap_or(false),
        italic: p.italic.unwrap_or(false),
        code,
        strike: p.strike.unwrap_or(false) || p.double_strike.unwrap_or(false),
        underline: p.underline.is_some_and(|u| u != Underline::None),
        super_script: p.vert_align == Some(VertAlign::Superscript),
        sub_script: p.vert_align == Some(VertAlign::Subscript),
        font_size: p.size,
        color,
        highlight,
    }
}

fn same_visual_char_props(a: &CharProps, b: &CharProps) -> bool {
    a.bold == b.bold
        && a.italic == b.italic
        && a.strike == b.strike
        && a.underline == b.underline
        && a.vert_align == b.vert_align
        && a.size == b.size
        && a.color == b.color
        && a.highlight == b.highlight
        && a.font == b.font
}

fn map_word_align(align: Option<Align>) -> TextAlign {
    match align {
        Some(Align::Center) => TextAlign::Center,
        Some(Align::Right) => TextAlign::Right,
        Some(Align::Justify | Align::Distribute) => TextAlign::Justify,
        _ => TextAlign::Left,
    }
}

fn is_short_eq_number(s: &str) -> bool {
    let t = s.trim();
    t.len() >= 3 && t.len() <= 12 && t.starts_with('(') && t.ends_with(')')
}

fn clean_word_text(raw: &str) -> String {
    raw.replace(['\u{000C}', '\u{000E}', '\u{FFFC}'], "").trim().to_owned()
}

fn detect_heading_level(para: &craft_wordmodel::Paragraph) -> Option<u8> {
    if let Some(level) = para.props.outline_level
        && level < 3
    {
        return Some(level.saturating_add(1));
    }
    let style = para.props.style.as_deref()?.trim().to_ascii_lowercase();
    if style == "title" || style == "heading1" || style == "heading 1" || style == "1" {
        return Some(1);
    }
    if style == "subtitle" || style == "heading2" || style == "heading 2" || style == "2" {
        return Some(2);
    }
    if style.starts_with("heading") || style == "3" {
        return Some(3);
    }
    None
}

/// Builds a [`RichTable`] from plain Markdown/RTF string rows for uniform table rendering.
#[must_use]
pub fn rich_table_from_plain_rows(rows: &[Vec<String>]) -> RichTable {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let weight = if col_count > 0 { 1.0 / col_count as f32 } else { 1.0 };
    let rich_rows = rows
        .iter()
        .enumerate()
        .map(|(r_idx, row)| {
            row.iter()
                .map(|cell| RichTableCell {
                    text: cell.clone(),
                    inlines: vec![RichInline::Text(RichSpan { text: cell.clone(), bold: r_idx == 0, ..Default::default() })],
                    col_span: 1,
                    v_merge_continue: false,
                    align: TextAlign::Left,
                    shading: None,
                    bold: r_idx == 0,
                })
                .collect()
        })
        .collect();
    RichTable { grid_weights: vec![weight; col_count], rows: rich_rows, header_rows: 1, three_line: false }
}

/// Placeholder helper kept for external metadata lookups when needed.
#[allow(dead_code)]
pub fn count_media_entries(media: &BTreeMap<String, std::sync::Arc<Vec<u8>>>) -> usize {
    media.len()
}

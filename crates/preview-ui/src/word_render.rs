//! High-fidelity A4 paper Word & Markdown renderer supporting:
//! - Styled text runs (bold, italic, underline, strike, superscript/subscript, RGB colors, highlights, code)
//! - Inline & display 2D mathematical formulas (`craft-math` AST via [`crate::math_render`])
//! - Embedded images & MathType 7 OLE previews (cached `egui::TextureHandle`s)
//! - Interactive OOXML vector charts & SmartArt graphics ([`crate::chart_render`])
//! - Proportional merged-cell tables (`col_span`, `v_merge_continue`, academic three-line borders)
//! - Footnotes rendered below a crisp footer rule.

use craft_preview::{RichInline, RichSpan, RichTable, TableCellDiff, TableRowDiff, TextAlign, WordBlock};
use egui::text::LayoutJob;
use egui::{Align, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, Ui, Vec2};

use crate::chart_render::{show_chart, show_vector_graphic};
use crate::math_render::{measure_math, paint_math, show_display_equation};
use crate::{PreviewLabels, PreviewTheme, PreviewViewState};

/// Renders a Word or Markdown document onto a centered A4-proportioned reading sheet.
pub fn show_word_reader(
    ui: &mut Ui,
    title: Option<&str>,
    blocks: &[WordBlock],
    truncated: bool,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    egui::ScrollArea::vertical().id_salt("craft_doc_reader_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let paper_w = (avail_w - 48.0).clamp(380.0, 816.0);
        let side_pad = ((avail_w - paper_w) * 0.5).max(16.0);
        let inner_w = (paper_w - 84.0).max(280.0);

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(side_pad);
            let paper_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
            Frame::new()
                .fill(paper_bg)
                .stroke(Stroke::new(1.0, theme.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(42, 36))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 10.0;

                        if let Some(t) = title {
                            ui.label(RichText::new(t).size(21.0).strong().color(theme.text));
                            ui.add_space(2.0);
                            let (dr, _) = ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
                            ui.painter().rect_filled(dr, 0.0, theme.divider);
                            ui.add_space(4.0);
                        }

                        if blocks.is_empty() {
                            ui.label(RichText::new(labels.empty_document).size(13.0).color(theme.text_muted));
                        }

                        for (idx, block) in blocks.iter().enumerate() {
                            show_word_block(ui, idx, block, inner_w, state, theme);
                        }

                        if truncated {
                            ui.add_space(10.0);
                            ui.label(RichText::new(labels.truncated_document).size(11.5).color(theme.text_muted));
                        }
                    });
                });
        });
        ui.add_space(28.0);
    });
}

pub(crate) fn show_word_block(ui: &mut Ui, idx: usize, block: &WordBlock, inner_w: f32, state: &mut PreviewViewState, theme: &PreviewTheme) {
    match block {
        WordBlock::Heading { level, text, align } => {
            if idx > 0 {
                ui.add_space(8.0);
            }
            let sz = match level {
                1 => 18.5,
                2 => 15.5,
                _ => 13.8,
            };
            show_aligned_label(ui, text, sz, true, *align, inner_w, theme.text);
        }
        WordBlock::Paragraph { text, spans, inlines, align, bullet, indent_level } => {
            show_rich_paragraph(ui, idx, text, spans, inlines, *align, *bullet, *indent_level, inner_w, state, theme);
        }
        WordBlock::Equation { nodes, linear, number } => {
            ui.add_space(2.0);
            show_display_equation(ui, nodes, linear, number.as_deref(), inner_w, theme);
            ui.add_space(2.0);
        }
        WordBlock::Image { bitmap, width_pt, height_pt, alt, caption, is_ole_math } => {
            show_block_image(ui, idx, bitmap, *width_pt, *height_pt, alt, caption.as_deref(), *is_ole_math, inner_w, state, theme);
        }
        WordBlock::Chart(chart) => {
            ui.add_space(4.0);
            let w = inner_w.min(640.0);
            let pad = ((inner_w - w) * 0.5).max(0.0);
            ui.horizontal(|ui| {
                if pad > 0.0 {
                    ui.add_space(pad);
                }
                show_chart(ui, chart, w, theme);
            });
            ui.add_space(4.0);
        }
        WordBlock::Graphic(graphic) => {
            ui.add_space(4.0);
            show_vector_graphic(ui, graphic, inner_w, theme);
            ui.add_space(4.0);
        }
        WordBlock::Quote { text } => {
            Frame::new().fill(theme.sidebar_bg).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                let body_w = (inner_w - 24.0).max(120.0);
                ui.set_width(body_w);
                let r = ui.max_rect();
                ui.painter().rect_filled(Rect::from_min_size(r.min, Vec2::new(3.0, r.height().max(18.0))), CornerRadius::same(2), theme.accent);
                ui.horizontal_top(|ui| {
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((body_w - 10.0).max(100.0));
                        ui.add(egui::Label::new(RichText::new(text).size(12.5).italics().color(theme.text_sec)).wrap());
                    });
                });
            });
        }
        WordBlock::CodeBlock { text } => {
            Frame::new()
                .fill(theme.code_bg)
                .stroke(Stroke::new(1.0, theme.divider))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width((inner_w - 28.0).max(160.0));
                    ui.label(RichText::new(text).size(12.0).monospace().color(theme.text));
                });
        }
        WordBlock::Rule => {
            ui.add_space(4.0);
            let (dr, _) = ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
            ui.painter().rect_filled(dr, 0.0, theme.divider);
            ui.add_space(4.0);
        }
        WordBlock::Table { rows, rich } => {
            ui.add_space(4.0);
            if let Some(rt) = rich {
                show_rich_table(ui, idx, rt, inner_w, theme);
            } else {
                show_plain_table(ui, idx, rows, theme);
            }
            ui.add_space(4.0);
        }
        WordBlock::Footnote { label, text } => {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new(format!("[{label}]")).size(10.5).strong().color(theme.accent));
                ui.label(RichText::new(text).size(11.0).color(theme.text_sec));
            });
        }
    }
}

fn show_aligned_label(ui: &mut Ui, text: &str, size: f32, bold: bool, align: TextAlign, inner_w: f32, color: Color32) {
    let mut rt = RichText::new(text).size(size).color(color);
    if bold {
        rt = rt.strong();
    }
    match align {
        TextAlign::Center => {
            ui.allocate_ui_with_layout(Vec2::new(inner_w, 0.0), egui::Layout::top_down(Align::Center), |ui| {
                ui.label(rt);
            });
        }
        TextAlign::Right => {
            ui.allocate_ui_with_layout(Vec2::new(inner_w, 0.0), egui::Layout::top_down(Align::Max), |ui| {
                ui.label(rt);
            });
        }
        TextAlign::Left | TextAlign::Justify => {
            ui.label(rt);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_rich_paragraph(
    ui: &mut Ui,
    idx: usize,
    plain: &str,
    spans: &[RichSpan],
    inlines: &[RichInline],
    align: TextAlign,
    bullet: bool,
    indent_level: u8,
    inner_w: f32,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
) {
    let has_mixed_objects = inlines.iter().any(|i| matches!(i, RichInline::Math { .. } | RichInline::Image { .. } | RichInline::FootnoteRef(_)));

    let render_body = |ui: &mut Ui, state: &mut PreviewViewState| {
        if has_mixed_objects {
            show_mixed_inline_flow(ui, idx, inlines, state, theme);
        } else {
            let job = build_rich_paragraph_job(plain, spans, theme);
            match align {
                TextAlign::Center => {
                    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 0.0), egui::Layout::top_down(Align::Center), |ui| {
                        ui.label(job);
                    });
                }
                TextAlign::Right => {
                    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 0.0), egui::Layout::top_down(Align::Max), |ui| {
                        ui.label(job);
                    });
                }
                TextAlign::Left | TextAlign::Justify => {
                    ui.label(job);
                }
            }
        }
    };

    if bullet {
        ui.horizontal_top(|ui| {
            ui.add_space(10.0 + f32::from(indent_level) * 14.0);
            ui.label(RichText::new("•").size(13.0).color(theme.text_muted));
            ui.vertical(|ui| {
                ui.set_max_width((inner_w - 28.0 - f32::from(indent_level) * 14.0).max(160.0));
                render_body(ui, state);
            });
        });
    } else {
        render_body(ui, state);
    }
}

fn show_mixed_inline_flow(ui: &mut Ui, block_idx: usize, inlines: &[RichInline], state: &mut PreviewViewState, theme: &PreviewTheme) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(3.0, 5.0);
        for (i_idx, inl) in inlines.iter().enumerate() {
            match inl {
                RichInline::Text(sp) => {
                    if sp.text.is_empty() {
                        continue;
                    }
                    let job = build_rich_paragraph_job(&sp.text, std::slice::from_ref(sp), theme);
                    ui.label(job);
                }
                RichInline::Math { nodes, linear } => {
                    let sz = 13.0;
                    let m = measure_math(ui, nodes, sz, false, theme);
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(m.width.max(6.0) + 4.0, m.height().max(16.0)), Sense::hover());
                    let base_y = r.min.y + m.ascent - 1.5;
                    paint_math(ui, nodes, r.min.x + 2.0, base_y, sz, false, theme);
                    if !linear.is_empty() {
                        resp.on_hover_text(linear);
                    }
                }
                RichInline::Image { bitmap, width_pt, height_pt, alt, .. } => {
                    let key = format!("doc_inl_{block_idx}_{i_idx}_{}x{}", bitmap.width, bitmap.height);
                    let tex = state.cached_texture(ui.ctx(), &key, bitmap);
                    let draw_w = (*width_pt * 1.25).clamp(16.0, 260.0);
                    let draw_h = (*height_pt * 1.25).clamp(14.0, 56.0);
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(draw_w, draw_h), Sense::hover());
                    ui.painter().image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    if !alt.is_empty() {
                        resp.on_hover_text(alt);
                    }
                }
                RichInline::FootnoteRef(label) => {
                    ui.label(RichText::new(format!("[{label}]")).size(9.5).strong().color(theme.accent));
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_block_image(
    ui: &mut Ui,
    idx: usize,
    bitmap: &craft_preview::RgbaBitmap,
    width_pt: f32,
    height_pt: f32,
    alt: &str,
    caption: Option<&str>,
    is_ole_math: bool,
    inner_w: f32,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
) {
    let key = format!("doc_blk_{idx}_{}x{}", bitmap.width, bitmap.height);
    let tex = state.cached_texture(ui.ctx(), &key, bitmap);
    let aspect = (height_pt / width_pt.max(1.0)).clamp(0.08, 2.5);
    let target_w = (width_pt * 1.33).clamp(48.0, inner_w);
    let target_h = (target_w * aspect).clamp(24.0, 540.0);
    let draw_w = target_h / aspect;
    let pad = ((inner_w - draw_w) * 0.5).max(0.0);

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if pad > 0.0 {
            ui.add_space(pad);
        }
        let (r, resp) = ui.allocate_exact_size(Vec2::new(draw_w, target_h), Sense::hover());
        let p = ui.painter();
        if is_ole_math && theme.is_dark {
            // Keep MathType OLE equations crisp and legible on dark theme with a subtle paper pill behind black ink.
            p.rect_filled(r.expand(4.0), CornerRadius::same(4), Color32::from_rgb(0xF8, 0xFA, 0xFC));
        }
        p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        if !is_ole_math {
            p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, theme.divider), egui::StrokeKind::Inside);
        }
        if !alt.is_empty() {
            resp.on_hover_text(alt);
        }
    });
    if let Some(cap) = caption
        && !cap.is_empty()
    {
        show_aligned_label(ui, cap, 11.0, false, TextAlign::Center, inner_w, theme.text_muted);
    }
    ui.add_space(4.0);
}

fn build_rich_paragraph_job(plain: &str, spans: &[RichSpan], theme: &PreviewTheme) -> LayoutJob {
    let mut job = LayoutJob::default();
    if spans.is_empty() {
        job.append(plain, 0.0, TextFormat { font_id: FontId::proportional(13.0), color: theme.text, ..Default::default() });
        return job;
    }
    for sp in spans {
        let base_sz = sp.font_size.map_or(13.0, |s| (s * 1.15).clamp(9.5, 24.0));
        let eff_sz = if sp.super_script || sp.sub_script { (base_sz * 0.76).max(8.5) } else { base_sz };
        let fg = if sp.code {
            theme.syn_kw
        } else if let Some([r, g, b]) = sp.color {
            adjust_doc_color_for_theme(Color32::from_rgb(r, g, b), theme)
        } else {
            theme.text
        };
        let bg = if sp.code {
            theme.code_bg
        } else if let Some([r, g, b]) = sp.highlight {
            Color32::from_rgba_unmultiplied(r, g, b, if theme.is_dark { 80 } else { 140 })
        } else {
            Color32::TRANSPARENT
        };
        let fmt = TextFormat {
            font_id: if sp.code { FontId::monospace((eff_sz - 1.0).max(10.0)) } else { FontId::proportional(eff_sz) },
            color: fg,
            italics: sp.italic,
            underline: if sp.underline { Stroke::new(1.0, fg) } else { Stroke::NONE },
            strikethrough: if sp.strike { Stroke::new(1.0, theme.text_muted) } else { Stroke::NONE },
            background: bg,
            valign: if sp.super_script {
                Align::TOP
            } else if sp.sub_script {
                Align::BOTTOM
            } else {
                Align::Center
            },
            ..Default::default()
        };
        job.append(&sp.text, 0.0, fmt);
    }
    job
}

fn adjust_doc_color_for_theme(c: Color32, theme: &PreviewTheme) -> Color32 {
    if !theme.is_dark {
        return c;
    }
    // Avoid unreadable black-on-dark ink when a DOCX explicitly specifies #000000.
    let lum = 0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b());
    if lum < 45.0 { theme.text } else { c }
}

/// Optional per-row and per-cell diff highlights for [`show_rich_table_with_diff`].
#[derive(Clone, Copy, Debug)]
pub struct TableDiffOverlay<'a> {
    pub row_status: &'a [TableRowDiff],
    pub cell_status: &'a [Vec<TableCellDiff>],
    pub is_new_side: bool,
}

/// Renders a proportional merged-cell [`RichTable`] supporting academic three-line and grid borders.
pub fn show_rich_table(ui: &mut Ui, table_idx: usize, table: &RichTable, max_w: f32, theme: &PreviewTheme) {
    show_rich_table_with_diff(ui, table_idx, table, max_w, theme, None);
}

/// Renders a proportional merged-cell [`RichTable`] with optional cell-level visual diff tinting.
pub fn show_rich_table_with_diff(
    ui: &mut Ui,
    _table_idx: usize,
    table: &RichTable,
    max_w: f32,
    theme: &PreviewTheme,
    diff: Option<TableDiffOverlay<'_>>,
) {
    let n_cols = table.grid_weights.len();
    if n_cols == 0 || table.rows.is_empty() {
        return;
    }

    let table_w = max_w.max(200.0);
    let col_ws: Vec<f32> = table.grid_weights.iter().map(|w| (w * table_w).max(28.0)).collect();
    let sum_w: f32 = col_ws.iter().sum();
    let scale = if sum_w > 0.0 { table_w / sum_w } else { 1.0 };
    let col_ws: Vec<f32> = col_ws.iter().map(|w| w * scale).collect();

    let mut row_heights = Vec::with_capacity(table.rows.len());
    for (r_idx, row) in table.rows.iter().enumerate() {
        let mut max_h = 26.0f32;
        let mut g_col = 0usize;
        for (c_idx, cell) in row.iter().enumerate() {
            let span = cell.col_span.max(1);
            let cell_w: f32 = col_ws.iter().skip(g_col).take(span).sum::<f32>().max(24.0);
            g_col += span;
            let txt = format_table_cell_text(cell.text.as_str(), diff, r_idx, c_idx);
            if !cell.v_merge_continue && !txt.is_empty() {
                let g = ui.painter().layout(txt, FontId::proportional(11.0), theme.text, (cell_w - 12.0).max(20.0));
                max_h = max_h.max(g.size().y + 12.0);
            }
        }
        row_heights.push(max_h);
    }

    let total_h: f32 = row_heights.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(table_w, total_h), Sense::hover());
    let p = ui.painter();

    let header_bg = if theme.is_dark { theme.sidebar_bg } else { Color32::from_rgb(0xF4, 0xF6, 0xFA) };
    let stripe_bg = if theme.is_dark { theme.hover_bg.gamma_multiply(0.30) } else { Color32::from_rgb(0xFA, 0xFB, 0xFD) };

    let mut y = rect.min.y;
    for (r_idx, (row, &rh)) in table.rows.iter().zip(row_heights.iter()).enumerate() {
        let is_header = r_idx < table.header_rows;
        let row_rect = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(table_w, rh));
        if let Some(bg) = diff_row_tint(diff, r_idx, theme) {
            p.rect_filled(row_rect, 0.0, bg);
        } else if !table.three_line {
            if is_header {
                p.rect_filled(row_rect, 0.0, header_bg);
            } else if r_idx % 2 == 1 {
                p.rect_filled(row_rect, 0.0, stripe_bg);
            }
        }

        let mut x = rect.min.x;
        let mut g_col = 0usize;
        for (c_idx, cell) in row.iter().enumerate() {
            let span = cell.col_span.max(1);
            let cw: f32 = col_ws.iter().skip(g_col).take(span).sum::<f32>().max(24.0);
            let cell_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw, rh));

            let cell_diff_colors = diff_cell_colors(diff, r_idx, c_idx, theme);
            if let Some((bg, _)) = cell_diff_colors {
                p.rect_filled(cell_rect, 0.0, bg);
            } else if let Some([r, g, b]) = cell.shading {
                let shade = Color32::from_rgb(r, g, b);
                p.rect_filled(cell_rect, 0.0, if theme.is_dark { shade.gamma_multiply(0.35) } else { shade });
            }

            let txt = format_table_cell_text(cell.text.as_str(), diff, r_idx, c_idx);
            if !cell.v_merge_continue && !txt.is_empty() {
                let fg = cell_diff_colors.map(|(_, f)| f).unwrap_or(if is_header { theme.text } else { theme.text_sec });
                let g = p.layout(txt, FontId::proportional(11.0), fg, (cw - 12.0).max(20.0));
                let tx = match cell.align {
                    TextAlign::Center => cell_rect.center().x - g.size().x * 0.5,
                    TextAlign::Right => cell_rect.max.x - g.size().x - 6.0,
                    TextAlign::Left | TextAlign::Justify => cell_rect.min.x + 6.0,
                };
                let ty = cell_rect.center().y - g.size().y * 0.5;
                p.galley(Pos2::new(tx, ty), g.clone(), fg);
                if cell.bold || is_header || cell_diff_colors.is_some() {
                    p.galley(Pos2::new(tx + 0.35, ty), g, fg);
                }
            }

            if !table.three_line && g_col > 0 {
                p.line_segment([cell_rect.left_top(), cell_rect.left_bottom()], Stroke::new(1.0, theme.divider));
            }

            x += cw;
            g_col += span;
        }

        if table.three_line {
            if r_idx + 1 == table.header_rows {
                p.line_segment([row_rect.left_bottom(), row_rect.right_bottom()], Stroke::new(1.0, theme.text_sec));
            }
        } else if r_idx + 1 < table.rows.len() {
            p.line_segment([row_rect.left_bottom(), row_rect.right_bottom()], Stroke::new(1.0, theme.divider));
        }

        y += rh;
    }

    if table.three_line {
        let heavy = Stroke::new(1.8, theme.text);
        p.line_segment([rect.left_top(), rect.right_top()], heavy);
        p.line_segment([rect.left_bottom(), rect.right_bottom()], heavy);
    } else {
        p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    }
}

fn format_table_cell_text(base: &str, diff: Option<TableDiffOverlay<'_>>, r_idx: usize, c_idx: usize) -> String {
    let Some(ov) = diff else {
        return base.to_owned();
    };
    if ov.is_new_side
        && let Some(TableCellDiff::Modified { delta: Some(d), .. }) = ov.cell_status.get(r_idx).and_then(|r| r.get(c_idx))
        && d.abs() > 1e-6
    {
        let sign = if *d >= 0.0 { "+" } else { "" };
        let formatted = format!("{d:.3}").trim_end_matches('0').trim_end_matches('.').to_owned();
        return format!("{base} ({sign}{formatted})");
    }
    base.to_owned()
}

fn diff_row_tint(diff: Option<TableDiffOverlay<'_>>, r_idx: usize, theme: &PreviewTheme) -> Option<Color32> {
    let ov = diff?;
    match ov.row_status.get(r_idx)? {
        TableRowDiff::Added => Some(if theme.is_dark { Color32::from_rgb(0x13, 0x38, 0x24) } else { Color32::from_rgb(0xEC, 0xFD, 0xF5) }),
        TableRowDiff::Removed => Some(if theme.is_dark { Color32::from_rgb(0x3F, 0x16, 0x16) } else { Color32::from_rgb(0xFE, 0xF2, 0xF2) }),
        TableRowDiff::Same | TableRowDiff::Modified => None,
    }
}

fn diff_cell_colors(diff: Option<TableDiffOverlay<'_>>, r_idx: usize, c_idx: usize, theme: &PreviewTheme) -> Option<(Color32, Color32)> {
    let ov = diff?;
    let status = ov.cell_status.get(r_idx)?.get(c_idx)?;
    match status {
        TableCellDiff::Same => None,
        TableCellDiff::Added => Some(if theme.is_dark {
            (Color32::from_rgb(0x14, 0x45, 0x29), Color32::from_rgb(0x86, 0xEF, 0xAC))
        } else {
            (Color32::from_rgb(0xDC, 0xFC, 0xE7), Color32::from_rgb(0x15, 0x80, 0x3D))
        }),
        TableCellDiff::Removed => Some(if theme.is_dark {
            (Color32::from_rgb(0x4C, 0x1A, 0x1A), Color32::from_rgb(0xFC, 0xA5, 0xA5))
        } else {
            (Color32::from_rgb(0xFE, 0xE2, 0xE2), Color32::from_rgb(0xB9, 0x1C, 0x1C))
        }),
        TableCellDiff::Modified { .. } => {
            if ov.is_new_side {
                Some(if theme.is_dark {
                    (Color32::from_rgb(0x14, 0x45, 0x29), Color32::from_rgb(0x86, 0xEF, 0xAC))
                } else {
                    (Color32::from_rgb(0xDC, 0xFC, 0xE7), Color32::from_rgb(0x15, 0x80, 0x3D))
                })
            } else {
                Some(if theme.is_dark {
                    (Color32::from_rgb(0x4C, 0x1A, 0x1A), Color32::from_rgb(0xFC, 0xA5, 0xA5))
                } else {
                    (Color32::from_rgb(0xFE, 0xE2, 0xE2), Color32::from_rgb(0xB9, 0x1C, 0x1C))
                })
            }
        }
    }
}

fn show_plain_table(ui: &mut Ui, table_idx: usize, rows: &[Vec<String>], theme: &PreviewTheme) {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return;
    }
    Frame::new()
        .fill(theme.sidebar_bg)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(("craft_doc_tbl", table_idx)).show(ui, |ui| {
                egui::Grid::new(("craft_doc_tbl_grid", table_idx)).striped(true).spacing(Vec2::new(12.0, 6.0)).show(ui, |ui| {
                    for (r_idx, row) in rows.iter().enumerate() {
                        for c_idx in 0..col_count {
                            let val = row.get(c_idx).map_or("", String::as_str);
                            let mut rt = RichText::new(val).size(12.0).color(if r_idx == 0 { theme.text } else { theme.text_sec });
                            if r_idx == 0 {
                                rt = rt.strong();
                            }
                            Frame::new().inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                                ui.label(rt);
                            });
                        }
                        ui.end_row();
                    }
                });
            });
        });
}

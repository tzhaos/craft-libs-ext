//! Synchronized Dual-Pane Visual Structural Diff renderer for Word and Markdown documents.
//!
//! Displays Baseline (Left) and Working (Right) as row-locked high-fidelity visual documents
//! with a top UE5-Blueprint-style Change Summary & Jump Navigator bar, word-level text
//! highlights, AST-level 2D math symbol highlights, OOXML chart `+Δ` badges, cell-level
//! academic table diffs, and diagonal hatched alignment spacers.

use craft_preview::{AlignedBlockDiff, BlockDiffDetail, ChangeCategory, ChartVisualDiff, DiffWordSpan, WordBlock, WordVisualDiff};
use egui::text::LayoutJob;
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, Ui, Vec2};

use crate::chart_render::{ChartDiffOverlay, show_chart_with_diff};
use crate::math_render::{annotate_math_diff_nodes, show_display_equation};
use crate::word_render::{TableDiffOverlay, show_rich_table_with_diff, show_word_block};
use crate::{PreviewLabels, PreviewTheme, PreviewViewState, format_pane_size_meta, segmented_stepper};

/// Optional Baseline / Working file size metadata shown in dual-pane visual diff headers.
#[derive(Clone, Copy, Debug, Default)]
pub struct DiffPaneMeta {
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
}

/// Renders a synchronized dual-pane visual structural diff with a top change navigation bar.
pub fn show_word_visual_diff(ui: &mut Ui, diff: &WordVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    show_word_visual_diff_with_meta(ui, diff, DiffPaneMeta::default(), state, theme, labels);
}

/// Renders a synchronized dual-pane visual structural diff with FigCraft v4 file-size pane headers,
/// clickable category filter pills, unified segmented stepper, and subtle corner jump badge.
pub fn show_word_visual_diff_with_meta(
    ui: &mut Ui,
    diff: &WordVisualDiff,
    meta: DiffPaneMeta,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    if !diff.changes.is_empty() && state.active_diff_change >= diff.changes.len() {
        state.active_diff_change = 0;
    }

    show_change_summary_bar(ui, diff, state, theme, labels);

    Frame::new().fill(theme.stage_bg).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        egui::ScrollArea::vertical().id_salt("craft_visual_diff_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let avail_w = ui.available_width();
            let sheet_w = (avail_w - 36.0).clamp(560.0, 1260.0);
            let side_pad = ((avail_w - sheet_w) * 0.5).max(12.0);
            let col_w = ((sheet_w - 1.0) * 0.5).max(240.0);

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                let paper_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
                Frame::new()
                    .fill(paper_bg)
                    .stroke(Stroke::new(1.0, theme.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(sheet_w);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            show_pane_headers(ui, col_w, meta, theme, labels);
                            show_aligned_rows(ui, diff, col_w, state, theme, labels);
                        });
                    });
            });
            ui.add_space(24.0);
        });
    });

    // Clear one-shot jump target after frame layout completes.
    state.scroll_to_diff_row = None;
}

fn show_change_summary_bar(ui: &mut Ui, diff: &WordVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let filtered_indices: Vec<usize> =
        diff.changes.iter().enumerate().filter(|(_, c)| category_matches_filter(c.category, state.diff_category_filter)).map(|(i, _)| i).collect();

    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

            if diff.added_count > 0 {
                summary_chip(ui, &format!("+{}", diff.added_count), add_fg(theme), add_bg(theme));
            }
            if diff.modified_count > 0 {
                summary_chip(ui, &format!("~{}", diff.modified_count), mod_fg(theme), mod_bg(theme));
            }
            if diff.removed_count > 0 {
                summary_chip(ui, &format!("−{}", diff.removed_count), del_fg(theme), del_bg(theme));
            }

            // FigCraft v4 clickable category filter pills
            let cat_specs = [
                (ChangeCategory::Equation, diff.equation_changes, labels.diff_equations),
                (ChangeCategory::Chart, diff.chart_changes, labels.diff_charts),
                (ChangeCategory::Table, diff.table_changes, labels.diff_tables),
                (ChangeCategory::Image, diff.image_changes, labels.diff_figures),
                (ChangeCategory::Paragraph, diff.text_changes, labels.diff_paragraphs),
            ];
            for (cat, count, name) in cat_specs {
                if count > 0 {
                    let active = state.diff_category_filter == Some(cat);
                    if category_filter_pill(ui, &format!("{count} {name}"), active, theme) {
                        state.diff_category_filter = if active { None } else { Some(cat) };
                        if let Some((idx, ch)) =
                            diff.changes.iter().enumerate().find(|(_, c)| category_matches_filter(c.category, state.diff_category_filter))
                        {
                            state.active_diff_change = idx;
                            state.scroll_to_diff_row = Some(ch.row_index);
                        }
                    }
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if !filtered_indices.is_empty() {
                    let pos = filtered_indices.iter().position(|&i| i == state.active_diff_change).unwrap_or(0);
                    let step = segmented_stepper(ui, pos + 1, filtered_indices.len(), theme);
                    if step != 0 {
                        let len = filtered_indices.len();
                        let next_pos = if step > 0 { (pos + 1) % len } else { (pos + len - 1) % len };
                        let target_idx = filtered_indices[next_pos];
                        state.active_diff_change = target_idx;
                        state.scroll_to_diff_row = Some(diff.changes[target_idx].row_index);
                    }
                }
                if toggle_pill(ui, labels.changes_only, state.diff_only_changes, theme) {
                    state.diff_only_changes = !state.diff_only_changes;
                }
            });
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);
}

fn category_matches_filter(cat: ChangeCategory, filter: Option<ChangeCategory>) -> bool {
    match filter {
        None => true,
        Some(ChangeCategory::Paragraph) => matches!(cat, ChangeCategory::Paragraph | ChangeCategory::Heading | ChangeCategory::Other),
        Some(f) => cat == f,
    }
}

pub(crate) fn show_pane_headers(ui: &mut Ui, col_w: f32, meta: DiffPaneMeta, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let hdr_bg = theme.sidebar_bg;
    let total_w = col_w * 2.0 + 1.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(total_w, 28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, hdr_bg);

    let mid_x = r.min.x + col_w;
    p.line_segment([Pos2::new(mid_x, r.min.y), Pos2::new(mid_x, r.max.y)], Stroke::new(1.0, theme.divider));
    p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, theme.divider));

    let (left_sz, right_sz, delta) = format_pane_size_meta(meta.old_size, meta.new_size);

    // Left header dot + label + optional size
    p.circle_filled(Pos2::new(r.min.x + 16.0, r.center().y), 3.5, del_fg(theme));
    let lg = p.layout_no_wrap(labels.baseline_old.to_owned(), FontId::proportional(11.0), theme.text_sec);
    p.galley(Pos2::new(r.min.x + 26.0, r.center().y - lg.size().y * 0.5), lg, theme.text_sec);
    if !left_sz.is_empty() {
        let sg = p.layout_no_wrap(left_sz, FontId::monospace(10.0), theme.text_muted);
        p.galley(Pos2::new(mid_x - sg.size().x - 14.0, r.center().y - sg.size().y * 0.5), sg, theme.text_muted);
    }

    // Right header dot + label + optional size & delta
    p.circle_filled(Pos2::new(mid_x + 17.0, r.center().y), 3.5, add_fg(theme));
    let rg = p.layout_no_wrap(labels.working_new.to_owned(), FontId::proportional(11.0), theme.text_sec);
    p.galley(Pos2::new(mid_x + 27.0, r.center().y - rg.size().y * 0.5), rg, theme.text_sec);
    if !right_sz.is_empty() {
        let sz_col = match delta {
            Some(d) if d > 0 => add_fg(theme),
            Some(d) if d < 0 => del_fg(theme),
            _ => theme.text_muted,
        };
        let sg = p.layout_no_wrap(right_sz, FontId::monospace(10.0), sz_col);
        p.galley(Pos2::new(r.max.x - sg.size().x - 14.0, r.center().y - sg.size().y * 0.5), sg, sz_col);
    }
}

fn show_aligned_rows(ui: &mut Ui, diff: &WordVisualDiff, col_w: f32, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let active_row_idx = diff.changes.get(state.active_diff_change).map(|c| c.row_index);
    let total_changes = diff.changes.len();
    let mut skipped_unchanged = 0usize;

    for (row_idx, row) in diff.rows.iter().enumerate() {
        let hidden = match row {
            AlignedBlockDiff::Unchanged(_) => state.diff_only_changes || state.diff_category_filter.is_some(),
            AlignedBlockDiff::Added { item, .. } | AlignedBlockDiff::Removed { item, .. } | AlignedBlockDiff::Modified { item, .. } => {
                !category_matches_filter(item.category, state.diff_category_filter)
            }
        };
        if hidden {
            skipped_unchanged += 1;
            continue;
        }
        if skipped_unchanged > 0 {
            show_collapsed_unchanged_bar(ui, col_w * 2.0 + 1.0, skipped_unchanged, state, theme, labels);
            skipped_unchanged = 0;
        }

        let focus_badge = if active_row_idx == Some(row_idx) && !matches!(row, AlignedBlockDiff::Unchanged(_)) {
            Some(format!("{} {}/{}", labels.change_badge_prefix, state.active_diff_change + 1, total_changes))
        } else {
            None
        };
        let row_rect = show_single_aligned_row(ui, row_idx, row, col_w, focus_badge.as_deref(), state, theme);

        if state.scroll_to_diff_row == Some(row_idx) {
            ui.scroll_to_rect(row_rect, Some(egui::Align::Center));
        }
    }

    if skipped_unchanged > 0 {
        show_collapsed_unchanged_bar(ui, col_w * 2.0 + 1.0, skipped_unchanged, state, theme, labels);
    }
}

fn show_collapsed_unchanged_bar(
    ui: &mut Ui,
    total_w: f32,
    count: usize,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(total_w, 26.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(r, 0.0, if resp.hovered() { theme.hover_bg } else { theme.sidebar_bg.gamma_multiply(0.75) });
    p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, theme.divider));
    let txt = format!("··· {count} {} ···", labels.unchanged_blocks);
    let g = p.layout_no_wrap(txt, FontId::proportional(10.5), theme.text_muted);
    p.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, theme.text_muted);
    if resp.clicked() {
        state.diff_only_changes = false;
        state.diff_category_filter = None;
    }
}

fn show_single_aligned_row(
    ui: &mut Ui,
    row_idx: usize,
    row: &AlignedBlockDiff,
    col_w: f32,
    focus_badge: Option<&str>,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
) -> Rect {
    let inner_pad_x = 18.0;
    let inner_pad_y = 10.0;
    let content_w = (col_w - inner_pad_x * 2.0).max(160.0);

    let (left_tint, right_tint, left_bar, right_bar) = match row {
        AlignedBlockDiff::Unchanged(_) => (Color32::TRANSPARENT, Color32::TRANSPARENT, None, None),
        AlignedBlockDiff::Removed { .. } => (del_tint(theme), Color32::TRANSPARENT, Some(del_fg(theme)), None),
        AlignedBlockDiff::Added { .. } => (Color32::TRANSPARENT, add_tint(theme), None, Some(add_fg(theme))),
        AlignedBlockDiff::Modified { .. } => (del_tint(theme), add_tint(theme), Some(del_fg(theme)), Some(add_fg(theme))),
    };

    let row_start = ui.cursor().min;
    let bg_layer_idx = ui.painter().add(egui::Shape::Noop);

    let resp = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;

        // Left pane (Baseline / Old)
        let left_r = ui
            .allocate_ui_with_layout(Vec2::new(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_max_width(col_w);
                Frame::new().inner_margin(Margin::symmetric(inner_pad_x as i8, inner_pad_y as i8)).show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.set_max_width(content_w);
                    match row {
                        AlignedBlockDiff::Unchanged(blk) => show_word_block(ui, row_idx * 2, blk, content_w, state, theme),
                        AlignedBlockDiff::Removed { old, .. } => show_word_block(ui, row_idx * 2, old, content_w, state, theme),
                        AlignedBlockDiff::Added { .. } => {
                            ui.allocate_space(Vec2::new(content_w, 24.0));
                        }
                        AlignedBlockDiff::Modified { old, detail, .. } => {
                            show_modified_block_side(ui, row_idx * 2, old, detail, false, content_w, state, theme);
                        }
                    }
                });
            })
            .response
            .rect;

        ui.add_space(1.0);

        // Right pane (Working / New)
        let right_r = ui
            .allocate_ui_with_layout(Vec2::new(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_max_width(col_w);
                Frame::new().inner_margin(Margin::symmetric(inner_pad_x as i8, inner_pad_y as i8)).show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.set_max_width(content_w);
                    match row {
                        AlignedBlockDiff::Unchanged(blk) => show_word_block(ui, row_idx * 2 + 1, blk, content_w, state, theme),
                        AlignedBlockDiff::Removed { .. } => {
                            ui.allocate_space(Vec2::new(content_w, 24.0));
                        }
                        AlignedBlockDiff::Added { new, .. } => show_word_block(ui, row_idx * 2 + 1, new, content_w, state, theme),
                        AlignedBlockDiff::Modified { new, detail, .. } => {
                            show_modified_block_side(ui, row_idx * 2 + 1, new, detail, true, content_w, state, theme);
                        }
                    }
                });
            })
            .response
            .rect;

        left_r.union(right_r)
    });

    let full_h = resp.inner.height().max(32.0);
    let left_rect = Rect::from_min_size(row_start, Vec2::new(col_w, full_h));
    let right_rect = Rect::from_min_size(Pos2::new(row_start.x + col_w + 1.0, row_start.y), Vec2::new(col_w, full_h));
    let row_rect = left_rect.union(right_rect);

    // Paint background tints, hatched alignment spacers, gutter bars, and center divider behind content.
    let mut bg_shapes = Vec::new();
    if left_tint != Color32::TRANSPARENT {
        bg_shapes.push(egui::Shape::rect_filled(left_rect, 0.0, left_tint));
    }
    if right_tint != Color32::TRANSPARENT {
        bg_shapes.push(egui::Shape::rect_filled(right_rect, 0.0, right_tint));
    }
    if matches!(row, AlignedBlockDiff::Added { .. }) {
        push_hatched_shapes(left_rect, theme, &mut bg_shapes);
    } else if matches!(row, AlignedBlockDiff::Removed { .. }) {
        push_hatched_shapes(right_rect, theme, &mut bg_shapes);
    }
    if let Some(c) = left_bar {
        bg_shapes.push(egui::Shape::rect_filled(Rect::from_min_size(left_rect.min, Vec2::new(3.0, full_h)), 0.0, c));
    }
    if let Some(c) = right_bar {
        bg_shapes.push(egui::Shape::rect_filled(Rect::from_min_size(right_rect.min, Vec2::new(3.0, full_h)), 0.0, c));
    }
    let mid_x = row_start.x + col_w;
    bg_shapes.push(egui::Shape::line_segment([Pos2::new(mid_x, row_rect.min.y), Pos2::new(mid_x, row_rect.max.y)], Stroke::new(1.0, theme.divider)));
    bg_shapes
        .push(egui::Shape::line_segment([row_rect.left_bottom(), row_rect.right_bottom()], Stroke::new(1.0, theme.divider.gamma_multiply(0.55))));
    ui.painter().set(bg_layer_idx, egui::Shape::Vec(bg_shapes));

    if let Some(badge) = focus_badge {
        let p = ui.painter();
        let accent_soft = theme.accent.gamma_multiply(0.35);
        p.line_segment([row_rect.left_top(), row_rect.right_top()], Stroke::new(1.0, accent_soft));
        p.line_segment([row_rect.left_bottom(), row_rect.right_bottom()], Stroke::new(1.0, accent_soft));

        let g = p.layout_no_wrap(badge.to_owned(), FontId::proportional(9.5), Color32::WHITE);
        let bw = g.size().x + 12.0;
        let bh = 16.0;
        let by = if row_idx == 0 { row_rect.min.y + 4.0 } else { row_rect.min.y - bh * 0.5 };
        let br = Rect::from_min_size(Pos2::new(row_rect.max.x - bw - 10.0, by), Vec2::new(bw, bh));
        p.rect_filled(br, CornerRadius::same(4), theme.accent);
        p.galley(Pos2::new((br.center().x - g.size().x * 0.5).round(), (br.center().y - g.size().y * 0.5).round()), g, Color32::WHITE);
    }

    row_rect
}

#[allow(clippy::too_many_arguments)]
fn show_modified_block_side(
    ui: &mut Ui,
    idx: usize,
    block: &WordBlock,
    detail: &BlockDiffDetail,
    is_new_side: bool,
    content_w: f32,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
) {
    match (block, detail) {
        (WordBlock::Heading { level, .. }, BlockDiffDetail::Text { old_spans, new_spans }) => {
            let sz = match level {
                1 => 17.0,
                2 => 14.5,
                _ => 13.0,
            };
            let spans = if is_new_side { new_spans } else { old_spans };
            ui.label(build_word_diff_job(spans, sz, true, is_new_side, theme));
        }
        (WordBlock::Paragraph { bullet, indent_level, .. }, BlockDiffDetail::Text { old_spans, new_spans }) => {
            let spans = if is_new_side { new_spans } else { old_spans };
            let job = build_word_diff_job(spans, 12.5, false, is_new_side, theme);
            if *bullet {
                ui.horizontal_top(|ui| {
                    ui.add_space(6.0 + f32::from(*indent_level) * 12.0);
                    ui.label(RichText::new("•").size(12.5).color(theme.text_muted));
                    ui.label(job);
                });
            } else {
                ui.label(job);
            }
        }
        (WordBlock::Quote { .. }, BlockDiffDetail::Text { old_spans, new_spans }) => {
            let spans = if is_new_side { new_spans } else { old_spans };
            let job = build_word_diff_job(spans, 12.0, false, is_new_side, theme);
            Frame::new().fill(theme.sidebar_bg).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                let body_w = (content_w - 20.0).max(120.0);
                ui.set_width(body_w);
                let r = ui.max_rect();
                ui.painter().rect_filled(Rect::from_min_size(r.min, Vec2::new(3.0, r.height().max(18.0))), CornerRadius::same(2), theme.accent);
                ui.horizontal_top(|ui| {
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((body_w - 10.0).max(100.0));
                        ui.add(egui::Label::new(job).wrap());
                    });
                });
            });
        }
        (WordBlock::Equation { nodes, linear, number }, BlockDiffDetail::Equation(eq)) => {
            let changed = if is_new_side { &eq.new_changed_leaves } else { &eq.old_changed_leaves };
            let annotated = annotate_math_diff_nodes(nodes, changed, is_new_side);
            show_display_equation(ui, &annotated, linear, number.as_deref(), content_w, theme);
        }
        (WordBlock::Chart(chart), BlockDiffDetail::Chart(ch_diff)) => {
            show_chart_with_diff(ui, chart, content_w, theme, Some(ChartDiffOverlay { deltas: &ch_diff.deltas, is_new_side }));
            if is_new_side && !ch_diff.deltas.is_empty() {
                show_chart_delta_strip(ui, ch_diff, theme);
            }
        }
        (WordBlock::Table { rich: Some(tbl), .. }, BlockDiffDetail::Table(tbl_diff)) => {
            let overlay = if is_new_side {
                TableDiffOverlay { row_status: &tbl_diff.new_row_status, cell_status: &tbl_diff.new_cell_status, is_new_side: true }
            } else {
                TableDiffOverlay { row_status: &tbl_diff.old_row_status, cell_status: &tbl_diff.old_cell_status, is_new_side: false }
            };
            show_rich_table_with_diff(ui, idx, tbl, content_w, theme, Some(overlay));
        }
        (WordBlock::Image { .. }, BlockDiffDetail::Image(img_diff)) => {
            show_word_block(ui, idx, block, content_w, state, theme);
            if is_new_side && let Some(pct) = img_diff.changed_pixel_pct {
                let ssim_txt = img_diff.ssim.map_or_else(String::new, |s| format!(" · SSIM {s:.3}"));
                ui.label(RichText::new(format!("Δ {pct:.1}% pixels{ssim_txt}")).size(10.5).monospace().color(theme.text_muted));
            }
        }
        _ => show_word_block(ui, idx, block, content_w, state, theme),
    }
}

fn show_chart_delta_strip(ui: &mut Ui, ch_diff: &ChartVisualDiff, theme: &PreviewTheme) {
    ui.add_space(4.0);
    let mut parts = Vec::new();
    for pt in ch_diff.deltas.iter().take(4) {
        if let (Some(ov), Some(nv), Some(d)) = (pt.old_val, pt.new_val, pt.delta) {
            let sign = if d >= 0.0 { "+" } else { "" };
            parts.push(format!("{} {}: {ov:.1}→{nv:.1} ({sign}{d:.1})", pt.category_name, pt.series_name));
        }
    }
    if ch_diff.deltas.len() > 4 {
        parts.push(format!("+{} more", ch_diff.deltas.len() - 4));
    }
    if !parts.is_empty() {
        ui.label(RichText::new(parts.join("  ·  ")).size(10.5).monospace().color(theme.text_sec));
    }
}

fn build_word_diff_job(spans: &[DiffWordSpan], font_size: f32, bold: bool, is_new_side: bool, theme: &PreviewTheme) -> LayoutJob {
    let mut job = LayoutJob::default();
    let hl_bg = if is_new_side { add_bg(theme) } else { del_bg(theme) };
    let hl_fg = if is_new_side { add_fg(theme) } else { del_fg(theme) };

    for sp in spans {
        let fg = if sp.changed { hl_fg } else { theme.text };
        let fmt = TextFormat {
            font_id: FontId::proportional(if bold { font_size + 0.5 } else { font_size }),
            color: fg,
            background: if sp.changed { hl_bg } else { Color32::TRANSPARENT },
            strikethrough: if sp.changed && !is_new_side { Stroke::new(1.0, hl_fg) } else { Stroke::NONE },
            underline: if sp.changed && is_new_side { Stroke::new(1.0, hl_fg.gamma_multiply(0.75)) } else { Stroke::NONE },
            ..Default::default()
        };
        job.append(&sp.text, 0.0, fmt);
    }
    job
}

pub(crate) fn push_hatched_shapes(rect: Rect, theme: &PreviewTheme, out: &mut Vec<egui::Shape>) {
    let fill = if theme.is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 6) } else { Color32::from_rgb(0xF8, 0xFA, 0xFC) };
    out.push(egui::Shape::rect_filled(rect, 0.0, fill));
    let line_col = if theme.is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 14) } else { Color32::from_rgb(0xE2, 0xE8, 0xF0) };
    let stroke = Stroke::new(1.0, line_col);
    let step = 12.0;
    let h = rect.height();
    let mut x = rect.min.x - h;
    while x < rect.max.x {
        let x0 = x.max(rect.min.x);
        let y0 = rect.min.y + (x0 - x);
        let x1 = (x + h).min(rect.max.x);
        let y1 = rect.min.y + (x1 - x);
        if x1 > x0 && y1 > y0 {
            out.push(egui::Shape::line_segment([Pos2::new(x0, y0), Pos2::new(x1, y1)], stroke));
        }
        x += step;
    }
}

pub(crate) fn summary_chip(ui: &mut Ui, label: &str, fg: Color32, bg: Color32) {
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::monospace(11.0), fg);
    let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 12.0, 22.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(5), bg);
    ui.painter().galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
}

fn category_filter_pill(ui: &mut Ui, label: &str, active: bool, theme: &PreviewTheme) -> bool {
    let fg = if active { Color32::WHITE } else { theme.text_sec };
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(11.0), fg);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 14.0, 22.0), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(r, CornerRadius::same(5), theme.accent);
    } else {
        p.rect_filled(r, CornerRadius::same(5), if resp.hovered() { theme.hover_bg } else { theme.card_bg });
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    }
    p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, fg);
    resp.clicked()
}

pub(crate) fn toggle_pill(ui: &mut Ui, label: &str, active: bool, theme: &PreviewTheme) -> bool {
    let fg = if active { theme.text } else { theme.text_muted };
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(11.0), fg);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 16.0, 24.0), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(r, CornerRadius::same(6), theme.card_bg);
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(6), theme.hover_bg);
    }
    p.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
    resp.clicked()
}

pub(crate) const fn add_fg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0x4A, 0xDE, 0x80) } else { Color32::from_rgb(0x15, 0x80, 0x3D) }
}
pub(crate) const fn add_bg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0x14, 0x45, 0x29) } else { Color32::from_rgb(0xDC, 0xFC, 0xE7) }
}
pub(crate) fn add_tint(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgba_unmultiplied(34, 197, 94, 16) } else { Color32::from_rgb(0xF0, 0xFD, 0xF4) }
}
pub(crate) const fn del_fg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0xF8, 0x71, 0x71) } else { Color32::from_rgb(0xB9, 0x1C, 0x1C) }
}
pub(crate) const fn del_bg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0x4C, 0x1A, 0x1A) } else { Color32::from_rgb(0xFE, 0xE2, 0xE2) }
}
pub(crate) fn del_tint(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgba_unmultiplied(239, 68, 68, 16) } else { Color32::from_rgb(0xFE, 0xF2, 0xF2) }
}
pub(crate) const fn mod_fg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0xFB, 0xBF, 0x24) } else { Color32::from_rgb(0xB4, 0x53, 0x09) }
}
pub(crate) const fn mod_bg(t: &PreviewTheme) -> Color32 {
    if t.is_dark { Color32::from_rgb(0x45, 0x2B, 0x0D) } else { Color32::from_rgb(0xFE, 0xF3, 0xC7) }
}

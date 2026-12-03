//! Virtualized Split & Unified syntax-highlighted Text Diff viewer with inline character emphasis,
//! hunk stepper navigation, and optional Left <-> Right hunk merge controls.

use craft_icons::{LucideIcon, paint_lucide};
use craft_preview::{LineKind, SideBySideRow, TextDiffModel, compute_inline_char_diff};
use craft_preview_ui::{PreviewTheme, highlight_line_job};
use craft_shell_ui::{ChipStyle, CraftPalette, centered_row, paint_hairline, paint_hairline_chip, segmented_toggle};
use craft_syntax::LineHighlighter;
use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, Ui, Vec2,
};

use crate::{DiffUiAction, DiffViewState, preview_theme_from_suite};

/// Configuration flags for [`show_text_diff`].
#[derive(Clone, Copy, Debug)]
pub struct TextDiffViewOptions {
    pub show_toolbar: bool,
    pub allow_merge: bool,
}

impl Default for TextDiffViewOptions {
    fn default() -> Self {
        Self { show_toolbar: true, allow_merge: false }
    }
}

/// Renders a virtualized syntax-highlighted Split or Unified text diff view.
pub fn show_text_diff(
    ui: &mut Ui,
    path: &str,
    model: &TextDiffModel,
    state: &mut DiffViewState,
    options: &TextDiffViewOptions,
    palette: &CraftPalette,
) -> Option<DiffUiAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.0;

    if options.show_toolbar {
        if let Some(a) = show_toolbar(ui, model, state, options.allow_merge, palette) {
            action = Some(a);
        }
        paint_hairline(ui, palette.divider);
    }

    let theme = preview_theme_from_suite(palette);
    if state.split_text_diff {
        show_split_body(ui, path, model, state, &theme, palette);
    } else {
        show_unified_body(ui, path, model, state, &theme, palette);
    }
    action
}

fn show_toolbar(ui: &mut Ui, model: &TextDiffModel, state: &mut DiffViewState, allow_merge: bool, palette: &CraftPalette) -> Option<DiffUiAction> {
    let mut action = None;
    let hunk_count = model.hunk_starts.len();
    if hunk_count > 0 && state.active_hunk >= hunk_count {
        state.active_hunk = 0;
    }

    Frame::new().fill(palette.panel_hdr).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
        centered_row(ui, 26.0, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            let active_idx = usize::from(!state.split_text_diff);
            if let Some(next) = segmented_toggle(ui, "craft_diff_mode", &["Split", "Unified"], active_idx, palette) {
                state.split_text_diff = next == 0;
            }

            let add_txt = format!("+{}", model.added_lines);
            let del_txt = format!("-{}", model.deleted_lines);
            let (ar, _) = ui.allocate_exact_size(Vec2::new((add_txt.len() as f32 * 6.5 + 14.0).max(34.0), 20.0), Sense::hover());
            paint_hairline_chip(
                ui.painter(),
                ar,
                &add_txt,
                ChipStyle { fg: palette.ok, bg: palette.ok_bg, border: palette.ok_border, dot: None, mono: true, font_size: 10.0 },
            );
            let (dr, _) = ui.allocate_exact_size(Vec2::new((del_txt.len() as f32 * 6.5 + 14.0).max(34.0), 20.0), Sense::hover());
            paint_hairline_chip(
                ui.painter(),
                dr,
                &del_txt,
                ChipStyle { fg: palette.err, bg: palette.err_bg, border: palette.err_border, dot: None, mono: true, font_size: 10.0 },
            );

            ui.label(
                RichText::new(format!("{} · {} · {}", model.language, model.encoding_label, model.line_ending))
                    .size(10.5)
                    .monospace()
                    .color(palette.text_muted),
            );

            if hunk_count > 0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if allow_merge {
                        if mini_tool_btn(ui, LucideIcon::ArrowLeft, "Apply Right -> Left", palette) {
                            action = Some(DiffUiAction::ApplyHunk { hunk_index: state.active_hunk, left_to_right: false });
                        }
                        if mini_tool_btn(ui, LucideIcon::ArrowRight, "Apply Left -> Right", palette) {
                            action = Some(DiffUiAction::ApplyHunk { hunk_index: state.active_hunk, left_to_right: true });
                        }
                    }
                    if mini_tool_btn(ui, LucideIcon::ChevronDown, "Next Change", palette) {
                        state.active_hunk = (state.active_hunk + 1) % hunk_count;
                        state.scroll_to_hunk = Some(state.active_hunk);
                    }
                    ui.label(RichText::new(format!("{} / {hunk_count}", state.active_hunk + 1)).size(10.5).monospace().color(palette.text_sec));
                    if mini_tool_btn(ui, LucideIcon::ChevronUp, "Previous Change", palette) {
                        state.active_hunk = if state.active_hunk == 0 { hunk_count - 1 } else { state.active_hunk - 1 };
                        state.scroll_to_hunk = Some(state.active_hunk);
                    }
                });
            }
        });
    });
    action
}

fn mini_tool_btn(ui: &mut Ui, icon: LucideIcon, tip: &str, palette: &CraftPalette) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(r, CornerRadius::same(5), palette.hover);
    }
    paint_lucide(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(13.0)), icon, palette.text_sec);
    resp.on_hover_text(tip).clicked()
}

fn show_split_body(ui: &mut Ui, path: &str, model: &TextDiffModel, state: &mut DiffViewState, theme: &PreviewTheme, palette: &CraftPalette) {
    let row_h = 20.0;
    let total_w = ui.available_width().max(320.0);
    let half_w = (total_w - 1.0) * 0.5;
    let mut scroll = egui::ScrollArea::both().id_salt(("craft_split_diff", path)).auto_shrink([false, false]);
    if let Some(hunk_idx) = state.scroll_to_hunk.take()
        && let Some(&target_row) = model.hunk_starts.get(hunk_idx)
    {
        scroll = scroll.vertical_scroll_offset((target_row as f32 * row_h - 60.0).max(0.0));
    }

    let mut left_hl = LineHighlighter::new(&model.language);
    let mut right_hl = LineHighlighter::new(&model.language);

    scroll.show_rows(ui, row_h, model.side_by_side.len(), |ui, range| {
        for idx in range {
            let row = &model.side_by_side[idx];
            let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());
            let left_r = Rect::from_min_size(rect.min, Vec2::new(half_w, row_h));
            let right_r = Rect::from_min_size(Pos2::new(rect.min.x + half_w + 1.0, rect.min.y), Vec2::new(half_w, row_h));
            ui.painter().line_segment(
                [Pos2::new(left_r.max.x + 0.5, rect.min.y), Pos2::new(left_r.max.x + 0.5, rect.max.y)],
                Stroke::new(1.0, palette.divider),
            );

            let is_paired_mod = row.left_kind == LineKind::Deleted && row.right_kind == LineKind::Added;
            if is_paired_mod {
                let (l_segs, r_segs) = compute_inline_char_diff(&row.left_text, &row.right_text);
                paint_inline_cell(ui, left_r, row.left_line, row.left_kind, &l_segs, palette);
                paint_inline_cell(ui, right_r, row.right_line, row.right_kind, &r_segs, palette);
            } else {
                paint_syntax_cell(ui, left_r, row.left_line, row.left_kind, &row.left_text, &mut left_hl, theme, palette);
                paint_syntax_cell(ui, right_r, row.right_line, row.right_kind, &row.right_text, &mut right_hl, theme, palette);
            }
        }
    });
}

fn show_unified_body(ui: &mut Ui, path: &str, model: &TextDiffModel, state: &mut DiffViewState, theme: &PreviewTheme, palette: &CraftPalette) {
    let row_h = 20.0;
    let total_w = ui.available_width().max(320.0);
    let _ = state.scroll_to_hunk.take();
    let mut hl = LineHighlighter::new(&model.language);

    egui::ScrollArea::both().id_salt(("craft_unified_diff", path)).auto_shrink([false, false]).show_rows(
        ui,
        row_h,
        model.unified.len(),
        |ui, range| {
            for idx in range {
                let row = &model.unified[idx];
                let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::hover());
                let bg = row_bg(row.kind, palette);
                if bg != Color32::TRANSPARENT {
                    ui.painter().rect_filled(rect, 0.0, bg);
                }
                let p = ui.painter();
                let old_s = row.old_line.map(|n| n.to_string()).unwrap_or_default();
                let new_s = row.new_line.map(|n| n.to_string()).unwrap_or_default();
                p.text(Pos2::new(rect.min.x + 36.0, rect.center().y), Align2::RIGHT_CENTER, old_s, FontId::monospace(10.5), palette.text_muted);
                p.text(Pos2::new(rect.min.x + 76.0, rect.center().y), Align2::RIGHT_CENTER, new_s, FontId::monospace(10.5), palette.text_muted);

                let (marker, mcol) = match row.kind {
                    LineKind::Added => ("+", palette.ok),
                    LineKind::Deleted => ("-", palette.err),
                    LineKind::Unchanged | LineKind::Empty => (" ", palette.text_muted),
                };
                p.text(Pos2::new(rect.min.x + 88.0, rect.center().y), Align2::LEFT_CENTER, marker, FontId::monospace(11.5), mcol);

                let code_x = rect.min.x + 104.0;
                let clip = Rect::from_min_max(Pos2::new(code_x, rect.min.y), rect.max);
                let job = highlight_line_job(&row.text, &mut hl, 12.0, theme);
                let galley = ui.painter().layout_job(job);
                ui.painter_at(clip).galley(Pos2::new(code_x, rect.center().y - galley.size().y * 0.5), galley, palette.text);
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_syntax_cell(
    ui: &Ui,
    rect: Rect,
    line_no: Option<usize>,
    kind: LineKind,
    text: &str,
    hl: &mut LineHighlighter,
    theme: &PreviewTheme,
    palette: &CraftPalette,
) {
    let p = ui.painter();
    let bg = row_bg(kind, palette);
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, 0.0, bg);
    }
    let gutter_w = 42.0;
    if let Some(n) = line_no {
        p.text(
            Pos2::new(rect.min.x + gutter_w - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            n.to_string(),
            FontId::monospace(10.5),
            palette.text_muted,
        );
    }
    if kind == LineKind::Empty {
        return;
    }
    let code_x = rect.min.x + gutter_w + 6.0;
    let clip = Rect::from_min_max(Pos2::new(code_x, rect.min.y), rect.max);
    let job = highlight_line_job(text, hl, 12.0, theme);
    let galley = p.layout_job(job);
    ui.painter_at(clip).galley(Pos2::new(code_x, rect.center().y - galley.size().y * 0.5), galley, palette.text);
}

fn paint_inline_cell(ui: &Ui, rect: Rect, line_no: Option<usize>, kind: LineKind, segs: &[craft_preview::InlineSegment], palette: &CraftPalette) {
    let p = ui.painter();
    let bg = row_bg(kind, palette);
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, 0.0, bg);
    }
    let gutter_w = 42.0;
    if let Some(n) = line_no {
        p.text(
            Pos2::new(rect.min.x + gutter_w - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            n.to_string(),
            FontId::monospace(10.5),
            palette.text_muted,
        );
    }
    let emph_bg = match kind {
        LineKind::Added => palette.ok_border,
        LineKind::Deleted => palette.err_border,
        _ => Color32::TRANSPARENT,
    };
    let mut job = LayoutJob::default();
    let font = FontId::monospace(12.0);
    for seg in segs {
        job.append(
            &seg.text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: palette.text,
                background: if seg.emphasized { emph_bg } else { Color32::TRANSPARENT },
                ..Default::default()
            },
        );
    }
    let code_x = rect.min.x + gutter_w + 6.0;
    let clip = Rect::from_min_max(Pos2::new(code_x, rect.min.y), rect.max);
    let galley = p.layout_job(job);
    ui.painter_at(clip).galley(Pos2::new(code_x, rect.center().y - galley.size().y * 0.5), galley, palette.text);
}

fn row_bg(kind: LineKind, palette: &CraftPalette) -> Color32 {
    match kind {
        LineKind::Added => palette.ok_wash,
        LineKind::Deleted => palette.err_wash,
        LineKind::Empty => palette.chip,
        LineKind::Unchanged => Color32::TRANSPARENT,
    }
}

#[allow(dead_code)]
fn _assert_row_type(_: &SideBySideRow) {}

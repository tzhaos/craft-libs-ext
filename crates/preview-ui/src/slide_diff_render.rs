//! Synchronized 16:9 Dual-Pane Visual Structural Diff renderer for PowerPoint (`.pptx`),
//! aligned with FigCraft v4 `V4-S04`: slide strip with M/+/- badges, side-by-side 16:9
//! canvases with crimson/emerald element outlines and live chart `+Δ` badges, and bottom
//! UE5-style Element-Level Semantic Diff Drawer.

use craft_preview::{ChangeKind, ElementDiffStatus, PptxVisualDiff, SlideElementChange, SlideVisualDiff};
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::slide_render::{SlideCanvasDiff, paint_slide_canvas_with_diff};
use crate::word_diff_render::{
    DiffPaneMeta, add_bg, add_fg, add_tint, del_bg, del_fg, del_tint, interact_center_splitter, mod_bg, mod_fg, push_hatched_shapes,
    show_pane_headers, summary_chip,
};
use crate::{PreviewLabels, PreviewTheme, PreviewViewState, segmented_stepper};

/// Renders a synchronized 16:9 dual-pane PowerPoint visual diff with element-level semantic drawer.
pub fn show_pptx_visual_diff(
    ui: &mut Ui,
    diff: &PptxVisualDiff,
    meta: DiffPaneMeta,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    if diff.slides.is_empty() {
        Frame::new().inner_margin(Margin::same(24)).show(ui, |ui| {
            ui.label(RichText::new(labels.empty_document).size(13.0).color(theme.text_muted));
        });
        return;
    }
    if state.active_slide >= diff.slides.len() {
        state.active_slide = 0;
    }

    show_pptx_top_bar(ui, diff, state, theme, labels);

    let slide_diff = &diff.slides[state.active_slide];
    Frame::new().fill(theme.stage_bg).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        egui::ScrollArea::vertical().id_salt("craft_pptx_vdiff_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let avail_w = ui.available_width();
            let sheet_w = (avail_w - 36.0).clamp(620.0, 1280.0);
            let side_pad = ((avail_w - sheet_w) * 0.5).max(12.0);
            let ratio = state.diff_split_ratio.clamp(0.25, 0.75);
            let left_w = ((sheet_w - 1.0) * ratio).clamp(220.0, (sheet_w - 221.0).max(220.0));
            let right_w = (sheet_w - 1.0 - left_w).max(220.0);

            ui.add_space(14.0);
            let card_resp = ui.horizontal(|ui| {
                ui.add_space(side_pad);
                let card_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
                Frame::new()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0, theme.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(sheet_w);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            show_pane_headers(ui, left_w, right_w, meta, theme, labels);
                            show_dual_slide_canvases(ui, slide_diff, left_w, right_w, state, theme);
                        });
                    })
                    .response
            });
            interact_center_splitter(ui, card_resp.inner.rect, left_w, &mut state.diff_split_ratio, theme);

            if !slide_diff.element_changes.is_empty() {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    show_element_diff_drawer(ui, slide_diff, sheet_w, theme, labels);
                });
            }
            ui.add_space(24.0);
        });
    });
}

fn show_pptx_top_bar(ui: &mut Ui, diff: &PptxVisualDiff, state: &mut PreviewViewState, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let changed_slides: Vec<usize> =
        diff.slides.iter().enumerate().filter(|(_, s)| s.status != ElementDiffStatus::Unchanged).map(|(i, _)| i).collect();

    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if diff.added_slides > 0 {
                summary_chip(ui, &format!("+{}", diff.added_slides), add_fg(theme), add_bg(theme));
            }
            if diff.modified_slides > 0 {
                summary_chip(ui, &format!("~{}", diff.modified_slides), mod_fg(theme), mod_bg(theme));
            }
            if diff.removed_slides > 0 {
                summary_chip(ui, &format!("−{}", diff.removed_slides), del_fg(theme), del_bg(theme));
            }

            ui.add_space(4.0);
            for (idx, s) in diff.slides.iter().enumerate() {
                let selected = idx == state.active_slide;
                let badge = match s.status {
                    ElementDiffStatus::Added => Some(("+", add_fg(theme))),
                    ElementDiffStatus::Removed => Some(("−", del_fg(theme))),
                    ElementDiffStatus::Modified => Some(("M", mod_fg(theme))),
                    ElementDiffStatus::Unchanged => None,
                };
                if slide_tab_pill(ui, &format!("{} {}", labels.slide_prefix, s.slide_number), badge, selected, theme) {
                    state.active_slide = idx;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !changed_slides.is_empty() {
                    let pos = changed_slides.iter().position(|&idx| idx == state.active_slide).unwrap_or(0);
                    let step = segmented_stepper(ui, pos + 1, changed_slides.len(), theme);
                    if step != 0 {
                        let len = changed_slides.len();
                        let next = if step > 0 { (pos + 1) % len } else { (pos + len - 1) % len };
                        state.active_slide = changed_slides[next];
                    }
                }
            });
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);
}

fn slide_tab_pill(ui: &mut Ui, label: &str, badge: Option<(&str, Color32)>, selected: bool, theme: &PreviewTheme) -> bool {
    let fg = if selected { theme.text } else { theme.text_muted };
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(11.0), fg);
    let badge_w = if badge.is_some() { 16.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 18.0 + badge_w, 24.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(r, CornerRadius::same(6), theme.sidebar_bg);
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.2, theme.accent), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(6), theme.hover_bg);
    }
    let tx = r.min.x + 9.0;
    p.galley(Pos2::new(tx, (r.center().y - g.size().y * 0.5).round()), g.clone(), fg);
    if let Some((b_txt, b_col)) = badge {
        let bg = p.layout_no_wrap(b_txt.to_owned(), FontId::monospace(10.5), b_col);
        p.galley(Pos2::new(tx + g.size().x + 6.0, (r.center().y - bg.size().y * 0.5).round()), bg, b_col);
    }
    resp.clicked()
}

fn show_dual_slide_canvases(
    ui: &mut Ui,
    slide_diff: &SlideVisualDiff,
    left_w: f32,
    right_w: f32,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
) {
    let pad = 16.0;
    let left_canvas_w = (left_w - pad * 2.0).max(180.0);
    let right_canvas_w = (right_w - pad * 2.0).max(180.0);
    let ref_slide = slide_diff.new_slide.as_ref().or(slide_diff.old_slide.as_ref());
    let aspect = ref_slide.map_or(9.0 / 16.0, |s| (s.height_pt / s.width_pt.max(1.0)).clamp(0.48, 0.8));
    let left_canvas_h = left_canvas_w * aspect;
    let right_canvas_h = right_canvas_w * aspect;
    let canvas_h = left_canvas_h.max(right_canvas_h);
    let total_h = canvas_h + pad * 2.0;
    let total_w = left_w + right_w + 1.0;

    let (row_r, resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let left_pane = Rect::from_min_size(row_r.min, Vec2::new(left_w, total_h));
    let right_pane = Rect::from_min_size(Pos2::new(row_r.min.x + left_w + 1.0, row_r.min.y), Vec2::new(right_w, total_h));
    let p = ui.painter();

    // Subtle pane background tints for modified / added / removed slides
    match slide_diff.status {
        ElementDiffStatus::Modified => {
            p.rect_filled(left_pane, 0.0, del_tint(theme));
            p.rect_filled(right_pane, 0.0, add_tint(theme));
        }
        ElementDiffStatus::Added => {
            p.rect_filled(right_pane, 0.0, add_tint(theme));
        }
        ElementDiffStatus::Removed => {
            p.rect_filled(left_pane, 0.0, del_tint(theme));
        }
        ElementDiffStatus::Unchanged => {}
    }

    let left_y = left_pane.center().y - left_canvas_h * 0.5;
    let right_y = right_pane.center().y - right_canvas_h * 0.5;
    let left_canvas = Rect::from_min_size(Pos2::new(left_pane.min.x + pad, left_y), Vec2::new(left_canvas_w, left_canvas_h));
    let right_canvas = Rect::from_min_size(Pos2::new(right_pane.min.x + pad, right_y), Vec2::new(right_canvas_w, right_canvas_h));

    if let Some(old_s) = &slide_diff.old_slide {
        let ov = SlideCanvasDiff { elem_status: &slide_diff.old_elem_status, chart_diffs: &slide_diff.chart_diffs, is_new_side: false };
        paint_slide_canvas_with_diff(ui, old_s, left_canvas, resp.hover_pos(), state, theme, Some(ov));
    } else {
        paint_hatched_slide_placeholder(ui, left_canvas, "Slide Added in Working", theme);
    }

    if let Some(new_s) = &slide_diff.new_slide {
        let ov = SlideCanvasDiff { elem_status: &slide_diff.new_elem_status, chart_diffs: &slide_diff.chart_diffs, is_new_side: true };
        paint_slide_canvas_with_diff(ui, new_s, right_canvas, resp.hover_pos(), state, theme, Some(ov));
    } else {
        paint_hatched_slide_placeholder(ui, right_canvas, "Slide Removed in Working", theme);
    }

    let mid_x = row_r.min.x + left_w;
    p.line_segment([Pos2::new(mid_x, row_r.min.y), Pos2::new(mid_x, row_r.max.y)], Stroke::new(1.0, theme.divider));
}

fn paint_hatched_slide_placeholder(ui: &Ui, rect: Rect, label: &str, theme: &PreviewTheme) {
    let mut shapes = Vec::new();
    push_hatched_shapes(rect, theme, &mut shapes);
    ui.painter().add(egui::Shape::Vec(shapes));
    ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(12.0), theme.text_muted);
    ui.painter().galley(Pos2::new(rect.center().x - g.size().x * 0.5, rect.center().y - g.size().y * 0.5), g, theme.text_muted);
}

fn show_element_diff_drawer(ui: &mut Ui, slide_diff: &SlideVisualDiff, width: f32, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    let card_bg = if theme.is_dark { theme.card_bg } else { Color32::WHITE };
    Frame::new().fill(card_bg).stroke(Stroke::new(1.0, theme.border)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(0)).show(
        ui,
        |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new()
                    .fill(theme.sidebar_bg)
                    .corner_radius(CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 })
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_width((width - 28.0).max(160.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(labels.element_changes_title).size(11.5).strong().color(theme.text));
                            ui.add_space(6.0);
                            summary_chip(ui, &format!("{}", slide_diff.element_changes.len()), theme.accent, theme.accent.gamma_multiply(0.14));
                        });
                    });
                let (d, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
                ui.painter().rect_filled(d, 0.0, theme.divider);

                Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width((width - 28.0).max(160.0));
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for ch in &slide_diff.element_changes {
                        show_element_change_row(ui, ch, theme);
                    }
                });
            });
        },
    );
}

fn show_element_change_row(ui: &mut Ui, ch: &SlideElementChange, theme: &PreviewTheme) {
    let dot_col = match ch.kind {
        ChangeKind::Added => add_fg(theme),
        ChangeKind::Removed => del_fg(theme),
        ChangeKind::Modified => mod_fg(theme),
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
        // Linear/Xcode-style neutral hairline tag with a refined semantic indicator dot
        let clean_lbl = ch.element_label.trim_start_matches(['+', '~', '−', ' ']);
        let g = ui.painter().layout_no_wrap(clean_lbl.to_owned(), FontId::monospace(10.5), theme.text_sec);
        let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 22.0, 21.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(5), theme.sidebar_bg);
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
        p.circle_filled(Pos2::new(r.min.x + 8.5, r.center().y), 3.0, dot_col);
        p.galley(Pos2::new(r.min.x + 15.0, (r.center().y - g.size().y * 0.5).round()), g, theme.text_sec);

        if !ch.old_summary.is_empty() && !ch.new_summary.is_empty() {
            ui.label(RichText::new(&ch.old_summary).size(11.5).color(del_fg(theme)).strikethrough());
            ui.label(RichText::new("→").size(11.5).color(theme.text_muted));
            ui.label(RichText::new(&ch.new_summary).size(11.5).color(add_fg(theme)));
        } else if !ch.new_summary.is_empty() {
            ui.label(RichText::new(&ch.new_summary).size(11.5).color(add_fg(theme)));
        } else if !ch.old_summary.is_empty() {
            ui.label(RichText::new(&ch.old_summary).size(11.5).color(del_fg(theme)).strikethrough());
        }
    });
}

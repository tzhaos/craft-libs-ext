//! 16:9 visual PowerPoint slide canvas renderer with slide strip navigation,
//! positioned shapes, styled text, embedded images, tables, live vector charts, and speaker notes.

use std::collections::BTreeMap;

use craft_preview::{ChartVisualDiff, ElementDiffStatus, PresentationSlide, SlideElement, SlideParagraph, TextAlign};
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::chart_render::{ChartDiffOverlay, paint_chart_in_rect_with_diff};
use crate::{PreviewLabels, PreviewTheme, PreviewViewState};

/// Optional per-element visual diff overlay for side-by-side 16:9 slide comparison.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlideCanvasDiff<'a> {
    pub elem_status: &'a [ElementDiffStatus],
    pub chart_diffs: &'a BTreeMap<usize, ChartVisualDiff>,
    pub is_new_side: bool,
}

/// Renders a presentation deck with a top slide selector strip and a proportional 16:9 slide stage.
#[allow(clippy::too_many_arguments)]
pub fn show_presentation_reader(
    ui: &mut Ui,
    title: Option<&str>,
    slides: &[PresentationSlide],
    total_slides: usize,
    truncated: bool,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    if slides.is_empty() {
        Frame::new().inner_margin(Margin::same(24)).show(ui, |ui| {
            ui.label(RichText::new(labels.empty_document).size(13.0).color(theme.text_muted));
        });
        return;
    }
    if state.active_slide >= slides.len() {
        state.active_slide = 0;
    }

    // Compact slide selector bar
    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if let Some(t) = title {
                ui.label(RichText::new(t).size(11.5).strong().color(theme.text));
                ui.add_space(4.0);
            }
            for (idx, s) in slides.iter().enumerate() {
                let selected = idx == state.active_slide;
                let label = format!("{} {}", labels.slide_prefix, s.index);
                let fg = if selected { theme.text } else { theme.text_muted };
                let g = ui.painter().layout_no_wrap(label, FontId::proportional(11.0), fg);
                let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 18.0, 22.0), Sense::click());
                let p = ui.painter();
                if selected {
                    p.rect_filled(r, CornerRadius::same(5), theme.card_bg);
                    p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, theme.accent), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_filled(r, CornerRadius::same(5), theme.hover_bg);
                }
                p.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
                if resp.clicked() {
                    state.active_slide = idx;
                }
            }
            ui.label(RichText::new(format!("({} / {total_slides})", state.active_slide + 1)).size(11.0).monospace().color(theme.text_muted));
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);

    let slide = &slides[state.active_slide];
    egui::ScrollArea::vertical().id_salt("craft_pptx_canvas_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let canvas_w = (avail_w - 48.0).clamp(360.0, 880.0);
        let aspect = (slide.height_pt / slide.width_pt.max(1.0)).clamp(0.45, 0.9);
        let canvas_h = canvas_w * aspect;
        let side_pad = ((avail_w - canvas_w) * 0.5).max(16.0);

        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(side_pad);
            let (canvas_r, resp) = ui.allocate_exact_size(Vec2::new(canvas_w, canvas_h), Sense::hover());
            paint_slide_canvas(ui, slide, canvas_r, resp.hover_pos(), state, theme);
        });

        if !slide.notes.is_empty() {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                Frame::new()
                    .fill(theme.card_bg)
                    .stroke(Stroke::new(1.0, theme.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width((canvas_w - 28.0).max(240.0));
                        ui.label(RichText::new(&slide.notes).size(11.5).color(theme.text_sec));
                    });
            });
        }

        if truncated {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.label(RichText::new(labels.truncated_document).size(11.5).color(theme.text_muted));
            });
        }
        ui.add_space(24.0);
    });
}

fn paint_slide_canvas(ui: &Ui, slide: &PresentationSlide, rect: Rect, hover: Option<Pos2>, state: &mut PreviewViewState, theme: &PreviewTheme) {
    paint_slide_canvas_with_diff(ui, slide, rect, hover, state, theme, None);
}

pub(crate) fn paint_slide_canvas_with_diff(
    ui: &Ui,
    slide: &PresentationSlide,
    rect: Rect,
    hover: Option<Pos2>,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    diff: Option<SlideCanvasDiff<'_>>,
) {
    let p = ui.painter();
    let slide_bg = slide.background.map_or(Color32::WHITE, |[r, g, b]| Color32::from_rgb(r, g, b));
    let bg_is_dark = (0.299 * f32::from(slide_bg.r()) + 0.587 * f32::from(slide_bg.g()) + 0.114 * f32::from(slide_bg.b())) < 110.0;
    let default_ink = if bg_is_dark { Color32::from_rgb(0xF8, 0xFA, 0xFC) } else { Color32::from_rgb(0x18, 0x18, 0x1B) };

    p.rect_filled(rect, CornerRadius::same(6), slide_bg);
    let sx = rect.width() / slide.width_pt.max(1.0);
    let sy = rect.height() / slide.height_pt.max(1.0);

    for (e_idx, elem) in slide.elements.iter().enumerate() {
        let elem_rect = match elem {
            SlideElement::Shape { rect: r, fill, stroke, stroke_width, rounded, paragraphs } => {
                let sr = map_slide_rect(rect.min, *r, sx, sy);
                let cr = if *rounded { CornerRadius::same(8) } else { CornerRadius::same(2) };
                if let Some([r0, g0, b0, a0]) = fill {
                    p.rect_filled(sr, cr, Color32::from_rgba_unmultiplied(*r0, *g0, *b0, *a0));
                }
                if let Some([r0, g0, b0]) = stroke {
                    p.rect_stroke(sr, cr, Stroke::new((*stroke_width * sx).max(0.9), Color32::from_rgb(*r0, *g0, *b0)), egui::StrokeKind::Inside);
                }
                paint_slide_paragraphs(ui, sr, paragraphs, sx, default_ink);
                sr
            }
            SlideElement::Image { rect: r, bitmap } => {
                let sr = map_slide_rect(rect.min, *r, sx, sy);
                let key = format!("pptx_s{}_img{}_{}x{}", slide.index, e_idx, bitmap.width, bitmap.height);
                let tex = state.cached_texture(ui.ctx(), &key, bitmap);
                p.image(tex.id(), sr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                sr
            }
            SlideElement::Chart { rect: r, chart } => {
                let sr = map_slide_rect(rect.min, *r, sx, sy);
                let chart_overlay =
                    diff.and_then(|d| d.chart_diffs.get(&e_idx).map(|cd| ChartDiffOverlay { deltas: &cd.deltas, is_new_side: d.is_new_side }));
                paint_chart_in_rect_with_diff(ui, chart, sr, hover, theme, chart_overlay);
                sr
            }
            SlideElement::Table { rect: r, table } => {
                let sr = map_slide_rect(rect.min, *r, sx, sy);
                paint_slide_table(ui, sr, table, default_ink, theme);
                sr
            }
        };

        if let Some(d) = diff
            && let Some(&status) = d.elem_status.get(e_idx)
            && status != ElementDiffStatus::Unchanged
        {
            paint_slide_element_diff_outline(p, elem_rect, status, d.is_new_side);
        }
    }

    p.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
}

fn paint_slide_element_diff_outline(p: &egui::Painter, r: Rect, status: ElementDiffStatus, is_new_side: bool) {
    let (stroke_col, badge_bg, badge_txt) = match (status, is_new_side) {
        (ElementDiffStatus::Added, _) => (Color32::from_rgb(0x29, 0x7E, 0x56), Color32::from_rgb(0x29, 0x7E, 0x56), "+"),
        (ElementDiffStatus::Removed, _) => (Color32::from_rgb(0xBC, 0x46, 0x49), Color32::from_rgb(0xBC, 0x46, 0x49), "−"),
        (ElementDiffStatus::Modified, true) => (Color32::from_rgb(0x29, 0x7E, 0x56), Color32::from_rgb(0x29, 0x7E, 0x56), "~"),
        (ElementDiffStatus::Modified, false) => (Color32::from_rgb(0xBC, 0x46, 0x49), Color32::from_rgb(0xBC, 0x46, 0x49), "~"),
        (ElementDiffStatus::Unchanged, _) => return,
    };
    let expanded = r.expand(1.5);
    p.rect_stroke(expanded, CornerRadius::same(4), Stroke::new(1.25, stroke_col), egui::StrokeKind::Outside);
    let badge_r = Rect::from_min_size(Pos2::new(expanded.max.x - 15.0, expanded.min.y - 6.5), Vec2::new(15.0, 13.0));
    p.rect_filled(badge_r, CornerRadius::same(3), badge_bg);
    let g = p.layout_no_wrap(badge_txt.to_owned(), FontId::monospace(9.0), Color32::WHITE);
    p.galley(Pos2::new((badge_r.center().x - g.size().x * 0.5).round(), (badge_r.center().y - g.size().y * 0.5).round()), g, Color32::WHITE);
}

fn map_slide_rect(origin: Pos2, r: [f32; 4], sx: f32, sy: f32) -> Rect {
    Rect::from_min_size(Pos2::new(origin.x + r[0] * sx, origin.y + r[1] * sy), Vec2::new((r[2] * sx).max(4.0), (r[3] * sy).max(4.0)))
}

fn paint_slide_paragraphs(ui: &Ui, rect: Rect, paragraphs: &[SlideParagraph], scale: f32, default_ink: Color32) {
    if paragraphs.is_empty() {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    let pad_x = (14.0 * scale).clamp(8.0, 20.0);
    let pad_y = (10.0 * scale).clamp(6.0, 16.0);
    let max_w = (rect.width() - pad_x * 2.0).max(24.0);

    let mut laid = Vec::with_capacity(paragraphs.len());
    let mut total_h = 0.0f32;
    for (i, para) in paragraphs.iter().enumerate() {
        let sz = (para.font_size * scale).clamp(9.0, 34.0);
        let col = para.color.map_or(default_ink, |[r, g, b]| Color32::from_rgb(r, g, b));
        let txt = if para.bullet { format!("• {}", para.text) } else { para.text.clone() };
        let g = p.layout(txt, FontId::proportional(sz), col, max_w);
        let gap = if i + 1 < paragraphs.len() { (sz * 0.42).max(5.0) } else { 0.0 };
        total_h += g.size().y + gap;
        laid.push((para, g, col, gap));
    }

    // Vertically center single-paragraph banners/headers; keep multi-paragraph body cards top-aligned with clean padding.
    let mut y = if paragraphs.len() == 1 && total_h + pad_y * 2.0 < rect.height() { rect.center().y - total_h * 0.5 } else { rect.min.y + pad_y };

    for (para, g, col, gap) in laid {
        if y > rect.max.y - 4.0 {
            break;
        }
        let tx = match para.align {
            TextAlign::Center => rect.center().x - g.size().x * 0.5,
            TextAlign::Right => rect.max.x - pad_x - g.size().x,
            TextAlign::Left | TextAlign::Justify => rect.min.x + pad_x,
        };
        p.galley(Pos2::new(tx, y), g.clone(), col);
        if para.bold {
            p.galley(Pos2::new(tx + 0.45, y), g.clone(), col);
        }
        y += g.size().y + gap;
    }
}

fn paint_slide_table(ui: &Ui, rect: Rect, table: &craft_preview::RichTable, ink: Color32, theme: &PreviewTheme) {
    let rows = table.rows.len();
    let cols = table.grid_weights.len();
    if rows == 0 || cols == 0 {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    let rh = (rect.height() / rows as f32).max(16.0);
    let mut y = rect.min.y;
    for (ri, row) in table.rows.iter().enumerate() {
        let mut x = rect.min.x;
        for (ci, cell) in row.iter().enumerate() {
            let cw = table.grid_weights.get(ci).copied().unwrap_or(1.0 / cols as f32) * rect.width();
            let cr = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw, rh));
            if ri == 0 {
                p.rect_filled(cr, 0.0, theme.accent.gamma_multiply(0.16));
            }
            p.rect_stroke(cr, 0.0, Stroke::new(0.8, theme.border), egui::StrokeKind::Inside);
            let g = p.layout(cell.text.clone(), FontId::proportional(10.0), ink, (cw - 8.0).max(12.0));
            p.galley(Pos2::new(cr.min.x + 4.0, cr.center().y - g.size().y * 0.5), g, ink);
            x += cw;
        }
        y += rh;
    }
}

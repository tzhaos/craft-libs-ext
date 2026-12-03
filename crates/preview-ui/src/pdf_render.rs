//! Zoomable, lazy-loading PDF viewer with optional dual-version visual diff
//! (Working | Side-by-Side | Swipe | Pixel Diff Heatmap) when baseline PDF pages exist.

use std::sync::Arc;

use craft_preview::{PdfPagePreview, RgbaBitmap, build_image_diff, render_pdf_page_on_demand};
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Ui, Vec2};

use crate::{PreviewLabels, PreviewTheme, PreviewViewState, nav_chip, upload_bitmap};

/// Visual comparison mode when a modified PDF has both baseline and working versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PdfCompareMode {
    #[default]
    Working,
    SideBySide,
    Swipe,
    PixelDiff,
}

/// Renders a zoomable, on-demand-paginated PDF viewer with optional visual diff controls.
#[allow(clippy::too_many_arguments)]
pub fn show_pdf_reader(
    ui: &mut Ui,
    path: &str,
    page_count: usize,
    rendered_pages: &[PdfPagePreview],
    raw_pdf: Option<&Arc<Vec<u8>>>,
    baseline_pages: &[PdfPagePreview],
    baseline_raw_pdf: Option<&Arc<Vec<u8>>>,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    let key = format!("pdf:{path}:{page_count}:{}:{}", rendered_pages.len(), baseline_pages.len());
    if state.pdf_tex_key != key {
        state.pdf_tex_key = key;
        state.pdf_page_textures.clear();
        state.pdf_base_textures.clear();
        state.pdf_diff_textures.clear();
        state.active_pdf_page = 0;
        if state.pdf_zoom <= 0.1 {
            state.pdf_zoom = 1.0;
        }
        for p in rendered_pages {
            let tex = upload_bitmap(ui.ctx(), &format!("craft_pdf_cur_{}", p.page_index), &p.bitmap);
            state.pdf_page_textures.insert(p.page_index, (tex, p.bitmap.clone()));
        }
        for p in baseline_pages {
            let tex = upload_bitmap(ui.ctx(), &format!("craft_pdf_old_{}", p.page_index), &p.bitmap);
            state.pdf_base_textures.insert(p.page_index, (tex, p.bitmap.clone()));
        }
    }

    let max_nav_pages = if raw_pdf.is_some() { page_count } else { rendered_pages.len().max(1) };
    if state.active_pdf_page >= max_nav_pages {
        state.active_pdf_page = max_nav_pages.saturating_sub(1);
    }

    // Lazy-render current page on demand if user navigated past initial eager pages!
    let cur_idx = state.active_pdf_page;
    if !state.pdf_page_textures.contains_key(&cur_idx)
        && let Some(bytes) = raw_pdf
        && let Ok(preview) = render_pdf_page_on_demand(bytes, cur_idx, 1200.0)
    {
        let tex = upload_bitmap(ui.ctx(), &format!("craft_pdf_cur_{cur_idx}"), &preview.bitmap);
        state.pdf_page_textures.insert(cur_idx, (tex, preview.bitmap));
    }

    let has_baseline = !baseline_pages.is_empty() || baseline_raw_pdf.is_some();
    if has_baseline
        && !state.pdf_base_textures.contains_key(&cur_idx)
        && let Some(bytes) = baseline_raw_pdf
        && let Ok(preview) = render_pdf_page_on_demand(bytes, cur_idx, 1200.0)
    {
        let tex = upload_bitmap(ui.ctx(), &format!("craft_pdf_old_{cur_idx}"), &preview.bitmap);
        state.pdf_base_textures.insert(cur_idx, (tex, preview.bitmap));
    }

    if !has_baseline {
        state.pdf_compare_mode = PdfCompareMode::Working;
    }

    // Top PDF toolbar: Page Nav + Zoom Controls + Optional Visual Diff Modes
    show_pdf_toolbar(ui, page_count, max_nav_pages, has_baseline, state, theme, labels);

    let Some((cur_tex, cur_bmp)) = state.pdf_page_textures.get(&cur_idx).cloned() else {
        return;
    };

    match state.pdf_compare_mode {
        PdfCompareMode::Working => show_single_pdf_page(ui, &cur_tex, state.pdf_zoom, theme),
        PdfCompareMode::SideBySide => {
            let old_tex = state.pdf_base_textures.get(&cur_idx).map(|(t, _)| t.clone());
            show_pdf_side_by_side(ui, old_tex.as_ref(), &cur_tex, state.pdf_zoom, theme);
        }
        PdfCompareMode::Swipe => {
            let old_tex = state.pdf_base_textures.get(&cur_idx).map(|(t, _)| t.clone());
            show_pdf_swipe(ui, old_tex.as_ref(), &cur_tex, &mut state.pdf_swipe_ratio, state.pdf_zoom, theme);
        }
        PdfCompareMode::PixelDiff => {
            if !state.pdf_diff_textures.contains_key(&cur_idx)
                && let Some((_, old_bmp)) = state.pdf_base_textures.get(&cur_idx)
            {
                let diff = build_image_diff(Some(old_bmp.clone()), Some(cur_bmp));
                if let Some(hm) = diff.heatmap {
                    let tex = upload_bitmap(ui.ctx(), &format!("craft_pdf_hm_{cur_idx}"), &hm);
                    state.pdf_diff_textures.insert(cur_idx, tex);
                }
            }
            let diff_tex = state.pdf_diff_textures.get(&cur_idx).unwrap_or(&cur_tex);
            show_single_pdf_page(ui, diff_tex, state.pdf_zoom, theme);
        }
    }
}

fn show_pdf_toolbar(
    ui: &mut Ui,
    page_count: usize,
    max_nav_pages: usize,
    has_baseline: bool,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if max_nav_pages > 1 {
                if nav_chip(ui, "<", theme) && state.active_pdf_page > 0 {
                    state.active_pdf_page -= 1;
                }
                ui.label(RichText::new(format!("{} / {page_count}", state.active_pdf_page + 1)).size(11.5).monospace().color(theme.text));
                if nav_chip(ui, ">", theme) && state.active_pdf_page + 1 < max_nav_pages {
                    state.active_pdf_page += 1;
                }
                if page_count > max_nav_pages {
                    ui.label(RichText::new(format!("{} {max_nav_pages}", labels.showing_pages_prefix)).size(11.0).color(theme.text_muted));
                }
                ui.add_space(10.0);
            }

            if nav_chip(ui, "-", theme) {
                state.pdf_zoom = (state.pdf_zoom - 0.25).clamp(0.5, 2.5);
            }
            ui.label(RichText::new(format!("{:.0}%", state.pdf_zoom * 100.0)).size(11.0).monospace().color(theme.text_sec));
            if nav_chip(ui, "+", theme) {
                state.pdf_zoom = (state.pdf_zoom + 0.25).clamp(0.5, 2.5);
            }
            if mode_pill(ui, "Fit", (state.pdf_zoom - 1.0).abs() < 0.01, theme) {
                state.pdf_zoom = 1.0;
            }

            if has_baseline {
                ui.add_space(10.0);
                for (mode, label) in [
                    (PdfCompareMode::Working, "Current"),
                    (PdfCompareMode::SideBySide, "Side-by-Side"),
                    (PdfCompareMode::Swipe, "Swipe"),
                    (PdfCompareMode::PixelDiff, "Pixel Diff"),
                ] {
                    if mode_pill(ui, label, state.pdf_compare_mode == mode, theme) {
                        state.pdf_compare_mode = mode;
                    }
                }
            }
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);
}

fn mode_pill(ui: &mut Ui, label: &str, active: bool, theme: &PreviewTheme) -> bool {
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

fn show_single_pdf_page(ui: &mut Ui, tex: &TextureHandle, zoom: f32, theme: &PreviewTheme) {
    egui::ScrollArea::both().id_salt("craft_pdf_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let tex_sz = tex.size_vec2();
        let base_w = (avail_w - 56.0).clamp(320.0, 920.0);
        let scale = (base_w / tex_sz.x.max(1.0)).min(1.5) * zoom;
        let draw_sz = tex_sz * scale;
        let pad_x = ((avail_w - draw_sz.x) * 0.5).max(16.0);

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(pad_x);
            let (r, _) = ui.allocate_exact_size(draw_sz, Sense::hover());
            paint_pdf_sheet(ui, tex, r, theme);
        });
        ui.add_space(28.0);
    });
}

fn show_pdf_side_by_side(ui: &mut Ui, old_tex: Option<&TextureHandle>, new_tex: &TextureHandle, zoom: f32, theme: &PreviewTheme) {
    egui::ScrollArea::both().id_salt("craft_pdf_sbs_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let col_w = ((avail_w - 64.0) * 0.5).clamp(240.0, 620.0) * zoom;
        ui.add_space(16.0);
        ui.horizontal_top(|ui| {
            ui.add_space(20.0);
            if let Some(ot) = old_tex {
                let sz = ot.size_vec2() * (col_w / ot.size_vec2().x.max(1.0));
                let (r, _) = ui.allocate_exact_size(sz, Sense::hover());
                paint_pdf_sheet(ui, ot, r, theme);
            }
            ui.add_space(16.0);
            let sz = new_tex.size_vec2() * (col_w / new_tex.size_vec2().x.max(1.0));
            let (r, _) = ui.allocate_exact_size(sz, Sense::hover());
            paint_pdf_sheet(ui, new_tex, r, theme);
        });
        ui.add_space(24.0);
    });
}

fn show_pdf_swipe(ui: &mut Ui, old_tex: Option<&TextureHandle>, new_tex: &TextureHandle, ratio: &mut f32, zoom: f32, theme: &PreviewTheme) {
    let Some(ot) = old_tex else {
        show_single_pdf_page(ui, new_tex, zoom, theme);
        return;
    };
    egui::ScrollArea::both().id_salt("craft_pdf_swipe_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let tex_sz = new_tex.size_vec2();
        let base_w = (avail_w - 56.0).clamp(320.0, 920.0);
        let draw_sz = tex_sz * ((base_w / tex_sz.x.max(1.0)).min(1.5) * zoom);
        let pad_x = ((avail_w - draw_sz.x) * 0.5).max(16.0);

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(pad_x);
            let (r, resp) = ui.allocate_exact_size(draw_sz, Sense::click_and_drag());
            if (resp.dragged() || resp.clicked())
                && let Some(pos) = resp.interact_pointer_pos()
            {
                *ratio = ((pos.x - r.min.x) / r.width().max(1.0)).clamp(0.05, 0.95);
            }
            let split_x = r.min.x + r.width() * (*ratio).clamp(0.05, 0.95);
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(4), Color32::WHITE);
            p.image(new_tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            let left_clip = Rect::from_min_max(r.min, Pos2::new(split_x, r.max.y));
            p.with_clip_rect(left_clip).image(ot.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            p.line_segment([Pos2::new(split_x, r.min.y), Pos2::new(split_x, r.max.y)], Stroke::new(2.0, theme.accent));
            p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
        });
        ui.add_space(28.0);
    });
}

fn paint_pdf_sheet(ui: &Ui, tex: &TextureHandle, r: Rect, theme: &PreviewTheme) {
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(4), Color32::WHITE);
    p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
}

#[allow(dead_code)]
fn _touch_bmp(_: &RgbaBitmap) {}

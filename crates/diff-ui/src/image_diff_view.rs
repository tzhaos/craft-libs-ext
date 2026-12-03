//! 4-Mode optical image comparison viewer (Side-by-Side, Swipe, Onion-skin, Pixel Difference Heatmap)
//! with PSNR / SSIM metrics strip.

use craft_preview::{ImageDiffMode, ImageDiffModel};
use craft_shell_ui::{CraftPalette, centered_row, paint_hairline, segmented_toggle};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Ui, Vec2};

use crate::{DiffViewState, upload_bitmap};

/// Renders a 4-mode optical image comparison (or single-image preview when only one side is present).
pub fn show_image_diff(ui: &mut Ui, path: &str, model: &ImageDiffModel, state: &mut DiffViewState, palette: &CraftPalette) {
    ensure_textures(ui.ctx(), path, model, state);
    ui.spacing_mut().item_spacing.y = 0.0;

    let has_both = state.old_tex.is_some() && state.new_tex.is_some();
    if has_both {
        Frame::new().fill(palette.panel_hdr).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
            centered_row(ui, 26.0, |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let active_idx = match state.image_mode {
                    ImageDiffMode::SideBySide => 0,
                    ImageDiffMode::Swipe => 1,
                    ImageDiffMode::OnionSkin => 2,
                    ImageDiffMode::PixelDiff => 3,
                };
                if let Some(next) = segmented_toggle(ui, "craft_img_diff_mode", &["Side-by-Side", "Swipe", "Onion", "Diff"], active_idx, palette) {
                    state.image_mode = match next {
                        0 => ImageDiffMode::SideBySide,
                        1 => ImageDiffMode::Swipe,
                        2 => ImageDiffMode::OnionSkin,
                        _ => ImageDiffMode::PixelDiff,
                    };
                }
                if state.image_mode == ImageDiffMode::OnionSkin {
                    ui.add(egui::Slider::new(&mut state.onion_alpha, 0.0..=1.0).text("Opacity"));
                }
            });
        });
        paint_hairline(ui, palette.divider);
    }

    // Metrics strip
    if let Some(m) = &model.metrics {
        Frame::new().fill(palette.panel_hdr).inner_margin(Margin::symmetric(12, 4)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let psnr_s = match m.psnr_db {
                    Some(v) if v.is_finite() => format!("{v:.2} dB"),
                    _ => "∞ dB".to_owned(),
                };
                ui.label(RichText::new(format!("PSNR: {psnr_s}")).size(11.0).monospace().color(palette.text_sec));
                ui.label(RichText::new(format!("SSIM: {:.4}", m.ssim)).size(11.0).monospace().color(palette.text_sec));
                ui.label(
                    RichText::new(format!("Changed: {:.2}% (Δ {:.1})", m.changed_pixel_pct, m.mean_abs_delta))
                        .size(11.0)
                        .monospace()
                        .color(if m.changed_pixel_pct > 0.0 { palette.warn } else { palette.ok }),
                );
                if let Some(fmt) = &model.format_label {
                    ui.label(RichText::new(fmt).size(10.5).monospace().color(palette.text_muted));
                }
            });
        });
        paint_hairline(ui, palette.divider);
    }

    let avail = ui.available_size();
    let stage_size = Vec2::new(avail.x.max(200.0), avail.y.max(180.0));
    let (stage_rect, resp) = ui.allocate_exact_size(stage_size, Sense::click_and_drag());
    ui.painter().rect_filled(stage_rect, 0.0, palette.optical_bg);

    match (&state.old_tex, &state.new_tex) {
        (Some(old_t), Some(new_t)) => match state.image_mode {
            ImageDiffMode::SideBySide => paint_side_by_side(ui, stage_rect, old_t, new_t, palette),
            ImageDiffMode::Swipe => paint_swipe(ui, stage_rect, &resp, old_t, new_t, &mut state.swipe_ratio, palette),
            ImageDiffMode::OnionSkin => paint_onion(ui, stage_rect, old_t, new_t, state.onion_alpha),
            ImageDiffMode::PixelDiff => {
                if let Some(heat_t) = &state.heat_tex {
                    paint_fitted(ui, stage_rect, heat_t, 1.0);
                }
            }
        },
        (None, Some(tex)) | (Some(tex), None) => paint_fitted(ui, stage_rect, tex, 1.0),
        (None, None) => {
            ui.painter().text(stage_rect.center(), Align2::CENTER_CENTER, "No decoded image", FontId::proportional(12.5), palette.text_muted);
        }
    }
}

fn ensure_textures(ctx: &egui::Context, path: &str, model: &ImageDiffModel, state: &mut DiffViewState) {
    let key = format!(
        "{path}:{}:{}:{}",
        model.old_image.as_ref().map_or(0, |b| b.rgba.len()),
        model.new_image.as_ref().map_or(0, |b| b.rgba.len()),
        model.heatmap.as_ref().map_or(0, |b| b.rgba.len())
    );
    if state.image_tex_key == key {
        return;
    }
    state.image_tex_key = key;
    state.old_tex = model.old_image.as_ref().map(|b| upload_bitmap(ctx, "craft_diff_old_img", b));
    state.new_tex = model.new_image.as_ref().map(|b| upload_bitmap(ctx, "craft_diff_new_img", b));
    state.heat_tex = model.heatmap.as_ref().map(|b| upload_bitmap(ctx, "craft_diff_heat_img", b));
}

fn fit_rect(stage: Rect, tex_size: Vec2, pad: f32) -> Rect {
    let avail = Vec2::new((stage.width() - pad * 2.0).max(16.0), (stage.height() - pad * 2.0).max(16.0));
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 {
        return Rect::from_center_size(stage.center(), avail);
    }
    let scale = (avail.x / tex_size.x).min(avail.y / tex_size.y).min(1.0);
    Rect::from_center_size(stage.center(), tex_size * scale)
}

fn paint_fitted(ui: &Ui, stage: Rect, tex: &TextureHandle, alpha: f32) {
    let r = fit_rect(stage, tex.size_vec2(), 16.0);
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, (alpha.clamp(0.0, 1.0) * 255.0) as u8);
    ui.painter().image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
}

fn paint_side_by_side(ui: &Ui, stage: Rect, old_t: &TextureHandle, new_t: &TextureHandle, palette: &CraftPalette) {
    let half_w = stage.width() * 0.5;
    let left_s = Rect::from_min_size(stage.min, Vec2::new(half_w - 1.0, stage.height()));
    let right_s = Rect::from_min_size(Pos2::new(stage.min.x + half_w + 1.0, stage.min.y), Vec2::new(half_w - 1.0, stage.height()));
    paint_fitted(ui, left_s, old_t, 1.0);
    paint_fitted(ui, right_s, new_t, 1.0);
    ui.painter()
        .line_segment([Pos2::new(stage.center().x, stage.min.y), Pos2::new(stage.center().x, stage.max.y)], Stroke::new(1.0, palette.divider));
}

fn paint_onion(ui: &Ui, stage: Rect, old_t: &TextureHandle, new_t: &TextureHandle, alpha: f32) {
    paint_fitted(ui, stage, old_t, 1.0);
    paint_fitted(ui, stage, new_t, alpha);
}

fn paint_swipe(ui: &Ui, stage: Rect, resp: &egui::Response, old_t: &TextureHandle, new_t: &TextureHandle, ratio: &mut f32, palette: &CraftPalette) {
    let r = fit_rect(stage, new_t.size_vec2(), 16.0);
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
        && r.width() > 1.0
    {
        *ratio = ((pos.x - r.min.x) / r.width()).clamp(0.0, 1.0);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let split_x = r.min.x + r.width() * *ratio;
    let left_clip = Rect::from_min_max(r.min, Pos2::new(split_x, r.max.y));
    let right_clip = Rect::from_min_max(Pos2::new(split_x, r.min.y), r.max);
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    ui.painter_at(left_clip).image(old_t.id(), r, uv, Color32::WHITE);
    ui.painter_at(right_clip).image(new_t.id(), r, uv, Color32::WHITE);

    let p = ui.painter();
    p.line_segment([Pos2::new(split_x, r.min.y), Pos2::new(split_x, r.max.y)], Stroke::new(2.0, palette.accent));
    let handle = Rect::from_center_size(Pos2::new(split_x, r.center().y), Vec2::new(18.0, 26.0));
    p.rect_filled(handle, CornerRadius::same(9), palette.accent);
    p.text(handle.center(), Align2::CENTER_CENTER, "↔", FontId::proportional(11.0), palette.on_accent);
}

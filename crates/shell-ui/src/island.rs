//! Floating Island container, embedded `26px` footer, and draggable `6px` gutter splitter.

use egui::{Align, CornerRadius, CursorIcon, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::palette::CraftPalette;

/// Standard outer margin & inter-island gutter across the ArtCraft suite (`6px`).
pub const CRAFT_GAP: f32 = 6.0;
/// Seamless floor-colored titlebar height (`36px`).
pub const CRAFT_TITLE_H: f32 = 36.0;
/// Floating island corner radius (`8px`).
pub const CRAFT_ISLAND_RADIUS: u8 = 8;
/// Embedded per-island footer height (`26px`).
pub const CRAFT_FOOTER_H: f32 = 26.0;

/// Returns the canonical elevated floating island [`Frame`] (`bg = panel`, `1px border`, `radius = 8`, `1px` inner inset
/// so child washes never overwrite the rounded outer perimeter).
pub fn island_frame(palette: &CraftPalette, outer_margin: Margin) -> Frame {
    Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(CRAFT_ISLAND_RADIUS))
        .outer_margin(outer_margin)
        .inner_margin(Margin::same(1))
}

/// Renders a floating elevated island panel (`radius = 8`, `1px` border) and repaints the crisp
/// `1px` rounded border stroke on top of the card perimeter (inset by `outer_margin`) so all 4
/// corners remain razor-sharp over one continuous floor background.
pub fn show_craft_island<R>(ui: &mut Ui, palette: &CraftPalette, outer_margin: Margin, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let inner = island_frame(palette, outer_margin).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        add_contents(ui)
    });
    let r = inner.response.rect;
    let card_rect = Rect::from_min_max(
        Pos2::new(r.min.x + f32::from(outer_margin.left), r.min.y + f32::from(outer_margin.top)),
        Pos2::new(r.max.x - f32::from(outer_margin.right), r.max.y - f32::from(outer_margin.bottom)),
    );
    ui.painter().rect_stroke(card_rect, CornerRadius::same(CRAFT_ISLAND_RADIUS), Stroke::new(1.0, palette.border), egui::StrokeKind::Inside);
    inner.inner
}

/// Text slots for an embedded `26px` per-island footer.
#[derive(Clone, Copy, Debug)]
pub struct IslandFooterSpec<'a> {
    pub left: &'a str,
    pub right: &'a str,
    pub left_is_error: bool,
    pub left_accent: Option<&'a str>,
}

/// Renders the canonical embedded `26px` bottom status strip inside an island panel,
/// separated from the island body by a crisp `1px` hairline divider.
///
/// Uses a transparent frame so the parent island's rounded bottom corners (`radius = 8`) are never occluded.
pub fn show_island_footer(ui: &mut Ui, spec: IslandFooterSpec<'_>, palette: &CraftPalette) {
    let avail_w = ui.available_width().max(1.0);
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(avail_w, 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, palette.divider);

    Frame::new().inner_margin(Margin::symmetric(12, 0)).show(ui, |ui| {
        ui.set_min_height(CRAFT_FOOTER_H - 1.0);
        ui.set_max_height(CRAFT_FOOTER_H - 1.0);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if !spec.left.is_empty() {
                let col = if spec.left_is_error { palette.err } else { palette.text_muted };
                ui.label(RichText::new(spec.left).size(10.5).monospace().color(col));
            }
            if let Some(extra) = spec.left_accent
                && !extra.is_empty()
            {
                ui.label(RichText::new("·").size(10.5).color(palette.text_muted));
                ui.label(RichText::new(extra).size(10.5).color(palette.accent_text));
            }
            if !spec.right.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(spec.right).size(10.5).monospace().color(palette.text_muted));
                });
            }
        });
    });
}

/// Configuration for a draggable `6px` vertical gutter splitter between two floating islands.
#[derive(Clone, Copy, Debug)]
pub struct SplitGutterSpec<'a> {
    pub id: &'a str,
    pub anchor_left_x: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub default_width: f32,
}

/// Renders an interactive `6px` floor-colored vertical gutter between two floating islands.
///
/// Dragging updates `target_width` smoothly; double-clicking resets it to `default_width`.
pub fn show_split_gutter(ui: &mut Ui, target_width: &mut f32, spec: SplitGutterSpec<'_>, palette: &CraftPalette) {
    egui::Panel::left(spec.id)
        .resizable(false)
        .show_separator_line(false)
        .exact_size(CRAFT_GAP)
        .frame(Frame::new().fill(palette.floor).inner_margin(Margin::same(0)))
        .show(ui, |ui| {
            let avail = ui.available_size();
            let (rect, mut resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
            let active = resp.hovered() || resp.dragged();
            if active {
                resp = resp.on_hover_cursor(CursorIcon::ResizeHorizontal);
            }
            let p = ui.painter();
            p.rect_filled(rect, 0.0, palette.floor);
            if active {
                let cx = rect.center().x.round();
                let bar = Rect::from_min_max(Pos2::new(cx - 1.0, rect.min.y + 8.0), Pos2::new(cx + 1.0, rect.max.y - 14.0));
                p.rect_filled(bar, CornerRadius::same(1), palette.accent);
            }
            if resp.double_clicked() {
                *target_width = spec.default_width.clamp(spec.min_width, spec.max_width);
            } else if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                *target_width = (pos.x - spec.anchor_left_x).clamp(spec.min_width, spec.max_width);
            }
        });
}

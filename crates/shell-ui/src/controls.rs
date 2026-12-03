//! Restrained ArtCraft Suite controls: buttons, inverted filter chips, hairline badges, segmented toggles, and underline tabs.

use egui::{Align, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::palette::CraftPalette;

/// Visual emphasis variant for [`craft_button`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonTone {
    Primary,
    Secondary,
    AccentSubtle,
    Danger,
    Inverted,
    Ghost,
}

/// Specification for a mathematically centered ArtCraft button.
#[derive(Clone, Copy, Debug)]
pub struct ButtonSpec<'a> {
    pub label: &'a str,
    pub tone: ButtonTone,
    pub min_width: Option<f32>,
    pub height: f32,
    pub font_size: f32,
    pub enabled: bool,
}

/// Renders a mathematically centered ArtCraft button with crisp `1px` borders and hand cursor.
pub fn craft_button(ui: &mut Ui, spec: ButtonSpec<'_>, palette: &CraftPalette) -> Response {
    let (fill, hover_fill, stroke_col, hover_stroke, fg) = resolve_button_colors(spec.tone, spec.enabled, palette);
    let galley = ui.painter().layout_no_wrap(spec.label.to_owned(), FontId::proportional(spec.font_size), fg);
    let h_pad = if spec.height <= 26.0 { 10.0 } else { 14.0 };
    let natural_w = (galley.size().x + h_pad * 2.0).ceil();
    let final_w = spec.min_width.map_or(natural_w, |m| m.max(natural_w));

    let sense = if spec.enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(final_w, spec.height), sense);
    if spec.enabled && resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let p = ui.painter();
    let radius = CornerRadius::same(6);
    let bg = if spec.enabled && resp.hovered() { hover_fill } else { fill };
    let st = if spec.enabled && resp.hovered() { hover_stroke } else { stroke_col };
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, radius, bg);
    }
    if st != Color32::TRANSPARENT {
        p.rect_stroke(rect, radius, Stroke::new(1.0, st), StrokeKind::Inside);
    }
    let pos = Pos2::new((rect.center().x - galley.size().x * 0.5).round(), (rect.center().y - galley.size().y * 0.5).round());
    p.galley(pos, galley, fg);
    resp
}

fn resolve_button_colors(tone: ButtonTone, enabled: bool, palette: &CraftPalette) -> (Color32, Color32, Color32, Color32, Color32) {
    match tone {
        ButtonTone::Primary => {
            if enabled {
                let hover = if palette.is_dark { Color32::from_rgb(0x56, 0x6F, 0xBC) } else { Color32::from_rgb(0x23, 0x39, 0x78) };
                (palette.accent, hover, Color32::TRANSPARENT, Color32::TRANSPARENT, palette.on_accent)
            } else {
                let dis = if palette.is_dark { Color32::from_rgb(0x28, 0x2A, 0x33) } else { Color32::from_rgb(0xC9, 0xCF, 0xDB) };
                (dis, dis, Color32::TRANSPARENT, Color32::TRANSPARENT, palette.text_muted)
            }
        }
        ButtonTone::Secondary => {
            (palette.panel, palette.hover, palette.border, palette.selected_border, if enabled { palette.text } else { palette.text_muted })
        }
        ButtonTone::AccentSubtle => (
            palette.accent_soft,
            palette.selected,
            palette.accent_border,
            palette.accent,
            if enabled { palette.accent_text } else { palette.text_muted },
        ),
        ButtonTone::Danger => {
            (palette.err_bg, palette.err_bg, palette.err_border, palette.err, if enabled { palette.err } else { palette.text_muted })
        }
        ButtonTone::Inverted => (palette.active_bg, palette.active_bg, Color32::TRANSPARENT, Color32::TRANSPARENT, palette.active_fg),
        ButtonTone::Ghost => {
            (Color32::TRANSPARENT, palette.hover, Color32::TRANSPARENT, palette.border, if enabled { palette.text_sec } else { palette.text_muted })
        }
    }
}

/// Visual styling for [`paint_hairline_chip`].
#[derive(Clone, Copy, Debug)]
pub struct ChipStyle {
    pub fg: Color32,
    pub bg: Color32,
    pub border: Color32,
    pub dot: Option<Color32>,
    pub mono: bool,
    pub font_size: f32,
}

/// Paints a crisp `1px`-hairline metadata chip or low-saturation status-dot chip inside `rect`.
pub fn paint_hairline_chip(painter: &egui::Painter, rect: Rect, label: &str, style: ChipStyle) {
    let font = if style.mono { FontId::monospace(style.font_size) } else { FontId::proportional(style.font_size) };
    let galley = painter.layout_no_wrap(label.to_owned(), font, style.fg);
    let radius = CornerRadius::same(5);
    painter.rect_filled(rect, radius, style.bg);
    if style.border != Color32::TRANSPARENT {
        painter.rect_stroke(rect, radius, Stroke::new(1.0, style.border), StrokeKind::Inside);
    }
    if let Some(dot_col) = style.dot {
        let dot_r = 2.5;
        let group_w = dot_r * 2.0 + 5.0 + galley.size().x;
        let start_x = (rect.center().x - group_w * 0.5).round();
        painter.circle_filled(Pos2::new(start_x + dot_r, rect.center().y), dot_r, dot_col);
        painter.galley(Pos2::new(start_x + dot_r * 2.0 + 5.0, (rect.center().y - galley.size().y * 0.5).round()), galley, style.fg);
    } else {
        let pos = Pos2::new((rect.center().x - galley.size().x * 0.5).round(), (rect.center().y - galley.size().y * 0.5).round());
        painter.galley(pos, galley, style.fg);
    }
}

/// Renders a restrained filter chip (`selected` uses unified soft cobalt surface + hairline border; neutral chip otherwise).
pub fn inverted_filter_chip(ui: &mut Ui, label: &str, selected: bool, palette: &CraftPalette) -> Response {
    let fg = if selected { palette.accent_text } else { palette.text_sec };
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(10.5), fg);
    let w = (g.size().x + 18.0).ceil().max(42.0);
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let (bg, border) = if selected {
        (palette.selected, palette.accent_border)
    } else if resp.hovered() {
        (palette.hover, palette.selected_border)
    } else {
        (palette.chip, palette.border)
    };
    p.rect_filled(rect, CornerRadius::same(5), bg);
    p.rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0, border), StrokeKind::Inside);
    p.galley(Pos2::new((rect.center().x - g.size().x * 0.5).round(), (rect.center().y - g.size().y * 0.5).round()), g, fg);
    resp
}

/// Renders a compact segmented toggle control with a crisp elevated cobalt-accented active thumb.
///
/// Returns `Some(index)` when a different option is clicked.
pub fn segmented_toggle(ui: &mut Ui, id_salt: &str, labels: &[&str], active: usize, palette: &CraftPalette) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let font = FontId::proportional(10.5);
    let widths: Vec<f32> = labels
        .iter()
        .map(|l| {
            let g = ui.painter().layout_no_wrap((*l).to_owned(), font.clone(), palette.text);
            (g.size().x + 16.0).ceil().max(38.0)
        })
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + 4.0;
    let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(outer, CornerRadius::same(6), palette.chip);
    p.rect_stroke(outer, CornerRadius::same(6), Stroke::new(1.0, palette.border), StrokeKind::Inside);

    let mut clicked = None;
    let mut x = outer.min.x + 2.0;
    for (idx, (lbl, seg_w)) in labels.iter().zip(widths.iter()).enumerate() {
        let seg_r = Rect::from_min_size(Pos2::new(x, outer.min.y + 2.0), Vec2::new(*seg_w, 20.0));
        let mut resp = ui.interact(seg_r, ui.scope_id().with((id_salt, idx)), Sense::click());
        if resp.hovered() {
            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        }
        let is_active = idx == active;
        if is_active {
            let thumb_bg = if palette.is_dark { palette.selected } else { palette.panel };
            p.rect_filled(seg_r, CornerRadius::same(4), thumb_bg);
            p.rect_stroke(seg_r, CornerRadius::same(4), Stroke::new(1.0, palette.accent_border), StrokeKind::Inside);
        } else if resp.hovered() {
            p.rect_filled(seg_r, CornerRadius::same(4), palette.hover);
        }
        let fg = if is_active { palette.accent_text } else { palette.text_muted };
        let g = p.layout_no_wrap((*lbl).to_owned(), font.clone(), fg);
        p.galley(Pos2::new((seg_r.center().x - g.size().x * 0.5).round(), (seg_r.center().y - g.size().y * 0.5).round()), g, fg);
        if resp.clicked() && !is_active {
            clicked = Some(idx);
        }
        x += *seg_w;
    }
    clicked
}

/// Renders a clean `36px` suite-standard underline tab bar with a `2px` cobalt active indicator
/// and bottom hairline divider.
pub fn underline_tabs(ui: &mut Ui, id_salt: &str, labels: &[&str], active: usize, palette: &CraftPalette) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let avail_w = ui.available_width().max(1.0);
    let (bar_r, _) = ui.allocate_exact_size(Vec2::new(avail_w, 36.0), Sense::hover());
    let p = ui.painter();
    let tab_w = avail_w / labels.len() as f32;
    let mut clicked = None;

    for (idx, lbl) in labels.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(bar_r.min.x + idx as f32 * tab_w, bar_r.min.y), Vec2::new(tab_w, 35.0));
        let mut resp = ui.interact(r, ui.scope_id().with((id_salt, idx)), Sense::click());
        if resp.hovered() {
            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        }
        let is_active = idx == active;
        let fg = if is_active {
            palette.text
        } else if resp.hovered() {
            palette.text_sec
        } else {
            palette.text_muted
        };
        let g = p.layout_no_wrap((*lbl).to_owned(), FontId::proportional(12.0), fg);
        p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, fg);
        if is_active {
            let ind_w = (tab_w - 44.0).clamp(32.0, tab_w - 16.0);
            let ind_r = Rect::from_min_size(Pos2::new((r.center().x - ind_w * 0.5).round(), bar_r.max.y - 2.5), Vec2::new(ind_w, 2.0));
            p.rect_filled(ind_r, CornerRadius::same(1), palette.accent);
        }
        if resp.clicked() && !is_active {
            clicked = Some(idx);
        }
    }
    p.rect_filled(Rect::from_min_size(Pos2::new(bar_r.min.x, bar_r.max.y - 1.0), Vec2::new(avail_w, 1.0)), 0.0, palette.divider);
    clicked
}

/// Allocates a vertically centered horizontal row of fixed `height`.
pub fn centered_row<R>(ui: &mut Ui, height: f32, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), height), Layout::left_to_right(Align::Center), add_contents).inner
}

/// Paints a crisp `1px` full-width horizontal hairline divider.
pub fn paint_hairline(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(1.0), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, color);
}

/// Tri-state checkbox visual state (used for directory staging, selective extraction, and batch cleanup).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    #[default]
    Unchecked,
    Checked,
    Indeterminate,
}

/// Renders a crisp 15×15 tri-state checkbox aligned with the ArtCraft mineral palette.
pub fn intent_checkbox(ui: &mut Ui, state: CheckState, palette: &CraftPalette) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let radius = CornerRadius::same(4);
    match state {
        CheckState::Unchecked => {
            p.rect_filled(rect, radius, if resp.hovered() { palette.hover } else { palette.chip });
            p.rect_stroke(rect, radius, Stroke::new(1.0, if resp.hovered() { palette.accent_border } else { palette.border }), StrokeKind::Inside);
        }
        CheckState::Checked => {
            p.rect_filled(rect, radius, palette.accent);
            let s = Stroke::new(1.7, palette.on_accent);
            let p1 = Pos2::new(rect.min.x + 3.5, rect.center().y + 0.3);
            let p2 = Pos2::new(rect.center().x - 0.8, rect.max.y - 4.0);
            let p3 = Pos2::new(rect.max.x - 3.2, rect.min.y + 4.2);
            p.line_segment([p1, p2], s);
            p.line_segment([p2, p3], s);
        }
        CheckState::Indeterminate => {
            p.rect_filled(rect, radius, palette.accent);
            let y = rect.center().y;
            p.line_segment([Pos2::new(rect.min.x + 3.5, y), Pos2::new(rect.max.x - 3.5, y)], Stroke::new(1.8, palette.on_accent));
        }
    }
    resp
}

//! Shared suite overlays: anchored dropdown frames, modal scrim, compact `Ctrl+K` command palette, and two-column settings shell.

use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Order, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::controls::{ChipStyle, centered_row, paint_hairline, paint_hairline_chip};
use crate::palette::CraftPalette;

/// Returns the canonical elevated frame for an anchored [`CraftDropdown`] popover (`radius = 9`, `1px` border).
pub fn dropdown_frame(palette: &CraftPalette) -> Frame {
    let shadow_alpha = if palette.is_dark { 96 } else { 42 };
    Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(8))
        .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 20, spread: 0, color: Color32::from_black_alpha(shadow_alpha) })
}

/// Returns `true` when the user clicks outside `popup_rect` below the `36px` titlebar band.
#[must_use]
pub fn dismiss_dropdown_on_outside_click(ctx: &egui::Context, popup_rect: Rect, titlebar_h: f32) -> bool {
    ctx.input(|i| {
        if !i.pointer.primary_pressed() {
            return false;
        }
        let Some(pos) = i.pointer.interact_pos() else {
            return false;
        };
        pos.y > titlebar_h + 2.0 && !popup_rect.contains(pos)
    })
}

/// Renders a subtle full-viewport dim modal scrim at [`Order::Middle`]. Returns `true` if clicked.
pub fn modal_scrim(ctx: &egui::Context, id_salt: &str, palette: &CraftPalette) -> bool {
    let mut dismissed = false;
    let screen_rect = ctx.content_rect();
    egui::Area::new(egui::Id::NULL.with(id_salt)).order(Order::Middle).fade_in(false).fixed_pos(screen_rect.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
        let scrim = if palette.is_dark { Color32::from_black_alpha(128) } else { Color32::from_black_alpha(56) };
        ui.painter().rect_filled(r, 0.0, scrim);
        if resp.clicked() {
            dismissed = true;
        }
    });
    dismissed
}

/// Single command entry displayed inside [`show_command_palette_card`].
#[derive(Clone, Copy, Debug)]
pub struct CommandPaletteItem<'a> {
    pub label: &'a str,
    pub shortcut: &'a str,
}

/// Renders the compact, auto-sized ArtCraft `Ctrl+K` Command Palette (`V5-P01`):
/// `436px` wide spotlight card with search input + `ESC` keycap + matching command rows (ZERO bottom status clutter).
///
/// Returns `Some(index)` if a command row is activated (click or Enter).
pub fn show_command_palette_card(
    ctx: &egui::Context,
    id_salt: &str,
    query: &mut String,
    hint_text: &str,
    items: &[CommandPaletteItem<'_>],
    palette: &CraftPalette,
) -> (Option<usize>, bool) {
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return (None, true);
    }
    let dismissed = modal_scrim(ctx, &format!("{id_salt}_scrim"), palette);
    let q = query.trim().to_ascii_lowercase();
    let visible: Vec<(usize, &CommandPaletteItem<'_>)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| q.is_empty() || item.label.to_ascii_lowercase().contains(&q) || item.shortcut.to_ascii_lowercase().contains(&q))
        .collect();

    let enter_pressed = ctx.input(|i| i.key_pressed(egui::Key::Enter));
    let mut activated = if enter_pressed { visible.first().map(|(idx, _)| *idx) } else { None };
    let shadow_alpha = if palette.is_dark { 112 } else { 52 };

    egui::Area::new(egui::Id::NULL.with(id_salt))
        .order(Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 74.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(0))
                .shadow(egui::epaint::Shadow { offset: [0, 12], blur: 28, spread: 0, color: Color32::from_black_alpha(shadow_alpha) })
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(436.0);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // Search header (`34px` fixed height, ZERO vertical expansion!)
                        Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                            ui.set_width(412.0);
                            Frame::new()
                                .fill(palette.floor)
                                .stroke(Stroke::new(1.0, palette.border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.set_width(392.0);
                                    centered_row(ui, 24.0, |ui| {
                                        let edit_w = (ui.available_width() - 40.0).max(120.0);
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(query)
                                                .frame(Frame::NONE)
                                                .hint_text(hint_text)
                                                .font(FontId::proportional(12.0))
                                                .desired_width(edit_w),
                                        );
                                        if !resp.has_focus() {
                                            resp.request_focus();
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let (kr, _) = ui.allocate_exact_size(Vec2::new(30.0, 18.0), Sense::hover());
                                            paint_hairline_chip(
                                                ui.painter(),
                                                kr,
                                                "ESC",
                                                ChipStyle {
                                                    fg: palette.text_muted,
                                                    bg: palette.panel,
                                                    border: palette.border,
                                                    dot: None,
                                                    mono: true,
                                                    font_size: 9.0,
                                                },
                                            );
                                        });
                                    });
                                });
                        });

                        paint_hairline(ui, palette.divider);

                        // Compact auto-height command rows (capped smoothly at 320px if huge)
                        Frame::new().inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                            ui.set_width(420.0);
                            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (row_pos, (orig_idx, item)) in visible.iter().enumerate() {
                                    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
                                    if resp.hovered() {
                                        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                    }
                                    let p = ui.painter();
                                    let highlighted = resp.hovered() || row_pos == 0;
                                    if highlighted {
                                        p.rect_filled(r, CornerRadius::same(6), palette.selected);
                                    }
                                    p.text(
                                        Pos2::new(r.min.x + 10.0, r.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        item.label,
                                        FontId::proportional(11.5),
                                        if highlighted { palette.text } else { palette.text_sec },
                                    );
                                    if !item.shortcut.is_empty() {
                                        p.text(
                                            Pos2::new(r.max.x - 10.0, r.center().y),
                                            egui::Align2::RIGHT_CENTER,
                                            item.shortcut,
                                            FontId::monospace(10.0),
                                            palette.text_muted,
                                        );
                                    }
                                    if resp.clicked() {
                                        activated = Some(*orig_idx);
                                    }
                                }
                            });
                        });
                    });
                });
        });

    (activated, dismissed || activated.is_some())
}

/// Left navigation item for [`show_settings_shell`].
#[derive(Clone, Copy, Debug)]
pub struct SettingsNavItem<'a> {
    pub label: &'a str,
}

/// Renders the shared two-column ArtCraft Settings Shell (`V5-P01`):
/// floating rounded island centered on the continuous `floor`, with a clean `42px` header (`title` + `×`),
/// `172px` left category rail, and right content pane.
///
/// Returns `(selected_nav_index, close_clicked)`.
pub fn show_settings_shell(
    ui: &mut Ui,
    title: &str,
    nav_items: &[SettingsNavItem<'_>],
    active_nav: usize,
    palette: &CraftPalette,
    render_body: impl FnOnce(&mut Ui),
) -> (Option<usize>, bool) {
    let mut picked_nav = None;
    let mut close_clicked = false;

    Frame::new().fill(palette.floor).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        let avail = ui.available_size();
        let card_w = (avail.x - 48.0).clamp(640.0, 960.0);
        let card_h = (avail.y - 48.0).clamp(440.0, 620.0);
        let pad_x = ((avail.x - card_w) * 0.5).max(12.0);
        let pad_y = ((avail.y - card_h) * 0.42).max(12.0);

        ui.add_space(pad_y);
        ui.horizontal(|ui| {
            ui.add_space(pad_x);
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(0))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(card_w);
                        ui.set_min_height(card_h);
                        ui.set_max_height(card_h);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // 42px crisp Settings Header ("设置" + close ×)
                        Frame::new().inner_margin(Margin::symmetric(16, 0)).show(ui, |ui| {
                            ui.set_width(card_w - 32.0);
                            centered_row(ui, 41.0, |ui| {
                                ui.label(RichText::new(title).size(13.0).strong().color(palette.text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (cr, mut resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                                    if resp.hovered() {
                                        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                        ui.painter().rect_filled(cr, CornerRadius::same(5), palette.hover);
                                    }
                                    let p = ui.painter();
                                    let c = cr.center();
                                    let stroke = Stroke::new(1.4, if resp.hovered() { palette.text } else { palette.text_muted });
                                    p.line_segment([Pos2::new(c.x - 4.0, c.y - 4.0), Pos2::new(c.x + 4.0, c.y + 4.0)], stroke);
                                    p.line_segment([Pos2::new(c.x + 4.0, c.y - 4.0), Pos2::new(c.x - 4.0, c.y + 4.0)], stroke);
                                    if resp.clicked() {
                                        close_clicked = true;
                                    }
                                });
                            });
                        });
                        paint_hairline(ui, palette.divider);

                        // Two-column body: 172px left nav + 1px divider + right scrollable body
                        let body_h = (card_h - 42.0).max(200.0);
                        let nav_w = 172.0;
                        let right_w = (card_w - nav_w - 1.0).max(320.0);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            // Left Navigation Rail
                            ui.allocate_ui_with_layout(Vec2::new(nav_w, body_h), Layout::top_down(Align::Min), |ui| {
                                Frame::new().inner_margin(Margin::symmetric(10, 12)).show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    for (idx, item) in nav_items.iter().enumerate() {
                                        let (r, mut resp) = ui.allocate_exact_size(Vec2::new(nav_w - 20.0, 32.0), Sense::click());
                                        if resp.hovered() {
                                            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                        }
                                        let is_act = idx == active_nav;
                                        let p = ui.painter();
                                        if is_act {
                                            p.rect_filled(r, CornerRadius::same(6), palette.selected);
                                        } else if resp.hovered() {
                                            p.rect_filled(r, CornerRadius::same(6), palette.hover);
                                        }
                                        p.text(
                                            Pos2::new(r.min.x + 12.0, r.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            item.label,
                                            FontId::proportional(12.0),
                                            if is_act { palette.text } else { palette.text_sec },
                                        );
                                        if resp.clicked() && !is_act {
                                            picked_nav = Some(idx);
                                        }
                                    }
                                });
                            });

                            // 1px Vertical Divider
                            let (vr, _) = ui.allocate_exact_size(Vec2::new(1.0, body_h), Sense::hover());
                            ui.painter().rect_filled(vr, 0.0, palette.divider);

                            // Right Content Pane
                            ui.allocate_ui_with_layout(Vec2::new(right_w, body_h), Layout::top_down(Align::Min), |ui| {
                                egui::ScrollArea::vertical().id_salt("craft_settings_body_scroll").auto_shrink([false, false]).show(ui, |ui| {
                                    Frame::new().inner_margin(Margin::symmetric(24, 18)).show(ui, |ui| {
                                        ui.set_width((right_w - 48.0).max(200.0));
                                        render_body(ui);
                                    });
                                });
                            });
                        });
                    });
                });
        });
    });

    (picked_nav, close_clicked)
}

/// Paints an inactive hairline stroke option pill for settings rows (`#1F2430` / `#E4E6EC` inverted when active).
pub fn settings_option_pill(ui: &mut Ui, label: &str, selected: bool, min_width: f32, palette: &CraftPalette) -> egui::Response {
    let fg = if selected { palette.active_fg } else { palette.text_sec };
    let g = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(11.0), fg);
    let w = (g.size().x + 20.0).ceil().max(min_width);
    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    if selected {
        p.rect_filled(r, CornerRadius::same(6), palette.active_bg);
    } else {
        let bg = if resp.hovered() { palette.hover } else { palette.chip };
        let st = if resp.hovered() { palette.selected_border } else { palette.border };
        p.rect_filled(r, CornerRadius::same(6), bg);
        p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, st), StrokeKind::Inside);
    }
    p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, fg);
    resp
}

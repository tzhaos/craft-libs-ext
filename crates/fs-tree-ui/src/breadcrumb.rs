//! Floating navigation pill (`< > ↑ | root › a › b`) shared across ZipCraft, SpaceCraft, and CompareCraft.

use craft_icons::{LucideIcon, paint_lucide};
use craft_shell_ui::CraftPalette;
use egui::{CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

/// Configuration for [`show_breadcrumb_bar`].
pub struct BreadcrumbSpec<'a> {
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    /// Optional prefix segments (e.g. nested archive trail `["outer.zip", "inner.war"]` or root drive `["C:\\"]`).
    pub root_trail: &'a [String],
    /// Current relative POSIX path inside the active root (`""` for root).
    pub current_path: &'a str,
}

/// Action emitted by [`show_breadcrumb_bar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BreadcrumbAction {
    Back,
    Forward,
    Up,
    SelectRootDepth(usize),
    NavigatePath(String),
}

/// Renders a compact ArtCraft floating breadcrumb bar with Back/Forward/Up navigation buttons.
pub fn show_breadcrumb_bar(ui: &mut Ui, spec: &BreadcrumbSpec<'_>, palette: &CraftPalette) -> Option<BreadcrumbAction> {
    let mut act = None;
    Frame::new()
        .fill(palette.chip)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if nav_icon_btn(ui, LucideIcon::ArrowLeft, spec.can_back, palette) {
                    act = Some(BreadcrumbAction::Back);
                }
                if nav_icon_btn(ui, LucideIcon::ArrowRight, spec.can_forward, palette) {
                    act = Some(BreadcrumbAction::Forward);
                }
                if nav_icon_btn(ui, LucideIcon::ArrowUp, spec.can_up, palette) {
                    act = Some(BreadcrumbAction::Up);
                }

                ui.add_space(2.0);
                let (sep, _) = ui.allocate_exact_size(Vec2::new(1.0, 14.0), Sense::hover());
                ui.painter().rect_filled(sep, 0.0, palette.border);
                ui.add_space(2.0);

                let trail_len = spec.root_trail.len();
                for (depth, label) in spec.root_trail.iter().enumerate() {
                    if depth > 0 {
                        ui.label(RichText::new("›").size(11.5).color(palette.text_muted));
                    }
                    let is_active = depth + 1 == trail_len && spec.current_path.is_empty();
                    if crumb_chip(ui, label, is_active, palette) {
                        if depth + 1 < trail_len {
                            act = Some(BreadcrumbAction::SelectRootDepth(depth));
                        } else {
                            act = Some(BreadcrumbAction::NavigatePath(String::new()));
                        }
                    }
                }

                if !spec.current_path.is_empty() {
                    let mut accum = String::new();
                    let parts: Vec<&str> = spec.current_path.split('/').filter(|s| !s.is_empty()).collect();
                    for (idx, part) in parts.iter().enumerate() {
                        ui.label(RichText::new("›").size(11.5).color(palette.text_muted));
                        if !accum.is_empty() {
                            accum.push('/');
                        }
                        accum.push_str(part);
                        if crumb_chip(ui, part, idx + 1 == parts.len(), palette) {
                            act = Some(BreadcrumbAction::NavigatePath(accum.clone()));
                        }
                    }
                }
            });
        });
    act
}

fn nav_icon_btn(ui: &mut Ui, icon: LucideIcon, enabled: bool, palette: &CraftPalette) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(Vec2::splat(26.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(r, CornerRadius::same(6), palette.hover);
    }
    let col = if enabled { palette.text_sec } else { palette.text_muted };
    paint_lucide(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(14.0)), icon, col);
    enabled && resp.clicked()
}

fn crumb_chip(ui: &mut Ui, label: &str, active: bool, palette: &CraftPalette) -> bool {
    let fg = if active { palette.text } else { palette.text_sec };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(12.0), fg);
    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(galley.size().x.min(180.0) + 12.0, 26.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(r, CornerRadius::same(6), palette.hover);
    }
    ui.painter_at(r).galley(Pos2::new(r.min.x + 6.0, r.center().y - galley.size().y * 0.5), galley, fg);
    resp.clicked()
}

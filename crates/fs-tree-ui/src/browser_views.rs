//! Finder-style Icon Grid View and Miller Column Browser views over [`craft_fs_tree::FsTree`].

use std::collections::BTreeSet;

use craft_fs_tree::{FsNode, FsTree, NodeId, SortSpec, sort_node_ids};
use craft_icons::{LucideIcon, file_icon_for_path, folder_icon_for_name, paint_file_icon, paint_lucide};
use craft_shell_ui::CraftPalette;
use egui::{Align, Align2, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::{TreeUiAction, truncate_middle};

/// Renders a virtualized Finder-style icon grid for `entries`.
pub fn show_grid_view(ui: &mut Ui, tree: &FsTree, entries: &[NodeId], selected: &BTreeSet<NodeId>, palette: &CraftPalette) -> Option<TreeUiAction> {
    if entries.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("No matching entries").size(12.5).color(palette.text_muted));
        });
        return None;
    }

    let mut action = None;
    let avail_w = (ui.available_width() - 32.0).max(120.0);
    let tile_w = 112.0;
    let tile_h = 114.0;
    let gap = 12.0;
    let cols = ((avail_w + gap) / (tile_w + gap)).floor().max(1.0) as usize;
    let rows_count = entries.len().div_ceil(cols);

    egui::ScrollArea::vertical().id_salt("craft_fs_grid_scroll").auto_shrink([false, false]).show_rows(
        ui,
        tile_h + gap,
        rows_count,
        |ui, row_range| {
            Frame::new().inner_margin(Margin { left: 16, right: 16, top: 14, bottom: 24 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = gap;
                for row_idx in row_range {
                    let start = row_idx * cols;
                    let end = (start + cols).min(entries.len());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for &id in &entries[start..end] {
                            let Some(node) = tree.node(id) else {
                                continue;
                            };
                            if let Some(a) = paint_grid_tile(ui, node, selected.contains(&id), Vec2::new(tile_w, tile_h), palette) {
                                action = Some(a);
                            }
                        }
                    });
                }
            });
        },
    );
    action
}

fn paint_grid_tile(ui: &mut Ui, node: &FsNode, is_selected: bool, size: Vec2, palette: &CraftPalette) -> Option<TreeUiAction> {
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    if is_selected {
        p.rect_filled(rect, CornerRadius::same(10), palette.selected);
        p.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, palette.selected_border), StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(10), palette.hover);
    }

    let ic_rect = Rect::from_center_size(Pos2::new(rect.center().x, rect.min.y + 42.0), Vec2::splat(60.0));
    let ic = if node.is_dir() { folder_icon_for_name(&node.name, false) } else { file_icon_for_path(&node.path) };
    paint_file_icon(p, ic_rect, ic);

    if node.flags.encrypted {
        paint_lucide(
            p,
            Rect::from_min_size(Pos2::new(ic_rect.max.x - 12.0, ic_rect.max.y - 12.0), Vec2::splat(14.0)),
            LucideIcon::Lock,
            palette.warn,
        );
    }

    let label = truncate_middle(&node.name, 15);
    let text_clip = Rect::from_min_max(Pos2::new(rect.min.x + 4.0, rect.min.y + 76.0), Pos2::new(rect.max.x - 4.0, rect.max.y - 4.0));
    ui.painter_at(text_clip).text(
        Pos2::new(rect.center().x, rect.min.y + 92.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.0),
        if is_selected { palette.accent_text } else { palette.text },
    );

    if resp.double_clicked() {
        Some(if node.is_dir() { TreeUiAction::DrillDown(node.id) } else { TreeUiAction::Activate(node.id) })
    } else if resp.clicked() {
        let multi = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        Some(TreeUiAction::Select { id: node.id, multi })
    } else {
        None
    }
}

/// Renders a Finder-style multi-column Miller browser from `tree.root()` down to `active_dir`.
pub fn show_miller_columns(
    ui: &mut Ui,
    tree: &FsTree,
    active_dir: NodeId,
    selected: &BTreeSet<NodeId>,
    sort: SortSpec,
    palette: &CraftPalette,
) -> Option<TreeUiAction> {
    let mut action = None;
    let columns = tree.ancestors(active_dir);
    let h = ui.available_height().max(120.0);

    egui::ScrollArea::horizontal().id_salt("craft_fs_miller_hscroll").auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (col_idx, &dir_id) in columns.iter().enumerate() {
                let next_in_trail = columns.get(col_idx + 1).copied();
                ui.allocate_ui_with_layout(Vec2::new(208.0, h), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_min_size(Vec2::new(208.0, h));
                    egui::ScrollArea::vertical().id_salt(("craft_miller_col", col_idx)).auto_shrink([false, false]).show(ui, |ui| {
                        Frame::new().inner_margin(Margin::symmetric(6, 6)).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let mut kids = tree.children(dir_id).to_vec();
                            sort_node_ids(tree, &mut kids, sort);
                            for cid in kids {
                                let Some(node) = tree.node(cid) else {
                                    continue;
                                };
                                let is_sel = next_in_trail == Some(cid) || selected.contains(&cid);
                                if let Some(a) = paint_miller_row(ui, node, is_sel, palette) {
                                    action = Some(a);
                                }
                            }
                        });
                    });
                });
                let (sep, _) = ui.allocate_exact_size(Vec2::new(1.0, h), Sense::hover());
                ui.painter().rect_filled(sep, 0.0, palette.divider);
            }
        });
    });
    action
}

fn paint_miller_row(ui: &mut Ui, node: &FsNode, is_selected: bool, palette: &CraftPalette) -> Option<TreeUiAction> {
    let (r, mut resp) = ui.allocate_exact_size(Vec2::new(194.0, 28.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    if is_selected {
        p.rect_filled(r, CornerRadius::same(6), palette.selected);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(6), palette.hover);
    }

    let ic_r = Rect::from_min_size(Pos2::new(r.min.x + 6.0, r.center().y - 8.0), Vec2::splat(16.0));
    let ic = if node.is_dir() { folder_icon_for_name(&node.name, is_selected) } else { file_icon_for_path(&node.path) };
    paint_file_icon(p, ic_r, ic);

    let name_clip = Rect::from_min_max(Pos2::new(ic_r.max.x + 6.0, r.min.y), Pos2::new(r.max.x - 18.0, r.max.y));
    ui.painter_at(name_clip).text(
        Pos2::new(ic_r.max.x + 6.0, r.center().y),
        Align2::LEFT_CENTER,
        &node.name,
        FontId::proportional(12.0),
        if is_selected { palette.accent_text } else { palette.text },
    );
    if node.is_dir() {
        paint_lucide(
            p,
            Rect::from_min_size(Pos2::new(r.max.x - 15.0, r.center().y - 6.0), Vec2::splat(12.0)),
            LucideIcon::ChevronRight,
            palette.text_muted,
        );
    }

    if resp.double_clicked() {
        Some(if node.is_dir() { TreeUiAction::DrillDown(node.id) } else { TreeUiAction::Activate(node.id) })
    } else if resp.clicked() {
        if node.is_dir() { Some(TreeUiAction::DrillDown(node.id)) } else { Some(TreeUiAction::Select { id: node.id, multi: false }) }
    } else {
        None
    }
}

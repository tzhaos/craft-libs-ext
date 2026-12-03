//! Synchronized dual-pane Compare tree table (`Left Tree | Status & Sync Arrows | Right Tree`).
//!
//! Renders both sides inside a single virtualized `ScrollArea::show_rows` so scrolling and folder
//! expansion stay mathematically locked 1:1 — ready for `CompareCraft` and `ZipCraft` archive diffs.

use std::collections::BTreeSet;

use craft_fs_tree::{TreeDiff, TreeDiffFilter, TreeDiffNode, TreeDiffStatus, format_bytes};
use craft_icons::{LucideIcon, file_icon_for_path, folder_icon_for_name, paint_file_icon, paint_lucide};
use craft_shell_ui::{CraftPalette, paint_hairline};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

/// User action emitted by [`show_dual_compare_tree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompareTreeAction {
    SelectRow(usize),
    InspectFile(usize),
    CopyLeftToRight(String),
    CopyRightToLeft(String),
}

/// Renders a synchronized two-pane directory comparison workbench.
pub fn show_dual_compare_tree(
    ui: &mut Ui,
    diff: &TreeDiff,
    expanded: &mut BTreeSet<String>,
    filter: TreeDiffFilter,
    selected_idx: Option<usize>,
    palette: &CraftPalette,
) -> Option<CompareTreeAction> {
    let mut action = None;
    let total_w = ui.available_width().max(420.0);
    let mid_w = 72.0;
    let side_w = ((total_w - mid_w) * 0.5).max(160.0);

    // Header strip showing Left Root | Status | Right Root
    Frame::new().fill(palette.panel_hdr).inner_margin(Margin::ZERO).show(ui, |ui| {
        let (hdr_r, _) = ui.allocate_exact_size(Vec2::new(total_w, 28.0), Sense::hover());
        let p = ui.painter();
        p.text(Pos2::new(hdr_r.min.x + 12.0, hdr_r.center().y), Align2::LEFT_CENTER, &diff.left_label, FontId::proportional(11.5), palette.text);
        p.text(
            Pos2::new(hdr_r.min.x + side_w + mid_w * 0.5, hdr_r.center().y),
            Align2::CENTER_CENTER,
            "Status",
            FontId::proportional(10.5),
            palette.text_muted,
        );
        p.text(
            Pos2::new(hdr_r.min.x + side_w + mid_w + 12.0, hdr_r.center().y),
            Align2::LEFT_CENTER,
            &diff.right_label,
            FontId::proportional(11.5),
            palette.text,
        );
        p.line_segment(
            [Pos2::new(hdr_r.min.x + side_w, hdr_r.min.y), Pos2::new(hdr_r.min.x + side_w, hdr_r.max.y)],
            Stroke::new(1.0, palette.divider),
        );
        p.line_segment(
            [Pos2::new(hdr_r.min.x + side_w + mid_w, hdr_r.min.y), Pos2::new(hdr_r.min.x + side_w + mid_w, hdr_r.max.y)],
            Stroke::new(1.0, palette.divider),
        );
    });
    paint_hairline(ui, palette.divider);

    let rows = diff.visible_rows(expanded, filter);
    if rows.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("No matching comparison entries").size(12.5).color(palette.text_muted));
        });
        return None;
    }

    let row_h = 28.0;
    egui::ScrollArea::vertical().id_salt("craft_compare_dual_tree").auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
        for pos in range {
            let node_idx = rows[pos];
            let Some(node) = diff.nodes.get(node_idx) else {
                continue;
            };
            let is_selected = selected_idx == Some(node_idx);
            let is_expanded = expanded.contains(&node.path);
            let (row_act, toggle_dir) = paint_compare_row(ui, node_idx, node, (total_w, side_w, mid_w, row_h), is_selected, is_expanded, palette);
            if toggle_dir && !expanded.remove(&node.path) {
                expanded.insert(node.path.clone());
            }
            if let Some(a) = row_act {
                action = Some(a);
            }
        }
    });
    action
}

fn paint_compare_row(
    ui: &mut Ui,
    node_idx: usize,
    node: &TreeDiffNode,
    dims: (f32, f32, f32, f32),
    is_selected: bool,
    is_expanded: bool,
    palette: &CraftPalette,
) -> (Option<CompareTreeAction>, bool) {
    let (total_w, side_w, mid_w, row_h) = dims;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(total_w, row_h), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let left_r = Rect::from_min_size(rect.min, Vec2::new(side_w, row_h));
    let mid_r = Rect::from_min_size(Pos2::new(left_r.max.x, rect.min.y), Vec2::new(mid_w, row_h));
    let right_r = Rect::from_min_size(Pos2::new(mid_r.max.x, rect.min.y), Vec2::new(side_w, row_h));

    let p = ui.painter();
    let (status_fg, wash_bg) = status_colors(node.status, palette);
    if is_selected {
        p.rect_filled(rect, 0.0, palette.selected);
    } else if resp.hovered() {
        p.rect_filled(rect, 0.0, palette.hover);
    } else if wash_bg != Color32::TRANSPARENT {
        p.rect_filled(rect, 0.0, wash_bg);
    }

    p.line_segment([Pos2::new(rect.min.x, rect.max.y - 0.5), Pos2::new(rect.max.x, rect.max.y - 0.5)], Stroke::new(0.5, palette.divider));
    p.line_segment([Pos2::new(mid_r.min.x, rect.min.y), Pos2::new(mid_r.min.x, rect.max.y)], Stroke::new(1.0, palette.divider));
    p.line_segment([Pos2::new(mid_r.max.x, rect.min.y), Pos2::new(mid_r.max.x, rect.max.y)], Stroke::new(1.0, palette.divider));

    let mut toggle_dir = false;
    if node.left_node.is_some() && paint_side_cell(ui, left_r, node, node.left_size, is_expanded, status_fg, palette, ("cmp_l", node_idx)) {
        toggle_dir = true;
    }
    if node.right_node.is_some() && paint_side_cell(ui, right_r, node, node.right_size, is_expanded, status_fg, palette, ("cmp_r", node_idx)) {
        toggle_dir = true;
    }

    // Center status badge + optional copy arrows
    let mut act = None;
    if !node.is_dir && node.status.is_changed() {
        let l2r_r = Rect::from_min_size(Pos2::new(mid_r.min.x + 6.0, mid_r.center().y - 9.0), Vec2::splat(18.0));
        let badge_pos = mid_r.center();
        let r2l_r = Rect::from_min_size(Pos2::new(mid_r.max.x - 24.0, mid_r.center().y - 9.0), Vec2::splat(18.0));

        if node.left_node.is_some() {
            let lresp = ui.interact(l2r_r, ui.scope_id().with(("l2r", node_idx)), Sense::click());
            if lresp.hovered() {
                ui.painter().rect_filled(l2r_r, CornerRadius::same(4), palette.hover);
            }
            paint_lucide(ui.painter(), Rect::from_center_size(l2r_r.center(), Vec2::splat(11.0)), LucideIcon::ArrowRight, palette.text_sec);
            if lresp.on_hover_text("Copy Left -> Right").clicked() {
                act = Some(CompareTreeAction::CopyLeftToRight(node.path.clone()));
            }
        }
        ui.painter().text(badge_pos, Align2::CENTER_CENTER, node.status.code(), FontId::monospace(10.5), status_fg);
        if node.right_node.is_some() {
            let rresp = ui.interact(r2l_r, ui.scope_id().with(("r2l", node_idx)), Sense::click());
            if rresp.hovered() {
                ui.painter().rect_filled(r2l_r, CornerRadius::same(4), palette.hover);
            }
            paint_lucide(ui.painter(), Rect::from_center_size(r2l_r.center(), Vec2::splat(11.0)), LucideIcon::ArrowLeft, palette.text_sec);
            if rresp.on_hover_text("Copy Right -> Left").clicked() {
                act = Some(CompareTreeAction::CopyRightToLeft(node.path.clone()));
            }
        }
    } else {
        ui.painter().text(mid_r.center(), Align2::CENTER_CENTER, node.status.code(), FontId::monospace(10.5), status_fg);
    }

    if toggle_dir || act.is_some() {
        return (act, toggle_dir);
    }

    if resp.double_clicked() {
        if node.is_dir {
            toggle_dir = true;
        } else {
            act = Some(CompareTreeAction::InspectFile(node_idx));
        }
    } else if resp.clicked() {
        act = Some(CompareTreeAction::SelectRow(node_idx));
    }
    (act, toggle_dir)
}

#[allow(clippy::too_many_arguments)]
fn paint_side_cell(
    ui: &mut Ui,
    rect: Rect,
    node: &TreeDiffNode,
    size: Option<u64>,
    is_expanded: bool,
    accent: Color32,
    palette: &CraftPalette,
    id_salt: (&str, usize),
) -> bool {
    let p = ui.painter();
    let indent = 10.0 + f32::from(node.depth) * 16.0;
    let mut toggled = false;

    if node.is_dir {
        let chev_r = Rect::from_min_size(Pos2::new(rect.min.x + indent, rect.center().y - 7.0), Vec2::splat(14.0));
        let resp = ui.interact(chev_r.expand(2.0), ui.scope_id().with(id_salt), Sense::click());
        let ic = if is_expanded { LucideIcon::ChevronDown } else { LucideIcon::ChevronRight };
        paint_lucide(p, chev_r, ic, palette.text_muted);
        if resp.clicked() {
            toggled = true;
        }
    }

    let ic_r = Rect::from_min_size(Pos2::new(rect.min.x + indent + 16.0, rect.center().y - 7.5), Vec2::splat(15.0));
    let file_ic = if node.is_dir { folder_icon_for_name(&node.name, is_expanded) } else { file_icon_for_path(&node.path) };
    paint_file_icon(p, ic_r, file_ic);

    let size_w = 72.0;
    let name_x = ic_r.max.x + 6.0;
    let name_max = (rect.max.x - size_w - 6.0).max(name_x + 12.0);
    let clip = Rect::from_min_max(Pos2::new(name_x, rect.min.y), Pos2::new(name_max, rect.max.y));
    let name_col = if node.status.is_changed() { accent } else { palette.text };
    ui.painter_at(clip).text(Pos2::new(name_x, rect.center().y), Align2::LEFT_CENTER, &node.name, FontId::proportional(12.0), name_col);

    if let Some(sz) = size {
        p.text(Pos2::new(rect.max.x - 10.0, rect.center().y), Align2::RIGHT_CENTER, format_bytes(sz), FontId::monospace(10.5), palette.text_muted);
    }
    toggled
}

fn status_colors(status: TreeDiffStatus, palette: &CraftPalette) -> (Color32, Color32) {
    match status {
        TreeDiffStatus::Same => (palette.text_muted, Color32::TRANSPARENT),
        TreeDiffStatus::Modified => (palette.warn, palette.warn_wash),
        TreeDiffStatus::LeftOnly => (palette.err, palette.err_wash),
        TreeDiffStatus::RightOnly => (palette.ok, palette.ok_wash),
        TreeDiffStatus::NewerLeft | TreeDiffStatus::NewerRight => (palette.info, palette.info_bg),
        TreeDiffStatus::TypeConflict => (palette.conflict_fg, palette.conflict_bg),
    }
}

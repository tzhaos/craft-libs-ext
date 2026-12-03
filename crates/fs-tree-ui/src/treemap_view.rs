//! Interactive Squarified Treemap canvas built on [`craft_fs_tree::layout_squarified_treemap`].
//!
//! Directly powers WizTree-style disk analyzers (`SpaceCraft`) and archive Space Lens (`ZipCraft`).

use craft_fs_tree::{FsTree, NodeId, RectF, TreemapOptions, TreemapTile, format_bytes, layout_squarified_treemap};
use craft_shell_ui::CraftPalette;
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::{TreeUiAction, category_color};

/// Renders an interactive Squarified Treemap filling the available area inside `ui`.
///
/// - Hovering highlights the deepest tile under the pointer and shows a rich path/size/share tooltip.
/// - Single click selects the node (`TreeUiAction::Select`).
/// - Double click drills down into directories (`TreeUiAction::DrillDown`) or activates files (`TreeUiAction::Activate`).
pub fn show_treemap_canvas(
    ui: &mut Ui,
    tree: &FsTree,
    scope: NodeId,
    selected: Option<NodeId>,
    options: &TreemapOptions,
    palette: &CraftPalette,
) -> Option<TreeUiAction> {
    let avail = ui.available_size();
    let size = Vec2::new(avail.x.max(120.0), avail.y.max(120.0));
    let (canvas_rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    p.rect_filled(canvas_rect, CornerRadius::same(6), palette.chip);

    let bounds =
        RectF::new(canvas_rect.min.x + 2.0, canvas_rect.min.y + 2.0, (canvas_rect.width() - 4.0).max(0.0), (canvas_rect.height() - 4.0).max(0.0));
    let tiles = layout_squarified_treemap(tree, scope, bounds, options);
    if tiles.is_empty() {
        p.text(canvas_rect.center(), Align2::CENTER_CENTER, "No sized items to visualize", FontId::proportional(12.0), palette.text_muted);
        return None;
    }

    let pointer_pos = resp.hover_pos();
    let hovered_tile = pointer_pos.and_then(|pos| find_deepest_tile(&tiles, pos));
    if hovered_tile.is_some() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    for tile in &tiles {
        let r = to_egui_rect(tile.rect);
        let is_selected = selected == Some(tile.node_id);
        let is_hovered = hovered_tile.is_some_and(|h| h.node_id == tile.node_id);
        paint_tile(ui, tree, tile, r, is_selected, is_hovered, palette);
    }

    if let Some(tile) = hovered_tile
        && let Some(node) = tree.node(tile.node_id)
    {
        let tip = format!(
            "{}\n{}  ({:.1}%)  ·  {}",
            if node.path.is_empty() { &node.name } else { &node.path },
            format_bytes(tile.size),
            tile.share * 100.0,
            if node.is_dir() { "Folder" } else { node.category.label() }
        );
        resp = resp.on_hover_text(tip);
    }

    let clicked_tile = resp.interact_pointer_pos().and_then(|pos| find_deepest_tile(&tiles, pos));
    if resp.double_clicked()
        && let Some(tile) = clicked_tile
    {
        return Some(if tile.is_dir { TreeUiAction::DrillDown(tile.node_id) } else { TreeUiAction::Activate(tile.node_id) });
    }
    if resp.clicked()
        && let Some(tile) = clicked_tile
    {
        let multi = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        return Some(TreeUiAction::Select { id: tile.node_id, multi });
    }
    None
}

fn find_deepest_tile(tiles: &[TreemapTile], pos: Pos2) -> Option<TreemapTile> {
    let mut best: Option<TreemapTile> = None;
    for &tile in tiles {
        if to_egui_rect(tile.rect).contains(pos) {
            match best {
                Some(prev) if tile.depth >= prev.depth => best = Some(tile),
                None => best = Some(tile),
                _ => {}
            }
        }
    }
    best
}

fn paint_tile(ui: &Ui, tree: &FsTree, tile: &TreemapTile, rect: Rect, is_selected: bool, is_hovered: bool, palette: &CraftPalette) {
    let p = ui.painter();
    let fill = if tile.is_dir {
        if palette.is_dark { Color32::from_rgb(0x22, 0x24, 0x2D) } else { Color32::from_rgb(0xE4, 0xE8, 0xF0) }
    } else {
        let base = category_color(tile.category, palette);
        if is_hovered { brighten(base, 18) } else { base }
    };

    let radius = CornerRadius::same(if tile.depth == 0 { 4 } else { 2 });
    p.rect_filled(rect, radius, fill);

    let border_col = if is_selected {
        palette.accent
    } else if is_hovered {
        palette.text
    } else {
        palette.panel
    };
    let border_w = if is_selected {
        2.0
    } else if is_hovered {
        1.5
    } else {
        0.8
    };
    p.rect_stroke(rect, radius, Stroke::new(border_w, border_col), StrokeKind::Inside);

    if !tile.is_dir
        && rect.width() >= 56.0
        && rect.height() >= 22.0
        && let Some(node) = tree.node(tile.node_id)
    {
        let text_col = Color32::WHITE;
        let clip = rect.shrink(3.0);
        let cp = ui.painter_at(clip);
        cp.text(Pos2::new(clip.min.x + 2.0, clip.min.y + 2.0), Align2::LEFT_TOP, &node.name, FontId::proportional(11.0), text_col);
        if rect.height() >= 36.0 {
            cp.text(
                Pos2::new(clip.min.x + 2.0, clip.min.y + 16.0),
                Align2::LEFT_TOP,
                format_bytes(tile.size),
                FontId::monospace(10.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 200),
            );
        }
    }
}

fn to_egui_rect(r: RectF) -> Rect {
    Rect::from_min_size(Pos2::new(r.x, r.y), Vec2::new(r.w, r.h))
}

fn brighten(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r().saturating_add(delta), c.g().saturating_add(delta), c.b().saturating_add(delta), c.a())
}

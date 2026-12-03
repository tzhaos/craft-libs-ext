//! Pure-Rust Squarified Treemap layout (Bruls, Huizing, van Wijk) for WizTree-style disk space
//! visualization and ZipCraft Space Lens.

use serde::{Deserialize, Serialize};

use crate::analytics::EntryCategory;
use crate::tree::{FsTree, NodeId};

/// Renderer-agnostic 2D rectangle in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[must_use]
    pub fn area(self) -> f32 {
        (self.w.max(0.0)) * (self.h.max(0.0))
    }

    #[must_use]
    pub fn shrink(self, inset: f32) -> Self {
        let d = inset * 2.0;
        if self.w <= d || self.h <= d {
            return Self::new(self.x, self.y, 0.0, 0.0);
        }
        Self::new(self.x + inset, self.y + inset, self.w - d, self.h - d)
    }
}

/// Controls recursion depth, minimum visible tile size, and padding for [`layout_squarified_treemap`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreemapOptions {
    /// Maximum directory recursion depth (1 = direct children only, 2–4 = nested cushion/hierarchical view).
    pub max_depth: usize,
    /// Minimum pixel area for emitting a tile (prevents sub-pixel noise on million-file drives).
    pub min_area: f32,
    /// Inner inset applied when recursing inside a directory tile.
    pub dir_padding: f32,
    /// Header height reserved at the top of expanded directory tiles when recursing.
    pub dir_header_height: f32,
    /// Use allocated/packed bytes instead of logical bytes.
    pub use_allocated: bool,
}

impl Default for TreemapOptions {
    fn default() -> Self {
        Self { max_depth: 3, min_area: 16.0, dir_padding: 1.5, dir_header_height: 0.0, use_allocated: false }
    }
}

/// Positioned treemap rectangle referencing a node in an [`FsTree`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreemapTile {
    pub node_id: NodeId,
    pub rect: RectF,
    pub depth: u16,
    pub size: u64,
    pub share: f32,
    pub category: EntryCategory,
    pub is_dir: bool,
}

/// Computes a squarified treemap layout for `scope` inside `bounds`.
#[must_use]
pub fn layout_squarified_treemap(tree: &FsTree, scope: NodeId, bounds: RectF, options: &TreemapOptions) -> Vec<TreemapTile> {
    let mut out = Vec::new();
    if bounds.w <= 1.0 || bounds.h <= 1.0 {
        return out;
    }
    let scope_total = node_metric(tree, scope, options.use_allocated);
    if scope_total == 0 {
        return out;
    }
    layout_level(tree, scope, bounds, 0, scope_total, options, &mut out);
    out
}

fn node_metric(tree: &FsTree, id: NodeId, use_allocated: bool) -> u64 {
    tree.node(id).map_or(0, |n| if use_allocated { n.effective_allocated() } else { n.effective_size() })
}

fn layout_level(tree: &FsTree, parent: NodeId, bounds: RectF, depth: usize, scope_total: u64, options: &TreemapOptions, out: &mut Vec<TreemapTile>) {
    if bounds.area() < options.min_area {
        return;
    }
    let mut weighted: Vec<(NodeId, u64)> = tree
        .children(parent)
        .iter()
        .copied()
        .filter_map(|cid| {
            let sz = node_metric(tree, cid, options.use_allocated);
            (sz > 0).then_some((cid, sz))
        })
        .collect();
    if weighted.is_empty() {
        return;
    }
    weighted.sort_by_key(|a| std::cmp::Reverse(a.1));

    let total_weight: f64 = weighted.iter().map(|(_, s)| *s as f64).sum();
    if total_weight <= 0.0 {
        return;
    }

    let total_area = f64::from(bounds.area());
    let mut areas: Vec<(NodeId, u64, f64)> = weighted.into_iter().map(|(id, sz)| (id, sz, (sz as f64 / total_weight) * total_area)).collect();

    let mut placed: Vec<(NodeId, u64, RectF)> = Vec::with_capacity(areas.len());
    squarify_slice(&mut areas, bounds, &mut placed);

    for (cid, sz, rect) in placed {
        if rect.area() < options.min_area {
            continue;
        }
        let Some(node) = tree.node(cid) else {
            continue;
        };
        let share = (sz as f64 / scope_total as f64).clamp(0.0, 1.0) as f32;
        let can_recurse = node.is_dir() && depth + 1 < options.max_depth && !node.children.is_empty();
        let inner_rect = if can_recurse {
            let inset = rect.shrink(options.dir_padding);
            RectF::new(inset.x, inset.y + options.dir_header_height, inset.w, (inset.h - options.dir_header_height).max(0.0))
        } else {
            RectF::default()
        };

        out.push(TreemapTile { node_id: cid, rect, depth: depth as u16, size: sz, share, category: node.category, is_dir: node.is_dir() });

        if can_recurse && inner_rect.area() >= options.min_area * 2.0 {
            layout_level(tree, cid, inner_rect, depth + 1, scope_total, options, out);
        }
    }
}

fn squarify_slice(items: &mut [(NodeId, u64, f64)], mut rem: RectF, out: &mut Vec<(NodeId, u64, RectF)>) {
    let mut start = 0usize;
    while start < items.len() && rem.w > 0.0 && rem.h > 0.0 {
        let short_side = f64::from(rem.w.min(rem.h));
        if short_side <= 0.0 {
            break;
        }
        let mut end = start + 1;
        let mut row_sum = items[start].2;
        let mut best_worst = worst_aspect(items[start..end].iter().map(|x| x.2), row_sum, short_side);

        while end < items.len() {
            let candidate_sum = row_sum + items[end].2;
            let candidate_worst = worst_aspect(items[start..=end].iter().map(|x| x.2), candidate_sum, short_side);
            if candidate_worst <= best_worst {
                row_sum = candidate_sum;
                best_worst = candidate_worst;
                end += 1;
            } else {
                break;
            }
        }

        rem = place_row(&items[start..end], row_sum, rem, out);
        start = end;
    }
}

fn worst_aspect(areas: impl Iterator<Item = f64>, sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let side_sq = side * side;
    let sum_sq = sum * sum;
    let mut max_ratio = 0.0f64;
    for a in areas {
        if a <= 0.0 {
            continue;
        }
        let r1 = (side_sq * a) / sum_sq;
        let r2 = sum_sq / (side_sq * a);
        max_ratio = max_ratio.max(r1.max(r2));
    }
    max_ratio
}

fn place_row(row: &[(NodeId, u64, f64)], row_sum: f64, rem: RectF, out: &mut Vec<(NodeId, u64, RectF)>) -> RectF {
    if row.is_empty() || row_sum <= 0.0 {
        return rem;
    }
    if rem.w >= rem.h {
        let strip_w = ((row_sum / f64::from(rem.h)) as f32).clamp(0.0, rem.w);
        let mut y = rem.y;
        for &(id, sz, area) in row {
            let h = if strip_w > 0.0 { (area as f32 / strip_w).min((rem.y + rem.h) - y) } else { 0.0 };
            out.push((id, sz, RectF::new(rem.x, y, strip_w, h.max(0.0))));
            y += h;
        }
        RectF::new(rem.x + strip_w, rem.y, (rem.w - strip_w).max(0.0), rem.h)
    } else {
        let strip_h = ((row_sum / f64::from(rem.w)) as f32).clamp(0.0, rem.h);
        let mut x = rem.x;
        for &(id, sz, area) in row {
            let w = if strip_h > 0.0 { (area as f32 / strip_h).min((rem.x + rem.w) - x) } else { 0.0 };
            out.push((id, sz, RectF::new(x, rem.y, w.max(0.0), strip_h)));
            x += w;
        }
        RectF::new(rem.x, rem.y + strip_h, rem.w, (rem.h - strip_h).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{FsTreeBuilder, RawEntry};

    #[test]
    fn treemap_tiles_cover_bounds_without_nan_or_overflow() {
        let mut b = FsTreeBuilder::new("root");
        b.push(RawEntry::file("video/movie.mp4", 600, 600));
        b.push(RawEntry::file("code/main.rs", 250, 250));
        b.push(RawEntry::file("docs/spec.pdf", 150, 150));
        let tree = b.build();

        let bounds = RectF::new(0.0, 0.0, 800.0, 500.0);
        let opts = TreemapOptions { max_depth: 1, min_area: 1.0, ..TreemapOptions::default() };
        let tiles = layout_squarified_treemap(&tree, tree.root(), bounds, &opts);
        assert_eq!(tiles.len(), 3);
        let covered: f32 = tiles.iter().map(|t| t.rect.area()).sum();
        assert!((covered - bounds.area()).abs() < 10.0);
        for t in &tiles {
            assert!(t.rect.x >= 0.0 && t.rect.y >= 0.0);
            assert!(t.rect.x + t.rect.w <= bounds.w + 0.5);
            assert!(t.rect.y + t.rect.h <= bounds.h + 0.5);
        }
    }
}

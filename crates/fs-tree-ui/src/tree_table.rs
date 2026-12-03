//! Virtualized expandable file-tree table with WizTree-style inline proportion bars,
//! Material file/folder icons, sortable headers, and optional tri-state checkboxes.

use std::collections::BTreeSet;

use craft_fs_tree::{FsNode, FsTree, NodeId, SortColumn, SortDirection, SortSpec, format_bytes, sort_node_ids};
use craft_icons::{LucideIcon, file_icon_for_path, folder_icon_for_name, paint_file_icon, paint_lucide};
use craft_shell_ui::{CheckState, CraftPalette, intent_checkbox, paint_hairline};
use egui::{Align, Align2, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::{TreeUiAction, TreeUiState, category_color};

/// Optional metadata columns rendered after the primary `Name` tree column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeColumn {
    /// WizTree-style inline horizontal percentage bar + numeric percent (`42.8%`).
    ProportionBar,
    LogicalSize,
    AllocatedSize,
    ItemCount,
    Modified,
    Category,
}

impl TreeColumn {
    #[must_use]
    pub const fn default_width(self) -> f32 {
        match self {
            Self::ProportionBar => 136.0,
            Self::LogicalSize => 86.0,
            Self::AllocatedSize => 86.0,
            Self::ItemCount => 68.0,
            Self::Modified => 124.0,
            Self::Category => 96.0,
        }
    }

    #[must_use]
    pub const fn header_label(self) -> &'static str {
        match self {
            Self::ProportionBar => "% of Parent",
            Self::LogicalSize => "Size",
            Self::AllocatedSize => "Allocated",
            Self::ItemCount => "Items",
            Self::Modified => "Modified",
            Self::Category => "Category",
        }
    }

    #[must_use]
    pub const fn sort_column(self) -> SortColumn {
        match self {
            Self::ProportionBar => SortColumn::Share,
            Self::LogicalSize => SortColumn::LogicalSize,
            Self::AllocatedSize => SortColumn::AllocatedSize,
            Self::ItemCount => SortColumn::ItemCount,
            Self::Modified => SortColumn::Modified,
            Self::Category => SortColumn::Kind,
        }
    }
}

/// Configuration for [`show_tree_table`].
#[derive(Clone, Debug)]
pub struct TreeTableConfig {
    pub columns: Vec<TreeColumn>,
    pub show_checkboxes: bool,
    pub row_height: f32,
    pub max_expand_depth: usize,
    pub use_allocated_for_bar: bool,
    pub empty_message: String,
}

impl Default for TreeTableConfig {
    fn default() -> Self {
        Self {
            columns: vec![TreeColumn::ProportionBar, TreeColumn::LogicalSize, TreeColumn::ItemCount, TreeColumn::Modified],
            show_checkboxes: false,
            row_height: 28.0,
            max_expand_depth: 12,
            use_allocated_for_bar: false,
            empty_message: "No items".to_owned(),
        }
    }
}

impl TreeTableConfig {
    /// Preset tailored for WizTree-style disk space analyzers (Name + % Bar + Size + Allocated + Items).
    #[must_use]
    pub fn disk_analyzer() -> Self {
        Self {
            columns: vec![TreeColumn::ProportionBar, TreeColumn::LogicalSize, TreeColumn::AllocatedSize, TreeColumn::ItemCount],
            ..Self::default()
        }
    }

    /// Preset tailored for archive & file browsers (Name + Size + Modified).
    #[must_use]
    pub fn file_browser() -> Self {
        Self { columns: vec![TreeColumn::LogicalSize, TreeColumn::Modified], ..Self::default() }
    }
}

/// Renders a virtualized, sortable, expandable file-tree table rooted at `scope`.
pub fn show_tree_table(
    ui: &mut Ui,
    tree: &FsTree,
    scope: NodeId,
    state: &mut TreeUiState,
    config: &TreeTableConfig,
    palette: &CraftPalette,
) -> Option<TreeUiAction> {
    let mut action = None;
    let total_w = ui.available_width().max(260.0);
    let cols_w: f32 = config.columns.iter().map(|c| c.default_width()).sum();
    let name_w = (total_w - 20.0 - cols_w).max(160.0);

    // Sortable table header
    if let Some(col) = show_header_row(ui, total_w, name_w, &config.columns, state.sort, palette) {
        state.sort.toggle_column(col);
        action = Some(TreeUiAction::SortChanged(state.sort));
    }
    paint_hairline(ui, palette.divider);

    let rows = build_visible_tree_rows(tree, scope, &state.expanded, state.sort, config.max_expand_depth);
    if rows.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(&config.empty_message).size(12.5).color(palette.text_muted));
        });
        return action;
    }

    state.hovered = None;
    let row_h = config.row_height.max(24.0);
    egui::ScrollArea::vertical().id_salt(("craft_fs_tree_table", scope.0)).auto_shrink([false, false]).show_rows(
        ui,
        row_h,
        rows.len(),
        |ui, range| {
            for row_idx in range {
                let (depth, node_id) = rows[row_idx];
                let Some(node) = tree.node(node_id) else {
                    continue;
                };
                let share = if config.use_allocated_for_bar { tree.allocated_share_of_parent(node_id) } else { tree.share_of_parent(node_id) };
                let row_ctx = RowRenderCtx {
                    node,
                    depth,
                    share,
                    total_w,
                    name_w,
                    row_h,
                    selected: state.selected.contains(&node_id),
                    expanded: state.expanded.contains(&node_id),
                    check_state: compute_check_state(tree, node_id, &state.checked),
                };
                let outcome = paint_tree_row(ui, &row_ctx, config, palette);
                if outcome.hovered {
                    state.hovered = Some(node_id);
                }
                if outcome.toggle_expand {
                    state.toggle_expand(node_id);
                }
                if let Some(a) = outcome.action {
                    action = Some(a);
                }
            }
        },
    );
    action
}

fn show_header_row(ui: &mut Ui, total_w: f32, name_w: f32, columns: &[TreeColumn], sort: SortSpec, palette: &CraftPalette) -> Option<SortColumn> {
    let mut clicked = None;
    Frame::new().fill(palette.panel_hdr).inner_margin(Margin::symmetric(10, 0)).show(ui, |ui| {
        ui.allocate_ui_with_layout(Vec2::new((total_w - 20.0).max(200.0), 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if header_cell(ui, "Name", name_w, sort.column == SortColumn::Name, sort.direction, palette) {
                clicked = Some(SortColumn::Name);
            }
            for &col in columns {
                let sc = col.sort_column();
                if header_cell(ui, col.header_label(), col.default_width(), sort.column == sc, sort.direction, palette) {
                    clicked = Some(sc);
                }
            }
        });
    });
    clicked
}

fn header_cell(ui: &mut Ui, label: &str, width: f32, active: bool, dir: SortDirection, palette: &CraftPalette) -> bool {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
    if resp.hovered() {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, CornerRadius::same(4), palette.hover);
    }
    let text = if active {
        let arrow = if dir == SortDirection::Ascending { " ▲" } else { " ▼" };
        format!("{label}{arrow}")
    } else {
        label.to_owned()
    };
    let col = if active { palette.text } else { palette.text_sec };
    ui.painter().text(Pos2::new(rect.min.x + 6.0, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(11.0), col);
    resp.clicked()
}

struct RowRenderCtx<'a> {
    node: &'a FsNode,
    depth: usize,
    share: f32,
    total_w: f32,
    name_w: f32,
    row_h: f32,
    selected: bool,
    expanded: bool,
    check_state: CheckState,
}

struct RowOutcome {
    action: Option<TreeUiAction>,
    toggle_expand: bool,
    hovered: bool,
}

fn paint_tree_row(ui: &mut Ui, ctx: &RowRenderCtx<'_>, config: &TreeTableConfig, palette: &CraftPalette) -> RowOutcome {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(ctx.total_w, ctx.row_h), Sense::click());
    let hovered = resp.hovered();
    if hovered {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let p = ui.painter();
    if ctx.selected {
        p.rect_filled(rect, 0.0, palette.selected);
    } else if hovered {
        p.rect_filled(rect, 0.0, palette.hover);
    }
    p.line_segment([Pos2::new(rect.min.x, rect.max.y - 0.5), Pos2::new(rect.max.x, rect.max.y - 0.5)], Stroke::new(0.5, palette.divider));

    let mut cursor_x = rect.min.x + 10.0 + (ctx.depth as f32) * 16.0;
    let mut toggle_expand = false;
    let mut action = None;

    if ctx.node.is_dir() && !ctx.node.children.is_empty() {
        let chev_r = Rect::from_min_size(Pos2::new(cursor_x, rect.center().y - 7.0), Vec2::splat(14.0));
        let chev_resp = ui.interact(chev_r.expand(3.0), ui.scope_id().with(("fs_exp", ctx.node.id.0)), Sense::click());
        let ic = if ctx.expanded { LucideIcon::ChevronDown } else { LucideIcon::ChevronRight };
        paint_lucide(p, chev_r, ic, palette.text_muted);
        if chev_resp.clicked() {
            toggle_expand = true;
        }
    }
    cursor_x += 17.0;

    if config.show_checkboxes {
        let chk_rect = Rect::from_min_size(Pos2::new(cursor_x, rect.center().y - 7.5), Vec2::splat(15.0));
        let chk_resp = ui.scope_builder(egui::UiBuilder::new().max_rect(chk_rect), |ui| intent_checkbox(ui, ctx.check_state, palette)).inner;
        if chk_resp.clicked() {
            action = Some(TreeUiAction::ToggleCheck(ctx.node.id));
        }
        cursor_x += 20.0;
    }

    let ic_r = Rect::from_min_size(Pos2::new(cursor_x, rect.center().y - 8.0), Vec2::splat(16.0));
    let file_ic = if ctx.node.is_dir() { folder_icon_for_name(&ctx.node.name, ctx.expanded) } else { file_icon_for_path(&ctx.node.path) };
    paint_file_icon(ui.painter(), ic_r, file_ic);
    cursor_x = ic_r.max.x + 7.0;

    let name_right = rect.min.x + 10.0 + ctx.name_w - 6.0;
    if name_right > cursor_x {
        let clip = Rect::from_min_max(Pos2::new(cursor_x, rect.min.y), Pos2::new(name_right, rect.max.y));
        ui.painter_at(clip).text(
            Pos2::new(cursor_x, rect.center().y),
            Align2::LEFT_CENTER,
            &ctx.node.name,
            FontId::proportional(12.0),
            if ctx.selected { palette.accent_text } else { palette.text },
        );
    }

    let mut col_x = rect.min.x + 10.0 + ctx.name_w;
    for &col in &config.columns {
        let w = col.default_width();
        let cell_r = Rect::from_min_size(Pos2::new(col_x, rect.min.y), Vec2::new(w, ctx.row_h));
        paint_metadata_cell(ui, cell_r, col, ctx.node, ctx.share, palette);
        col_x += w;
    }

    if toggle_expand || action.is_some() {
        return RowOutcome { action, toggle_expand, hovered };
    }

    let click_act = if resp.double_clicked() {
        if ctx.node.is_dir() { Some(TreeUiAction::DrillDown(ctx.node.id)) } else { Some(TreeUiAction::Activate(ctx.node.id)) }
    } else if resp.clicked() {
        let multi = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        Some(TreeUiAction::Select { id: ctx.node.id, multi })
    } else {
        None
    };
    RowOutcome { action: click_act, toggle_expand: false, hovered }
}

fn paint_metadata_cell(ui: &mut Ui, rect: Rect, col: TreeColumn, node: &FsNode, share: f32, palette: &CraftPalette) {
    let p = ui.painter();
    match col {
        TreeColumn::ProportionBar => {
            paint_proportion_bar_cell(p, rect, share, node, palette);
        }
        TreeColumn::LogicalSize => {
            p.text(
                Pos2::new(rect.min.x + 6.0, rect.center().y),
                Align2::LEFT_CENTER,
                format_bytes(node.effective_size()),
                FontId::monospace(11.0),
                palette.text_sec,
            );
        }
        TreeColumn::AllocatedSize => {
            p.text(
                Pos2::new(rect.min.x + 6.0, rect.center().y),
                Align2::LEFT_CENTER,
                format_bytes(node.effective_allocated()),
                FontId::monospace(11.0),
                palette.text_muted,
            );
        }
        TreeColumn::ItemCount => {
            let txt = if node.is_dir() { node.subtree_files.to_string() } else { "1".to_owned() };
            p.text(Pos2::new(rect.min.x + 6.0, rect.center().y), Align2::LEFT_CENTER, txt, FontId::monospace(11.0), palette.text_muted);
        }
        TreeColumn::Modified => {
            let txt = node.modified_label.get(..16).unwrap_or(&node.modified_label);
            p.text(Pos2::new(rect.min.x + 6.0, rect.center().y), Align2::LEFT_CENTER, txt, FontId::monospace(10.5), palette.text_muted);
        }
        TreeColumn::Category => {
            let txt = if node.is_dir() { "Folder" } else { node.category.label() };
            p.text(Pos2::new(rect.min.x + 6.0, rect.center().y), Align2::LEFT_CENTER, txt, FontId::proportional(11.0), palette.text_muted);
        }
    }
}

/// Paints a WizTree-style inline proportion progress bar + right-aligned percentage label.
fn paint_proportion_bar_cell(painter: &egui::Painter, rect: Rect, share: f32, node: &FsNode, palette: &CraftPalette) {
    let clamped = share.clamp(0.0, 1.0);
    let pct_w = 44.0;
    let bar_w = (rect.width() - pct_w - 14.0).max(24.0);
    let bar_h = 10.0;
    let bar_r = Rect::from_min_size(Pos2::new(rect.min.x + 6.0, (rect.center().y - bar_h * 0.5).round()), Vec2::new(bar_w, bar_h));

    painter.rect_filled(bar_r, CornerRadius::same(3), palette.chip);
    if clamped > 0.001 {
        let fill_w = (bar_w * clamped).max(2.0);
        let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(fill_w, bar_h));
        let bar_col = if node.is_dir() { palette.accent } else { category_color(node.category, palette) };
        painter.rect_filled(fill_r, CornerRadius::same(3), bar_col);
    }
    painter.rect_stroke(bar_r, CornerRadius::same(3), Stroke::new(0.8, palette.border), egui::StrokeKind::Inside);

    let pct_txt = format!("{:.1}%", clamped * 100.0);
    painter.text(
        Pos2::new(rect.max.x - 6.0, rect.center().y),
        Align2::RIGHT_CENTER,
        pct_txt,
        FontId::monospace(10.5),
        if clamped >= 0.25 { palette.text } else { palette.text_sec },
    );
}

fn build_visible_tree_rows(tree: &FsTree, scope: NodeId, expanded: &BTreeSet<NodeId>, sort: SortSpec, max_depth: usize) -> Vec<(usize, NodeId)> {
    let mut out = Vec::new();
    append_children(tree, scope, 0, expanded, sort, max_depth, &mut out);
    out
}

fn append_children(
    tree: &FsTree,
    parent: NodeId,
    depth: usize,
    expanded: &BTreeSet<NodeId>,
    sort: SortSpec,
    max_depth: usize,
    out: &mut Vec<(usize, NodeId)>,
) {
    let mut children = tree.children(parent).to_vec();
    sort_node_ids(tree, &mut children, sort);
    for cid in children {
        out.push((depth, cid));
        if depth < max_depth && expanded.contains(&cid) && tree.node(cid).is_some_and(FsNode::is_dir) {
            append_children(tree, cid, depth + 1, expanded, sort, max_depth, out);
        }
    }
}

fn compute_check_state(tree: &FsTree, id: NodeId, checked: &BTreeSet<NodeId>) -> CheckState {
    if checked.contains(&id) {
        return CheckState::Checked;
    }
    let Some(node) = tree.node(id) else {
        return CheckState::Unchecked;
    };
    if !node.is_dir() || node.children.is_empty() {
        return CheckState::Unchecked;
    }
    let any_child = node.children.iter().any(|c| checked.contains(c));
    if any_child { CheckState::Indeterminate } else { CheckState::Unchecked }
}

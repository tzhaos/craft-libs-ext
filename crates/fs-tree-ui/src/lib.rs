//! Reusable `egui` file-tree, disk-proportion bar, interactive squarified treemap,
//! Finder-style Grid/Miller views, breadcrumb bar, and dual-pane Compare tree built on
//! [`craft_fs_tree`], [`craft_icons`], and [`craft_shell_ui`].

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod breadcrumb;
pub mod browser_views;
pub mod compare_tree;
pub mod tree_table;
pub mod treemap_view;

use std::collections::BTreeSet;

use craft_fs_tree::{EntryCategory, NodeId, SortSpec};
use craft_shell_ui::CraftPalette;
use egui::Color32;

pub use crate::breadcrumb::{BreadcrumbAction, BreadcrumbSpec, show_breadcrumb_bar};
pub use crate::browser_views::{show_grid_view, show_miller_columns};
pub use crate::compare_tree::{CompareTreeAction, show_dual_compare_tree};
pub use crate::tree_table::{TreeColumn, TreeTableConfig, show_tree_table};
pub use crate::treemap_view::show_treemap_canvas;

/// Presentation mode switcher for multi-view file browsers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreeViewMode {
    Grid,
    #[default]
    List,
    Column,
    Treemap,
}

/// Shared UI interaction state for [`show_tree_table`], [`show_treemap_canvas`], and browser views.
#[derive(Clone, Debug, Default)]
pub struct TreeUiState {
    pub view_mode: TreeViewMode,
    pub sort: SortSpec,
    pub expanded: BTreeSet<NodeId>,
    pub selected: BTreeSet<NodeId>,
    pub checked: BTreeSet<NodeId>,
    pub hovered: Option<NodeId>,
}

impl TreeUiState {
    /// Returns the single primary selected node, if any.
    #[must_use]
    pub fn primary_selection(&self) -> Option<NodeId> {
        self.selected.iter().next().copied()
    }

    pub fn select_single(&mut self, id: NodeId) {
        self.selected.clear();
        self.selected.insert(id);
    }

    pub fn toggle_select(&mut self, id: NodeId) {
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
    }

    pub fn toggle_expand(&mut self, id: NodeId) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
    }
}

/// Unified interaction event emitted by file-tree, treemap, grid, and Miller column widgets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeUiAction {
    Select { id: NodeId, multi: bool },
    Activate(NodeId),
    DrillDown(NodeId),
    ToggleCheck(NodeId),
    SortChanged(SortSpec),
}

/// Muted ArtCraft mineral fill color representing an [`EntryCategory`] in proportion bars and treemaps.
#[must_use]
pub const fn category_color(category: EntryCategory, palette: &CraftPalette) -> Color32 {
    if palette.is_dark {
        match category {
            EntryCategory::Media => Color32::from_rgb(0x6E, 0x5B, 0x9E),
            EntryCategory::CodeText => Color32::from_rgb(0x46, 0x6A, 0xA8),
            EntryCategory::Documents => Color32::from_rgb(0x3B, 0x7D, 0x62),
            EntryCategory::Archives => Color32::from_rgb(0x9E, 0x7A, 0x3A),
            EntryCategory::Binary => Color32::from_rgb(0x9B, 0x4E, 0x56),
            EntryCategory::SystemJunk => Color32::from_rgb(0x55, 0x58, 0x66),
            EntryCategory::Other => Color32::from_rgb(0x4A, 0x64, 0x78),
        }
    } else {
        match category {
            EntryCategory::Media => Color32::from_rgb(0x88, 0x73, 0xBA),
            EntryCategory::CodeText => Color32::from_rgb(0x4E, 0x73, 0xB8),
            EntryCategory::Documents => Color32::from_rgb(0x4B, 0x94, 0x74),
            EntryCategory::Archives => Color32::from_rgb(0xC2, 0x96, 0x4B),
            EntryCategory::Binary => Color32::from_rgb(0xBA, 0x5E, 0x66),
            EntryCategory::SystemJunk => Color32::from_rgb(0x9A, 0xA2, 0xB2),
            EntryCategory::Other => Color32::from_rgb(0x69, 0x85, 0x9B),
        }
    }
}

pub(crate) fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return text.to_owned();
    }
    let head = (max_chars - 1) / 2;
    let tail = max_chars - 1 - head;
    let mut out = String::with_capacity(text.len());
    for &c in &chars[..head] {
        out.push(c);
    }
    out.push('…');
    for &c in &chars[chars.len() - tail..] {
        out.push(c);
    }
    out
}

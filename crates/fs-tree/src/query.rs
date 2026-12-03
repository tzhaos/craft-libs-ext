//! Sorting, multi-dimensional filtering, `nucleo-matcher` fuzzy search, and folder navigation history.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as MatcherConfig, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};

use crate::analytics::EntryCategory;
use crate::tree::{FsTree, NodeId};

/// Sort column for file tree tables and browsers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortColumn {
    #[default]
    Name,
    LogicalSize,
    AllocatedSize,
    Share,
    Modified,
    Kind,
    ItemCount,
}

/// Sort direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

impl SortDirection {
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// Sorting specification applied to sibling lists or flat search results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: SortColumn,
    pub direction: SortDirection,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { column: SortColumn::Name, direction: SortDirection::Ascending, folders_first: true }
    }
}

impl SortSpec {
    /// Toggles direction when clicking the active column, or switches to `col` with a sensible default direction.
    pub fn toggle_column(&mut self, col: SortColumn) {
        if self.column == col {
            self.direction = self.direction.toggle();
        } else {
            self.column = col;
            self.direction = match col {
                SortColumn::LogicalSize | SortColumn::AllocatedSize | SortColumn::Share | SortColumn::ItemCount | SortColumn::Modified => {
                    SortDirection::Descending
                }
                SortColumn::Name | SortColumn::Kind => SortDirection::Ascending,
            };
        }
    }
}

/// Multi-dimensional filter applied across an [`FsTree`] subtree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeFilter {
    pub query: String,
    pub categories: Vec<EntryCategory>,
    pub extensions: BTreeSet<String>,
    pub min_size: Option<u64>,
    pub encrypted_only: bool,
    pub hide_junk: bool,
}

impl TreeFilter {
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.query.trim().is_empty()
            || !self.categories.is_empty()
            || !self.extensions.is_empty()
            || self.min_size.is_some()
            || self.encrypted_only
            || self.hide_junk
    }

    pub fn clear(&mut self) {
        self.query.clear();
        self.categories.clear();
        self.extensions.clear();
        self.min_size = None;
        self.encrypted_only = false;
        self.hide_junk = false;
    }

    #[must_use]
    pub fn matches_node(&self, tree: &FsTree, id: NodeId) -> bool {
        let Some(node) = tree.node(id) else {
            return false;
        };
        if self.hide_junk && node.flags.system_junk {
            return false;
        }
        if self.encrypted_only && !node.flags.encrypted {
            return false;
        }
        if let Some(min_sz) = self.min_size
            && node.effective_size() < min_sz
        {
            return false;
        }
        if !self.categories.is_empty() && (node.is_dir() || !self.categories.contains(&node.category)) {
            return false;
        }
        if !self.extensions.is_empty() {
            if node.is_dir() {
                return false;
            }
            let ext = node.extension().map(|e| format!(".{}", e.to_ascii_lowercase())).unwrap_or_default();
            if !self.extensions.contains(&ext) {
                return false;
            }
        }
        true
    }
}

/// Sorts `ids` in place using `spec` against `tree`.
pub fn sort_node_ids(tree: &FsTree, ids: &mut [NodeId], spec: SortSpec) {
    ids.sort_by(|&a_id, &b_id| {
        let (Some(a), Some(b)) = (tree.node(a_id), tree.node(b_id)) else {
            return Ordering::Equal;
        };
        if spec.folders_first {
            let folder_ord = b.is_dir().cmp(&a.is_dir());
            if folder_ord != Ordering::Equal {
                return folder_ord;
            }
        }
        let primary = match spec.column {
            SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortColumn::LogicalSize | SortColumn::Share => a.effective_size().cmp(&b.effective_size()),
            SortColumn::AllocatedSize => a.effective_allocated().cmp(&b.effective_allocated()),
            SortColumn::Modified => a.modified_ms.cmp(&b.modified_ms).then_with(|| a.modified_label.cmp(&b.modified_label)),
            SortColumn::Kind => a.category.cmp(&b.category).then_with(|| a.extension().cmp(&b.extension())),
            SortColumn::ItemCount => a.subtree_files.cmp(&b.subtree_files),
        };
        let ordered = if spec.direction == SortDirection::Ascending { primary } else { primary.reverse() };
        ordered.then_with(|| a.name.cmp(&b.name))
    });
}

/// Performs fast fuzzy path matching under `scope` using `nucleo-matcher`, ranked by score descending.
#[must_use]
pub fn fuzzy_search(tree: &FsTree, scope: NodeId, query: &str, max_results: usize) -> Vec<NodeId> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let pattern = Pattern::new(trimmed, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy);
    let mut matcher = Matcher::new(MatcherConfig::DEFAULT.match_paths());
    let mut scratch = Vec::new();
    let mut scored: Vec<(u32, NodeId)> = Vec::new();

    let mut stack = vec![scope];
    while let Some(id) = stack.pop() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        if id != scope {
            let haystack = Utf32Str::new(&node.path, &mut scratch);
            if let Some(score) = pattern.score(haystack, &mut matcher) {
                scored.push((score, id));
            }
        }
        for &child in &node.children {
            stack.push(child);
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if max_results > 0 {
        scored.truncate(max_results);
    }
    scored.into_iter().map(|(_, id)| id).collect()
}

/// Returns filtered and sorted nodes underneath `scope`.
/// When `filter` has an active query or non-directory criteria, searches recursively; otherwise lists direct children.
#[must_use]
pub fn filter_subtree(tree: &FsTree, scope: NodeId, filter: &TreeFilter, sort: SortSpec) -> Vec<NodeId> {
    let query = filter.query.trim();
    if !query.is_empty() {
        let hits = fuzzy_search(tree, scope, query, 2_000);
        return hits.into_iter().filter(|&id| filter.matches_node(tree, id)).collect();
    }
    if filter.is_active() {
        let mut matches = Vec::new();
        let mut stack = vec![scope];
        while let Some(id) = stack.pop() {
            let Some(node) = tree.node(id) else {
                continue;
            };
            if id != scope && filter.matches_node(tree, id) {
                matches.push(id);
            }
            for &child in &node.children {
                stack.push(child);
            }
        }
        sort_node_ids(tree, &mut matches, sort);
        return matches;
    }

    let mut kids = tree.children(scope).to_vec();
    sort_node_ids(tree, &mut kids, sort);
    kids
}

/// Back/Forward/Up directory path navigation history shared across browsers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavHistory {
    pub current: String,
    pub back: Vec<String>,
    pub forward: Vec<String>,
}

impl NavHistory {
    pub fn navigate(&mut self, target: impl Into<String>) {
        let next = target.into();
        if next == self.current {
            return;
        }
        let prev = std::mem::replace(&mut self.current, next);
        self.back.push(prev);
        self.forward.clear();
    }

    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.current, prev);
        self.forward.push(cur);
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.current, next);
        self.back.push(cur);
        true
    }

    pub fn go_up(&mut self) -> bool {
        if self.current.is_empty() {
            return false;
        }
        let parent = self.current.rsplit_once('/').map_or_else(String::new, |(p, _)| p.to_owned());
        self.navigate(parent);
        true
    }

    #[must_use]
    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    #[must_use]
    pub fn can_go_up(&self) -> bool {
        !self.current.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{FsTreeBuilder, RawEntry};

    #[test]
    fn fuzzy_search_and_nav_history_work() {
        let mut b = FsTreeBuilder::new("repo");
        b.push(RawEntry::file("crates/fs-tree/src/treemap.rs", 5_000, 5_000));
        b.push(RawEntry::file("crates/fs-tree/src/diff.rs", 3_000, 3_000));
        b.push(RawEntry::file("assets/logo.png", 90_000, 90_000));
        let tree = b.build();

        let hits = fuzzy_search(&tree, tree.root(), "tmap", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(tree.node(hits[0]).expect("hit").name, "treemap.rs");

        let mut nav = NavHistory::default();
        nav.navigate("crates/fs-tree");
        assert!(nav.can_go_back());
        assert!(nav.go_up());
        assert_eq!(nav.current, "crates");
        assert!(nav.go_back());
        assert_eq!(nav.current, "crates/fs-tree");
        assert!(nav.go_forward());
        assert_eq!(nav.current, "crates");
    }
}

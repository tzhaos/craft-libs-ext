//! Generic two-tree comparison engine (`CompareCraft` folder diff & `ZipCraft` archive diff).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::format_bytes;
use crate::tree::{FsNode, FsTree, NodeId};

/// Matching policy used when comparing two files at the same relative path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComparePolicy {
    /// Files match if their logical byte sizes match.
    SizeOnly,
    /// Files match if logical size matches and modification timestamps are within `tolerance_ms` (when both present).
    SizeAndMtime { tolerance_ms: i64 },
    /// Files match if logical size matches and content hashes/CRCs match (when both present).
    #[default]
    SizeAndHash,
}

/// Comparison status of a single aligned node in [`TreeDiff`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TreeDiffStatus {
    Same,
    Modified,
    LeftOnly,
    RightOnly,
    NewerLeft,
    NewerRight,
    TypeConflict,
}

impl TreeDiffStatus {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Same => "=",
            Self::Modified => "M",
            Self::LeftOnly => "L",
            Self::RightOnly => "R",
            Self::NewerLeft => "<",
            Self::NewerRight => ">",
            Self::TypeConflict => "!",
        }
    }

    #[must_use]
    pub const fn is_changed(self) -> bool {
        !matches!(self, Self::Same)
    }
}

/// Filter mode for displaying [`TreeDiff`] rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreeDiffFilter {
    #[default]
    All,
    DifferencesOnly,
    SameOnly,
    LeftOnly,
    RightOnly,
    ModifiedOnly,
}

impl TreeDiffFilter {
    #[must_use]
    pub const fn matches(self, status: TreeDiffStatus) -> bool {
        match self {
            Self::All => true,
            Self::DifferencesOnly => status.is_changed(),
            Self::SameOnly => matches!(status, TreeDiffStatus::Same),
            Self::LeftOnly => matches!(status, TreeDiffStatus::LeftOnly),
            Self::RightOnly => matches!(status, TreeDiffStatus::RightOnly),
            Self::ModifiedOnly => {
                matches!(status, TreeDiffStatus::Modified | TreeDiffStatus::NewerLeft | TreeDiffStatus::NewerRight | TreeDiffStatus::TypeConflict)
            }
        }
    }
}

/// Single aligned node in a [`TreeDiff`] (directory or file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDiffNode {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: u16,
    pub status: TreeDiffStatus,
    pub left_node: Option<NodeId>,
    pub right_node: Option<NodeId>,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_modified_ms: Option<i64>,
    pub right_modified_ms: Option<i64>,
    pub left_hash: Option<String>,
    pub right_hash: Option<String>,
    pub children: Vec<usize>,
}

/// Aggregate file-level counts for a [`TreeDiff`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDiffSummary {
    pub same: usize,
    pub modified: usize,
    pub left_only: usize,
    pub right_only: usize,
    pub newer_left: usize,
    pub newer_right: usize,
    pub conflicts: usize,
}

impl TreeDiffSummary {
    #[must_use]
    pub const fn total_differences(&self) -> usize {
        self.modified + self.left_only + self.right_only + self.newer_left + self.newer_right + self.conflicts
    }
}

/// Complete hierarchical comparison between two [`FsTree`]s (`left` vs `right`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDiff {
    pub left_label: String,
    pub right_label: String,
    pub nodes: Vec<TreeDiffNode>,
    pub roots: Vec<usize>,
    pub summary: TreeDiffSummary,
}

impl TreeDiff {
    /// Returns flattened visible node indices respecting `expanded` folder paths and `filter`.
    #[must_use]
    pub fn visible_rows(&self, expanded: &BTreeSet<String>, filter: TreeDiffFilter) -> Vec<usize> {
        let mut out = Vec::new();
        for &root_idx in &self.roots {
            self.collect_visible(root_idx, expanded, filter, &mut out);
        }
        out
    }

    fn collect_visible(&self, idx: usize, expanded: &BTreeSet<String>, filter: TreeDiffFilter, out: &mut Vec<usize>) {
        let Some(node) = self.nodes.get(idx) else {
            return;
        };
        if !filter.matches(node.status) {
            return;
        }
        out.push(idx);
        if node.is_dir && expanded.contains(&node.path) {
            for &child in &node.children {
                self.collect_visible(child, expanded, filter, out);
            }
        }
    }

    /// Returns paths present on the right side that are added or modified relative to the left side.
    #[must_use]
    pub fn changed_right_paths(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|n| !n.is_dir && matches!(n.status, TreeDiffStatus::RightOnly | TreeDiffStatus::Modified | TreeDiffStatus::NewerRight))
            .map(|n| n.path.clone())
            .collect()
    }

    /// Exports a clean Markdown diff report suitable for release verification or CI logs.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Tree Comparison Report\n\n");
        out.push_str(&format!("- **Left**: `{}`\n", self.left_label));
        out.push_str(&format!("- **Right**: `{}`\n", self.right_label));
        out.push_str(&format!(
            "- **Summary**: `={} same`, `~{} modified`, `L{} left-only`, `R{} right-only`, `<{} newer-left`, `>{} newer-right`\n\n",
            self.summary.same,
            self.summary.modified,
            self.summary.left_only,
            self.summary.right_only,
            self.summary.newer_left,
            self.summary.newer_right
        ));
        out.push_str("| Status | Path | Left Size | Right Size |\n|---|---|---|---|\n");
        for node in self.nodes.iter().filter(|n| !n.is_dir && n.status.is_changed()) {
            let l = node.left_size.map(format_bytes).unwrap_or_else(|| "—".to_owned());
            let r = node.right_size.map(format_bytes).unwrap_or_else(|| "—".to_owned());
            out.push_str(&format!("| `{}` | `{}` | {} | {} |\n", node.status.code(), node.path, l, r));
        }
        out
    }

    /// Exports a CSV summary of all file rows.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::from("status,path,left_bytes,right_bytes\n");
        for node in self.nodes.iter().filter(|n| !n.is_dir) {
            let l = node.left_size.map(|s| s.to_string()).unwrap_or_default();
            let r = node.right_size.map(|s| s.to_string()).unwrap_or_default();
            let escaped = node.path.replace('"', "\"\"");
            out.push_str(&format!("{},\"{}\",{},{}\n", node.status.code(), escaped, l, r));
        }
        out
    }
}

/// Compares `left` and `right` [`FsTree`]s into an aligned hierarchical [`TreeDiff`].
#[must_use]
pub fn diff_trees(left: &FsTree, right: &FsTree, policy: ComparePolicy) -> TreeDiff {
    let mut nodes = Vec::new();
    let mut summary = TreeDiffSummary::default();
    let roots = compare_children(left, Some(left.root()), right, Some(right.root()), 0, policy, &mut nodes, &mut summary);
    TreeDiff { left_label: left.root_label.clone(), right_label: right.root_label.clone(), nodes, roots, summary }
}

#[allow(clippy::too_many_arguments)]
fn compare_children(
    left: &FsTree,
    left_parent: Option<NodeId>,
    right: &FsTree,
    right_parent: Option<NodeId>,
    depth: u16,
    policy: ComparePolicy,
    nodes: &mut Vec<TreeDiffNode>,
    summary: &mut TreeDiffSummary,
) -> Vec<usize> {
    let mut map: BTreeMap<String, (Option<NodeId>, Option<NodeId>)> = BTreeMap::new();
    if let Some(lp) = left_parent {
        for &cid in left.children(lp) {
            if let Some(n) = left.node(cid) {
                map.entry(n.name.clone()).or_default().0 = Some(cid);
            }
        }
    }
    if let Some(rp) = right_parent {
        for &cid in right.children(rp) {
            if let Some(n) = right.node(cid) {
                map.entry(n.name.clone()).or_default().1 = Some(cid);
            }
        }
    }

    let mut entries: Vec<(bool, String, Option<NodeId>, Option<NodeId>)> = map
        .into_iter()
        .map(|(name, (l_id, r_id))| {
            let l_dir = l_id.and_then(|id| left.node(id)).is_some_and(FsNode::is_dir);
            let r_dir = r_id.and_then(|id| right.node(id)).is_some_and(FsNode::is_dir);
            (l_dir || r_dir, name, l_id, r_id)
        })
        .collect();
    // Sort folders first, then alphabetically.
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));

    let mut indices = Vec::with_capacity(entries.len());
    for (_, name, l_id, r_id) in entries {
        let l_node = l_id.and_then(|id| left.node(id));
        let r_node = r_id.and_then(|id| right.node(id));
        let path = l_node.or(r_node).map(|n| n.path.clone()).unwrap_or_else(|| name.clone());

        let (is_dir, status, children) = match (l_node, r_node) {
            (Some(ln), Some(rn)) if ln.is_dir() && rn.is_dir() => {
                let kids = compare_children(left, l_id, right, r_id, depth.saturating_add(1), policy, nodes, summary);
                let dir_status = rollup_dir_status(&kids, nodes);
                (true, dir_status, kids)
            }
            (Some(ln), Some(rn)) if ln.is_dir() != rn.is_dir() => {
                summary.conflicts += 1;
                (false, TreeDiffStatus::TypeConflict, Vec::new())
            }
            (Some(ln), Some(rn)) => {
                let st = classify_file_pair(ln, rn, policy);
                record_file_summary(st, summary);
                (false, st, Vec::new())
            }
            (Some(ln), None) => {
                if ln.is_dir() {
                    let kids = compare_children(left, l_id, right, None, depth.saturating_add(1), policy, nodes, summary);
                    (true, TreeDiffStatus::LeftOnly, kids)
                } else {
                    summary.left_only += 1;
                    (false, TreeDiffStatus::LeftOnly, Vec::new())
                }
            }
            (None, Some(rn)) => {
                if rn.is_dir() {
                    let kids = compare_children(left, None, right, r_id, depth.saturating_add(1), policy, nodes, summary);
                    (true, TreeDiffStatus::RightOnly, kids)
                } else {
                    summary.right_only += 1;
                    (false, TreeDiffStatus::RightOnly, Vec::new())
                }
            }
            (None, None) => continue,
        };

        let idx = nodes.len();
        nodes.push(TreeDiffNode {
            path,
            name,
            is_dir,
            depth,
            status,
            left_node: l_id,
            right_node: r_id,
            left_size: l_node.map(FsNode::effective_size),
            right_size: r_node.map(FsNode::effective_size),
            left_modified_ms: l_node.and_then(|n| n.modified_ms),
            right_modified_ms: r_node.and_then(|n| n.modified_ms),
            left_hash: l_node.and_then(|n| n.hash.clone()),
            right_hash: r_node.and_then(|n| n.hash.clone()),
            children,
        });
        indices.push(idx);
    }
    indices
}

fn classify_file_pair(left: &FsNode, right: &FsNode, policy: ComparePolicy) -> TreeDiffStatus {
    let same_size = left.logical_size == right.logical_size;
    match policy {
        ComparePolicy::SizeOnly => {
            if same_size {
                TreeDiffStatus::Same
            } else {
                TreeDiffStatus::Modified
            }
        }
        ComparePolicy::SizeAndHash => {
            let same_hash = match (&left.hash, &right.hash) {
                (Some(lh), Some(rh)) if !lh.is_empty() && !rh.is_empty() => lh.eq_ignore_ascii_case(rh),
                _ => true,
            };
            if same_size && same_hash { TreeDiffStatus::Same } else { classify_timestamp_direction(left.modified_ms, right.modified_ms, 0) }
        }
        ComparePolicy::SizeAndMtime { tolerance_ms } => {
            if same_size {
                match (left.modified_ms, right.modified_ms) {
                    (Some(lm), Some(rm)) if (lm - rm).abs() > tolerance_ms => classify_timestamp_direction(Some(lm), Some(rm), tolerance_ms),
                    _ => TreeDiffStatus::Same,
                }
            } else {
                classify_timestamp_direction(left.modified_ms, right.modified_ms, tolerance_ms)
            }
        }
    }
}

fn classify_timestamp_direction(left_ms: Option<i64>, right_ms: Option<i64>, tolerance_ms: i64) -> TreeDiffStatus {
    match (left_ms, right_ms) {
        (Some(l), Some(r)) if l - r > tolerance_ms => TreeDiffStatus::NewerLeft,
        (Some(l), Some(r)) if r - l > tolerance_ms => TreeDiffStatus::NewerRight,
        _ => TreeDiffStatus::Modified,
    }
}

fn rollup_dir_status(children: &[usize], nodes: &[TreeDiffNode]) -> TreeDiffStatus {
    let any_changed = children.iter().filter_map(|&i| nodes.get(i)).any(|n| n.status.is_changed());
    if any_changed { TreeDiffStatus::Modified } else { TreeDiffStatus::Same }
}

fn record_file_summary(status: TreeDiffStatus, summary: &mut TreeDiffSummary) {
    match status {
        TreeDiffStatus::Same => summary.same += 1,
        TreeDiffStatus::Modified => summary.modified += 1,
        TreeDiffStatus::LeftOnly => summary.left_only += 1,
        TreeDiffStatus::RightOnly => summary.right_only += 1,
        TreeDiffStatus::NewerLeft => summary.newer_left += 1,
        TreeDiffStatus::NewerRight => summary.newer_right += 1,
        TreeDiffStatus::TypeConflict => summary.conflicts += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{FsTreeBuilder, RawEntry};

    #[test]
    fn diff_trees_detects_added_removed_modified_and_exports_markdown() {
        let mut lb = FsTreeBuilder::new("v1");
        lb.push(RawEntry { path: "src/a.rs".into(), logical_size: 100, hash: Some("aaa".into()), ..RawEntry::default() });
        lb.push(RawEntry { path: "src/b.rs".into(), logical_size: 200, hash: Some("bbb".into()), ..RawEntry::default() });
        lb.push(RawEntry { path: "old.txt".into(), logical_size: 50, ..RawEntry::default() });

        let mut rb = FsTreeBuilder::new("v2");
        rb.push(RawEntry { path: "src/a.rs".into(), logical_size: 100, hash: Some("aaa".into()), ..RawEntry::default() });
        rb.push(RawEntry { path: "src/b.rs".into(), logical_size: 220, hash: Some("ccc".into()), ..RawEntry::default() });
        rb.push(RawEntry { path: "new.txt".into(), logical_size: 80, ..RawEntry::default() });

        let diff = diff_trees(&lb.build(), &rb.build(), ComparePolicy::SizeAndHash);
        assert_eq!(diff.summary.same, 1);
        assert_eq!(diff.summary.modified, 1);
        assert_eq!(diff.summary.left_only, 1);
        assert_eq!(diff.summary.right_only, 1);
        let md = diff.to_markdown();
        assert!(md.contains("src/b.rs"));
        assert!(md.contains("new.txt"));
        assert!(!md.contains("src/a.rs"));
    }
}

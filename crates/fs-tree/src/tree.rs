//! Arena-backed filesystem and virtual archive tree with O(N) bottom-up size & count rollups.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::analytics::{EntryCategory, classify_path};

/// Compact arena index referencing a node inside an [`FsTree`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NodeId(pub u32);

impl NodeId {
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Kind of filesystem or virtual entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeKind {
    Directory,
    #[default]
    File,
    Symlink,
}

/// Lightweight attribute flags carried by each [`FsNode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFlags {
    pub hidden: bool,
    pub encrypted: bool,
    pub read_only: bool,
    pub system_junk: bool,
}

/// Single node inside an [`FsTree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    /// Normalized POSIX relative path (`""` for root, `"src/main.rs"` for nested entries).
    pub path: String,
    pub kind: NodeKind,
    /// Own file byte size (0 for directories).
    pub logical_size: u64,
    /// Own allocated size on disk or packed size inside an archive (defaults to `logical_size`).
    pub allocated_size: u64,
    /// Recursive logical byte sum (equal to `logical_size` for files).
    pub subtree_logical_size: u64,
    /// Recursive allocated/packed byte sum (equal to `allocated_size` for files).
    pub subtree_allocated_size: u64,
    /// Recursive file count underneath this node (1 for files, sum of descendants for directories).
    pub subtree_files: u64,
    /// Recursive subdirectory count underneath this node.
    pub subtree_dirs: u64,
    /// Optional modification timestamp in milliseconds since Unix epoch.
    pub modified_ms: Option<i64>,
    /// Optional formatted timestamp fallback (e.g. from archive listings).
    pub modified_label: String,
    /// Optional CRC32 / SHA-256 / content digest string.
    pub hash: Option<String>,
    pub category: EntryCategory,
    pub flags: NodeFlags,
    pub children: Vec<NodeId>,
}

impl FsNode {
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        matches!(self.kind, NodeKind::Directory)
    }

    #[must_use]
    pub const fn is_file(&self) -> bool {
        matches!(self.kind, NodeKind::File)
    }

    /// Returns the effective logical size used for proportion & sorting (`subtree_logical_size` for directories).
    #[must_use]
    pub const fn effective_size(&self) -> u64 {
        if self.is_dir() { self.subtree_logical_size } else { self.logical_size }
    }

    /// Returns the effective allocated/packed size (`subtree_allocated_size` for directories).
    #[must_use]
    pub const fn effective_allocated(&self) -> u64 {
        if self.is_dir() { self.subtree_allocated_size } else { self.allocated_size }
    }

    /// Lowercase file extension without leading dot, if any.
    #[must_use]
    pub fn extension(&self) -> Option<&str> {
        if self.is_dir() {
            return None;
        }
        let (_, ext) = self.name.rsplit_once('.')?;
        (!ext.is_empty()).then_some(ext)
    }
}

/// Arena-allocated hierarchical file tree supporting real disks, archives, and snapshots.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FsTree {
    pub root_label: String,
    nodes: Vec<FsNode>,
    path_index: HashMap<String, NodeId>,
}

impl Default for FsTree {
    fn default() -> Self {
        Self::empty("Root")
    }
}

impl FsTree {
    /// Creates an empty tree containing only the root directory node (`NodeId(0)`).
    #[must_use]
    pub fn empty(root_label: impl Into<String>) -> Self {
        let root_node = FsNode {
            id: NodeId(0),
            parent: None,
            name: root_label.into(),
            path: String::new(),
            kind: NodeKind::Directory,
            logical_size: 0,
            allocated_size: 0,
            subtree_logical_size: 0,
            subtree_allocated_size: 0,
            subtree_files: 0,
            subtree_dirs: 0,
            modified_ms: None,
            modified_label: String::new(),
            hash: None,
            category: EntryCategory::Other,
            flags: NodeFlags::default(),
            children: Vec::new(),
        };
        let mut path_index = HashMap::new();
        path_index.insert(String::new(), NodeId(0));
        Self { root_label: root_node.name.clone(), nodes: vec![root_node], path_index }
    }

    #[must_use]
    pub const fn root(&self) -> NodeId {
        NodeId(0)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    #[must_use]
    pub fn nodes(&self) -> &[FsNode] {
        &self.nodes
    }

    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&FsNode> {
        self.nodes.get(id.index())
    }

    #[must_use]
    pub fn get_by_path(&self, path: &str) -> Option<NodeId> {
        let norm = normalize_rel_path(path);
        self.path_index.get(&norm).copied()
    }

    #[must_use]
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.node(id).map_or(&[], |n| n.children.as_slice())
    }

    /// Returns ancestor chain from root down to `id` (inclusive).
    #[must_use]
    pub fn ancestors(&self, mut id: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut guard = self.nodes.len().saturating_add(1);
        while guard > 0 {
            guard -= 1;
            chain.push(id);
            let Some(parent) = self.node(id).and_then(|n| n.parent) else {
                break;
            };
            id = parent;
        }
        chain.reverse();
        chain
    }

    /// Fraction in `0.0..=1.0` of `id`'s logical size relative to its parent directory.
    #[must_use]
    pub fn share_of_parent(&self, id: NodeId) -> f32 {
        let Some(node) = self.node(id) else {
            return 0.0;
        };
        let Some(parent_id) = node.parent else {
            return if node.subtree_logical_size > 0 { 1.0 } else { 0.0 };
        };
        let parent_total = self.node(parent_id).map_or(0, |p| p.subtree_logical_size);
        ratio_f32(node.effective_size(), parent_total)
    }

    /// Fraction in `0.0..=1.0` of `id`'s logical size relative to the tree root.
    #[must_use]
    pub fn share_of_root(&self, id: NodeId) -> f32 {
        let Some(node) = self.node(id) else {
            return 0.0;
        };
        ratio_f32(node.effective_size(), self.total_logical_size())
    }

    /// Fraction in `0.0..=1.0` of `id`'s allocated/packed size relative to its parent directory.
    #[must_use]
    pub fn allocated_share_of_parent(&self, id: NodeId) -> f32 {
        let Some(node) = self.node(id) else {
            return 0.0;
        };
        let Some(parent_id) = node.parent else {
            return if node.subtree_allocated_size > 0 { 1.0 } else { 0.0 };
        };
        let parent_total = self.node(parent_id).map_or(0, |p| p.subtree_allocated_size);
        ratio_f32(node.effective_allocated(), parent_total)
    }

    #[must_use]
    pub fn total_logical_size(&self) -> u64 {
        self.node(self.root()).map_or(0, |r| r.subtree_logical_size)
    }

    #[must_use]
    pub fn total_allocated_size(&self) -> u64 {
        self.node(self.root()).map_or(0, |r| r.subtree_allocated_size)
    }

    #[must_use]
    pub fn total_files(&self) -> u64 {
        self.node(self.root()).map_or(0, |r| r.subtree_files)
    }

    #[must_use]
    pub fn total_dirs(&self) -> u64 {
        self.node(self.root()).map_or(0, |r| r.subtree_dirs)
    }

    /// Returns true if all entries live inside a single top-level directory (useful for Smart Extract).
    #[must_use]
    pub fn has_single_root_folder(&self) -> bool {
        let root_children = self.children(self.root());
        if root_children.len() != 1 {
            return false;
        }
        root_children.first().and_then(|&id| self.node(id)).is_some_and(FsNode::is_dir)
    }

    /// Collects all unique lowercase extensions (e.g. `".rs"`, `".png"`) present in `scope`.
    #[must_use]
    pub fn distinct_extensions(&self, scope: NodeId) -> Vec<String> {
        let mut exts = BTreeSet::new();
        let mut stack = vec![scope];
        while let Some(id) = stack.pop() {
            let Some(node) = self.node(id) else {
                continue;
            };
            if !node.is_dir()
                && let Some(ext) = node.extension()
            {
                exts.insert(format!(".{}", ext.to_ascii_lowercase()));
            }
            for &child in &node.children {
                stack.push(child);
            }
        }
        exts.into_iter().collect()
    }

    /// Recomputes recursive subtree logical/allocated sizes and file/directory counts in O(N).
    pub fn rollup(&mut self) {
        if self.nodes.is_empty() {
            return;
        }
        // Compute post-order traversal iteratively to avoid stack overflow on very deep trees.
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut stack = vec![self.root()];
        while let Some(id) = stack.pop() {
            order.push(id);
            if let Some(node) = self.nodes.get(id.index()) {
                for &child in &node.children {
                    stack.push(child);
                }
            }
        }

        for id in order.into_iter().rev() {
            let Some(is_dir) = self.nodes.get(id.index()).map(FsNode::is_dir) else {
                continue;
            };
            if !is_dir {
                if let Some(node) = self.nodes.get_mut(id.index()) {
                    node.subtree_logical_size = node.logical_size;
                    node.subtree_allocated_size = node.allocated_size;
                    node.subtree_files = 1;
                    node.subtree_dirs = 0;
                }
                continue;
            }
            let children_ids = self.nodes.get(id.index()).map(|n| n.children.clone()).unwrap_or_default();
            let mut sum_logical = 0u64;
            let mut sum_alloc = 0u64;
            let mut sum_files = 0u64;
            let mut sum_dirs = 0u64;
            for cid in children_ids {
                if let Some(child) = self.nodes.get(cid.index()) {
                    sum_logical = sum_logical.saturating_add(child.subtree_logical_size);
                    sum_alloc = sum_alloc.saturating_add(child.subtree_allocated_size);
                    sum_files = sum_files.saturating_add(child.subtree_files);
                    sum_dirs = sum_dirs.saturating_add(child.subtree_dirs);
                    if child.is_dir() {
                        sum_dirs = sum_dirs.saturating_add(1);
                    }
                }
            }
            if let Some(node) = self.nodes.get_mut(id.index()) {
                node.subtree_logical_size = sum_logical;
                node.subtree_allocated_size = sum_alloc;
                node.subtree_files = sum_files;
                node.subtree_dirs = sum_dirs;
            }
        }
    }
}

/// Input descriptor for populating an [`FsTree`] via [`FsTreeBuilder`].
#[derive(Clone, Debug, Default)]
pub struct RawEntry {
    pub path: String,
    pub kind: NodeKind,
    pub logical_size: u64,
    pub allocated_size: Option<u64>,
    pub modified_ms: Option<i64>,
    pub modified_label: String,
    pub hash: Option<String>,
    pub flags: NodeFlags,
}

impl RawEntry {
    #[must_use]
    pub fn new(path: impl Into<String>, kind: NodeKind) -> Self {
        Self { path: path.into(), kind, ..Self::default() }
    }

    #[must_use]
    pub fn file(path: impl Into<String>, logical_size: u64, allocated_size: u64) -> Self {
        Self { path: path.into(), kind: NodeKind::File, logical_size, allocated_size: Some(allocated_size), ..Self::default() }
    }

    #[must_use]
    pub fn directory(path: impl Into<String>) -> Self {
        Self::new(path, NodeKind::Directory)
    }
}

/// Incremental builder that converts flat relative paths (disk walks, archive catalogs, VCS trees)
/// into a normalized, rolled-up [`FsTree`].
pub struct FsTreeBuilder {
    tree: FsTree,
}

impl FsTreeBuilder {
    #[must_use]
    pub fn new(root_label: impl Into<String>) -> Self {
        Self { tree: FsTree::empty(root_label) }
    }

    /// Inserts or updates a single entry, automatically synthesizing missing parent directories.
    pub fn push(&mut self, entry: RawEntry) -> Option<NodeId> {
        let norm = normalize_rel_path(&entry.path);
        if norm.is_empty() {
            return Some(self.tree.root());
        }

        let parent_id = match norm.rsplit_once('/') {
            Some((parent_path, _)) => self.ensure_dir(parent_path),
            None => self.tree.root(),
        };
        let name = norm.rsplit('/').next().unwrap_or(norm.as_str()).to_owned();
        let alloc = entry.allocated_size.unwrap_or(entry.logical_size);
        let category = if matches!(entry.kind, NodeKind::Directory) { EntryCategory::Other } else { classify_path(&norm, &name) };
        let mut flags = entry.flags;
        if category == EntryCategory::SystemJunk {
            flags.system_junk = true;
        }
        if name.starts_with('.') {
            flags.hidden = true;
        }

        if let Some(&existing_id) = self.tree.path_index.get(&norm) {
            if let Some(node) = self.tree.nodes.get_mut(existing_id.index()) {
                if !matches!(entry.kind, NodeKind::Directory) || node.is_dir() {
                    node.kind = entry.kind;
                }
                node.logical_size = entry.logical_size;
                node.allocated_size = alloc;
                node.modified_ms = entry.modified_ms.or(node.modified_ms);
                if !entry.modified_label.is_empty() {
                    node.modified_label = entry.modified_label;
                }
                if entry.hash.is_some() {
                    node.hash = entry.hash;
                }
                node.category = category;
                node.flags = flags;
            }
            return Some(existing_id);
        }

        let id = NodeId(self.tree.nodes.len() as u32);
        self.tree.nodes.push(FsNode {
            id,
            parent: Some(parent_id),
            name,
            path: norm.clone(),
            kind: entry.kind,
            logical_size: if matches!(entry.kind, NodeKind::Directory) { 0 } else { entry.logical_size },
            allocated_size: if matches!(entry.kind, NodeKind::Directory) { 0 } else { alloc },
            subtree_logical_size: 0,
            subtree_allocated_size: 0,
            subtree_files: 0,
            subtree_dirs: 0,
            modified_ms: entry.modified_ms,
            modified_label: entry.modified_label,
            hash: entry.hash,
            category,
            flags,
            children: Vec::new(),
        });
        if let Some(parent) = self.tree.nodes.get_mut(parent_id.index()) {
            parent.children.push(id);
        }
        self.tree.path_index.insert(norm, id);
        Some(id)
    }

    fn ensure_dir(&mut self, dir_path: &str) -> NodeId {
        if dir_path.is_empty() {
            return self.tree.root();
        }
        if let Some(&id) = self.tree.path_index.get(dir_path) {
            return id;
        }
        let parent_id = match dir_path.rsplit_once('/') {
            Some((grandparent, _)) => self.ensure_dir(grandparent),
            None => self.tree.root(),
        };
        let name = dir_path.rsplit('/').next().unwrap_or(dir_path).to_owned();
        let hidden = name.starts_with('.');
        let id = NodeId(self.tree.nodes.len() as u32);
        self.tree.nodes.push(FsNode {
            id,
            parent: Some(parent_id),
            name,
            path: dir_path.to_owned(),
            kind: NodeKind::Directory,
            logical_size: 0,
            allocated_size: 0,
            subtree_logical_size: 0,
            subtree_allocated_size: 0,
            subtree_files: 0,
            subtree_dirs: 0,
            modified_ms: None,
            modified_label: String::new(),
            hash: None,
            category: EntryCategory::Other,
            flags: NodeFlags { hidden, ..NodeFlags::default() },
            children: Vec::new(),
        });
        if let Some(parent) = self.tree.nodes.get_mut(parent_id.index()) {
            parent.children.push(id);
        }
        self.tree.path_index.insert(dir_path.to_owned(), id);
        id
    }

    /// Runs bottom-up O(N) size/count rollups and returns the finalized [`FsTree`].
    #[must_use]
    pub fn build(mut self) -> FsTree {
        self.tree.rollup();
        self.tree
    }
}

/// Normalizes a relative path into clean POSIX form without leading/trailing slashes or `.` segments.
#[must_use]
pub fn normalize_rel_path(raw: &str) -> String {
    let mut parts = Vec::new();
    for seg in raw.split(['/', '\\']) {
        let s = seg.trim();
        if s.is_empty() || s == "." {
            continue;
        }
        parts.push(s);
    }
    parts.join("/")
}

fn ratio_f32(part: u64, whole: u64) -> f32 {
    if whole == 0 { 0.0 } else { (part as f64 / whole as f64).clamp(0.0, 1.0) as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_synthesizes_parents_and_rolls_up_sizes_and_shares() {
        let mut b = FsTreeBuilder::new("disk");
        b.push(RawEntry::file("a/b/one.bin", 300, 300));
        b.push(RawEntry::file("a/b/two.bin", 100, 50));
        b.push(RawEntry::file("a/three.txt", 600, 600));
        let tree = b.build();

        assert_eq!(tree.total_logical_size(), 1_000);
        assert_eq!(tree.total_allocated_size(), 950);
        assert_eq!(tree.total_files(), 3);
        assert_eq!(tree.total_dirs(), 2);
        assert!(tree.has_single_root_folder());

        let b_id = tree.get_by_path("a/b").expect("a/b exists");
        let b_node = tree.node(b_id).expect("node");
        assert_eq!(b_node.subtree_logical_size, 400);
        assert_eq!(b_node.subtree_files, 2);
        assert!((tree.share_of_root(b_id) - 0.4).abs() < 1e-5);
        assert!((tree.share_of_parent(b_id) - 0.4).abs() < 1e-5);
    }
}

//! Headless arena-backed filesystem & virtual archive tree, disk-usage proportion analytics,
//! squarified treemap layout, parallel directory scanner, and two-tree comparison engine.
//!
//! Designed as the shared headless core powering:
//! - **SpaceCraft / WizTree-style disk analyzers** (parallel scan, recursive size rollup, proportions, treemap)
//! - **CompareCraft / Beyond Compare-style tools** (two-tree diff, folder status rollup, sync planning)
//! - **ZipCraft** (virtual archive catalog tree, Space Lens, archive diff, exclusion presets)
//! - **LoreCraft** (folder grouping, fuzzy search, multi-dimensional filters)

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod analytics;
pub mod diff;
pub mod query;
pub mod scanner;
pub mod tree;
pub mod treemap;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub use crate::analytics::{
    CategoryStat, CleanFilterPreset, EntryCategory, HeavyItem, SpaceAnalytics, analyze_space, classify_path, matches_exclusion_pattern,
};
pub use crate::diff::{ComparePolicy, TreeDiff, TreeDiffFilter, TreeDiffNode, TreeDiffStatus, TreeDiffSummary, diff_trees};
pub use crate::query::{NavHistory, SortColumn, SortDirection, SortSpec, TreeFilter, filter_subtree, fuzzy_search, sort_node_ids};
pub use crate::scanner::{ScanError, ScanOptions, ScanProgress, scan_filesystem};
pub use crate::tree::{FsNode, FsTree, FsTreeBuilder, NodeFlags, NodeId, NodeKind, RawEntry};
pub use crate::treemap::{RectF, TreemapOptions, TreemapTile, layout_squarified_treemap};

/// Cooperative cancellation token shared across background scans, diffs, and analytics jobs.
#[derive(Clone, Debug, Default)]
pub struct Cancellation {
    cancelled: Arc<AtomicBool>,
}

impl Cancellation {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Thread-safe 0..=100 progress reporter (`None` while indeterminate).
#[derive(Clone, Debug)]
pub struct Progress {
    percent: Arc<AtomicU8>,
}

impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}

impl Progress {
    #[must_use]
    pub fn new() -> Self {
        Self { percent: Arc::new(AtomicU8::new(u8::MAX)) }
    }

    pub fn set(&self, pct: u8) {
        self.percent.store(pct.min(100), Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.percent.store(u8::MAX, Ordering::Relaxed);
    }

    #[must_use]
    pub fn percent(&self) -> Option<u8> {
        match self.percent.load(Ordering::Relaxed) {
            u8::MAX => None,
            value => Some(value),
        }
    }
}

/// Formats byte sizes compactly (`1.42 TB`, `42.5 GB`, `18.3 MB`, `1.2 KB`, `840 B`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

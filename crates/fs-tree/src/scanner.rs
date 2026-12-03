//! Cross-platform parallel filesystem scanner populating an [`FsTree`].
//!
//! Uses `ignore::WalkBuilder::build_parallel()` for multi-core directory traversal while tolerating
//! permission-denied entries gracefully and supporting cooperative cancellation.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use ignore::{WalkBuilder, WalkState};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Cancellation;
use crate::analytics::{CleanFilterPreset, matches_exclusion_pattern};
use crate::tree::{FsTree, FsTreeBuilder, NodeFlags, NodeKind, RawEntry};

/// Configuration for [`scan_filesystem`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanOptions {
    pub respect_gitignore: bool,
    pub include_hidden: bool,
    pub follow_symlinks: bool,
    pub max_depth: Option<usize>,
    pub clean_preset: CleanFilterPreset,
    pub custom_exclusions: Vec<String>,
    /// Optional worker thread count (`None` = auto based on CPU cores).
    pub threads: Option<usize>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            respect_gitignore: false,
            include_hidden: true,
            follow_symlinks: false,
            max_depth: None,
            clean_preset: CleanFilterPreset::None,
            custom_exclusions: Vec::new(),
            threads: None,
        }
    }
}

/// Live atomic counters reported during a parallel scan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanProgress {
    pub files_scanned: u64,
    pub dirs_scanned: u64,
    pub bytes_scanned: u64,
    pub errors: u64,
}

/// Errors returned by [`scan_filesystem`].
#[derive(Debug, Error)]
pub enum ScanError {
    #[error("root path `{0}` does not exist or is not accessible")]
    InvalidRoot(String),
    #[error("scan cancelled")]
    Cancelled,
}

/// Scans `root` across CPU cores into a rolled-up [`FsTree`].
pub fn scan_filesystem(
    root: &Path,
    options: &ScanOptions,
    cancel: &Cancellation,
    on_progress: Option<&(dyn Fn(ScanProgress) + Sync)>,
) -> Result<FsTree, ScanError> {
    if !root.exists() {
        return Err(ScanError::InvalidRoot(root.display().to_string()));
    }

    let root_label =
        root.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| root.display().to_string());

    let mut walker = WalkBuilder::new(root);
    walker
        .git_ignore(options.respect_gitignore)
        .git_global(options.respect_gitignore)
        .git_exclude(options.respect_gitignore)
        .ignore(options.respect_gitignore)
        .hidden(!options.include_hidden)
        .follow_links(options.follow_symlinks)
        .standard_filters(false);
    if let Some(depth) = options.max_depth {
        walker.max_depth(Some(depth));
    }
    if let Some(threads) = options.threads {
        walker.threads(threads.max(1));
    }

    let entries: Mutex<Vec<RawEntry>> = Mutex::new(Vec::new());
    let files_scanned = AtomicU64::new(0);
    let dirs_scanned = AtomicU64::new(0);
    let bytes_scanned = AtomicU64::new(0);
    let errors = AtomicU64::new(0);

    let root_owned = root.to_path_buf();
    let preset_patterns = options.clean_preset.exclude_patterns();
    let custom_patterns = &options.custom_exclusions;
    let entries_ref = &entries;
    let files_ref = &files_scanned;
    let dirs_ref = &dirs_scanned;
    let bytes_ref = &bytes_scanned;
    let errors_ref = &errors;

    walker.build_parallel().run(|| {
        let root_local = root_owned.clone();
        let mut flusher = BatchFlusher::new(entries_ref);
        Box::new(move |entry_res| {
            if cancel.is_cancelled() {
                flusher.flush();
                return WalkState::Quit;
            }
            let Ok(entry) = entry_res else {
                errors_ref.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            };
            if entry.depth() == 0 {
                return WalkState::Continue;
            }
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy();
            if is_excluded(&file_name, preset_patterns, custom_patterns) {
                return if entry.file_type().is_some_and(|ft| ft.is_dir()) { WalkState::Skip } else { WalkState::Continue };
            }
            let Ok(rel) = path.strip_prefix(&root_local) else {
                return WalkState::Continue;
            };
            let rel_posix = to_posix_string(rel);
            if rel_posix.is_empty() {
                return WalkState::Continue;
            }

            let raw = build_raw_entry(&entry, rel_posix, files_ref, dirs_ref, bytes_ref);
            if flusher.push(raw)
                && let Some(cb) = on_progress
            {
                cb(ScanProgress {
                    files_scanned: files_ref.load(Ordering::Relaxed),
                    dirs_scanned: dirs_ref.load(Ordering::Relaxed),
                    bytes_scanned: bytes_ref.load(Ordering::Relaxed),
                    errors: errors_ref.load(Ordering::Relaxed),
                });
            }
            WalkState::Continue
        })
    });

    if cancel.is_cancelled() {
        return Err(ScanError::Cancelled);
    }

    let collected = match entries.into_inner() {
        Ok(v) => v,
        Err(poisoned) => poisoned.into_inner(),
    };

    let mut builder = FsTreeBuilder::new(root_label);
    for raw in collected {
        builder.push(raw);
    }
    if let Some(cb) = on_progress {
        cb(ScanProgress {
            files_scanned: files_scanned.load(Ordering::Relaxed),
            dirs_scanned: dirs_scanned.load(Ordering::Relaxed),
            bytes_scanned: bytes_scanned.load(Ordering::Relaxed),
            errors: errors.load(Ordering::Relaxed),
        });
    }
    Ok(builder.build())
}

// Wait: let's ensure local_batch is ALWAYS flushed when each parallel worker finishes!
struct BatchFlusher<'a> {
    target: &'a Mutex<Vec<RawEntry>>,
    batch: Vec<RawEntry>,
}

impl<'a> BatchFlusher<'a> {
    fn new(target: &'a Mutex<Vec<RawEntry>>) -> Self {
        Self { target, batch: Vec::with_capacity(256) }
    }

    fn push(&mut self, entry: RawEntry) -> bool {
        self.batch.push(entry);
        if self.batch.len() >= 256 {
            self.flush();
            true
        } else {
            false
        }
    }

    fn flush(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.target.lock() {
            guard.append(&mut self.batch);
        }
    }
}

impl Drop for BatchFlusher<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

fn build_raw_entry(entry: &ignore::DirEntry, rel_posix: String, files_ref: &AtomicU64, dirs_ref: &AtomicU64, bytes_ref: &AtomicU64) -> RawEntry {
    let ft = entry.file_type();
    let kind = if ft.is_some_and(|t| t.is_dir()) {
        dirs_ref.fetch_add(1, Ordering::Relaxed);
        NodeKind::Directory
    } else if ft.is_some_and(|t| t.is_symlink()) {
        files_ref.fetch_add(1, Ordering::Relaxed);
        NodeKind::Symlink
    } else {
        files_ref.fetch_add(1, Ordering::Relaxed);
        NodeKind::File
    };

    let meta = entry.metadata().ok();
    let logical_size = if matches!(kind, NodeKind::Directory) { 0 } else { meta.as_ref().map_or(0, std::fs::Metadata::len) };
    if logical_size > 0 {
        bytes_ref.fetch_add(logical_size, Ordering::Relaxed);
    }
    // Estimate cluster-aligned allocated size (4 KiB blocks) when OS block info is unavailable.
    let allocated_size = if logical_size == 0 { 0 } else { logical_size.div_ceil(4096).saturating_mul(4096) };
    let modified_ms = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
    let read_only = meta.as_ref().is_some_and(|m| m.permissions().readonly());

    RawEntry {
        path: rel_posix,
        kind,
        logical_size,
        allocated_size: Some(allocated_size),
        modified_ms,
        modified_label: String::new(),
        hash: None,
        flags: NodeFlags { read_only, ..NodeFlags::default() },
    }
}

fn is_excluded(file_name: &str, preset_patterns: &[&str], custom_patterns: &[String]) -> bool {
    preset_patterns.iter().any(|p| matches_exclusion_pattern(file_name, p)) || custom_patterns.iter().any(|p| matches_exclusion_pattern(file_name, p))
}

fn to_posix_string(rel: &Path) -> String {
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() {
            parts.push(s.into_owned());
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_temp_directory_and_respects_exclusions() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").expect("write");
        std::fs::write(dir.path().join("notes.txt"), "hello world").expect("write");
        std::fs::write(dir.path().join(".DS_Store"), "junk").expect("write");

        let opts = ScanOptions { clean_preset: CleanFilterPreset::CrossPlatformClean, ..ScanOptions::default() };
        let tree = scan_filesystem(dir.path(), &opts, &Cancellation::new(), None).expect("scan");
        assert_eq!(tree.total_files(), 2);
        assert!(tree.get_by_path("src/main.rs").is_some());
        assert!(tree.get_by_path(".DS_Store").is_none());
    }
}

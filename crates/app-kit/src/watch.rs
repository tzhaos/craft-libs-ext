//! Recursive filesystem watcher emitting deduplicated POSIX relative paths with configurable ignore prefixes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Watches a root directory recursively and collects modified relative POSIX paths while skipping
/// configured internal prefixes (e.g. `".git"`, `".lore"`, `"target"`).
pub struct DirectoryWatcher {
    root: PathBuf,
    ignore_prefixes: Vec<String>,
    _watcher: RecommendedWatcher,
    rx: Receiver<notify::Result<Event>>,
}

impl DirectoryWatcher {
    /// Starts recursive watching on `root`, ignoring any relative path matching `ignore_prefixes`.
    pub fn start(root: &Path, ignore_prefixes: Vec<String>) -> Result<Self, String> {
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        })
        .map_err(|err| format!("failed to create file watcher: {err}"))?;

        watcher.watch(&canonical, RecursiveMode::Recursive).map_err(|err| format!("failed to watch `{}`: {err}", canonical.display()))?;

        Ok(Self { root: canonical, ignore_prefixes, _watcher: watcher, rx })
    }

    /// Drains all pending filesystem events and returns deduplicated relative POSIX paths.
    pub fn drain_dirty_paths(&self) -> Vec<String> {
        let mut dirty = BTreeSet::new();
        while let Ok(event_res) = self.rx.try_recv() {
            let Ok(event) = event_res else {
                continue;
            };
            if matches!(event.kind, EventKind::Access(_)) {
                continue;
            }
            for path in event.paths {
                if let Some(rel) = to_relative_posix(&self.root, &path)
                    && !self.is_ignored(&rel)
                {
                    dirty.insert(rel);
                }
            }
        }
        dirty.into_iter().collect()
    }

    fn is_ignored(&self, rel: &str) -> bool {
        self.ignore_prefixes.iter().any(|pref| {
            let p = pref.trim_end_matches('/');
            !p.is_empty() && (rel == p || rel.starts_with(&format!("{p}/")))
        })
    }
}

fn to_relative_posix(root: &Path, abs_path: &Path) -> Option<String> {
    let rel = abs_path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        if !s.is_empty() {
            parts.push(s.into_owned());
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

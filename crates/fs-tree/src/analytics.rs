//! Semantic file classification, Space Lens / disk-proportion analytics, and exclusion presets.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::tree::{FsTree, NodeId};

/// Semantic file category used by disk space analyzers, archive Space Lens, and smart filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EntryCategory {
    Media,
    CodeText,
    Documents,
    Archives,
    Binary,
    SystemJunk,
    Other,
}

impl EntryCategory {
    pub const ALL: [Self; 7] = [Self::Media, Self::CodeText, Self::Documents, Self::Archives, Self::Binary, Self::SystemJunk, Self::Other];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Media => "Media",
            Self::CodeText => "Code & Text",
            Self::Documents => "Documents",
            Self::Archives => "Archives",
            Self::Binary => "Binary & Data",
            Self::SystemJunk => "System Junk",
            Self::Other => "Other",
        }
    }
}

/// Classifies a normalized path and file name into an [`EntryCategory`].
#[must_use]
pub fn classify_path(path: &str, name: &str) -> EntryCategory {
    let lower_name = name.to_ascii_lowercase();
    let lower_path = path.to_ascii_lowercase();
    if is_system_junk(&lower_path, &lower_name) {
        return EntryCategory::SystemJunk;
    }

    let Some((_, raw_ext)) = lower_name.rsplit_once('.') else {
        return EntryCategory::Other;
    };
    if raw_ext.is_empty() {
        return EntryCategory::Other;
    }

    match raw_ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "svg" | "psd" | "avif" | "heic" | "ico" | "exr" | "hdr" | "tga"
        | "dds" | "mp4" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mp3" | "wav" | "flac" | "ogg" | "aac" | "m4a" => EntryCategory::Media,
        "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "cc" | "hpp" | "cs" | "go" | "java" | "kt" | "swift" | "lua" | "rb"
        | "php" | "r" | "html" | "htm" | "css" | "scss" | "sass" | "vue" | "svelte" | "sh" | "bash" | "zsh" | "ps1" | "bat" | "cmd" | "json"
        | "jsonc" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg" | "conf" | "env" | "txt" | "log" | "md" | "markdown" | "rst" | "sql" | "wgsl"
        | "glsl" | "hlsl" | "ipynb" => EntryCategory::CodeText,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "csv" | "tsv" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "rtf" | "tex" | "epub" => {
            EntryCategory::Documents
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "lz4" | "cab" | "iso" | "dmg" | "wim" | "jar" | "war" | "apk"
        | "ipa" => EntryCategory::Archives,
        "bin" | "exe" | "dll" | "so" | "dylib" | "lib" | "a" | "pdb" | "msi" | "wasm" | "onnx" | "safetensors" | "pt" | "pth" | "ckpt" | "gguf"
        | "parquet" | "arrow" | "h5" | "hdf5" | "db" | "sqlite" | "sqlite3" | "vmdk" | "vhdx" | "uasset" | "umap" | "fbx" | "glb" | "gltf"
        | "blend" => EntryCategory::Binary,
        _ => EntryCategory::Other,
    }
}

fn is_system_junk(lower_path: &str, lower_name: &str) -> bool {
    matches!(lower_name, ".ds_store" | "thumbs.db" | "desktop.ini" | "ehthumbs.db" | "icon\r")
        || lower_name.starts_with("._")
        || lower_name.ends_with(".tmp")
        || lower_path.contains("__macosx/")
        || lower_path == "__macosx"
}

/// Reusable OS/developer clutter exclusion presets for scanning, archiving, and comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CleanFilterPreset {
    None,
    #[default]
    CrossPlatformClean,
    DeveloperClean,
}

impl CleanFilterPreset {
    pub const ALL: [Self; 3] = [Self::None, Self::CrossPlatformClean, Self::DeveloperClean];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "No Filter",
            Self::CrossPlatformClean => "Clean Share (No OS Junk)",
            Self::DeveloperClean => "Developer Clean",
        }
    }

    #[must_use]
    pub const fn exclude_patterns(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::CrossPlatformClean => &[".DS_Store", "__MACOSX", "._*", "Thumbs.db", "desktop.ini", "ehthumbs.db"],
            Self::DeveloperClean => {
                &[".DS_Store", "__MACOSX", "._*", "Thumbs.db", "desktop.ini", ".git", "__pycache__", "*.pyc", "node_modules", "target"]
            }
        }
    }
}

/// Matches a filename against a user exclusion pattern supporting:
/// - Exact filename (case-insensitive), e.g. `.DS_Store`, `Thumbs.db`
/// - File suffix starting with `.`, e.g. `.tar.gz`, `.log`
/// - Glob wildcards (`*` and `?`), e.g. `._*`, `?.log`, `*.bak`
#[must_use]
pub fn matches_exclusion_pattern(file_name: &str, raw_pattern: &str) -> bool {
    let pattern = raw_pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    let name_l = file_name.to_ascii_lowercase();
    let pat_l = pattern.to_ascii_lowercase();
    if pat_l.contains('*') || pat_l.contains('?') {
        return wildcard_match(&pat_l, &name_l);
    }
    if pat_l.starts_with('.') && name_l.ends_with(&pat_l) && name_l.len() > pat_l.len() {
        return true;
    }
    name_l == pat_l
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Per-category byte volume & proportion breakdown inside a scoped subtree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CategoryStat {
    pub category: EntryCategory,
    pub file_count: usize,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub share_pct: f64,
    /// `allocated_bytes / logical_bytes * 100.0` (useful as compression ratio for archives or allocation overhead on disk).
    pub ratio_pct: f64,
}

/// Heavy file or directory surfaced in ranked Top-K lists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeavyItem {
    pub node_id: NodeId,
    pub path: String,
    pub is_dir: bool,
    pub category: EntryCategory,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub share_pct: f64,
    pub ratio_pct: f64,
    pub incompressible_hint: bool,
}

/// Complete Space Lens / disk-proportion analytics report for a scoped subtree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpaceAnalytics {
    pub scope: NodeId,
    pub total_files: usize,
    pub total_dirs: usize,
    pub total_logical_bytes: u64,
    pub total_allocated_bytes: u64,
    pub junk_nodes: Vec<NodeId>,
    pub junk_bytes: u64,
    pub categories: Vec<CategoryStat>,
    pub heaviest_files: Vec<HeavyItem>,
    pub heaviest_dirs: Vec<HeavyItem>,
}

/// Computes category proportions, junk totals, and Top-K heaviest files & directories within `scope`.
#[must_use]
pub fn analyze_space(tree: &FsTree, scope: NodeId, top_k: usize) -> SpaceAnalytics {
    let mut cat_acc: BTreeMap<EntryCategory, (usize, u64, u64)> = BTreeMap::new();
    let mut junk_nodes = Vec::new();
    let mut junk_bytes = 0u64;
    let mut files_acc = Vec::new();
    let mut dirs_acc = Vec::new();
    let mut total_files = 0usize;
    let mut total_dirs = 0usize;

    let Some(scope_node) = tree.node(scope) else {
        return SpaceAnalytics {
            scope,
            total_files: 0,
            total_dirs: 0,
            total_logical_bytes: 0,
            total_allocated_bytes: 0,
            junk_nodes,
            junk_bytes: 0,
            categories: Vec::new(),
            heaviest_files: Vec::new(),
            heaviest_dirs: Vec::new(),
        };
    };

    let total_logical = scope_node.subtree_logical_size;
    let total_allocated = scope_node.subtree_allocated_size;

    let mut stack = vec![scope];
    while let Some(id) = stack.pop() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        if id != scope {
            if node.is_dir() {
                total_dirs += 1;
                dirs_acc.push(HeavyItem {
                    node_id: id,
                    path: node.path.clone(),
                    is_dir: true,
                    category: EntryCategory::Other,
                    logical_bytes: node.subtree_logical_size,
                    allocated_bytes: node.subtree_allocated_size,
                    share_pct: pct(node.subtree_logical_size, total_logical),
                    ratio_pct: pct(node.subtree_allocated_size, node.subtree_logical_size),
                    incompressible_hint: false,
                });
            } else {
                total_files += 1;
                let cat = node.category;
                let raw = node.logical_size;
                let alloc = node.allocated_size;
                let acc = cat_acc.entry(cat).or_insert((0, 0, 0));
                acc.0 += 1;
                acc.1 = acc.1.saturating_add(raw);
                acc.2 = acc.2.saturating_add(alloc);
                if cat == EntryCategory::SystemJunk {
                    junk_nodes.push(id);
                    junk_bytes = junk_bytes.saturating_add(raw);
                }
                let ratio_pct = pct(alloc, raw);
                let incompressible_hint = matches!(cat, EntryCategory::Media | EntryCategory::Archives) && raw >= 64 * 1024 && ratio_pct >= 95.0;
                files_acc.push(HeavyItem {
                    node_id: id,
                    path: node.path.clone(),
                    is_dir: false,
                    category: cat,
                    logical_bytes: raw,
                    allocated_bytes: alloc,
                    share_pct: pct(raw, total_logical),
                    ratio_pct,
                    incompressible_hint,
                });
            }
        }
        for &child in &node.children {
            stack.push(child);
        }
    }

    let k = top_k.max(1);
    files_acc.sort_by(|a, b| b.logical_bytes.cmp(&a.logical_bytes).then_with(|| a.path.cmp(&b.path)));
    files_acc.truncate(k);

    dirs_acc.sort_by(|a, b| b.logical_bytes.cmp(&a.logical_bytes).then_with(|| a.path.cmp(&b.path)));
    dirs_acc.truncate(k);

    let mut categories: Vec<CategoryStat> = cat_acc
        .into_iter()
        .map(|(category, (file_count, logical_bytes, allocated_bytes))| CategoryStat {
            category,
            file_count,
            logical_bytes,
            allocated_bytes,
            share_pct: pct(logical_bytes, total_logical),
            ratio_pct: pct(allocated_bytes, logical_bytes),
        })
        .collect();
    categories.sort_by_key(|c| std::cmp::Reverse(c.logical_bytes));

    SpaceAnalytics {
        scope,
        total_files,
        total_dirs,
        total_logical_bytes: total_logical,
        total_allocated_bytes: total_allocated,
        junk_nodes,
        junk_bytes,
        categories,
        heaviest_files: files_acc,
        heaviest_dirs: dirs_acc,
    }
}

pub(crate) fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { (part as f64 / whole as f64) * 100.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{FsTreeBuilder, NodeKind, RawEntry};

    #[test]
    fn classifies_paths_and_exclusion_patterns() {
        assert_eq!(classify_path("src/main.rs", "main.rs"), EntryCategory::CodeText);
        assert_eq!(classify_path("media/clip.mp4", "clip.mp4"), EntryCategory::Media);
        assert_eq!(classify_path("docs/report.docx", "report.docx"), EntryCategory::Documents);
        assert_eq!(classify_path("dist/app.7z", "app.7z"), EntryCategory::Archives);
        assert_eq!(classify_path("__MACOSX/._foo", "._foo"), EntryCategory::SystemJunk);
        assert!(matches_exclusion_pattern(".DS_Store", ".ds_store"));
        assert!(matches_exclusion_pattern("backup.tar.gz", ".tar.gz"));
        assert!(matches_exclusion_pattern("._temp", "._*"));
        assert!(!matches_exclusion_pattern("readme.md", "*.log"));
    }

    #[test]
    fn space_analytics_aggregates_categories_and_junk() {
        let mut builder = FsTreeBuilder::new("root");
        builder.push(RawEntry::file("src/main.rs", 2_000, 1_000));
        builder.push(RawEntry::file("assets/hero.png", 100_000, 98_000));
        builder.push(RawEntry::file("assets/.DS_Store", 4_096, 2_048));
        builder.push(RawEntry::new("empty", NodeKind::Directory));
        let tree = builder.build();

        let report = analyze_space(&tree, tree.root(), 8);
        assert_eq!(report.total_files, 3);
        assert_eq!(report.total_logical_bytes, 106_096);
        assert_eq!(report.junk_nodes.len(), 1);
        assert_eq!(report.junk_bytes, 4_096);
        assert_eq!(report.heaviest_files[0].path, "assets/hero.png");
        assert!(report.heaviest_files[0].incompressible_hint);
    }
}

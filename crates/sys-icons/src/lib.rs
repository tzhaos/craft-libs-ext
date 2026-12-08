//! Cross-platform OS native file and folder icon extraction returning pure-Rust straight-RGBA8 buffers.
//!
//! All platform FFI (`unsafe`) is strictly isolated inside platform submodules with RAII resource
//! guards so every consumer crate in the ArtCraft suite can retain `#![forbid(unsafe_code)]`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
mod windows_impl;

const MAX_CACHE_ENTRIES: usize = 512;

/// Decoded straight-RGBA8 icon image extracted from the host operating system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeIconRgba {
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Resolution bucket for native OS file and folder icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeIconSize {
    /// Medium-small native icon (~32px physical, crisp for 16–22pt list/tree rows on HiDPI).
    Small,
    /// Large native icon (~48px physical, crisp for 40–52pt grid tiles on HiDPI).
    Large,
}

/// Standard OS Shell stock icon identifiers (e.g. `This PC`, `Local Drive`, `Network / NAS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeStockIcon {
    ThisPc,
    DriveFixed,
    DriveNet,
    ServerShare,
    Folder,
    RecycleBinEmpty,
    RecycleBinFull,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CacheKey {
    Folder { open: bool, size: NativeIconSize },
    Extension { ext: String, size: NativeIconSize },
    RealPath { path: String, size: NativeIconSize },
    Stock { kind: NativeStockIcon, size: NativeIconSize },
}

#[derive(Default)]
struct BoundedIconCache {
    map: HashMap<CacheKey, NativeIconRgba>,
    order: VecDeque<CacheKey>,
}

impl BoundedIconCache {
    fn get(&self, key: &CacheKey) -> Option<NativeIconRgba> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: CacheKey, val: NativeIconRgba) {
        if !self.map.contains_key(&key) {
            if self.map.len() >= MAX_CACHE_ENTRIES
                && let Some(old) = self.order.pop_front()
            {
                self.map.remove(&old);
            }
            self.order.push_back(key.clone());
        }
        self.map.insert(key, val);
    }
}

fn global_cache() -> &'static Mutex<BoundedIconCache> {
    static CACHE: OnceLock<Mutex<BoundedIconCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BoundedIconCache::default()))
}

fn normalize_extension(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed.len() > 24 {
        return String::new();
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')) {
        return String::new();
    }
    trimmed.to_ascii_lowercase()
}

fn cached_or_load(key: CacheKey, load: impl FnOnce() -> Option<NativeIconRgba>) -> Option<NativeIconRgba> {
    if let Ok(guard) = global_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        return Some(cached);
    }
    let loaded = load();
    // Only cache successful icon extractions so transient failures do not poison the cache forever.
    if let Some(ref icon) = loaded
        && let Ok(mut guard) = global_cache().lock()
    {
        guard.insert(key, icon.clone());
    }
    loaded
}

/// Extracts the host OS native folder icon (closed or open), cached process-wide.
#[must_use]
pub fn folder_icon_rgba(open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    cached_or_load(CacheKey::Folder { open, size }, || load_folder_icon_uncached(open, size))
}

/// Extracts the host OS native file icon for an extension (e.g. `"zip"`, `"pdf"`, `"rs"`),
/// without touching the filesystem, cached process-wide.
#[must_use]
pub fn file_icon_rgba(extension: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    let ext = normalize_extension(extension);
    cached_or_load(CacheKey::Extension { ext: ext.clone(), size }, || load_file_icon_uncached(&ext, size))
}

/// Extracts the host OS native icon for a file name or virtual path (handles directories and
/// extensionless files cleanly without touching disk).
#[must_use]
pub fn path_icon_rgba(file_name: &str, is_dir: bool, open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    if is_dir {
        return folder_icon_rgba(open, size);
    }
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let ext = base.rsplit_once('.').map_or("", |(_, e)| e);
    file_icon_rgba(ext, size)
}

/// Extracts the real OS Shell icon for an existing filesystem location (e.g. `Desktop`, `Downloads`,
/// `Documents`, `Pictures`, `C:\`, `D:\`), cached process-wide. UNC network paths immediately return
/// the network drive stock icon without blocking on offline hosts.
#[must_use]
pub fn real_path_icon_rgba(path: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    if path.starts_with(r"\\") || path.starts_with("//") {
        return stock_icon_rgba(NativeStockIcon::DriveNet, size);
    }
    let key = CacheKey::RealPath { path: path.to_ascii_lowercase(), size };
    cached_or_load(key, || load_real_path_icon_uncached(path, size))
}

/// Extracts a standard OS Shell stock icon (`This PC`, `Local Disk`, `Network Drive`, etc.), cached process-wide.
#[must_use]
pub fn stock_icon_rgba(kind: NativeStockIcon, size: NativeIconSize) -> Option<NativeIconRgba> {
    cached_or_load(CacheKey::Stock { kind, size }, || load_stock_icon_uncached(kind, size))
}

#[cfg(windows)]
fn load_folder_icon_uncached(open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_shell_icon("", true, open, size)
}

#[cfg(windows)]
fn load_file_icon_uncached(ext: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_shell_icon(ext, false, false, size)
}

#[cfg(windows)]
fn load_real_path_icon_uncached(path: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_real_path_icon(path, size)
}

#[cfg(windows)]
fn load_stock_icon_uncached(kind: NativeStockIcon, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_stock_icon(kind, size)
}

#[cfg(not(windows))]
fn load_folder_icon_uncached(_open: bool, _size: NativeIconSize) -> Option<NativeIconRgba> {
    None
}

#[cfg(not(windows))]
fn load_file_icon_uncached(_ext: &str, _size: NativeIconSize) -> Option<NativeIconRgba> {
    None
}

#[cfg(not(windows))]
fn load_real_path_icon_uncached(_path: &str, _size: NativeIconSize) -> Option<NativeIconRgba> {
    None
}

#[cfg(not(windows))]
fn load_stock_icon_uncached(_kind: NativeStockIcon, _size: NativeIconSize) -> Option<NativeIconRgba> {
    None
}

#[cfg(test)]
mod tests {
    use super::{NativeIconSize, file_icon_rgba, folder_icon_rgba, normalize_extension, path_icon_rgba};

    #[test]
    fn normalizes_extensions_safely() {
        assert_eq!(normalize_extension(".ZIP"), "zip");
        assert_eq!(normalize_extension("  .tar "), "tar");
        assert_eq!(normalize_extension("c++"), "c++");
        assert_eq!(normalize_extension("../evil"), "");
        assert_eq!(normalize_extension(""), "");
    }

    #[cfg(windows)]
    #[test]
    fn extracts_real_windows_shell_icons_for_folders_and_files() {
        let folder = folder_icon_rgba(false, NativeIconSize::Large).expect("Windows folder icon");
        assert!(folder.width >= 32 && folder.height >= 32);
        assert_eq!(folder.rgba.len(), (folder.width * folder.height * 4) as usize);
        assert!(folder.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

        let zip = file_icon_rgba("zip", NativeIconSize::Large).expect("Windows zip icon");
        assert!(zip.width >= 32 && zip.height >= 32);
        assert!(zip.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

        let txt = path_icon_rgba("docs/readme.txt", false, false, NativeIconSize::Small).expect("Windows txt icon");
        assert!(txt.width >= 16 && txt.height >= 16);
        assert!(txt.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
    }
}

//! Cross-platform OS native file and folder icon extraction returning pure-Rust straight-RGBA8 buffers.
//!
//! All platform FFI (`unsafe`) is strictly isolated inside platform submodules with RAII resource
//! guards so every consumer crate in the ArtCraft suite can retain `#![forbid(unsafe_code)]`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
mod windows_impl;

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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CacheKey {
    Folder { open: bool, size: NativeIconSize },
    Extension { ext: String, size: NativeIconSize },
}

fn global_cache() -> &'static Mutex<HashMap<CacheKey, Option<NativeIconRgba>>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<NativeIconRgba>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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

/// Extracts the host OS native folder icon (closed or open), cached process-wide.
#[must_use]
pub fn folder_icon_rgba(open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    let key = CacheKey::Folder { open, size };
    if let Ok(guard) = global_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        return cached.clone();
    }
    let loaded = load_folder_icon_uncached(open, size);
    if let Ok(mut guard) = global_cache().lock() {
        guard.insert(key, loaded.clone());
    }
    loaded
}

/// Extracts the host OS native file icon for an extension (e.g. `"zip"`, `"pdf"`, `"rs"`),
/// without touching the filesystem, cached process-wide.
#[must_use]
pub fn file_icon_rgba(extension: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    let ext = normalize_extension(extension);
    let key = CacheKey::Extension { ext: ext.clone(), size };
    if let Ok(guard) = global_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        return cached.clone();
    }
    let loaded = load_file_icon_uncached(&ext, size);
    if let Ok(mut guard) = global_cache().lock() {
        guard.insert(key, loaded.clone());
    }
    loaded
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

#[cfg(windows)]
fn load_folder_icon_uncached(open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_shell_icon("", true, open, size)
}

#[cfg(windows)]
fn load_file_icon_uncached(ext: &str, size: NativeIconSize) -> Option<NativeIconRgba> {
    windows_impl::extract_shell_icon(ext, false, false, size)
}

#[cfg(not(windows))]
fn load_folder_icon_uncached(_open: bool, _size: NativeIconSize) -> Option<NativeIconRgba> {
    None
}

#[cfg(not(windows))]
fn load_file_icon_uncached(_ext: &str, _size: NativeIconSize) -> Option<NativeIconRgba> {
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

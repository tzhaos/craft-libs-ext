//! Reusable OS system clipboard bridge (`CF_HDROP` live files + `PNG`/`CF_DIB` images +
//! `CF_UNICODETEXT` text) and reboot-persistent **Text & Image** clipboard history store for
//! the **XCraft** suite.
//!
//! By design, persistent history stores **only text (including copied paths) and images** (PNG
//! snapshots with automatic disk cleanup) — large file copies (`CF_HDROP`) pass straight through
//! the live OS clipboard without duplicating gigabytes onto disk.
//!
//! All platform FFI (`unsafe`) is strictly isolated inside `windows_impl` with RAII guards so
//! every UI & business consumer crate retains `#![forbid(unsafe_code)]`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

mod sqlite_store;
#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
mod windows_listener;

/// Maximum text length stored per persisted text clip (64 KB) to prevent unbounded disk bloat.
pub const MAX_PERSISTED_TEXT_BYTES: usize = 64 * 1024;
/// Maximum PNG size persisted per clipboard image (16 MB) to guard disk & RAM footprint.
pub const MAX_PERSISTED_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Default bounded ring-buffer capacity for unpinned clipboard history items.
pub const DEFAULT_MAX_UNPINNED_CLIPS: usize = 50;

/// File clipboard intent matching Windows Shell `Preferred DropEffect` (live OS transfer only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileClipboardEffect {
    Copy,
    Cut,
}

/// Live snapshot read directly from the host OS clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsClipboardSnapshot {
    /// Live file transfer (`CF_HDROP`) — used for OS `Ctrl+C`/`Ctrl+V`, NOT persisted in history.
    Files {
        paths: Vec<PathBuf>,
        effect: FileClipboardEffect,
    },
    /// Lossless PNG image captured from clipboard (`PNG` or `CF_DIB`).
    ImagePng {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
    },
    /// Plain Unicode text (`CF_UNICODETEXT`).
    Text(String),
    Empty,
}

/// Privacy-aware rich OS clipboard snapshot including source process name & optional HTML payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsClipboardRichSnapshot {
    /// Clipboard carries a Windows privacy/password-manager exclusion flag — MUST NOT be recorded.
    SensitiveSkipped,
    Files {
        paths: Vec<PathBuf>,
        effect: FileClipboardEffect,
        source_app: String,
    },
    ImagePng {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
        source_app: String,
    },
    Text {
        text: String,
        rich_html: Option<String>,
        source_app: String,
    },
    Empty,
}

/// Kind of item persisted inside [`PersistentClipboard`] (strictly Text, PathText & Image).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipEntryKind {
    PathText(String),
    Text(String),
    Image {
        file_name: String,
        width: u32,
        height: u32,
        byte_size: u64,
        #[serde(default)]
        content_hash: u64,
    },
}

/// Single persisted clipboard history entry (survives OS restarts).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipHistoryEntry {
    pub id: u64,
    pub kind: ClipEntryKind,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub created_epoch: i64,
    #[serde(default)]
    pub source_app: String,
}

impl ClipHistoryEntry {
    /// Returns a concise preview title for UI display.
    #[must_use]
    pub fn primary_label(&self) -> String {
        match &self.kind {
            ClipEntryKind::PathText(s) | ClipEntryKind::Text(s) => s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned(),
            ClipEntryKind::Image { width, height, .. } => format!("{width} × {height} PNG"),
        }
    }

    /// Returns secondary snippet preview text for UI display.
    #[must_use]
    pub fn secondary_label(&self) -> String {
        match &self.kind {
            ClipEntryKind::PathText(s) => {
                let count = s.lines().filter(|l| !l.trim().is_empty()).count();
                if count > 1 { format!("{count} paths") } else { String::new() }
            }
            ClipEntryKind::Text(s) => {
                let mut lines = s.lines().map(str::trim).filter(|l| !l.is_empty());
                let _ = lines.next();
                lines.next().unwrap_or("").to_owned()
            }
            ClipEntryKind::Image { file_name, .. } => file_name.clone(),
        }
    }
}

/// Reboot-safe persistent **Text & Image** clipboard history store with unlimited pinned items,
/// bounded unpinned ring buffer, and automatic PNG file cleanup on eviction/removal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentClipboard {
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    #[serde(default = "default_max_unpinned")]
    pub max_unpinned: usize,
    #[serde(default)]
    pub entries: Vec<ClipHistoryEntry>,
}

const fn default_next_id() -> u64 {
    1
}

const fn default_max_unpinned() -> usize {
    DEFAULT_MAX_UNPINNED_CLIPS
}

impl Default for PersistentClipboard {
    fn default() -> Self {
        Self { next_id: 1, max_unpinned: DEFAULT_MAX_UNPINNED_CLIPS, entries: Vec::new() }
    }
}

fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Directory storing persisted clipboard PNG images alongside `clipboard_history.json`.
#[must_use]
pub fn images_dir_for_store(store_json_path: &Path) -> PathBuf {
    store_json_path.parent().unwrap_or_else(|| Path::new(".")).join("clipboard_images")
}

impl PersistentClipboard {
    /// Loads persisted text & image clipboard history from disk (automatically supports SQLite
    /// `.db` WAL databases as well as legacy `.json` files).
    #[must_use]
    pub fn load_from_path(path: &Path) -> Self {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("db")) {
            return sqlite_store::load_sqlite(path);
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut store: Self = serde_json::from_str(&raw).unwrap_or_default();
        if store.max_unpinned == 0 {
            store.max_unpinned = DEFAULT_MAX_UNPINNED_CLIPS;
        }
        let max_seen = store.entries.iter().map(|e| e.id).max().unwrap_or(0);
        if store.next_id <= max_seen {
            store.next_id = max_seen.saturating_add(1);
        }
        store
    }

    /// Atomically persists clipboard history (SQLite WAL transaction for `.db`, or temp+rename for `.json`).
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("db")) {
            return sqlite_store::save_sqlite(path, self);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        if fs::rename(&tmp, path).is_err() {
            fs::copy(&tmp, path).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }

    /// Records a copied filesystem path string (`Ctrl+Shift+C`).
    pub fn record_path_text(&mut self, text: String, source_app: &str, image_dir: Option<&Path>) -> u64 {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return 0;
        }
        let capped = truncate_utf8_bytes(trimmed, MAX_PERSISTED_TEXT_BYTES);
        self.insert_or_promote(ClipEntryKind::PathText(capped), source_app, image_dir)
    }

    /// Records a plain text snippet captured from the OS clipboard.
    pub fn record_text(&mut self, text: String, source_app: &str, image_dir: Option<&Path>) -> u64 {
        if text.trim().is_empty() {
            return 0;
        }
        let capped = truncate_utf8_bytes(&text, MAX_PERSISTED_TEXT_BYTES);
        self.insert_or_promote(ClipEntryKind::Text(capped), source_app, image_dir)
    }

    /// Persists a lossless PNG screenshot/image into `image_dir` and deduplicates by content hash.
    pub fn record_image_png(&mut self, png_bytes: &[u8], width: u32, height: u32, source_app: &str, image_dir: Option<&Path>) -> u64 {
        if png_bytes.is_empty() || png_bytes.len() > MAX_PERSISTED_IMAGE_BYTES || width == 0 || height == 0 {
            return 0;
        }
        let hash = fnv1a_64(png_bytes);
        let now = now_epoch();

        // Deduplicate identical images (e.g. re-copying the same screenshot) without extra disk writes!
        if let Some(pos) = self.entries.iter().position(|e| {
            matches!(
                e.kind,
                ClipEntryKind::Image {
                    content_hash,
                    width: w,
                    height: h,
                    ..
                } if content_hash == hash && w == width && h == height
            )
        }) {
            let mut existing = self.entries.remove(pos);
            existing.created_epoch = now;
            let id = existing.id;
            self.entries.insert(0, existing);
            self.sort_pinned_first();
            return id;
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let file_name = format!("clip_{id}_{now}.png");
        if let Some(dir) = image_dir {
            if fs::create_dir_all(dir).is_err() {
                return 0;
            }
            if fs::write(dir.join(&file_name), png_bytes).is_err() {
                return 0;
            }
        }
        self.entries.insert(
            0,
            ClipHistoryEntry {
                id,
                kind: ClipEntryKind::Image { file_name, width, height, byte_size: png_bytes.len() as u64, content_hash: hash },
                pinned: false,
                created_epoch: now,
                source_app: source_app.to_owned(),
            },
        );
        self.enforce_capacity(image_dir);
        self.sort_pinned_first();
        id
    }

    /// Records a live [`OsClipboardSnapshot`] into persistent history (strictly Text & Image;
    /// ignores `Files` so copying large files never bloats storage).
    pub fn record_os_snapshot(&mut self, snap: OsClipboardSnapshot, source_app: &str, image_dir: Option<&Path>) -> bool {
        match snap {
            OsClipboardSnapshot::Text(text) => self.record_text(text, source_app, image_dir) != 0,
            OsClipboardSnapshot::ImagePng { png_bytes, width, height } => {
                self.record_image_png(&png_bytes, width, height, source_app, image_dir) != 0
            }
            OsClipboardSnapshot::Files { .. } | OsClipboardSnapshot::Empty => false,
        }
    }

    fn insert_or_promote(&mut self, kind: ClipEntryKind, source_app: &str, image_dir: Option<&Path>) -> u64 {
        let now = now_epoch();
        if let Some(pos) = self.entries.iter().position(|e| e.kind == kind) {
            let mut existing = self.entries.remove(pos);
            existing.created_epoch = now;
            if !source_app.is_empty() {
                existing.source_app = source_app.to_owned();
            }
            let id = existing.id;
            self.entries.insert(0, existing);
            self.sort_pinned_first();
            return id;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(0, ClipHistoryEntry { id, kind, pinned: false, created_epoch: now, source_app: source_app.to_owned() });
        self.enforce_capacity(image_dir);
        self.sort_pinned_first();
        id
    }

    pub fn toggle_pin(&mut self, id: u64, image_dir: Option<&Path>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.pinned = !entry.pinned;
        }
        self.enforce_capacity(image_dir);
        self.sort_pinned_first();
    }

    pub fn remove(&mut self, id: u64, image_dir: Option<&Path>) {
        if let Some(dir) = image_dir {
            for e in self.entries.iter().filter(|e| e.id == id) {
                if let ClipEntryKind::Image { file_name, .. } = &e.kind {
                    let _ = fs::remove_file(dir.join(file_name));
                }
            }
        }
        self.entries.retain(|e| e.id != id);
    }

    pub fn clear_unpinned(&mut self, image_dir: Option<&Path>) {
        if let Some(dir) = image_dir {
            for e in self.entries.iter().filter(|e| !e.pinned) {
                if let ClipEntryKind::Image { file_name, .. } = &e.kind {
                    let _ = fs::remove_file(dir.join(file_name));
                }
            }
        }
        self.entries.retain(|e| e.pinned);
    }

    #[must_use]
    pub fn pinned_count(&self) -> usize {
        self.entries.iter().filter(|e| e.pinned).count()
    }

    #[must_use]
    pub fn get(&self, id: u64) -> Option<&ClipHistoryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn enforce_capacity(&mut self, image_dir: Option<&Path>) {
        let cap = self.max_unpinned.max(1);
        let mut unpinned_seen = 0usize;
        let mut evicted_files = Vec::new();
        self.entries.retain(|e| {
            if e.pinned {
                true
            } else {
                unpinned_seen += 1;
                if unpinned_seen <= cap {
                    true
                } else {
                    if let ClipEntryKind::Image { file_name, .. } = &e.kind {
                        evicted_files.push(file_name.clone());
                    }
                    false
                }
            }
        });
        if let Some(dir) = image_dir {
            for f in evicted_files {
                let _ = fs::remove_file(dir.join(f));
            }
        }
    }

    fn sort_pinned_first(&mut self) {
        self.entries.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.created_epoch.cmp(&a.created_epoch)).then_with(|| b.id.cmp(&a.id)));
    }
}

/// Encodes straight RGBA8 pixels into a compact lossless PNG byte buffer.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4)).ok_or_else(|| "PNG dimension overflow".to_owned())?;
    if rgba.len() != expected {
        return Err("RGBA buffer length mismatch".to_owned());
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Decodes a PNG byte slice into `(width, height, straight_rgba8)`.
#[must_use]
pub fn decode_png_rgba(png_bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    if buf_size > 256 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let pixels = (info.width as usize).checked_mul(info.height as usize)?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(pixels * 4);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixels * 4);
            for chunk in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixels * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

/// Encodes a slice of paths into a Windows `CF_HDROP` double-null-terminated UTF-16 payload.
#[must_use]
pub fn encode_utf16_path_list(paths: &[PathBuf]) -> Vec<u16> {
    let mut out = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        out.extend(s.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

/// Returns `(ctrl_down, shift_down)` from the host OS input state for modifier-aware clicks.
#[must_use]
pub fn live_ctrl_shift_modifiers() -> (bool, bool) {
    #[cfg(windows)]
    {
        windows_impl::live_ctrl_shift()
    }
    #[cfg(not(windows))]
    {
        (false, false)
    }
}

/// Lock-free monotonic sequence number of the host OS clipboard (changes whenever any app writes).
#[must_use]
pub fn clipboard_sequence_number() -> u32 {
    #[cfg(windows)]
    {
        windows_impl::sequence_number()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Reads the current host OS clipboard (`CF_HDROP` live files, `PNG`/`CF_DIB` image, or `CF_UNICODETEXT`).
#[must_use]
pub fn read_os_clipboard() -> OsClipboardSnapshot {
    #[cfg(windows)]
    {
        windows_impl::read_snapshot()
    }
    #[cfg(not(windows))]
    {
        OsClipboardSnapshot::Empty
    }
}

/// Writes a file list (`CF_HDROP` + `Preferred DropEffect`) to the host OS clipboard (live transfer).
pub fn write_os_clipboard_files(paths: &[PathBuf], effect: FileClipboardEffect) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_files(paths, effect)
    }
    #[cfg(not(windows))]
    {
        let _ = (paths, effect);
        Ok(())
    }
}

/// Writes UTF-16 plain text (`CF_UNICODETEXT`) to the host OS clipboard.
pub fn write_os_clipboard_text(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Ok(())
    }
}

/// Writes a lossless PNG image (`PNG` + `CF_DIB`) to the host OS clipboard.
pub fn write_os_clipboard_image_png(png_bytes: &[u8]) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_image_png(png_bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = png_bytes;
        Ok(())
    }
}

/// Reads a privacy-aware rich snapshot (respecting password-manager exclusion markers + source app).
#[must_use]
pub fn read_os_clipboard_rich() -> OsClipboardRichSnapshot {
    #[cfg(windows)]
    {
        windows_impl::read_rich_snapshot()
    }
    #[cfg(not(windows))]
    {
        OsClipboardRichSnapshot::Empty
    }
}

/// Captures the currently focused OS window handle (`HWND`) for seamless paste-back restoration.
#[must_use]
pub fn capture_foreground_hwnd() -> usize {
    #[cfg(windows)]
    {
        windows_listener::capture_foreground_hwnd()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Restores focus to `target_hwnd` and dispatches a synthetic `Ctrl+V` keystroke.
pub fn restore_focus_and_send_ctrl_v(target_hwnd: usize) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_listener::restore_focus_and_send_ctrl_v(target_hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = target_hwnd;
        Ok(())
    }
}

/// RAII handle to the background Win32 `WM_CLIPBOARDUPDATE` + global `Alt+V` listener thread.
pub struct ClipboardEventHandle {
    #[cfg(windows)]
    _inner: windows_listener::ClipboardListenerHandle,
}

/// Spawns a zero-polling-CPU Win32 message-only clipboard listener (+ optional global `Alt+V` hotkey).
#[must_use]
pub fn spawn_clipboard_listener(
    register_alt_v: bool,
    on_clip_change: std::sync::Arc<dyn Fn() + Send + Sync>,
    on_hotkey: std::sync::Arc<dyn Fn(usize) + Send + Sync>,
) -> ClipboardEventHandle {
    #[cfg(windows)]
    {
        ClipboardEventHandle {
            _inner: windows_listener::ClipboardListenerHandle::spawn(
                register_alt_v,
                on_clip_change,
                on_hotkey,
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (register_alt_v, on_clip_change, on_hotkey);
        ClipboardEventHandle {}
    }
}

/// Runs Windows 10/11 built-in offline WinRT OCR (`Windows.Media.Ocr.OcrEngine`) on a PNG file path.
pub fn run_windows_offline_ocr(png_path: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if !png_path.is_file() {
            return Err("Image file does not exist".to_owned());
        }
        let escaped = png_path.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
             $asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]; \
             function Await($WinRtTask, $ResultType) {{ $asTask = $asTaskGeneric.MakeGenericMethod($ResultType); $netTask = $asTask.Invoke($null, @($WinRtTask)); $netTask.Wait(-1) | Out-Null; $netTask.Result }}; \
             [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime] | Out-Null; \
             [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime] | Out-Null; \
             [Windows.Media.Ocr.OcrEngine,Windows.Media.Ocr,ContentType=WindowsRuntime] | Out-Null; \
             $file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{escaped}')) ([Windows.Storage.StorageFile]); \
             $stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream]); \
             $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder]); \
             $bmp = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap]); \
             $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages(); \
             if ($null -eq $engine) {{ throw 'Windows OCR engine unavailable for current profile languages' }}; \
             $res = Await ($engine.RecognizeAsync($bmp)) ([Windows.Media.Ocr.OcrResult]); \
             Write-Output $res.Text"
        );
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to invoke Windows OCR: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(if err.is_empty() { "Windows OCR failed".to_owned() } else { err });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
    #[cfg(not(windows))]
    {
        let _ = png_path;
        Err("Windows OCR is only supported on Windows".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        ClipEntryKind, FileClipboardEffect, OsClipboardSnapshot, PersistentClipboard, decode_png_rgba, encode_rgba_to_png, encode_utf16_path_list,
        images_dir_for_store,
    };

    #[test]
    fn persistent_text_and_image_clipboard_survives_reboot_and_cleans_up_evicted_pngs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store_path = tmp.path().join("clipboard.db");
        let img_dir = images_dir_for_store(&store_path);

        let png_a = encode_rgba_to_png(2, 2, &[255, 0, 0, 255].repeat(4)).expect("png a");
        let png_b = encode_rgba_to_png(2, 2, &[0, 255, 0, 255].repeat(4)).expect("png b");

        let mut store = PersistentClipboard { max_unpinned: 2, ..Default::default() };

        // Copying large OS files must NOT enter persistent history!
        let recorded_files = store.record_os_snapshot(
            OsClipboardSnapshot::Files { paths: vec![PathBuf::from(r"D:\Games\HugeBuild_80GB.pak")], effect: FileClipboardEffect::Copy },
            "System",
            Some(&img_dir),
        );
        assert!(!recorded_files);
        assert!(store.entries.is_empty());

        // Pin image A, add image B + two texts -> image B gets evicted and its PNG file deleted!
        let id_a = store.record_image_png(&png_a, 2, 2, "System", Some(&img_dir));
        store.toggle_pin(id_a, Some(&img_dir));
        let id_b = store.record_image_png(&png_b, 2, 2, "System", Some(&img_dir));
        let img_b_name = match &store.get(id_b).expect("img b").kind {
            ClipEntryKind::Image { file_name, .. } => file_name.clone(),
            _ => panic!("expected image"),
        };
        assert!(img_dir.join(&img_b_name).is_file());

        store.record_path_text(r"\\192.168.1.10\Builds".to_owned(), "FileCraft", Some(&img_dir));
        store.record_text("sc query nvlddmkm".to_owned(), "System", Some(&img_dir));

        // 1 pinned image + 2 unpinned texts; evicted image B's PNG was cleaned from disk!
        assert_eq!(store.entries.len(), 3);
        assert!(!img_dir.join(&img_b_name).exists());

        store.save_to_path(&store_path).expect("save");
        let reloaded = PersistentClipboard::load_from_path(&store_path);
        assert_eq!(reloaded.entries.len(), 3);
        assert_eq!(reloaded.pinned_count(), 1);
        let ClipEntryKind::Image { file_name, width, height, .. } = &reloaded.entries[0].kind else {
            panic!("expected pinned image first");
        };
        assert_eq!((*width, *height), (2, 2));
        let disk_png = std::fs::read(img_dir.join(file_name)).expect("read pinned png");
        let (dw, dh, _) = decode_png_rgba(&disk_png).expect("decode png");
        assert_eq!((dw, dh), (2, 2));
    }

    #[test]
    fn utf16_dropfiles_payload_is_double_null_terminated() {
        let payload = encode_utf16_path_list(&[PathBuf::from(r"C:\A.txt"), PathBuf::from(r"D:\测试\B.bin")]);
        assert_eq!(payload[payload.len() - 2], 0);
        assert_eq!(payload[payload.len() - 1], 0);
    }
}

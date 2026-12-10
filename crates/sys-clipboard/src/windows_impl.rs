//! Windows native clipboard bridge (`CF_HDROP` + `Preferred DropEffect` + `PNG` / `CF_DIB` + `CF_UNICODETEXT`)
//! with strict RAII resource guards so every caller crate remains `#![forbid(unsafe_code)]`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{BI_BITFIELDS, BI_RGB, BITMAPINFOHEADER};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows_sys::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};

use crate::{FileClipboardEffect, MAX_PERSISTED_IMAGE_BYTES, OsClipboardSnapshot, decode_png_rgba, encode_rgba_to_png, encode_utf16_path_list};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const MAX_READ_TEXT_UTF16: usize = 256 * 1024;
const MAX_IMAGE_DIM: u32 = 8192;

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self, String> {
        for _ in 0..8 {
            // SAFETY: Passing NULL HWND associates clipboard lock with the current task.
            if unsafe { OpenClipboard(null_mut() as HWND) } != 0 {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis(8));
        }
        Err("System clipboard is busy".to_owned())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with a successful OpenClipboard in `ClipboardGuard::open`.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalMemGuard(HGLOBAL);

impl GlobalMemGuard {
    fn alloc(bytes: usize) -> Result<Self, String> {
        // SAFETY: Standard Win32 GMEM_MOVEABLE | GMEM_ZEROINIT allocation.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes) };
        if handle.is_null() {
            return Err("GlobalAlloc failed".to_owned());
        }
        Ok(Self(handle))
    }

    fn into_handle(mut self) -> HANDLE {
        let h = self.0;
        self.0 = null_mut();
        h as HANDLE
    }
}

impl Drop for GlobalMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Only frees memory that was NOT transferred to SetClipboardData.
            unsafe {
                let _ = GlobalFree(self.0);
            }
        }
    }
}

struct GlobalLockGuard {
    hmem: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(hmem: HGLOBAL) -> Option<Self> {
        if hmem.is_null() {
            return None;
        }
        // SAFETY: Locking a valid non-null HGLOBAL handle.
        let ptr = unsafe { GlobalLock(hmem) };
        if ptr.is_null() { None } else { Some(Self { hmem, ptr }) }
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with a successful GlobalLock on the same HGLOBAL.
        unsafe {
            let _ = GlobalUnlock(self.hmem);
        }
    }
}

fn register_format(name: &str) -> u32 {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    // SAFETY: Null-terminated UTF-16 clipboard format name.
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

pub(crate) fn sequence_number() -> u32 {
    // SAFETY: Lock-free Win32 query returning the monotonic clipboard sequence number.
    unsafe { GetClipboardSequenceNumber() }
}

pub(crate) fn live_ctrl_shift() -> (bool, bool) {
    // SAFETY: GetKeyState is a safe read-only query of the current thread's input modifier state.
    let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0;
    let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;
    (ctrl, shift)
}

pub(crate) fn read_rich_snapshot() -> crate::OsClipboardRichSnapshot {
    let source_app = crate::windows_listener::detect_clipboard_source_app();
    let Ok(_clip) = ClipboardGuard::open() else {
        return crate::OsClipboardRichSnapshot::Empty;
    };
    if crate::windows_listener::is_clipboard_sensitive_locked() {
        return crate::OsClipboardRichSnapshot::SensitiveSkipped;
    }

    // 1. Live file drop list (`CF_HDROP`)
    // SAFETY: Clipboard is open and held by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } != 0
        && let Some(paths) = read_hdrop_locked()
        && !paths.is_empty()
    {
        let effect = read_drop_effect_locked().unwrap_or(FileClipboardEffect::Copy);
        return crate::OsClipboardRichSnapshot::Files { paths, effect, source_app };
    }

    // 2. Lossless PNG registered format
    let png_fmt = register_format("PNG");
    // SAFETY: Clipboard is held open by `_clip`.
    if png_fmt != 0
        && unsafe { IsClipboardFormatAvailable(png_fmt) } != 0
        && let Some((png_bytes, width, height)) = read_png_locked(png_fmt)
    {
        return crate::OsClipboardRichSnapshot::ImagePng { png_bytes, width, height, source_app };
    }

    // 3. Standard Win32 CF_DIB bitmap
    // SAFETY: Clipboard is held open by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_DIB) } != 0
        && let Some((png_bytes, width, height)) = read_dib_as_png_locked()
    {
        return crate::OsClipboardRichSnapshot::ImagePng { png_bytes, width, height, source_app };
    }

    // 4. Plain Unicode text (+ optional HTML Format)
    // SAFETY: Clipboard is held open by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } != 0
        && let Some(text) = read_unicode_text_locked()
        && !text.is_empty()
    {
        let rich_html = crate::windows_listener::read_html_format_locked();
        return crate::OsClipboardRichSnapshot::Text { text, rich_html, source_app };
    }

    crate::OsClipboardRichSnapshot::Empty
}

pub(crate) fn read_snapshot() -> OsClipboardSnapshot {
    let Ok(_clip) = ClipboardGuard::open() else {
        return OsClipboardSnapshot::Empty;
    };

    // 1. Live file drop list (used for Explorer <-> FileCraft Ctrl+C/V; NOT persisted in history)
    // SAFETY: Clipboard is open and held by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } != 0
        && let Some(paths) = read_hdrop_locked()
        && !paths.is_empty()
    {
        let effect = read_drop_effect_locked().unwrap_or(FileClipboardEffect::Copy);
        return OsClipboardSnapshot::Files { paths, effect };
    }

    // 2. Lossless PNG registered format (Snipping Tool, Chrome, WeChat, Figma)
    let png_fmt = register_format("PNG");
    // SAFETY: Clipboard is held open by `_clip`.
    if png_fmt != 0
        && unsafe { IsClipboardFormatAvailable(png_fmt) } != 0
        && let Some((png_bytes, width, height)) = read_png_locked(png_fmt)
    {
        return OsClipboardSnapshot::ImagePng { png_bytes, width, height };
    }

    // 3. Standard Win32 CF_DIB bitmap
    // SAFETY: Clipboard is held open by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_DIB) } != 0
        && let Some((png_bytes, width, height)) = read_dib_as_png_locked()
    {
        return OsClipboardSnapshot::ImagePng { png_bytes, width, height };
    }

    // 4. Plain Unicode text
    // SAFETY: Clipboard is held open by `_clip`.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } != 0
        && let Some(text) = read_unicode_text_locked()
        && !text.is_empty()
    {
        return OsClipboardSnapshot::Text(text);
    }

    OsClipboardSnapshot::Empty
}

fn read_hdrop_locked() -> Option<Vec<PathBuf>> {
    // SAFETY: Clipboard is held open by caller; handle is owned by OS clipboard.
    let h = unsafe { GetClipboardData(CF_HDROP) };
    if h.is_null() {
        return None;
    }
    let hdrop = h as HDROP;
    // SAFETY: Querying file count with `0xFFFF_FFFF` does not write to the null buffer.
    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0) };
    if count == 0 || count > 100_000 {
        return None;
    }
    let mut out = Vec::with_capacity(count as usize);
    let mut buf: Vec<u16> = Vec::new();
    for idx in 0..count {
        // SAFETY: Querying required UTF-16 length for entry `idx`.
        let needed = unsafe { DragQueryFileW(hdrop, idx, null_mut(), 0) };
        if needed == 0 {
            continue;
        }
        buf.resize(needed as usize + 1, 0);
        // SAFETY: Buffer has capacity `needed + 1` for UTF-16 chars + null terminator.
        let written = unsafe { DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), buf.len() as u32) };
        if written > 0 {
            let s = String::from_utf16_lossy(&buf[..written as usize]);
            if !s.is_empty() {
                out.push(PathBuf::from(s));
            }
        }
    }
    Some(out)
}

fn read_drop_effect_locked() -> Option<FileClipboardEffect> {
    let fmt = register_format("Preferred DropEffect");
    if fmt == 0 {
        return None;
    }
    // SAFETY: Clipboard is held open by caller.
    if unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
        return None;
    }
    // SAFETY: Handle belongs to OS clipboard while open.
    let h = unsafe { GetClipboardData(fmt) } as HGLOBAL;
    let guard = GlobalLockGuard::lock(h)?;
    // SAFETY: Verify buffer holds at least 4 bytes before reading u32 DWORD.
    let size = unsafe { GlobalSize(h) };
    if size < size_of::<u32>() {
        return None;
    }
    let mut bytes = [0u8; 4];
    // SAFETY: `guard.ptr` is locked and verified >= 4 bytes.
    unsafe {
        copy_nonoverlapping(guard.ptr.cast::<u8>(), bytes.as_mut_ptr(), 4);
    }
    let flags = u32::from_le_bytes(bytes);
    if (flags & DROPEFFECT_MOVE) != 0 { Some(FileClipboardEffect::Cut) } else { Some(FileClipboardEffect::Copy) }
}

fn read_png_locked(png_fmt: u32) -> Option<(Vec<u8>, u32, u32)> {
    // SAFETY: Clipboard is held open by caller.
    let h = unsafe { GetClipboardData(png_fmt) } as HGLOBAL;
    let guard = GlobalLockGuard::lock(h)?;
    // SAFETY: Query byte length of locked clipboard memory block.
    let byte_len = unsafe { GlobalSize(h) };
    if !(24..=MAX_PERSISTED_IMAGE_BYTES).contains(&byte_len) {
        return None;
    }
    let mut raw = vec![0u8; byte_len];
    // SAFETY: `guard.ptr` is locked and has `byte_len` readable bytes.
    unsafe {
        copy_nonoverlapping(guard.ptr.cast::<u8>(), raw.as_mut_ptr(), byte_len);
    }
    let (w, h_px, _) = decode_png_rgba(&raw)?;
    if w == 0 || h_px == 0 || w > MAX_IMAGE_DIM || h_px > MAX_IMAGE_DIM {
        return None;
    }
    Some((raw, w, h_px))
}

fn read_dib_as_png_locked() -> Option<(Vec<u8>, u32, u32)> {
    // SAFETY: Clipboard is held open by caller.
    let h = unsafe { GetClipboardData(CF_DIB) } as HGLOBAL;
    let guard = GlobalLockGuard::lock(h)?;
    // SAFETY: Query byte length of locked DIB block.
    let byte_len = unsafe { GlobalSize(h) };
    if byte_len < size_of::<BITMAPINFOHEADER>() || byte_len > 64 * 1024 * 1024 {
        return None;
    }
    let mut raw = vec![0u8; byte_len];
    // SAFETY: `guard.ptr` is locked and has `byte_len` readable bytes.
    unsafe {
        copy_nonoverlapping(guard.ptr.cast::<u8>(), raw.as_mut_ptr(), byte_len);
    }
    let (w, h_px, rgba) = parse_dib_to_rgba(&raw)?;
    let png_bytes = encode_rgba_to_png(w, h_px, &rgba).ok()?;
    if png_bytes.len() > MAX_PERSISTED_IMAGE_BYTES {
        return None;
    }
    Some((png_bytes, w, h_px))
}

fn parse_dib_to_rgba(raw: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if raw.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr_size = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    if hdr_size < size_of::<BITMAPINFOHEADER>() || hdr_size > raw.len() {
        return None;
    }
    let bi_width = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let bi_height = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let bi_bit_count = u16::from_le_bytes([raw[14], raw[15]]);
    let bi_compression = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);

    if bi_width <= 0 || bi_height == 0 {
        return None;
    }
    let width = bi_width as u32;
    let height = bi_height.unsigned_abs();
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return None;
    }
    if !matches!(bi_bit_count, 24 | 32) {
        return None;
    }
    if bi_compression != BI_RGB && bi_compression != BI_BITFIELDS {
        return None;
    }

    let extra_masks = if bi_compression == BI_BITFIELDS && hdr_size == size_of::<BITMAPINFOHEADER>() { 12usize } else { 0usize };
    let pixel_offset = hdr_size.checked_add(extra_masks)?;
    let bpp = usize::from(bi_bit_count / 8);
    let stride = (width as usize).checked_mul(bpp)?.checked_add(3)? & !3;
    let needed = pixel_offset.checked_add(stride.checked_mul(height as usize)?)?;
    if raw.len() < needed {
        return None;
    }

    let pixels = &raw[pixel_offset..needed];
    let top_down = bi_height < 0;
    let out_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mut rgba = vec![0u8; out_len];
    let mut any_nonzero_alpha = false;

    for y in 0..height as usize {
        let src_y = if top_down { y } else { height as usize - 1 - y };
        let src_row = &pixels[src_y * stride..src_y * stride + width as usize * bpp];
        let dst_row = &mut rgba[y * width as usize * 4..(y + 1) * width as usize * 4];
        for x in 0..width as usize {
            let sp = x * bpp;
            let dp = x * 4;
            dst_row[dp] = src_row[sp + 2];
            dst_row[dp + 1] = src_row[sp + 1];
            dst_row[dp + 2] = src_row[sp];
            let a = if bpp == 4 { src_row[sp + 3] } else { 255 };
            if bpp == 4 && a != 0 {
                any_nonzero_alpha = true;
            }
            dst_row[dp + 3] = a;
        }
    }
    // Many Win32 screenshot tools write 32bpp BI_RGB with alpha byte = 0; treat as opaque.
    if bpp == 4 && !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    Some((width, height, rgba))
}

fn read_unicode_text_locked() -> Option<String> {
    // SAFETY: Clipboard is held open by caller.
    let h = unsafe { GetClipboardData(CF_UNICODETEXT) } as HGLOBAL;
    let guard = GlobalLockGuard::lock(h)?;
    // SAFETY: GlobalSize returns byte length of locked clipboard memory block.
    let byte_len = unsafe { GlobalSize(h) };
    let u16_cap = (byte_len / 2).min(MAX_READ_TEXT_UTF16);
    if u16_cap == 0 {
        return None;
    }
    let mut units = vec![0u16; u16_cap];
    // SAFETY: Copy bounded `u16_cap * 2` bytes from locked clipboard buffer into aligned Vec<u16>.
    unsafe {
        copy_nonoverlapping(guard.ptr.cast::<u8>(), units.as_mut_ptr().cast::<u8>(), u16_cap * 2);
    }
    let nul_pos = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..nul_pos]))
}

pub(crate) fn write_files(paths: &[PathBuf], effect: FileClipboardEffect) -> Result<(), String> {
    if paths.is_empty() {
        return Err("No paths to copy".to_owned());
    }
    let utf16_payload = encode_utf16_path_list(paths);
    let header_bytes = size_of::<DROPFILES>();
    let payload_bytes = utf16_payload.len().checked_mul(size_of::<u16>()).ok_or_else(|| "Clipboard payload overflow".to_owned())?;
    let total_bytes = header_bytes.checked_add(payload_bytes).ok_or_else(|| "Clipboard payload overflow".to_owned())?;

    let hdrop_mem = GlobalMemGuard::alloc(total_bytes)?;
    {
        let lock = GlobalLockGuard::lock(hdrop_mem.0).ok_or_else(|| "GlobalLock failed for CF_HDROP".to_owned())?;
        let header = DROPFILES { pFiles: header_bytes as u32, pt: POINT { x: 0, y: 0 }, fNC: 0, fWide: 1 };
        // SAFETY: `lock.ptr` points to `total_bytes >= header_bytes + payload_bytes`.
        unsafe {
            copy_nonoverlapping((&header as *const DROPFILES).cast::<u8>(), lock.ptr.cast::<u8>(), header_bytes);
            copy_nonoverlapping(utf16_payload.as_ptr().cast::<u8>(), lock.ptr.cast::<u8>().add(header_bytes), payload_bytes);
        }
    }

    let effect_val: u32 = match effect {
        FileClipboardEffect::Copy => DROPEFFECT_COPY,
        FileClipboardEffect::Cut => DROPEFFECT_MOVE,
    };
    let effect_mem = GlobalMemGuard::alloc(size_of::<u32>())?;
    {
        let lock = GlobalLockGuard::lock(effect_mem.0).ok_or_else(|| "GlobalLock failed for DropEffect".to_owned())?;
        let le = effect_val.to_le_bytes();
        // SAFETY: `lock.ptr` holds at least 4 bytes.
        unsafe {
            copy_nonoverlapping(le.as_ptr(), lock.ptr.cast::<u8>(), 4);
        }
    }

    let _clip = ClipboardGuard::open()?;
    // SAFETY: Clipboard is open and owned by `_clip`.
    if unsafe { EmptyClipboard() } == 0 {
        return Err("EmptyClipboard failed".to_owned());
    }
    // SAFETY: Ownership transfers to Windows only when SetClipboardData returns non-null.
    let res = unsafe { SetClipboardData(CF_HDROP, hdrop_mem.0 as HANDLE) };
    if res.is_null() {
        return Err("SetClipboardData(CF_HDROP) failed".to_owned());
    }
    let _ = hdrop_mem.into_handle();

    let fmt = register_format("Preferred DropEffect");
    if fmt != 0 {
        // SAFETY: Ownership transfers to Windows on non-null return.
        let res_eff = unsafe { SetClipboardData(fmt, effect_mem.0 as HANDLE) };
        if !res_eff.is_null() {
            let _ = effect_mem.into_handle();
        }
    }
    Ok(())
}

pub(crate) fn write_text(text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let total_bytes = wide.len().checked_mul(size_of::<u16>()).ok_or_else(|| "Text clipboard overflow".to_owned())?;

    let mem = GlobalMemGuard::alloc(total_bytes)?;
    {
        let lock = GlobalLockGuard::lock(mem.0).ok_or_else(|| "GlobalLock failed for CF_UNICODETEXT".to_owned())?;
        // SAFETY: `lock.ptr` has exact capacity `total_bytes`.
        unsafe {
            copy_nonoverlapping(wide.as_ptr().cast::<u8>(), lock.ptr.cast::<u8>(), total_bytes);
        }
    }

    let _clip = ClipboardGuard::open()?;
    // SAFETY: Clipboard is open and owned by `_clip`.
    if unsafe { EmptyClipboard() } == 0 {
        return Err("EmptyClipboard failed".to_owned());
    }
    // SAFETY: Ownership transfers to Windows only on non-null return.
    let res = unsafe { SetClipboardData(CF_UNICODETEXT, mem.0 as HANDLE) };
    if res.is_null() {
        return Err("SetClipboardData(CF_UNICODETEXT) failed".to_owned());
    }
    let _ = mem.into_handle();
    Ok(())
}

pub(crate) fn write_image_png(png_bytes: &[u8]) -> Result<(), String> {
    let (width, height, rgba) = decode_png_rgba(png_bytes).ok_or_else(|| "Invalid PNG clipboard data".to_owned())?;

    // Build standard bottom-up 32bpp BI_RGB DIB for broad Win32 compatibility
    let hdr_bytes = size_of::<BITMAPINFOHEADER>();
    let pixel_bytes =
        (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4)).ok_or_else(|| "Image clipboard size overflow".to_owned())?;
    let dib_total = hdr_bytes.checked_add(pixel_bytes).ok_or_else(|| "Image clipboard size overflow".to_owned())?;

    let dib_mem = GlobalMemGuard::alloc(dib_total)?;
    {
        let lock = GlobalLockGuard::lock(dib_mem.0).ok_or_else(|| "GlobalLock failed for CF_DIB".to_owned())?;
        let header = BITMAPINFOHEADER {
            biSize: hdr_bytes as u32,
            biWidth: width as i32,
            biHeight: height as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: pixel_bytes as u32,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bgra = vec![0u8; pixel_bytes];
        let row_bytes = width as usize * 4;
        for y in 0..height as usize {
            let src = &rgba[y * row_bytes..(y + 1) * row_bytes];
            let dst_y = height as usize - 1 - y;
            let dst = &mut bgra[dst_y * row_bytes..(dst_y + 1) * row_bytes];
            for x in 0..width as usize {
                let i = x * 4;
                dst[i] = src[i + 2];
                dst[i + 1] = src[i + 1];
                dst[i + 2] = src[i];
                dst[i + 3] = src[i + 3];
            }
        }
        // SAFETY: `lock.ptr` has exact capacity `dib_total = hdr_bytes + pixel_bytes`.
        unsafe {
            copy_nonoverlapping((&header as *const BITMAPINFOHEADER).cast::<u8>(), lock.ptr.cast::<u8>(), hdr_bytes);
            copy_nonoverlapping(bgra.as_ptr(), lock.ptr.cast::<u8>().add(hdr_bytes), pixel_bytes);
        }
    }

    let png_mem = GlobalMemGuard::alloc(png_bytes.len())?;
    {
        let lock = GlobalLockGuard::lock(png_mem.0).ok_or_else(|| "GlobalLock failed for PNG".to_owned())?;
        // SAFETY: `lock.ptr` has exact capacity `png_bytes.len()`.
        unsafe {
            copy_nonoverlapping(png_bytes.as_ptr(), lock.ptr.cast::<u8>(), png_bytes.len());
        }
    }

    let _clip = ClipboardGuard::open()?;
    // SAFETY: Clipboard is open and owned by `_clip`.
    if unsafe { EmptyClipboard() } == 0 {
        return Err("EmptyClipboard failed".to_owned());
    }
    // SAFETY: Ownership transfers to Windows only on non-null return.
    let res_dib = unsafe { SetClipboardData(CF_DIB, dib_mem.0 as HANDLE) };
    if res_dib.is_null() {
        return Err("SetClipboardData(CF_DIB) failed".to_owned());
    }
    let _ = dib_mem.into_handle();

    let png_fmt = register_format("PNG");
    if png_fmt != 0 {
        // SAFETY: Ownership transfers to Windows on non-null return.
        let res_png = unsafe { SetClipboardData(png_fmt, png_mem.0 as HANDLE) };
        if !res_png.is_null() {
            let _ = png_mem.into_handle();
        }
    }
    Ok(())
}

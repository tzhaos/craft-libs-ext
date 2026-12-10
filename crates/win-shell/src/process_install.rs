//! Safe Win32 wrappers for runtime process conflict enumeration, graceful `WM_CLOSE` delivery,
//! Windows Restart Manager registration (`RegisterApplicationRestart`), and `HKCU`/`HKLM` MSI
//! installation inventory.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Recovery::RegisterApplicationRestart;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    NONCLIENTMETRICSW, PostMessageW, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW, WM_CLOSE,
};

use crate::{InstalledMsiEntry, RunningProcessInfo, SystemUiFontInfo};

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Handle was returned by Win32 snapshot / OpenProcess and is uniquely owned here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Registry handle was opened by RegOpenKeyExW and is uniquely owned here.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = OsString::from(s).encode_wide().collect();
    out.push(0);
    out
}

fn wide_slice_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len]).to_string_lossy().into_owned()
}

fn normalize_win_path_lower(p: &Path) -> String {
    let s = p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_ascii_lowercase();
    s.strip_prefix(r"\\?\").unwrap_or(&s).trim_end_matches('\\').to_owned()
}

fn path_is_inside_dir(exe: &Path, target_dir: &Path) -> bool {
    let dir_norm = normalize_win_path_lower(target_dir);
    let exe_norm = normalize_win_path_lower(exe);
    if dir_norm.is_empty() || exe_norm.is_empty() {
        return false;
    }
    exe_norm == dir_norm || exe_norm.starts_with(&format!("{dir_norm}\\"))
}

fn query_process_image_path(pid: u32) -> Result<PathBuf, ()> {
    // SAFETY: Standard Win32 OpenProcess with minimal read-only query privilege.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(());
    }
    let _guard = HandleGuard(handle);
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid for `len` u16 elements and `handle` is valid.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return Err(());
    }
    buf.truncate(len as usize);
    Ok(PathBuf::from(OsString::from_wide(&buf)))
}

struct WindowTitleCollector {
    titles: HashMap<u32, String>,
}

// SAFETY: Win32 EnumWindows callback signature; `lparam` points to `WindowTitleCollector` for the duration of EnumWindows.
unsafe extern "system" fn enum_titles_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    if lparam == 0 {
        return 0;
    }
    // SAFETY: Caller passes a valid `&mut WindowTitleCollector` pointer for the synchronous EnumWindows call.
    let collector = unsafe { &mut *(lparam as *mut WindowTitleCollector) };
    // SAFETY: Read-only window queries on enumerated HWND.
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    if !visible {
        return 1;
    }
    let mut pid: u32 = 0;
    // SAFETY: Valid pointer to `pid`.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 || collector.titles.contains_key(&pid) {
        return 1;
    }
    // SAFETY: Valid HWND.
    let text_len = unsafe { GetWindowTextLengthW(hwnd) };
    if text_len <= 0 {
        return 1;
    }
    let mut buf = vec![0u16; (text_len as usize).saturating_add(1)];
    // SAFETY: `buf` holds at least `text_len + 1` u16 values.
    let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if copied > 0 {
        buf.truncate(copied as usize);
        let title = OsString::from_wide(&buf).to_string_lossy().into_owned();
        if !title.trim().is_empty() {
            collector.titles.insert(pid, title);
        }
    }
    1
}

fn collect_visible_window_titles() -> HashMap<u32, String> {
    let mut collector = WindowTitleCollector { titles: HashMap::new() };
    // SAFETY: Synchronous EnumWindows call passing mutable pointer to stack-owned collector.
    unsafe {
        EnumWindows(Some(enum_titles_cb), (&mut collector as *mut WindowTitleCollector) as LPARAM);
    }
    collector.titles
}

/// Enumerates running processes matching `exe_name` (case-insensitive) whose executable resides
/// inside `target_dir` (excluding `exclude_pid`). Processes that cannot be inspected (e.g. elevated
/// admin processes from a standard-user caller) are still surfaced with `elevated_or_inaccessible = true`
/// so the updater never blindly fails with an unexplained file lock.
pub fn enumerate_processes_in_dir(exe_name: &str, target_dir: &Path, exclude_pid: u32) -> Vec<RunningProcessInfo> {
    // SAFETY: Read-only process snapshot.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Vec::new();
    }
    let _guard = HandleGuard(snap);

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    // SAFETY: `entry.dwSize` is initialized and `snap` is a valid snapshot handle.
    let mut has_next = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    let mut candidates: Vec<(u32, Option<PathBuf>)> = Vec::new();

    while has_next {
        let pid = entry.th32ProcessID;
        if pid != 0 && pid != exclude_pid {
            let name = wide_slice_to_string(&entry.szExeFile);
            if name.eq_ignore_ascii_case(exe_name) {
                match query_process_image_path(pid) {
                    Ok(exe_path) => {
                        if path_is_inside_dir(&exe_path, target_dir) {
                            candidates.push((pid, Some(exe_path)));
                        }
                    }
                    Err(()) => {
                        // Elevated or UIPI-isolated same-name process: report as inaccessible conflict.
                        candidates.push((pid, None));
                    }
                }
            }
        }
        // SAFETY: Valid snapshot handle and properly sized `entry`.
        has_next = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }

    if candidates.is_empty() {
        return Vec::new();
    }
    let titles = collect_visible_window_titles();
    candidates
        .into_iter()
        .map(|(pid, exe_opt)| RunningProcessInfo {
            pid,
            elevated_or_inaccessible: exe_opt.is_none(),
            exe_path: exe_opt.unwrap_or_else(|| target_dir.join(exe_name)),
            window_title: titles.get(&pid).cloned().unwrap_or_default(),
        })
        .collect()
}

struct CloseTarget {
    pid: u32,
    sent: usize,
}

// SAFETY: Win32 EnumWindows callback posting non-blocking `WM_CLOSE` to top-level windows of `pid`.
unsafe extern "system" fn close_pid_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    if lparam == 0 {
        return 0;
    }
    // SAFETY: Pointer refers to stack-owned `CloseTarget` during synchronous `EnumWindows`.
    let target = unsafe { &mut *(lparam as *mut CloseTarget) };
    let mut pid: u32 = 0;
    // SAFETY: Valid pointer to `pid`.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == target.pid {
        // SAFETY: `PostMessageW` is asynchronous and safe against cross-thread deadlocks.
        if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0 {
            target.sent = target.sent.saturating_add(1);
        }
    }
    1
}

/// Posts graceful `WM_CLOSE` to every top-level window owned by `pid`.
pub fn request_graceful_close_pid(pid: u32) -> bool {
    let mut target = CloseTarget { pid, sent: 0 };
    // SAFETY: Synchronous `EnumWindows` with stack-owned `CloseTarget`.
    unsafe {
        EnumWindows(Some(close_pid_cb), (&mut target as *mut CloseTarget) as LPARAM);
    }
    target.sent > 0
}

fn is_pid_still_alive(pid: u32) -> bool {
    // SAFETY: Minimal synchronize permission to test process liveness.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let _guard = HandleGuard(handle);
    // SAFETY: Zero-timeout poll on valid process handle (WAIT_TIMEOUT == 258 means still running).
    unsafe { WaitForSingleObject(handle, 0) == 258 }
}

/// Waits up to `timeout` for all `pids` to terminate, returning any PIDs still running.
pub fn wait_for_pids_exit(pids: &[u32], timeout: Duration) -> Vec<u32> {
    let deadline = Instant::now() + timeout;
    let mut remaining: Vec<u32> = pids.to_vec();
    while !remaining.is_empty() && Instant::now() < deadline {
        remaining.retain(|&pid| is_pid_still_alive(pid));
        if remaining.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    remaining
}

/// Registers the running application with Windows Restart Manager so external MSI upgrades
/// can gracefully close and automatically relaunch it with `args`.
pub fn register_application_restart(args: &str) -> Result<(), String> {
    let wide = to_wide_z(args);
    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the call.
    let hr = unsafe { RegisterApplicationRestart(wide.as_ptr(), 0) };
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("RegisterApplicationRestart failed (HRESULT=0x{:08X})", hr as u32))
    }
}

fn query_reg_string(hkey: HKEY, value_name: &str) -> Option<String> {
    let name_w = to_wide_z(value_name);
    let mut reg_type: u32 = 0;
    let mut byte_len: u32 = 0;
    // SAFETY: Read-only registry size query.
    let rc = unsafe { RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut reg_type, std::ptr::null_mut(), &mut byte_len) };
    if rc != ERROR_SUCCESS || reg_type != REG_SZ || byte_len < 2 || byte_len > 65_536 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    // SAFETY: `buf` is allocated to at least `byte_len` bytes.
    let rc2 = unsafe { RegQueryValueExW(hkey, name_w.as_ptr(), std::ptr::null(), &mut reg_type, buf.as_mut_ptr().cast::<u8>(), &mut byte_len) };
    if rc2 != ERROR_SUCCESS {
        return None;
    }
    Some(wide_slice_to_string(&buf))
}

fn is_valid_msi_guid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    for (i, &ch) in b[1..37].iter().enumerate() {
        let is_dash = matches!(i, 8 | 13 | 18 | 23);
        if is_dash {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn scan_uninstall_hive(root: HKEY, subkey: &str, display_name_exact: &str, per_machine: bool, out: &mut Vec<InstalledMsiEntry>) {
    let path_w = to_wide_z(subkey);
    let mut hive_key: HKEY = std::ptr::null_mut();
    // SAFETY: Read-only registry key open.
    let rc = unsafe { RegOpenKeyExW(root, path_w.as_ptr(), 0, KEY_READ, &mut hive_key) };
    if rc != ERROR_SUCCESS || hive_key.is_null() {
        return;
    }
    let _hive_guard = RegKeyGuard(hive_key);

    let mut index: u32 = 0;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        // SAFETY: Valid key handle and stack buffer.
        let er = unsafe {
            RegEnumKeyExW(
                hive_key,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if er == ERROR_NO_MORE_ITEMS {
            break;
        }
        index = index.saturating_add(1);
        if er != ERROR_SUCCESS || name_len == 0 {
            continue;
        }
        let sub_name = OsString::from_wide(&name_buf[..name_len as usize]).to_string_lossy().into_owned();
        if !is_valid_msi_guid(&sub_name) {
            continue;
        }
        let sub_w = to_wide_z(&sub_name);
        let mut item_key: HKEY = std::ptr::null_mut();
        // SAFETY: Read-only subkey open.
        if unsafe { RegOpenKeyExW(hive_key, sub_w.as_ptr(), 0, KEY_READ, &mut item_key) } != ERROR_SUCCESS || item_key.is_null() {
            continue;
        }
        let _item_guard = RegKeyGuard(item_key);
        let Some(display_name) = query_reg_string(item_key, "DisplayName") else {
            continue;
        };
        if !display_name.eq_ignore_ascii_case(display_name_exact) {
            continue;
        }
        let display_version = query_reg_string(item_key, "DisplayVersion").unwrap_or_default();
        let install_location = query_reg_string(item_key, "InstallLocation")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        out.push(InstalledMsiEntry { product_code: sub_name, display_name, display_version, install_location, per_machine });
    }
}

/// Enumerates all Windows Installer (`.msi`) registrations matching `display_name_exact` across
/// both per-user (`HKCU`) and per-machine (`HKLM`) Uninstall hives.
pub fn enumerate_installed_msi_entries(display_name_exact: &str) -> Vec<InstalledMsiEntry> {
    let mut out = Vec::new();
    const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    const WOW64_UNINSTALL_KEY: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    scan_uninstall_hive(HKEY_CURRENT_USER, UNINSTALL_KEY, display_name_exact, false, &mut out);
    scan_uninstall_hive(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, display_name_exact, true, &mut out);
    scan_uninstall_hive(HKEY_LOCAL_MACHINE, WOW64_UNINSTALL_KEY, display_name_exact, true, &mut out);
    out
}

/// Queries Windows' live configured UI font (`SPI_GETNONCLIENTMETRICS::lfMessageFont`), applies
/// any `FontSubstitutes` mapping, and resolves the actual `.ttf`/`.ttc`/`.otf` path & TTC face
/// index from `HKCU` and `HKLM` Windows Font registries.
pub fn native_system_ui_font() -> Option<SystemUiFontInfo> {
    let mut ncm: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
    // SAFETY: `ncm.cbSize` is initialized to the exact struct size.
    let ok = unsafe { SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, (&mut ncm as *mut NONCLIENTMETRICSW).cast(), 0) };
    if ok == 0 {
        return None;
    }
    let raw_face = wide_slice_to_string(&ncm.lfMessageFont.lfFaceName).trim().to_owned();
    if raw_face.is_empty() {
        return None;
    }
    let face_name = resolve_font_substitute(&raw_face).unwrap_or(raw_face);
    let (path, ttc_index) = resolve_font_file_in_registry(&face_name)?;
    Some(SystemUiFontInfo { face_name, path, ttc_index })
}

fn resolve_font_substitute(face: &str) -> Option<String> {
    const SUB_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\FontSubstitutes";
    let key_w = to_wide_z(SUB_KEY);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: Read-only registry open.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key_w.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }
    let _guard = RegKeyGuard(hkey);
    let mapped = query_reg_string(hkey, face)?;
    let trimmed = mapped.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
}

fn strip_font_type_suffix(reg_name: &str) -> &str {
    let mut s = reg_name.trim();
    for suffix in ["(TrueType)", "(OpenType)", "(All res)"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim();
        }
    }
    s
}

fn match_registry_font_name(reg_name: &str, target_face: &str) -> Option<u32> {
    let clean = strip_font_type_suffix(reg_name);
    let target = target_face.trim();
    if target.is_empty() {
        return None;
    }
    // Check `&`-delimited TrueType Collection entries (e.g. `Microsoft YaHei & Microsoft YaHei UI`).
    for (idx, part) in clean.split('&').enumerate() {
        let p = part.trim();
        if p.eq_ignore_ascii_case(target) {
            return Some(idx as u32);
        }
        // Handle Chinese Windows user-installed font labels like `苹方_中等 常规` or `Foo Regular`.
        for style_tail in [" 常规", " Regular", " Normal"] {
            if let Some(base) = p.strip_suffix(style_tail)
                && base.trim().eq_ignore_ascii_case(target)
            {
                return Some(idx as u32);
            }
        }
    }
    None
}

fn resolve_font_path(raw_val: &str) -> Option<PathBuf> {
    let trimmed = raw_val.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    let full = if candidate.is_absolute() {
        candidate
    } else {
        let win_dir = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        win_dir.join("Fonts").join(candidate)
    };
    // Avoid variable `SegUIVar.ttf` whose un-instanced outlines render overly thin in `ab_glyph`.
    if full
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("seguivar.ttf"))
    {
        let static_segoe = full.with_file_name("segoeui.ttf");
        if static_segoe.is_file() {
            return Some(static_segoe);
        }
    }
    full.is_file().then_some(full)
}

fn scan_fonts_hive(root: HKEY, target_face: &str) -> Option<(PathBuf, u32)> {
    const FONTS_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    let key_w = to_wide_z(FONTS_KEY);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: Read-only registry open.
    if unsafe { RegOpenKeyExW(root, key_w.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut index: u32 = 0;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let mut val_type: u32 = 0;
        let mut data_buf = [0u8; 1024];
        let mut data_len = data_buf.len() as u32;
        // SAFETY: Valid key handle and stack buffers.
        let rc = unsafe {
            RegEnumValueW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                &mut val_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        index = index.saturating_add(1);
        if rc != ERROR_SUCCESS || val_type != REG_SZ || name_len == 0 || data_len < 2 {
            continue;
        }
        let reg_name = OsString::from_wide(&name_buf[..name_len as usize]).to_string_lossy().into_owned();
        if let Some(ttc_index) = match_registry_font_name(&reg_name, target_face) {
            let u16_count = (data_len as usize) / 2;
            let mut u16_vals = Vec::with_capacity(u16_count);
            for chunk in data_buf[..u16_count * 2].as_chunks::<2>().0 {
                u16_vals.push(u16::from_le_bytes(*chunk));
            }
            let val_str = wide_slice_to_string(&u16_vals);
            if let Some(path) = resolve_font_path(&val_str) {
                return Some((path, ttc_index));
            }
        }
    }
    None
}

fn resolve_font_file_in_registry(face_name: &str) -> Option<(PathBuf, u32)> {
    scan_fonts_hive(HKEY_CURRENT_USER, face_name).or_else(|| scan_fonts_hive(HKEY_LOCAL_MACHINE, face_name))
}

#[cfg(test)]
mod tests {
    use super::{is_valid_msi_guid, path_is_inside_dir};
    use std::path::Path;

    #[test]
    fn validates_msi_product_code_guids_strictly() {
        assert!(is_valid_msi_guid("{9F4E2B61-7D53-4E91-9A2B-41D8C3F0E7A2}"));
        assert!(!is_valid_msi_guid("9F4E2B61-7D53-4E91-9A2B-41D8C3F0E7A2"));
        assert!(!is_valid_msi_guid("{9F4E2B61-7D53-4E91-9A2B-41D8C3F0E7ZZ}"));
        assert!(!is_valid_msi_guid("FileCraft"));
    }

    #[test]
    fn path_containment_is_case_insensitive_and_prefix_safe() {
        assert!(path_is_inside_dir(Path::new(r"C:\Apps\FileCraft\filecraft.exe"), Path::new(r"c:\apps\filecraft")));
        assert!(!path_is_inside_dir(Path::new(r"C:\Apps\FileCraftPortable\filecraft.exe"), Path::new(r"C:\Apps\FileCraft")));
    }
}

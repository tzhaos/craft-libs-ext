//! Win32 Shell integration for FileCraft V23 Managed Portable App Deployment:
//! - COM `IShellLinkW` / `IPersistFile` `.lnk` shortcut creation
//! - Per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\FileCraft.Portable.<id>`
//! - Per-user `HKCU\Environment\Path` (`REG_EXPAND_SZ`) add/remove + `WM_SETTINGCHANGE` broadcast
//! - Known folder resolution (`Programs`, `Desktop`, `UserProgramFiles`)

#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LPARAM, S_OK};
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ, REG_SZ, RegDeleteTreeW, RegQueryValueExW,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, SHGetKnownFolderPath,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows_sys::core::{GUID, HRESULT, PCWSTR};

use super::win::{ComObj, ComStaGuard, RegKeyGuard, open_readonly, reg_check, to_wide_z, with_named_mutex};
use crate::PortableUninstallRegistration;

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x0002_1401_0000_0000_c000_0000_0000_0046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x0002_14f9_0000_0000_c000_0000_0000_0046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000_010b_0000_0000_c000_0000_0000_0046);

const UNINSTALL_KEY_PREFIX: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FileCraft.Portable.";

fn normalize_path_segment_key(seg: &str) -> String {
    let trimmed = seg.trim().trim_matches('"').trim();
    let unified = trimmed.replace('/', "\\");
    let stripped = if unified.len() > 3 {
        unified.trim_end_matches('\\')
    } else {
        unified.as_str()
    };
    stripped.to_ascii_lowercase()
}

/// Pure, testable PATH entry insertion (case-insensitive deduplication, preserves existing order).
pub(crate) fn add_dir_to_path_string(current: &str, dir: &str) -> (String, bool) {
    let clean_dir = dir.trim().trim_matches('"').trim();
    if clean_dir.is_empty() {
        return (current.to_owned(), false);
    }
    let target_key = normalize_path_segment_key(clean_dir);
    let mut parts: Vec<String> = current
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if parts.iter().any(|p| normalize_path_segment_key(p) == target_key) {
        return (current.to_owned(), false);
    }
    parts.push(clean_dir.to_owned());
    (parts.join(";"), true)
}

/// Pure, testable PATH entry removal (case-insensitive & trailing-slash tolerant; never wipes others).
pub(crate) fn remove_dir_from_path_string(current: &str, dir: &str) -> (String, bool) {
    let target_key = normalize_path_segment_key(dir);
    if target_key.is_empty() {
        return (current.to_owned(), false);
    }
    let mut kept = Vec::new();
    let mut removed = false;
    for seg in current.split(';') {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if normalize_path_segment_key(trimmed) == target_key {
            removed = true;
        } else {
            kept.push(trimmed.to_owned());
        }
    }
    if removed {
        (kept.join(";"), true)
    } else {
        (current.to_owned(), false)
    }
}

fn known_folder_by_guid(folder_id: &GUID) -> Option<PathBuf> {
    let mut wide_ptr: *mut u16 = null_mut();
    // SAFETY: `folder_id` is a valid static GUID; `wide_ptr` is freed via `CoTaskMemFree`.
    let hr = unsafe { SHGetKnownFolderPath(folder_id, 0, null_mut(), &mut wide_ptr) };
    if hr != S_OK || wide_ptr.is_null() {
        return None;
    }
    // SAFETY: `wide_ptr` is a NUL-terminated UTF-16 string allocated by COM.
    let path = unsafe {
        let mut len = 0usize;
        while len < 32_768 && *wide_ptr.add(len) != 0 {
            len += 1;
        }
        let os = OsString::from_wide(std::slice::from_raw_parts(wide_ptr, len));
        CoTaskMemFree(wide_ptr.cast());
        PathBuf::from(os)
    };
    (!path.as_os_str().is_empty()).then_some(path)
}

pub(super) fn start_menu_programs_dir() -> Option<PathBuf> {
    known_folder_by_guid(&FOLDERID_Programs).or_else(|| {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs"))
    })
}

pub(super) fn desktop_dir() -> Option<PathBuf> {
    known_folder_by_guid(&FOLDERID_Desktop)
}

pub(super) fn local_programs_dir() -> Option<PathBuf> {
    known_folder_by_guid(&FOLDERID_UserProgramFiles).or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Programs"))
    })
}

fn validate_app_id(app_id: &str) -> Result<(), String> {
    if app_id.is_empty()
        || app_id.len() > 128
        || !app_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!("Invalid portable app identifier: '{app_id}'"));
    }
    Ok(())
}

/// Creates a standard Windows `.lnk` Shell Link file using COM `IShellLinkW` + `IPersistFile`.
pub(super) fn create_shortcut_lnk(
    lnk_path: &Path,
    target_exe: &Path,
    working_dir: &Path,
    icon_path: Option<&Path>,
    description: &str,
) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create shortcut parent directory: {e}"))?;
    }
    let _com = ComStaGuard::enter();
    let mut raw_link: *mut c_void = null_mut();
    // SAFETY: Creates `CLSID_ShellLink` in-process COM server on the STA thread.
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut raw_link,
        )
    };
    if hr < 0 || raw_link.is_null() {
        return Err(format!("CoCreateInstance(IShellLinkW) failed (hr=0x{hr:08X})"));
    }
    let link = ComObj(raw_link);

    let target_w = to_wide_z(&target_exe.to_string_lossy());
    let work_w = to_wide_z(&working_dir.to_string_lossy());
    let desc_w = to_wide_z(description);
    let icon_src = icon_path.unwrap_or(target_exe);
    let icon_w = to_wide_z(&icon_src.to_string_lossy());
    let lnk_w = to_wide_z(&lnk_path.to_string_lossy());

    // SAFETY: Standard Windows `IShellLinkW` and `IPersistFile` COM vtable slots (Win95–Win11 ABI).
    unsafe {
        let query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(link.vtable_entry(0));
        let set_description: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT =
            std::mem::transmute(link.vtable_entry(7));
        let set_working_dir: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT =
            std::mem::transmute(link.vtable_entry(9));
        let set_icon_loc: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT =
            std::mem::transmute(link.vtable_entry(17));
        let set_path: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT =
            std::mem::transmute(link.vtable_entry(20));

        let hr_path = set_path(link.0, target_w.as_ptr());
        if hr_path < 0 {
            return Err(format!("IShellLinkW::SetPath failed (hr=0x{hr_path:08X})"));
        }
        let hr_work = set_working_dir(link.0, work_w.as_ptr());
        if hr_work < 0 {
            return Err(format!("IShellLinkW::SetWorkingDirectory failed (hr=0x{hr_work:08X})"));
        }
        if !description.is_empty() {
            let _ = set_description(link.0, desc_w.as_ptr());
        }
        let _ = set_icon_loc(link.0, icon_w.as_ptr(), 0);

        let mut raw_pf: *mut c_void = null_mut();
        let hr_qi = query_interface(link.0, &IID_IPERSIST_FILE, &mut raw_pf);
        if hr_qi < 0 || raw_pf.is_null() {
            return Err(format!("QueryInterface(IPersistFile) failed (hr=0x{hr_qi:08X})"));
        }
        let pf = ComObj(raw_pf);
        let save: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT =
            std::mem::transmute(pf.vtable_entry(6));
        let hr_save = save(pf.0, lnk_w.as_ptr(), 1);
        if hr_save < 0 {
            return Err(format!("IPersistFile::Save failed (hr=0x{hr_save:08X})"));
        }
    }
    Ok(())
}

/// Registers a managed portable application under `HKCU\...\Uninstall\FileCraft.Portable.<app_id>`.
pub(super) fn register_portable_uninstall(entry: &PortableUninstallRegistration) -> Result<(), String> {
    validate_app_id(&entry.app_id)?;
    let key_path = format!("{UNINSTALL_KEY_PREFIX}{}", entry.app_id);
    let key = RegKeyGuard::open(HKEY_CURRENT_USER, &key_path)?;
    key.text("DisplayName", &entry.display_name)?;
    if !entry.display_version.is_empty() {
        key.text("DisplayVersion", &entry.display_version)?;
    }
    if !entry.publisher.is_empty() {
        key.text("Publisher", &entry.publisher)?;
    }
    key.text("InstallLocation", &entry.install_location.to_string_lossy())?;
    let icon_val = format!("\"{}\",0", entry.display_icon_exe.to_string_lossy());
    key.text("DisplayIcon", &icon_val)?;
    if !entry.install_date_yyyymmdd.is_empty() {
        key.text("InstallDate", &entry.install_date_yyyymmdd)?;
    }
    let uninstall_cmd = format!(
        "\"{}\" --uninstall-portable \"{}\"",
        entry.filecraft_exe.to_string_lossy(),
        entry.app_id
    );
    key.text("UninstallString", &uninstall_cmd)?;
    key.text("FileCraftPortableId", &entry.app_id)?;

    let size_kb = entry.estimated_size_kb;
    let one = 1_u32;
    key.set("EstimatedSize", REG_DWORD, (&size_kb as *const u32).cast(), 4)?;
    key.set("NoModify", REG_DWORD, (&one as *const u32).cast(), 4)?;
    key.set("NoRepair", REG_DWORD, (&one as *const u32).cast(), 4)?;
    Ok(())
}

/// Removes `HKCU\...\Uninstall\FileCraft.Portable.<app_id>` cleanly (no-op if already absent).
pub(super) fn unregister_portable_uninstall(app_id: &str) -> Result<(), String> {
    validate_app_id(app_id)?;
    let key_path = format!("{UNINSTALL_KEY_PREFIX}{app_id}");
    let wide = to_wide_z(&key_path);
    // SAFETY: `wide` is NUL-terminated and targets `HKEY_CURRENT_USER` only.
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
    if code == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        reg_check(code)
    }
}

fn read_hkcu_env_path() -> String {
    let Some(env_key) = open_readonly(HKEY_CURRENT_USER, "Environment") else {
        return String::new();
    };
    let name = to_wide_z("Path");
    let mut reg_type = 0_u32;
    let mut byte_len = 0_u32;
    // SAFETY: Queries byte length of `HKCU\Environment\Path`.
    let code = unsafe {
        RegQueryValueExW(
            env_key.handle(),
            name.as_ptr(),
            null_mut(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    if code != ERROR_SUCCESS
        || !matches!(reg_type, REG_SZ | REG_EXPAND_SZ)
        || byte_len == 0
        || byte_len > 65_536
    {
        return String::new();
    }
    let mut buf = vec![0_u16; (byte_len as usize).div_ceil(2)];
    let mut actual_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` has exact writable capacity `actual_bytes`.
    let code2 = unsafe {
        RegQueryValueExW(
            env_key.handle(),
            name.as_ptr(),
            null_mut(),
            &mut reg_type,
            buf.as_mut_ptr().cast(),
            &mut actual_bytes,
        )
    };
    if code2 != ERROR_SUCCESS {
        return String::new();
    }
    let valid_u16 = ((actual_bytes as usize) / 2).min(buf.len());
    let slice = &buf[..valid_u16];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

fn broadcast_environment_change() {
    let env_w = to_wide_z("Environment");
    let mut result = 0_usize;
    // SAFETY: Standard Win32 broadcast notifying Explorer & terminals of `HKCU\Environment` change.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env_w.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            500,
            &mut result,
        );
    }
}

fn mutate_user_path(dir: &Path, add: bool) -> Result<bool, String> {
    let dir_str = dir
        .to_str()
        .ok_or_else(|| "PATH directory cannot be represented as UTF-8".to_owned())?;
    if dir_str.contains([';', '\0']) {
        return Err("PATH directory contains invalid characters".to_owned());
    }
    with_named_mutex("FileCraft.UserPathSync", || {
        let current = read_hkcu_env_path();
        let (updated, changed) = if add {
            add_dir_to_path_string(&current, dir_str)
        } else {
            remove_dir_from_path_string(&current, dir_str)
        };
        if !changed {
            return Ok(false);
        }
        let key = RegKeyGuard::open(HKEY_CURRENT_USER, "Environment")?;
        let wide = to_wide_z(&updated);
        key.set("Path", REG_EXPAND_SZ, wide.as_ptr().cast(), wide.len() * 2)?;
        broadcast_environment_change();
        Ok(true)
    })
}

pub(super) fn add_user_path_entry(dir: &Path) -> Result<bool, String> {
    mutate_user_path(dir, true)
}

pub(super) fn remove_user_path_entry(dir: &Path) -> Result<bool, String> {
    mutate_user_path(dir, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_string_add_dedup_and_remove_handle_case_and_trailing_slashes() {
        let base = r"C:\Windows\System32;C:\Users\Demo\AppData\Local\Programs\Git\cmd";
        let (added, ch1) = add_dir_to_path_string(base, r"C:\Users\Demo\AppData\Local\Programs\MyTool");
        assert!(ch1);
        assert_eq!(
            added,
            r"C:\Windows\System32;C:\Users\Demo\AppData\Local\Programs\Git\cmd;C:\Users\Demo\AppData\Local\Programs\MyTool"
        );

        // Case-insensitive + trailing-backslash duplicate must be ignored.
        let (dup, ch2) = add_dir_to_path_string(&added, r"c:\users\demo\appdata\local\programs\mytool\");
        assert!(!ch2);
        assert_eq!(dup, added);

        // Removal preserves all other entries untouched.
        let (removed, ch3) = remove_dir_from_path_string(&added, r"C:\USERS\DEMO\APPDATA\LOCAL\PROGRAMS\MYTOOL\");
        assert!(ch3);
        assert_eq!(removed, base);

        // Removing absent entry is a clean no-op.
        let (noop, ch4) = remove_dir_from_path_string(&removed, r"C:\NonExistent");
        assert!(!ch4);
        assert_eq!(noop, base);
    }

    #[test]
    fn create_shortcut_lnk_writes_valid_shell_link_in_temp_dir() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("fc_lnk_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let exe_path = dir.join("DummyTool.exe");
        std::fs::write(&exe_path, b"MZ")?;
        let lnk_path = dir.join("Shortcuts").join("DummyTool.lnk");

        create_shortcut_lnk(&lnk_path, &exe_path, &dir, None, "FileCraft unit test shortcut")?;
        assert!(lnk_path.is_file(), "Shortcut .lnk file should be created");
        let bytes = std::fs::read(&lnk_path)?;
        assert!(bytes.len() >= 76, "Valid .lnk must have at least 76-byte ShellLinkHeader");
        // ShellLinkHeader starts with HeaderSize = 0x0000004C (`L\0\0\0`).
        assert_eq!(&bytes[0..4], &[0x4C, 0x00, 0x00, 0x00]);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}

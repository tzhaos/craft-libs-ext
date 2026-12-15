//! Isolated Win32 FFI implementations with RAII resource guards.

#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::mem::zeroed;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LocalFree, S_FALSE, S_OK, SYSTEMTIME,
    WAIT_ABANDONED, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileTimeToLocalFileTime, GetCompressedFileSizeW, GetDiskFreeSpaceExW, GetDriveTypeW, GetFileInformationByHandle, GetLogicalDrives,
    GetVolumeInformationW, INVALID_FILE_SIZE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteTreeW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
    FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, SEE_MASK_INVOKEIDLIST, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    SHELLEXECUTEINFOW, SHEmptyRecycleBinW, SHFILEOPSTRUCTW, SHFileOperationW, SHGetKnownFolderPath, ShellExecuteExW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};

use super::{KnownFolderKind, NativeDriveInfo, NativeDriveKind, NativeFileDiskInfo};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;
const UNIX_TO_WIN_EPOCH_SECS: i64 = 11_644_473_600;

pub(super) struct ComStaGuard {
    should_uninit: bool,
}

impl ComStaGuard {
    pub(super) fn enter() -> Self {
        // SAFETY: Initializes COM STA on the current thread (no-op if already STA or MTA).
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Self { should_uninit: hr == S_OK || hr == S_FALSE }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches a successful `CoInitializeEx` returning `S_OK` or `S_FALSE`.
            unsafe { CoUninitialize() };
        }
    }
}

struct ThreadErrorModeGuard {
    prev_mode: u32,
    active: bool,
}

impl ThreadErrorModeGuard {
    fn suppress_critical_errors() -> Self {
        let mut prev_mode = 0_u32;
        // SAFETY: `prev_mode` is a valid writable stack local.
        let ok = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut prev_mode) };
        Self { prev_mode, active: ok != 0 }
    }
}

impl Drop for ThreadErrorModeGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Restores the previous thread error mode saved on construction.
            unsafe { SetThreadErrorMode(self.prev_mode, null_mut()) };
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns a valid Win32 kernel handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct MutexLockGuard {
    handle: HandleGuard,
    acquired: bool,
}

impl Drop for MutexLockGuard {
    fn drop(&mut self) {
        if self.acquired && !self.handle.0.is_null() {
            // SAFETY: Releases mutex previously acquired by `WaitForSingleObject`.
            unsafe { ReleaseMutex(self.handle.0) };
        }
    }
}

pub(super) fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(super) fn with_named_mutex<T>(lock_name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let full_name = format!("Local\\{lock_name}");
    let wide = to_wide_z(&full_name);
    // SAFETY: `wide` is NUL-terminated UTF-16; default security attributes.
    let handle = unsafe { CreateMutexW(null(), 0, wide.as_ptr()) };
    if handle.is_null() {
        return Err("无法创建跨进程互斥锁".to_owned());
    }
    let handle_guard = HandleGuard(handle);
    // SAFETY: `handle_guard.0` is a valid mutex handle; 15s bounded wait prevents permanent hang.
    let wait = unsafe { WaitForSingleObject(handle_guard.0, 15_000) };
    if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
        return Err(format!("等待跨进程锁超时 (code {wait})"));
    }
    let _lock = MutexLockGuard { handle: handle_guard, acquired: true };
    f()
}

pub(super) fn drives_with_capacity() -> Vec<NativeDriveInfo> {
    let _err_guard = ThreadErrorModeGuard::suppress_critical_errors();
    // SAFETY: GetLogicalDrives takes no arguments and returns a bitmask of A..Z.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for bit in 0_u8..26 {
        if (mask & (1_u32 << bit)) == 0 {
            continue;
        }
        let ch = (b'A' + bit) as char;
        let root = format!("{ch}:\\");
        let wide_root = to_wide_z(&root);
        // SAFETY: `wide_root` is null-terminated UTF-16.
        let dtype = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
        if !matches!(dtype, DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_REMOTE | DRIVE_CDROM | DRIVE_RAMDISK) {
            continue;
        }

        let mut vol_buf = [0_u16; 261];
        let mut fs_buf = [0_u16; 64];
        // SAFETY: `wide_root` is null-terminated and buffers have exact stated lengths.
        let got_vol = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                vol_buf.as_mut_ptr(),
                vol_buf.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };
        // SAFETY: `GetLastError` retrieves the status of `GetVolumeInformationW`.
        let vol_err = if got_vol == 0 { unsafe { GetLastError() } } else { 0 };
        let label = if got_vol != 0 {
            let len = vol_buf.iter().position(|&c| c == 0).unwrap_or(vol_buf.len());
            String::from_utf16_lossy(&vol_buf[..len]).trim().to_owned()
        } else {
            String::new()
        };
        let fs_type = if got_vol != 0 {
            let len = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
            String::from_utf16_lossy(&fs_buf[..len]).trim().to_owned()
        } else {
            String::new()
        };

        let mut free_avail: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        // SAFETY: `wide_root` is null-terminated and output pointers are valid stack locals.
        let got_space = unsafe { GetDiskFreeSpaceExW(wide_root.as_ptr(), &mut free_avail, &mut total, &mut total_free) };
        if got_space == 0 {
            free_avail = 0;
            total = 0;
        }

        let letter = format!("{ch}:");
        let (network_unc, wnet_disconnected) = if dtype == DRIVE_REMOTE {
            super::usb_eject::query_network_unc(&letter)
        } else {
            (None, false)
        };
        let network_disconnected = dtype == DRIVE_REMOTE && (wnet_disconnected || (got_vol == 0 && got_space == 0));

        const FVE_E_LOCKED_VOLUME: u32 = 0x8031_0000;
        const ERROR_ACCESS_DENIED_CODE: u32 = 5;
        let bitlocker_locked = matches!(dtype, DRIVE_FIXED | DRIVE_REMOVABLE)
            && got_vol == 0
            && (vol_err == FVE_E_LOCKED_VOLUME || (vol_err == ERROR_ACCESS_DENIED_CODE && got_space == 0));

        // Skip empty optical / card-reader bays that have no inserted media (unless BitLocker-locked).
        if matches!(dtype, DRIVE_CDROM | DRIVE_REMOVABLE) && got_vol == 0 && got_space == 0 && !bitlocker_locked {
            continue;
        }

        let bus_type = if matches!(dtype, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM) {
            super::usb_eject::query_volume_bus_type(ch)
        } else {
            None
        };
        let is_usb_bus = bus_type == Some(super::usb_eject::BUS_TYPE_USB);
        let is_virtual_disk = matches!(
            bus_type,
            Some(super::usb_eject::BUS_TYPE_VIRTUAL | super::usb_eject::BUS_TYPE_FILE_BACKED_VIRTUAL)
        );

        let kind = match dtype {
            DRIVE_FIXED => NativeDriveKind::Fixed,
            DRIVE_REMOVABLE => NativeDriveKind::Removable,
            DRIVE_REMOTE => NativeDriveKind::Remote,
            DRIVE_CDROM => NativeDriveKind::CdRom,
            DRIVE_RAMDISK => NativeDriveKind::RamDisk,
            _ => NativeDriveKind::Unknown,
        };
        out.push(NativeDriveInfo {
            letter,
            label,
            kind,
            total_bytes: total,
            free_bytes: free_avail,
            fs_type,
            is_usb_bus,
            is_virtual_disk,
            network_unc,
            network_disconnected,
            bitlocker_locked,
        });
    }
    out
}

fn normalize_wide_shell_path(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    for ch in &mut wide {
        if *ch == b'/' as u16 {
            *ch = b'\\' as u16;
        }
    }
    // Strip `\\?\UNC\` -> `\\` and `\\?\` -> `` because SHFileOperationW rejects verbatim prefixes.
    const VERBATIM_UNC: [u16; 8] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16, b'U' as u16, b'N' as u16, b'C' as u16, b'\\' as u16];
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    if wide.len() >= 8 && wide[..8].iter().zip(VERBATIM_UNC.iter()).all(|(a, b)| a.to_ascii_uppercase_u16() == *b) {
        let mut unc = vec![b'\\' as u16, b'\\' as u16];
        unc.extend_from_slice(&wide[8..]);
        wide = unc;
    } else if wide.starts_with(&VERBATIM) {
        wide.drain(..4);
    }
    // Trim redundant trailing backslashes except on drive root (`C:\`).
    while wide.len() > 3 && wide.last() == Some(&(b'\\' as u16)) {
        wide.pop();
    }
    wide
}

trait AsciiUpperU16 {
    fn to_ascii_uppercase_u16(self) -> u16;
}

impl AsciiUpperU16 for u16 {
    fn to_ascii_uppercase_u16(self) -> u16 {
        if (b'a' as u16..=b'z' as u16).contains(&self) { self - 32 } else { self }
    }
}

pub(super) fn send_to_recycle_bin(path: &Path) -> Result<(), String> {
    let _com = ComStaGuard::enter();
    let _err_guard = ThreadErrorModeGuard::suppress_critical_errors();

    let mut wide = normalize_wide_shell_path(path);
    if wide.is_empty() {
        return Err("路径为空，无法移至回收站".to_owned());
    }
    // Reject UNC network paths (`\\server\share`): SHFileOperationW permanently deletes them.
    if wide.len() >= 2 && wide[0] == b'\\' as u16 && wide[1] == b'\\' as u16 {
        return Err("网络共享 (UNC) 路径不支持回收站，请使用永久删除 (Shift+Delete)".to_owned());
    }
    // Must be an absolute drive path (`X:\...`) on a fixed volume with Recycle Bin support.
    if wide.len() < 3 || wide[1] != b':' as u16 || wide[2] != b'\\' as u16 {
        return Err("仅支持本地绝对路径移至回收站".to_owned());
    }
    let root = [wide[0], b':' as u16, b'\\' as u16, 0];
    // SAFETY: `root` is a valid NUL-terminated `X:\` drive root string.
    let dtype = unsafe { GetDriveTypeW(root.as_ptr()) };
    if dtype != DRIVE_FIXED {
        return Err("可移动磁盘或网络驱动器不支持回收站，请使用永久删除 (Shift+Delete)".to_owned());
    }

    // SHFILEOPSTRUCTW.pFrom requires a double-null-terminated string list.
    wide.push(0);
    wide.push(0);

    // SAFETY: SHFILEOPSTRUCTW is a plain Win32 C struct.
    let mut op: SHFILEOPSTRUCTW = unsafe { zeroed() };
    op.hwnd = null_mut() as HWND;
    op.wFunc = FO_DELETE;
    op.pFrom = wide.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;

    // SAFETY: `op.pFrom` points to a valid double-null-terminated UTF-16 buffer for the call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc == 0 && op.fAnyOperationsAborted == 0 { Ok(()) } else { Err(format!("无法移至回收站 (Win32 错误码 {rc})")) }
}

pub(super) fn empty_recycle_bin() -> Result<(), String> {
    let _com = ComStaGuard::enter();
    // SAFETY: Passing NULL root empties Recycle Bins across all drives silently.
    let hr = unsafe { SHEmptyRecycleBinW(null_mut() as HWND, null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
    // S_OK (0) or E_UNEXPECTED (0x8000FFFF when already empty) both leave bin empty cleanly.
    if hr == 0 || hr == -2147418113 { Ok(()) } else { Err(format!("清空回收站失败 (HRESULT 0x{:08X})", hr as u32)) }
}

pub(super) fn shell_execute(verb: &str, file: &str, params: Option<&str>, dir: Option<&str>) -> Result<(), String> {
    let _com = ComStaGuard::enter();
    let w_verb = to_wide_z(verb);
    let w_file = to_wide_z(file);
    let w_params = params.map(to_wide_z);
    let w_dir = dir.map(to_wide_z);

    // SAFETY: All non-null pointers refer to null-terminated UTF-16 slices live across the call.
    let res = unsafe {
        ShellExecuteW(
            null_mut() as HWND,
            w_verb.as_ptr(),
            w_file.as_ptr(),
            w_params.as_ref().map_or(null(), Vec::as_ptr),
            w_dir.as_ref().map_or(null(), Vec::as_ptr),
            SW_SHOWNORMAL,
        )
    };
    let code = res as isize;
    if code > 32 { Ok(()) } else { Err(format!("ShellExecuteW 失败 (code {code})")) }
}

fn shell_execute_verb_on_path(verb: &str, path: &Path) -> Result<(), String> {
    let _com = ComStaGuard::enter();
    let w_verb = to_wide_z(verb);
    let mut wide_path = normalize_wide_shell_path(path);
    if wide_path.is_empty() {
        return Err("路径为空".to_owned());
    }
    wide_path.push(0);
    // SAFETY: Plain Win32 C struct initialized to zero before setting fields.
    let mut info: SHELLEXECUTEINFOW = unsafe { zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.lpVerb = w_verb.as_ptr();
    info.lpFile = wide_path.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info` pointers remain valid for the duration of `ShellExecuteExW`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!("ShellExecuteExW({verb}) failed"))
    }
}

pub(super) fn open_properties(path: &Path) -> Result<(), String> {
    shell_execute_verb_on_path("properties", path)
}

pub(super) fn current_user_sid() -> Option<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: Opens the current process access token with read-only `TOKEN_QUERY`.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 || token.is_null() {
        return None;
    }
    let token_guard = HandleGuard(token);

    let mut needed = 0_u32;
    // SAFETY: First call queries required buffer size.
    unsafe { GetTokenInformation(token_guard.0, TokenUser, null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 4096 {
        return None;
    }
    let mut buf = vec![0_u8; needed as usize];
    // SAFETY: `buf` has exact `needed` writable bytes.
    let ok = unsafe { GetTokenInformation(token_guard.0, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) };
    if ok == 0 {
        return None;
    }
    // SAFETY: `TokenUser` starts with `TOKEN_USER` whose `User.Sid` points inside `buf`.
    let user_sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    if user_sid.is_null() {
        return None;
    }
    let mut wide_ptr: *mut u16 = null_mut();
    // SAFETY: Allocates NUL-terminated SID string owned by caller, freed via `LocalFree`.
    let converted = unsafe { ConvertSidToStringSidW(user_sid, &mut wide_ptr) };
    if converted == 0 || wide_ptr.is_null() {
        return None;
    }
    // SAFETY: `wide_ptr` is a valid NUL-terminated UTF-16 string returned by `ConvertSidToStringSidW`.
    let sid_str = unsafe {
        let mut len = 0usize;
        while *wide_ptr.add(len) != 0 && len < 256 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(wide_ptr, len));
        LocalFree(wide_ptr.cast());
        s
    };
    if sid_str.is_empty() { None } else { Some(sid_str) }
}

pub(super) fn local_time_from_unix(unix_secs: i64) -> Option<(u16, u16, u16, u16, u16)> {
    let win_secs = unix_secs.checked_add(UNIX_TO_WIN_EPOCH_SECS)?;
    if win_secs < 0 {
        return None;
    }
    let ticks = u64::try_from(win_secs).ok()?.checked_mul(10_000_000)?;
    let utc_ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut local_ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: Stack locals are valid `FILETIME` pointers.
    if unsafe { FileTimeToLocalFileTime(&utc_ft, &mut local_ft) } == 0 {
        return None;
    }
    let mut st: SYSTEMTIME = unsafe { zeroed() };
    // SAFETY: Stack locals are valid `FILETIME` and `SYSTEMTIME` pointers.
    if unsafe { FileTimeToSystemTime(&local_ft, &mut st) } == 0 {
        return None;
    }
    Some((st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute))
}

pub(super) fn known_folder_path(kind: KnownFolderKind) -> Option<PathBuf> {
    let _com = ComStaGuard::enter();
    let folder_id = match kind {
        KnownFolderKind::Desktop => &FOLDERID_Desktop,
        KnownFolderKind::Downloads => &FOLDERID_Downloads,
        KnownFolderKind::Documents => &FOLDERID_Documents,
        KnownFolderKind::Pictures => &FOLDERID_Pictures,
        KnownFolderKind::Music => &FOLDERID_Music,
        KnownFolderKind::Videos => &FOLDERID_Videos,
    };
    let mut wide_ptr: *mut u16 = null_mut();
    // SAFETY: `folder_id` is a valid static GUID; `wide_ptr` is freed via `CoTaskMemFree`.
    let hr = unsafe { SHGetKnownFolderPath(folder_id, 0, null_mut(), &mut wide_ptr) };
    if hr != S_OK || wide_ptr.is_null() {
        return None;
    }
    // SAFETY: `wide_ptr` is a valid NUL-terminated UTF-16 string allocated by COM task allocator.
    let path = unsafe {
        let mut len = 0usize;
        while *wide_ptr.add(len) != 0 && len < 32_768 {
            len += 1;
        }
        let os = OsString::from_wide(std::slice::from_raw_parts(wide_ptr, len));
        CoTaskMemFree(wide_ptr.cast());
        PathBuf::from(os)
    };
    if path.as_os_str().is_empty() { None } else { Some(path) }
}

pub(super) struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        // SAFETY: This guard owns the handle returned by RegCreateKeyExW / RegOpenKeyExW.
        unsafe { RegCloseKey(self.0) };
    }
}

pub(super) fn reg_check(code: WIN32_ERROR) -> Result<(), String> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(std::io::Error::from_raw_os_error(code as i32).to_string()) }
}

impl RegKeyGuard {
    pub(super) fn handle(&self) -> HKEY {
        self.0
    }

    pub(super) fn open(parent: HKEY, key: &str) -> Result<Self, String> {
        let key = to_wide_z(key);
        let mut handle = null_mut();
        // SAFETY: Key is NUL-terminated, optional pointers are null and handle is writable.
        reg_check(unsafe { RegCreateKeyExW(parent, key.as_ptr(), 0, null(), 0, KEY_READ | KEY_WRITE | DELETE, null(), &mut handle, null_mut()) })?;
        Ok(Self(handle))
    }

    pub(super) fn text(&self, name: &str, value: &str) -> Result<(), String> {
        let value = to_wide_z(value);
        self.set(name, REG_SZ, value.as_ptr().cast(), value.len() * 2)
    }

    pub(super) fn set(&self, name: &str, kind: u32, value: *const u8, len: usize) -> Result<(), String> {
        let name = to_wide_z(name);
        let len = u32::try_from(len).map_err(|e| e.to_string())?;
        // SAFETY: Callers provide a readable value buffer of at least len bytes.
        reg_check(unsafe { RegSetValueExW(self.0, name.as_ptr(), 0, kind, value, len) })
    }

    pub(super) fn clear_children(&self) -> Result<(), String> {
        let shell = to_wide_z("shell");
        // SAFETY: The guard owns the handle and shell is NUL-terminated.
        let code = unsafe { RegDeleteTreeW(self.0, shell.as_ptr()) };
        if code == ERROR_FILE_NOT_FOUND { Ok(()) } else { reg_check(code) }
    }
}

pub(super) fn write_verb(shell: &RegKeyGuard, key: &str, name: &str, icon: &str, command: &str) -> Result<RegKeyGuard, String> {
    let verb = RegKeyGuard::open(shell.0, key)?;
    verb.text("MUIVerb", name)?;
    verb.text("Icon", icon)?;
    RegKeyGuard::open(verb.0, "command")?.text("", command)?;
    Ok(verb)
}

pub(super) fn sync_context_menu_groups(exe: &Path, groups: &[(String, String)]) -> Result<(), String> {
    let exe_str = exe.to_str().ok_or("Executable path cannot be represented as UTF-8")?;
    if exe_str.contains(['"', '\0']) {
        return Err("Invalid FileCraft executable path".to_owned());
    }
    with_named_mutex("FileCraft.ContextMenuSync", || {
        super::shell_menu::sync_pin_module(exe_str, super::shell_menu::DEFAULT_PIN_ICON, true, true, groups)
    })
}

pub(super) fn open_readonly(parent: HKEY, key: &str) -> Option<RegKeyGuard> {
    let wide_key = to_wide_z(key);
    let mut handle = null_mut();
    // SAFETY: `wide_key` is NUL-terminated and `handle` receives the opened registry key.
    let code = unsafe { RegOpenKeyExW(parent, wide_key.as_ptr(), 0, KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE, &mut handle) };
    if code == ERROR_SUCCESS && !handle.is_null() { Some(RegKeyGuard(handle)) } else { None }
}

fn read_reg_dword(key: &RegKeyGuard, value_name: &str) -> Option<u32> {
    let name = to_wide_z(value_name);
    let mut reg_type = 0_u32;
    let mut val = 0_u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: `val` is a valid 4-byte writable buffer.
    let code = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), &mut reg_type, (&mut val as *mut u32).cast(), &mut byte_len) };
    if code == ERROR_SUCCESS && reg_type == REG_DWORD && byte_len == 4 { Some(val) } else { None }
}

pub(super) fn read_reg_sz(key: &RegKeyGuard, value_name: &str) -> Option<String> {
    let name = to_wide_z(value_name);
    let mut reg_type = 0_u32;
    let mut byte_len = 0_u32;
    // SAFETY: Queries required byte size for the UTF-16 string value.
    let code = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), &mut reg_type, null_mut(), &mut byte_len) };
    if code != ERROR_SUCCESS || reg_type != REG_SZ || !(2..=4096).contains(&byte_len) {
        return None;
    }
    let mut buf = vec![0_u16; (byte_len as usize).div_ceil(2)];
    let mut actual_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` is allocated with `actual_bytes` writable bytes.
    let code2 = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), &mut reg_type, buf.as_mut_ptr().cast(), &mut actual_bytes) };
    if code2 != ERROR_SUCCESS || reg_type != REG_SZ {
        return None;
    }
    let valid_u16 = ((actual_bytes as usize) / 2).min(buf.len());
    let slice = &buf[..valid_u16];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let s = String::from_utf16_lossy(&slice[..end]).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

pub(super) fn list_wsl_distros() -> Vec<String> {
    let Some(lxss) = open_readonly(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Lxss") else {
        return Vec::new();
    };
    let mut distros = Vec::new();
    let mut idx = 0_u32;
    loop {
        let mut sub_buf = [0_u16; 256];
        let mut sub_len = sub_buf.len() as u32;
        // SAFETY: Enumerates subkey names under `Lxss` into `sub_buf`.
        let code = unsafe { RegEnumKeyExW(lxss.0, idx, sub_buf.as_mut_ptr(), &mut sub_len, null_mut(), null_mut(), null_mut(), null_mut()) };
        if code == ERROR_NO_MORE_ITEMS {
            break;
        }
        if code == ERROR_SUCCESS {
            let sub_name = String::from_utf16_lossy(&sub_buf[..sub_len as usize]);
            if let Some(sub_key) = open_readonly(lxss.0, &sub_name)
                // State == 1 means installed & ready; skip installing/uninstalling ghosts.
                && read_reg_dword(&sub_key, "State").unwrap_or(1) == 1
                && let Some(distro) = read_reg_sz(&sub_key, "DistributionName")
                && !distro.starts_with("docker-desktop")
            {
                distros.push(distro);
            }
        }
        idx = idx.saturating_add(1);
        if idx >= 64 {
            break;
        }
    }
    distros.sort_by_key(|a| a.to_lowercase());
    distros.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    distros
}

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_I_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const FOS_PICKFOLDERS: u32 = 0x0000_0020;
const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
pub(super) const SIGDN_FILESYSPATH: i32 = 0x8005_8000_u32 as i32;

pub(super) struct ComObj(pub(super) *mut c_void);

impl ComObj {
    pub(super) unsafe fn vtable_entry(&self, index: usize) -> *const c_void {
        // SAFETY: Every COM interface pointer begins with a pointer to its vtable array.
        let vtable = unsafe { *(self.0 as *const *const *const c_void) };
        unsafe { *vtable.add(index) }
    }
}

impl Drop for ComObj {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `IUnknown::Release` is always vtable slot 2 on valid COM objects.
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(self.vtable_entry(2));
                release(self.0);
            }
        }
    }
}

/// Opens the native Windows 11 Explorer Folder Picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`).
pub(super) fn pick_folder(title: &str) -> Option<PathBuf> {
    let _com = ComStaGuard::enter();
    let mut raw_dlg: *mut c_void = null_mut();
    // SAFETY: Creates an in-process `CLSID_FileOpenDialog` COM object on the STA thread.
    let hr = unsafe { CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, null_mut(), CLSCTX_INPROC_SERVER, &IID_I_FILE_OPEN_DIALOG, &mut raw_dlg) };
    if hr < 0 || raw_dlg.is_null() {
        return None;
    }
    let dlg = ComObj(raw_dlg);

    // SAFETY: Standard `IFileDialog` / `IModalWindow` COM vtable slots (Windows Vista–11 ABI).
    unsafe {
        let get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT = std::mem::transmute(dlg.vtable_entry(10));
        let set_options: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT = std::mem::transmute(dlg.vtable_entry(9));
        let set_title: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT = std::mem::transmute(dlg.vtable_entry(17));
        let show: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT = std::mem::transmute(dlg.vtable_entry(3));
        let get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(dlg.vtable_entry(20));

        let mut opts = 0_u32;
        if get_options(dlg.0, &mut opts) >= 0 {
            let _ = set_options(dlg.0, opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        }
        if !title.is_empty() {
            let w_title = to_wide_z(title);
            let _ = set_title(dlg.0, w_title.as_ptr());
        }
        if show(dlg.0, null_mut()) < 0 {
            return None;
        }
        let mut raw_item: *mut c_void = null_mut();
        if get_result(dlg.0, &mut raw_item) < 0 || raw_item.is_null() {
            return None;
        }
        let item = ComObj(raw_item);
        let get_display_name: unsafe extern "system" fn(*mut c_void, i32, *mut PWSTR) -> HRESULT = std::mem::transmute(item.vtable_entry(5));
        let mut pwstr: PWSTR = null_mut();
        if get_display_name(item.0, SIGDN_FILESYSPATH, &mut pwstr) < 0 || pwstr.is_null() {
            return None;
        }
        let path = read_wide_z_path(pwstr);
        CoTaskMemFree(pwstr.cast());
        path
    }
}

pub(super) unsafe fn read_wide_z_path(ptr: PWSTR) -> Option<PathBuf> {
    let mut len = 0_usize;
    // SAFETY: `ptr` is a NUL-terminated UTF-16 string allocated by COM `IShellItem::GetDisplayName`.
    while len < 32_768 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    Some(PathBuf::from(OsString::from_wide(slice)))
}

/// Queries physical allocated size on disk and NTFS hardlink identity with zero data access.
pub(super) fn file_disk_info(path: &Path) -> Option<NativeFileDiskInfo> {
    let wide = to_wide_path(path);
    let mut high = 0_u32;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `high` is a valid stack pointer.
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    let allocated_bytes = if low == INVALID_FILE_SIZE {
        // SAFETY: `GetLastError` is always safe to call after a Win32 API call.
        if unsafe { GetLastError() } == 0 {
            ((u64::from(high)) << 32) | u64::from(low)
        } else {
            std::fs::symlink_metadata(path).ok()?.len()
        }
    } else {
        ((u64::from(high)) << 32) | u64::from(low)
    };

    // Open with desired_access = 0 (metadata-only query; never triggers cloud hydration).
    // SAFETY: `wide` is NUL-terminated UTF-16; handle is closed deterministically by `HandleGuard`.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Some(NativeFileDiskInfo { allocated_bytes, volume_serial: 0, file_index: 0, link_count: 1 });
    }
    let guard = HandleGuard(raw);
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    // SAFETY: `guard.0` is a valid open handle and `info` is a properly aligned stack struct.
    let ok = unsafe { GetFileInformationByHandle(guard.0, &mut info) };
    if ok == 0 {
        return Some(NativeFileDiskInfo { allocated_bytes, volume_serial: 0, file_index: 0, link_count: 1 });
    }
    let file_index = ((u64::from(info.nFileIndexHigh)) << 32) | u64::from(info.nFileIndexLow);
    Some(NativeFileDiskInfo {
        allocated_bytes,
        volume_serial: info.dwVolumeSerialNumber,
        file_index,
        link_count: info.nNumberOfLinks.max(1),
    })
}

/// Queries the volume filesystem name (e.g. `"NTFS"`) for `root`.
pub(super) fn volume_filesystem(root: &Path) -> Option<String> {
    let _guard = ThreadErrorModeGuard::suppress_critical_errors();
    let mut s = root.to_string_lossy().into_owned();
    if !s.ends_with('\\') {
        s.push('\\');
    }
    let wide = to_wide_z(&s);
    let mut fs_buf = [0_u16; 64];
    // SAFETY: `wide` is NUL-terminated and `fs_buf` has capacity 64 UTF-16 code units.
    let ok = unsafe {
        GetVolumeInformationW(
            wide.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs_buf.as_mut_ptr(),
            fs_buf.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
    if len == 0 { None } else { Some(String::from_utf16_lossy(&fs_buf[..len])) }
}

fn to_wide_path(path: &Path) -> Vec<u16> {
    let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

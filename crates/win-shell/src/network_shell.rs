//! Native Windows LAN discovery (`WNetOpenEnumW`/`WNetEnumResourceW`), SMB share enumeration
//! (`NetShareEnum`), SMB credential connection & Windows Credential Manager (`CredWriteW`),
//! mapped network drives (`WNetAddConnection2W`/`WNetCancelConnection2W`), and Network Shortcuts.

#![allow(unsafe_code)]

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FreeLibrary, HANDLE, HMODULE,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};

use super::usb_eject::extract_drive_letter;
use super::win::{ComStaGuard, drives_with_capacity, to_wide_z};

const RESOURCE_GLOBALNET: u32 = 0x0000_0002;
const RESOURCETYPE_DISK: u32 = 0x0000_0001;
const RESOURCEUSAGE_CONTAINER: u32 = 0x0000_0002;
const RESOURCEDISPLAYTYPE_SERVER: u32 = 0x0000_0002;
const CONNECT_UPDATE_PROFILE: u32 = 0x0000_0001;

const STYPE_DISKTREE: u32 = 0;
const STYPE_TYPE_MASK: u32 = 0x0000_FFFF;

const CRED_TYPE_DOMAIN_PASSWORD: u32 = 2;
const CRED_PERSIST_ENTERPRISE: u32 = 3;

const LAN_ENUM_BUDGET: Duration = Duration::from_millis(3500);

const CLSID_SHELL_LINK: GUID = GUID {
    data1: 0x0002_1401,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_ISHELL_LINK_W: GUID = GUID {
    data1: 0x0002_14F9,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IPERSIST_FILE: GUID = GUID {
    data1: 0x0000_010B,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// Discovered LAN host / SMB server (`\\NAS`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeNetworkHost {
    pub name: String,
    pub unc_root: PathBuf,
    pub comment: String,
}

/// Shared folder exposed by an SMB host (`\\NAS\Documents`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeNetworkShare {
    pub name: String,
    pub unc_path: PathBuf,
    pub comment: String,
    pub is_admin_hidden: bool,
}

/// Saved Windows Network Shortcut entry from `%AppData%\Microsoft\Windows\Network Shortcuts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeNetworkShortcut {
    pub name: String,
    pub target: String,
    pub shortcut_path: PathBuf,
}

/// Structured SMB authentication / connection error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkAuthError {
    AuthRequired { target: String, code: u32 },
    Failed(String),
}

/// Request to map an SMB share (`\\server\share`) to a Windows drive letter (`D:`..`Z:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapNetworkDriveRequest {
    pub letter: String,
    pub remote_unc: String,
    pub persistent: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub save_credential: bool,
}

#[repr(C)]
struct NetResourceW {
    dw_scope: u32,
    dw_type: u32,
    dw_display_type: u32,
    dw_usage: u32,
    lp_local_name: PWSTR,
    lp_remote_name: PWSTR,
    lp_comment: PWSTR,
    lp_provider: PWSTR,
}

#[repr(C)]
struct ShareInfo1 {
    shi1_netname: PWSTR,
    shi1_type: u32,
    shi1_remark: PWSTR,
}

#[repr(C)]
struct CredentialW {
    flags: u32,
    cred_type: u32,
    target_name: PWSTR,
    comment: PWSTR,
    last_written_low: u32,
    last_written_high: u32,
    credential_blob_size: u32,
    credential_blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut c_void,
    target_alias: PWSTR,
    user_name: PWSTR,
}

struct ModuleGuard(HMODULE);

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns a DLL handle loaded via `LoadLibraryW`.
            unsafe { FreeLibrary(self.0) };
        }
    }
}

fn load_dll(name: &str) -> Option<ModuleGuard> {
    let wide = to_wide_z(name);
    // SAFETY: NUL-terminated UTF-16 DLL name.
    let h = unsafe { LoadLibraryW(wide.as_ptr()) };
    if h.is_null() { None } else { Some(ModuleGuard(h)) }
}

/// Returns `true` for Win32 error codes indicating missing/invalid/conflicting SMB credentials.
#[must_use]
pub const fn is_auth_error_code(code: u32) -> bool {
    matches!(code, 5 | 86 | 1219 | 1312 | 1326 | 1331 | 2202)
}

/// Returns `true` when an SMB share name is an administrative/hidden share (`C$`, `ADMIN$`, `IPC$`).
#[must_use]
pub fn is_admin_hidden_share(name: &str) -> bool {
    name.ends_with('$')
}

/// Parses a bare UNC host string (`\\192.168.1.10`, `\\NAS`, `\\NAS\`) into its host name.
///
/// Returns `None` for share paths (`\\NAS\Docs`) or local drive paths (`C:\`).
#[must_use]
pub fn parse_bare_unc_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('/', "\\");
    let rest = trimmed.strip_prefix(r"\\")?;
    let stripped = rest.trim_end_matches('\\');
    if stripped.is_empty() || stripped.contains('\\') || stripped.contains(':') {
        return None;
    }
    Some(stripped.to_owned())
}

/// Validates and normalizes a Windows drive mapping letter (`D:`..=`Z:`).
#[must_use]
pub fn validate_map_drive_letter(letter: &str) -> Option<String> {
    let trimmed = letter.trim().trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    let ch = match bytes.len() {
        1 if bytes[0].is_ascii_alphabetic() => (bytes[0] as char).to_ascii_uppercase(),
        2 if bytes[0].is_ascii_alphabetic() && bytes[1] == b':' => {
            (bytes[0] as char).to_ascii_uppercase()
        }
        _ => return None,
    };
    if ('D'..='Z').contains(&ch) {
        Some(format!("{ch}:"))
    } else {
        None
    }
}

fn normalize_remote_unc(raw: &str) -> Option<String> {
    let clean = raw.trim().replace('/', "\\");
    let rest = clean.strip_prefix(r"\\")?;
    let trimmed = rest.trim_end_matches('\\');
    let mut parts = trimmed.split('\\').filter(|s| !s.is_empty());
    let server = parts.next()?;
    let share = parts.next()?;
    let mut out = format!(r"\\{server}\{share}");
    for seg in parts {
        out.push('\\');
        out.push_str(seg);
    }
    Some(out)
}

fn extract_unc_server(unc: &Path) -> Option<String> {
    let raw = unc.to_string_lossy();
    let rest = raw.trim().strip_prefix(r"\\")?;
    let server = rest.split('\\').next()?.trim();
    if server.is_empty() {
        None
    } else {
        Some(server.to_owned())
    }
}

fn read_wide_z(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0_usize;
    while len < 16_384 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 0 {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice).trim().to_owned()
}

/// Discovers LAN SMB hosts with bounded depth (2) and bounded time budget (~3.5s), merged with
/// servers from currently mapped network drives.
pub(super) fn discover_lan_hosts() -> Vec<NativeNetworkHost> {
    let mut hosts = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Seed instantly from any active mapped network drives.
    for drv in drives_with_capacity() {
        if let Some(unc) = drv.network_unc
            && let Some(server) = extract_unc_server(&unc)
        {
            let key = server.to_ascii_lowercase();
            if seen.insert(key) {
                hosts.push(NativeNetworkHost {
                    unc_root: PathBuf::from(format!(r"\\{server}")),
                    name: server,
                    comment: String::new(),
                });
            }
        }
    }

    // 2. Bounded WNet enumeration over global disk network containers.
    let deadline = Instant::now() + LAN_ENUM_BUDGET;
    if let Some(mpr) = load_dll("mpr.dll") {
        wnet_collect_servers(&mpr, null_mut(), 0, deadline, &mut seen, &mut hosts);
    }

    hosts.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    hosts
}

fn wnet_collect_servers(
    mpr: &ModuleGuard,
    container: *mut NetResourceW,
    depth: u8,
    deadline: Instant,
    seen: &mut HashSet<String>,
    out: &mut Vec<NativeNetworkHost>,
) {
    if depth > 2 || Instant::now() >= deadline {
        return;
    }
    type OpenEnumFn =
        unsafe extern "system" fn(u32, u32, u32, *mut NetResourceW, *mut HANDLE) -> u32;
    type EnumResFn =
        unsafe extern "system" fn(HANDLE, *mut u32, *mut c_void, *mut u32) -> u32;
    type CloseEnumFn = unsafe extern "system" fn(HANDLE) -> u32;

    let Some(open_p) = (unsafe { GetProcAddress(mpr.0, c"WNetOpenEnumW".as_ptr().cast()) }) else {
        return;
    };
    let Some(enum_p) = (unsafe { GetProcAddress(mpr.0, c"WNetEnumResourceW".as_ptr().cast()) }) else {
        return;
    };
    let Some(close_p) = (unsafe { GetProcAddress(mpr.0, c"WNetCloseEnum".as_ptr().cast()) }) else {
        return;
    };
    let wnet_open: OpenEnumFn = unsafe { std::mem::transmute(open_p) };
    let wnet_enum: EnumResFn = unsafe { std::mem::transmute(enum_p) };
    let wnet_close: CloseEnumFn = unsafe { std::mem::transmute(close_p) };

    let mut handle: HANDLE = null_mut();
    let rc = unsafe {
        wnet_open(
            RESOURCE_GLOBALNET,
            RESOURCETYPE_DISK,
            0,
            container,
            &mut handle,
        )
    };
    if rc != ERROR_SUCCESS || handle.is_null() {
        return;
    }

    let mut buf = vec![0_u8; 16_384];
    loop {
        if Instant::now() >= deadline {
            break;
        }
        let mut count = u32::MAX;
        let mut buf_size = buf.len() as u32;
        let rc_enum = unsafe {
            wnet_enum(
                handle,
                &mut count,
                buf.as_mut_ptr().cast::<c_void>(),
                &mut buf_size,
            )
        };
        if rc_enum == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc_enum != ERROR_SUCCESS && rc_enum != ERROR_MORE_DATA {
            break;
        }
        let entries = buf.as_ptr().cast::<NetResourceW>();
        for i in 0..(count as usize) {
            if Instant::now() >= deadline {
                break;
            }
            let res = unsafe { &*entries.add(i) };
            let remote = read_wide_z(res.lp_remote_name);
            let comment = read_wide_z(res.lp_comment);
            if res.dw_display_type == RESOURCEDISPLAYTYPE_SERVER {
                if let Some(host) = parse_bare_unc_host(&remote) {
                    let key = host.to_ascii_lowercase();
                    if seen.insert(key) {
                        out.push(NativeNetworkHost {
                            unc_root: PathBuf::from(format!(r"\\{host}")),
                            name: host,
                            comment,
                        });
                    }
                }
            } else if (res.dw_usage & RESOURCEUSAGE_CONTAINER) != 0 && depth < 2 {
                let mut child_res = NetResourceW {
                    dw_scope: res.dw_scope,
                    dw_type: res.dw_type,
                    dw_display_type: res.dw_display_type,
                    dw_usage: res.dw_usage,
                    lp_local_name: res.lp_local_name,
                    lp_remote_name: res.lp_remote_name,
                    lp_comment: res.lp_comment,
                    lp_provider: res.lp_provider,
                };
                wnet_collect_servers(mpr, &mut child_res, depth + 1, deadline, seen, out);
            }
        }
        if rc_enum != ERROR_MORE_DATA {
            break;
        }
    }
    unsafe {
        let _ = wnet_close(handle);
    }
}

/// Enumerates disk shares exposed by `host` (e.g. `"NAS"` or `"192.168.1.10"`) via `NetShareEnum`.
pub(super) fn enumerate_host_shares(host: &str) -> Result<Vec<NativeNetworkShare>, NetworkAuthError> {
    let clean_host = host.trim().trim_matches(['\\', '/']);
    if clean_host.is_empty() {
        return Err(NetworkAuthError::Failed("Empty network host".to_owned()));
    }
    let target = format!(r"\\{clean_host}");
    let netapi = load_dll("netapi32.dll")
        .ok_or_else(|| NetworkAuthError::Failed("Unable to load netapi32.dll".to_owned()))?;

    type NetShareEnumFn = unsafe extern "system" fn(
        PCWSTR,
        u32,
        *mut *mut u8,
        u32,
        *mut u32,
        *mut u32,
        *mut u32,
    ) -> u32;
    type NetApiBufferFreeFn = unsafe extern "system" fn(*mut c_void) -> u32;

    let Some(enum_p) = (unsafe { GetProcAddress(netapi.0, c"NetShareEnum".as_ptr().cast()) }) else {
        return Err(NetworkAuthError::Failed("NetShareEnum unavailable".to_owned()));
    };
    let Some(free_p) = (unsafe { GetProcAddress(netapi.0, c"NetApiBufferFree".as_ptr().cast()) }) else {
        return Err(NetworkAuthError::Failed("NetApiBufferFree unavailable".to_owned()));
    };
    let net_share_enum: NetShareEnumFn = unsafe { std::mem::transmute(enum_p) };
    let net_free: NetApiBufferFreeFn = unsafe { std::mem::transmute(free_p) };

    let wide_server = to_wide_z(&target);
    let mut buf_ptr: *mut u8 = null_mut();
    let mut entries_read = 0_u32;
    let mut total_entries = 0_u32;
    let mut resume_handle = 0_u32;
    let rc = unsafe {
        net_share_enum(
            wide_server.as_ptr(),
            1,
            &mut buf_ptr,
            u32::MAX,
            &mut entries_read,
            &mut total_entries,
            &mut resume_handle,
        )
    };
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        if !buf_ptr.is_null() {
            unsafe {
                let _ = net_free(buf_ptr.cast());
            }
        }
        if is_auth_error_code(rc) {
            return Err(NetworkAuthError::AuthRequired { target, code: rc });
        }
        return Err(NetworkAuthError::Failed(format!(
            "NetShareEnum({target}) failed (code {rc})"
        )));
    }

    let mut shares = Vec::new();
    if !buf_ptr.is_null() {
        let items = buf_ptr.cast::<ShareInfo1>();
        for i in 0..(entries_read as usize) {
            let entry = unsafe { &*items.add(i) };
            if (entry.shi1_type & STYPE_TYPE_MASK) != STYPE_DISKTREE {
                continue;
            }
            let name = read_wide_z(entry.shi1_netname);
            if name.is_empty() {
                continue;
            }
            let comment = read_wide_z(entry.shi1_remark);
            let is_admin_hidden = is_admin_hidden_share(&name);
            shares.push(NativeNetworkShare {
                unc_path: PathBuf::from(format!(r"{target}\{name}")),
                name,
                comment,
                is_admin_hidden,
            });
        }
        unsafe {
            let _ = net_free(buf_ptr.cast());
        }
    }
    shares.sort_by(|a, b| {
        a.is_admin_hidden
            .cmp(&b.is_admin_hidden)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(shares)
}

/// Connects to an SMB host or share (`\\NAS` or `\\NAS\Share`) with optional credentials.
pub(super) fn connect_network_share(
    remote_unc: &str,
    username: Option<&str>,
    password: Option<&str>,
    save_credential: bool,
) -> Result<(), NetworkAuthError> {
    let target = remote_unc.trim().replace('/', "\\");
    if !target.starts_with(r"\\") {
        return Err(NetworkAuthError::Failed(
            "Network path must start with \\\\".to_owned(),
        ));
    }
    let mpr = load_dll("mpr.dll")
        .ok_or_else(|| NetworkAuthError::Failed("Unable to load mpr.dll".to_owned()))?;
    type AddConnFn = unsafe extern "system" fn(*mut NetResourceW, PCWSTR, PCWSTR, u32) -> u32;
    let Some(add_p) = (unsafe { GetProcAddress(mpr.0, c"WNetAddConnection2W".as_ptr().cast()) }) else {
        return Err(NetworkAuthError::Failed("WNetAddConnection2W unavailable".to_owned()));
    };
    let wnet_add: AddConnFn = unsafe { std::mem::transmute(add_p) };

    let mut wide_remote = to_wide_z(&target);
    let mut nr = NetResourceW {
        dw_scope: 0,
        dw_type: RESOURCETYPE_DISK,
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: null_mut(),
        lp_remote_name: wide_remote.as_mut_ptr(),
        lp_comment: null_mut(),
        lp_provider: null_mut(),
    };
    let user_w = username.filter(|s| !s.trim().is_empty()).map(to_wide_z);
    let pass_w = password.map(to_wide_z);
    let rc = unsafe {
        wnet_add(
            &mut nr,
            pass_w.as_ref().map_or(null(), Vec::as_ptr),
            user_w.as_ref().map_or(null(), Vec::as_ptr),
            0,
        )
    };
    if rc != ERROR_SUCCESS {
        if is_auth_error_code(rc) {
            return Err(NetworkAuthError::AuthRequired { target, code: rc });
        }
        return Err(NetworkAuthError::Failed(format!(
            "WNetAddConnection2W({target}) failed (code {rc})"
        )));
    }
    if save_credential
        && let (Some(user), Some(pass)) = (
            username.filter(|s| !s.trim().is_empty()),
            password,
        )
    {
        let cred_target = extract_unc_server(Path::new(&target)).unwrap_or_else(|| target.clone());
        let _ = save_windows_credential(&cred_target, user, pass);
    }
    Ok(())
}

/// Maps an SMB share (`\\server\share`) to a local drive letter (`D:`..`Z:`) via `WNetAddConnection2W`.
pub(super) fn map_network_drive(req: &MapNetworkDriveRequest) -> Result<PathBuf, NetworkAuthError> {
    let letter = validate_map_drive_letter(&req.letter)
        .ok_or_else(|| NetworkAuthError::Failed("Invalid drive letter (must be D: to Z:)".to_owned()))?;
    let remote = normalize_remote_unc(&req.remote_unc).ok_or_else(|| {
        NetworkAuthError::Failed("Remote path must be a valid \\\\server\\share UNC path".to_owned())
    })?;

    let mpr = load_dll("mpr.dll")
        .ok_or_else(|| NetworkAuthError::Failed("Unable to load mpr.dll".to_owned()))?;
    type AddConnFn = unsafe extern "system" fn(*mut NetResourceW, PCWSTR, PCWSTR, u32) -> u32;
    let Some(add_p) = (unsafe { GetProcAddress(mpr.0, c"WNetAddConnection2W".as_ptr().cast()) }) else {
        return Err(NetworkAuthError::Failed("WNetAddConnection2W unavailable".to_owned()));
    };
    let wnet_add: AddConnFn = unsafe { std::mem::transmute(add_p) };

    let mut wide_local = to_wide_z(&letter);
    let mut wide_remote = to_wide_z(&remote);
    let mut nr = NetResourceW {
        dw_scope: 0,
        dw_type: RESOURCETYPE_DISK,
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: wide_local.as_mut_ptr(),
        lp_remote_name: wide_remote.as_mut_ptr(),
        lp_comment: null_mut(),
        lp_provider: null_mut(),
    };
    let user_w = req
        .username
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(to_wide_z);
    let pass_w = req.password.as_deref().map(to_wide_z);
    let flags = if req.persistent {
        CONNECT_UPDATE_PROFILE
    } else {
        0
    };
    let rc = unsafe {
        wnet_add(
            &mut nr,
            pass_w.as_ref().map_or(null(), Vec::as_ptr),
            user_w.as_ref().map_or(null(), Vec::as_ptr),
            flags,
        )
    };
    if rc != ERROR_SUCCESS {
        if is_auth_error_code(rc) {
            return Err(NetworkAuthError::AuthRequired {
                target: remote,
                code: rc,
            });
        }
        return Err(NetworkAuthError::Failed(format!(
            "Failed to map {letter} to {remote} (code {rc})"
        )));
    }
    if req.save_credential
        && let (Some(user), Some(pass)) = (
            req.username.as_deref().filter(|s| !s.trim().is_empty()),
            req.password.as_deref(),
        )
    {
        let cred_target = extract_unc_server(Path::new(&remote)).unwrap_or(remote);
        let _ = save_windows_credential(&cred_target, user, pass);
    }
    Ok(PathBuf::from(format!("{letter}\\")))
}

/// Disconnects a mapped network drive via `WNetCancelConnection2W`.
pub(super) fn disconnect_network_drive(letter_or_root: &Path, force: bool) -> Result<(), String> {
    let ch = extract_drive_letter(letter_or_root)
        .ok_or_else(|| "Invalid network drive letter".to_owned())?;
    let letter = format!("{ch}:");
    let mpr = load_dll("mpr.dll").ok_or_else(|| "Unable to load mpr.dll".to_owned())?;
    type CancelConnFn = unsafe extern "system" fn(PCWSTR, u32, i32) -> u32;
    let Some(cancel_p) =
        (unsafe { GetProcAddress(mpr.0, c"WNetCancelConnection2W".as_ptr().cast()) })
    else {
        return Err("WNetCancelConnection2W unavailable".to_owned());
    };
    let wnet_cancel: CancelConnFn = unsafe { std::mem::transmute(cancel_p) };
    let wide = to_wide_z(&letter);
    let rc = unsafe { wnet_cancel(wide.as_ptr(), CONNECT_UPDATE_PROFILE, i32::from(force)) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("Failed to disconnect {letter} (code {rc})"))
    }
}

fn save_windows_credential(target: &str, username: &str, password: &str) -> Result<(), String> {
    let advapi = load_dll("advapi32.dll").ok_or_else(|| "Unable to load advapi32.dll".to_owned())?;
    type CredWriteFn = unsafe extern "system" fn(*const CredentialW, u32) -> i32;
    let Some(write_p) = (unsafe { GetProcAddress(advapi.0, c"CredWriteW".as_ptr().cast()) }) else {
        return Err("CredWriteW unavailable".to_owned());
    };
    let cred_write: CredWriteFn = unsafe { std::mem::transmute(write_p) };

    let mut target_w = to_wide_z(target);
    let mut user_w = to_wide_z(username);
    let mut pass_bytes: Vec<u8> = password
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let cred = CredentialW {
        flags: 0,
        cred_type: CRED_TYPE_DOMAIN_PASSWORD,
        target_name: target_w.as_mut_ptr(),
        comment: null_mut(),
        last_written_low: 0,
        last_written_high: 0,
        credential_blob_size: pass_bytes.len() as u32,
        credential_blob: pass_bytes.as_mut_ptr(),
        persist: CRED_PERSIST_ENTERPRISE,
        attribute_count: 0,
        attributes: null_mut(),
        target_alias: null_mut(),
        user_name: user_w.as_mut_ptr(),
    };
    let ok = unsafe { cred_write(&cred, 0) };
    // Zero sensitive password bytes in memory before return.
    for b in &mut pass_bytes {
        *b = 0;
    }
    if ok != 0 {
        Ok(())
    } else {
        Err("CredWriteW failed".to_owned())
    }
}

/// Lists Windows Network Shortcuts stored under `%AppData%\Microsoft\Windows\Network Shortcuts`.
pub(super) fn list_network_shortcuts() -> Vec<NativeNetworkShortcut> {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Vec::new();
    };
    let root = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Network Shortcuts");
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let target = if path.is_dir() {
            let lnk = path.join("target.lnk");
            resolve_lnk_target(&lnk).unwrap_or_default()
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            resolve_lnk_target(&path).unwrap_or_default()
        } else {
            String::new()
        };
        if !target.is_empty() {
            out.push(NativeNetworkShortcut {
                name,
                target,
                shortcut_path: path,
            });
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

fn resolve_lnk_target(lnk_path: &Path) -> Option<String> {
    if !lnk_path.is_file() {
        return None;
    }
    let _com = ComStaGuard::enter();
    let mut link_raw: *mut c_void = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut link_raw,
        )
    };
    if hr < 0 || link_raw.is_null() {
        return None;
    }

    struct ComObj(*mut c_void);
    impl ComObj {
        unsafe fn vtbl(&self, idx: usize) -> *const c_void {
            let vtable = unsafe { *(self.0 as *const *const *const c_void) };
            unsafe { *vtable.add(idx) }
        }
    }
    impl Drop for ComObj {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(self.vtbl(2));
                    let _ = release(self.0);
                }
            }
        }
    }

    let link = ComObj(link_raw);
    let mut pf_raw: *mut c_void = null_mut();
    unsafe {
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(link.vtbl(0));
        if qi(link.0, &IID_IPERSIST_FILE, &mut pf_raw) < 0 || pf_raw.is_null() {
            return None;
        }
    }
    let pf = ComObj(pf_raw);
    let wide = to_wide_z(&lnk_path.to_string_lossy());
    unsafe {
        // IPersistFile::Load is vtable index 5 (IUnknown 0..2, GetClassID 3, IsDirty 4, Load 5).
        let load: unsafe extern "system" fn(*mut c_void, PCWSTR, u32) -> HRESULT =
            std::mem::transmute(pf.vtbl(5));
        if load(pf.0, wide.as_ptr(), 0) < 0 {
            return None;
        }
        // IShellLinkW::GetPath is vtable index 3.
        let get_path: unsafe extern "system" fn(
            *mut c_void,
            *mut u16,
            i32,
            *mut c_void,
            u32,
        ) -> HRESULT = std::mem::transmute(link.vtbl(3));
        let mut buf = [0_u16; 1024];
        let mut find_data = [0_u8; 600];
        if get_path(
            link.0,
            buf.as_mut_ptr(),
            buf.len() as i32,
            find_data.as_mut_ptr().cast(),
            0,
        ) < 0
        {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
    }
}

/// Opens Windows Advanced Sharing Settings (`control.exe /name Microsoft.NetworkAndSharingCenter /page Advanced`).
pub(super) fn open_advanced_sharing_settings() -> Result<(), String> {
    let verb = to_wide_z("open");
    let exe = to_wide_z("control.exe");
    let params = to_wide_z("/name Microsoft.NetworkAndSharingCenter /page Advanced");
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            exe.as_ptr(),
            params.as_ptr(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if rc > 32 {
        Ok(())
    } else {
        Err(format!("Failed to open Advanced Sharing Settings (code {rc})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bare_unc_host_distinguishes_host_from_share_and_local_paths() {
        assert_eq!(
            parse_bare_unc_host(r"\\192.168.1.10"),
            Some("192.168.1.10".to_owned())
        );
        assert_eq!(parse_bare_unc_host(r"\\NAS\"), Some("NAS".to_owned()));
        assert_eq!(parse_bare_unc_host("//my-nas"), Some("my-nas".to_owned()));
        assert_eq!(parse_bare_unc_host(r"\\NAS\share"), None);
        assert_eq!(parse_bare_unc_host(r"C:\Users"), None);
        assert_eq!(parse_bare_unc_host(""), None);
    }

    #[test]
    fn validate_map_drive_letter_accepts_d_through_z_only() {
        assert_eq!(validate_map_drive_letter("z"), Some("Z:".to_owned()));
        assert_eq!(validate_map_drive_letter("N:\\"), Some("N:".to_owned()));
        assert_eq!(validate_map_drive_letter("D:"), Some("D:".to_owned()));
        assert_eq!(validate_map_drive_letter("C:"), None);
        assert_eq!(validate_map_drive_letter("A:"), None);
        assert_eq!(validate_map_drive_letter("ZZ:"), None);
    }

    #[test]
    fn auth_error_codes_and_admin_share_detection_work() {
        assert!(is_auth_error_code(5));
        assert!(is_auth_error_code(86));
        assert!(is_auth_error_code(1219));
        assert!(is_auth_error_code(1326));
        assert!(!is_auth_error_code(0));
        assert!(!is_auth_error_code(53));

        assert!(is_admin_hidden_share("IPC$"));
        assert!(is_admin_hidden_share("C$"));
        assert!(!is_admin_hidden_share("Documents"));
    }
}

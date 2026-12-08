//! Win32 WNet SMB/WebDAV session engine + Windows DPAPI encryption (`CryptProtectData`).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_EXTENDED_ERROR, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SESSION_CREDENTIAL_CONFLICT, HANDLE, LocalFree, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    MAX_PREFERRED_LENGTH, NERR_Success, NetApiBufferFree, NetUseDel, NetUseEnum, USE_CONN, USE_DISCONN, USE_INFO_2, USE_LOTS_OF_FORCE, USE_NETERR,
    USE_OK, USE_PAUSED, USE_RECONN,
};
use windows_sys::Win32::NetworkManagement::WNet::{
    CONNECT_UPDATE_PROFILE, NETRESOURCEW, RESOURCE_CONNECTED, RESOURCE_REMEMBERED, RESOURCETYPE_ANY, RESOURCETYPE_DISK, WNetAddConnection2W,
    WNetCancelConnection2W, WNetCloseEnum, WNetEnumResourceW, WNetOpenEnumW,
};
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

use crate::{ActiveNetSession, NetConnectError, NetConnectRequest, NetConnectSuccess, NetSessionStatus, extract_unc_host, extract_unc_share_root};

const DPAPI_ENTROPY: &[u8] = b"FileCraft.NetworkVault.v1";

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads a NUL-terminated UTF-16 string pointer safely.
///
/// # Safety
/// `ptr` must either be null or point to a valid NUL-terminated UTF-16 buffer.
unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
            if len > 4096 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

pub(crate) fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let mut in_buf = plaintext.to_vec();
    let mut entropy_buf = DPAPI_ENTROPY.to_vec();
    let data_in = CRYPT_INTEGER_BLOB { cbData: u32::try_from(in_buf.len()).map_err(|_| "Secret too large".to_owned())?, pbData: in_buf.as_mut_ptr() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: u32::try_from(entropy_buf.len()).unwrap_or(0), pbData: entropy_buf.as_mut_ptr() };
    let mut data_out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

    // SAFETY: Valid input/entropy blobs; output buffer is freed via LocalFree below.
    let ok = unsafe { CryptProtectData(&data_in, ptr::null(), &entropy, ptr::null_mut(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut data_out) };
    if ok == 0 {
        return Err("Windows DPAPI CryptProtectData failed".to_owned());
    }
    if data_out.pbData.is_null() || data_out.cbData == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: `pbData` is allocated by DPAPI with length `cbData` bytes and freed with LocalFree.
    let protected = unsafe {
        let slice = std::slice::from_raw_parts(data_out.pbData, data_out.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(data_out.pbData.cast::<c_void>());
        vec
    };
    Ok(protected)
}

pub(crate) fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let mut in_buf = ciphertext.to_vec();
    let mut entropy_buf = DPAPI_ENTROPY.to_vec();
    let data_in =
        CRYPT_INTEGER_BLOB { cbData: u32::try_from(in_buf.len()).map_err(|_| "Ciphertext too large".to_owned())?, pbData: in_buf.as_mut_ptr() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: u32::try_from(entropy_buf.len()).unwrap_or(0), pbData: entropy_buf.as_mut_ptr() };
    let mut data_out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

    // SAFETY: Valid ciphertext/entropy blobs; output buffer is freed via LocalFree below.
    let ok =
        unsafe { CryptUnprotectData(&data_in, ptr::null_mut(), &entropy, ptr::null_mut(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut data_out) };
    if ok == 0 {
        return Err("Windows DPAPI CryptUnprotectData failed".to_owned());
    }
    if data_out.pbData.is_null() || data_out.cbData == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: `pbData` is allocated by DPAPI with length `cbData` bytes and freed with LocalFree.
    let plain = unsafe {
        let slice = std::slice::from_raw_parts(data_out.pbData, data_out.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(data_out.pbData.cast::<c_void>());
        vec
    };
    Ok(plain)
}

fn is_ipc_path(remote: &str) -> bool {
    let trimmed = remote.trim_end_matches(['\\', '/']);
    trimmed.rsplit(['\\', '/']).next().is_some_and(|seg| seg.eq_ignore_ascii_case("IPC$"))
}

fn map_use_status(code: u32) -> NetSessionStatus {
    match code {
        USE_OK | USE_CONN | USE_RECONN => NetSessionStatus::Connected,
        USE_DISCONN => NetSessionStatus::Disconnected,
        USE_NETERR => NetSessionStatus::NetworkError,
        USE_PAUSED => NetSessionStatus::Paused,
        _ => NetSessionStatus::Connected,
    }
}

fn merge_session(sessions: &mut Vec<ActiveNetSession>, incoming: ActiveNetSession) {
    if let Some(existing) = sessions.iter_mut().find(|s| {
        s.remote_path.eq_ignore_ascii_case(&incoming.remote_path)
            && s.local_drive.as_deref().map(str::to_ascii_uppercase) == incoming.local_drive.as_deref().map(str::to_ascii_uppercase)
    }) {
        if existing.username.is_none() && incoming.username.is_some() {
            existing.username = incoming.username;
        }
        if existing.provider.is_empty() && !incoming.provider.is_empty() {
            existing.provider = incoming.provider;
        }
        if existing.status == NetSessionStatus::Remembered && incoming.status != NetSessionStatus::Remembered {
            existing.status = incoming.status;
        }
        return;
    }
    sessions.push(incoming);
}

fn enum_net_use_sessions(out: &mut Vec<ActiveNetSession>) {
    let mut resume: u32 = 0;
    loop {
        let mut buf_ptr: *mut u8 = ptr::null_mut();
        let mut entries_read: u32 = 0;
        let mut total_entries: u32 = 0;
        // SAFETY: Standard Win32 `NetUseEnum(level = 2)` returning `USE_INFO_2` array freed via `NetApiBufferFree`.
        let rc = unsafe { NetUseEnum(ptr::null(), 2, &mut buf_ptr, MAX_PREFERRED_LENGTH, &mut entries_read, &mut total_entries, &mut resume) };
        if (rc == NERR_Success || rc == ERROR_MORE_DATA) && !buf_ptr.is_null() {
            let entries = buf_ptr.cast::<USE_INFO_2>();
            for i in 0..(entries_read as usize) {
                // SAFETY: `entries_read` initialized `USE_INFO_2` entries allocated by `NetUseEnum`.
                let ui = unsafe { &*entries.add(i) };
                let remote = unsafe { from_wide_ptr(ui.ui2_remote) };
                if remote.is_empty() {
                    continue;
                }
                let local = unsafe { from_wide_ptr(ui.ui2_local) };
                let user = unsafe { from_wide_ptr(ui.ui2_username) };
                let domain = unsafe { from_wide_ptr(ui.ui2_domainname) };
                let full_user = if user.is_empty() {
                    None
                } else if domain.is_empty() {
                    Some(user)
                } else {
                    Some(format!(r"{domain}\{user}"))
                };
                let host = extract_unc_host(&remote).unwrap_or_default();
                let ipc = is_ipc_path(&remote);
                merge_session(
                    out,
                    ActiveNetSession {
                        remote_path: remote,
                        local_drive: (!local.is_empty()).then_some(local),
                        host,
                        provider: "Microsoft Windows Network".to_owned(),
                        username: full_user,
                        status: map_use_status(ui.ui2_status),
                        is_ipc: ipc,
                    },
                );
            }
            // SAFETY: Free buffer allocated by `NetUseEnum`.
            unsafe {
                NetApiBufferFree(buf_ptr.cast::<c_void>());
            }
        }
        if rc != ERROR_MORE_DATA {
            break;
        }
    }
}

fn enum_wnet_sessions(scope: u32, res_type: u32, default_status: NetSessionStatus, out: &mut Vec<ActiveNetSession>) {
    let mut handle: HANDLE = ptr::null_mut();
    // SAFETY: Standard WNet enumeration of OS connections / remembered drives.
    let open_rc = unsafe { WNetOpenEnumW(scope, res_type, 0, ptr::null(), &mut handle) };
    if open_rc != NO_ERROR || handle.is_null() {
        return;
    }

    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let mut count = u32::MAX;
        let mut buf_size = buf.len() as u32;
        // SAFETY: `buf` is valid writable memory of size `buf_size`.
        let rc = unsafe { WNetEnumResourceW(handle, &mut count, buf.as_mut_ptr().cast::<c_void>(), &mut buf_size) };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_MORE_DATA {
            buf.resize((buf_size as usize).max(buf.len() * 2), 0);
            continue;
        }
        if rc != NO_ERROR {
            break;
        }

        let entries = buf.as_ptr().cast::<NETRESOURCEW>();
        for i in 0..(count as usize) {
            // SAFETY: `WNetEnumResourceW` guarantees `count` initialized `NETRESOURCEW` structs.
            let nr = unsafe { &*entries.add(i) };
            let remote = unsafe { from_wide_ptr(nr.lpRemoteName) };
            if remote.is_empty() {
                continue;
            }
            let local = unsafe { from_wide_ptr(nr.lpLocalName) };
            let provider = unsafe { from_wide_ptr(nr.lpProvider) };
            let host = extract_unc_host(&remote).unwrap_or_default();
            let ipc = is_ipc_path(&remote);
            merge_session(
                out,
                ActiveNetSession {
                    remote_path: remote,
                    local_drive: (!local.is_empty()).then_some(local),
                    host,
                    provider,
                    username: None,
                    status: default_status,
                    is_ipc: ipc,
                },
            );
        }
    }

    // SAFETY: Closing valid enumeration handle returned by `WNetOpenEnumW`.
    unsafe {
        WNetCloseEnum(handle);
    }
}

pub(crate) fn list_active_sessions() -> Vec<ActiveNetSession> {
    let mut sessions = Vec::new();
    // 1. NetUseEnum(level=2): exact `net use` table (includes driveless UNC, IPC$, domain\user, live status!)
    enum_net_use_sessions(&mut sessions);
    // 2. WNet RESOURCE_CONNECTED: catches WebDAV / WebClient & non-LanMan active mounts
    enum_wnet_sessions(RESOURCE_CONNECTED, RESOURCETYPE_ANY, NetSessionStatus::Connected, &mut sessions);
    // 3. WNet RESOURCE_REMEMBERED: catches dormant persistent mapped drives (Z:, etc.)
    enum_wnet_sessions(RESOURCE_REMEMBERED, RESOURCETYPE_DISK, NetSessionStatus::Remembered, &mut sessions);
    // Sort: non-IPC active shares first, then remembered drives, then hidden IPC$ sessions
    sessions.sort_by(|a, b| {
        a.is_ipc
            .cmp(&b.is_ipc)
            .then_with(|| (a.status == NetSessionStatus::Remembered).cmp(&(b.status == NetSessionStatus::Remembered)))
            .then_with(|| a.host.to_ascii_lowercase().cmp(&b.host.to_ascii_lowercase()))
            .then_with(|| a.remote_path.to_ascii_lowercase().cmp(&b.remote_path.to_ascii_lowercase()))
    });
    sessions
}

pub(crate) fn disconnect_remote_share(target: &str, force: bool) -> Result<(), String> {
    let target_w = to_wide_z(target);
    let force_flag = i32::from(force);
    // SAFETY: Valid NUL-terminated UTF-16 path passed to `WNetCancelConnection2W`.
    let rc = unsafe { WNetCancelConnection2W(target_w.as_ptr(), CONNECT_UPDATE_PROFILE, force_flag) };
    if rc == NO_ERROR {
        return Ok(());
    }
    // Fallback to `NetUseDel` with `USE_LOTS_OF_FORCE` (clears hidden IPC$ and stubborn `net use` sessions!)
    // SAFETY: Valid NUL-terminated UTF-16 path passed to `NetUseDel`.
    let net_rc = unsafe { NetUseDel(ptr::null(), target_w.as_ptr(), USE_LOTS_OF_FORCE) };
    if net_rc == NERR_Success { Ok(()) } else { Err(format!("Failed to disconnect {target} (WNet error {rc}, NetUseDel error {net_rc})")) }
}

pub(crate) fn disconnect_host_sessions(host: &str) -> usize {
    let host_clean = host.trim().trim_start_matches('\\');
    if host_clean.is_empty() {
        return 0;
    }
    let mut cleared = 0usize;
    let active = list_active_sessions();
    for s in active {
        if s.host.eq_ignore_ascii_case(host_clean) {
            if let Some(drv) = &s.local_drive
                && disconnect_remote_share(drv, true).is_ok()
            {
                cleared += 1;
            }
            if disconnect_remote_share(&s.remote_path, true).is_ok() {
                cleared += 1;
            }
        }
    }
    // Also explicitly purge hidden IPC$ session which frequently causes Error 1219!
    let ipc = format!(r"\\{host_clean}\IPC$");
    if disconnect_remote_share(&ipc, true).is_ok() {
        cleared += 1;
    }
    cleared
}

fn try_wnet_add(remote: &str, local_drive: Option<&str>, username: &str, password: &str, persistent: bool) -> u32 {
    let mut remote_w = to_wide_z(remote);
    let mut local_w = local_drive.map(to_wide_z);
    let user_w = (!username.trim().is_empty()).then(|| to_wide_z(username.trim()));
    let pass_w = (!password.is_empty()).then(|| to_wide_z(password));

    let nr = NETRESOURCEW {
        dwScope: 0,
        dwType: RESOURCETYPE_DISK,
        dwDisplayType: 0,
        dwUsage: 0,
        lpLocalName: local_w.as_mut().map_or(ptr::null_mut(), Vec::as_mut_ptr),
        lpRemoteName: remote_w.as_mut_ptr(),
        lpComment: ptr::null_mut(),
        lpProvider: ptr::null_mut(),
    };
    let flags = if persistent && local_w.is_some() { CONNECT_UPDATE_PROFILE } else { 0 };
    let user_ptr = user_w.as_ref().map_or(ptr::null(), Vec::as_ptr);
    let pass_ptr = pass_w.as_ref().map_or(ptr::null(), Vec::as_ptr);

    // SAFETY: All pointers live for the entire synchronous `WNetAddConnection2W` call.
    unsafe { WNetAddConnection2W(&nr, pass_ptr, user_ptr, flags) }
}

pub(crate) fn connect_remote_share(req: &NetConnectRequest) -> Result<NetConnectSuccess, NetConnectError> {
    let connect_target = extract_unc_share_root(&req.target_unc).unwrap_or_else(|| req.target_unc.clone());
    let host = extract_unc_host(&connect_target).unwrap_or_default();

    let mut cleared = 0usize;
    if req.reset_host_sessions && !host.is_empty() {
        cleared += disconnect_host_sessions(&host);
    }

    let drive = req.drive_letter.as_deref().map(str::trim).filter(|d| !d.is_empty());

    let mut rc = try_wnet_add(&connect_target, drive, &req.username, &req.password, req.persistent);

    // Automatic Error 1219 / stale-session recovery even if user unchecked reset!
    if (rc == ERROR_SESSION_CREDENTIAL_CONFLICT || rc == ERROR_EXTENDED_ERROR) && !host.is_empty() {
        cleared += disconnect_host_sessions(&host);
        rc = try_wnet_add(&connect_target, drive, &req.username, &req.password, req.persistent);
    }

    if rc == NO_ERROR {
        Ok(NetConnectSuccess { target_unc: req.target_unc.clone(), cleared_stale_sessions: cleared })
    } else {
        Err(NetConnectError::from_win32_code(rc, &connect_target))
    }
}

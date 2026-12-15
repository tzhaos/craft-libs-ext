//! Native Windows WinINet System Proxy Takeover/Restore & Process Elevation detection.
//!
//! Uses `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` + dynamically
//! bound `wininet.dll::InternetSetOptionW` (`INTERNET_OPTION_SETTINGS_CHANGED` /
//! `INTERNET_OPTION_REFRESH`) so browsers and WinINet apps pick up proxy toggles instantly
//! with zero shell process spawns.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, FreeLibrary, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::win::{RegKeyGuard, open_readonly, read_reg_sz, to_wide_z};

const INTERNET_SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
const INTERNET_OPTION_REFRESH: u32 = 37;
const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;

/// Standard Windows loopback and private LAN bypass list for `ProxyOverride`.
pub const DEFAULT_SYSTEM_PROXY_BYPASS: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;<local>";

/// Snapshot of Windows HKCU `Internet Settings` proxy values captured prior to takeover.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemProxySnapshot {
    pub enabled: bool,
    pub server: String,
    pub bypass: String,
}

/// Validates and normalizes a Windows `ProxyServer` value (`host:port` or scheme map).
#[must_use]
pub fn normalize_proxy_server_value(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_owned()
}

/// Normalizes a Windows `ProxyOverride` semicolon list, falling back to [`DEFAULT_SYSTEM_PROXY_BYPASS`].
#[must_use]
pub fn normalize_proxy_bypass_list(raw: &str) -> String {
    let cleaned: Vec<&str> = raw
        .split([';', '\n', '\r'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        DEFAULT_SYSTEM_PROXY_BYPASS.to_owned()
    } else {
        cleaned.join(";")
    }
}

fn read_reg_dword(key: &RegKeyGuard, value_name: &str) -> Option<u32> {
    let wname = to_wide_z(value_name);
    let mut reg_type = 0u32;
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `key` is a valid open HKEY; `val` is properly aligned with exact byte size.
    let rc = unsafe {
        RegQueryValueExW(
            key.handle(),
            wname.as_ptr(),
            null_mut(),
            &mut reg_type,
            (&raw mut val).cast(),
            &mut size,
        )
    };
    (rc == ERROR_SUCCESS && reg_type == REG_DWORD).then_some(val)
}

fn notify_wininet_proxy_changed() {
    let dll_name = to_wide_z("wininet.dll");
    // SAFETY: `dll_name` is a NUL-terminated UTF-16 string; module handle is freed via `FreeLibrary`.
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return;
    }
    // SAFETY: Export name is NUL-terminated ASCII; function signature matches WinINet ABI.
    let proc_ptr = unsafe { GetProcAddress(module, c"InternetSetOptionW".as_ptr().cast()) };
    if let Some(raw_fn) = proc_ptr {
        type InternetSetOptionFn =
            unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
        // SAFETY: `InternetSetOptionW` matches `InternetSetOptionFn` on Windows x64/x86.
        let internet_set_option: InternetSetOptionFn = unsafe { std::mem::transmute(raw_fn) };
        // SAFETY: Passing NULL handle + SETTINGS_CHANGED / REFRESH notifies all WinINet consumers.
        unsafe {
            let _ = internet_set_option(null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, null_mut(), 0);
            let _ = internet_set_option(null_mut(), INTERNET_OPTION_REFRESH, null_mut(), 0);
        }
    }
    // SAFETY: `module` was loaded by `LoadLibraryW` above.
    unsafe {
        let _ = FreeLibrary(module);
    }
}

/// Reads the current user's Windows WinINet proxy settings (`ProxyEnable`, `ProxyServer`, `ProxyOverride`).
#[must_use]
pub fn native_get_system_proxy() -> SystemProxySnapshot {
    let Some(key) = open_readonly(HKEY_CURRENT_USER, INTERNET_SETTINGS_KEY) else {
        return SystemProxySnapshot::default();
    };
    let enabled = read_reg_dword(&key, "ProxyEnable").unwrap_or(0) != 0;
    let server = read_reg_sz(&key, "ProxyServer").unwrap_or_default();
    let bypass = read_reg_sz(&key, "ProxyOverride").unwrap_or_default();
    SystemProxySnapshot {
        enabled,
        server,
        bypass,
    }
}

/// Enables or disables the current user's Windows WinINet system proxy and notifies all apps immediately.
pub fn native_set_system_proxy(enable: bool, server: &str, bypass: &str) -> Result<(), String> {
    let key = RegKeyGuard::open(HKEY_CURRENT_USER, INTERNET_SETTINGS_KEY)?;
    if enable {
        let norm_server = normalize_proxy_server_value(server);
        if norm_server.is_empty() {
            return Err("System proxy server address cannot be empty".to_owned());
        }
        let norm_bypass = normalize_proxy_bypass_list(bypass);
        key.text("ProxyServer", &norm_server)?;
        key.text("ProxyOverride", &norm_bypass)?;
    }
    let flag: u32 = u32::from(enable);
    key.set(
        "ProxyEnable",
        REG_DWORD,
        (&raw const flag).cast(),
        std::mem::size_of::<u32>(),
    )?;
    notify_wininet_proxy_changed();
    Ok(())
}

/// Restores the exact pre-takeover Windows WinINet system proxy snapshot and notifies WinINet.
pub fn native_restore_system_proxy(snapshot: &SystemProxySnapshot) -> Result<(), String> {
    let key = RegKeyGuard::open(HKEY_CURRENT_USER, INTERNET_SETTINGS_KEY)?;
    key.text("ProxyServer", &snapshot.server)?;
    key.text("ProxyOverride", &snapshot.bypass)?;
    let flag: u32 = u32::from(snapshot.enabled);
    key.set(
        "ProxyEnable",
        REG_DWORD,
        (&raw const flag).cast(),
        std::mem::size_of::<u32>(),
    )?;
    notify_wininet_proxy_changed();
    Ok(())
}

/// Returns `true` when the current Windows process holds an elevated Administrator token.
#[must_use]
pub fn native_is_process_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` is closed via `CloseHandle`.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 || token.is_null() {
        return false;
    }
    let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut out_len = 0u32;
    // SAFETY: `token` is valid; `elev` matches `TokenElevation` output struct size.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elev).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut out_len,
        )
    };
    // SAFETY: Closes token opened above.
    unsafe {
        let _ = CloseHandle(token);
    }
    ok != 0 && elev.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_value_and_bypass_normalizers_clean_inputs() {
        assert_eq!(
            normalize_proxy_server_value("  http://127.0.0.1:7897/  "),
            "127.0.0.1:7897"
        );
        assert_eq!(
            normalize_proxy_bypass_list("localhost; 127.*;\n192.168.*;<local>"),
            "localhost;127.*;192.168.*;<local>"
        );
        assert_eq!(normalize_proxy_bypass_list("  ; ; "), DEFAULT_SYSTEM_PROXY_BYPASS);
    }

    #[test]
    fn readonly_system_proxy_and_elevation_probes_never_panic() {
        let snap = native_get_system_proxy();
        let _ = snap.enabled;
        let _ = native_is_process_elevated();
    }
}

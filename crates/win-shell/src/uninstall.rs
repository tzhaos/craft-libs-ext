//! Native Windows Registry, UWP/Appx, Process, and `ShellExecuteExW` wait FFI for UninstallCraft.
//!
//! All registry enumeration runs directly against Win32 APIs (zero PowerShell spawns for listing),
//! completing full desktop + UWP inventory in milliseconds while keeping downstream crates
//! `#![forbid(unsafe_code)]`.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HWND, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_READ, KEY_SET_VALUE,
    KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::{RawUninstallApp, RawUwpPackage, RegHive, RegMatchEntry, RegView, RunningProcessInfo};

const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const APPMODEL_PACKAGES_SUBKEY: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
const APPX_ALL_USERS_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Applications";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Handle opened via RegOpenKeyExW / RegCreateKeyExW and uniquely owned here.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Handle uniquely owned by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct ComStaGuard(bool);

impl ComStaGuard {
    fn enter() -> Self {
        // SAFETY: Standard COM STA init on current thread.
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Self(hr >= 0)
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balanced with CoInitializeEx.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = OsString::from(s).encode_wide().collect();
    out.push(0);
    out
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len]).to_string_lossy().into_owned()
}

const fn hive_to_hkey(hive: RegHive) -> HKEY {
    match hive {
        RegHive::Hklm => HKEY_LOCAL_MACHINE,
        RegHive::Hkcu => HKEY_CURRENT_USER,
    }
}

const fn hive_prefix(hive: RegHive) -> &'static str {
    match hive {
        RegHive::Hklm => "HKEY_LOCAL_MACHINE",
        RegHive::Hkcu => "HKEY_CURRENT_USER",
    }
}

const fn view_flags(view: RegView) -> u32 {
    match view {
        RegView::Native64 => KEY_WOW64_64KEY,
        RegView::Wow32 => KEY_WOW64_32KEY,
        RegView::Default => 0,
    }
}

fn open_reg_key(hive: RegHive, view: RegView, subkey: &str, access: u32) -> Option<RegKeyGuard> {
    let wide = to_wide_z(subkey);
    let mut hkey: HKEY = null_mut();
    // SAFETY: Valid root HKEY, null-terminated UTF-16 subkey, valid output pointer.
    let rc = unsafe {
        RegOpenKeyExW(
            hive_to_hkey(hive),
            wide.as_ptr(),
            0,
            access | view_flags(view),
            &mut hkey,
        )
    };
    if rc == ERROR_SUCCESS && !hkey.is_null() {
        Some(RegKeyGuard(hkey))
    } else {
        None
    }
}

fn read_reg_string(hkey: HKEY, name: &str) -> Option<String> {
    let wname = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut bytes: u32 = 0;
    // SAFETY: Size query with null buffer on open HKEY.
    let rc = unsafe { RegQueryValueExW(hkey, wname.as_ptr(), null_mut(), &mut ty, null_mut(), &mut bytes) };
    if rc != ERROR_SUCCESS || bytes == 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let words = (bytes as usize / 2).saturating_add(1);
    let mut buf = vec![0u16; words];
    let mut out_bytes = (words * 2) as u32;
    // SAFETY: Buffer allocated with `out_bytes` capacity.
    let rc2 = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr().cast::<u8>(),
            &mut out_bytes,
        )
    };
    if rc2 != ERROR_SUCCESS {
        return None;
    }
    let s = wide_to_string(&buf).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn read_reg_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let wname = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut val: u32 = 0;
    let mut bytes: u32 = 4;
    // SAFETY: Valid 4-byte buffer for REG_DWORD query.
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null_mut(),
            &mut ty,
            (&mut val as *mut u32).cast::<u8>(),
            &mut bytes,
        )
    };
    if rc == ERROR_SUCCESS && ty == REG_DWORD {
        Some(val)
    } else {
        None
    }
}

fn enum_subkey_names(hkey: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx: u32 = 0;
    let mut buf = vec![0u16; 512];
    loop {
        let mut len = buf.len() as u32;
        // SAFETY: Valid open HKEY and writable UTF-16 buffer of length `len`.
        let rc = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_SUCCESS && len > 0 {
            out.push(wide_to_string(&buf[..len as usize]));
        }
        idx = idx.saturating_add(1);
    }
    out
}

fn enum_value_names_and_strings(hkey: HKEY) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut idx: u32 = 0;
    let mut name_buf = vec![0u16; 256];
    let mut data_buf = vec![0u8; 2048];
    loop {
        let mut nlen = name_buf.len() as u32;
        let mut dlen = data_buf.len() as u32;
        let mut ty: u32 = 0;
        // SAFETY: Valid open HKEY and buffers.
        let rc = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut nlen,
                null_mut(),
                &mut ty,
                data_buf.as_mut_ptr(),
                &mut dlen,
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_SUCCESS {
            let vname = wide_to_string(&name_buf[..nlen as usize]);
            let sval = if (ty == REG_SZ || ty == REG_EXPAND_SZ) && dlen >= 2 {
                let slice = &data_buf[..(dlen as usize).min(data_buf.len())];
                let u16s: Vec<u16> = slice
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                Some(wide_to_string(&u16s))
            } else {
                None
            };
            out.push((vname, sval));
        }
        idx = idx.saturating_add(1);
    }
    out
}

fn display_reg_path(hive: RegHive, view: RegView, subkey: &str) -> String {
    if hive == RegHive::Hklm && view == RegView::Wow32 {
        if let Some(rest) = subkey.strip_prefix("SOFTWARE\\") {
            return format!("{}\\SOFTWARE\\WOW6432Node\\{rest}", hive_prefix(hive));
        }
        if let Some(rest) = subkey.strip_prefix("Software\\") {
            return format!("{}\\SOFTWARE\\WOW6432Node\\{rest}", hive_prefix(hive));
        }
    }
    format!("{}\\{subkey}", hive_prefix(hive))
}

fn read_uninstall_hive(hive: RegHive, view: RegView, out: &mut Vec<RawUninstallApp>) {
    let Some(root) = open_reg_key(hive, view, UNINSTALL_SUBKEY, KEY_READ) else {
        return;
    };
    for sub in enum_subkey_names(root.0) {
        let full_sub = format!("{UNINSTALL_SUBKEY}\\{sub}");
        let Some(k) = open_reg_key(hive, view, &full_sub, KEY_READ) else {
            continue;
        };
        let Some(display_name) = read_reg_string(k.0, "DisplayName") else {
            continue;
        };
        out.push(RawUninstallApp {
            hive,
            view,
            subkey_name: sub,
            registry_subkey: full_sub.clone(),
            full_reg_path: display_reg_path(hive, view, &full_sub),
            display_name,
            display_version: read_reg_string(k.0, "DisplayVersion").unwrap_or_default(),
            publisher: read_reg_string(k.0, "Publisher").unwrap_or_default(),
            install_date: read_reg_string(k.0, "InstallDate").unwrap_or_default(),
            install_location: read_reg_string(k.0, "InstallLocation").map(PathBuf::from),
            uninstall_string: read_reg_string(k.0, "UninstallString").unwrap_or_default(),
            quiet_uninstall_string: read_reg_string(k.0, "QuietUninstallString").unwrap_or_default(),
            display_icon: read_reg_string(k.0, "DisplayIcon").unwrap_or_default(),
            url_info_about: read_reg_string(k.0, "URLInfoAbout")
                .or_else(|| read_reg_string(k.0, "HelpLink"))
                .unwrap_or_default(),
            estimated_size_kb: read_reg_dword(k.0, "EstimatedSize").unwrap_or(0),
            system_component: read_reg_dword(k.0, "SystemComponent").unwrap_or(0) != 0,
            windows_installer: read_reg_dword(k.0, "WindowsInstaller").unwrap_or(0) != 0,
            no_remove: read_reg_dword(k.0, "NoRemove").unwrap_or(0) != 0,
            parent_key_name: read_reg_string(k.0, "ParentKeyName").unwrap_or_default(),
            release_type: read_reg_string(k.0, "ReleaseType").unwrap_or_default(),
        });
    }
}

pub(crate) fn enumerate_uninstall_apps() -> Vec<RawUninstallApp> {
    let mut out = Vec::with_capacity(256);
    read_uninstall_hive(RegHive::Hklm, RegView::Native64, &mut out);
    read_uninstall_hive(RegHive::Hklm, RegView::Wow32, &mut out);
    read_uninstall_hive(RegHive::Hkcu, RegView::Native64, &mut out);
    out
}

fn parse_package_full_name(full: &str) -> (String, String, String) {
    // Format: <Name>_<Version>_<Arch>_<ResourceId>_<PublisherId>
    let parts: Vec<&str> = full.split('_').collect();
    if parts.len() >= 5 {
        let name = parts[0].to_owned();
        let version = parts[1].to_owned();
        let pub_id = parts[parts.len() - 1];
        let family = format!("{name}_{pub_id}");
        (name, version, family)
    } else {
        (full.to_owned(), String::new(), full.to_owned())
    }
}

fn prettify_uwp_name(raw_name: &str, display_name: Option<String>) -> String {
    if let Some(dn) = display_name {
        if !dn.starts_with("@{") && !dn.starts_with("ms-resource:") && !dn.is_empty() {
            return dn;
        }
    }
    let trimmed = raw_name
        .strip_prefix("Microsoft.")
        .or_else(|| raw_name.strip_prefix("MicrosoftWindows."))
        .or_else(|| raw_name.strip_prefix("Windows."))
        .unwrap_or(raw_name);
    trimmed.replace('.', " ")
}

fn is_uwp_framework_or_system(pkg_full: &str, root_path: Option<&str>) -> (bool, bool) {
    let low = pkg_full.to_ascii_lowercase();
    let is_framework = low.contains("vclibs")
        || low.contains("net.native")
        || low.contains("ui.xaml")
        || low.contains("winappruntime")
        || low.contains("directxruntime")
        || low.contains("framework");
    let in_system_apps = root_path.is_some_and(|p| {
        let lp = p.to_ascii_lowercase();
        lp.contains("\\windows\\systemapps\\")
            || lp.contains("\\windows\\immersivecontrolpanel")
            || lp.contains("\\windows\\printdialog")
    });
    let is_core = in_system_apps
        || low.starts_with("microsoft.windows.shell")
        || low.starts_with("microsoft.windows.startmenu")
        || low.starts_with("microsoft.windows.search")
        || low.starts_with("microsoft.windows.sechealthui")
        || low.starts_with("microsoft.windows.cloudexperiencehost")
        || low.starts_with("microsoft.lockapp")
        || low.starts_with("windows.immersivecontrolpanel");
    (is_framework, is_core)
}

pub(crate) fn enumerate_uwp_packages() -> Vec<RawUwpPackage> {
    let mut out = Vec::with_capacity(128);
    let mut seen = rustc_hash::FxHashSet::default();

    if let Some(root) = open_reg_key(RegHive::Hkcu, RegView::Native64, APPMODEL_PACKAGES_SUBKEY, KEY_READ) {
        for pkg_full in enum_subkey_names(root.0) {
            let sub = format!("{APPMODEL_PACKAGES_SUBKEY}\\{pkg_full}");
            let Some(k) = open_reg_key(RegHive::Hkcu, RegView::Native64, &sub, KEY_READ) else {
                continue;
            };
            let root_path = read_reg_string(k.0, "PackageRootFolder");
            let raw_dn = read_reg_string(k.0, "DisplayName");
            let (raw_name, version, family) = parse_package_full_name(&pkg_full);
            let (is_framework, is_sys) = is_uwp_framework_or_system(&pkg_full, root_path.as_deref());
            if !seen.insert(pkg_full.to_ascii_lowercase()) {
                continue;
            }
            let publisher = if pkg_full.starts_with("Microsoft.") || pkg_full.starts_with("MicrosoftWindows.") {
                "Microsoft Corporation".to_owned()
            } else {
                raw_name.split('.').next().unwrap_or("").to_owned()
            };
            out.push(RawUwpPackage {
                package_full_name: pkg_full,
                package_family_name: family,
                display_name: prettify_uwp_name(&raw_name, raw_dn),
                publisher,
                version,
                install_location: root_path.map(PathBuf::from),
                is_framework,
                is_system_non_removable: is_sys,
            });
        }
    }

    if let Some(root) = open_reg_key(RegHive::Hklm, RegView::Native64, APPX_ALL_USERS_SUBKEY, KEY_READ) {
        for pkg_full in enum_subkey_names(root.0) {
            if !seen.insert(pkg_full.to_ascii_lowercase()) {
                continue;
            }
            let sub = format!("{APPX_ALL_USERS_SUBKEY}\\{pkg_full}");
            let path = open_reg_key(RegHive::Hklm, RegView::Native64, &sub, KEY_READ)
                .and_then(|k| read_reg_string(k.0, "Path"))
                .map(|p| {
                    let pb = PathBuf::from(&p);
                    pb.parent().map_or_else(|| pb.clone(), Path::to_path_buf)
                });
            let (raw_name, version, family) = parse_package_full_name(&pkg_full);
            let (is_framework, is_sys) =
                is_uwp_framework_or_system(&pkg_full, path.as_ref().and_then(|p| p.to_str()));
            let publisher = if pkg_full.starts_with("Microsoft.") || pkg_full.starts_with("MicrosoftWindows.") {
                "Microsoft Corporation".to_owned()
            } else {
                raw_name.split('.').next().unwrap_or("").to_owned()
            };
            out.push(RawUwpPackage {
                package_full_name: pkg_full,
                package_family_name: family,
                display_name: prettify_uwp_name(&raw_name, None),
                publisher,
                version,
                install_location: path,
                is_framework,
                is_system_non_removable: is_sys,
            });
        }
    }

    out
}

fn is_protected_registry_subkey(subkey_lower: &str) -> bool {
    let trimmed = subkey_lower.trim_matches('\\');
    if trimmed.is_empty() {
        return true;
    }
    let exact_denylist = [
        "software",
        "software\\microsoft",
        "software\\microsoft\\windows",
        "software\\microsoft\\windows\\currentversion",
        "software\\microsoft\\windows\\currentversion\\run",
        "software\\microsoft\\windows\\currentversion\\uninstall",
        "software\\classes",
        "software\\policies",
        "software\\wow6432node",
        "software\\wow6432node\\microsoft",
        "software\\registeredapplications",
        "system",
        "system\\currentcontrolset",
        "system\\currentcontrolset\\services",
    ];
    if exact_denylist.contains(&trimmed) {
        return true;
    }
    trimmed.starts_with("software\\microsoft\\windows nt")
        || trimmed.starts_with("software\\classes\\")
        || trimmed.starts_with("software\\policies\\")
}

fn token_matches_name(name: &str, tokens: &[String]) -> bool {
    let low = name.to_ascii_lowercase();
    if low.len() < 3 {
        return false;
    }
    tokens.iter().any(|tok| {
        tok.len() >= 3 && (low == *tok || low.contains(tok.as_str()))
    })
}

fn scan_software_root(hive: RegHive, view: RegView, base: &str, tokens: &[String], out: &mut Vec<RegMatchEntry>) {
    let Some(root) = open_reg_key(hive, view, base, KEY_READ) else {
        return;
    };
    for child in enum_subkey_names(root.0) {
        let child_low = child.to_ascii_lowercase();
        if matches!(
            child_low.as_str(),
            "microsoft" | "windows" | "classes" | "policies" | "wow6432node" | "clients" | "registeredapplications"
        ) {
            continue;
        }
        let full = format!("{base}\\{child}");
        if token_matches_name(&child, tokens) {
            if !is_protected_registry_subkey(&full.to_ascii_lowercase()) {
                out.push(RegMatchEntry {
                    hive,
                    view,
                    subkey: full.clone(),
                    value_name: None,
                    display_path: display_reg_path(hive, view, &full),
                });
            }
            continue;
        }
        // Check one level deeper (`Software\<Publisher>\<AppName>`)
        if let Some(pub_key) = open_reg_key(hive, view, &full, KEY_READ) {
            for grand in enum_subkey_names(pub_key.0) {
                if token_matches_name(&grand, tokens) {
                    let gfull = format!("{full}\\{grand}");
                    if !is_protected_registry_subkey(&gfull.to_ascii_lowercase()) {
                        out.push(RegMatchEntry {
                            hive,
                            view,
                            subkey: gfull.clone(),
                            value_name: None,
                            display_path: display_reg_path(hive, view, &gfull),
                        });
                    }
                }
            }
        }
    }
}

fn scan_run_values(hive: RegHive, view: RegView, tokens: &[String], out: &mut Vec<RegMatchEntry>) {
    let run_key = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    let Some(k) = open_reg_key(hive, view, run_key, KEY_READ) else {
        return;
    };
    for (vname, sval) in enum_value_names_and_strings(k.0) {
        let hit = token_matches_name(&vname, tokens)
            || sval.as_deref().is_some_and(|s| token_matches_name(s, tokens));
        if hit {
            out.push(RegMatchEntry {
                hive,
                view,
                subkey: run_key.to_owned(),
                value_name: Some(vname.clone()),
                display_path: format!("{}\\{vname}", display_reg_path(hive, view, run_key)),
            });
        }
    }
}

pub(crate) fn scan_registry_leftovers(tokens: &[String]) -> Vec<RegMatchEntry> {
    let clean_tokens: Vec<String> = tokens
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| t.len() >= 3)
        .collect();
    if clean_tokens.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    scan_software_root(RegHive::Hkcu, RegView::Native64, "Software", &clean_tokens, &mut out);
    scan_software_root(RegHive::Hklm, RegView::Native64, "SOFTWARE", &clean_tokens, &mut out);
    scan_software_root(RegHive::Hklm, RegView::Wow32, "SOFTWARE", &clean_tokens, &mut out);
    scan_run_values(RegHive::Hkcu, RegView::Native64, &clean_tokens, &mut out);
    scan_run_values(RegHive::Hklm, RegView::Native64, &clean_tokens, &mut out);
    out
}

fn escape_reg_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(crate) fn export_reg_backup(entries: &[RegMatchEntry], dest_path: &Path) -> Result<usize, String> {
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut body = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    let mut exported = 0usize;
    for e in entries {
        let Some(k) = open_reg_key(e.hive, e.view, &e.subkey, KEY_READ) else {
            continue;
        };
        body.push_str(&format!("[{}]\r\n", e.display_path));
        for (vname, sval) in enum_value_names_and_strings(k.0) {
            if let Some(target_v) = &e.value_name
                && !vname.eq_ignore_ascii_case(target_v)
            {
                continue;
            }
            if let Some(val) = sval {
                let lhs = if vname.is_empty() {
                    "@".to_owned()
                } else {
                    format!("\"{}\"", escape_reg_str(&vname))
                };
                body.push_str(&format!("{lhs}=\"{}\"\r\n", escape_reg_str(&val)));
            }
        }
        body.push_str("\r\n");
        exported += 1;
    }
    fs::write(dest_path, body.as_bytes()).map_err(|e| e.to_string())?;
    Ok(exported)
}

pub(crate) fn delete_registry_key(hive: RegHive, view: RegView, subkey: &str) -> Result<(), String> {
    if is_protected_registry_subkey(&subkey.to_ascii_lowercase()) {
        return Err(format!("Refusing to delete protected registry key: {subkey}"));
    }
    let (parent_sub, leaf) = subkey
        .rsplit_once('\\')
        .ok_or_else(|| format!("Refusing to delete top-level registry key: {subkey}"))?;
    if parent_sub.is_empty() || leaf.is_empty() {
        return Err(format!("Invalid registry subkey: {subkey}"));
    }
    let parent = open_reg_key(hive, view, parent_sub, KEY_ALL_ACCESS)
        .ok_or_else(|| format!("Cannot open parent registry key (elevation may be required): {parent_sub}"))?;
    let wleaf = to_wide_z(leaf);
    // SAFETY: `parent.0` is an open HKEY with KEY_ALL_ACCESS and `wleaf` is a valid non-empty child name.
    let rc = unsafe { RegDeleteTreeW(parent.0, wleaf.as_ptr()) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegDeleteTreeW failed (code {rc}) for {subkey}"))
    }
}

pub(crate) fn delete_registry_value(hive: RegHive, view: RegView, subkey: &str, value_name: &str) -> Result<(), String> {
    let key = open_reg_key(hive, view, subkey, KEY_SET_VALUE)
        .ok_or_else(|| format!("Cannot open registry key for write: {subkey}"))?;
    let wval = to_wide_z(value_name);
    // SAFETY: Valid open HKEY and null-terminated value name.
    let rc = unsafe { RegDeleteValueW(key.0, wval.as_ptr()) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegDeleteValueW failed (code {rc}) for {subkey}\\{value_name}"))
    }
}

pub(crate) fn open_regedit_at(full_reg_path: &str) -> Result<(), String> {
    let regedit_key = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit");
    let mut hkey: HKEY = null_mut();
    // SAFETY: Creates/opens user's Regedit preference key under HKCU.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            regedit_key.as_ptr(),
            0,
            null_mut(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if rc == ERROR_SUCCESS && !hkey.is_null() {
        let _guard = RegKeyGuard(hkey);
        let wname = to_wide_z("LastKey");
        let wval = to_wide_z(&format!("Computer\\{full_reg_path}"));
        let byte_len = (wval.len() * 2) as u32;
        // SAFETY: Valid HKEY and UTF-16 buffer.
        unsafe {
            let _ = RegSetValueExW(
                hkey,
                wname.as_ptr(),
                0,
                REG_SZ,
                wval.as_ptr().cast::<u8>(),
                byte_len,
            );
        }
    }
    crate::win::shell_execute("open", "regedit.exe", None, None)
}

fn normalize_path_lower(p: &Path) -> String {
    let s = p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_ascii_lowercase();
    s.strip_prefix(r"\\?\").unwrap_or(&s).trim_end_matches('\\').to_owned()
}

pub(crate) fn enumerate_all_processes_in_dir(target_dir: &Path, exclude_pid: u32) -> Vec<RunningProcessInfo> {
    let dir_norm = normalize_path_lower(target_dir);
    if dir_norm.len() < 4 {
        return Vec::new();
    }
    // SAFETY: Standard Toolhelp snapshot.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let _snap_guard = HandleGuard(snap);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut out = Vec::new();
    // SAFETY: `entry.dwSize` initialized.
    if unsafe { Process32FirstW(snap, &mut entry) } == 0 {
        return out;
    }
    loop {
        let pid = entry.th32ProcessID;
        if pid != 0 && pid != exclude_pid {
            // SAFETY: Read-only limited process query.
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if !h.is_null() {
                let _hg = HandleGuard(h);
                let mut buf = vec![0u16; 1024];
                let mut len = buf.len() as u32;
                // SAFETY: Valid process handle and buffer.
                if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0 && len > 0 {
                    buf.truncate(len as usize);
                    let exe_path = PathBuf::from(OsString::from_wide(&buf));
                    let exe_norm = normalize_path_lower(&exe_path);
                    if exe_norm == dir_norm || exe_norm.starts_with(&format!("{dir_norm}\\")) {
                        out.push(RunningProcessInfo {
                            pid,
                            exe_path,
                            window_title: wide_to_string(&entry.szExeFile),
                            elevated_or_inaccessible: false,
                        });
                    }
                }
            }
        }
        // SAFETY: Advance snapshot iterator.
        if unsafe { Process32NextW(snap, &mut entry) } == 0 {
            break;
        }
    }
    out
}

pub(crate) fn terminate_pid(pid: u32) -> Result<(), String> {
    if pid == 0 || pid == std::process::id() {
        return Err("Refusing to terminate system or self PID".to_owned());
    }
    // SAFETY: Opening process solely for termination on user-confirmed Force Removal.
    let h = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if h.is_null() {
        return Err(format!("Failed to open PID {pid} for termination"));
    }
    let _guard = HandleGuard(h);
    // SAFETY: Valid process handle with PROCESS_TERMINATE.
    if unsafe { TerminateProcess(h, 1) } != 0 {
        Ok(())
    } else {
        Err(format!("TerminateProcess failed for PID {pid}"))
    }
}

pub(crate) fn shell_execute_wait(
    verb: &str,
    file: &str,
    params: Option<&str>,
    dir: Option<&str>,
) -> Result<u32, String> {
    let _com = ComStaGuard::enter();
    let wverb = to_wide_z(verb);
    let wfile = to_wide_z(file);
    let wparams = params.map(to_wide_z);
    let wdir = dir.map(to_wide_z);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: null_mut() as HWND,
        lpVerb: wverb.as_ptr(),
        lpFile: wfile.as_ptr(),
        lpParameters: wparams.as_ref().map_or(null(), |v| v.as_ptr()),
        lpDirectory: wdir.as_ref().map_or(null(), |v| v.as_ptr()),
        nShow: SW_SHOWNORMAL,
        hInstApp: null_mut(),
        lpIDList: null_mut(),
        lpClass: null(),
        hkeyClass: null_mut(),
        dwHotKey: 0,
        Anonymous: unsafe { std::mem::zeroed() },
        hProcess: null_mut(),
    };
    // SAFETY: All pointers in `sei` remain live across the synchronous ShellExecuteExW call.
    if unsafe { ShellExecuteExW(&mut sei) } == 0 {
        return Err(format!("ShellExecuteExW failed for `{file}`"));
    }
    if sei.hProcess.is_null() {
        return Ok(0);
    }
    let _pg = HandleGuard(sei.hProcess);
    // SAFETY: Valid process handle returned by ShellExecuteExW.
    unsafe {
        let _ = WaitForSingleObject(sei.hProcess, INFINITE);
    }
    let mut code: u32 = 0;
    // SAFETY: Query exit code of exited process handle.
    unsafe {
        let _ = GetExitCodeProcess(sei.hProcess, &mut code);
    }
    Ok(code)
}

//! Zero-UAC per-user (`HKCU`) Default File Manager (L1) registration, Windows autostart
//! (`HKCU\...\Run`), Explorer CLI argument parsing, and safe virtual shell path passthrough.
//!
//! Explicitly avoids `HKLM\...\Image File Execution Options\explorer.exe` so system desktop,
//! taskbar, and OS upgrades remain 100% untouched and every change is instantly reversible.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null;

use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RegDeleteTreeW, RegDeleteValueW,
};
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

use super::tray_daemon::signal_tray_daemon_bypass_explorer_once;
use super::win::{RegKeyGuard, open_readonly, read_reg_sz, reg_check, to_wide_z, with_named_mutex};
use crate::{DefaultExplorerStatus, ExplorerCliTarget, ShellMenuEntryState};

const FOLDER_OPEN_CMD: &str = r"Software\Classes\Folder\shell\open\command";
const DRIVE_OPEN_CMD: &str = r"Software\Classes\Drive\shell\open\command";
const CLSID_OPEN_NEW_WINDOW_ROOT: &str =
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const CLSID_OPEN_NEW_WINDOW_CMD: &str =
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command";

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "FileCraftTray";

fn validate_exe(exe: &Path) -> Result<&str, String> {
    let exe_str = exe
        .to_str()
        .ok_or("Executable path cannot be represented as UTF-8")?;
    if exe_str.is_empty() || exe_str.contains(['"', '\0']) {
        return Err("Invalid FileCraft executable path".to_owned());
    }
    Ok(exe_str)
}

fn delete_hkcu_tree(subkey: &str) -> Result<(), String> {
    let wide = to_wide_z(subkey);
    // SAFETY: `wide` is NUL-terminated and targets `HKEY_CURRENT_USER` only.
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
    if code == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        reg_check(code)
    }
}

fn notify_shell_assoc_changed() {
    // SAFETY: Standard Win32 Shell notification broadcast after per-user HKCU association changes.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }
}

fn write_open_command(subkey: &str, cmd: &str) -> Result<(), String> {
    let key = RegKeyGuard::open(HKEY_CURRENT_USER, subkey)?;
    key.text("", cmd)?;
    // Clearing DelegateExecute overrides Windows Shell's default Explorer COM delegate cleanly.
    key.text("DelegateExecute", "")?;
    Ok(())
}

fn probe_command_state(subkey: &str, expected_exe: &str) -> ShellMenuEntryState {
    let Some(key) = open_readonly(HKEY_CURRENT_USER, subkey) else {
        return ShellMenuEntryState::Unregistered;
    };
    let Some(cmd) = read_reg_sz(&key, "") else {
        return ShellMenuEntryState::Unregistered;
    };
    let expected_prefix = format!("\"{expected_exe}\"");
    if cmd.to_lowercase().starts_with(&expected_prefix.to_lowercase()) {
        ShellMenuEntryState::Registered
    } else if cmd.to_lowercase().contains("filecraft") {
        ShellMenuEntryState::StalePath(cmd)
    } else {
        ShellMenuEntryState::Unregistered
    }
}

/// Probes current per-user (`HKCU`) Default File Manager (L1) registration health.
pub(super) fn probe_default_file_manager(exe: &Path) -> DefaultExplorerStatus {
    let Ok(exe_str) = validate_exe(exe) else {
        return DefaultExplorerStatus::default();
    };
    DefaultExplorerStatus {
        folder_handler: probe_command_state(FOLDER_OPEN_CMD, exe_str),
        drive_handler: probe_command_state(DRIVE_OPEN_CMD, exe_str),
        win_e_handler: probe_command_state(CLSID_OPEN_NEW_WINDOW_CMD, exe_str),
    }
}

/// Registers or unregisters FileCraft as the per-user (`HKCU`) L1 Default File Manager.
pub(super) fn sync_default_file_manager(exe: &Path, enabled: bool) -> Result<(), String> {
    let exe_str = validate_exe(exe)?;
    let result = with_named_mutex("Local\\FileCraftDefaultExplorerMutex", || {
        if !enabled {
            delete_hkcu_tree(r"Software\Classes\Folder\shell\open")?;
            delete_hkcu_tree(r"Software\Classes\Drive\shell\open")?;
            delete_hkcu_tree(CLSID_OPEN_NEW_WINDOW_ROOT)?;
            return Ok(());
        }
        let open_path_cmd = format!("\"{exe_str}\" \"%1\"");
        let open_new_cmd = format!("\"{exe_str}\"");
        write_open_command(FOLDER_OPEN_CMD, &open_path_cmd)?;
        write_open_command(DRIVE_OPEN_CMD, &open_path_cmd)?;
        write_open_command(CLSID_OPEN_NEW_WINDOW_CMD, &open_new_cmd)?;
        Ok(())
    });
    if result.is_ok() {
        notify_shell_assoc_changed();
    }
    result
}

/// Probes whether `FileCraftTray` is registered under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub(super) fn probe_tray_autostart(exe: &Path) -> ShellMenuEntryState {
    let Ok(exe_str) = validate_exe(exe) else {
        return ShellMenuEntryState::Unregistered;
    };
    let Some(key) = open_readonly(HKEY_CURRENT_USER, RUN_SUBKEY) else {
        return ShellMenuEntryState::Unregistered;
    };
    let Some(val) = read_reg_sz(&key, RUN_VALUE_NAME) else {
        return ShellMenuEntryState::Unregistered;
    };
    let expected = format!("\"{exe_str}\" --tray-daemon");
    if val.eq_ignore_ascii_case(&expected) {
        ShellMenuEntryState::Registered
    } else {
        ShellMenuEntryState::StalePath(val)
    }
}

/// Enables or removes silent tray-daemon login autostart in `HKCU\...\Run`.
pub(super) fn set_tray_autostart(exe: &Path, enabled: bool) -> Result<(), String> {
    let exe_str = validate_exe(exe)?;
    with_named_mutex("Local\\FileCraftAutostartMutex", || {
        let key = RegKeyGuard::open(HKEY_CURRENT_USER, RUN_SUBKEY)?;
        if enabled {
            key.text(RUN_VALUE_NAME, &format!("\"{exe_str}\" --tray-daemon"))?;
            Ok(())
        } else {
            let wide_name = to_wide_z(RUN_VALUE_NAME);
            // SAFETY: `key.handle()` is an open writable HKCU Run handle; `wide_name` is NUL-terminated.
            let code = unsafe { RegDeleteValueW(key.handle(), wide_name.as_ptr()) };
            if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                reg_check(code)
            }
        }
    })
}

/// Opens a path directly in native Windows Explorer (`%SystemRoot%\explorer.exe`),
/// automatically issuing a short anti-loop bypass token to any running FileCraft tray daemon.
pub(super) fn open_in_native_explorer(target: &str, select: bool) -> Result<(), String> {
    let _ = signal_tray_daemon_bypass_explorer_once();
    let windir = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let explorer = windir.join("explorer.exe");
    let mut cmd = Command::new(explorer);
    if select {
        cmd.arg(format!("/select,{target}"));
    } else if !target.is_empty() {
        cmd.arg(target);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to launch Windows Explorer: {e}"))
}

/// Returns `true` when `raw` represents a Windows virtual shell namespace (`::{CLSID}`,
/// `shell:...`, `ms-settings:...`, etc.) that must pass through to native `explorer.exe`.
#[must_use]
pub fn is_virtual_shell_path(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("::{")
        || lower.starts_with("shell:")
        || lower.starts_with("ms-settings:")
        || lower.starts_with("search-ms:")
        || lower.starts_with("::{26ee0668-") // Control Panel
}

/// Parses Windows Explorer style CLI arguments (`/select,"<file>"`, `--select "<file>"`,
/// `/e,"<dir>"`, `/root,"<dir>"`, or bare path) into a structured target.
#[must_use]
pub fn parse_explorer_cli_args(args: &[OsString]) -> Option<ExplorerCliTarget> {
    let mut idx = 0;
    while idx < args.len() {
        let s = args[idx].to_string_lossy();
        let trimmed = s.trim();
        let lower = trimmed.to_ascii_lowercase();

        if lower == "--select" || lower == "/select" {
            if let Some(next) = args.get(idx + 1) {
                let raw = next.to_string_lossy().trim().trim_matches('"').to_owned();
                if !raw.is_empty() {
                    return Some(if is_virtual_shell_path(&raw) {
                        ExplorerCliTarget::VirtualShell(raw)
                    } else {
                        ExplorerCliTarget::RevealFile(PathBuf::from(raw))
                    });
                }
            }
            idx += 2;
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("/select,")
            .or_else(|| trimmed.strip_prefix("/SELECT,"))
            .or_else(|| trimmed.strip_prefix("/Select,"))
        {
            let cleaned = rest.trim().trim_matches('"').to_owned();
            if !cleaned.is_empty() {
                return Some(if is_virtual_shell_path(&cleaned) {
                    ExplorerCliTarget::VirtualShell(cleaned)
                } else {
                    ExplorerCliTarget::RevealFile(PathBuf::from(cleaned))
                });
            }
        }
        if let Some(rest) = trimmed
            .strip_prefix("/root,")
            .or_else(|| trimmed.strip_prefix("/ROOT,"))
            .or_else(|| trimmed.strip_prefix("/e,"))
            .or_else(|| trimmed.strip_prefix("/E,"))
        {
            let cleaned = rest.trim().trim_matches('"').to_owned();
            if !cleaned.is_empty() {
                return Some(if is_virtual_shell_path(&cleaned) {
                    ExplorerCliTarget::VirtualShell(cleaned)
                } else {
                    ExplorerCliTarget::OpenDirectory(PathBuf::from(cleaned))
                });
            }
        }
        if trimmed.starts_with('-') || trimmed.starts_with('/') {
            idx += 1;
            continue;
        }
        if is_virtual_shell_path(trimmed) {
            return Some(ExplorerCliTarget::VirtualShell(trimmed.to_owned()));
        }
        idx += 1;
    }
    None
}

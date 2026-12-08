//! Native Windows Shell, Volume, Registry, Recycle Bin, Known Folders, Local Time,
//! and Cross-Process Lock operations via Win32 APIs (zero hidden `powershell.exe` or
//! `cmd.exe` spawns).
//!
//! All `unsafe` FFI is strictly isolated inside this crate with RAII resource guards so
//! every downstream crate (`craft-fs-ops`, `filecraft-engine`, `filecraft-ui-egui`)
//! remains `#![forbid(unsafe_code)]`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::path::{Path, PathBuf};

#[cfg(windows)]
mod win;

/// Native drive metadata and capacity returned directly from Win32 volume APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDriveInfo {
    /// Drive letter with colon (e.g. `"C:"`).
    pub letter: String,
    /// Volume label (e.g. `"系统"`, `"工作"`), or empty if unnamed.
    pub label: String,
    /// Total capacity in bytes.
    pub total_bytes: u64,
    /// Available free space for the calling user in bytes.
    pub free_bytes: u64,
}

/// Standard Windows Known Folders resolvable via `SHGetKnownFolderPath` (respecting user redirection).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KnownFolderKind {
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
}

/// Discovers local, removable, network, optical (when ready), and RAM drives with volume
/// labels and capacities via Win32 APIs without triggering "Insert Disk" error dialogs.
#[must_use]
pub fn native_drives_with_capacity() -> Vec<NativeDriveInfo> {
    #[cfg(windows)]
    {
        win::drives_with_capacity()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Moves `path` into the OS Recycle Bin via native `SHFileOperationW` (COM STA initialized).
///
/// Rejects relative, UNC, and non-fixed-drive paths explicitly so Windows never silently
/// performs an irreversible permanent delete when a Recycle Bin is unavailable.
pub fn native_send_to_recycle_bin(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::send_to_recycle_bin(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Empties the OS Recycle Bin via native `SHEmptyRecycleBinW` (COM STA initialized).
pub fn native_empty_recycle_bin() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::empty_recycle_bin()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Invokes native `ShellExecuteW` (`"open"`, `"runas"`, etc.) with COM STA initialized.
pub fn native_shell_execute(verb: &str, file: &str, params: Option<&str>, dir: Option<&str>) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::shell_execute(verb, file, params, dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (verb, file, params, dir);
        Ok(())
    }
}

/// Rebuilds FileCraft's two per-user Windows Explorer cascading context menus under a
/// cross-process named mutex, using drive-root-safe `"{arg}\\."` quoting and respecting
/// Explorer's 16-item `SubCommands` cap (up to 15 custom groups + `"新建分组并添加..."`).
pub fn sync_windows_context_menu_groups(exe: &Path, groups: &[(String, String)]) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::sync_context_menu_groups(exe, groups)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, groups);
        Ok(())
    }
}

/// Lists installed (`State == 1`) WSL Linux distribution names directly from
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` without spawning `wsl.exe`.
#[must_use]
pub fn native_list_wsl_distros() -> Vec<String> {
    #[cfg(windows)]
    {
        win::list_wsl_distros()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Executes `f` while holding a per-session Windows named mutex (`Local\<lock_name>`) so
/// concurrent processes (e.g., multi-select Explorer context-menu invocations) serialize
/// read-modify-write persistence cleanly.
pub fn with_cross_process_lock<T>(lock_name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    #[cfg(windows)]
    {
        win::with_named_mutex(lock_name, f)
    }
    #[cfg(not(windows))]
    {
        let _ = lock_name;
        f()
    }
}

/// Returns the current user's Windows SID string (e.g. `"S-1-5-21-..."`) so `$Recycle.Bin`
/// enumeration only inspects the active user's bin directory.
#[must_use]
pub fn native_current_user_sid() -> Option<String> {
    #[cfg(windows)]
    {
        win::current_user_sid()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Converts a Unix timestamp (seconds since 1970-01-01 UTC) into host local `(year, month, day, hour, minute)`
/// via Win32 `FileTimeToLocalFileTime` + `FileTimeToSystemTime`.
#[must_use]
pub fn native_local_time_from_unix(unix_secs: i64) -> Option<(u16, u16, u16, u16, u16)> {
    #[cfg(windows)]
    {
        win::local_time_from_unix(unix_secs)
    }
    #[cfg(not(windows))]
    {
        let _ = unix_secs;
        None
    }
}

/// Resolves a Windows Known Folder via `SHGetKnownFolderPath`, honoring user folder redirection
/// (e.g. Documents moved to `D:\Documents`).
#[must_use]
pub fn native_known_folder_path(kind: KnownFolderKind) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::known_folder_path(kind)
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        None
    }
}

/// Opens the native Windows 11 Explorer Folder Picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`).
///
/// Must be called from a background thread (not the UI event loop) so the application stays responsive.
#[must_use]
pub fn native_pick_folder(title: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::pick_folder(title)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        None
    }
}

/// Formats the Explorer context-menu command argument safely so drive roots (`C:\`) do not
/// escape the closing quote (`"C:\."`).
#[must_use]
pub fn format_shell_menu_path_arg(placeholder: &str) -> String {
    format!("\"{placeholder}\\.\"")
}

#[cfg(test)]
mod tests {
    use super::{format_shell_menu_path_arg, native_current_user_sid, native_local_time_from_unix, with_cross_process_lock};

    #[test]
    fn menu_path_arg_isolates_trailing_backslash_on_drive_roots() {
        assert_eq!(format_shell_menu_path_arg("%1"), "\"%1\\.\"");
        assert_eq!(format_shell_menu_path_arg("%V"), "\"%V\\.\"");
    }

    #[test]
    fn cross_process_lock_runs_closure() {
        let val = with_cross_process_lock("FileCraft.UnitTestLock", || Ok(42_u32));
        assert_eq!(val, Ok(42));
    }

    #[cfg(windows)]
    #[test]
    fn current_user_sid_and_local_time_work() {
        let sid = native_current_user_sid();
        assert!(sid.as_deref().is_some_and(|s| s.starts_with("S-1-")));
        let local = native_local_time_from_unix(1_700_000_000);
        assert!(local.is_some_and(|(y, m, d, _, _)| y == 2023 && (1..=12).contains(&m) && (1..=31).contains(&d)));
    }
}

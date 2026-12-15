//! Native Windows Shell, Volume, Registry, Recycle Bin, Known Folders, Local Time,
//! and Cross-Process Lock operations via Win32 APIs (zero hidden `powershell.exe` or
//! `cmd.exe` spawns).
//!
//! All `unsafe` FFI is strictly isolated inside this crate with RAII resource guards so
//! every downstream crate (`craft-fs-ops`, `filecraft-engine`, `filecraft-ui-egui`)
//! remains `#![forbid(unsafe_code)]`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
mod default_explorer;
#[cfg(windows)]
mod device_watch;
#[cfg(windows)]
mod mft_service;
#[cfg(windows)]
mod native_context_menu;
#[cfg(windows)]
mod network_shell;
#[cfg(windows)]
mod ntfs_scan;
#[cfg(windows)]
mod portable_shell;
#[cfg(windows)]
mod process_install;
#[cfg(windows)]
mod proxy_shell;
#[cfg(windows)]
mod shell_menu;
#[cfg(windows)]
mod sys_monitor;
#[cfg(windows)]
mod tray_daemon;
#[cfg(windows)]
mod uninstall;
#[cfg(windows)]
mod usb_eject;
#[cfg(windows)]
mod virtual_disk;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod wpd_devices;

#[cfg(windows)]
pub use self::device_watch::{DeviceChangeEvent, DeviceChangeWatcher, decode_drive_unit_mask};
#[cfg(windows)]
pub use self::network_shell::{
    MapNetworkDriveRequest, NativeNetworkHost, NativeNetworkShare, NativeNetworkShortcut,
    NetworkAuthError, is_admin_hidden_share, is_auth_error_code, parse_bare_unc_host,
    validate_map_drive_letter,
};
#[cfg(windows)]
pub use self::proxy_shell::{
    DEFAULT_SYSTEM_PROXY_BYPASS, SystemProxySnapshot, native_get_system_proxy,
    native_is_process_elevated, native_restore_system_proxy, native_set_system_proxy,
    normalize_proxy_bypass_list, normalize_proxy_server_value,
};
#[cfg(windows)]
pub use self::usb_eject::{EjectError, EjectOutcome, sanitize_volume_label};
#[cfg(windows)]
pub use self::virtual_disk::{detect_new_drive_root_from_masks, is_mountable_disk_image_path};
#[cfg(windows)]
pub use self::wpd_devices::{
    NativePortableDevice, NativePortableDeviceKind, NativePortableEntry, WPD_OBJECT_ID_DEVICE,
    classify_portable_device_kind, native_create_portable_folder, native_delete_portable_object,
    native_discover_portable_devices, native_export_portable_object,
    native_import_file_to_portable, native_list_portable_objects, normalize_wpd_parent_id,
    sanitize_portable_filename,
};

/// Physical/logical volume classification reported by Win32 `GetDriveTypeW`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NativeDriveKind {
    #[default]
    Fixed,
    Removable,
    Remote,
    CdRom,
    RamDisk,
    Unknown,
}

/// Native drive metadata and capacity returned directly from Win32 volume APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDriveInfo {
    /// Drive letter with colon (e.g. `"C:"`).
    pub letter: String,
    /// Volume label (e.g. `"系统"`, `"工作"`), or empty if unnamed.
    pub label: String,
    /// Volume drive classification (`Fixed`, `Removable`, `Remote`, `CdRom`, `RamDisk`).
    pub kind: NativeDriveKind,
    /// Total capacity in bytes.
    pub total_bytes: u64,
    /// Available free space for the calling user in bytes.
    pub free_bytes: u64,
    /// Volume filesystem name (e.g. `"NTFS"`, `"exFAT"`, `"FAT32"`, `"UDF"`).
    pub fs_type: String,
    /// `true` when storage bus reports `BusTypeUsb` (covers USB external SSD/HDD reported as `DRIVE_FIXED`).
    pub is_usb_bus: bool,
    /// `true` when storage bus reports a virtual disk (`BusTypeVirtual` / `BusTypeFileBackedVirtual`).
    pub is_virtual_disk: bool,
    /// Resolved remote UNC path (`\\Server\Share`) for mapped network drives.
    pub network_unc: Option<PathBuf>,
    /// `true` when a mapped network drive is currently offline/disconnected.
    pub network_disconnected: bool,
    /// `true` when the volume appears BitLocker-locked (`FVE_E_LOCKED_VOLUME` / access denied with zero capacity).
    pub bitlocker_locked: bool,
}

/// Per-module Windows Explorer (`HKCU\Software\Classes`) context menu configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellContextMenuConfig {
    pub open_in_filecraft: bool,
    pub pin_to_group: bool,
    pub archive_menu: bool,
    pub open_terminal: bool,
    pub analyze_disk_space: bool,
    pub lang_zh: bool,
}

/// Optional per-module icon specifiers (`path.ico` or `dll,index`) for Explorer shell context menus.
///
/// Any `None` field falls back to a distinct module-appropriate Windows system icon (only
/// `open_in_filecraft` uses FileCraft's main executable icon).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellContextMenuIcons {
    pub open_in_filecraft: Option<String>,
    pub pin_to_group: Option<String>,
    pub archive_menu: Option<String>,
    pub open_terminal: Option<String>,
    pub analyze_disk_space: Option<String>,
}

/// Live registration status for a single FileCraft Windows Explorer context menu module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShellMenuEntryState {
    #[default]
    Unregistered,
    Registered,
    StalePath(String),
}

impl ShellMenuEntryState {
    #[must_use]
    pub const fn is_present(&self) -> bool {
        !matches!(self, Self::Unregistered)
    }

    #[must_use]
    pub const fn is_stale(&self) -> bool {
        matches!(self, Self::StalePath(_))
    }
}

/// Aggregate registration status across all 5 FileCraft Windows Explorer context menu modules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellContextMenuStatus {
    pub open_in_filecraft: ShellMenuEntryState,
    pub pin_to_group: ShellMenuEntryState,
    pub archive_menu: ShellMenuEntryState,
    pub open_terminal: ShellMenuEntryState,
    pub analyze_disk_space: ShellMenuEntryState,
}

impl ShellContextMenuStatus {
    #[must_use]
    pub const fn registered_count(&self) -> usize {
        self.open_in_filecraft.is_present() as usize
            + self.pin_to_group.is_present() as usize
            + self.archive_menu.is_present() as usize
            + self.open_terminal.is_present() as usize
            + self.analyze_disk_space.is_present() as usize
    }

    #[must_use]
    pub const fn any_stale(&self) -> bool {
        self.open_in_filecraft.is_stale()
            || self.pin_to_group.is_stale()
            || self.archive_menu.is_stale()
            || self.open_terminal.is_stale()
            || self.analyze_disk_space.is_stale()
    }
}

/// Current FileCraft view/sort/group/clipboard/undo state passed into native Win32 background menus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeFolderMenuContext {
    pub lang_zh: bool,
    /// `0=ExtraLargeIcons, 1=LargeIcons, 2=MediumIcons, 3=SmallIcons, 4=List, 5=Details, 6=Tiles, 7=Columns`.
    pub view_mode_idx: u8,
    /// `0=Name, 1=Modified, 2=Kind, 3=Size`.
    pub sort_col: u8,
    pub sort_asc: bool,
    /// `0=None, 1=Name, 2=Modified, 3=Kind, 4=Size`.
    pub group_by: u8,
    pub show_extensions: bool,
    pub show_hidden: bool,
    pub compact_view: bool,
    pub can_paste: bool,
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
}

/// FileCraft-handled command chosen from an injected item inside the native Win32 context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeMenuFcCommand {
    Refresh,
    Paste,
    Undo,
    Redo,
    SetViewMode(u8),
    SetSortCol(u8),
    SetSortAsc(bool),
    SetGroupBy(u8),
    ToggleExtensions,
    ToggleHidden,
    ToggleCompact,
    OpenSystemProperties,
}

/// Target object(s) for invoking the native Windows Shell `IContextMenu` popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeContextMenuTarget {
    /// One or more filesystem items (file, folder, drive, or multi-select sharing a parent folder).
    Items(Vec<PathBuf>),
    /// Empty background inside a local directory (with FileCraft view/sort/group/paste/undo items injected).
    FolderBackground {
        dir: PathBuf,
        ctx: NativeFolderMenuContext,
    },
    /// Empty background inside This PC.
    ThisPcBackground {
        ctx: NativeFolderMenuContext,
    },
}

/// Outcome of displaying and executing an authentic Windows Shell native context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeContextMenuOutcome {
    /// User closed the menu without choosing an item.
    Dismissed,
    /// User invoked a Shell / third-party extension command (caller should refresh folder state).
    InvokedCommand,
    /// User chose default `open`/`explore` on a local directory — caller should navigate in-app.
    InterceptedOpen(PathBuf),
    /// User chose a FileCraft-integrated command (View/Sort/Group/Refresh/Paste/Undo/Properties).
    FcCommand(NativeMenuFcCommand),
    /// Native Shell binding or invocation failed.
    Error(String),
}

/// Detects whether Windows is configured to use the classic full context menu
/// (Windows 10 or Windows 11 with the `{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}` override).
#[must_use]
pub fn native_detect_windows_classic_context_menu() -> bool {
    #[cfg(windows)]
    {
        native_context_menu::detect_windows_classic_context_menu()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Displays the authentic Windows Shell `IContextMenu3` popup for files, folders, drives, or
/// folder background at `screen_pos` (or the current mouse cursor when `None`).
#[must_use]
pub fn native_show_context_menu(
    owner_hwnd: usize,
    screen_pos: Option<(i32, i32)>,
    target: &NativeContextMenuTarget,
    extended_verbs: bool,
) -> NativeContextMenuOutcome {
    #[cfg(windows)]
    {
        native_context_menu::show_native_context_menu(owner_hwnd, screen_pos, target, extended_verbs)
    }
    #[cfg(not(windows))]
    {
        let _ = (owner_hwnd, screen_pos, target, extended_verbs);
        NativeContextMenuOutcome::Error("Native Windows context menu requires Windows".to_owned())
    }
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

/// Opens the authentic Windows Properties sheet for a drive, folder, or file via `ShellExecuteExW` (`properties`).
pub fn native_open_properties(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::open_properties(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Layered OS safe ejection for USB drives, external USB SSDs, optical media, and virtual ISOs.
pub fn native_eject_drive_detailed(root: &Path) -> Result<EjectOutcome, EjectError> {
    #[cfg(windows)]
    {
        usb_eject::eject_drive_detailed(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(EjectOutcome { message: String::new() })
    }
}

/// Requests OS safe ejection of a removable/USB/optical drive, flattening errors to a message string.
pub fn native_eject_drive(root: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        usb_eject::eject_drive_detailed(root).map(|_| ()).map_err(|err| match err {
            EjectError::Failed(msg) => msg,
            EjectError::InUseByProcesses(procs) => {
                let list = procs
                    .iter()
                    .map(|p| {
                        let name = p
                            .exe_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .filter(|s| !s.is_empty())
                            .or_else(|| (!p.window_title.is_empty()).then(|| p.window_title.clone()))
                            .unwrap_or_else(|| "Process".to_owned());
                        format!("{name} (PID {})", p.pid)
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Drive is in use by: {list}")
            }
        })
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(())
    }
}

/// Renames a Windows volume label via `SetVolumeLabelW`.
pub fn native_set_volume_label(root: &Path, label: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        usb_eject::set_volume_label(root, label)
    }
    #[cfg(not(windows))]
    {
        let _ = (root, label);
        Ok(())
    }
}

/// Opens the native Windows Format Drive dialog (`SHFormatDrive`) on a non-blocking background thread.
pub fn native_open_format_drive_dialog(root: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        usb_eject::open_format_drive_dialog(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(())
    }
}

/// Opens Windows Disk Cleanup (`cleanmgr.exe /d X`) for the given drive root.
pub fn native_open_disk_cleanup(root: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        usb_eject::open_disk_cleanup(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(())
    }
}

/// Mounts a Windows `.iso`, `.img`, `.vhd`, or `.vhdx` disk image via `virtdisk.dll`.
pub fn native_mount_disk_image(image_path: &Path) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        virtual_disk::mount_disk_image(image_path)
    }
    #[cfg(not(windows))]
    {
        let _ = image_path;
        Ok(None)
    }
}

/// Detaches a mounted virtual disk (`.vhd`, `.vhdx`, `.iso`) backing the given drive root.
pub fn native_detach_disk_image_by_drive(root: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    {
        virtual_disk::detach_disk_image_by_drive(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(false)
    }
}

/// Discovers LAN SMB hosts (bounded time & depth) merged with active mapped-drive servers.
#[must_use]
pub fn native_discover_lan_hosts() -> Vec<NativeNetworkHost> {
    #[cfg(windows)]
    {
        network_shell::discover_lan_hosts()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Enumerates disk shares exposed by `host` via `NetShareEnum`.
pub fn native_enumerate_host_shares(
    host: &str,
) -> Result<Vec<NativeNetworkShare>, NetworkAuthError> {
    #[cfg(windows)]
    {
        network_shell::enumerate_host_shares(host)
    }
    #[cfg(not(windows))]
    {
        let _ = host;
        Ok(Vec::new())
    }
}

/// Connects to an SMB host or share (`\\server\share`) with optional credentials & Credential Manager save.
pub fn native_connect_network_share(
    remote_unc: &str,
    username: Option<&str>,
    password: Option<&str>,
    save_credential: bool,
) -> Result<(), NetworkAuthError> {
    #[cfg(windows)]
    {
        network_shell::connect_network_share(remote_unc, username, password, save_credential)
    }
    #[cfg(not(windows))]
    {
        let _ = (remote_unc, username, password, save_credential);
        Ok(())
    }
}

/// Maps an SMB share to a Windows drive letter (`D:`..`Z:`) via `WNetAddConnection2W`.
pub fn native_map_network_drive(
    req: &MapNetworkDriveRequest,
) -> Result<PathBuf, NetworkAuthError> {
    #[cfg(windows)]
    {
        network_shell::map_network_drive(req)
    }
    #[cfg(not(windows))]
    {
        let _ = req;
        Ok(PathBuf::new())
    }
}

/// Disconnects a mapped network drive via `WNetCancelConnection2W`.
pub fn native_disconnect_network_drive(letter_or_root: &Path, force: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        network_shell::disconnect_network_drive(letter_or_root, force)
    }
    #[cfg(not(windows))]
    {
        let _ = (letter_or_root, force);
        Ok(())
    }
}

/// Lists Windows Network Shortcuts under `%AppData%\Microsoft\Windows\Network Shortcuts`.
#[must_use]
pub fn native_list_network_shortcuts() -> Vec<NativeNetworkShortcut> {
    #[cfg(windows)]
    {
        network_shell::list_network_shortcuts()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Opens Windows Advanced Sharing Settings (`Network and Sharing Center -> Advanced`).
pub fn native_open_advanced_sharing_settings() -> Result<(), String> {
    #[cfg(windows)]
    {
        network_shell::open_advanced_sharing_settings()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Synchronizes all 5 configurable per-user Windows Explorer (`HKCU\Software\Classes`) context menu modules.
pub fn sync_windows_shell_context_menus(
    exe: &Path,
    cfg: &ShellContextMenuConfig,
    groups: &[(String, String)],
) -> Result<(), String> {
    sync_windows_shell_context_menus_with_icons(
        exe,
        cfg,
        groups,
        &ShellContextMenuIcons::default(),
    )
}

/// Synchronizes all 5 per-user Windows Explorer context menu modules with custom per-module icons.
pub fn sync_windows_shell_context_menus_with_icons(
    exe: &Path,
    cfg: &ShellContextMenuConfig,
    groups: &[(String, String)],
    icons: &ShellContextMenuIcons,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        shell_menu::sync_all_shell_context_menus_with_icons(exe, cfg, groups, icons)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, cfg, groups, icons);
        Ok(())
    }
}

/// Probes live `HKCU\Software\Classes` registration & executable-path alignment for all 4 modules.
#[must_use]
pub fn probe_windows_shell_context_menus(exe: &Path) -> ShellContextMenuStatus {
    #[cfg(windows)]
    {
        shell_menu::probe_all_shell_context_menus(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        ShellContextMenuStatus::default()
    }
}

/// Removes every FileCraft Windows Explorer context menu registry subtree cleanly (zero residue).
pub fn clear_all_windows_shell_context_menus() -> Result<(), String> {
    #[cfg(windows)]
    {
        shell_menu::clear_all_shell_context_menus()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Rebuilds FileCraft's per-user Windows Explorer cascading Quick Access groups menu under a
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

/// Physical disk footprint & NTFS hardlink identity for one file (never triggers cloud hydration).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeFileDiskInfo {
    /// Actual allocated bytes on disk (`GetCompressedFileSizeW`), accurately reflecting NTFS
    /// compression, sparse files (e.g. WSL2 `ext4.vhdx`), and zero-byte cloud placeholders.
    pub allocated_bytes: u64,
    /// NTFS/ReFS volume serial number.
    pub volume_serial: u32,
    /// 64-bit unique file identifier on that volume (`nFileIndexHigh << 32 | nFileIndexLow`).
    pub file_index: u64,
    /// Number of hard links pointing to this file inode (`> 1` indicates shared hard links).
    pub link_count: u32,
}

/// Queries physical allocated size on disk and NTFS hardlink identity without opening file data
/// streams (safe for OneDrive/iCloud placeholder files — never triggers cloud download).
#[must_use]
pub fn native_file_disk_info(path: &Path) -> Option<NativeFileDiskInfo> {
    #[cfg(windows)]
    {
        win::file_disk_info(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Queries the filesystem name (e.g. `"NTFS"`, `"FAT32"`, `"exFAT"`, `"ReFS"`) for `root`.
#[must_use]
pub fn native_volume_filesystem(root: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        win::volume_filesystem(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
}

/// Single directory child returned in bulk by `NtQueryDirectoryFile` (`FileIdFullDirectoryInformation`),
/// providing logical size, physical allocation size, NTFS `file_id`, attributes, and mtime with
/// **zero per-file `CreateFileW` handles**.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastDirEntry {
    pub name: String,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub modified_epoch: u64,
    pub file_attributes: u32,
    pub file_id: u64,
}

/// Single file/directory link parsed directly from raw NTFS `$MFT` records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MftRawEntry {
    pub frn: u64,
    pub parent_frn: u64,
    pub name: String,
    pub is_dir: bool,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub modified_epoch: u64,
    pub file_attributes: u32,
    pub link_count: u32,
    pub is_secondary_hardlink: bool,
}

/// Output of a raw NTFS `$MFT` linear scan pass.
#[derive(Debug)]
pub struct MftScanOutput {
    pub root_frn: u64,
    pub entries: Vec<MftRawEntry>,
}

/// Returns `true` if the current Windows process holds Administrator elevation.
#[must_use]
pub fn native_is_elevated() -> bool {
    #[cfg(windows)]
    {
        ntfs_scan::is_process_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Reads all immediate entries of `dir` in 64 KB kernel batches via `NtQueryDirectoryFile`
/// (`FileIdFullDirectoryInformation`, falling back to `FileFullDirectoryInformation` on FAT32/exFAT/SMB).
/// Never opens handles to individual child files (zero antivirus hook overhead, zero cloud hydration).
pub fn native_read_dir_bulk_fast(dir: &Path, scratch_buf: &mut Vec<u8>) -> Result<Vec<FastDirEntry>, String> {
    #[cfg(windows)]
    {
        ntfs_scan::read_dir_bulk_fast(dir, scratch_buf)
    }
    #[cfg(not(windows))]
    {
        let _ = (dir, scratch_buf);
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Single directory record emitted by [`native_walk_dir_bulk_parallel`].
#[derive(Clone, Debug)]
pub struct WalkDirEntry {
    pub dir_id: u32,
    pub parent_dir_id: u32,
    pub name: String,
    pub modified_epoch: u64,
}

/// Single file record emitted by [`native_walk_dir_bulk_parallel`].
#[derive(Clone, Debug)]
pub struct WalkFileEntry {
    pub parent_dir_id: u32,
    pub name: String,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub modified_epoch: u64,
    pub file_attributes: u32,
    pub file_id: u64,
}

/// Thread-local arena output returned by one worker thread of [`native_walk_dir_bulk_parallel`].
#[derive(Debug, Default)]
pub struct BulkWalkWorkerChunk {
    pub dirs: Vec<WalkDirEntry>,
    pub files: Vec<WalkFileEntry>,
}

/// Aggregated result of [`native_walk_dir_bulk_parallel`].
#[derive(Debug)]
pub struct BulkWalkOutput {
    /// Exclusive upper bound on all allocated `dir_id`s (`0` is always the scan root).
    pub max_dir_id: u32,
    pub chunks: Vec<BulkWalkWorkerChunk>,
    pub skipped_errors: u64,
}

/// Walks an entire directory tree at maximum non-admin speed using relative `NtOpenFile`
/// (`RootDirectory = parent_handle`, zero per-directory full-path kernel resolution),
/// 256 KB `NtQueryDirectoryFile` batches, lock-free per-worker arenas, and batch work-stealing.
///
/// `on_progress` receives `(dirs_delta, files_delta, bytes_delta)` periodically from workers.
pub fn native_walk_dir_bulk_parallel(
    root: &Path,
    num_threads: usize,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64, u64) + Sync),
) -> Result<BulkWalkOutput, String> {
    #[cfg(windows)]
    {
        ntfs_scan::walk_dir_bulk_parallel(root, num_threads, cancel, on_progress)
    }
    #[cfg(not(windows))]
    {
        let _ = (root, num_threads, cancel, on_progress);
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Canonical Windows Service name for FileCraft's read-only NTFS `$MFT` acceleration service.
pub const MFT_SERVICE_NAME: &str = "FileCraftMftService";

/// Live registration and run state of `FileCraftMftService` queried via read-only SCM APIs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MftServiceStatus {
    /// Service is installed, points to the current executable, and is actively running.
    Running { exe_path: PathBuf },
    /// Service is installed and points to the current executable, but is currently stopped.
    Stopped { exe_path: PathBuf },
    /// Service is installed but points to an older/moved executable path.
    PathMismatch { installed_exe: PathBuf, running: bool },
    /// Service is not installed on this machine.
    #[default]
    NotInstalled,
}

impl MftServiceStatus {
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. } | Self::PathMismatch { running: true, .. })
    }

    #[must_use]
    pub const fn is_ready_for_current_exe(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

/// Non-elevated `< 1 ms` read-only probe of `FileCraftMftService` via Windows SCM.
#[must_use]
pub fn probe_mft_service_status(current_exe: &Path) -> MftServiceStatus {
    #[cfg(windows)]
    {
        mft_service::probe_mft_service_status(current_exe)
    }
    #[cfg(not(windows))]
    {
        let _ = current_exe;
        MftServiceStatus::NotInstalled
    }
}

/// Installs (or repairs) and starts `FileCraftMftService` (`LocalSystem`, `AUTO_START`).
/// Requires Administrator elevation (`--install-mft-service`).
pub fn install_and_start_mft_service(exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        mft_service::install_and_start_mft_service(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Stops and removes `FileCraftMftService` cleanly. Requires Administrator elevation.
pub fn uninstall_mft_service() -> Result<(), String> {
    #[cfg(windows)]
    {
        mft_service::uninstall_mft_service()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Runs the Windows SCM service dispatcher loop (`filecraft.exe --mft-service`).
pub fn run_mft_service_main() -> Result<(), String> {
    #[cfg(windows)]
    {
        mft_service::run_mft_service_main()
    }
    #[cfg(not(windows))]
    {
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Streams a read-only raw NTFS `$MFT` scan from the running `FileCraftMftService` over Named Pipe
/// without requiring Administrator elevation in the calling UI process.
pub fn client_scan_ntfs_mft_via_service(
    drive_letter: char,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<MftScanOutput, String> {
    #[cfg(windows)]
    {
        mft_service::client_scan_ntfs_mft_via_service(drive_letter, cancel, on_progress)
    }
    #[cfg(not(windows))]
    {
        let _ = (drive_letter, cancel, on_progress);
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Performs a WizTree-style sequential raw NTFS `$MFT` scan on `drive_letter` (e.g. `'C'`).
/// Requires Administrator elevation; returns `Err` cleanly if access is denied or the volume is non-NTFS.
pub fn native_scan_ntfs_mft(
    drive_letter: char,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<MftScanOutput, String> {
    #[cfg(windows)]
    {
        ntfs_scan::scan_ntfs_mft(drive_letter, cancel, on_progress)
    }
    #[cfg(not(windows))]
    {
        let _ = (drive_letter, cancel, on_progress);
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Formats the Explorer context-menu command argument safely so drive roots (`C:\`) do not
/// escape the closing quote (`"C:\."`).
#[must_use]
pub fn format_shell_menu_path_arg(placeholder: &str) -> String {
    format!("\"{placeholder}\\.\"")
}

/// Information about another running process whose executable occupies a target installation directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningProcessInfo {
    pub pid: u32,
    pub exe_path: PathBuf,
    pub window_title: String,
    /// `true` when the process could not be opened due to higher elevation (UIPI).
    pub elevated_or_inaccessible: bool,
}

/// One Windows Installer (`.msi`) registration discovered in `HKCU` or `HKLM` Uninstall hives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledMsiEntry {
    pub product_code: String,
    pub display_name: String,
    pub display_version: String,
    pub install_location: Option<PathBuf>,
    pub per_machine: bool,
}

/// Enumerates running processes matching `exe_name` residing inside `target_dir` (excluding `exclude_pid`).
#[must_use]
pub fn enumerate_processes_in_dir(exe_name: &str, target_dir: &Path, exclude_pid: u32) -> Vec<RunningProcessInfo> {
    #[cfg(windows)]
    {
        process_install::enumerate_processes_in_dir(exe_name, target_dir, exclude_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_name, target_dir, exclude_pid);
        Vec::new()
    }
}

/// Sends a graceful `WM_CLOSE` to top-level windows belonging to `pid`.
#[must_use]
pub fn request_graceful_close_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        process_install::request_graceful_close_pid(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Waits up to `timeout` for all `pids` to exit, returning any PIDs still alive.
#[must_use]
pub fn wait_for_pids_exit(pids: &[u32], timeout: std::time::Duration) -> Vec<u32> {
    #[cfg(windows)]
    {
        process_install::wait_for_pids_exit(pids, timeout)
    }
    #[cfg(not(windows))]
    {
        let _ = (pids, timeout);
        Vec::new()
    }
}

/// Registers the running application with Windows Restart Manager for seamless external MSI updates.
pub fn register_application_restart(args: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        process_install::register_application_restart(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        Ok(())
    }
}

/// Enumerates all installed Windows Installer (`.msi`) entries for `display_name_exact` across `HKCU` and `HKLM`.
#[must_use]
pub fn enumerate_installed_msi_entries(display_name_exact: &str) -> Vec<InstalledMsiEntry> {
    #[cfg(windows)]
    {
        process_install::enumerate_installed_msi_entries(display_name_exact)
    }
    #[cfg(not(windows))]
    {
        let _ = display_name_exact;
        Vec::new()
    }
}

/// Resolved live Windows system UI font (`SPI_GETNONCLIENTMETRICS::lfMessageFont`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemUiFontInfo {
    pub face_name: String,
    pub path: PathBuf,
    pub ttc_index: u32,
}

/// Queries Windows' active system UI message font and resolves its actual font file path and TTC face index.
#[must_use]
pub fn native_system_ui_font() -> Option<SystemUiFontInfo> {
    #[cfg(windows)]
    {
        process_install::native_system_ui_font()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows Registry root hive for UninstallCraft & leftover operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegHive {
    Hklm,
    Hkcu,
}

/// 64-bit / 32-bit WOW64 Registry view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegView {
    Native64,
    Wow32,
    Default,
}

/// Raw Win32 / Desktop application metadata read directly from `HKLM`/`HKCU` Uninstall hives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawUninstallApp {
    pub hive: RegHive,
    pub view: RegView,
    pub subkey_name: String,
    pub registry_subkey: String,
    pub full_reg_path: String,
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_date: String,
    pub install_location: Option<PathBuf>,
    pub uninstall_string: String,
    pub quiet_uninstall_string: String,
    pub display_icon: String,
    pub url_info_about: String,
    pub estimated_size_kb: u32,
    pub system_component: bool,
    pub windows_installer: bool,
    pub no_remove: bool,
    pub parent_key_name: String,
    pub release_type: String,
}

/// Raw Microsoft Store / UWP / Appx package read natively from Windows AppModel registry hives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawUwpPackage {
    pub package_full_name: String,
    pub package_family_name: String,
    pub display_name: String,
    pub publisher: String,
    pub version: String,
    pub install_location: Option<PathBuf>,
    pub is_framework: bool,
    pub is_system_non_removable: bool,
}

/// Registry key or value matched during post-uninstall leftover inspection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegMatchEntry {
    pub hive: RegHive,
    pub view: RegView,
    pub subkey: String,
    pub value_name: Option<String>,
    pub display_path: String,
}

/// Enumerates all installed desktop applications across `HKLM` (64/32) and `HKCU` Uninstall hives.
#[must_use]
pub fn native_enumerate_uninstall_apps() -> Vec<RawUninstallApp> {
    #[cfg(windows)]
    {
        uninstall::enumerate_uninstall_apps()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Enumerates installed UWP / Microsoft Store packages directly via Windows AppModel registry hives.
#[must_use]
pub fn native_enumerate_uwp_packages() -> Vec<RawUwpPackage> {
    #[cfg(windows)]
    {
        uninstall::enumerate_uwp_packages()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Scans non-system `Software` & `Run` registry trees for leftover entries matching `tokens`.
#[must_use]
pub fn native_scan_registry_leftovers(tokens: &[String]) -> Vec<RegMatchEntry> {
    #[cfg(windows)]
    {
        uninstall::scan_registry_leftovers(tokens)
    }
    #[cfg(not(windows))]
    {
        let _ = tokens;
        Vec::new()
    }
}

/// Exports registry entries to a `.reg` backup file before deletion.
pub fn native_export_reg_backup(entries: &[RegMatchEntry], dest_path: &Path) -> Result<usize, String> {
    #[cfg(windows)]
    {
        uninstall::export_reg_backup(entries, dest_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (entries, dest_path);
        Ok(0)
    }
}

/// Deletes a non-protected registry subtree via `RegDeleteTreeW`.
pub fn native_delete_registry_key(hive: RegHive, view: RegView, subkey: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        uninstall::delete_registry_key(hive, view, subkey)
    }
    #[cfg(not(windows))]
    {
        let _ = (hive, view, subkey);
        Ok(())
    }
}

/// Deletes a specific registry value via `RegDeleteValueW`.
pub fn native_delete_registry_value(hive: RegHive, view: RegView, subkey: &str, value_name: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        uninstall::delete_registry_value(hive, view, subkey, value_name)
    }
    #[cfg(not(windows))]
    {
        let _ = (hive, view, subkey, value_name);
        Ok(())
    }
}

/// Opens `regedit.exe` directly at `full_reg_path`.
pub fn native_open_regedit_at(full_reg_path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        uninstall::open_regedit_at(full_reg_path)
    }
    #[cfg(not(windows))]
    {
        let _ = full_reg_path;
        Ok(())
    }
}

/// Enumerates all running processes whose executable lives inside `target_dir`.
#[must_use]
pub fn native_enumerate_all_processes_in_dir(target_dir: &Path, exclude_pid: u32) -> Vec<RunningProcessInfo> {
    #[cfg(windows)]
    {
        uninstall::enumerate_all_processes_in_dir(target_dir, exclude_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = (target_dir, exclude_pid);
        Vec::new()
    }
}

/// Terminates a running process by PID (only for user-confirmed Force Removal).
pub fn native_terminate_pid(pid: u32) -> Result<(), String> {
    #[cfg(windows)]
    {
        uninstall::terminate_pid(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Ok(())
    }
}

/// Executes a command via `ShellExecuteExW` (`"open"` or `"runas"`) and waits until exit.
pub fn native_shell_execute_wait(
    verb: &str,
    file: &str,
    params: Option<&str>,
    dir: Option<&str>,
) -> Result<u32, String> {
    #[cfg(windows)]
    {
        uninstall::shell_execute_wait(verb, file, params, dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (verb, file, params, dir);
        Ok(0)
    }
}

/// Aggregate registration status for L1 per-user (`HKCU`) Default File Manager handlers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultExplorerStatus {
    pub folder_handler: ShellMenuEntryState,
    pub drive_handler: ShellMenuEntryState,
    pub win_e_handler: ShellMenuEntryState,
}

impl DefaultExplorerStatus {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.folder_handler.is_present()
            || self.drive_handler.is_present()
            || self.win_e_handler.is_present()
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self.folder_handler, ShellMenuEntryState::Registered)
            && matches!(self.drive_handler, ShellMenuEntryState::Registered)
            && matches!(self.win_e_handler, ShellMenuEntryState::Registered)
    }

    #[must_use]
    pub const fn any_stale(&self) -> bool {
        self.folder_handler.is_stale()
            || self.drive_handler.is_stale()
            || self.win_e_handler.is_stale()
    }
}

/// Structured target parsed from Windows Explorer compatible CLI arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerCliTarget {
    /// Open parent directory and reveal/select this file (`explorer.exe /select,"..."`).
    RevealFile(PathBuf),
    /// Open directory directly (`/e,"..."` or `/root,"..."`).
    OpenDirectory(PathBuf),
    /// Virtual shell namespace (`::{CLSID}`, `shell:...`) that must pass through to `explorer.exe`.
    VirtualShell(String),
}

/// Runtime configuration for the pure-Win32 `--tray-daemon` background loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayDaemonConfig {
    pub clipboard_enabled: bool,
    pub clipboard_paused: bool,
    pub intercept_show_in_folder: bool,
    pub autostart_enabled: bool,
    pub lang_zh: bool,
    pub clash_enabled: bool,
    pub clash_running: bool,
    /// `0 = Rule`, `1 = Global`, `2 = Direct`.
    pub clash_mode: u8,
    pub clash_system_proxy: bool,
    pub clash_tun: bool,
}

impl Default for TrayDaemonConfig {
    fn default() -> Self {
        Self {
            clipboard_enabled: true,
            clipboard_paused: false,
            intercept_show_in_folder: false,
            autostart_enabled: false,
            lang_zh: true,
            clash_enabled: true,
            clash_running: false,
            clash_mode: 0,
            clash_system_proxy: false,
            clash_tun: false,
        }
    }
}

/// Live health metrics reported for the running `--tray-daemon` process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayDaemonStatus {
    pub running: bool,
    pub pid: u32,
    pub working_set_bytes: u64,
}

/// Events emitted by the pure-Win32 `--tray-daemon` message loop to the host binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayDaemonEvent {
    OpenMainWindow,
    OpenIntegrationSettings,
    OpenClashWindow,
    SetClashMode(u8),
    ToggleClashSystemProxy,
    ToggleClashTun,
    ClipboardChanged,
    QuickPasteHotkey { target_hwnd: usize },
    ToggleClipboardPause { paused: bool },
    ToggleInterceptShowInFolder { enabled: bool },
    ToggleAutostart { enabled: bool },
    ReloadConfig,
    InterceptedExplorer {
        folder: PathBuf,
        selected_file: Option<PathBuf>,
    },
}

/// Probes current per-user (`HKCU`) Default File Manager (L1) registration health.
#[must_use]
pub fn probe_default_file_manager(exe: &Path) -> DefaultExplorerStatus {
    #[cfg(windows)]
    {
        default_explorer::probe_default_file_manager(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        DefaultExplorerStatus::default()
    }
}

/// Registers or unregisters FileCraft as the per-user (`HKCU`) L1 Default File Manager.
pub fn sync_default_file_manager(exe: &Path, enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        default_explorer::sync_default_file_manager(exe, enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, enabled);
        Ok(())
    }
}

/// Probes whether `FileCraftTray` login autostart is registered under `HKCU\...\Run`.
#[must_use]
pub fn probe_tray_autostart(exe: &Path) -> ShellMenuEntryState {
    #[cfg(windows)]
    {
        default_explorer::probe_tray_autostart(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        ShellMenuEntryState::Unregistered
    }
}

/// Registers or removes silent `--tray-daemon` login autostart under `HKCU\...\Run`.
pub fn set_tray_autostart(exe: &Path, enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        default_explorer::set_tray_autostart(exe, enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, enabled);
        Ok(())
    }
}

/// Opens `target` directly in native Windows Explorer (`%SystemRoot%\explorer.exe`),
/// issuing an anti-loop bypass token to any running FileCraft tray daemon first.
pub fn open_in_native_explorer(target: &str, select: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        default_explorer::open_in_native_explorer(target, select)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, select);
        Ok(())
    }
}

/// Returns `true` when `raw` is a Windows virtual shell namespace (`::{CLSID}`, `shell:`, etc.).
#[must_use]
pub fn is_virtual_shell_path(raw: &str) -> bool {
    #[cfg(windows)]
    {
        default_explorer::is_virtual_shell_path(raw)
    }
    #[cfg(not(windows))]
    {
        let lower = raw.trim().trim_matches('"').to_ascii_lowercase();
        lower.starts_with("::{") || lower.starts_with("shell:") || lower.starts_with("ms-settings:")
    }
}

/// Parses Windows Explorer style CLI arguments (`/select,"<file>"`, `--select "<file>"`, etc.).
#[must_use]
pub fn parse_explorer_cli_args(args: &[OsString]) -> Option<ExplorerCliTarget> {
    #[cfg(windows)]
    {
        default_explorer::parse_explorer_cli_args(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        None
    }
}

/// Returns `true` when the lightweight FileCraft `--tray-daemon` is currently running.
#[must_use]
pub fn is_tray_daemon_running() -> bool {
    #[cfg(windows)]
    {
        tray_daemon::is_tray_daemon_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Queries live status (running flag, PID, resident working set bytes) of `--tray-daemon`.
#[must_use]
pub fn query_tray_daemon_status() -> TrayDaemonStatus {
    #[cfg(windows)]
    {
        tray_daemon::query_tray_daemon_status()
    }
    #[cfg(not(windows))]
    {
        TrayDaemonStatus::default()
    }
}

/// Requests the running `--tray-daemon` to shut down cleanly.
pub fn signal_tray_daemon_shutdown() -> bool {
    #[cfg(windows)]
    {
        tray_daemon::signal_tray_daemon_shutdown()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Notifies the running `--tray-daemon` to reload configuration from disk.
pub fn signal_tray_daemon_reload() -> bool {
    #[cfg(windows)]
    {
        tray_daemon::signal_tray_daemon_reload()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Grants a short anti-loop bypass window so explicit native Explorer launches are never intercepted.
pub fn signal_tray_daemon_bypass_explorer_once() -> bool {
    #[cfg(windows)]
    {
        tray_daemon::signal_tray_daemon_bypass_explorer_once()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Toggles clipboard monitoring pause state inside the running `--tray-daemon`.
pub fn signal_tray_daemon_toggle_clipboard_pause() -> bool {
    #[cfg(windows)]
    {
        tray_daemon::signal_tray_daemon_toggle_clipboard_pause()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Runs the blocking pure-Win32 `--tray-daemon` message loop on the current thread.
pub fn run_tray_daemon(
    config: TrayDaemonConfig,
    handler: impl FnMut(TrayDaemonEvent) -> Option<TrayDaemonConfig> + 'static,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        tray_daemon::run_tray_daemon(config, handler)
    }
    #[cfg(not(windows))]
    {
        let _ = (config, handler);
        Ok(())
    }
}

/// Cumulative OS CPU time ticks (100-nanosecond intervals) from `GetSystemTimes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeCpuTimes {
    pub idle_100ns: u64,
    pub kernel_100ns: u64,
    pub user_100ns: u64,
}

/// Physical & page-file memory metrics from `GlobalMemoryStatusEx`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeMemoryStatus {
    pub total_phys_bytes: u64,
    pub avail_phys_bytes: u64,
    pub total_page_file_bytes: u64,
    pub avail_page_file_bytes: u64,
    pub memory_load_pct: u32,
}

/// Raw read-only Windows process sample with minimal-privilege access tracking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeProcessRaw {
    pub pid: u32,
    pub parent_pid: u32,
    pub thread_count: u32,
    pub image_name: String,
    pub creation_time_100ns: u64,
    pub cpu_time_100ns: Option<u64>,
    pub working_set_bytes: Option<u64>,
    pub private_bytes: Option<u64>,
    pub io_read_bytes: Option<u64>,
    pub io_write_bytes: Option<u64>,
    pub exe_path: Option<PathBuf>,
    pub access_denied: bool,
}

/// Static + uptime OS/hardware summary collected via read-only Windows APIs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeSystemInfo {
    pub computer_name: String,
    pub os_display_name: String,
    pub os_build: String,
    pub architecture: String,
    pub logical_cores: u32,
    pub total_memory_bytes: u64,
    pub uptime_secs: u64,
}

/// Strictly read-only cumulative OS CPU time sample.
pub fn native_sample_system_times() -> Result<NativeCpuTimes, String> {
    #[cfg(windows)]
    {
        sys_monitor::sample_system_times()
    }
    #[cfg(not(windows))]
    {
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Strictly read-only physical memory status sample.
pub fn native_sample_memory_status() -> Result<NativeMemoryStatus, String> {
    #[cfg(windows)]
    {
        sys_monitor::sample_memory_status()
    }
    #[cfg(not(windows))]
    {
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Strictly read-only minimal-privilege process snapshot.
#[must_use]
pub fn native_sample_processes() -> Vec<NativeProcessRaw> {
    #[cfg(windows)]
    {
        sys_monitor::sample_processes()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Strictly read-only OS & hardware summary snapshot.
#[must_use]
pub fn native_sample_system_info() -> NativeSystemInfo {
    #[cfg(windows)]
    {
        sys_monitor::sample_system_info()
    }
    #[cfg(not(windows))]
    {
        NativeSystemInfo::default()
    }
}

/// Registration payload for a FileCraft-managed portable application under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\FileCraft.Portable.<app_id>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableUninstallRegistration {
    pub app_id: String,
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_location: PathBuf,
    pub display_icon_exe: PathBuf,
    pub install_date_yyyymmdd: String,
    pub estimated_size_kb: u32,
    pub filecraft_exe: PathBuf,
}

/// Creates a standard Windows `.lnk` Shell Link using COM `IShellLinkW` + `IPersistFile`.
pub fn native_create_shortcut_lnk(
    lnk_path: &Path,
    target_exe: &Path,
    working_dir: &Path,
    icon_path: Option<&Path>,
    description: &str,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        portable_shell::create_shortcut_lnk(lnk_path, target_exe, working_dir, icon_path, description)
    }
    #[cfg(not(windows))]
    {
        let _ = (lnk_path, target_exe, working_dir, icon_path, description);
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Returns `%AppData%\Microsoft\Windows\Start Menu\Programs`.
#[must_use]
pub fn native_start_menu_programs_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        portable_shell::start_menu_programs_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Returns the user's Desktop folder (`FOLDERID_Desktop`).
#[must_use]
pub fn native_desktop_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        portable_shell::desktop_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Returns `%LocalAppData%\Programs` (`FOLDERID_UserProgramFiles`).
#[must_use]
pub fn native_local_programs_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        portable_shell::local_programs_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Registers a FileCraft-managed portable application under HKCU Uninstall.
pub fn native_register_portable_uninstall(entry: &PortableUninstallRegistration) -> Result<(), String> {
    #[cfg(windows)]
    {
        portable_shell::register_portable_uninstall(entry)
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Removes `HKCU\...\Uninstall\FileCraft.Portable.<app_id>` cleanly.
pub fn native_unregister_portable_uninstall(app_id: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        portable_shell::unregister_portable_uninstall(app_id)
    }
    #[cfg(not(windows))]
    {
        let _ = app_id;
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Adds `dir` to `HKCU\Environment\Path` (`REG_EXPAND_SZ`) with case-insensitive deduplication
/// and broadcasts `WM_SETTINGCHANGE`. Returns `Ok(true)` if modified.
pub fn native_add_user_path_entry(dir: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    {
        portable_shell::add_user_path_entry(dir)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("Unsupported on non-Windows".to_owned())
    }
}

/// Removes `dir` from `HKCU\Environment\Path` (`REG_EXPAND_SZ`) and broadcasts `WM_SETTINGCHANGE`.
/// Returns `Ok(true)` if removed.
pub fn native_remove_user_path_entry(dir: &Path) -> Result<bool, String> {
    #[cfg(windows)]
    {
        portable_shell::remove_user_path_entry(dir)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("Unsupported on non-Windows".to_owned())
    }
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

    #[cfg(windows)]
    #[test]
    fn volume_filesystem_and_file_disk_info_detect_hardlinks() -> Result<(), Box<dyn std::error::Error>> {
        let fs_name = super::native_volume_filesystem(std::path::Path::new("C:\\"));
        assert!(fs_name.as_deref().is_some_and(|s| !s.is_empty()));

        let dir = std::env::temp_dir().join(format!("craft_win_shell_hl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        std::fs::write(&a, vec![0xAB_u8; 8192])?;
        std::fs::hard_link(&a, &b)?;

        let info_a = super::native_file_disk_info(&a).ok_or("info_a missing")?;
        let info_b = super::native_file_disk_info(&b).ok_or("info_b missing")?;
        assert_eq!(info_a.volume_serial, info_b.volume_serial);
        assert_eq!(info_a.file_index, info_b.file_index);
        assert_eq!(info_a.link_count, 2);
        assert!(info_a.allocated_bytes >= 4096);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn bulk_nt_query_dir_returns_sizes_and_matching_hardlink_file_ids() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("craft_win_shell_bulk_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let a = dir.join("alpha.bin");
        let b = dir.join("beta.bin");
        std::fs::write(&a, vec![0xCD_u8; 16 * 1024])?;
        std::fs::hard_link(&a, &b)?;

        let mut buf = vec![0_u8; 64 * 1024];
        let entries = super::native_read_dir_bulk_fast(&dir, &mut buf)?;
        assert_eq!(entries.len(), 2);
        let ea = entries.iter().find(|e| e.name == "alpha.bin").ok_or("alpha missing")?;
        let eb = entries.iter().find(|e| e.name == "beta.bin").ok_or("beta missing")?;
        assert_eq!(ea.logical_bytes, 16 * 1024);
        assert!(ea.allocated_bytes >= 16 * 1024);
        assert!(ea.file_id != 0);
        assert_eq!(ea.file_id, eb.file_id, "NTFS hardlinks must share identical FileId");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn native_system_ui_font_resolves_real_font_file() {
        let info = super::native_system_ui_font();
        assert!(info.is_some(), "Windows SPI_GETNONCLIENTMETRICS should resolve an installed UI font");
        if let Some(font) = info {
            assert!(!font.face_name.is_empty());
            assert!(
                font.path.is_file(),
                "Resolved Windows UI font path does not exist: {}",
                font.path.display()
            );
            assert!(
                !font
                    .path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("seguivar.ttf")),
                "Must not return variable SegUIVar.ttf for ab_glyph rendering"
            );
        }
    }

    #[test]
    fn explorer_cli_parser_handles_select_root_and_virtual_paths() {
        let os = |items: &[&str]| items.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert!(super::is_virtual_shell_path("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"));
        assert!(super::is_virtual_shell_path("shell:RecycleBinFolder"));
        assert!(super::is_virtual_shell_path("ms-settings:defaultapps"));
        assert!(!super::is_virtual_shell_path(r"F:\Workspace\Crafts\FileCraft"));

        assert_eq!(
            super::parse_explorer_cli_args(&os(&[r#"/select,"F:\Docs\report.pdf""#])),
            Some(super::ExplorerCliTarget::RevealFile(std::path::PathBuf::from(
                r"F:\Docs\report.pdf"
            )))
        );
        assert_eq!(
            super::parse_explorer_cli_args(&os(&["--select", r"C:\Temp\demo.txt"])),
            Some(super::ExplorerCliTarget::RevealFile(std::path::PathBuf::from(
                r"C:\Temp\demo.txt"
            )))
        );
        assert_eq!(
            super::parse_explorer_cli_args(&os(&[r#"/e,"D:\Projects""#])),
            Some(super::ExplorerCliTarget::OpenDirectory(std::path::PathBuf::from(
                r"D:\Projects"
            )))
        );
        assert_eq!(
            super::parse_explorer_cli_args(&os(&["::{26EE0668-A00A-44D7-9371-BEB064C98683}"])),
            Some(super::ExplorerCliTarget::VirtualShell(
                "::{26EE0668-A00A-44D7-9371-BEB064C98683}".to_owned()
            ))
        );
    }

    #[test]
    fn default_explorer_status_helpers_report_health() {
        let mut st = super::DefaultExplorerStatus::default();
        assert!(!st.is_active());
        assert!(!st.is_complete());
        st.folder_handler = super::ShellMenuEntryState::Registered;
        st.drive_handler = super::ShellMenuEntryState::Registered;
        st.win_e_handler = super::ShellMenuEntryState::Registered;
        assert!(st.is_active());
        assert!(st.is_complete());
        assert!(!st.any_stale());
        st.drive_handler = super::ShellMenuEntryState::StalePath("old.exe".to_owned());
        assert!(st.any_stale());
        assert!(!st.is_complete());
    }

    #[test]
    fn tray_daemon_config_defaults_include_clash_quick_switch_fields() {
        let cfg = super::TrayDaemonConfig::default();
        assert!(cfg.clipboard_enabled);
        assert!(!cfg.clipboard_paused);
        assert!(cfg.clash_enabled);
        assert!(!cfg.clash_running);
        assert_eq!(cfg.clash_mode, 0);
        assert!(!cfg.clash_system_proxy);
        assert!(!cfg.clash_tun);
    }
}

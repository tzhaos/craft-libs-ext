//! Multi-module per-user (`HKCU\Software\Classes`) Windows Explorer context menu registration,
//! status probing, path repair, and zero-residue cleanup.

#![allow(unsafe_code)]

use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RegDeleteTreeW};

use super::win::{RegKeyGuard, open_readonly, read_reg_sz, reg_check, to_wide_z, with_named_mutex, write_verb};
use crate::{
    ShellContextMenuConfig, ShellContextMenuIcons, ShellContextMenuStatus, ShellMenuEntryState,
    format_shell_menu_path_arg,
};

const MAX_EXPLORER_SUBMENU_GROUPS: usize = 15;
const ARCHIVE_EXTS: &[&str] = &[".zip"];
const LEGACY_ARCHIVE_EXTS: &[&str] = &[".7z", ".rar", ".tar", ".gz", ".zst"];

pub(super) const DEFAULT_PIN_ICON: &str = r"%SystemRoot%\System32\imageres.dll,-5100";
const DEFAULT_ARCHIVE_ICON: &str = r"%SystemRoot%\System32\imageres.dll,-174";
const DEFAULT_TERMINAL_ICON: &str = r"%SystemRoot%\System32\imageres.dll,-5323";
const DEFAULT_DISK_ANALYZE_ICON: &str = r"%SystemRoot%\System32\imageres.dll,-35";

const OPEN_KEYS: &[(&str, &str)] = &[
    (r"Software\Classes\Directory\shell\FileCraftOpen", "%1"),
    (r"Software\Classes\Directory\Background\shell\FileCraftOpen", "%V"),
    (r"Software\Classes\Drive\shell\FileCraftOpen", "%1"),
];

const PIN_KEYS: &[(&str, &str)] = &[
    (r"Software\Classes\Directory\shell\FileCraftAddToGroup", "%1"),
    (r"Software\Classes\Directory\Background\shell\FileCraftAddToGroup", "%V"),
    (r"Software\Classes\Drive\shell\FileCraftAddToGroup", "%1"),
];

const TERMINAL_KEYS: &[(&str, &str)] = &[
    (r"Software\Classes\Directory\shell\FileCraftTerminal", "%1"),
    (r"Software\Classes\Directory\Background\shell\FileCraftTerminal", "%V"),
    (r"Software\Classes\Drive\shell\FileCraftTerminal", "%1"),
];

const DISK_ANALYZE_KEYS: &[(&str, &str)] = &[
    (r"Software\Classes\Directory\shell\FileCraftDiskAnalyze", "%1"),
    (r"Software\Classes\Directory\Background\shell\FileCraftDiskAnalyze", "%V"),
    (r"Software\Classes\Drive\shell\FileCraftDiskAnalyze", "%1"),
];

const COMPRESS_KEYS: &[(&str, &str)] = &[
    (r"Software\Classes\*\shell\FileCraftCompress", "%1"),
    (r"Software\Classes\Directory\shell\FileCraftCompress", "%1"),
];

fn delete_hkcu_tree(subkey: &str) -> Result<(), String> {
    let wide = to_wide_z(subkey);
    // SAFETY: `wide` is NUL-terminated and targets `HKEY_CURRENT_USER` only.
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
    if code == ERROR_FILE_NOT_FOUND { Ok(()) } else { reg_check(code) }
}

fn validate_exe(exe: &Path) -> Result<&str, String> {
    let exe_str = exe.to_str().ok_or("Executable path cannot be represented as UTF-8")?;
    if exe_str.is_empty() || exe_str.contains(['"', '\0']) {
        return Err("Invalid FileCraft executable path".to_owned());
    }
    Ok(exe_str)
}

fn sync_open_module(exe: &str, icon: &str, enabled: bool, zh: bool) -> Result<(), String> {
    if !enabled {
        for &(key, _) in OPEN_KEYS {
            delete_hkcu_tree(key)?;
        }
        return Ok(());
    }
    let label = if zh { "用 FileCraft 打开" } else { "Open in FileCraft" };
    for &(key, placeholder) in OPEN_KEYS {
        let arg = format_shell_menu_path_arg(placeholder);
        let root = RegKeyGuard::open(HKEY_CURRENT_USER, key)?;
        root.text("MUIVerb", label)?;
        root.text("Icon", icon)?;
        RegKeyGuard::open(root.handle(), "command")?.text("", &format!("\"{exe}\" {arg}"))?;
    }
    Ok(())
}

pub(super) fn sync_pin_module(exe: &str, icon: &str, enabled: bool, zh: bool, groups: &[(String, String)]) -> Result<(), String> {
    if !enabled {
        for &(key, _) in PIN_KEYS {
            delete_hkcu_tree(key)?;
        }
        return Ok(());
    }
    if groups.iter().any(|(id, _)| id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')) {
        return Err("Invalid Quick Access group identifier".to_owned());
    }
    let parent_label = if zh { "添加到 FileCraft 分组" } else { "Pin to FileCraft Group" };
    let new_label = if zh { "新建分组并添加..." } else { "New Group and Pin..." };
    for &(key, placeholder) in PIN_KEYS {
        let arg = format_shell_menu_path_arg(placeholder);
        let parent = RegKeyGuard::open(HKEY_CURRENT_USER, key)?;
        parent.text("MUIVerb", parent_label)?;
        parent.text("Icon", icon)?;
        parent.text("SubCommands", "")?;
        parent.clear_children()?;
        let shell = RegKeyGuard::open(parent.handle(), "shell")?;
        for (idx, (id, name)) in groups.iter().take(MAX_EXPLORER_SUBMENU_GROUPS).enumerate() {
            write_verb(&shell, &format!("{idx:02}_{id}"), name, icon, &format!("\"{exe}\" --pin-to-group \"{id}\" {arg}"))?;
        }
        let new_group = write_verb(&shell, "99_new_group", new_label, icon, &format!("\"{exe}\" --pin-to-new-group {arg}"))?;
        let sep = 0x20_u32.to_le_bytes();
        new_group.set("CommandFlags", REG_DWORD, sep.as_ptr(), sep.len())?;
    }
    Ok(())
}

fn sync_archive_module(exe: &str, icon: &str, enabled: bool, zh: bool) -> Result<(), String> {
    // Always remove legacy non-ZIP shell menu registrations (no external 7z CLI).
    for ext in LEGACY_ARCHIVE_EXTS {
        delete_hkcu_tree(&format!(
            r"Software\Classes\SystemFileAssociations\{ext}\shell\FileCraftArchive"
        ))?;
    }
    if !enabled {
        for ext in ARCHIVE_EXTS {
            delete_hkcu_tree(&format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\FileCraftArchive"))?;
        }
        for &(key, _) in COMPRESS_KEYS {
            delete_hkcu_tree(key)?;
        }
        return Ok(());
    }
    let (arch_lbl, browse_lbl, smart_lbl, folder_lbl) = if zh {
        ("FileCraft 压缩包", "用 FileCraft 浏览", "智能解压到此", "解压到同名文件夹")
    } else {
        ("FileCraft Archive", "Browse in FileCraft", "Smart Extract Here", "Extract to Named Folder")
    };
    for ext in ARCHIVE_EXTS {
        let key = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\FileCraftArchive");
        let parent = RegKeyGuard::open(HKEY_CURRENT_USER, &key)?;
        parent.text("MUIVerb", arch_lbl)?;
        parent.text("Icon", icon)?;
        parent.text("SubCommands", "")?;
        parent.clear_children()?;
        let shell = RegKeyGuard::open(parent.handle(), "shell")?;
        write_verb(&shell, "01_browse", browse_lbl, icon, &format!("\"{exe}\" \"%1\""))?;
        write_verb(&shell, "02_smart", smart_lbl, icon, &format!("\"{exe}\" --extract-smart \"%1\""))?;
        write_verb(&shell, "03_folder", folder_lbl, icon, &format!("\"{exe}\" --extract-folder \"%1\""))?;
    }
    let zip_direct_lbl = if zh {
        "使用 FileCraft 压缩为 ZIP"
    } else {
        "Compress to ZIP with FileCraft"
    };
    for &(key, placeholder) in COMPRESS_KEYS {
        // Delete previous SubCommands tree cleanly so obsolete 7z sub-verbs leave zero residue.
        delete_hkcu_tree(key)?;
        let arg = if key.contains("Directory") {
            format_shell_menu_path_arg(placeholder)
        } else {
            "\"%1\"".to_owned()
        };
        let root = RegKeyGuard::open(HKEY_CURRENT_USER, key)?;
        root.text("MUIVerb", zip_direct_lbl)?;
        root.text("Icon", icon)?;
        RegKeyGuard::open(root.handle(), "command")?
            .text("", &format!("\"{exe}\" --compress-zip {arg}"))?;
    }
    Ok(())
}

fn sync_terminal_module(exe: &str, icon: &str, enabled: bool, zh: bool) -> Result<(), String> {
    if !enabled {
        for &(key, _) in TERMINAL_KEYS {
            delete_hkcu_tree(key)?;
        }
        return Ok(());
    }
    let label = if zh { "在 FileCraft 终端中打开" } else { "Open in FileCraft Terminal" };
    for &(key, placeholder) in TERMINAL_KEYS {
        let arg = format_shell_menu_path_arg(placeholder);
        let root = RegKeyGuard::open(HKEY_CURRENT_USER, key)?;
        root.text("MUIVerb", label)?;
        root.text("Icon", icon)?;
        RegKeyGuard::open(root.handle(), "command")?.text("", &format!("\"{exe}\" --terminal-window {arg}"))?;
    }
    Ok(())
}

fn sync_disk_analyze_module(exe: &str, icon: &str, enabled: bool, zh: bool) -> Result<(), String> {
    if !enabled {
        for &(key, _) in DISK_ANALYZE_KEYS {
            delete_hkcu_tree(key)?;
        }
        return Ok(());
    }
    let label = if zh {
        "用 FileCraft 分析磁盘空间"
    } else {
        "Analyze Disk Space with FileCraft"
    };
    for &(key, placeholder) in DISK_ANALYZE_KEYS {
        let arg = format_shell_menu_path_arg(placeholder);
        let root = RegKeyGuard::open(HKEY_CURRENT_USER, key)?;
        root.text("MUIVerb", label)?;
        root.text("Icon", icon)?;
        RegKeyGuard::open(root.handle(), "command")?
            .text("", &format!("\"{exe}\" --disk-analyze {arg}"))?;
    }
    Ok(())
}

pub(crate) fn sync_all_shell_context_menus_with_icons(
    exe: &Path,
    cfg: &ShellContextMenuConfig,
    groups: &[(String, String)],
    icons: &ShellContextMenuIcons,
) -> Result<(), String> {
    let exe_str = validate_exe(exe)?;
    let default_open = format!("\"{exe_str}\",0");
    let open_icon = icons.open_in_filecraft.as_deref().unwrap_or(&default_open);
    let pin_icon = icons.pin_to_group.as_deref().unwrap_or(DEFAULT_PIN_ICON);
    let archive_icon = icons.archive_menu.as_deref().unwrap_or(DEFAULT_ARCHIVE_ICON);
    let terminal_icon = icons.open_terminal.as_deref().unwrap_or(DEFAULT_TERMINAL_ICON);
    let disk_icon = icons
        .analyze_disk_space
        .as_deref()
        .unwrap_or(DEFAULT_DISK_ANALYZE_ICON);

    with_named_mutex("FileCraft.ContextMenuSync", || {
        sync_open_module(exe_str, open_icon, cfg.open_in_filecraft, cfg.lang_zh)?;
        sync_pin_module(exe_str, pin_icon, cfg.pin_to_group, cfg.lang_zh, groups)?;
        sync_archive_module(exe_str, archive_icon, cfg.archive_menu, cfg.lang_zh)?;
        sync_terminal_module(exe_str, terminal_icon, cfg.open_terminal, cfg.lang_zh)?;
        sync_disk_analyze_module(exe_str, disk_icon, cfg.analyze_disk_space, cfg.lang_zh)?;
        Ok(())
    })
}

pub(crate) fn clear_all_shell_context_menus() -> Result<(), String> {
    with_named_mutex("FileCraft.ContextMenuSync", || {
        for &(key, _) in OPEN_KEYS {
            delete_hkcu_tree(key)?;
        }
        for &(key, _) in PIN_KEYS {
            delete_hkcu_tree(key)?;
        }
        for ext in ARCHIVE_EXTS.iter().chain(LEGACY_ARCHIVE_EXTS.iter()) {
            delete_hkcu_tree(&format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\FileCraftArchive"))?;
        }
        for &(key, _) in COMPRESS_KEYS {
            delete_hkcu_tree(key)?;
        }
        for &(key, _) in TERMINAL_KEYS {
            delete_hkcu_tree(key)?;
        }
        for &(key, _) in DISK_ANALYZE_KEYS {
            delete_hkcu_tree(key)?;
        }
        Ok(())
    })
}

fn probe_command_state(cmd_subkey: &str, expected_exe_lower: &str) -> ShellMenuEntryState {
    let Some(key) = open_readonly(HKEY_CURRENT_USER, cmd_subkey) else {
        return ShellMenuEntryState::Unregistered;
    };
    let Some(cmd) = read_reg_sz(&key, "") else {
        return ShellMenuEntryState::Unregistered;
    };
    let lower = cmd.to_ascii_lowercase();
    let expected_prefix = format!("\"{expected_exe_lower}\"");
    if lower.starts_with(&expected_prefix) {
        ShellMenuEntryState::Registered
    } else {
        ShellMenuEntryState::StalePath(cmd)
    }
}

pub(crate) fn probe_all_shell_context_menus(exe: &Path) -> ShellContextMenuStatus {
    let expected = exe.to_string_lossy().to_ascii_lowercase();
    ShellContextMenuStatus {
        open_in_filecraft: probe_command_state(
            r"Software\Classes\Directory\shell\FileCraftOpen\command",
            &expected,
        ),
        pin_to_group: probe_command_state(
            r"Software\Classes\Directory\shell\FileCraftAddToGroup\shell\99_new_group\command",
            &expected,
        ),
        archive_menu: probe_command_state(
            r"Software\Classes\SystemFileAssociations\.zip\shell\FileCraftArchive\shell\01_browse\command",
            &expected,
        ),
        open_terminal: probe_command_state(
            r"Software\Classes\Directory\shell\FileCraftTerminal\command",
            &expected,
        ),
        analyze_disk_space: probe_command_state(
            r"Software\Classes\Directory\shell\FileCraftDiskAnalyze\command",
            &expected,
        ),
    }
}

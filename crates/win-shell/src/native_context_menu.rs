//! Native Windows Shell `IContextMenu` / `IContextMenu2` / `IContextMenu3` popup host
//! and Windows 11 Classic Context Menu detector.
//!
//! Strictly isolated inside `craft-win-shell` so all downstream crates remain `#![forbid(unsafe_code)]`.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Once;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, POINT, S_FALSE, S_OK, WPARAM,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFOEX,
    GCS_VERBW, SHBindToObject, SHBindToParent, SHParseDisplayName,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetDesktopWindow, GetForegroundWindow, HMENU,
    InsertMenuW, MF_BYCOMMAND, MF_BYPOSITION, MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    WM_NULL, WNDCLASSW, WS_POPUP,
};
use windows_sys::core::{GUID, HRESULT, PCSTR, PCWSTR};

use super::win::{open_readonly, read_reg_sz, to_wide_z};
use crate::{
    NativeContextMenuOutcome, NativeContextMenuTarget, NativeFolderMenuContext, NativeMenuFcCommand,
};

const CMIC_MASK_UNICODE_FLAG: u32 = 0x0000_4000;
const CMD_ID_FIRST: u32 = 1;
const CMD_ID_LAST: u32 = 0x77FF;

const FC_CMD_BASE: u32 = 0x7800;
const FC_CMD_VIEW_FIRST: u32 = 0x7800;
const FC_CMD_VIEW_LAST: u32 = 0x7807;
const FC_CMD_TOGGLE_EXT: u32 = 0x7810;
const FC_CMD_TOGGLE_HIDDEN: u32 = 0x7811;
const FC_CMD_TOGGLE_COMPACT: u32 = 0x7812;
const FC_CMD_SORT_FIRST: u32 = 0x7820;
const FC_CMD_SORT_LAST: u32 = 0x7823;
const FC_CMD_SORT_ASC: u32 = 0x7828;
const FC_CMD_SORT_DESC: u32 = 0x7829;
const FC_CMD_GROUP_FIRST: u32 = 0x7830;
const FC_CMD_GROUP_LAST: u32 = 0x7834;
const FC_CMD_REFRESH: u32 = 0x7840;
const FC_CMD_PASTE: u32 = 0x7841;
const FC_CMD_UNDO: u32 = 0x7842;
const FC_CMD_REDO: u32 = 0x7843;
const FC_CMD_SYS_PROPERTIES: u32 = 0x7844;

const IID_ISHELLFOLDER: GUID = GUID {
    data1: 0x0002_14E6,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_ICONTEXTMENU: GUID = GUID {
    data1: 0x0002_14E4,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_ICONTEXTMENU2: GUID = GUID {
    data1: 0x0002_14F4,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_ICONTEXTMENU3: GUID = GUID {
    data1: 0xBCFC_E0A0,
    data2: 0xEC17,
    data3: 0x11D0,
    data4: [0x8D, 0x10, 0x00, 0xA0, 0xC9, 0x0F, 0x27, 0x19],
};

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IShellFolderVtbl {
    base: IUnknownVtbl,
    parse_display_name: *const c_void,
    enum_objects: *const c_void,
    bind_to_object: *const c_void,
    bind_to_storage: *const c_void,
    compare_ids: *const c_void,
    create_view_object:
        unsafe extern "system" fn(*mut c_void, HWND, *const GUID, *mut *mut c_void) -> HRESULT,
    get_attributes_of: *const c_void,
    get_ui_object_of: unsafe extern "system" fn(
        *mut c_void,
        HWND,
        u32,
        *const *const ITEMIDLIST,
        *const GUID,
        *mut u32,
        *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IContextMenuVtbl {
    base: IUnknownVtbl,
    query_context_menu:
        unsafe extern "system" fn(*mut c_void, HMENU, u32, u32, u32, u32) -> HRESULT,
    invoke_command: unsafe extern "system" fn(*mut c_void, *const CMINVOKECOMMANDINFOEX) -> HRESULT,
    get_command_string:
        unsafe extern "system" fn(*mut c_void, usize, u32, *const u32, *mut u8, u32) -> HRESULT,
}

#[repr(C)]
struct IContextMenu2Vtbl {
    base: IContextMenuVtbl,
    handle_menu_msg: unsafe extern "system" fn(*mut c_void, u32, WPARAM, LPARAM) -> HRESULT,
}

#[repr(C)]
struct IContextMenu3Vtbl {
    base: IContextMenu2Vtbl,
    handle_menu_msg2:
        unsafe extern "system" fn(*mut c_void, u32, WPARAM, LPARAM, *mut LRESULT) -> HRESULT,
}

struct ComPtr(*mut c_void);

impl ComPtr {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    unsafe fn query_interface(&self, iid: &GUID) -> Option<Self> {
        let vtbl = unsafe { *(self.0 as *const *const IUnknownVtbl) };
        let mut out: *mut c_void = null_mut();
        let hr = unsafe { ((*vtbl).query_interface)(self.0, iid, &mut out) };
        if hr >= 0 {
            unsafe { Self::from_raw(out) }
        } else {
            None
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = *(self.0 as *const *const IUnknownVtbl);
                ((*vtbl).release)(self.0);
            }
        }
    }
}

struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

struct HMenuGuard(HMENU);

impl Drop for HMenuGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyMenu(self.0);
            }
        }
    }
}

struct ComStaGuard {
    initialized: bool,
}

impl ComStaGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Self {
            initialized: hr == S_OK || hr == S_FALSE,
        }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct HelperHwndGuard(HWND);

impl Drop for HelperHwndGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
}

struct ActiveMenuHandlers {
    cm2: *mut c_void,
    cm3: *mut c_void,
    injected_menus: Vec<HMENU>,
}

thread_local! {
    static ACTIVE_HANDLERS: RefCell<Option<ActiveMenuHandlers>> = const { RefCell::new(None) };
}

struct ActiveHandlerGuard;

impl Drop for ActiveHandlerGuard {
    fn drop(&mut self) {
        ACTIVE_HANDLERS.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

static REGISTER_CLASS_ONCE: Once = Once::new();
const HELPER_CLASS_NAME: &str = "FileCraftNativeContextMenuHost";

unsafe extern "system" fn helper_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled: Option<LRESULT> = ACTIVE_HANDLERS.with(|cell| {
        let guard = cell.borrow();
        let h = guard.as_ref()?;
        if msg == WM_INITMENUPOPUP {
            let popup = wparam as HMENU;
            if h.injected_menus.contains(&popup) {
                return None;
            }
        }
        match msg {
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
                if !h.cm3.is_null() {
                    let vtbl = unsafe { *(h.cm3 as *const *const IContextMenu3Vtbl) };
                    let mut lres: LRESULT = 0;
                    let hr = unsafe {
                        ((*vtbl).handle_menu_msg2)(h.cm3, msg, wparam, lparam, &mut lres)
                    };
                    if hr >= 0 {
                        return Some(lres);
                    }
                }
                if !h.cm2.is_null() && msg != WM_MENUCHAR {
                    let vtbl = unsafe { *(h.cm2 as *const *const IContextMenu2Vtbl) };
                    let hr = unsafe { ((*vtbl).handle_menu_msg)(h.cm2, msg, wparam, lparam) };
                    if hr >= 0 {
                        return Some(0);
                    }
                }
                None
            }
            _ => None,
        }
    });
    if let Some(res) = handled {
        return res;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_helper_window(owner_hwnd: HWND) -> Result<HelperHwndGuard, String> {
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(null()) };
    let class_w = to_wide_z(HELPER_CLASS_NAME);
    REGISTER_CLASS_ONCE.call_once(|| {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(helper_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_w.as_ptr(),
        };
        unsafe {
            RegisterClassW(&wc);
        }
    });

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_w.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            owner_hwnd,
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err("Failed to create Win32 context menu helper window".to_owned());
    }
    Ok(HelperHwndGuard(hwnd))
}

/// Sanitizes any local/UNC path before handing it to `SHParseDisplayName`:
/// strips `\\?\`, normalizes `/` -> `\`, removes trailing `\.`, collapses `F:\\` -> `F:\`,
/// and strips trailing `\` on non-root paths (`F:\Foo\` -> `F:\Foo`).
pub(crate) fn sanitize_shell_path(path: &Path) -> String {
    let raw_cow = path.to_string_lossy();
    let stripped: String = if let Some(rest) = raw_cow
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw_cow.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw_cow.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw_cow.into_owned()
    };

    let mut s = stripped.trim().trim_matches('"').replace('/', "\\");
    while let Some(prefix) = s.strip_suffix(r"\.") {
        s = prefix.to_owned();
    }

    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &s[2..];
        if rest.is_empty() || rest.bytes().all(|b| b == b'\\') {
            return format!("{}\\", &s[..2]);
        }
        return s.trim_end_matches('\\').to_owned();
    }
    if s.starts_with(r"\\") {
        while s.len() > 2 && s.ends_with('\\') {
            s.pop();
        }
        return s;
    }
    let trimmed = s.trim_end_matches('\\');
    if trimmed.is_empty() {
        s
    } else {
        trimmed.to_owned()
    }
}

fn parse_pidl(path: &Path) -> Result<PidlGuard, String> {
    let clean = sanitize_shell_path(path);
    let wide = to_wide_z(&clean);
    let mut pidl: *mut ITEMIDLIST = null_mut();
    let hr = unsafe { SHParseDisplayName(wide.as_ptr(), null_mut(), &mut pidl, 0, null_mut()) };
    if hr < 0 || pidl.is_null() {
        return Err(format!(
            "SHParseDisplayName failed for {clean} (hr=0x{:08X})",
            hr as u32
        ));
    }
    Ok(PidlGuard(pidl))
}

fn bind_context_menu_for_background(dir: &Path, hwnd: HWND) -> Result<ComPtr, String> {
    let pidl = parse_pidl(dir)?;
    let mut sf_raw: *mut c_void = null_mut();
    let hr = unsafe { SHBindToObject(null_mut(), pidl.0, null_mut(), &IID_ISHELLFOLDER, &mut sf_raw) };
    let sf = if hr >= 0 {
        unsafe { ComPtr::from_raw(sf_raw) }
    } else {
        None
    }
    .ok_or_else(|| format!("SHBindToObject failed (hr=0x{:08X})", hr as u32))?;

    let vtbl = unsafe { *(sf.as_ptr() as *const *const IShellFolderVtbl) };
    let mut cm_raw: *mut c_void = null_mut();
    let hr2 = unsafe {
        ((*vtbl).create_view_object)(sf.as_ptr(), hwnd, &IID_ICONTEXTMENU, &mut cm_raw)
    };
    if hr2 < 0 {
        return Err(format!(
            "CreateViewObject(IContextMenu) failed (hr=0x{:08X})",
            hr2 as u32
        ));
    }
    unsafe { ComPtr::from_raw(cm_raw) }
        .ok_or_else(|| "CreateViewObject returned null IContextMenu".to_owned())
}

fn bind_context_menu_for_items(paths: &[PathBuf], hwnd: HWND) -> Result<ComPtr, String> {
    if paths.is_empty() {
        return Err("No target items provided for native context menu".to_owned());
    }
    let mut owned_pidls: Vec<PidlGuard> = Vec::with_capacity(paths.len());
    let mut child_ptrs: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
    let mut parent_sf: Option<ComPtr> = None;

    for (idx, p) in paths.iter().enumerate() {
        let full = parse_pidl(p)?;
        let mut sf_raw: *mut c_void = null_mut();
        let mut child_rel: *mut ITEMIDLIST = null_mut();
        let hr = unsafe {
            SHBindToParent(full.0, &IID_ISHELLFOLDER, &mut sf_raw, &mut child_rel)
        };
        if hr < 0 || sf_raw.is_null() || child_rel.is_null() {
            return Err(format!(
                "SHBindToParent failed for {} (hr=0x{:08X})",
                p.display(),
                hr as u32
            ));
        }
        let sf = unsafe { ComPtr::from_raw(sf_raw) }
            .ok_or_else(|| "SHBindToParent returned null IShellFolder".to_owned())?;
        if idx == 0 {
            parent_sf = Some(sf);
        }
        child_ptrs.push(child_rel as *const ITEMIDLIST);
        owned_pidls.push(full);
    }

    let sf = parent_sf.ok_or_else(|| "Missing parent IShellFolder".to_owned())?;
    let vtbl = unsafe { *(sf.as_ptr() as *const *const IShellFolderVtbl) };
    let mut cm_raw: *mut c_void = null_mut();
    let hr = unsafe {
        ((*vtbl).get_ui_object_of)(
            sf.as_ptr(),
            hwnd,
            child_ptrs.len() as u32,
            child_ptrs.as_ptr(),
            &IID_ICONTEXTMENU,
            null_mut(),
            &mut cm_raw,
        )
    };
    drop(owned_pidls);
    if hr < 0 {
        return Err(format!(
            "GetUIObjectOf(IContextMenu) failed (hr=0x{:08X})",
            hr as u32
        ));
    }
    unsafe { ComPtr::from_raw(cm_raw) }
        .ok_or_else(|| "GetUIObjectOf returned null IContextMenu".to_owned())
}

fn query_command_verb(cm: &ComPtr, cmd_offset: u32) -> Option<String> {
    let vtbl = unsafe { *(cm.as_ptr() as *const *const IContextMenuVtbl) };
    let mut buf = [0_u16; 128];
    let hr = unsafe {
        ((*vtbl).get_command_string)(
            cm.as_ptr(),
            cmd_offset as usize,
            GCS_VERBW,
            null(),
            buf.as_mut_ptr().cast::<u8>(),
            buf.len() as u32,
        )
    };
    if hr < 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn append_menu_text(hmenu: HMENU, flags: u32, id: usize, text: &str) {
    let wide = to_wide_z(text);
    unsafe {
        AppendMenuW(hmenu, flags, id, wide.as_ptr());
    }
}

fn insert_menu_text(hmenu: HMENU, pos: u32, flags: u32, id: usize, text: &str) {
    let wide = to_wide_z(text);
    unsafe {
        InsertMenuW(hmenu, pos, MF_BYPOSITION | flags, id, wide.as_ptr());
    }
}

fn insert_menu_separator(hmenu: HMENU, pos: u32) {
    unsafe {
        InsertMenuW(hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, null());
    }
}

fn build_view_submenu(ctx: &NativeFolderMenuContext, this_pc: bool) -> HMENU {
    let sub = unsafe { CreatePopupMenu() };
    if sub.is_null() {
        return null_mut();
    }
    let zh = ctx.lang_zh;
    if this_pc {
        let items: [(u8, &str); 3] = if zh {
            [(1, "图标"), (6, "平铺"), (5, "详细信息")]
        } else {
            [(1, "Icons"), (6, "Tiles"), (5, "Details")]
        };
        for (idx, label) in items {
            append_menu_text(sub, MF_STRING, (FC_CMD_VIEW_FIRST + u32::from(idx)) as usize, label);
        }
        let active = match ctx.view_mode_idx {
            5 => 5_u32,
            6 => 6_u32,
            _ => 1_u32,
        };
        unsafe {
            CheckMenuRadioItem(
                sub,
                FC_CMD_VIEW_FIRST,
                FC_CMD_VIEW_LAST,
                FC_CMD_VIEW_FIRST + active,
                MF_BYCOMMAND,
            );
        }
        return sub;
    }

    let labels: [&str; 8] = if zh {
        [
            "超大图标",
            "大图标",
            "中等图标",
            "小图标",
            "列表",
            "详细信息",
            "平铺",
            "分栏",
        ]
    } else {
        [
            "Extra large icons",
            "Large icons",
            "Medium icons",
            "Small icons",
            "List",
            "Details",
            "Tiles",
            "Columns",
        ]
    };
    for (idx, label) in labels.iter().enumerate() {
        append_menu_text(sub, MF_STRING, (FC_CMD_VIEW_FIRST + idx as u32) as usize, label);
    }
    let active_view = u32::from(ctx.view_mode_idx.min(7));
    unsafe {
        CheckMenuRadioItem(
            sub,
            FC_CMD_VIEW_FIRST,
            FC_CMD_VIEW_LAST,
            FC_CMD_VIEW_FIRST + active_view,
            MF_BYCOMMAND,
        );
        AppendMenuW(sub, MF_SEPARATOR, 0, null());
    }
    let (ext_lbl, hid_lbl, cmp_lbl) = if zh {
        ("文件扩展名", "隐藏的项目", "紧凑视图")
    } else {
        ("File name extensions", "Hidden items", "Compact view")
    };
    append_menu_text(
        sub,
        MF_STRING | if ctx.show_extensions { MF_CHECKED } else { MF_UNCHECKED },
        FC_CMD_TOGGLE_EXT as usize,
        ext_lbl,
    );
    append_menu_text(
        sub,
        MF_STRING | if ctx.show_hidden { MF_CHECKED } else { MF_UNCHECKED },
        FC_CMD_TOGGLE_HIDDEN as usize,
        hid_lbl,
    );
    append_menu_text(
        sub,
        MF_STRING | if ctx.compact_view { MF_CHECKED } else { MF_UNCHECKED },
        FC_CMD_TOGGLE_COMPACT as usize,
        cmp_lbl,
    );
    sub
}

fn build_sort_submenu(ctx: &NativeFolderMenuContext) -> HMENU {
    let sub = unsafe { CreatePopupMenu() };
    if sub.is_null() {
        return null_mut();
    }
    let zh = ctx.lang_zh;
    let cols: [&str; 4] = if zh {
        ["名称", "修改日期", "类型", "大小"]
    } else {
        ["Name", "Date modified", "Type", "Size"]
    };
    for (idx, label) in cols.iter().enumerate() {
        append_menu_text(sub, MF_STRING, (FC_CMD_SORT_FIRST + idx as u32) as usize, label);
    }
    let active_col = u32::from(ctx.sort_col.min(3));
    unsafe {
        CheckMenuRadioItem(
            sub,
            FC_CMD_SORT_FIRST,
            FC_CMD_SORT_LAST,
            FC_CMD_SORT_FIRST + active_col,
            MF_BYCOMMAND,
        );
        AppendMenuW(sub, MF_SEPARATOR, 0, null());
    }
    let (asc_lbl, desc_lbl) = if zh {
        ("递增", "递减")
    } else {
        ("Ascending", "Descending")
    };
    append_menu_text(sub, MF_STRING, FC_CMD_SORT_ASC as usize, asc_lbl);
    append_menu_text(sub, MF_STRING, FC_CMD_SORT_DESC as usize, desc_lbl);
    let dir_id = if ctx.sort_asc { FC_CMD_SORT_ASC } else { FC_CMD_SORT_DESC };
    unsafe {
        CheckMenuRadioItem(sub, FC_CMD_SORT_ASC, FC_CMD_SORT_DESC, dir_id, MF_BYCOMMAND);
    }
    sub
}

fn build_group_submenu(ctx: &NativeFolderMenuContext) -> HMENU {
    let sub = unsafe { CreatePopupMenu() };
    if sub.is_null() {
        return null_mut();
    }
    let labels: [&str; 5] = if ctx.lang_zh {
        ["(无)", "名称", "修改日期", "类型", "大小"]
    } else {
        ["(None)", "Name", "Date modified", "Type", "Size"]
    };
    for (idx, label) in labels.iter().enumerate() {
        append_menu_text(sub, MF_STRING, (FC_CMD_GROUP_FIRST + idx as u32) as usize, label);
    }
    let active = u32::from(ctx.group_by.min(4));
    unsafe {
        CheckMenuRadioItem(
            sub,
            FC_CMD_GROUP_FIRST,
            FC_CMD_GROUP_LAST,
            FC_CMD_GROUP_FIRST + active,
            MF_BYCOMMAND,
        );
    }
    sub
}

fn inject_folder_background_items(
    hmenu: HMENU,
    ctx: &NativeFolderMenuContext,
    injected: &mut Vec<HMENU>,
) {
    let zh = ctx.lang_zh;
    let mut pos = 0_u32;

    let view_sub = build_view_submenu(ctx, false);
    if !view_sub.is_null() {
        injected.push(view_sub);
        insert_menu_text(
            hmenu,
            pos,
            MF_POPUP,
            view_sub as usize,
            if zh { "查看" } else { "View" },
        );
        pos += 1;
    }

    let sort_sub = build_sort_submenu(ctx);
    if !sort_sub.is_null() {
        injected.push(sort_sub);
        insert_menu_text(
            hmenu,
            pos,
            MF_POPUP,
            sort_sub as usize,
            if zh { "排序方式" } else { "Sort by" },
        );
        pos += 1;
    }

    let group_sub = build_group_submenu(ctx);
    if !group_sub.is_null() {
        injected.push(group_sub);
        insert_menu_text(
            hmenu,
            pos,
            MF_POPUP,
            group_sub as usize,
            if zh { "分组依据" } else { "Group by" },
        );
        pos += 1;
    }

    insert_menu_text(
        hmenu,
        pos,
        MF_STRING,
        FC_CMD_REFRESH as usize,
        if zh { "刷新" } else { "Refresh" },
    );
    pos += 1;

    insert_menu_separator(hmenu, pos);
    pos += 1;

    let paste_flags = MF_STRING | if ctx.can_paste { MF_ENABLED } else { MF_GRAYED };
    insert_menu_text(
        hmenu,
        pos,
        paste_flags,
        FC_CMD_PASTE as usize,
        if zh { "粘贴" } else { "Paste" },
    );
    pos += 1;

    let undo_text = match &ctx.undo_label {
        Some(lbl) if !lbl.is_empty() => {
            if zh {
                format!("撤销 {lbl}")
            } else {
                format!("Undo {lbl}")
            }
        }
        _ => if zh { "撤销" } else { "Undo" }.to_owned(),
    };
    let undo_flags = MF_STRING | if ctx.undo_label.is_some() { MF_ENABLED } else { MF_GRAYED };
    insert_menu_text(hmenu, pos, undo_flags, FC_CMD_UNDO as usize, &undo_text);
    pos += 1;

    if let Some(redo_lbl) = &ctx.redo_label {
        let redo_text = if redo_lbl.is_empty() {
            if zh { "重做" } else { "Redo" }.to_owned()
        } else if zh {
            format!("重做 {redo_lbl}")
        } else {
            format!("Redo {redo_lbl}")
        };
        insert_menu_text(hmenu, pos, MF_STRING | MF_ENABLED, FC_CMD_REDO as usize, &redo_text);
        pos += 1;
    }

    insert_menu_separator(hmenu, pos);
}

fn decode_fc_command(cmd_id: u32) -> Option<NativeMenuFcCommand> {
    match cmd_id {
        FC_CMD_VIEW_FIRST..=FC_CMD_VIEW_LAST => {
            Some(NativeMenuFcCommand::SetViewMode((cmd_id - FC_CMD_VIEW_FIRST) as u8))
        }
        FC_CMD_TOGGLE_EXT => Some(NativeMenuFcCommand::ToggleExtensions),
        FC_CMD_TOGGLE_HIDDEN => Some(NativeMenuFcCommand::ToggleHidden),
        FC_CMD_TOGGLE_COMPACT => Some(NativeMenuFcCommand::ToggleCompact),
        FC_CMD_SORT_FIRST..=FC_CMD_SORT_LAST => {
            Some(NativeMenuFcCommand::SetSortCol((cmd_id - FC_CMD_SORT_FIRST) as u8))
        }
        FC_CMD_SORT_ASC => Some(NativeMenuFcCommand::SetSortAsc(true)),
        FC_CMD_SORT_DESC => Some(NativeMenuFcCommand::SetSortAsc(false)),
        FC_CMD_GROUP_FIRST..=FC_CMD_GROUP_LAST => {
            Some(NativeMenuFcCommand::SetGroupBy((cmd_id - FC_CMD_GROUP_FIRST) as u8))
        }
        FC_CMD_REFRESH => Some(NativeMenuFcCommand::Refresh),
        FC_CMD_PASTE => Some(NativeMenuFcCommand::Paste),
        FC_CMD_UNDO => Some(NativeMenuFcCommand::Undo),
        FC_CMD_REDO => Some(NativeMenuFcCommand::Redo),
        FC_CMD_SYS_PROPERTIES => Some(NativeMenuFcCommand::OpenSystemProperties),
        _ => None,
    }
}

fn resolve_popup_point(screen_pos: Option<(i32, i32)>) -> POINT {
    if let Some((x, y)) = screen_pos {
        POINT { x, y }
    } else {
        let mut p = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut p);
        }
        p
    }
}

fn resolve_live_owner(owner: HWND) -> HWND {
    if !owner.is_null() {
        return owner;
    }
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_null() {
        fg
    } else {
        unsafe { GetDesktopWindow() }
    }
}

fn pump_sta_messages_briefly(max_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    let idle_grace = Duration::from_millis(32);
    let mut last_activity = Instant::now();
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while Instant::now() < deadline {
        let mut processed = false;
        while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            processed = true;
            last_activity = Instant::now();
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !processed {
            if last_activity.elapsed() >= idle_grace {
                break;
            }
            std::thread::sleep(Duration::from_millis(6));
        }
    }
}

fn show_this_pc_background_menu(
    helper: &HelperHwndGuard,
    screen_pos: Option<(i32, i32)>,
    ctx: &NativeFolderMenuContext,
) -> NativeContextMenuOutcome {
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return NativeContextMenuOutcome::Error("CreatePopupMenu failed".to_owned());
    }
    let menu_guard = HMenuGuard(hmenu);
    let zh = ctx.lang_zh;

    let view_sub = build_view_submenu(ctx, true);
    if !view_sub.is_null() {
        append_menu_text(
            menu_guard.0,
            MF_POPUP,
            view_sub as usize,
            if zh { "查看" } else { "View" },
        );
    }
    let sort_sub = build_sort_submenu(ctx);
    if !sort_sub.is_null() {
        append_menu_text(
            menu_guard.0,
            MF_POPUP,
            sort_sub as usize,
            if zh { "排序方式" } else { "Sort by" },
        );
    }
    let group_sub = build_group_submenu(ctx);
    if !group_sub.is_null() {
        append_menu_text(
            menu_guard.0,
            MF_POPUP,
            group_sub as usize,
            if zh { "分组依据" } else { "Group by" },
        );
    }
    append_menu_text(
        menu_guard.0,
        MF_STRING,
        FC_CMD_REFRESH as usize,
        if zh { "刷新" } else { "Refresh" },
    );
    unsafe {
        AppendMenuW(menu_guard.0, MF_SEPARATOR, 0, null());
    }
    append_menu_text(
        menu_guard.0,
        MF_STRING,
        FC_CMD_SYS_PROPERTIES as usize,
        if zh { "属性" } else { "Properties" },
    );

    let pt = resolve_popup_point(screen_pos);
    unsafe {
        SetForegroundWindow(helper.0);
    }
    let chosen = unsafe {
        TrackPopupMenuEx(
            menu_guard.0,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            helper.0,
            null(),
        )
    };
    unsafe {
        PostMessageW(helper.0, WM_NULL, 0, 0);
    }
    if chosen <= 0 {
        return NativeContextMenuOutcome::Dismissed;
    }
    match decode_fc_command(chosen as u32) {
        Some(cmd) => NativeContextMenuOutcome::FcCommand(cmd),
        None => NativeContextMenuOutcome::Dismissed,
    }
}

/// Detects whether the current Windows user environment uses the classic full context menu:
/// - Windows 10 (`build < 22000`), OR
/// - Windows 11 with the standard classic-menu override key
///   `HKCU\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32` (`""` = `""`).
#[must_use]
pub(crate) fn detect_windows_classic_context_menu() -> bool {
    if let Some(key) = open_readonly(
        HKEY_CURRENT_USER,
        r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32",
    ) && let Some(val) = read_reg_sz(&key, "")
        && val.trim().is_empty()
    {
        return true;
    }

    if let Some(nt) = open_readonly(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
    ) && let Some(build_str) = read_reg_sz(&nt, "CurrentBuildNumber")
        && let Ok(build) = build_str.trim().parse::<u32>()
        && build > 0
        && build < 22000
    {
        return true;
    }

    false
}

/// Displays the authentic Windows Shell native context menu at `screen_pos` (or current cursor)
/// on a dedicated STA thread so the caller's UI/wgpu thread is never polluted by Shell COM extensions.
pub(crate) fn show_native_context_menu(
    owner_hwnd: usize,
    screen_pos: Option<(i32, i32)>,
    target: &NativeContextMenuTarget,
    extended_verbs: bool,
) -> NativeContextMenuOutcome {
    let target_cloned = target.clone();
    let handle = std::thread::Builder::new()
        .name("fc-native-ctxmenu".to_owned())
        .spawn(move || {
            show_native_context_menu_sta(owner_hwnd, screen_pos, &target_cloned, extended_verbs)
        });
    match handle {
        Ok(jh) => match jh.join() {
            Ok(outcome) => outcome,
            Err(_) => NativeContextMenuOutcome::Error(
                "Native context menu worker terminated unexpectedly".to_owned(),
            ),
        },
        Err(e) => NativeContextMenuOutcome::Error(format!(
            "Failed to spawn native context menu STA thread: {e}"
        )),
    }
}

fn show_native_context_menu_sta(
    owner_hwnd: usize,
    screen_pos: Option<(i32, i32)>,
    target: &NativeContextMenuTarget,
    extended_verbs: bool,
) -> NativeContextMenuOutcome {
    let _sta = ComStaGuard::enter();
    let owner = owner_hwnd as HWND;
    // Capture a live owner HWND BEFORE creating the ephemeral helper window so asynchronous
    // `SubCommands` / `IExplorerCommand` handlers never receive a soon-to-be-destroyed HWND.
    let live_owner = resolve_live_owner(owner);
    let helper = match create_helper_window(owner) {
        Ok(h) => h,
        Err(e) => return NativeContextMenuOutcome::Error(e),
    };

    if let NativeContextMenuTarget::ThisPcBackground { ctx } = target {
        return show_this_pc_background_menu(&helper, screen_pos, ctx);
    }

    let cm = match target {
        NativeContextMenuTarget::FolderBackground { dir, .. } => {
            bind_context_menu_for_background(dir, helper.0)
        }
        NativeContextMenuTarget::Items(paths) => bind_context_menu_for_items(paths, helper.0),
        NativeContextMenuTarget::ThisPcBackground { .. } => {
            return NativeContextMenuOutcome::Dismissed;
        }
    };
    let cm = match cm {
        Ok(c) => c,
        Err(e) => return NativeContextMenuOutcome::Error(e),
    };

    let cm2 = unsafe { cm.query_interface(&IID_ICONTEXTMENU2) };
    let cm3 = unsafe { cm.query_interface(&IID_ICONTEXTMENU3) };

    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return NativeContextMenuOutcome::Error("CreatePopupMenu failed".to_owned());
    }
    let menu_guard = HMenuGuard(hmenu);

    let mut flags = CMF_NORMAL | CMF_EXPLORE;
    if extended_verbs {
        flags |= CMF_EXTENDEDVERBS;
    }
    let cm_vtbl = unsafe { *(cm.as_ptr() as *const *const IContextMenuVtbl) };
    let hr = unsafe {
        ((*cm_vtbl).query_context_menu)(
            cm.as_ptr(),
            menu_guard.0,
            0,
            CMD_ID_FIRST,
            CMD_ID_LAST,
            flags,
        )
    };
    if hr < 0 {
        return NativeContextMenuOutcome::Error(format!(
            "QueryContextMenu failed (hr=0x{:08X})",
            hr as u32
        ));
    }

    let mut injected_menus = Vec::new();
    if let NativeContextMenuTarget::FolderBackground { ctx, .. } = target {
        inject_folder_background_items(menu_guard.0, ctx, &mut injected_menus);
    }

    let pt = resolve_popup_point(screen_pos);

    ACTIVE_HANDLERS.with(|cell| {
        *cell.borrow_mut() = Some(ActiveMenuHandlers {
            cm2: cm2.as_ref().map_or(null_mut(), ComPtr::as_ptr),
            cm3: cm3.as_ref().map_or(null_mut(), ComPtr::as_ptr),
            injected_menus,
        });
    });
    let _active_guard = ActiveHandlerGuard;

    unsafe {
        SetForegroundWindow(helper.0);
    }
    let chosen = unsafe {
        TrackPopupMenuEx(
            menu_guard.0,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            helper.0,
            null(),
        )
    };
    unsafe {
        PostMessageW(helper.0, WM_NULL, 0, 0);
    }

    if chosen <= 0 {
        return NativeContextMenuOutcome::Dismissed;
    }
    let chosen_id = chosen as u32;
    if chosen_id >= FC_CMD_BASE {
        return match decode_fc_command(chosen_id) {
            Some(cmd) => NativeContextMenuOutcome::FcCommand(cmd),
            None => NativeContextMenuOutcome::Dismissed,
        };
    }

    let cmd_offset = chosen_id.saturating_sub(CMD_ID_FIRST);
    let verb = query_command_verb(&cm, cmd_offset);

    if let Some(intercepted) = try_intercept_shell_verb(target, verb.as_deref()) {
        return intercepted;
    }

    invoke_shell_command(&cm, cm_vtbl, target, cmd_offset, live_owner, pt)
}

fn try_intercept_shell_verb(
    target: &NativeContextMenuTarget,
    verb: Option<&str>,
) -> Option<NativeContextMenuOutcome> {
    let verb = verb?;
    match target {
        NativeContextMenuTarget::Items(paths)
            if paths.len() == 1
                && paths[0].is_dir()
                && (verb.eq_ignore_ascii_case("open") || verb.eq_ignore_ascii_case("explore")) =>
        {
            Some(NativeContextMenuOutcome::InterceptedOpen(paths[0].clone()))
        }
        NativeContextMenuTarget::FolderBackground { .. } if verb.eq_ignore_ascii_case("paste") => {
            Some(NativeContextMenuOutcome::FcCommand(NativeMenuFcCommand::Paste))
        }
        _ => None,
    }
}

fn invoke_shell_command(
    cm: &ComPtr,
    cm_vtbl: *const IContextMenuVtbl,
    target: &NativeContextMenuTarget,
    cmd_offset: u32,
    live_owner: HWND,
    pt: POINT,
) -> NativeContextMenuOutcome {
    let verb_id_a = (cmd_offset as usize) as PCSTR;
    let verb_id_w = (cmd_offset as usize) as PCWSTR;
    let working_dir: Option<Vec<u16>> = match target {
        NativeContextMenuTarget::FolderBackground { dir, .. } => {
            Some(to_wide_z(&sanitize_shell_path(dir)))
        }
        NativeContextMenuTarget::Items(ps) => ps
            .first()
            .and_then(|p| p.parent())
            .map(|p| to_wide_z(&sanitize_shell_path(p))),
        NativeContextMenuTarget::ThisPcBackground { .. } => None,
    };
    let dir_w = working_dir.as_ref().map_or(null(), |v| v.as_ptr());

    let ici = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE_FLAG | CMIC_MASK_PTINVOKE,
        hwnd: live_owner,
        lpVerb: verb_id_a,
        lpVerbW: verb_id_w,
        lpDirectoryW: dir_w,
        nShow: SW_SHOWNORMAL,
        ptInvoke: pt,
        ..Default::default()
    };

    let inv_hr = unsafe { ((*cm_vtbl).invoke_command)(cm.as_ptr(), &ici) };
    if inv_hr < 0 {
        return NativeContextMenuOutcome::Error(format!(
            "InvokeCommand failed (hr=0x{:08X})",
            inv_hr as u32
        ));
    }
    // Pump pending STA messages briefly before `CoUninitialize` so async `SubCommands` /
    // `IExplorerCommand` handlers complete dispatching cleanly.
    pump_sta_messages_briefly(80);
    NativeContextMenuOutcome::InvokedCommand
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{decode_fc_command, sanitize_shell_path, FC_CMD_PASTE, FC_CMD_REFRESH, FC_CMD_SYS_PROPERTIES};
    use crate::NativeMenuFcCommand;

    #[test]
    fn sanitize_shell_path_handles_drive_roots_verbatim_and_trailing_dots() {
        assert_eq!(sanitize_shell_path(Path::new(r"F:\.")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new(r"F:\\.")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new(r"F:\\")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new("F:/")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new("F:")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new(r"\\?\F:\\")), r"F:\");
        assert_eq!(sanitize_shell_path(Path::new(r"F:\Foo\.")), r"F:\Foo");
        assert_eq!(sanitize_shell_path(Path::new(r"F:\Foo\\")), r"F:\Foo");
        assert_eq!(sanitize_shell_path(Path::new(r"\\?\UNC\nas\share\")), r"\\nas\share");
    }

    #[test]
    fn decode_fc_command_maps_reserved_ids() {
        assert_eq!(decode_fc_command(FC_CMD_REFRESH), Some(NativeMenuFcCommand::Refresh));
        assert_eq!(decode_fc_command(FC_CMD_PASTE), Some(NativeMenuFcCommand::Paste));
        assert_eq!(
            decode_fc_command(FC_CMD_SYS_PROPERTIES),
            Some(NativeMenuFcCommand::OpenSystemProperties)
        );
        assert_eq!(decode_fc_command(1), None);
    }
}

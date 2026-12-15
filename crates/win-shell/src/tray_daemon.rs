//! Pure Win32 lightweight background tray daemon (`--tray-daemon`) and optional L2 Explorer
//! window interceptor (`SetWinEventHook(EVENT_OBJECT_SHOW)` on `CabinetWClass` + COM `IShellWindows`).
//!
//! Runs with zero GPU/wgpu/UI framework initialization (~4–8 MB RAM, 0 MB VRAM, 0% idle CPU).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, S_OK, WPARAM,
};
use windows_sys::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};
use windows_sys::Win32::UI::Accessibility::{
    HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    ExtractIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    SHCreateItemFromIDList, SHGetIDListFromObject, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HICON, IDI_APPLICATION,
    IsWindow, KillTimer, LoadIconW, MF_CHECKED, MF_DEFAULT, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetMenuDefaultItem, SetTimer, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};
use windows_sys::core::{GUID, HRESULT, PWSTR};

use super::win::{ComObj, ComStaGuard, SIGDN_FILESYSPATH, read_wide_z_path, to_wide_z};
use crate::{TrayDaemonConfig, TrayDaemonEvent, TrayDaemonStatus};

const DAEMON_MUTEX_NAME: &str = "Local\\FileCraftTrayDaemonRunning";
const DAEMON_WINDOW_CLASS: &str = "FileCraftTrayDaemonMsgWnd";

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_DAEMON_SHUTDOWN: u32 = WM_APP + 2;
const WM_DAEMON_RELOAD_CONFIG: u32 = WM_APP + 3;
const WM_DAEMON_BYPASS_EXPLORER: u32 = WM_APP + 4;
const WM_DAEMON_TOGGLE_PAUSE: u32 = WM_APP + 5;
const WM_DAEMON_INSPECT_EXPLORER: u32 = WM_APP + 6;

const HOTKEY_ID_QUICK_PASTE: i32 = 0x4643;
const TIMER_INSPECT_ID: usize = 0x4644;
const TRAY_ICON_UID: u32 = 1;

const EVENT_OBJECT_SHOW: u32 = 0x8002;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const OBJID_WINDOW: i32 = 0;
const CHILDID_SELF: i32 = 0;

const MENU_OPEN_MAIN: u32 = 1001;
const MENU_QUICK_PASTE: u32 = 1002;
const MENU_TOGGLE_CLIP_MONITOR: u32 = 1003;
const MENU_TOGGLE_INTERCEPT: u32 = 1004;
const MENU_TOGGLE_AUTOSTART: u32 = 1005;
const MENU_OPEN_SETTINGS: u32 = 1006;
const MENU_EXIT_DAEMON: u32 = 1007;
const MENU_OPEN_CLASH: u32 = 1010;
const MENU_CLASH_MODE_RULE: u32 = 1011;
const MENU_CLASH_MODE_GLOBAL: u32 = 1012;
const MENU_CLASH_MODE_DIRECT: u32 = 1013;
const MENU_CLASH_SYS_PROXY: u32 = 1014;
const MENU_CLASH_TUN: u32 = 1015;

const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9ba05972_f6a8_11cf_a442_00a0c90a8f39);
const IID_I_SHELL_WINDOWS: GUID = GUID::from_u128(0x85cb6900_4d95_11cf_960c_0080c7f4ee85);
const IID_I_ENUM_VARIANT: GUID = GUID::from_u128(0x00020404_0000_0000_c000_000000000046);
const IID_I_SERVICE_PROVIDER: GUID = GUID::from_u128(0x6d5140c1_7436_11ce_8034_00aa006009fa);
const SID_S_TOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4c96be40_915c_11cf_99d3_00aa004ae837);
const IID_I_SHELL_BROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);
const IID_I_FOLDER_VIEW: GUID = GUID::from_u128(0xcde725b0_ccc9_4519_917e_325d72fab4ce);
const IID_I_SHELL_ITEM_ARRAY: GUID = GUID::from_u128(0xb63ea76d_1f85_456f_a19c_48159efa858b);
const IID_I_SHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_I_UNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const SVGIO_SELECTION: u32 = 0x1;
const VT_DISPATCH: u16 = 9;

static ACTIVE_DAEMON_HWND: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct RawVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    data: [usize; 2],
}

struct PendingExplorerInspect {
    hwnd: usize,
    attempts: u8,
}

enum ExplorerInspectResult {
    NotReady,
    VirtualNamespace,
    FileSystem {
        folder: PathBuf,
        selected_file: Option<PathBuf>,
    },
}

struct DaemonRuntime {
    hwnd: HWND,
    config: TrayDaemonConfig,
    handler: Box<dyn FnMut(TrayDaemonEvent) -> Option<TrayDaemonConfig>>,
    win_event_hook: HWINEVENTHOOK,
    clipboard_listening: bool,
    hotkey_registered: bool,
    bypass_until: Option<Instant>,
    pending_inspects: Vec<PendingExplorerInspect>,
    handled_hwnds: Vec<(usize, Instant)>,
    timer_active: bool,
}

thread_local! {
    static DAEMON_STATE: RefCell<Option<DaemonRuntime>> = const { RefCell::new(None) };
}

struct DaemonMutexGuard(HANDLE);

impl Drop for DaemonMutexGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the single-instance kernel mutex handle created in `run_tray_daemon`.
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct TrayIconGuard {
    hwnd: HWND,
    icon: HICON,
    owns_icon: bool,
    added: bool,
}

impl Drop for TrayIconGuard {
    fn drop(&mut self) {
        if self.added {
            let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_ICON_UID;
            // SAFETY: Removes the tray icon previously added for `(hwnd, TRAY_ICON_UID)`.
            unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        }
        if self.owns_icon && !self.icon.is_null() {
            // SAFETY: Destroys icon handle extracted via `ExtractIconW`.
            unsafe { DestroyIcon(self.icon) };
        }
    }
}

fn find_daemon_hwnd() -> HWND {
    let cls = to_wide_z(DAEMON_WINDOW_CLASS);
    // SAFETY: `cls` is NUL-terminated UTF-16.
    unsafe { FindWindowW(cls.as_ptr(), null()) }
}

/// Returns `true` when the lightweight FileCraft `--tray-daemon` is currently running.
pub(super) fn is_tray_daemon_running() -> bool {
    !find_daemon_hwnd().is_null()
}

/// Queries live status (running flag, PID, resident working set bytes) of `--tray-daemon`.
pub(super) fn query_tray_daemon_status() -> TrayDaemonStatus {
    let hwnd = find_daemon_hwnd();
    if hwnd.is_null() {
        return TrayDaemonStatus::default();
    }
    let mut pid = 0_u32;
    // SAFETY: `hwnd` is a live window handle; `pid` is writable stack memory.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let working_set_bytes = query_process_working_set(pid);
    TrayDaemonStatus {
        running: true,
        pid,
        working_set_bytes,
    }
}

fn query_process_working_set(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }
    // SAFETY: Opens target daemon process strictly for read-only memory counter query.
    let proc_h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if proc_h.is_null() {
        return 0;
    }
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `proc_h` is valid and `pmc` is initialized with its exact byte size.
    let ok = unsafe { K32GetProcessMemoryInfo(proc_h, &mut pmc, pmc.cb) };
    // SAFETY: Closes opened process handle.
    unsafe { CloseHandle(proc_h) };
    if ok != 0 {
        pmc.WorkingSetSize as u64
    } else {
        0
    }
}

fn post_daemon_message(msg: u32) -> bool {
    let hwnd = find_daemon_hwnd();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: Asynchronous Win32 message post to the running daemon message window.
    unsafe { PostMessageW(hwnd, msg, 0, 0) != 0 }
}

/// Requests the running `--tray-daemon` to shut down gracefully (releases tray icon & hooks).
pub(super) fn signal_tray_daemon_shutdown() -> bool {
    post_daemon_message(WM_DAEMON_SHUTDOWN)
}

/// Notifies the running `--tray-daemon` to reload configuration from disk.
pub(super) fn signal_tray_daemon_reload() -> bool {
    post_daemon_message(WM_DAEMON_RELOAD_CONFIG)
}

/// Grants a short anti-loop bypass window so FileCraft's explicit "Open in Windows Explorer"
/// is never intercepted back into FileCraft by L2.
pub(super) fn signal_tray_daemon_bypass_explorer_once() -> bool {
    post_daemon_message(WM_DAEMON_BYPASS_EXPLORER)
}

/// Toggles clipboard monitoring pause state inside the running `--tray-daemon`.
pub(super) fn signal_tray_daemon_toggle_clipboard_pause() -> bool {
    post_daemon_message(WM_DAEMON_TOGGLE_PAUSE)
}

fn shift_key_held() -> bool {
    // SAFETY: Read-only Win32 async key state query for Shift escape hatch.
    unsafe { GetAsyncKeyState(i32::from(VK_SHIFT)) < 0 }
}

fn is_cabinet_window(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0_u16; 64];
    // SAFETY: `buf` is a writable UTF-16 buffer of length 64.
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    cls == "CabinetWClass"
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_OBJECT_SHOW || id_object != OBJID_WINDOW || id_child != CHILDID_SELF {
        return;
    }
    if !is_cabinet_window(hwnd) || shift_key_held() {
        return;
    }
    let daemon_raw = ACTIVE_DAEMON_HWND.load(Ordering::Acquire);
    if daemon_raw != 0 {
        // SAFETY: Posts non-blocking inspection request to the daemon's STA message loop.
        unsafe {
            PostMessageW(
                daemon_raw as HWND,
                WM_DAEMON_INSPECT_EXPLORER,
                hwnd as usize,
                0,
            );
        }
    }
}

fn apply_runtime_hooks(rt: &mut DaemonRuntime) {
    let want_clip = rt.config.clipboard_enabled;
    if want_clip && !rt.clipboard_listening {
        // SAFETY: Registers `rt.hwnd` for OS clipboard format change notifications.
        if unsafe { AddClipboardFormatListener(rt.hwnd) } != 0 {
            rt.clipboard_listening = true;
        }
    } else if !want_clip && rt.clipboard_listening {
        // SAFETY: Unregisters clipboard listener previously added for `rt.hwnd`.
        unsafe { RemoveClipboardFormatListener(rt.hwnd) };
        rt.clipboard_listening = false;
    }

    if want_clip && !rt.hotkey_registered {
        // SAFETY: Registers global `Alt+V` hotkey on `rt.hwnd`.
        if unsafe { RegisterHotKey(rt.hwnd, HOTKEY_ID_QUICK_PASTE, MOD_ALT | MOD_NOREPEAT, b'V' as u32) } != 0 {
            rt.hotkey_registered = true;
        }
    } else if !want_clip && rt.hotkey_registered {
        // SAFETY: Unregisters previously registered global hotkey.
        unsafe { UnregisterHotKey(rt.hwnd, HOTKEY_ID_QUICK_PASTE) };
        rt.hotkey_registered = false;
    }

    let want_intercept = rt.config.intercept_show_in_folder;
    if want_intercept && rt.win_event_hook.is_null() {
        // SAFETY: Out-of-context WinEvent hook only observing `EVENT_OBJECT_SHOW` on `CabinetWClass`.
        rt.win_event_hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                null_mut(),
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
    } else if !want_intercept && !rt.win_event_hook.is_null() {
        // SAFETY: Releases active WinEvent hook.
        unsafe { UnhookWinEvent(rt.win_event_hook) };
        rt.win_event_hook = null_mut();
    }
}

fn teardown_runtime_hooks(rt: &mut DaemonRuntime) {
    if rt.timer_active {
        // SAFETY: Cancels active inspection timer.
        unsafe { KillTimer(rt.hwnd, TIMER_INSPECT_ID) };
        rt.timer_active = false;
    }
    if !rt.win_event_hook.is_null() {
        // SAFETY: Releases active WinEvent hook.
        unsafe { UnhookWinEvent(rt.win_event_hook) };
        rt.win_event_hook = null_mut();
    }
    if rt.hotkey_registered {
        // SAFETY: Unregisters global `Alt+V` hotkey.
        unsafe { UnregisterHotKey(rt.hwnd, HOTKEY_ID_QUICK_PASTE) };
        rt.hotkey_registered = false;
    }
    if rt.clipboard_listening {
        // SAFETY: Removes clipboard format listener.
        unsafe { RemoveClipboardFormatListener(rt.hwnd) };
        rt.clipboard_listening = false;
    }
}

fn emit_event(rt: &mut DaemonRuntime, event: TrayDaemonEvent) {
    if let Some(updated_cfg) = (rt.handler)(event) {
        rt.config = updated_cfg;
        apply_runtime_hooks(rt);
    }
}

fn show_tray_context_menu(rt: &mut DaemonRuntime) {
    // Refresh live Clash/settings state right before rendering popup so checkmarks are never stale.
    emit_event(rt, TrayDaemonEvent::ReloadConfig);

    // SAFETY: Creates a native Win32 popup menu destroyed before returning.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let zh = rt.config.lang_zh;
    let append = |flags: u32, id: u32, text: &str| {
        let wide = to_wide_z(text);
        // SAFETY: `menu` is valid and `wide` is NUL-terminated.
        unsafe { AppendMenuW(menu, flags, id as usize, wide.as_ptr()) };
    };
    let check_flag = |on: bool| MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED };

    append(
        MF_STRING | MF_DEFAULT,
        MENU_OPEN_MAIN,
        if zh { "打开 FileCraft" } else { "Open FileCraft" },
    );
    append(
        MF_STRING,
        MENU_QUICK_PASTE,
        if zh { "剪贴板\tAlt+V" } else { "Clipboard\tAlt+V" },
    );
    // SAFETY: Appends menu separator.
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, null()) };

    if rt.config.clash_enabled {
        // SAFETY: Submenu ownership transfers to `menu` once attached via `MF_POPUP`.
        let mode_sub = unsafe { CreatePopupMenu() };
        if !mode_sub.is_null() {
            let append_sub = |flags: u32, id: u32, text: &str| {
                let wide = to_wide_z(text);
                // SAFETY: `mode_sub` is valid and `wide` is NUL-terminated.
                unsafe { AppendMenuW(mode_sub, flags, id as usize, wide.as_ptr()) };
            };
            append_sub(
                check_flag(rt.config.clash_mode == 0),
                MENU_CLASH_MODE_RULE,
                if zh { "规则模式" } else { "Rule" },
            );
            append_sub(
                check_flag(rt.config.clash_mode == 1),
                MENU_CLASH_MODE_GLOBAL,
                if zh { "全局代理" } else { "Global" },
            );
            append_sub(
                check_flag(rt.config.clash_mode == 2),
                MENU_CLASH_MODE_DIRECT,
                if zh { "直连模式" } else { "Direct" },
            );
            let sub_lbl = to_wide_z(if zh { "代理模式" } else { "Proxy Mode" });
            // SAFETY: Attaches `mode_sub` to `menu`; destroyed automatically by `DestroyMenu(menu)`.
            unsafe { AppendMenuW(menu, MF_POPUP, mode_sub as usize, sub_lbl.as_ptr()) };
        }
        append(
            check_flag(rt.config.clash_system_proxy),
            MENU_CLASH_SYS_PROXY,
            if zh { "系统代理" } else { "System Proxy" },
        );
        append(
            check_flag(rt.config.clash_tun),
            MENU_CLASH_TUN,
            if zh { "TUN 模式" } else { "TUN Mode" },
        );
        append(
            MF_STRING,
            MENU_OPEN_CLASH,
            if zh { "打开网络代理" } else { "Open Network Proxy" },
        );
        // SAFETY: Appends menu separator.
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, null()) };
    }

    append(
        check_flag(rt.config.clipboard_enabled && !rt.config.clipboard_paused),
        MENU_TOGGLE_CLIP_MONITOR,
        if zh { "剪贴板监听" } else { "Clipboard Monitoring" },
    );
    append(
        check_flag(rt.config.intercept_show_in_folder),
        MENU_TOGGLE_INTERCEPT,
        if zh {
            "接管「在文件夹中显示」"
        } else {
            "Intercept \"Show in Folder\""
        },
    );
    append(
        check_flag(rt.config.autostart_enabled),
        MENU_TOGGLE_AUTOSTART,
        if zh { "开机启动" } else { "Start with Windows" },
    );
    // SAFETY: Appends menu separator.
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, null()) };

    append(
        MF_STRING,
        MENU_OPEN_SETTINGS,
        if zh { "设置..." } else { "Settings..." },
    );
    append(
        MF_STRING,
        MENU_EXIT_DAEMON,
        if zh { "退出" } else { "Exit" },
    );
    // SAFETY: Marks first item bold as the default double-click action.
    unsafe { SetMenuDefaultItem(menu, MENU_OPEN_MAIN, 0) };

    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: Queries cursor coordinates for popup placement.
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(rt.hwnd);
    }
    // SAFETY: Displays modal Win32 popup menu and returns the chosen command ID.
    let cmd = unsafe {
        TrackPopupMenuEx(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            rt.hwnd,
            null(),
        )
    } as u32;
    // SAFETY: Releases popup menu handle (and any attached `MF_POPUP` submenus).
    unsafe { DestroyMenu(menu) };

    match cmd {
        MENU_OPEN_MAIN => emit_event(rt, TrayDaemonEvent::OpenMainWindow),
        MENU_QUICK_PASTE => {
            emit_event(rt, TrayDaemonEvent::QuickPasteHotkey { target_hwnd: 0 });
        }
        MENU_OPEN_CLASH => emit_event(rt, TrayDaemonEvent::OpenClashWindow),
        MENU_CLASH_MODE_RULE => emit_event(rt, TrayDaemonEvent::SetClashMode(0)),
        MENU_CLASH_MODE_GLOBAL => emit_event(rt, TrayDaemonEvent::SetClashMode(1)),
        MENU_CLASH_MODE_DIRECT => emit_event(rt, TrayDaemonEvent::SetClashMode(2)),
        MENU_CLASH_SYS_PROXY => emit_event(rt, TrayDaemonEvent::ToggleClashSystemProxy),
        MENU_CLASH_TUN => emit_event(rt, TrayDaemonEvent::ToggleClashTun),
        MENU_TOGGLE_CLIP_MONITOR => {
            rt.config.clipboard_paused = !rt.config.clipboard_paused;
            emit_event(
                rt,
                TrayDaemonEvent::ToggleClipboardPause {
                    paused: rt.config.clipboard_paused,
                },
            );
        }
        MENU_TOGGLE_INTERCEPT => {
            rt.config.intercept_show_in_folder = !rt.config.intercept_show_in_folder;
            apply_runtime_hooks(rt);
            emit_event(
                rt,
                TrayDaemonEvent::ToggleInterceptShowInFolder {
                    enabled: rt.config.intercept_show_in_folder,
                },
            );
        }
        MENU_TOGGLE_AUTOSTART => {
            rt.config.autostart_enabled = !rt.config.autostart_enabled;
            emit_event(
                rt,
                TrayDaemonEvent::ToggleAutostart {
                    enabled: rt.config.autostart_enabled,
                },
            );
        }
        MENU_OPEN_SETTINGS => emit_event(rt, TrayDaemonEvent::OpenIntegrationSettings),
        MENU_EXIT_DAEMON => {
            // SAFETY: Initiates graceful daemon shutdown.
            unsafe { DestroyWindow(rt.hwnd) };
        }
        _ => {}
    }
}

fn queue_explorer_inspect(rt: &mut DaemonRuntime, target_hwnd: usize) {
    let now = Instant::now();
    if rt.bypass_until.is_some_and(|deadline| now < deadline) {
        return;
    }
    rt.handled_hwnds
        .retain(|(_, ts)| now.duration_since(*ts) < Duration::from_secs(3));
    if rt.handled_hwnds.iter().any(|(h, _)| *h == target_hwnd)
        || rt.pending_inspects.iter().any(|p| p.hwnd == target_hwnd)
    {
        return;
    }
    rt.pending_inspects.push(PendingExplorerInspect {
        hwnd: target_hwnd,
        attempts: 0,
    });
    if !rt.timer_active {
        // SAFETY: Starts 35 ms retry timer for newly created `CabinetWClass` windows.
        if unsafe { SetTimer(rt.hwnd, TIMER_INSPECT_ID, 35, None) } != 0 {
            rt.timer_active = true;
        }
    }
}

fn process_pending_explorer_inspects(rt: &mut DaemonRuntime) {
    let now = Instant::now();
    let bypassed = shift_key_held() || rt.bypass_until.is_some_and(|d| now < d);
    if bypassed || !rt.config.intercept_show_in_folder {
        rt.pending_inspects.clear();
        stop_inspect_timer(rt);
        return;
    }

    let mut remaining = Vec::new();
    let mut intercepted = Vec::new();
    for mut item in std::mem::take(&mut rt.pending_inspects) {
        let target = item.hwnd as HWND;
        // SAFETY: Validates that the Explorer window still exists.
        if unsafe { IsWindow(target) } == 0 {
            continue;
        }
        match inspect_explorer_window(target) {
            ExplorerInspectResult::FileSystem {
                folder,
                selected_file,
            } => {
                rt.handled_hwnds.push((item.hwnd, now));
                // SAFETY: Closes the intercepted native Explorer window cleanly.
                unsafe { PostMessageW(target, WM_CLOSE, 0, 0) };
                intercepted.push((folder, selected_file));
            }
            ExplorerInspectResult::VirtualNamespace => {
                rt.handled_hwnds.push((item.hwnd, now));
            }
            ExplorerInspectResult::NotReady => {
                item.attempts = item.attempts.saturating_add(1);
                if item.attempts < 7 {
                    remaining.push(item);
                }
            }
        }
    }
    rt.pending_inspects = remaining;
    if rt.pending_inspects.is_empty() {
        stop_inspect_timer(rt);
    }
    for (folder, selected_file) in intercepted {
        emit_event(
            rt,
            TrayDaemonEvent::InterceptedExplorer {
                folder,
                selected_file,
            },
        );
    }
}

fn stop_inspect_timer(rt: &mut DaemonRuntime) {
    if rt.timer_active {
        // SAFETY: Stops active retry timer when queue drains.
        unsafe { KillTimer(rt.hwnd, TIMER_INSPECT_ID) };
        rt.timer_active = false;
    }
}

fn shell_item_fs_path(item: &ComObj) -> Option<PathBuf> {
    // SAFETY: `IShellItem::GetDisplayName` is vtable slot 5 on valid `IShellItem` COM objects.
    unsafe {
        let get_display_name: unsafe extern "system" fn(*mut c_void, i32, *mut PWSTR) -> HRESULT =
            std::mem::transmute(item.vtable_entry(5));
        let mut pwstr: PWSTR = null_mut();
        if get_display_name(item.0, SIGDN_FILESYSPATH, &mut pwstr) < 0 || pwstr.is_null() {
            return None;
        }
        let path = read_wide_z_path(pwstr);
        CoTaskMemFree(pwstr.cast());
        path
    }
}

fn query_interface(obj: &ComObj, iid: &GUID) -> Option<ComObj> {
    let mut out: *mut c_void = null_mut();
    // SAFETY: `IUnknown::QueryInterface` is always vtable slot 0.
    let hr = unsafe {
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(obj.vtable_entry(0));
        qi(obj.0, iid, &mut out)
    };
    if hr >= 0 && !out.is_null() {
        Some(ComObj(out))
    } else {
        None
    }
}

fn extract_folder_view_paths(browser: &ComObj) -> ExplorerInspectResult {
    // SAFETY: `IShellBrowser::QueryActiveShellView` is vtable slot 15.
    let mut raw_view: *mut c_void = null_mut();
    let hr = unsafe {
        let qasv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(browser.vtable_entry(15));
        qasv(browser.0, &mut raw_view)
    };
    if hr < 0 || raw_view.is_null() {
        return ExplorerInspectResult::NotReady;
    }
    let view = ComObj(raw_view);
    let Some(fv) = query_interface(&view, &IID_I_FOLDER_VIEW) else {
        return ExplorerInspectResult::VirtualNamespace;
    };

    // 1. Extract current folder path via `IFolderView::GetFolder(&IID_IUnknown)` + `SHGetIDListFromObject`.
    let folder = extract_folder_path(&fv);
    let Some(folder_path) = folder else {
        return ExplorerInspectResult::VirtualNamespace;
    };

    // 2. Extract first selected item path (handles `explorer.exe /select,"<file>"`).
    let selected_file = extract_selected_file_path(&fv);
    ExplorerInspectResult::FileSystem {
        folder: folder_path,
        selected_file,
    }
}

fn extract_folder_path(fv: &ComObj) -> Option<PathBuf> {
    let mut raw_folder: *mut c_void = null_mut();
    // SAFETY: `IFolderView::GetFolder` is vtable slot 5.
    let hr = unsafe {
        let get_folder: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(fv.vtable_entry(5));
        get_folder(fv.0, &IID_I_UNKNOWN, &mut raw_folder)
    };
    if hr < 0 || raw_folder.is_null() {
        return None;
    }
    let folder_obj = ComObj(raw_folder);
    let mut pidl = null_mut();
    // SAFETY: Queries absolute PIDL from the folder COM object; freed via `CoTaskMemFree`.
    if unsafe { SHGetIDListFromObject(folder_obj.0.cast(), &mut pidl) } < 0 || pidl.is_null() {
        return None;
    }
    let mut raw_item: *mut c_void = null_mut();
    // SAFETY: Converts PIDL into an `IShellItem` so long & UNC paths resolve cleanly.
    let hr_item = unsafe { SHCreateItemFromIDList(pidl.cast_const(), &IID_I_SHELL_ITEM, &mut raw_item) };
    // SAFETY: Releases PIDL allocated by `SHGetIDListFromObject`.
    unsafe { CoTaskMemFree(pidl.cast()) };
    if hr_item < 0 || raw_item.is_null() {
        return None;
    }
    let item = ComObj(raw_item);
    shell_item_fs_path(&item)
}

fn extract_selected_file_path(fv: &ComObj) -> Option<PathBuf> {
    let mut raw_arr: *mut c_void = null_mut();
    // SAFETY: `IFolderView::Items` is vtable slot 8.
    let hr = unsafe {
        let items: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(fv.vtable_entry(8));
        items(fv.0, SVGIO_SELECTION, &IID_I_SHELL_ITEM_ARRAY, &mut raw_arr)
    };
    if hr < 0 || raw_arr.is_null() {
        return None;
    }
    let arr = ComObj(raw_arr);
    let mut count = 0_u32;
    // SAFETY: `IShellItemArray::GetCount` is slot 7; `GetItemAt` is slot 8.
    unsafe {
        let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(arr.vtable_entry(7));
        if get_count(arr.0, &mut count) < 0 || count == 0 {
            return None;
        }
        let get_item_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(arr.vtable_entry(8));
        let mut raw_item: *mut c_void = null_mut();
        if get_item_at(arr.0, 0, &mut raw_item) < 0 || raw_item.is_null() {
            return None;
        }
        let item = ComObj(raw_item);
        shell_item_fs_path(&item)
    }
}

fn inspect_explorer_window(target_hwnd: HWND) -> ExplorerInspectResult {
    let mut raw_sw: *mut c_void = null_mut();
    // SAFETY: Instantiates out-of-process `CLSID_ShellWindows` on the STA daemon thread.
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_WINDOWS,
            null_mut(),
            CLSCTX_LOCAL_SERVER,
            &IID_I_SHELL_WINDOWS,
            &mut raw_sw,
        )
    };
    if hr < 0 || raw_sw.is_null() {
        return ExplorerInspectResult::NotReady;
    }
    let sw = ComObj(raw_sw);

    // SAFETY: `IShellWindows::_NewEnum` is vtable slot 9 (inherits IDispatch 0..=6, get_Count=7, Item=8).
    let mut raw_enum_unk: *mut c_void = null_mut();
    let hr_enum = unsafe {
        let new_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(sw.vtable_entry(9));
        new_enum(sw.0, &mut raw_enum_unk)
    };
    if hr_enum < 0 || raw_enum_unk.is_null() {
        return ExplorerInspectResult::NotReady;
    }
    let enum_unk = ComObj(raw_enum_unk);
    let Some(enum_var) = query_interface(&enum_unk, &IID_I_ENUM_VARIANT) else {
        return ExplorerInspectResult::NotReady;
    };

    // SAFETY: `IEnumVARIANT::Next` is vtable slot 3.
    let next_fn: unsafe extern "system" fn(*mut c_void, u32, *mut RawVariant, *mut u32) -> HRESULT =
        unsafe { std::mem::transmute(enum_var.vtable_entry(3)) };

    for _ in 0..64 {
        let mut var = RawVariant {
            vt: 0,
            r1: 0,
            r2: 0,
            r3: 0,
            data: [0, 0],
        };
        let mut fetched = 0_u32;
        // SAFETY: `var` and `fetched` are valid writable stack slots.
        let step = unsafe { next_fn(enum_var.0, 1, &mut var, &mut fetched) };
        if step != S_OK || fetched == 0 {
            break;
        }
        if var.vt != VT_DISPATCH || var.data[0] == 0 {
            continue;
        }
        let disp = ComObj(var.data[0] as *mut c_void);
        let Some(sp) = query_interface(&disp, &IID_I_SERVICE_PROVIDER) else {
            continue;
        };
        let mut raw_browser: *mut c_void = null_mut();
        // SAFETY: `IServiceProvider::QueryService` is vtable slot 3.
        let hr_sb = unsafe {
            let qs: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(sp.vtable_entry(3));
            qs(sp.0, &SID_S_TOP_LEVEL_BROWSER, &IID_I_SHELL_BROWSER, &mut raw_browser)
        };
        if hr_sb < 0 || raw_browser.is_null() {
            continue;
        }
        let browser = ComObj(raw_browser);
        let mut bwnd: HWND = null_mut();
        // SAFETY: `IOleWindow::GetWindow` (`IShellBrowser` slot 3) returns the top-level Explorer HWND.
        let hr_w = unsafe {
            let gw: unsafe extern "system" fn(*mut c_void, *mut HWND) -> HRESULT =
                std::mem::transmute(browser.vtable_entry(3));
            gw(browser.0, &mut bwnd)
        };
        if hr_w >= 0 && bwnd == target_hwnd {
            return extract_folder_view_paths(&browser);
        }
    }
    ExplorerInspectResult::NotReady
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut()
                    && !rt.config.clipboard_paused
                {
                    emit_event(rt, TrayDaemonEvent::ClipboardChanged);
                }
            });
            0
        }
        WM_HOTKEY if wparam == HOTKEY_ID_QUICK_PASTE as usize => {
            // SAFETY: Captures caller's active foreground window before waking quick-paste flyout.
            let fg = unsafe { GetForegroundWindow() } as usize;
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    emit_event(rt, TrayDaemonEvent::QuickPasteHotkey { target_hwnd: fg });
                }
            });
            0
        }
        WM_TRAY_ICON => {
            let ev = (lparam & 0xFFFF) as u32;
            match ev {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    DAEMON_STATE.with(|slot| {
                        if let Some(rt) = slot.borrow_mut().as_mut() {
                            emit_event(rt, TrayDaemonEvent::OpenMainWindow);
                        }
                    });
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    DAEMON_STATE.with(|slot| {
                        if let Some(rt) = slot.borrow_mut().as_mut() {
                            show_tray_context_menu(rt);
                        }
                    });
                }
                _ => {}
            }
            0
        }
        WM_DAEMON_SHUTDOWN => {
            // SAFETY: Destroys daemon window and exits the Win32 message loop cleanly.
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DAEMON_RELOAD_CONFIG => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    emit_event(rt, TrayDaemonEvent::ReloadConfig);
                }
            });
            0
        }
        WM_DAEMON_BYPASS_EXPLORER => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    rt.bypass_until = Some(Instant::now() + Duration::from_millis(2000));
                }
            });
            0
        }
        WM_DAEMON_TOGGLE_PAUSE => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    rt.config.clipboard_paused = !rt.config.clipboard_paused;
                    emit_event(
                        rt,
                        TrayDaemonEvent::ToggleClipboardPause {
                            paused: rt.config.clipboard_paused,
                        },
                    );
                }
            });
            0
        }
        WM_DAEMON_INSPECT_EXPLORER => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    queue_explorer_inspect(rt, wparam);
                }
            });
            0
        }
        WM_TIMER if wparam == TIMER_INSPECT_ID => {
            DAEMON_STATE.with(|slot| {
                if let Some(rt) = slot.borrow_mut().as_mut() {
                    process_pending_explorer_inspects(rt);
                }
            });
            0
        }
        WM_DESTROY => {
            DAEMON_STATE.with(|slot| {
                if let Some(mut rt) = slot.borrow_mut().take() {
                    teardown_runtime_hooks(&mut rt);
                }
            });
            ACTIVE_DAEMON_HWND.store(0, Ordering::Release);
            // SAFETY: Terminates the Win32 `GetMessageW` loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: Delegates unhandled messages to the default Win32 window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn load_tray_icon(hinst: HINSTANCE) -> (HICON, bool) {
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_str) = exe.to_str()
    {
        let wide = to_wide_z(exe_str);
        // SAFETY: Extracts the primary embedded executable icon (index 0).
        let icon = unsafe { ExtractIconW(hinst, wide.as_ptr(), 0) };
        if !icon.is_null() && (icon as usize) > 1 {
            return (icon, true);
        }
    }
    // SAFETY: Standard system fallback icon when running an iconless test binary.
    let fallback = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    (fallback, false)
}

/// Runs the blocking pure-Win32 `--tray-daemon` message loop on the current thread.
///
/// Returns `Ok(())` immediately if another daemon instance is already running.
pub(super) fn run_tray_daemon(
    config: TrayDaemonConfig,
    handler: impl FnMut(TrayDaemonEvent) -> Option<TrayDaemonConfig> + 'static,
) -> Result<(), String> {
    let mutex_name = to_wide_z(DAEMON_MUTEX_NAME);
    // SAFETY: Creates or opens the single-instance daemon mutex.
    let mutex_h = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex_h.is_null() {
        return Err("Failed to create tray daemon mutex".to_owned());
    }
    let _mutex_guard = DaemonMutexGuard(mutex_h);
    // SAFETY: Checks whether another daemon already owns `DAEMON_MUTEX_NAME`.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }

    let _com = ComStaGuard::enter();
    // SAFETY: Retrieves module handle for the current executable.
    let hinst = unsafe { GetModuleHandleW(null()) };
    let cls_name = to_wide_z(DAEMON_WINDOW_CLASS);
    let mut wc: WNDCLASSW = unsafe { zeroed() };
    wc.lpfnWndProc = Some(daemon_wnd_proc);
    wc.hInstance = hinst;
    wc.lpszClassName = cls_name.as_ptr();
    // SAFETY: Registers window class for the hidden daemon message window.
    unsafe { RegisterClassW(&wc) };

    let title = to_wide_z("FileCraft Tray Daemon");
    // SAFETY: Creates hidden top-level message window (needed for `Shell_NotifyIconW` & `FindWindowW`).
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err("Failed to create tray daemon window".to_owned());
    }

    let (icon, owns_icon) = load_tray_icon(hinst);
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = icon;
    let tip = "FileCraft";
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }
    // SAFETY: Registers the tray icon in the Windows notification area.
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
    let _icon_guard = TrayIconGuard {
        hwnd,
        icon,
        owns_icon,
        added,
    };

    let mut rt = DaemonRuntime {
        hwnd,
        config,
        handler: Box::new(handler),
        win_event_hook: null_mut(),
        clipboard_listening: false,
        hotkey_registered: false,
        bypass_until: None,
        pending_inspects: Vec::new(),
        handled_hwnds: Vec::new(),
        timer_active: false,
    };
    apply_runtime_hooks(&mut rt);
    ACTIVE_DAEMON_HWND.store(hwnd as usize, Ordering::Release);
    DAEMON_STATE.with(|slot| {
        *slot.borrow_mut() = Some(rt);
    });

    let mut msg: MSG = unsafe { zeroed() };
    // SAFETY: Blocking Win32 message loop consuming 0% CPU while idle.
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

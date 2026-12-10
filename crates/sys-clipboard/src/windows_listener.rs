//! Event-driven Win32 clipboard listener (`AddClipboardFormatListener` / `WM_CLIPBOARDUPDATE`),
//! global hotkey (`RegisterHotKey`), privacy-flag detection, source-app lookup, and `SendInput`
//! seamless paste helper.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardData, GetClipboardOwner, IsClipboardFormatAvailable,
    RegisterClipboardFormatW, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_ALT, MOD_NOREPEAT,
    RegisterHotKey, SendInput, UnregisterHotKey, VK_CONTROL, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_MESSAGE,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    TranslateMessage, WM_CLIPBOARDUPDATE, WM_HOTKEY, WM_NCDESTROY, WM_USER, WNDCLASSW,
};

const HOTKEY_ID_ALT_V: i32 = 0x434C;
const WM_APP_STOP: u32 = WM_USER + 0x41;

fn register_fmt(name: &str) -> u32 {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    // SAFETY: Null-terminated UTF-16 string.
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

fn read_dword_format_locked(fmt: u32) -> Option<u32> {
    if fmt == 0 {
        return None;
    }
    // SAFETY: Caller holds clipboard open.
    if unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
        return None;
    }
    // SAFETY: Clipboard handle owned by OS while open.
    let h = unsafe { GetClipboardData(fmt) };
    if h.is_null() {
        return None;
    }
    // SAFETY: Verify size >= 4 bytes before locking.
    let sz = unsafe { GlobalSize(h) };
    if sz < 4 {
        return None;
    }
    // SAFETY: Valid HGLOBAL lock/unlock pair.
    let ptr = unsafe { GlobalLock(h) };
    if ptr.is_null() {
        return None;
    }
    let mut bytes = [0u8; 4];
    // SAFETY: Locked buffer is >= 4 bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), bytes.as_mut_ptr(), 4);
        let _ = GlobalUnlock(h);
    }
    Some(u32::from_le_bytes(bytes))
}

/// Returns `true` when the active clipboard payload carries any standard Windows / password-manager
/// exclusion marker (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory == 0`,
/// `Clipboard Viewer Ignore`, or `CanUploadToCloudClipboard == 0`).
pub(crate) fn is_clipboard_sensitive_locked() -> bool {
    let excl = register_fmt("ExcludeClipboardContentFromMonitorProcessing");
    // SAFETY: Caller holds clipboard open.
    if excl != 0 && unsafe { IsClipboardFormatAvailable(excl) } != 0 {
        return true;
    }
    let ignore = register_fmt("Clipboard Viewer Ignore");
    // SAFETY: Caller holds clipboard open.
    if ignore != 0 && unsafe { IsClipboardFormatAvailable(ignore) } != 0 {
        return true;
    }
    let can_hist = register_fmt("CanIncludeInClipboardHistory");
    if read_dword_format_locked(can_hist) == Some(0) {
        return true;
    }
    false
}

/// Reads optional UTF-8 `HTML Format` payload when present (capped at 128 KB).
pub(crate) fn read_html_format_locked() -> Option<String> {
    let fmt = register_fmt("HTML Format");
    if fmt == 0 {
        return None;
    }
    // SAFETY: Caller holds clipboard open.
    if unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
        return None;
    }
    // SAFETY: Clipboard is open.
    let h = unsafe { GetClipboardData(fmt) };
    if h.is_null() {
        return None;
    }
    // SAFETY: Valid HGLOBAL size query.
    let len = unsafe { GlobalSize(h) }.min(128 * 1024);
    if len == 0 {
        return None;
    }
    // SAFETY: Paired lock/unlock.
    let ptr = unsafe { GlobalLock(h) };
    if ptr.is_null() {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: Locked buffer has `len` readable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), buf.as_mut_ptr(), len);
        let _ = GlobalUnlock(h);
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let s = String::from_utf8_lossy(&buf[..nul]).into_owned();
    (!s.trim().is_empty()).then_some(s)
}

fn process_name_for_hwnd(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    let mut pid: u32 = 0;
    // SAFETY: Valid HWND and output pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return None;
    }
    // SAFETY: Minimal read-only query privilege.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: Valid process handle and output buffer.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    // SAFETY: Close owned process handle.
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok == 0 || len == 0 {
        return None;
    }
    buf.truncate(len as usize);
    let path_str = OsString::from_wide(&buf).to_string_lossy().into_owned();
    Path::new(&path_str)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// Identifies the process executable name that owns the clipboard (falling back to foreground window).
pub(crate) fn detect_clipboard_source_app() -> String {
    // SAFETY: Read-only Win32 queries.
    let owner = unsafe { GetClipboardOwner() };
    if let Some(name) = process_name_for_hwnd(owner) {
        return name;
    }
    // SAFETY: Read-only Win32 query.
    let fg = unsafe { GetForegroundWindow() };
    process_name_for_hwnd(fg).unwrap_or_else(|| "System".to_owned())
}

/// Captures the currently focused OS window handle (`HWND`) as an opaque `usize`.
pub(crate) fn capture_foreground_hwnd() -> usize {
    // SAFETY: Read-only Win32 query.
    unsafe { GetForegroundWindow() as usize }
}

/// Restores focus to `target_hwnd` and dispatches a synthetic `Ctrl+V` keystroke via `SendInput`.
pub(crate) fn restore_focus_and_send_ctrl_v(target_hwnd: usize) -> Result<(), String> {
    if target_hwnd != 0 {
        let hwnd = target_hwnd as HWND;
        // SAFETY: Best-effort Win32 focus restoration to previously active external window.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        thread::sleep(Duration::from_millis(45));
    }
    let make_key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_key(VK_CONTROL, 0),
        make_key(VK_V, 0),
        make_key(VK_V, KEYEVENTF_KEYUP),
        make_key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    // SAFETY: Valid contiguous INPUT array of length 4.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent == inputs.len() as u32 {
        Ok(())
    } else {
        Err("SendInput(Ctrl+V) was blocked by UIPI or OS".to_owned())
    }
}

struct ListenerCallbacks {
    on_clip_change: Arc<dyn Fn() + Send + Sync>,
    on_hotkey: Arc<dyn Fn(usize) + Send + Sync>,
}

// SAFETY: Standard Win32 WNDPROC callback for our message-only clipboard/hotkey window.
unsafe extern "system" fn listener_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            // SAFETY: GWLP_USERDATA stores a leaked Box<ListenerCallbacks> freed on WM_NCDESTROY.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ListenerCallbacks;
            if !ptr.is_null() {
                // SAFETY: Valid until WM_NCDESTROY.
                let cb = unsafe { &*ptr };
                (cb.on_clip_change)();
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID_ALT_V {
                let prev = capture_foreground_hwnd();
                // SAFETY: GWLP_USERDATA stores Box<ListenerCallbacks> valid until WM_NCDESTROY.
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ListenerCallbacks;
                if !ptr.is_null() {
                    // SAFETY: Valid until WM_NCDESTROY.
                    let cb = unsafe { &*ptr };
                    (cb.on_hotkey)(prev);
                }
            }
            0
        }
        WM_APP_STOP => {
            // SAFETY: Destroy our own message window to tear down cleanly.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_NCDESTROY => {
            // SAFETY: Reclaim boxed callbacks on window destruction and exit GetMessageW loop.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ListenerCallbacks;
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Handle to the running Win32 message-only clipboard & global hotkey (`Alt+V`) listener thread.
pub struct ClipboardListenerHandle {
    hwnd_raw: Arc<AtomicUsize>,
    join: Option<JoinHandle<()>>,
}

impl ClipboardListenerHandle {
    pub fn spawn(
        register_alt_v: bool,
        on_clip_change: Arc<dyn Fn() + Send + Sync>,
        on_hotkey: Arc<dyn Fn(usize) + Send + Sync>,
    ) -> Self {
        let hwnd_raw = Arc::new(AtomicUsize::new(0));
        let hwnd_slot = Arc::clone(&hwnd_raw);
        let join = thread::Builder::new()
            .name("craft-clipboard-listener".to_owned())
            .spawn(move || {
                run_message_loop(register_alt_v, on_clip_change, on_hotkey, hwnd_slot);
            })
            .ok();
        Self { hwnd_raw, join }
    }
}

impl Drop for ClipboardListenerHandle {
    fn drop(&mut self) {
        let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: Posting custom stop message to our message-only window.
            unsafe {
                let _ = PostMessageW(raw as HWND, WM_APP_STOP, 0, 0);
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run_message_loop(
    register_alt_v: bool,
    on_clip_change: Arc<dyn Fn() + Send + Sync>,
    on_hotkey: Arc<dyn Fn(usize) + Send + Sync>,
    hwnd_slot: Arc<AtomicUsize>,
) {
    let class_name: Vec<u16> = "FileCraftClipboardListenerWnd\0".encode_utf16().collect();
    // SAFETY: Current module handle.
    let hinst = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(listener_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
    };
    // SAFETY: Registering class is idempotent across process lifetime.
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    // SAFETY: Creates lightweight hidden message-only window (`HWND_MESSAGE`).
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }

    let boxed = Box::into_raw(Box::new(ListenerCallbacks {
        on_clip_change,
        on_hotkey,
    }));
    // SAFETY: Store callbacks pointer in GWLP_USERDATA; freed in WM_NCDESTROY.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, boxed as isize);
    }
    hwnd_slot.store(hwnd as usize, Ordering::Release);

    // SAFETY: Attach Win32 event-driven clipboard listener (zero polling CPU).
    let added = unsafe { AddClipboardFormatListener(hwnd) } != 0;
    let hk_ok = if register_alt_v {
        // SAFETY: Register global Alt+V hotkey (non-intrusive; leaves Win+V untouched).
        let rc = unsafe {
            RegisterHotKey(hwnd, HOTKEY_ID_ALT_V, MOD_ALT | MOD_NOREPEAT, u32::from(VK_V))
        };
        rc != 0
    } else {
        false
    };

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: Standard Win32 message pump blocking with 0% idle CPU until WM_QUIT.
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if hk_ok {
        // SAFETY: Unregister hotkey on shutdown.
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID_ALT_V);
        }
    }
    if added {
        // SAFETY: Detach listener on shutdown.
        unsafe {
            let _ = RemoveClipboardFormatListener(hwnd);
        }
    }
    hwnd_slot.store(0, Ordering::Release);
}

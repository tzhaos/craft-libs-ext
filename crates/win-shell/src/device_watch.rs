//! Live Windows `WM_DEVICECHANGE` hotplug watcher on a dedicated invisible top-level message
//! window thread with deterministic RAII shutdown (`PostMessageW(WM_CLOSE)` + `join`).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, WM_CLOSE, WM_DESTROY, WM_DEVICECHANGE, WNDCLASSW, WS_POPUP,
};

use super::win::to_wide_z;

const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVNODES_CHANGED: usize = 0x0007;
const DBT_DEVTYP_VOLUME: u32 = 0x0000_0002;
const DBT_DEVTYP_DEVICEINTERFACE: u32 = 0x0000_0005;

#[repr(C)]
struct DevBroadcastHdr {
    dbch_size: u32,
    dbch_devicetype: u32,
    dbch_reserved: u32,
}

#[repr(C)]
struct DevBroadcastVolume {
    dbcv_size: u32,
    dbcv_devicetype: u32,
    dbcv_reserved: u32,
    dbcv_unitmask: u32,
    dbcv_flags: u16,
}

/// Event emitted when Windows broadcasts `WM_DEVICECHANGE` for volume or device arrival/removal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceChangeEvent {
    pub arrived_roots: Vec<PathBuf>,
    pub removed_roots: Vec<PathBuf>,
    pub interface_changed: bool,
}

/// Decodes a Win32 `DEV_BROADCAST_VOLUME.dbcv_unitmask` bitmask (`bit 0 = A:\` .. `bit 25 = Z:\`).
#[must_use]
pub fn decode_drive_unit_mask(mask: u32) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for bit in 0_u8..26 {
        if (mask & (1_u32 << bit)) != 0 {
            let letter = (b'A' + bit) as char;
            roots.push(PathBuf::from(format!("{letter}:\\")));
        }
    }
    roots
}

struct WatcherCallbackBox {
    cb: Box<dyn Fn(DeviceChangeEvent) + Send + 'static>,
}

/// Live Windows `WM_DEVICECHANGE` watcher with deterministic `Drop` cleanup.
#[derive(Debug)]
pub struct DeviceChangeWatcher {
    hwnd_raw: usize,
    thread: Option<JoinHandle<()>>,
}

impl DeviceChangeWatcher {
    /// Starts an invisible top-level Win32 window listening for `WM_DEVICECHANGE` broadcasts.
    pub fn start(callback: impl Fn(DeviceChangeEvent) + Send + 'static) -> Result<Self, String> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<usize, String>>();
        let handle = thread::Builder::new()
            .name("fc-device-watch".to_owned())
            .spawn(move || run_watcher_loop(Box::new(callback), ready_tx))
            .map_err(|e| format!("Failed to spawn device watcher thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(hwnd_raw)) => Ok(Self {
                hwnd_raw,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err("Timed out waiting for WM_DEVICECHANGE window initialization".to_owned())
            }
        }
    }
}

impl Drop for DeviceChangeWatcher {
    fn drop(&mut self) {
        if self.hwnd_raw != 0 {
            let hwnd = self.hwnd_raw as HWND;
            // SAFETY: `hwnd` is the top-level window created by `run_watcher_loop`; posting
            // `WM_CLOSE` wakes `GetMessageW` and triggers `DestroyWindow` + `PostQuitMessage`.
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            self.hwnd_raw = 0;
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn run_watcher_loop(
    callback: Box<dyn Fn(DeviceChangeEvent) + Send + 'static>,
    ready_tx: mpsc::Sender<Result<usize, String>>,
) {
    // SAFETY: `GetModuleHandleW(null())` returns the current executable module handle.
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class_name = to_wide_z("FileCraftDeviceChangeWatcher");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(device_watch_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
    };
    // SAFETY: `RegisterClassW` tolerates repeated registration of the same class name.
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    // Create an invisible top-level WS_POPUP window (NOT HWND_MESSAGE) so Windows delivers
    // broadcast WM_DEVICECHANGE notifications for USB / optical / network volume changes.
    // SAFETY: Valid class name and hinstance; zero-sized invisible popup never steals focus.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready_tx.send(Err("CreateWindowExW failed for WM_DEVICECHANGE watcher".to_owned()));
        return;
    }

    let boxed = Box::new(WatcherCallbackBox { cb: callback });
    let raw_ptr = Box::into_raw(boxed);
    // SAFETY: `hwnd` is owned exclusively by this thread; `raw_ptr` is freed before thread exit.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);
    }

    let _ = ready_tx.send(Ok(hwnd as usize));

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: Standard Win32 message loop for the watcher thread's window.
    unsafe {
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        let user_data = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if user_data != 0 {
            drop(Box::from_raw(user_data as *mut WatcherCallbackBox));
        } else {
            // If window was already destroyed via WM_DESTROY, recover only if not yet freed.
        }
    }
}

unsafe extern "system" fn device_watch_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DEVICECHANGE => {
            if let Some(ev) = parse_device_change(wparam, lparam) {
                // SAFETY: `GWLP_USERDATA` points to `WatcherCallbackBox` until `WM_DESTROY`.
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WatcherCallbackBox;
                if !ptr.is_null() {
                    let holder = unsafe { &*ptr };
                    (holder.cb)(ev);
                }
            }
            1
        }
        WM_CLOSE => {
            // SAFETY: Destroying the watcher window triggers `WM_DESTROY`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: Free callback box deterministically while window teardown runs.
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if ptr != 0 {
                    drop(Box::from_raw(ptr as *mut WatcherCallbackBox));
                }
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn parse_device_change(wparam: WPARAM, lparam: LPARAM) -> Option<DeviceChangeEvent> {
    if wparam == DBT_DEVNODES_CHANGED {
        return Some(DeviceChangeEvent {
            arrived_roots: Vec::new(),
            removed_roots: Vec::new(),
            interface_changed: true,
        });
    }
    if wparam != DBT_DEVICEARRIVAL && wparam != DBT_DEVICEREMOVECOMPLETE {
        return None;
    }
    let ptr = lparam as *const c_void;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: For `DBT_DEVICEARRIVAL` and `DBT_DEVICEREMOVECOMPLETE`, Windows passes a valid
    // `DEV_BROADCAST_HDR` pointer when `lparam != 0`.
    let hdr = unsafe { &*(ptr.cast::<DevBroadcastHdr>()) };
    if hdr.dbch_devicetype == DBT_DEVTYP_VOLUME
        && (hdr.dbch_size as usize) >= std::mem::size_of::<DevBroadcastVolume>()
    {
        // SAFETY: Verified `dbch_devicetype == DBT_DEVTYP_VOLUME` and sufficient struct size.
        let vol = unsafe { &*(ptr.cast::<DevBroadcastVolume>()) };
        let roots = decode_drive_unit_mask(vol.dbcv_unitmask);
        if roots.is_empty() {
            return None;
        }
        return if wparam == DBT_DEVICEARRIVAL {
            Some(DeviceChangeEvent {
                arrived_roots: roots,
                removed_roots: Vec::new(),
                interface_changed: false,
            })
        } else {
            Some(DeviceChangeEvent {
                arrived_roots: Vec::new(),
                removed_roots: roots,
                interface_changed: false,
            })
        };
    }
    if hdr.dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE {
        return Some(DeviceChangeEvent {
            arrived_roots: Vec::new(),
            removed_roots: Vec::new(),
            interface_changed: true,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_drive_unit_mask_maps_single_and_multiple_letters() {
        assert!(decode_drive_unit_mask(0).is_empty());
        assert_eq!(decode_drive_unit_mask(1 << 3), vec![PathBuf::from("D:\\")]);
        assert_eq!(
            decode_drive_unit_mask((1 << 0) | (1 << 2) | (1 << 4)),
            vec![
                PathBuf::from("A:\\"),
                PathBuf::from("C:\\"),
                PathBuf::from("E:\\"),
            ]
        );
    }

    #[test]
    fn device_change_watcher_starts_and_shuts_down_cleanly() {
        let watcher = DeviceChangeWatcher::start(|_ev| {});
        assert!(watcher.is_ok(), "DeviceChangeWatcher::start failed: {watcher:?}");
        drop(watcher);
    }
}

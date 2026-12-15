//! Storage bus probing (`BusTypeUsb`, `BusTypeVirtual`), WNet UNC resolution, reliable safe USB
//! & media ejection (`CM_Request_Device_EjectW` + `FSCTL_LOCK_VOLUME` / `IOCTL_STORAGE_EJECT_MEDIA`),
//! and native Windows volume management helpers (`SetVolumeLabelW`, `SHFormatDrive`, `cleanmgr`).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_MORE_DATA,
    ERROR_SHARING_VIOLATION, FreeLibrary, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    HMODULE, HWND, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SetVolumeLabelW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_STORAGE_EJECT_MEDIA,
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_SHOWNORMAL};
use windows_sys::core::{GUID, PCWSTR};

use super::RunningProcessInfo;
use super::uninstall::enumerate_all_processes_in_dir;
use super::win::to_wide_z;

/// Windows `STORAGE_BUS_TYPE` constants (`winioctl.h`).
pub(super) const BUS_TYPE_USB: u32 = 7;
pub(super) const BUS_TYPE_VIRTUAL: u32 = 14;
pub(super) const BUS_TYPE_FILE_BACKED_VIRTUAL: u32 = 15;

const ERROR_CONNECTION_UNAVAIL: u32 = 1201;
const CR_SUCCESS: u32 = 0;
const CR_REMOVE_VETOED: u32 = 0x0000_0017;
const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
const SHFMT_ID_DEFAULT: u32 = 0xFFFF;
const SHFMT_OPT_FULL: u32 = 0x0001;

static GUID_DEVINTERFACE_DISK: GUID = GUID {
    data1: 0x53f5_6307,
    data2: 0xb6bf,
    data3: 0x11d0,
    data4: [0x94, 0xf2, 0x00, 0xa0, 0xc9, 0x1e, 0xfb, 0x8b],
};

/// Successful drive ejection summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EjectOutcome {
    pub message: String,
}

/// Structured drive ejection failure distinguishing process locks from generic OS errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EjectError {
    InUseByProcesses(Vec<RunningProcessInfo>),
    Failed(String),
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Owns a valid Win32 handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct ModuleGuard(HMODULE);

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns a DLL handle returned by `LoadLibraryW`.
            unsafe { FreeLibrary(self.0) };
        }
    }
}

fn load_library(name: &str) -> Option<ModuleGuard> {
    let wide = to_wide_z(name);
    // SAFETY: `wide` is NUL-terminated UTF-16 DLL name.
    let h = unsafe { LoadLibraryW(wide.as_ptr()) };
    if h.is_null() { None } else { Some(ModuleGuard(h)) }
}

/// Extracts uppercase ASCII drive letter (`A`..=`Z`) from `X:\` / `X:` / `\\?\X:\`.
pub(super) fn extract_drive_letter(path: &Path) -> Option<char> {
    let raw = path.to_string_lossy();
    let trimmed = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix(r"\\.\"))
        .unwrap_or(&raw);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

/// Sanitizes a Windows volume label (strips control characters and caps length to 32 UTF-16 chars).
#[must_use]
pub fn sanitize_volume_label(label: &str) -> String {
    label
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(32)
        .collect()
}

/// Queries the storage bus type (`STORAGE_BUS_TYPE`) for drive `ch:` without requiring write access.
pub(super) fn query_volume_bus_type(ch: char) -> Option<u32> {
    let dev = format!(r"\\.\{ch}:");
    let wide = to_wide_z(&dev);
    // SAFETY: `desired_access = 0` queries storage metadata without locking or modifying the volume.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    let guard = HandleGuard(h);
    query_bus_type_on_handle(guard.0)
}

fn query_bus_type_on_handle(handle: HANDLE) -> Option<u32> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut buf = [0_u8; 512];
    let mut returned = 0_u32;
    // SAFETY: Valid input query struct and writable output buffer.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast::<c_void>(),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len() as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 || (returned as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    // SAFETY: Buffer is at least `size_of::<STORAGE_DEVICE_DESCRIPTOR>()` bytes; read unaligned safely.
    let desc = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>()) };
    Some(desc.BusType as u32)
}

fn query_device_number_on_handle(handle: HANDLE) -> Option<(u32, u32)> {
    let mut num: STORAGE_DEVICE_NUMBER = unsafe { zeroed() };
    let mut returned = 0_u32;
    // SAFETY: Valid output buffer for `IOCTL_STORAGE_GET_DEVICE_NUMBER`.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            null(),
            0,
            (&raw mut num).cast::<c_void>(),
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some((num.DeviceType, num.DeviceNumber))
    }
}

/// Resolves the remote UNC target (`\\Server\Share`) and disconnected state for a mapped `DRIVE_REMOTE`.
pub(super) fn query_network_unc(letter: &str) -> (Option<PathBuf>, bool) {
    let Some(mpr) = load_library("mpr.dll") else {
        return (None, false);
    };
    type WNetGetConnectionFn = unsafe extern "system" fn(PCWSTR, *mut u16, *mut u32) -> u32;
    // SAFETY: Looking up exported `WNetGetConnectionW` in `mpr.dll`.
    let proc = unsafe { GetProcAddress(mpr.0, c"WNetGetConnectionW".as_ptr().cast()) };
    let Some(func_ptr) = proc else {
        return (None, false);
    };
    // SAFETY: Signature matches Win32 `WNetGetConnectionW`.
    let wnet_get: WNetGetConnectionFn = unsafe { std::mem::transmute(func_ptr) };

    let local_wide = to_wide_z(letter);
    let mut buf = vec![0_u16; 512];
    let mut cap = buf.len() as u32;
    // SAFETY: `local_wide` is NUL-terminated and `buf` holds `cap` u16 units.
    let mut rc = unsafe { wnet_get(local_wide.as_ptr(), buf.as_mut_ptr(), &mut cap) };
    if rc == ERROR_MORE_DATA && cap > buf.len() as u32 && cap <= 32_768 {
        buf.resize(cap as usize, 0);
        // SAFETY: Resized buffer matches requested `cap`.
        rc = unsafe { wnet_get(local_wide.as_ptr(), buf.as_mut_ptr(), &mut cap) };
    }
    let parsed = if rc == 0 || rc == ERROR_CONNECTION_UNAVAIL {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    } else {
        None
    };
    (parsed, rc == ERROR_CONNECTION_UNAVAIL)
}

/// Sets the volume label of `root` using Win32 `SetVolumeLabelW`.
pub(super) fn set_volume_label(root: &Path, label: &str) -> Result<(), String> {
    let ch = extract_drive_letter(root)
        .ok_or_else(|| "Invalid drive root for volume rename".to_owned())?;
    let root_wide = to_wide_z(&format!("{ch}:\\"));
    let clean = sanitize_volume_label(label);
    let label_wide = if clean.is_empty() {
        None
    } else {
        Some(to_wide_z(&clean))
    };
    let ptr = label_wide.as_ref().map_or(null(), |v| v.as_ptr());
    // SAFETY: `root_wide` is NUL-terminated; `ptr` is either null (clear label) or NUL-terminated.
    let ok = unsafe { SetVolumeLabelW(root_wide.as_ptr(), ptr) };
    if ok != 0 {
        Ok(())
    } else {
        // SAFETY: `GetLastError` retrieves the failure code of `SetVolumeLabelW`.
        let code = unsafe { GetLastError() };
        Err(format!("SetVolumeLabelW failed (code {code})"))
    }
}

/// Launches the native Windows Format Drive dialog (`SHFormatDrive`) on a detached thread so UI never blocks.
pub(super) fn open_format_drive_dialog(root: &Path) -> Result<(), String> {
    let ch = extract_drive_letter(root)
        .ok_or_else(|| "Invalid drive root for format dialog".to_owned())?;
    if ch == 'C' {
        return Err("Refusing to open format dialog on system drive C:".to_owned());
    }
    let drive_idx = u32::from(ch as u8 - b'A');
    std::thread::Builder::new()
        .name(format!("fc-format-{ch}"))
        .spawn(move || {
            let Some(shell32) = load_library("shell32.dll") else {
                return;
            };
            type ShFormatDriveFn = unsafe extern "system" fn(HWND, u32, u32, u32) -> u32;
            // SAFETY: Exported standard Windows shell dialog API `SHFormatDrive`.
            let Some(proc) = (unsafe { GetProcAddress(shell32.0, c"SHFormatDrive".as_ptr().cast()) }) else {
                return;
            };
            // SAFETY: Signature matches Win32 `SHFormatDrive`.
            let sh_format: ShFormatDriveFn = unsafe { std::mem::transmute(proc) };
            // SAFETY: Calling modal format dialog on dedicated background thread.
            let owner = unsafe { GetForegroundWindow() };
            let _ = unsafe { sh_format(owner, drive_idx, SHFMT_ID_DEFAULT, SHFMT_OPT_FULL) };
        })
        .map(|_| ())
        .map_err(|e| format!("Failed to launch format dialog: {e}"))
}

/// Launches Windows Disk Cleanup (`cleanmgr.exe /d X`) for `root`.
pub(super) fn open_disk_cleanup(root: &Path) -> Result<(), String> {
    let ch = extract_drive_letter(root)
        .ok_or_else(|| "Invalid drive root for Disk Cleanup".to_owned())?;
    let verb = to_wide_z("open");
    let exe = to_wide_z("cleanmgr.exe");
    let params = to_wide_z(&format!("/d {ch}"));
    // SAFETY: Standard `ShellExecuteW` launch of built-in `cleanmgr.exe`.
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            exe.as_ptr(),
            params.as_ptr(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if rc <= 32 {
        Err(format!("Failed to launch cleanmgr.exe (code {rc})"))
    } else {
        Ok(())
    }
}

/// Layered safe ejection pipeline for USB flash drives, USB external SSDs/HDDs, optical drives, and virtual ISOs.
pub(super) fn eject_drive_detailed(root: &Path) -> Result<EjectOutcome, EjectError> {
    let ch = extract_drive_letter(root)
        .ok_or_else(|| EjectError::Failed("Invalid drive root".to_owned()))?;
    let canonical_root = PathBuf::from(format!("{ch}:\\"));
    let dev_path = format!(r"\\.\{ch}:");
    let wide_dev = to_wide_z(&dev_path);

    // 1. Metadata probe (access = 0) to detect bus type & physical device number.
    let meta_handle = unsafe {
        CreateFileW(
            wide_dev.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    let (bus_type, dev_num) = if !meta_handle.is_null() && meta_handle != INVALID_HANDLE_VALUE {
        let g = HandleGuard(meta_handle);
        (
            query_bus_type_on_handle(g.0),
            query_device_number_on_handle(g.0),
        )
    } else {
        (None, None)
    };

    // 2. USB flash drives & USB external SSDs/HDDs -> PnP CM_Request_Device_EjectW on parent DevInst.
    if bus_type == Some(BUS_TYPE_USB)
        && let Some((dev_type, disk_num)) = dev_num
    {
        return eject_usb_pnp_disk(&canonical_root, ch, dev_type, disk_num);
    }

    // 2.5. Virtual VHD / VHDX / ISO disks -> try virtdisk.dll DetachVirtualDisk cleanly first.
    if matches!(
        bus_type,
        Some(BUS_TYPE_VIRTUAL | BUS_TYPE_FILE_BACKED_VIRTUAL)
    ) && matches!(super::virtual_disk::detach_disk_image_by_drive(&canonical_root), Ok(true))
    {
        return Ok(EjectOutcome {
            message: format!("Detached virtual disk {ch}:"),
        });
    }

    // 3. Optical / SD / Virtual ISO -> FSCTL_LOCK_VOLUME -> FSCTL_DISMOUNT_VOLUME -> IOCTL_STORAGE_EJECT_MEDIA.
    eject_volume_ioctl(&canonical_root, ch, &wide_dev)
}

#[repr(C)]
struct SpDevinfoData {
    cb_size: u32,
    class_guid: GUID,
    dev_inst: u32,
    reserved: usize,
}

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: GUID,
    flags: u32,
    reserved: usize,
}

fn eject_usb_pnp_disk(
    canonical_root: &Path,
    ch: char,
    target_type: u32,
    target_num: u32,
) -> Result<EjectOutcome, EjectError> {
    let dev_inst = find_disk_devinst(target_type, target_num).ok_or_else(|| {
        EjectError::Failed(format!("Unable to locate USB device instance for {ch}:"))
    })?;

    let cfgmgr = load_library("cfgmgr32.dll")
        .ok_or_else(|| EjectError::Failed("Failed to load cfgmgr32.dll".to_owned()))?;
    type CmGetParentFn = unsafe extern "system" fn(*mut u32, u32, u32) -> u32;
    type CmRequestDeviceEjectFn =
        unsafe extern "system" fn(u32, *mut u32, *mut u16, u32, u32) -> u32;

    let Some(get_parent_ptr) = (unsafe { GetProcAddress(cfgmgr.0, c"CM_Get_Parent".as_ptr().cast()) }) else {
        return Err(EjectError::Failed("CM_Get_Parent unavailable".to_owned()));
    };
    let Some(eject_ptr) =
        (unsafe { GetProcAddress(cfgmgr.0, c"CM_Request_Device_EjectW".as_ptr().cast()) })
    else {
        return Err(EjectError::Failed("CM_Request_Device_EjectW unavailable".to_owned()));
    };
    let cm_get_parent: CmGetParentFn = unsafe { std::mem::transmute(get_parent_ptr) };
    let cm_eject: CmRequestDeviceEjectFn = unsafe { std::mem::transmute(eject_ptr) };

    let mut parent_inst = 0_u32;
    // SAFETY: Queries parent PnP USB Mass Storage device instance from disk `dev_inst`.
    let rc_parent = unsafe { cm_get_parent(&mut parent_inst, dev_inst, 0) };
    let target_inst = if rc_parent == CR_SUCCESS && parent_inst != 0 {
        parent_inst
    } else {
        dev_inst
    };

    let mut veto_type = 0_u32;
    let mut veto_buf = [0_u16; 260];
    // SAFETY: Valid output pointers for `CM_Request_Device_EjectW`.
    let rc = unsafe {
        cm_eject(
            target_inst,
            &mut veto_type,
            veto_buf.as_mut_ptr(),
            veto_buf.len() as u32,
            0,
        )
    };
    if rc == CR_SUCCESS && veto_type == 0 {
        return Ok(EjectOutcome {
            message: format!("Safe to remove {ch}:"),
        });
    }
    if rc == CR_REMOVE_VETOED || veto_type != 0 {
        let procs = enumerate_all_processes_in_dir(canonical_root, std::process::id());
        if !procs.is_empty() {
            return Err(EjectError::InUseByProcesses(procs));
        }
        let veto_len = veto_buf.iter().position(|&c| c == 0).unwrap_or(veto_buf.len());
        let veto_name = String::from_utf16_lossy(&veto_buf[..veto_len]);
        return Err(EjectError::Failed(if veto_name.is_empty() {
            format!("Drive {ch}: is currently in use (veto {veto_type})")
        } else {
            format!("Drive {ch}: is in use by {veto_name}")
        }));
    }
    Err(EjectError::Failed(format!(
        "CM_Request_Device_EjectW failed for {ch}: (CR=0x{rc:08X})"
    )))
}

fn find_disk_devinst(target_type: u32, target_num: u32) -> Option<u32> {
    let setupapi = load_library("setupapi.dll")?;
    type GetClassDevsFn = unsafe extern "system" fn(*const GUID, PCWSTR, HWND, u32) -> *mut c_void;
    type EnumInterfacesFn = unsafe extern "system" fn(
        *mut c_void,
        *const SpDevinfoData,
        *const GUID,
        u32,
        *mut SpDeviceInterfaceData,
    ) -> i32;
    type GetDetailFn = unsafe extern "system" fn(
        *mut c_void,
        *const SpDeviceInterfaceData,
        *mut c_void,
        u32,
        *mut u32,
        *mut SpDevinfoData,
    ) -> i32;
    type DestroyFn = unsafe extern "system" fn(*mut c_void) -> i32;

    let get_devs: GetClassDevsFn =
        unsafe { std::mem::transmute(GetProcAddress(setupapi.0, c"SetupDiGetClassDevsW".as_ptr().cast())?) };
    let enum_if: EnumInterfacesFn = unsafe {
        std::mem::transmute(GetProcAddress(setupapi.0, c"SetupDiEnumDeviceInterfaces".as_ptr().cast())?)
    };
    let get_detail: GetDetailFn = unsafe {
        std::mem::transmute(GetProcAddress(setupapi.0, c"SetupDiGetDeviceInterfaceDetailW".as_ptr().cast())?)
    };
    let destroy: DestroyFn = unsafe {
        std::mem::transmute(GetProcAddress(setupapi.0, c"SetupDiDestroyDeviceInfoList".as_ptr().cast())?)
    };

    // SAFETY: Standard SetupAPI enumeration over `GUID_DEVINTERFACE_DISK`.
    let hdev = unsafe {
        get_devs(
            &raw const GUID_DEVINTERFACE_DISK,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if hdev.is_null() || hdev == INVALID_HANDLE_VALUE {
        return None;
    }

    let mut found = None;
    let mut idx = 0_u32;
    loop {
        let mut if_data = SpDeviceInterfaceData {
            cb_size: size_of::<SpDeviceInterfaceData>() as u32,
            interface_class_guid: unsafe { zeroed() },
            flags: 0,
            reserved: 0,
        };
        if unsafe { enum_if(hdev, null(), &raw const GUID_DEVINTERFACE_DISK, idx, &mut if_data) } == 0
        {
            break;
        }
        idx += 1;

        let mut req_size = 0_u32;
        unsafe {
            let _ = get_detail(hdev, &raw const if_data, null_mut(), 0, &mut req_size, null_mut());
        }
        if req_size < 8 || req_size > 16_384 {
            continue;
        }
        let mut buf = vec![0_u8; req_size as usize];
        // `SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize` is 8 on 64-bit Windows, 6 on 32-bit.
        let cb_size: u32 = if size_of::<usize>() == 8 { 8 } else { 6 };
        buf[..4].copy_from_slice(&cb_size.to_ne_bytes());

        let mut dev_info = SpDevinfoData {
            cb_size: size_of::<SpDevinfoData>() as u32,
            class_guid: unsafe { zeroed() },
            dev_inst: 0,
            reserved: 0,
        };
        if unsafe {
            get_detail(
                hdev,
                &raw const if_data,
                buf.as_mut_ptr().cast::<c_void>(),
                req_size,
                null_mut(),
                &mut dev_info,
            )
        } == 0
        {
            continue;
        }
        let path_ptr = unsafe { buf.as_ptr().add(4).cast::<u16>() };
        let h_disk = unsafe {
            CreateFileW(
                path_ptr,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if h_disk.is_null() || h_disk == INVALID_HANDLE_VALUE {
            continue;
        }
        let disk_guard = HandleGuard(h_disk);
        if query_device_number_on_handle(disk_guard.0) == Some((target_type, target_num)) {
            found = Some(dev_info.dev_inst);
            break;
        }
    }
    unsafe {
        let _ = destroy(hdev);
    }
    found
}

fn eject_volume_ioctl(
    canonical_root: &Path,
    ch: char,
    wide_dev: &[u16],
) -> Result<EjectOutcome, EjectError> {
    // SAFETY: Opening volume with read/write for lock + dismount + eject media IOCTLs.
    let h = unsafe {
        CreateFileW(
            wide_dev.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return eject_shell_fallback(canonical_root, ch);
    }
    let guard = HandleGuard(h);
    let mut returned = 0_u32;
    let locked = unsafe {
        DeviceIoControl(
            guard.0,
            FSCTL_LOCK_VOLUME,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if locked == 0 {
        let code = unsafe { GetLastError() };
        if matches!(code, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) {
            let procs = enumerate_all_processes_in_dir(canonical_root, std::process::id());
            if !procs.is_empty() {
                return Err(EjectError::InUseByProcesses(procs));
            }
        }
        drop(guard);
        return eject_shell_fallback(canonical_root, ch);
    }
    unsafe {
        let _ = DeviceIoControl(
            guard.0,
            FSCTL_DISMOUNT_VOLUME,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        );
    }
    let ejected = unsafe {
        DeviceIoControl(
            guard.0,
            IOCTL_STORAGE_EJECT_MEDIA,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ejected != 0 {
        return Ok(EjectOutcome {
            message: format!("Safe to remove {ch}:"),
        });
    }
    drop(guard);
    eject_shell_fallback(canonical_root, ch)
}

fn eject_shell_fallback(canonical_root: &Path, ch: char) -> Result<EjectOutcome, EjectError> {
    let verb = to_wide_z("eject");
    let target = to_wide_z(&canonical_root.to_string_lossy());
    // SAFETY: Fallback ShellExecuteW("eject") for virtual ISO / optical volumes.
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if rc > 32 {
        Ok(EjectOutcome {
            message: format!("Safe to remove {ch}:"),
        })
    } else {
        let procs = enumerate_all_processes_in_dir(canonical_root, std::process::id());
        if !procs.is_empty() {
            return Err(EjectError::InUseByProcesses(procs));
        }
        Err(EjectError::Failed(format!(
            "Unable to eject drive {ch}: (code {rc})"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_label_sanitization_strips_invalid_chars_and_caps_length() {
        assert_eq!(sanitize_volume_label("  My:USB*Drive? "), "MyUSBDrive");
        assert_eq!(sanitize_volume_label("Data_01"), "Data_01");
        let long = "A".repeat(48);
        assert_eq!(sanitize_volume_label(&long).len(), 32);
    }

    #[test]
    fn extract_drive_letter_handles_standard_and_verbatim_paths() {
        assert_eq!(extract_drive_letter(Path::new(r"f:\")), Some('F'));
        assert_eq!(extract_drive_letter(Path::new(r"\\?\e:\sub")), Some('E'));
        assert_eq!(extract_drive_letter(Path::new(r"\\server\share")), None);
    }
}

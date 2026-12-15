//! Native Windows `virtdisk.dll` ISO / IMG / VHD / VHDX mounting and detaching
//! with dynamic DLL binding (zero external crates) and RAII handle guards.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, FreeLibrary,
    HANDLE, HMODULE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetLogicalDrives, OPEN_EXISTING,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::core::{GUID, PCWSTR};

use super::usb_eject::extract_drive_letter;
use super::win::to_wide_z;

const VIRTUAL_STORAGE_TYPE_DEVICE_ISO: u32 = 1;
const VIRTUAL_STORAGE_TYPE_DEVICE_VHD: u32 = 2;
const VIRTUAL_STORAGE_TYPE_DEVICE_VHDX: u32 = 3;

const VIRTUAL_DISK_ACCESS_ATTACH_RO: u32 = 0x0001_0000;
const VIRTUAL_DISK_ACCESS_DETACH: u32 = 0x0004_0000;
const VIRTUAL_DISK_ACCESS_GET_INFO: u32 = 0x0008_0000;
const VIRTUAL_DISK_ACCESS_ALL: u32 = 0x003F_0000;

const OPEN_VIRTUAL_DISK_FLAG_NONE: u32 = 0;
const ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY: u32 = 0x0000_0001;
const ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME: u32 = 0x0000_0004;
const DETACH_VIRTUAL_DISK_FLAG_NONE: u32 = 0;
const GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES: u32 = 0x0000_0002;

const ERROR_VIRTDISK_ALREADY_MOUNTED: u32 = 0xC03A_001A;
const ERROR_DEVICE_IN_USE: u32 = 2404;

static VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT: GUID = GUID {
    data1: 0xEC98_4AEC,
    data2: 0xA0F9,
    data3: 0x47E9,
    data4: [0x90, 0x1F, 0x71, 0x41, 0x5A, 0x66, 0x34, 0x5B],
};

#[repr(C)]
struct VirtualStorageType {
    device_id: u32,
    vendor_id: GUID,
}

#[repr(C)]
struct OpenVirtualDiskParametersV1 {
    version: u32,
    rw_depth: u32,
}

#[repr(C)]
struct StorageDependencyInfoHeader {
    version: u32,
    number_entries: u32,
}

#[repr(C)]
struct StorageDependencyInfoType2 {
    dependency_type_flags: u32,
    provider_specific_flags: u32,
    virtual_storage_type: VirtualStorageType,
    ancestor_level: u32,
    dependency_device_name: *mut u16,
    host_volume_name: *mut u16,
    dependent_volume_name: *mut u16,
    dependent_volume_relative_path: *mut u16,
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

fn load_virtdisk() -> Result<ModuleGuard, String> {
    let wide = to_wide_z("virtdisk.dll");
    // SAFETY: Standard Windows built-in `virtdisk.dll`.
    let h = unsafe { LoadLibraryW(wide.as_ptr()) };
    if h.is_null() {
        Err("Unable to load Windows virtdisk.dll".to_owned())
    } else {
        Ok(ModuleGuard(h))
    }
}

/// Returns `true` when `path` is a Windows-mountable disk image (`.iso`, `.img`, `.vhd`, `.vhdx`).
#[must_use]
pub fn is_mountable_disk_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("iso")
                || ext.eq_ignore_ascii_case("img")
                || ext.eq_ignore_ascii_case("vhd")
                || ext.eq_ignore_ascii_case("vhdx")
        })
}

/// Compares `GetLogicalDrives()` bitmasks before and after mount to find the newly assigned root.
#[must_use]
pub fn detect_new_drive_root_from_masks(before: u32, after: u32) -> Option<PathBuf> {
    let added = after & !before;
    if added == 0 {
        return None;
    }
    for bit in 0_u8..26 {
        if (added & (1_u32 << bit)) != 0 {
            let letter = (b'A' + bit) as char;
            return Some(PathBuf::from(format!("{letter}:\\")));
        }
    }
    None
}

fn device_type_for_path(path: &Path) -> Option<(u32, bool)> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("iso") || ext.eq_ignore_ascii_case("img") {
        Some((VIRTUAL_STORAGE_TYPE_DEVICE_ISO, true))
    } else if ext.eq_ignore_ascii_case("vhd") {
        Some((VIRTUAL_STORAGE_TYPE_DEVICE_VHD, false))
    } else if ext.eq_ignore_ascii_case("vhdx") {
        Some((VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, false))
    } else {
        None
    }
}

fn to_wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Mounts a Windows `.iso`, `.img`, `.vhd`, or `.vhdx` image natively via `virtdisk.dll`.
///
/// Returns `Ok(Some(drive_root))` when a new drive letter appears, or `Ok(None)` if already mounted.
pub(super) fn mount_disk_image(image_path: &Path) -> Result<Option<PathBuf>, String> {
    let (device_id, read_only) = device_type_for_path(image_path)
        .ok_or_else(|| "Unsupported disk image format".to_owned())?;
    if !image_path.is_file() {
        return Err("Disk image file does not exist".to_owned());
    }

    let virtdisk = load_virtdisk()?;
    type OpenVirtualDiskFn = unsafe extern "system" fn(
        *mut VirtualStorageType,
        PCWSTR,
        u32,
        u32,
        *const OpenVirtualDiskParametersV1,
        *mut HANDLE,
    ) -> u32;
    type AttachVirtualDiskFn = unsafe extern "system" fn(
        HANDLE,
        *const c_void,
        u32,
        u32,
        *const c_void,
        *const c_void,
    ) -> u32;

    let open_ptr = unsafe { GetProcAddress(virtdisk.0, c"OpenVirtualDisk".as_ptr().cast()) }
        .ok_or_else(|| "OpenVirtualDisk unavailable".to_owned())?;
    let attach_ptr = unsafe { GetProcAddress(virtdisk.0, c"AttachVirtualDisk".as_ptr().cast()) }
        .ok_or_else(|| "AttachVirtualDisk unavailable".to_owned())?;

    let open_vd: OpenVirtualDiskFn = unsafe { std::mem::transmute(open_ptr) };
    let attach_vd: AttachVirtualDiskFn = unsafe { std::mem::transmute(attach_ptr) };

    let mut storage_type = VirtualStorageType {
        device_id,
        vendor_id: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let access_mask = if read_only {
        VIRTUAL_DISK_ACCESS_ATTACH_RO | VIRTUAL_DISK_ACCESS_GET_INFO
    } else {
        VIRTUAL_DISK_ACCESS_ALL
    };
    let params = OpenVirtualDiskParametersV1 {
        version: 1,
        rw_depth: 1,
    };
    let wide_path = to_wide_path(image_path);

    // SAFETY: GetLogicalDrives takes no arguments.
    let before_mask = unsafe { GetLogicalDrives() };
    let mut handle: HANDLE = null_mut();
    // SAFETY: All pointers reference valid stack structs or NUL-terminated UTF-16 buffers.
    let rc_open = unsafe {
        open_vd(
            &mut storage_type,
            wide_path.as_ptr(),
            access_mask,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            &params,
            &mut handle,
        )
    };
    if rc_open == ERROR_SHARING_VIOLATION || rc_open == ERROR_VIRTDISK_ALREADY_MOUNTED {
        return Ok(None);
    }
    if rc_open != ERROR_SUCCESS || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(format!("OpenVirtualDisk failed (code 0x{rc_open:08X})"));
    }
    let _guard = HandleGuard(handle);

    let attach_flags = if read_only {
        ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME | ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY
    } else {
        ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME
    };
    // SAFETY: `handle` is an open virtual disk handle owned by `_guard`.
    let rc_attach = unsafe { attach_vd(handle, null(), attach_flags, 0, null(), null()) };
    if rc_attach == ERROR_SHARING_VIOLATION
        || rc_attach == ERROR_VIRTDISK_ALREADY_MOUNTED
        || rc_attach == ERROR_DEVICE_IN_USE
    {
        return Ok(None);
    }
    if rc_attach != ERROR_SUCCESS {
        return Err(format!("AttachVirtualDisk failed (code 0x{rc_attach:08X})"));
    }

    for _ in 0..20 {
        // SAFETY: `GetLogicalDrives` returns current drive bitmask.
        let after_mask = unsafe { GetLogicalDrives() };
        if let Some(root) = detect_new_drive_root_from_masks(before_mask, after_mask) {
            return Ok(Some(root));
        }
        thread::sleep(Duration::from_millis(60));
    }
    Ok(None)
}

/// Resolves and detaches a mounted VHD/VHDX/ISO backing file for `root` via `virtdisk.dll`.
///
/// Returns `Ok(true)` if a virtual disk backing image was detached, or `Ok(false)` if `root`
/// has no virtual disk host dependency.
pub(super) fn detach_disk_image_by_drive(root: &Path) -> Result<bool, String> {
    let ch = extract_drive_letter(root)
        .ok_or_else(|| "Invalid drive root for virtual disk detach".to_owned())?;
    let virtdisk = load_virtdisk()?;

    let dev = format!(r"\\.\{ch}:");
    let wide_dev = to_wide_z(&dev);
    // SAFETY: Open volume handle with metadata access to query `GetStorageDependencyInformation`.
    let vol_h = unsafe {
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
    if vol_h.is_null() || vol_h == INVALID_HANDLE_VALUE {
        return Ok(false);
    }
    let vol_guard = HandleGuard(vol_h);

    let Some((storage_type, backing_path)) = query_virtual_disk_backing(&virtdisk, vol_guard.0)
    else {
        return Ok(false);
    };
    drop(vol_guard);

    detach_virtual_disk_file(&virtdisk, storage_type, &backing_path)
}

fn query_virtual_disk_backing(
    virtdisk: &ModuleGuard,
    vol_handle: HANDLE,
) -> Option<(VirtualStorageType, PathBuf)> {
    type GetDepFn = unsafe extern "system" fn(
        HANDLE,
        u32,
        u32,
        *mut c_void,
        *mut u32,
    ) -> u32;
    let dep_ptr = unsafe {
        GetProcAddress(virtdisk.0, c"GetStorageDependencyInformation".as_ptr().cast())
    }?;
    let get_dep: GetDepFn = unsafe { std::mem::transmute(dep_ptr) };

    let mut needed = 0_u32;
    let mut header = StorageDependencyInfoHeader {
        version: 2,
        number_entries: 0,
    };
    let rc0 = unsafe {
        get_dep(
            vol_handle,
            GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
            size_of::<StorageDependencyInfoHeader>() as u32,
            (&raw mut header).cast::<c_void>(),
            &mut needed,
        )
    };
    if rc0 != ERROR_INSUFFICIENT_BUFFER || needed < 64 || needed > 65_536 {
        return None;
    }

    let mut buf = vec![0_u8; needed as usize];
    buf[..4].copy_from_slice(&2_u32.to_ne_bytes());
    let mut used = needed;
    let rc = unsafe {
        get_dep(
            vol_handle,
            GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
            needed,
            buf.as_mut_ptr().cast::<c_void>(),
            &mut used,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }

    let hdr = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<StorageDependencyInfoHeader>()) };
    if hdr.number_entries == 0
        || buf.len()
            < size_of::<StorageDependencyInfoHeader>() + size_of::<StorageDependencyInfoType2>()
    {
        return None;
    }
    let entry_ptr = unsafe { buf.as_ptr().add(size_of::<StorageDependencyInfoHeader>()) };
    let entry = unsafe { std::ptr::read_unaligned(entry_ptr.cast::<StorageDependencyInfoType2>()) };

    let host_vol = read_wide_opt(entry.host_volume_name)?;
    let rel_path = read_wide_opt(entry.dependent_volume_relative_path)?;
    let combined = format!(
        "{}{}",
        host_vol.trim_end_matches('\\'),
        if rel_path.starts_with('\\') {
            rel_path
        } else {
            format!("\\{rel_path}")
        }
    );
    Some((entry.virtual_storage_type, PathBuf::from(combined)))
}

fn detach_virtual_disk_file(
    virtdisk: &ModuleGuard,
    mut storage_type: VirtualStorageType,
    backing_path: &Path,
) -> Result<bool, String> {
    type OpenVirtualDiskFn = unsafe extern "system" fn(
        *mut VirtualStorageType,
        PCWSTR,
        u32,
        u32,
        *const OpenVirtualDiskParametersV1,
        *mut HANDLE,
    ) -> u32;
    type DetachVirtualDiskFn = unsafe extern "system" fn(HANDLE, u32, u32) -> u32;

    let open_ptr = unsafe { GetProcAddress(virtdisk.0, c"OpenVirtualDisk".as_ptr().cast()) }
        .ok_or_else(|| "OpenVirtualDisk unavailable".to_owned())?;
    let detach_ptr = unsafe { GetProcAddress(virtdisk.0, c"DetachVirtualDisk".as_ptr().cast()) }
        .ok_or_else(|| "DetachVirtualDisk unavailable".to_owned())?;

    let open_vd: OpenVirtualDiskFn = unsafe { std::mem::transmute(open_ptr) };
    let detach_vd: DetachVirtualDiskFn = unsafe { std::mem::transmute(detach_ptr) };

    let wide = to_wide_path(backing_path);
    let params = OpenVirtualDiskParametersV1 {
        version: 1,
        rw_depth: 1,
    };
    let mut handle: HANDLE = null_mut();
    let rc_open = unsafe {
        open_vd(
            &mut storage_type,
            wide.as_ptr(),
            VIRTUAL_DISK_ACCESS_DETACH,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            &params,
            &mut handle,
        )
    };
    if rc_open != ERROR_SUCCESS || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(format!("OpenVirtualDisk(detach) failed (code 0x{rc_open:08X})"));
    }
    let _guard = HandleGuard(handle);
    let rc_detach = unsafe { detach_vd(handle, DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
    if rc_detach == ERROR_SUCCESS {
        Ok(true)
    } else {
        Err(format!("DetachVirtualDisk failed (code 0x{rc_detach:08X})"))
    }
}

fn read_wide_opt(ptr: *mut u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0_usize;
    while len < 32_768 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    Some(String::from_utf16_lossy(slice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountable_disk_image_path_matches_iso_img_vhd_vhdx_case_insensitively() {
        assert!(is_mountable_disk_image_path(Path::new("win11.iso")));
        assert!(is_mountable_disk_image_path(Path::new("C:\\Images\\SETUP.ISO")));
        assert!(is_mountable_disk_image_path(Path::new("backup.img")));
        assert!(is_mountable_disk_image_path(Path::new("disk.vhd")));
        assert!(is_mountable_disk_image_path(Path::new("vm_data.VHDX")));
        assert!(!is_mountable_disk_image_path(Path::new("archive.zip")));
        assert!(!is_mountable_disk_image_path(Path::new("notes.txt")));
        assert!(!is_mountable_disk_image_path(Path::new("no_ext")));
    }

    #[test]
    fn detect_new_drive_root_from_masks_finds_added_letter() {
        let before = (1_u32 << 2) | (1_u32 << 5); // C:, F:
        let after = before | (1_u32 << 6); // + G:
        assert_eq!(
            detect_new_drive_root_from_masks(before, after),
            Some(PathBuf::from("G:\\"))
        );
        assert_eq!(detect_new_drive_root_from_masks(before, before), None);
    }
}

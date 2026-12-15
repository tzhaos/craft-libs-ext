//! Native Windows Portable Devices (WPD) COM integration for iOS (PTP/AFC) and Android (MTP).
//!
//! Uses direct STA COM vtables against built-in Windows WPD components
//! (`PortableDeviceManager`, `PortableDeviceFTM`, `PortableDeviceValues`,
//! `PortableDeviceKeyCollection`, `PortableDevicePropVariantCollection`) with zero
//! external crates and zero shell process spawns.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::S_OK;
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};

use super::win::{ComObj, ComStaGuard, to_wide_z};

/// Canonical WPD root object ID representing the portable device itself.
pub const WPD_OBJECT_ID_DEVICE: &str = "DEVICE";

/// High-level hardware category inferred from WPD friendly name / manufacturer / description.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NativePortableDeviceKind {
    Phone,
    Camera,
    MediaPlayer,
    #[default]
    Generic,
}

/// Discovered Windows Portable Device (iPhone, iPad, Android MTP phone/tablet, camera, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePortableDevice {
    pub device_id: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub description: String,
    pub kind: NativePortableDeviceKind,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub is_locked_or_empty: bool,
}

/// Single storage root, folder, or file entry inside a Windows Portable Device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePortableEntry {
    pub object_id: String,
    pub name: String,
    pub is_folder: bool,
    pub size_bytes: u64,
    pub modified_epoch: i64,
    pub can_delete: bool,
}

// ── WPD CLSIDs, IIDs, Content Types, and PROPERTYKEYs (Windows SDK 10.0.26100.0) ──

const CLSID_PORTABLE_DEVICE_MANAGER: GUID =
    GUID::from_u128(0x0af1_0cec_2ecd_4b92_9581_34f6_ae06_37f3);
const CLSID_PORTABLE_DEVICE_FTM: GUID =
    GUID::from_u128(0xf7c0_039a_4762_488a_b4b3_760e_f9a1_ba9b);
const CLSID_PORTABLE_DEVICE_VALUES: GUID =
    GUID::from_u128(0x0c15_d503_d017_47ce_9016_7b3f_9787_21cc);
const CLSID_PORTABLE_DEVICE_KEY_COLLECTION: GUID =
    GUID::from_u128(0xde2d_022d_2480_43be_97f0_d1fa_2cf9_8f4f);
const CLSID_PORTABLE_DEVICE_PROPVARIANT_COLLECTION: GUID =
    GUID::from_u128(0x08a9_9e2f_6d6d_4b80_af5a_baf2_bcbe_4cb9);

const IID_IPORTABLE_DEVICE_MANAGER: GUID =
    GUID::from_u128(0xa156_7595_4c2f_4574_a6fa_ecef_917b_9a40);
const IID_IPORTABLE_DEVICE: GUID =
    GUID::from_u128(0x625e_2df8_6392_4cf0_9ad1_3cfa_5f17_775c);
const IID_IPORTABLE_DEVICE_VALUES: GUID =
    GUID::from_u128(0x6848_f6f2_3155_4f86_b6f5_263e_eeab_3143);
const IID_IPORTABLE_DEVICE_KEY_COLLECTION: GUID =
    GUID::from_u128(0xdada_2357_e0ad_492e_98db_dd61_c53b_a353);
const IID_IPORTABLE_DEVICE_PROPVARIANT_COLLECTION: GUID =
    GUID::from_u128(0x89b2_e422_4f1b_4316_bcef_a44a_fea8_3eb3);
const IID_IPORTABLE_DEVICE_DATA_STREAM: GUID =
    GUID::from_u128(0x88e0_4db3_1012_4d64_9996_f703_a950_d3f4);

const WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT: GUID =
    GUID::from_u128(0x99ed_0160_17ff_4c44_9d98_1d7a_6f94_1921);
const WPD_CONTENT_TYPE_FOLDER: GUID =
    GUID::from_u128(0x27e2_e392_a111_48e0_ab0c_e177_05a0_5f85);
const WPD_CONTENT_TYPE_GENERIC_FILE: GUID =
    GUID::from_u128(0x0085_e0a6_8d34_45d7_bc5c_447e_59c7_3d48);

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: GUID,
    pid: u32,
}

const FMTID_CLIENT_INFO: GUID = GUID::from_u128(0x204d_9f0c_2292_4080_9f42_4066_4e70_f859);
const FMTID_OBJECT_PROPS: GUID = GUID::from_u128(0xef6b_490d_5cd8_437a_affc_da8b_60ee_4a3c);
const FMTID_STORAGE_PROPS: GUID = GUID::from_u128(0x01a3_057a_74d6_4e80_bea7_dc4c_212c_e50a);
const FMTID_RESOURCE_DEFAULT: GUID = GUID::from_u128(0xe81e_79be_34f0_41bf_b53f_f1a0_6ae8_7842);

const WPD_CLIENT_NAME: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 2 };
const WPD_CLIENT_MAJOR_VERSION: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 3 };
const WPD_CLIENT_MINOR_VERSION: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 4 };
const WPD_CLIENT_REVISION: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 5 };
const WPD_CLIENT_SECURITY_QOS: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 8 };
const WPD_CLIENT_DESIRED_ACCESS: PropertyKey = PropertyKey { fmtid: FMTID_CLIENT_INFO, pid: 9 };

const WPD_OBJECT_PARENT_ID: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 3 };
const WPD_OBJECT_NAME: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 4 };
const WPD_OBJECT_CONTENT_TYPE: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 7 };
const WPD_OBJECT_SIZE: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 11 };
const WPD_OBJECT_ORIGINAL_FILE_NAME: PropertyKey =
    PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 12 };
const WPD_OBJECT_DATE_MODIFIED: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 19 };
const WPD_OBJECT_CAN_DELETE: PropertyKey = PropertyKey { fmtid: FMTID_OBJECT_PROPS, pid: 26 };

const WPD_STORAGE_CAPACITY: PropertyKey = PropertyKey { fmtid: FMTID_STORAGE_PROPS, pid: 4 };
const WPD_STORAGE_FREE_SPACE_IN_BYTES: PropertyKey =
    PropertyKey { fmtid: FMTID_STORAGE_PROPS, pid: 5 };
const WPD_RESOURCE_DEFAULT: PropertyKey = PropertyKey { fmtid: FMTID_RESOURCE_DEFAULT, pid: 0 };

const STGM_READ: u32 = 0x0000_0000;
const STGC_DEFAULT: u32 = 0;
const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
const SECURITY_IMPERSONATION: u32 = 2 << 16;
const PORTABLE_DEVICE_DELETE_NO_RECURSION: u32 = 0;
const PORTABLE_DEVICE_DELETE_WITH_RECURSION: u32 = 1;

const VT_DATE: u16 = 7;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;

#[repr(C)]
#[derive(Clone, Copy)]
struct PropVariant {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    data0: u64,
    data1: u64,
}

impl PropVariant {
    const fn empty() -> Self {
        Self {
            vt: 0,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            data0: 0,
            data1: 0,
        }
    }

    fn borrowed_lpwstr(ptr: *const u16) -> Self {
        Self {
            vt: VT_LPWSTR,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            data0: ptr as u64,
            data1: 0,
        }
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn PropVariantClear(pvar: *mut PropVariant) -> HRESULT;
}

struct PropVariantGuard(PropVariant);

impl PropVariantGuard {
    const fn new() -> Self {
        Self(PropVariant::empty())
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by a COM `GetValue` call.
        unsafe {
            let _ = PropVariantClear(&mut self.0);
        }
    }
}

// ── Pure, testable helpers ──

/// Normalizes an empty/whitespace WPD parent object ID to canonical `"DEVICE"`.
#[must_use]
pub fn normalize_wpd_parent_id(parent_id: &str) -> &str {
    let trimmed = parent_id.trim();
    if trimmed.is_empty() {
        WPD_OBJECT_ID_DEVICE
    } else {
        trimmed
    }
}

/// Sanitizes an MTP/PTP object filename so it can be safely exported onto Windows NTFS/FAT.
#[must_use]
pub fn sanitize_portable_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "unnamed".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Classifies a WPD device into Phone / Camera / MediaPlayer / Generic from its descriptive strings.
#[must_use]
pub fn classify_portable_device_kind(
    friendly_name: &str,
    manufacturer: &str,
    description: &str,
) -> NativePortableDeviceKind {
    let combined = format!(
        "{} {} {}",
        friendly_name.to_ascii_lowercase(),
        manufacturer.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    const PHONE_MARKERS: &[&str] = &[
        "iphone", "ipad", "apple", "android", "phone", "pixel", "galaxy", "samsung", "xiaomi",
        "redmi", "huawei", "honor", "oppo", "vivo", "oneplus", "realme", "motorola", "nothing",
        "meizu", "nubia",
    ];
    if PHONE_MARKERS.iter().any(|m| combined.contains(m)) {
        return NativePortableDeviceKind::Phone;
    }
    const CAMERA_MARKERS: &[&str] = &[
        "camera", "canon", "nikon", "fujifilm", "lumix", "panasonic", "olympus", "leica", "gopro",
        "dji", "insta360", "eos", "dsc", "ilce",
    ];
    if CAMERA_MARKERS.iter().any(|m| combined.contains(m)) {
        return NativePortableDeviceKind::Camera;
    }
    const MEDIA_MARKERS: &[&str] = &["walkman", "ipod", "kindle", "mp3", "audio", "recorder"];
    if MEDIA_MARKERS.iter().any(|m| combined.contains(m)) {
        return NativePortableDeviceKind::MediaPlayer;
    }
    NativePortableDeviceKind::Generic
}

/// Converts a Windows OLE `VT_DATE` (`f64` days since 1899-12-30) to Unix epoch seconds.
#[must_use]
pub(crate) fn ole_date_to_unix_epoch(ole_days: f64) -> i64 {
    if !ole_days.is_finite() || ole_days <= 0.0 {
        return 0;
    }
    ((ole_days - 25_569.0) * 86_400.0).round() as i64
}

/// Converts a Windows `FILETIME` (100ns ticks since 1601-01-01) to Unix epoch seconds.
#[must_use]
pub(crate) fn filetime_to_unix_epoch(ft: u64) -> i64 {
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let secs = ft / 10_000_000;
    secs.saturating_sub(EPOCH_DIFF_SECS) as i64
}

// ── Low-level COM vtable helpers ──

unsafe fn vtbl_fn(obj: *mut c_void, slot: usize) -> *const c_void {
    // SAFETY: Caller guarantees `obj` is a valid non-null COM interface pointer and `slot` is in bounds.
    unsafe {
        let vtbl = *(obj as *const *const *const c_void);
        *vtbl.add(slot)
    }
}

unsafe fn com_create(clsid: &GUID, iid: &GUID) -> Result<ComObj, HRESULT> {
    let mut ptr: *mut c_void = null_mut();
    // SAFETY: Standard COM activation on an STA-initialized thread.
    let hr = unsafe { CoCreateInstance(clsid, null_mut(), CLSCTX_INPROC_SERVER, iid, &mut ptr) };
    if hr < 0 || ptr.is_null() {
        Err(hr)
    } else {
        Ok(ComObj(ptr))
    }
}

unsafe fn take_cotask_wstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: `ptr` is a NUL-terminated UTF-16 string allocated via COM `CoTaskMemAlloc`.
    unsafe {
        let mut len = 0usize;
        while len < 32_768 && *ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr.cast());
        s
    }
}

unsafe fn hr_err(op: &str, hr: HRESULT) -> String {
    format!("{op} failed (hr=0x{:08X})", hr as u32)
}

unsafe fn values_set_str(values: *mut c_void, key: &PropertyKey, val: &str) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, PCWSTR) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::SetStringValue` is vtable slot 7.
        unsafe { std::mem::transmute(vtbl_fn(values, 7)) };
    let wide = to_wide_z(val);
    unsafe { f(values, key, wide.as_ptr()) }
}

unsafe fn values_set_u32(values: *mut c_void, key: &PropertyKey, val: u32) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, u32) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::SetUnsignedIntegerValue` is vtable slot 9.
        unsafe { std::mem::transmute(vtbl_fn(values, 9)) };
    unsafe { f(values, key, val) }
}

unsafe fn values_set_u64(values: *mut c_void, key: &PropertyKey, val: u64) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, u64) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::SetUnsignedLargeIntegerValue` is vtable slot 13.
        unsafe { std::mem::transmute(vtbl_fn(values, 13)) };
    unsafe { f(values, key, val) }
}

unsafe fn values_set_guid(values: *mut c_void, key: &PropertyKey, val: &GUID) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *const GUID) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::SetGuidValue` is vtable slot 27.
        unsafe { std::mem::transmute(vtbl_fn(values, 27)) };
    unsafe { f(values, key, val) }
}

unsafe fn values_get_str(values: *mut c_void, key: &PropertyKey) -> Option<String> {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PWSTR) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::GetStringValue` is vtable slot 8.
        unsafe { std::mem::transmute(vtbl_fn(values, 8)) };
    let mut raw: PWSTR = null_mut();
    let hr = unsafe { f(values, key, &mut raw) };
    if hr >= 0 && !raw.is_null() {
        Some(unsafe { take_cotask_wstr(raw) })
    } else {
        None
    }
}

unsafe fn values_get_u64(values: *mut c_void, key: &PropertyKey) -> Option<u64> {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut u64) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::GetUnsignedLargeIntegerValue` is vtable slot 14.
        unsafe { std::mem::transmute(vtbl_fn(values, 14)) };
    let mut val = 0u64;
    let hr = unsafe { f(values, key, &mut val) };
    (hr >= 0).then_some(val)
}

unsafe fn values_get_bool(values: *mut c_void, key: &PropertyKey) -> Option<bool> {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut i32) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::GetBoolValue` is vtable slot 24.
        unsafe { std::mem::transmute(vtbl_fn(values, 24)) };
    let mut val = 0i32;
    let hr = unsafe { f(values, key, &mut val) };
    (hr >= 0).then_some(val != 0)
}

unsafe fn values_get_guid(values: *mut c_void, key: &PropertyKey) -> Option<GUID> {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut GUID) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::GetGuidValue` is vtable slot 28.
        unsafe { std::mem::transmute(vtbl_fn(values, 28)) };
    let mut guid = GUID::from_u128(0);
    let hr = unsafe { f(values, key, &mut guid) };
    (hr >= 0).then_some(guid)
}

unsafe fn values_get_modified_epoch(values: *mut c_void) -> i64 {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> HRESULT =
        // SAFETY: `IPortableDeviceValues::GetValue` is vtable slot 6.
        unsafe { std::mem::transmute(vtbl_fn(values, 6)) };
    let mut pv = PropVariantGuard::new();
    let hr = unsafe { f(values, &WPD_OBJECT_DATE_MODIFIED, &mut pv.0) };
    if hr < 0 {
        return 0;
    }
    match pv.0.vt {
        VT_DATE => ole_date_to_unix_epoch(f64::from_bits(pv.0.data0)),
        VT_FILETIME => filetime_to_unix_epoch(pv.0.data0),
        _ => 0,
    }
}

unsafe fn key_collection_add(keys: *mut c_void, key: &PropertyKey) {
    let f: unsafe extern "system" fn(*mut c_void, *const PropertyKey) -> HRESULT =
        // SAFETY: `IPortableDeviceKeyCollection::Add` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(keys, 5)) };
    let _ = unsafe { f(keys, key) };
}

unsafe fn build_client_info(write_access: bool) -> Result<ComObj, String> {
    let values = unsafe { com_create(&CLSID_PORTABLE_DEVICE_VALUES, &IID_IPORTABLE_DEVICE_VALUES) }
        .map_err(|hr| unsafe { hr_err("CoCreateInstance(PortableDeviceValues)", hr) })?;
    unsafe {
        let _ = values_set_str(values.0, &WPD_CLIENT_NAME, "FileCraft");
        let _ = values_set_u32(values.0, &WPD_CLIENT_MAJOR_VERSION, 1);
        let _ = values_set_u32(values.0, &WPD_CLIENT_MINOR_VERSION, 3);
        let _ = values_set_u32(values.0, &WPD_CLIENT_REVISION, 0);
        let _ = values_set_u32(values.0, &WPD_CLIENT_SECURITY_QOS, SECURITY_IMPERSONATION);
        let access = if write_access {
            GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS
        } else {
            GENERIC_READ_ACCESS
        };
        let _ = values_set_u32(values.0, &WPD_CLIENT_DESIRED_ACCESS, access);
    }
    Ok(values)
}

unsafe fn open_device(device_id: &str, write_access: bool) -> Result<ComObj, String> {
    let dev = unsafe { com_create(&CLSID_PORTABLE_DEVICE_FTM, &IID_IPORTABLE_DEVICE) }
        .map_err(|hr| unsafe { hr_err("CoCreateInstance(PortableDeviceFTM)", hr) })?;
    let client_info = unsafe { build_client_info(write_access)? };
    let f_open: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDevice::Open` is vtable slot 3.
        unsafe { std::mem::transmute(vtbl_fn(dev.0, 3)) };
    let wide_id = to_wide_z(device_id);
    let hr = unsafe { f_open(dev.0, wide_id.as_ptr(), client_info.0) };
    if hr < 0 {
        return Err(unsafe { hr_err("IPortableDevice::Open", hr) });
    }
    Ok(dev)
}

unsafe fn device_content(dev: *mut c_void) -> Result<ComObj, String> {
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDevice::Content` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(dev, 5)) };
    let mut ptr: *mut c_void = null_mut();
    let hr = unsafe { f(dev, &mut ptr) };
    if hr < 0 || ptr.is_null() {
        return Err(unsafe { hr_err("IPortableDevice::Content", hr) });
    }
    Ok(ComObj(ptr))
}

unsafe fn content_properties(content: *mut c_void) -> Result<ComObj, String> {
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::Properties` is vtable slot 4.
        unsafe { std::mem::transmute(vtbl_fn(content, 4)) };
    let mut ptr: *mut c_void = null_mut();
    let hr = unsafe { f(content, &mut ptr) };
    if hr < 0 || ptr.is_null() {
        return Err(unsafe { hr_err("IPortableDeviceContent::Properties", hr) });
    }
    Ok(ComObj(ptr))
}

unsafe fn content_resources(content: *mut c_void) -> Result<ComObj, String> {
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::Transfer` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(content, 5)) };
    let mut ptr: *mut c_void = null_mut();
    let hr = unsafe { f(content, &mut ptr) };
    if hr < 0 || ptr.is_null() {
        return Err(unsafe { hr_err("IPortableDeviceContent::Transfer", hr) });
    }
    Ok(ComObj(ptr))
}

unsafe fn enum_child_object_ids(
    content: *mut c_void,
    parent_id: &str,
) -> Result<Vec<String>, String> {
    let f_enum: unsafe extern "system" fn(
        *mut c_void,
        u32,
        PCWSTR,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::EnumObjects` is vtable slot 3.
        unsafe { std::mem::transmute(vtbl_fn(content, 3)) };
    let wide_parent = to_wide_z(normalize_wpd_parent_id(parent_id));
    let mut enum_ptr: *mut c_void = null_mut();
    let hr = unsafe { f_enum(content, 0, wide_parent.as_ptr(), null_mut(), &mut enum_ptr) };
    if hr < 0 || enum_ptr.is_null() {
        return Err(unsafe { hr_err("IPortableDeviceContent::EnumObjects", hr) });
    }
    let enum_obj = ComObj(enum_ptr);
    let f_next: unsafe extern "system" fn(*mut c_void, u32, *mut PWSTR, *mut u32) -> HRESULT =
        // SAFETY: `IEnumPortableDeviceObjectIDs::Next` is vtable slot 3.
        unsafe { std::mem::transmute(vtbl_fn(enum_obj.0, 3)) };

    let mut ids = Vec::new();
    let mut batch: [PWSTR; 32] = [null_mut(); 32];
    loop {
        let mut fetched = 0u32;
        let hr_next = unsafe { f_next(enum_obj.0, batch.len() as u32, batch.as_mut_ptr(), &mut fetched) };
        if hr_next < 0 || fetched == 0 {
            break;
        }
        for raw in batch.iter_mut().take(fetched as usize) {
            let s = unsafe { take_cotask_wstr(*raw) };
            *raw = null_mut();
            if !s.is_empty() {
                ids.push(s);
            }
        }
        if hr_next != S_OK {
            break;
        }
    }
    Ok(ids)
}

unsafe fn query_object_values(
    props: *mut c_void,
    object_id: &str,
    keys: *mut c_void,
) -> Option<ComObj> {
    let f: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDeviceProperties::GetValues` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(props, 5)) };
    let wide_id = to_wide_z(object_id);
    let mut out_ptr: *mut c_void = null_mut();
    let hr = unsafe { f(props, wide_id.as_ptr(), keys, &mut out_ptr) };
    if hr < 0 || out_ptr.is_null() {
        None
    } else {
        Some(ComObj(out_ptr))
    }
}

unsafe fn manager_query_string(
    mgr: *mut c_void,
    slot: usize,
    dev_id: PCWSTR,
) -> String {
    let f: unsafe extern "system" fn(*mut c_void, PCWSTR, PWSTR, *mut u32) -> HRESULT =
        // SAFETY: Slots 5, 6, 7 of `IPortableDeviceManager` share identical `(dev_id, buf, &len)` ABI.
        unsafe { std::mem::transmute(vtbl_fn(mgr, slot)) };
    let mut len = 0u32;
    let hr = unsafe { f(mgr, dev_id, null_mut(), &mut len) };
    if hr < 0 || len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize];
    let hr2 = unsafe { f(mgr, dev_id, buf.as_mut_ptr(), &mut len) };
    if hr2 < 0 {
        return String::new();
    }
    let trimmed_len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..trimmed_len]).trim().to_owned()
}

unsafe fn probe_device_storage_totals(device_id: &str) -> (u64, u64, bool) {
    let Ok(dev) = (unsafe { open_device(device_id, false) }) else {
        return (0, 0, true);
    };
    let Ok(content) = (unsafe { device_content(dev.0) }) else {
        return (0, 0, true);
    };
    let Ok(root_children) = (unsafe { enum_child_object_ids(content.0, WPD_OBJECT_ID_DEVICE) })
    else {
        return (0, 0, true);
    };
    if root_children.is_empty() {
        return (0, 0, true);
    }
    let Ok(props) = (unsafe { content_properties(content.0) }) else {
        return (0, 0, false);
    };
    let Ok(keys) = (unsafe {
        com_create(
            &CLSID_PORTABLE_DEVICE_KEY_COLLECTION,
            &IID_IPORTABLE_DEVICE_KEY_COLLECTION,
        )
    }) else {
        return (0, 0, false);
    };
    unsafe {
        key_collection_add(keys.0, &WPD_STORAGE_CAPACITY);
        key_collection_add(keys.0, &WPD_STORAGE_FREE_SPACE_IN_BYTES);
    }
    let mut total = 0u64;
    let mut free = 0u64;
    for child_id in &root_children {
        if let Some(vals) = unsafe { query_object_values(props.0, child_id, keys.0) } {
            total = total.saturating_add(unsafe {
                values_get_u64(vals.0, &WPD_STORAGE_CAPACITY).unwrap_or(0)
            });
            free = free.saturating_add(unsafe {
                values_get_u64(vals.0, &WPD_STORAGE_FREE_SPACE_IN_BYTES).unwrap_or(0)
            });
        }
    }
    (total, free, false)
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn is_folder_content_type(ctype: Option<GUID>) -> bool {
    ctype.is_some_and(|g| {
        guid_eq(&g, &WPD_CONTENT_TYPE_FOLDER) || guid_eq(&g, &WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT)
    })
}

// ── Public WPD Operations ──

/// Discovers all connected Windows Portable Devices (iOS/Android MTP/PTP phones, cameras, etc.).
///
/// Returns an empty list cleanly if WPD is unavailable or no devices are attached.
#[must_use]
pub fn native_discover_portable_devices() -> Vec<NativePortableDevice> {
    let _com = ComStaGuard::enter();
    let Ok(mgr) = (unsafe {
        com_create(&CLSID_PORTABLE_DEVICE_MANAGER, &IID_IPORTABLE_DEVICE_MANAGER)
    }) else {
        return Vec::new();
    };

    // Refresh device list first so freshly connected/unlocked phones are picked up immediately.
    let f_refresh: unsafe extern "system" fn(*mut c_void) -> HRESULT =
        // SAFETY: `IPortableDeviceManager::RefreshDeviceList` is vtable slot 4.
        unsafe { std::mem::transmute(vtbl_fn(mgr.0, 4)) };
    let _ = unsafe { f_refresh(mgr.0) };

    let f_get_devices: unsafe extern "system" fn(*mut c_void, *mut PWSTR, *mut u32) -> HRESULT =
        // SAFETY: `IPortableDeviceManager::GetDevices` is vtable slot 3.
        unsafe { std::mem::transmute(vtbl_fn(mgr.0, 3)) };
    let mut count = 0u32;
    let hr = unsafe { f_get_devices(mgr.0, null_mut(), &mut count) };
    if hr < 0 || count == 0 {
        return Vec::new();
    }

    let mut raw_ids = vec![null_mut(); count as usize];
    let hr2 = unsafe { f_get_devices(mgr.0, raw_ids.as_mut_ptr(), &mut count) };
    if hr2 < 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    for raw in raw_ids.into_iter().take(count as usize) {
        if raw.is_null() {
            continue;
        }
        let friendly = unsafe { manager_query_string(mgr.0, 5, raw) };
        let description = unsafe { manager_query_string(mgr.0, 6, raw) };
        let manufacturer = unsafe { manager_query_string(mgr.0, 7, raw) };
        let device_id = unsafe { take_cotask_wstr(raw) };
        if device_id.is_empty() {
            continue;
        }
        let display_name = if !friendly.is_empty() {
            friendly
        } else if !description.is_empty() {
            description.clone()
        } else {
            "Portable Device".to_owned()
        };
        let kind = classify_portable_device_kind(&display_name, &manufacturer, &description);
        let (total_bytes, free_bytes, is_locked_or_empty) =
            unsafe { probe_device_storage_totals(&device_id) };
        out.push(NativePortableDevice {
            device_id,
            friendly_name: display_name,
            manufacturer,
            description,
            kind,
            total_bytes,
            free_bytes,
            is_locked_or_empty,
        });
    }
    out.sort_by(|a, b| {
        a.friendly_name
            .to_ascii_lowercase()
            .cmp(&b.friendly_name.to_ascii_lowercase())
    });
    out
}

unsafe fn build_listing_keys() -> Result<ComObj, String> {
    let keys = unsafe {
        com_create(
            &CLSID_PORTABLE_DEVICE_KEY_COLLECTION,
            &IID_IPORTABLE_DEVICE_KEY_COLLECTION,
        )
    }
    .map_err(|hr| unsafe { hr_err("CoCreateInstance(KeyCollection)", hr) })?;
    unsafe {
        key_collection_add(keys.0, &WPD_OBJECT_NAME);
        key_collection_add(keys.0, &WPD_OBJECT_ORIGINAL_FILE_NAME);
        key_collection_add(keys.0, &WPD_OBJECT_CONTENT_TYPE);
        key_collection_add(keys.0, &WPD_OBJECT_SIZE);
        key_collection_add(keys.0, &WPD_OBJECT_DATE_MODIFIED);
        key_collection_add(keys.0, &WPD_OBJECT_CAN_DELETE);
    }
    Ok(keys)
}

/// Lists direct child storage roots, folders, and files under `parent_object_id` (`"DEVICE"` for root).
pub fn native_list_portable_objects(
    device_id: &str,
    parent_object_id: &str,
) -> Result<Vec<NativePortableEntry>, String> {
    let _com = ComStaGuard::enter();
    let dev = unsafe { open_device(device_id, false)? };
    let content = unsafe { device_content(dev.0)? };
    let props = unsafe { content_properties(content.0)? };
    let keys = unsafe { build_listing_keys()? };
    let child_ids = unsafe { enum_child_object_ids(content.0, parent_object_id)? };

    let mut entries = Vec::with_capacity(child_ids.len());
    for obj_id in child_ids {
        let Some(vals) = (unsafe { query_object_values(props.0, &obj_id, keys.0) }) else {
            continue;
        };
        let orig_name = unsafe { values_get_str(vals.0, &WPD_OBJECT_ORIGINAL_FILE_NAME) }
            .filter(|s| !s.trim().is_empty());
        let obj_name =
            unsafe { values_get_str(vals.0, &WPD_OBJECT_NAME) }.filter(|s| !s.trim().is_empty());
        let name = orig_name.or(obj_name).unwrap_or_else(|| obj_id.clone());
        let content_type = unsafe { values_get_guid(vals.0, &WPD_OBJECT_CONTENT_TYPE) };
        let is_folder = is_folder_content_type(content_type);
        let size_bytes = if is_folder {
            0
        } else {
            unsafe { values_get_u64(vals.0, &WPD_OBJECT_SIZE).unwrap_or(0) }
        };
        let modified_epoch = unsafe { values_get_modified_epoch(vals.0) };
        let can_delete = unsafe { values_get_bool(vals.0, &WPD_OBJECT_CAN_DELETE).unwrap_or(false) };
        entries.push(NativePortableEntry {
            object_id: obj_id,
            name,
            is_folder,
            size_bytes,
            modified_epoch,
            can_delete,
        });
    }
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(entries)
}

unsafe fn stream_export_single_file(
    resources: *mut c_void,
    object_id: &str,
    dest_path: &Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".to_owned());
    }
    let f_get_stream: unsafe extern "system" fn(
        *mut c_void,
        PCWSTR,
        *const PropertyKey,
        u32,
        *mut u32,
        *mut *mut c_void,
    ) -> HRESULT =
        // SAFETY: `IPortableDeviceResources::GetStream` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(resources, 5)) };

    let wide_id = to_wide_z(object_id);
    let mut optimal_buf = 0u32;
    let mut stream_ptr: *mut c_void = null_mut();
    let hr = unsafe {
        f_get_stream(
            resources,
            wide_id.as_ptr(),
            &WPD_RESOURCE_DEFAULT,
            STGM_READ,
            &mut optimal_buf,
            &mut stream_ptr,
        )
    };
    if hr < 0 || stream_ptr.is_null() {
        return Err(unsafe { hr_err("IPortableDeviceResources::GetStream", hr) });
    }
    let stream = ComObj(stream_ptr);
    let f_read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> HRESULT =
        // SAFETY: `IStream::Read` is vtable slot 3.
        unsafe { std::mem::transmute(vtbl_fn(stream.0, 3)) };

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut out_file = File::create(dest_path).map_err(|e| e.to_string())?;
    let chunk_len = optimal_buf.clamp(64 * 1024, 1024 * 1024) as usize;
    let mut buf = vec![0u8; chunk_len];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(out_file);
            let _ = std::fs::remove_file(dest_path);
            return Err("Cancelled".to_owned());
        }
        let mut bytes_read = 0u32;
        let hr_r = unsafe {
            f_read(
                stream.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut bytes_read,
            )
        };
        if hr_r < 0 {
            drop(out_file);
            let _ = std::fs::remove_file(dest_path);
            return Err(unsafe { hr_err("IStream::Read", hr_r) });
        }
        if bytes_read == 0 {
            break;
        }
        out_file
            .write_all(&buf[..bytes_read as usize])
            .map_err(|e| e.to_string())?;
        total = total.saturating_add(u64::from(bytes_read));
    }
    Ok(total)
}

unsafe fn export_folder_recursive(
    content: *mut c_void,
    props: *mut c_void,
    resources: *mut c_void,
    keys: *mut c_void,
    folder_id: &str,
    dest_dir: &Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".to_owned());
    }
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let child_ids = unsafe { enum_child_object_ids(content, folder_id)? };
    let mut total = 0u64;
    for child_id in child_ids {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".to_owned());
        }
        let Some(vals) = (unsafe { query_object_values(props, &child_id, keys) }) else {
            continue;
        };
        let name = unsafe { values_get_str(vals.0, &WPD_OBJECT_ORIGINAL_FILE_NAME) }
            .filter(|s| !s.trim().is_empty())
            .or_else(|| unsafe { values_get_str(vals.0, &WPD_OBJECT_NAME) })
            .unwrap_or_else(|| child_id.clone());
        let safe_name = sanitize_portable_filename(&name);
        let ctype = unsafe { values_get_guid(vals.0, &WPD_OBJECT_CONTENT_TYPE) };
        let child_is_folder = is_folder_content_type(ctype);
        let target = dest_dir.join(safe_name);
        if child_is_folder {
            let sub = unsafe {
                export_folder_recursive(content, props, resources, keys, &child_id, &target, cancel)?
            };
            total = total.saturating_add(sub);
        } else {
            let written = unsafe { stream_export_single_file(resources, &child_id, &target, cancel)? };
            total = total.saturating_add(written);
        }
    }
    Ok(total)
}

/// Exports a single WPD file or recursively exports a WPD folder to `dest_path`.
pub fn native_export_portable_object(
    device_id: &str,
    object_id: &str,
    is_folder: bool,
    dest_path: &Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let _com = ComStaGuard::enter();
    let dev = unsafe { open_device(device_id, false)? };
    let content = unsafe { device_content(dev.0)? };
    let resources = unsafe { content_resources(content.0)? };
    if is_folder {
        let props = unsafe { content_properties(content.0)? };
        let keys = unsafe { build_listing_keys()? };
        unsafe {
            export_folder_recursive(
                content.0,
                props.0,
                resources.0,
                keys.0,
                object_id,
                dest_path,
                cancel,
            )
        }
    } else {
        unsafe { stream_export_single_file(resources.0, object_id, dest_path, cancel) }
    }
}

/// Imports a local file into a writable MTP folder on a portable device.
pub fn native_import_file_to_portable(
    device_id: &str,
    parent_object_id: &str,
    src_file: &Path,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".to_owned());
    }
    let meta = std::fs::metadata(src_file).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Source path is not a regular file".to_owned());
    }
    let file_name = src_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| "Invalid source filename".to_owned())?;

    let _com = ComStaGuard::enter();
    let dev = unsafe { open_device(device_id, true)? };
    let content = unsafe { device_content(dev.0)? };
    let vals = unsafe { com_create(&CLSID_PORTABLE_DEVICE_VALUES, &IID_IPORTABLE_DEVICE_VALUES) }
        .map_err(|hr| unsafe { hr_err("CoCreateInstance(PortableDeviceValues)", hr) })?;
    unsafe {
        let _ = values_set_str(vals.0, &WPD_OBJECT_PARENT_ID, normalize_wpd_parent_id(parent_object_id));
        let _ = values_set_str(vals.0, &WPD_OBJECT_NAME, &file_name);
        let _ = values_set_str(vals.0, &WPD_OBJECT_ORIGINAL_FILE_NAME, &file_name);
        let _ = values_set_u64(vals.0, &WPD_OBJECT_SIZE, meta.len());
        let _ = values_set_guid(vals.0, &WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_GENERIC_FILE);
    }

    let f_create: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut *mut c_void,
        *mut u32,
        *mut PWSTR,
    ) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::CreateObjectWithPropertiesAndData` is vtable slot 7.
        unsafe { std::mem::transmute(vtbl_fn(content.0, 7)) };
    let mut raw_stream: *mut c_void = null_mut();
    let mut optimal_write = 0u32;
    let hr = unsafe { f_create(content.0, vals.0, &mut raw_stream, &mut optimal_write, null_mut()) };
    if hr < 0 || raw_stream.is_null() {
        return Err(format!(
            "Device refused file upload (read-only storage or unsupported format, hr=0x{:08X})",
            hr as u32
        ));
    }
    let stream_obj = ComObj(raw_stream);
    let f_qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IUnknown::QueryInterface` is vtable slot 0.
        unsafe { std::mem::transmute(vtbl_fn(stream_obj.0, 0)) };
    let mut data_stream_ptr: *mut c_void = null_mut();
    let hr_qi = unsafe { f_qi(stream_obj.0, &IID_IPORTABLE_DEVICE_DATA_STREAM, &mut data_stream_ptr) };
    let data_stream = if hr_qi >= 0 && !data_stream_ptr.is_null() {
        ComObj(data_stream_ptr)
    } else {
        stream_obj
    };

    let f_write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> HRESULT =
        // SAFETY: `IStream::Write` is vtable slot 4.
        unsafe { std::mem::transmute(vtbl_fn(data_stream.0, 4)) };
    let f_commit: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
        // SAFETY: `IStream::Commit` is vtable slot 8.
        unsafe { std::mem::transmute(vtbl_fn(data_stream.0, 8)) };

    let mut file = File::open(src_file).map_err(|e| e.to_string())?;
    let chunk = optimal_write.clamp(64 * 1024, 1024 * 1024) as usize;
    let mut buf = vec![0u8; chunk];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".to_owned());
        }
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let mut written = 0u32;
        let hr_w = unsafe { f_write(data_stream.0, buf.as_ptr().cast(), n as u32, &mut written) };
        if hr_w < 0 {
            return Err(unsafe { hr_err("IStream::Write", hr_w) });
        }
    }
    let hr_c = unsafe { f_commit(data_stream.0, STGC_DEFAULT) };
    if hr_c < 0 {
        return Err(unsafe { hr_err("IStream::Commit", hr_c) });
    }
    if hr_qi >= 0 {
        let f_obj_id: unsafe extern "system" fn(*mut c_void, *mut PWSTR) -> HRESULT =
            // SAFETY: `IPortableDeviceDataStream::GetObjectID` is vtable slot 14.
            unsafe { std::mem::transmute(vtbl_fn(data_stream.0, 14)) };
        let mut new_id: PWSTR = null_mut();
        if unsafe { f_obj_id(data_stream.0, &mut new_id) } >= 0 && !new_id.is_null() {
            return Ok(unsafe { take_cotask_wstr(new_id) });
        }
    }
    Ok(String::new())
}

/// Creates a new folder on a writable MTP device under `parent_object_id`.
pub fn native_create_portable_folder(
    device_id: &str,
    parent_object_id: &str,
    name: &str,
) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Folder name cannot be empty".to_owned());
    }
    let _com = ComStaGuard::enter();
    let dev = unsafe { open_device(device_id, true)? };
    let content = unsafe { device_content(dev.0)? };
    let vals = unsafe { com_create(&CLSID_PORTABLE_DEVICE_VALUES, &IID_IPORTABLE_DEVICE_VALUES) }
        .map_err(|hr| unsafe { hr_err("CoCreateInstance(PortableDeviceValues)", hr) })?;
    unsafe {
        let _ = values_set_str(vals.0, &WPD_OBJECT_PARENT_ID, normalize_wpd_parent_id(parent_object_id));
        let _ = values_set_str(vals.0, &WPD_OBJECT_NAME, trimmed);
        let _ = values_set_str(vals.0, &WPD_OBJECT_ORIGINAL_FILE_NAME, trimmed);
        let _ = values_set_guid(vals.0, &WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_FOLDER);
    }
    let f_create: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut PWSTR) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::CreateObjectWithPropertiesOnly` is vtable slot 6.
        unsafe { std::mem::transmute(vtbl_fn(content.0, 6)) };
    let mut new_id: PWSTR = null_mut();
    let hr = unsafe { f_create(content.0, vals.0, &mut new_id) };
    if hr < 0 {
        return Err(unsafe { hr_err("CreateObjectWithPropertiesOnly", hr) });
    }
    Ok(unsafe { take_cotask_wstr(new_id) })
}

/// Deletes an object (or recursively deletes a folder) on a portable device.
pub fn native_delete_portable_object(
    device_id: &str,
    object_id: &str,
    recursive: bool,
) -> Result<(), String> {
    let _com = ComStaGuard::enter();
    let dev = unsafe { open_device(device_id, true)? };
    let content = unsafe { device_content(dev.0)? };
    let pv_coll = unsafe {
        com_create(
            &CLSID_PORTABLE_DEVICE_PROPVARIANT_COLLECTION,
            &IID_IPORTABLE_DEVICE_PROPVARIANT_COLLECTION,
        )
    }
    .map_err(|hr| unsafe { hr_err("CoCreateInstance(PropVariantCollection)", hr) })?;

    let wide_id = to_wide_z(object_id);
    let pv = PropVariant::borrowed_lpwstr(wide_id.as_ptr());
    let f_add: unsafe extern "system" fn(*mut c_void, *const PropVariant) -> HRESULT =
        // SAFETY: `IPortableDevicePropVariantCollection::Add` is vtable slot 5.
        unsafe { std::mem::transmute(vtbl_fn(pv_coll.0, 5)) };
    let hr_add = unsafe { f_add(pv_coll.0, &pv) };
    if hr_add < 0 {
        return Err(unsafe { hr_err("PropVariantCollection::Add", hr_add) });
    }

    let f_del: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *mut *mut c_void) -> HRESULT =
        // SAFETY: `IPortableDeviceContent::Delete` is vtable slot 8.
        unsafe { std::mem::transmute(vtbl_fn(content.0, 8)) };
    let flags = if recursive {
        PORTABLE_DEVICE_DELETE_WITH_RECURSION
    } else {
        PORTABLE_DEVICE_DELETE_NO_RECURSION
    };
    let hr = unsafe { f_del(content.0, flags, pv_coll.0, null_mut()) };
    if hr < 0 {
        return Err(unsafe { hr_err("IPortableDeviceContent::Delete", hr) });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_portable_filename_strips_illegal_chars_and_reserved_dots() {
        assert_eq!(sanitize_portable_filename("IMG_2026:01/02*.jpg"), "IMG_2026_01_02_.jpg");
        assert_eq!(sanitize_portable_filename("  photo.heic.  "), "photo.heic");
        assert_eq!(sanitize_portable_filename(".."), "unnamed");
        assert_eq!(sanitize_portable_filename("   "), "unnamed");
    }

    #[test]
    fn classify_portable_device_kind_detects_phone_camera_and_media() {
        assert_eq!(
            classify_portable_device_kind("Apple iPhone", "Apple Inc.", "Digital Still Camera"),
            NativePortableDeviceKind::Phone
        );
        assert_eq!(
            classify_portable_device_kind("Xiaomi 15 Pro", "Xiaomi", "MTP USB Device"),
            NativePortableDeviceKind::Phone
        );
        assert_eq!(
            classify_portable_device_kind("EOS R5", "Canon Inc.", "PTP Camera"),
            NativePortableDeviceKind::Camera
        );
        assert_eq!(
            classify_portable_device_kind("NW-ZX707", "Sony", "Walkman Audio"),
            NativePortableDeviceKind::MediaPlayer
        );
        assert_eq!(
            classify_portable_device_kind("Custom USB", "Unknown", "MTP"),
            NativePortableDeviceKind::Generic
        );
    }

    #[test]
    fn wpd_root_normalization_and_epoch_converters_work() {
        assert_eq!(normalize_wpd_parent_id(""), WPD_OBJECT_ID_DEVICE);
        assert_eq!(normalize_wpd_parent_id("   "), WPD_OBJECT_ID_DEVICE);
        assert_eq!(normalize_wpd_parent_id("s10001"), "s10001");
        assert_eq!(ole_date_to_unix_epoch(25_569.0), 0);
        assert_eq!(ole_date_to_unix_epoch(0.0), 0);
        assert_eq!(filetime_to_unix_epoch(116_444_736_000_000_000), 0);
    }

    #[test]
    fn live_discover_portable_devices_never_panics() {
        let devices = native_discover_portable_devices();
        for d in &devices {
            assert!(!d.device_id.is_empty());
            assert!(!d.friendly_name.is_empty());
        }
    }
}

//! High-throughput Windows disk scanning primitives:
//!
//! 1. **Tier 1 (`scan_ntfs_mft`)**: Direct NTFS `$MFT` linear raw-volume reader (WizTree architecture).
//!    Opens `\\.\X:`, queries `FSCTL_GET_NTFS_VOLUME_DATA`, decodes Record #0's `$MFT` cluster runs,
//!    streams 4 MB aligned chunks sequentially off disk, and parses 1024-byte `FILE` records in
//!    parallel across CPU cores with zero per-file handles and zero antivirus filter hooks.
//! 2. **Tier 2 (`read_dir_bulk_fast`)**: Zero-per-file-handle `NtQueryDirectoryFile` 64 KB batch
//!    directory reader (`FileIdFullDirectoryInformation` class 38 with automatic fallback to
//!    `FileFullDirectoryInformation` class 2 for FAT32/exFAT/SMB).

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, STATUS_NO_MORE_FILES,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_SEQUENTIAL_SCAN, FILE_LIST_DIRECTORY,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    SetFilePointerEx, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{FastDirEntry, MftRawEntry, MftScanOutput};

const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const FILE_BEGIN_MOVE: u32 = 0;
const UNIX_TO_WIN_EPOCH_SECS: i64 = 11_644_473_600;
const FILE_ID_FULL_DIR_INFO_CLASS: u32 = 38;
const FILE_FULL_DIR_INFO_CLASS: u32 = 2;
const MFT_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const NTFS_ROOT_FRN: u64 = 5;

const ATTR_STANDARD_INFO: u32 = 0x10;
const ATTR_ATTRIBUTE_LIST: u32 = 0x20;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END_MARKER: u32 = 0xFFFF_FFFF;

const NTFS_ATTR_FLAG_COMPRESSED: u16 = 0x0001;
const NTFS_ATTR_FLAG_SPARSE: u16 = 0x8000;

#[repr(C)]
struct IoStatusBlock {
    status: NTSTATUS,
    information: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryDirectoryFile(
        file_handle: HANDLE,
        event: HANDLE,
        apc_routine: *const c_void,
        apc_context: *const c_void,
        io_status_block: *mut IoStatusBlock,
        file_information: *mut c_void,
        length: u32,
        file_information_class: u32,
        return_single_entry: u8,
        file_name: *const c_void,
        restart_scan: u8,
    ) -> NTSTATUS;
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Owns a valid Win32 kernel handle opened via CreateFileW or OpenProcessToken.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn filetime_to_unix_secs(ft: i64) -> u64 {
    if ft <= 0 {
        return 0;
    }
    let secs = (ft / 10_000_000) - UNIX_TO_WIN_EPOCH_SECS;
    u64::try_from(secs).unwrap_or(0)
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let bytes: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn read_i64_le(buf: &[u8], off: usize) -> Option<i64> {
    let bytes: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(i64::from_le_bytes(bytes))
}

/// Returns `true` if the current process runs with Administrator elevation (able to read `\\.\X:` `$MFT`).
pub(super) fn is_process_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: Queries current process token with read-only TOKEN_QUERY access.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return false;
    }
    let _guard = OwnedHandle(token);
    let mut elev: TOKEN_ELEVATION = unsafe { zeroed() };
    let mut ret_len = 0_u32;
    // SAFETY: `elev` is properly sized for TokenElevation.
    let got = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elev as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    got != 0 && elev.TokenIsElevated != 0
}

// ============================================================================
// Tier 2: Bulk Handle-Free `NtQueryDirectoryFile` (64 KB batch per directory)
// ============================================================================

pub(super) fn read_dir_bulk_fast(dir: &Path, buf: &mut Vec<u8>) -> Result<Vec<FastDirEntry>, String> {
    if buf.len() < 64 * 1024 {
        buf.resize(64 * 1024, 0);
    }

    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: Opens directory handle with FILE_LIST_DIRECTORY | SYNCHRONIZE only (zero file hydration).
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        // SAFETY: Reads thread-local Win32 error code immediately after failed call.
        let err = unsafe { GetLastError() };
        return Err(format!("OpenDir failed ({err})"));
    }
    let _guard = OwnedHandle(handle);

    let mut out = Vec::with_capacity(64);
    let mut use_file_id_class = true;
    let mut restart = 1_u8;

    loop {
        let class = if use_file_id_class {
            FILE_ID_FULL_DIR_INFO_CLASS
        } else {
            FILE_FULL_DIR_INFO_CLASS
        };
        let mut iosb = IoStatusBlock {
            status: 0,
            information: 0,
        };
        // SAFETY: `handle` is a valid directory handle; `buf` is a valid writable byte slice of `buf.len()`.
        let status = unsafe {
            NtQueryDirectoryFile(
                handle,
                null_mut(),
                null(),
                null(),
                &mut iosb,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len() as u32,
                class,
                0,
                null(),
                restart,
            )
        };
        restart = 0;

        if status == STATUS_NO_MORE_FILES {
            break;
        }
        if status < 0 {
            if use_file_id_class && out.is_empty() {
                // FAT32 / exFAT / older SMB shares may reject FileIdFullDirectoryInformation.
                use_file_id_class = false;
                restart = 1;
                continue;
            }
            if out.is_empty() {
                return Err(format!("NtQueryDirectoryFile failed (0x{:08X})", status as u32));
            }
            break;
        }
        if iosb.information == 0 {
            break;
        }

        let filled = &buf[..iosb.information.min(buf.len())];
        parse_nt_dir_buffer(filled, use_file_id_class, &mut out);
    }

    Ok(out)
}

fn parse_nt_dir_buffer(buf: &[u8], has_file_id: bool, out: &mut Vec<FastDirEntry>) {
    let mut offset = 0_usize;
    let name_field_off = if has_file_id { 0x50 } else { 0x44 };

    while offset + name_field_off <= buf.len() {
        let Some(next_delta) = read_u32_le(buf, offset) else {
            break;
        };
        let mtime_raw = read_i64_le(buf, offset + 0x18).unwrap_or(0);
        let logical_raw = read_i64_le(buf, offset + 0x28).unwrap_or(0);
        let alloc_raw = read_i64_le(buf, offset + 0x30).unwrap_or(0);
        let attrs = read_u32_le(buf, offset + 0x38).unwrap_or(0);
        let name_bytes = read_u32_le(buf, offset + 0x3C).unwrap_or(0) as usize;
        let file_id = if has_file_id {
            read_u64_le(buf, offset + 0x48).unwrap_or(0)
        } else {
            0
        };

        let name_start = offset + name_field_off;
        let name_end = name_start.saturating_add(name_bytes);
        if name_bytes >= 2 && name_end <= buf.len() && name_bytes.is_multiple_of(2) {
            let units: Vec<u16> = buf[name_start..name_end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .collect();
            let is_dot = (units.len() == 1 && units[0] == b'.' as u16)
                || (units.len() == 2 && units[0] == b'.' as u16 && units[1] == b'.' as u16);
            if !is_dot {
                let name = OsString::from_wide(&units).to_string_lossy().into_owned();
                out.push(FastDirEntry {
                    name,
                    logical_bytes: u64::try_from(logical_raw).unwrap_or(0),
                    allocated_bytes: u64::try_from(alloc_raw).unwrap_or(0),
                    modified_epoch: filetime_to_unix_secs(mtime_raw),
                    file_attributes: attrs,
                    file_id,
                });
            }
        }

        if next_delta == 0 {
            break;
        }
        let next = offset.saturating_add(next_delta as usize);
        if next <= offset {
            break;
        }
        offset = next;
    }
}

// ============================================================================
// Tier 1: Direct NTFS `$MFT` Linear Disk Reader (WizTree Architecture)
// ============================================================================

#[derive(Clone, Copy)]
struct NtfsVolumeLayout {
    bytes_per_sector: u32,
    bytes_per_cluster: u64,
    bytes_per_record: usize,
    mft_valid_data_len: u64,
    mft_start_lcn: u64,
}

#[derive(Clone, Copy, Debug)]
struct DiskRun {
    lcn: u64,
    clusters: u64,
}

#[derive(Clone)]
struct NameLink {
    parent_frn: u64,
    name: String,
    namespace: u8,
    mtime: u64,
    fn_logical: u64,
    fn_alloc: u64,
    fn_attrs: u32,
}

#[derive(Default)]
struct ParsedRecord {
    frn: u64,
    base_frn: u64,
    is_dir: bool,
    std_attrs: u32,
    std_mtime: u64,
    names: Vec<NameLink>,
    has_default_data: bool,
    logical_bytes: u64,
    allocated_bytes: u64,
}

struct ChunkWork {
    start_record_idx: u64,
    data: Vec<u8>,
}

struct ChunkParsed {
    base_records: Vec<ParsedRecord>,
    ext_records: Vec<ParsedRecord>,
}

pub(super) fn scan_ntfs_mft(
    drive_letter: char,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<MftScanOutput, String> {
    let vol_path = format!("\\\\.\\{}:", drive_letter.to_ascii_uppercase());
    let wide = to_wide_z(&vol_path);
    // SAFETY: Opens raw volume read-only for sequential `$MFT` cluster reading (requires elevation).
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        // SAFETY: Captures Win32 error code immediately after CreateFileW failure.
        let err = unsafe { GetLastError() };
        return Err(format!("Cannot open raw volume {vol_path} (Win32 error {err})"));
    }
    let guard = OwnedHandle(handle);

    let layout = query_ntfs_volume_data(guard.0)?;
    let mft_runs = discover_mft_extents(guard.0, &layout)?;
    let (mut base_map, ext_records) =
        stream_and_parse_mft_parallel(guard.0, &layout, &mft_runs, cancel, on_progress)?;

    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".to_owned());
    }

    // Merge extension MFT records (`$ATTRIBUTE_LIST` spillovers for heavily fragmented or multi-link files).
    for ext in ext_records {
        if let Some(base) = base_map.get_mut(&ext.base_frn) {
            base.names.extend(ext.names);
            if ext.has_default_data {
                if !base.has_default_data {
                    base.has_default_data = true;
                    base.logical_bytes = ext.logical_bytes;
                } else {
                    base.logical_bytes = base.logical_bytes.max(ext.logical_bytes);
                }
            }
            base.allocated_bytes = base.allocated_bytes.saturating_add(ext.allocated_bytes);
        }
    }

    let entries = flatten_mft_records(base_map);
    Ok(MftScanOutput {
        root_frn: NTFS_ROOT_FRN,
        entries,
    })
}

fn query_ntfs_volume_data(handle: HANDLE) -> Result<NtfsVolumeLayout, String> {
    let mut data: NTFS_VOLUME_DATA_BUFFER = unsafe { zeroed() };
    let mut returned = 0_u32;
    // SAFETY: Queries read-only NTFS volume geometry into properly sized output struct.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_NTFS_VOLUME_DATA,
            null(),
            0,
            (&mut data as *mut NTFS_VOLUME_DATA_BUFFER).cast::<c_void>(),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        // SAFETY: Captures Win32 error code immediately after failed DeviceIoControl.
        let err = unsafe { GetLastError() };
        return Err(format!("FSCTL_GET_NTFS_VOLUME_DATA failed ({err})"));
    }
    let rec_size = usize::try_from(data.BytesPerFileRecordSegment).unwrap_or(1024);
    if rec_size < 512 || !rec_size.is_multiple_of(512) {
        return Err(format!("Unsupported MFT record size: {rec_size}"));
    }
    Ok(NtfsVolumeLayout {
        bytes_per_sector: data.BytesPerSector.max(512),
        bytes_per_cluster: u64::from(data.BytesPerCluster.max(512)),
        bytes_per_record: rec_size,
        mft_valid_data_len: u64::try_from(data.MftValidDataLength).unwrap_or(0),
        mft_start_lcn: u64::try_from(data.MftStartLcn).unwrap_or(0),
    })
}

fn read_exact_at(handle: HANDLE, byte_offset: u64, dst: &mut [u8]) -> Result<usize, String> {
    let mut new_pos = 0_i64;
    let target = i64::try_from(byte_offset).map_err(|_| "Byte offset overflow".to_owned())?;
    // SAFETY: Seeks raw volume handle to sector-aligned offset.
    let ok = unsafe { SetFilePointerEx(handle, target, &mut new_pos, FILE_BEGIN_MOVE) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("SetFilePointerEx failed ({err})"));
    }
    let mut total = 0_usize;
    while total < dst.len() {
        let to_read = (dst.len() - total).min(u32::MAX as usize) as u32;
        let mut got = 0_u32;
        // SAFETY: Reads into valid writable slice `dst[total..]`.
        let rok = unsafe {
            ReadFile(
                handle,
                dst[total..].as_mut_ptr(),
                to_read,
                &mut got,
                null_mut(),
            )
        };
        if rok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("ReadFile failed at offset {byte_offset} ({err})"));
        }
        if got == 0 {
            break;
        }
        total += got as usize;
    }
    Ok(total)
}

fn discover_mft_extents(handle: HANDLE, layout: &NtfsVolumeLayout) -> Result<Vec<DiskRun>, String> {
    let mut rec0 = vec![0_u8; layout.bytes_per_record];
    let rec0_off = layout.mft_start_lcn.saturating_mul(layout.bytes_per_cluster);
    let n = read_exact_at(handle, rec0_off, &mut rec0)?;
    if n < layout.bytes_per_record {
        return Err("Failed to read $MFT Record #0".to_owned());
    }
    if !apply_usa_fixup(&mut rec0, layout.bytes_per_sector) {
        return Err("Corrupt $MFT Record #0 USA fixup".to_owned());
    }

    let mut runs = extract_unnamed_data_runs(&rec0);

    // If $MFT itself is heavily fragmented, its Record #0 has an `$ATTRIBUTE_LIST` (0x20)
    // referencing extension MFT records containing additional `$DATA` runs.
    let ext_frns = extract_attr_list_data_ext_frns(&rec0);
    if !ext_frns.is_empty() && !runs.is_empty() {
        for ext_frn in ext_frns {
            if let Some(ext_off) = mft_record_disk_offset(ext_frn, &runs, layout) {
                let mut ext_buf = vec![0_u8; layout.bytes_per_record];
                if read_exact_at(handle, ext_off, &mut ext_buf).is_ok()
                    && apply_usa_fixup(&mut ext_buf, layout.bytes_per_sector)
                {
                    runs.extend(extract_unnamed_data_runs(&ext_buf));
                }
            }
        }
    }

    if runs.is_empty() {
        let total_clusters = layout
            .mft_valid_data_len
            .div_ceil(layout.bytes_per_cluster)
            .max(1);
        runs.push(DiskRun {
            lcn: layout.mft_start_lcn,
            clusters: total_clusters,
        });
    }
    Ok(runs)
}

fn mft_record_disk_offset(frn: u64, runs: &[DiskRun], layout: &NtfsVolumeLayout) -> Option<u64> {
    let mut byte_pos = frn.checked_mul(layout.bytes_per_record as u64)?;
    for r in runs {
        let run_bytes = r.clusters.checked_mul(layout.bytes_per_cluster)?;
        if byte_pos < run_bytes {
            return r
                .lcn
                .checked_mul(layout.bytes_per_cluster)?
                .checked_add(byte_pos);
        }
        byte_pos -= run_bytes;
    }
    None
}

fn extract_unnamed_data_runs(rec: &[u8]) -> Vec<DiskRun> {
    let mut runs = Vec::new();
    let Some(mut off) = read_u16_le(rec, 0x14).map(usize::from) else {
        return runs;
    };
    while off + 16 <= rec.len() {
        let Some(atype) = read_u32_le(rec, off) else {
            break;
        };
        if atype == ATTR_END_MARKER {
            break;
        }
        let Some(alen) = read_u32_le(rec, off + 4).map(|v| v as usize) else {
            break;
        };
        if alen < 16 || off + alen > rec.len() {
            break;
        }
        let non_res = rec[off + 8];
        let name_len = rec[off + 9];
        if atype == ATTR_DATA && non_res == 1 && name_len == 0
            && let Some(run_off) = read_u16_le(rec, off + 0x20).map(usize::from)
            && run_off < alen
        {
            decode_data_runs(&rec[off + run_off..off + alen], &mut runs);
        }
        off += alen;
    }
    runs
}

fn extract_attr_list_data_ext_frns(rec: &[u8]) -> Vec<u64> {
    let mut frns = Vec::new();
    let Some(mut off) = read_u16_le(rec, 0x14).map(usize::from) else {
        return frns;
    };
    while off + 24 <= rec.len() {
        let Some(atype) = read_u32_le(rec, off) else {
            break;
        };
        if atype == ATTR_END_MARKER {
            break;
        }
        let Some(alen) = read_u32_le(rec, off + 4).map(|v| v as usize) else {
            break;
        };
        if alen < 16 || off + alen > rec.len() {
            break;
        }
        if atype == ATTR_ATTRIBUTE_LIST && rec[off + 8] == 0 {
            let val_len = read_u32_le(rec, off + 0x10).unwrap_or(0) as usize;
            let val_off = read_u16_le(rec, off + 0x14).unwrap_or(0) as usize;
            let start = off + val_off;
            let end = (start + val_len).min(off + alen);
            let mut pos = start;
            while pos + 26 <= end {
                let entry_type = read_u32_le(rec, pos).unwrap_or(0);
                let entry_len = read_u16_le(rec, pos + 4).unwrap_or(0) as usize;
                let entry_name_len = rec[pos + 6];
                if entry_len < 26 || pos + entry_len > end {
                    break;
                }
                if entry_type == ATTR_DATA && entry_name_len == 0 {
                    let ref_frn = read_u64_le(rec, pos + 16).unwrap_or(0) & 0x0000_FFFF_FFFF_FFFF;
                    if ref_frn != 0 && !frns.contains(&ref_frn) {
                        frns.push(ref_frn);
                    }
                }
                pos += entry_len;
            }
        }
        off += alen;
    }
    frns
}

fn decode_data_runs(slice: &[u8], out: &mut Vec<DiskRun>) {
    let mut pos = 0_usize;
    let mut cur_lcn = 0_i64;
    while pos < slice.len() {
        let header = slice[pos];
        pos += 1;
        if header == 0 {
            break;
        }
        let len_sz = usize::from(header & 0x0F);
        let off_sz = usize::from((header >> 4) & 0x0F);
        if len_sz == 0 || len_sz > 8 || off_sz > 8 || pos + len_sz + off_sz > slice.len() {
            break;
        }
        let mut count_bytes = [0_u8; 8];
        count_bytes[..len_sz].copy_from_slice(&slice[pos..pos + len_sz]);
        let clusters = u64::from_le_bytes(count_bytes);
        pos += len_sz;

        if off_sz == 0 {
            // Sparse run — zero physical clusters on disk.
            continue;
        }
        let mut delta_bytes = [0_u8; 8];
        delta_bytes[..off_sz].copy_from_slice(&slice[pos..pos + off_sz]);
        if (slice[pos + off_sz - 1] & 0x80) != 0 {
            for b in &mut delta_bytes[off_sz..] {
                *b = 0xFF;
            }
        }
        pos += off_sz;
        let delta = i64::from_le_bytes(delta_bytes);
        cur_lcn = cur_lcn.wrapping_add(delta);
        if cur_lcn >= 0 && clusters > 0 {
            out.push(DiskRun {
                lcn: cur_lcn as u64,
                clusters,
            });
        }
    }
}

fn stream_and_parse_mft_parallel(
    handle: HANDLE,
    layout: &NtfsVolumeLayout,
    runs: &[DiskRun],
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<(HashMap<u64, ParsedRecord>, Vec<ParsedRecord>), String> {
    let workers = thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(2, 8);
    let rec_size = layout.bytes_per_record;
    let sector_size = layout.bytes_per_sector;
    let cluster_size = layout.bytes_per_cluster;

    let (work_tx, work_rx) = mpsc::sync_channel::<ChunkWork>(workers * 2);
    let work_rx = Arc::new(std::sync::Mutex::new(work_rx));
    let (res_tx, res_rx) = mpsc::channel::<ChunkParsed>();
    let parsed_records_counter = Arc::new(AtomicU64::new(0));
    let parsed_bytes_counter = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let rx = Arc::clone(&work_rx);
        let tx = res_tx.clone();
        let rec_cnt = Arc::clone(&parsed_records_counter);
        let byte_cnt = Arc::clone(&parsed_bytes_counter);
        handles.push(thread::spawn(move || {
            loop {
                let job = {
                    let Ok(guard) = rx.lock() else {
                        break;
                    };
                    guard.recv().ok()
                };
                let Some(mut chunk) = job else {
                    break;
                };
                let parsed = parse_mft_chunk(
                    &mut chunk.data,
                    chunk.start_record_idx,
                    rec_size,
                    sector_size,
                    cluster_size,
                    &rec_cnt,
                    &byte_cnt,
                );
                let _ = tx.send(parsed);
            }
        }));
    }
    drop(res_tx);

    // Sequential raw-disk I/O thread (current thread) feeds 4 MB aligned chunks into the worker pool.
    let mut remaining = layout.mft_valid_data_len;
    let mut record_cursor = 0_u64;
    let chunk_align = (MFT_CHUNK_BYTES / rec_size) * rec_size;
    let mut read_err: Option<String> = None;

    'runs: for run in runs {
        let mut run_bytes = run.clusters.saturating_mul(cluster_size).min(remaining);
        let mut disk_off = run.lcn.saturating_mul(cluster_size);
        while run_bytes >= rec_size as u64 {
            if cancel.load(Ordering::Relaxed) {
                break 'runs;
            }
            let want = (run_bytes as usize).min(chunk_align);
            let want = (want / rec_size) * rec_size;
            let mut buf = vec![0_u8; want];
            match read_exact_at(handle, disk_off, &mut buf) {
                Ok(0) => break,
                Ok(got) => {
                    let valid = (got / rec_size) * rec_size;
                    buf.truncate(valid);
                    let recs = (valid / rec_size) as u64;
                    if work_tx
                        .send(ChunkWork {
                            start_record_idx: record_cursor,
                            data: buf,
                        })
                        .is_err()
                    {
                        break 'runs;
                    }
                    record_cursor += recs;
                    disk_off += valid as u64;
                    run_bytes -= valid as u64;
                    remaining = remaining.saturating_sub(valid as u64);
                    on_progress(
                        parsed_records_counter.load(Ordering::Relaxed),
                        parsed_bytes_counter.load(Ordering::Relaxed),
                    );
                }
                Err(e) => {
                    read_err = Some(e);
                    break 'runs;
                }
            }
        }
        if remaining < rec_size as u64 {
            break;
        }
    }
    drop(work_tx);

    let est_records = (layout.mft_valid_data_len / rec_size as u64).min(2_000_000) as usize;
    let mut base_map: HashMap<u64, ParsedRecord> = HashMap::with_capacity(est_records / 2);
    let mut ext_records = Vec::new();
    for chunk_out in res_rx {
        for rec in chunk_out.base_records {
            base_map.insert(rec.frn, rec);
        }
        ext_records.extend(chunk_out.ext_records);
    }

    for h in handles {
        let _ = h.join();
    }

    if let Some(err) = read_err
        && base_map.is_empty()
    {
        return Err(err);
    }
    on_progress(
        parsed_records_counter.load(Ordering::Relaxed),
        parsed_bytes_counter.load(Ordering::Relaxed),
    );
    Ok((base_map, ext_records))
}

fn parse_mft_chunk(
    data: &mut [u8],
    start_frn: u64,
    rec_size: usize,
    sector_size: u32,
    cluster_size: u64,
    rec_cnt: &AtomicU64,
    byte_cnt: &AtomicU64,
) -> ChunkParsed {
    let mut base_records = Vec::with_capacity(data.len() / (rec_size * 2) + 16);
    let mut ext_records = Vec::new();
    let mut local_count = 0_u64;
    let mut local_bytes = 0_u64;

    for (idx, rec) in data.chunks_exact_mut(rec_size).enumerate() {
        let frn = start_frn + idx as u64;
        if rec.get(0..4) != Some(b"FILE") {
            continue;
        }
        let flags = read_u16_le(rec, 0x16).unwrap_or(0);
        if (flags & 0x0001) == 0 {
            continue; // Not in use (deleted record).
        }
        if !apply_usa_fixup(rec, sector_size) {
            continue;
        }
        let parsed = parse_single_mft_record(rec, frn, flags, cluster_size);
        local_count += 1;
        local_bytes = local_bytes.saturating_add(parsed.allocated_bytes);
        if parsed.base_frn == 0 {
            base_records.push(parsed);
        } else {
            ext_records.push(parsed);
        }
    }

    rec_cnt.fetch_add(local_count, Ordering::Relaxed);
    byte_cnt.fetch_add(local_bytes, Ordering::Relaxed);
    ChunkParsed {
        base_records,
        ext_records,
    }
}

fn apply_usa_fixup(rec: &mut [u8], bytes_per_sector: u32) -> bool {
    let sector = (bytes_per_sector as usize).max(512);
    let Some(usa_off) = read_u16_le(rec, 0x04).map(usize::from) else {
        return false;
    };
    let Some(usa_cnt) = read_u16_le(rec, 0x06).map(usize::from) else {
        return false;
    };
    if usa_cnt < 2 || usa_off + usa_cnt * 2 > rec.len() {
        return false;
    }
    let usn0 = rec[usa_off];
    let usn1 = rec[usa_off + 1];
    for s in 1..usa_cnt {
        let end = s * sector;
        if end > rec.len() || end < 2 {
            break;
        }
        if rec[end - 2] != usn0 || rec[end - 1] != usn1 {
            return false;
        }
        rec[end - 2] = rec[usa_off + s * 2];
        rec[end - 1] = rec[usa_off + s * 2 + 1];
    }
    true
}

fn parse_single_mft_record(rec: &[u8], frn: u64, flags: u16, cluster_size: u64) -> ParsedRecord {
    let base_frn = read_u64_le(rec, 0x20).unwrap_or(0) & 0x0000_FFFF_FFFF_FFFF;
    let mut out = ParsedRecord {
        frn,
        base_frn,
        is_dir: (flags & 0x0002) != 0,
        ..ParsedRecord::default()
    };

    let Some(mut off) = read_u16_le(rec, 0x14).map(usize::from) else {
        return out;
    };
    while off + 16 <= rec.len() {
        let Some(atype) = read_u32_le(rec, off) else {
            break;
        };
        if atype == ATTR_END_MARKER {
            break;
        }
        let Some(alen) = read_u32_le(rec, off + 4).map(|v| v as usize) else {
            break;
        };
        if alen < 16 || off + alen > rec.len() {
            break;
        }
        let attr = &rec[off..off + alen];
        match atype {
            ATTR_STANDARD_INFO => parse_standard_info(attr, &mut out),
            ATTR_FILE_NAME => parse_file_name_attr(attr, &mut out),
            ATTR_DATA => parse_data_attr(attr, cluster_size, &mut out),
            _ => {}
        }
        off += alen;
    }
    out
}

fn parse_standard_info(attr: &[u8], out: &mut ParsedRecord) {
    if attr.get(8).copied() != Some(0) {
        return;
    }
    let val_off = read_u16_le(attr, 0x14).unwrap_or(0) as usize;
    if val_off + 36 > attr.len() {
        return;
    }
    let mtime = read_i64_le(attr, val_off + 0x08).unwrap_or(0);
    let attrs = read_u32_le(attr, val_off + 0x20).unwrap_or(0);
    out.std_mtime = filetime_to_unix_secs(mtime);
    out.std_attrs = attrs;
}

fn parse_file_name_attr(attr: &[u8], out: &mut ParsedRecord) {
    if attr.get(8).copied() != Some(0) {
        return;
    }
    let val_off = read_u16_le(attr, 0x14).unwrap_or(0) as usize;
    if val_off + 0x42 > attr.len() {
        return;
    }
    let body = &attr[val_off..];
    let parent_frn = read_u64_le(body, 0x00).unwrap_or(0) & 0x0000_FFFF_FFFF_FFFF;
    let mtime = filetime_to_unix_secs(read_i64_le(body, 0x10).unwrap_or(0));
    let fn_alloc = read_u64_le(body, 0x28).unwrap_or(0);
    let fn_logical = read_u64_le(body, 0x30).unwrap_or(0);
    let fn_attrs = read_u32_le(body, 0x38).unwrap_or(0);
    let name_len = usize::from(body[0x40]);
    let namespace = body[0x41];
    let name_end = 0x42 + name_len * 2;
    if name_len == 0 || name_end > body.len() {
        return;
    }
    let units: Vec<u16> = body[0x42..name_end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let name = OsString::from_wide(&units).to_string_lossy().into_owned();
    out.names.push(NameLink {
        parent_frn,
        name,
        namespace,
        mtime,
        fn_logical,
        fn_alloc,
        fn_attrs,
    });
}

fn parse_data_attr(attr: &[u8], cluster_size: u64, out: &mut ParsedRecord) {
    let non_res = attr.get(8).copied().unwrap_or(0);
    let name_len = attr.get(9).copied().unwrap_or(0);
    let flags = read_u16_le(attr, 0x0C).unwrap_or(0);
    let is_default = name_len == 0;

    if non_res == 0 {
        let val_len = u64::from(read_u32_le(attr, 0x10).unwrap_or(0));
        if is_default {
            out.has_default_data = true;
            out.logical_bytes = out.logical_bytes.max(val_len);
        }
        // Resident data lives inside the 1024B MFT record (matches Explorer Size-on-Disk = 0 or small).
        return;
    }

    if attr.len() < 0x40 {
        return;
    }
    let lowest_vcn = read_u64_le(attr, 0x10).unwrap_or(0);
    let is_sparse_or_compressed =
        (flags & (NTFS_ATTR_FLAG_COMPRESSED | NTFS_ATTR_FLAG_SPARSE)) != 0;

    if lowest_vcn == 0 {
        let alloc_size = read_u64_le(attr, 0x28).unwrap_or(0);
        let real_size = read_u64_le(attr, 0x30).unwrap_or(0);
        let phys = if is_sparse_or_compressed && attr.len() >= 0x48 {
            read_u64_le(attr, 0x40).unwrap_or(alloc_size)
        } else {
            alloc_size
        };
        if is_default {
            out.has_default_data = true;
            out.logical_bytes = out.logical_bytes.max(real_size);
        }
        out.allocated_bytes = out.allocated_bytes.saturating_add(phys);
    } else if is_sparse_or_compressed {
        // Extension `$DATA` extent for a sparse/compressed file: sum physical non-sparse runs.
        if let Some(run_off) = read_u16_le(attr, 0x20).map(usize::from)
            && run_off < attr.len()
        {
            let mut runs = Vec::new();
            decode_data_runs(&attr[run_off..], &mut runs);
            let run_bytes: u64 = runs
                .iter()
                .map(|r| r.clusters.saturating_mul(cluster_size))
                .sum();
            out.allocated_bytes = out.allocated_bytes.saturating_add(run_bytes);
        }
    }
}

fn deduplicate_dos_aliases(names: Vec<NameLink>) -> Vec<NameLink> {
    if names.len() <= 1 {
        return names;
    }
    // Group by parent_frn; drop DOS-only (namespace == 2) entries whenever a Win32/POSIX name exists in same parent.
    let mut kept = Vec::with_capacity(names.len());
    for link in &names {
        if link.namespace == 2 {
            let has_long = names
                .iter()
                .any(|other| other.parent_frn == link.parent_frn && other.namespace != 2);
            if has_long {
                continue;
            }
        }
        // Avoid identical (parent_frn, name) duplicates from extension attributes.
        if !kept
            .iter()
            .any(|k: &NameLink| k.parent_frn == link.parent_frn && k.name == link.name)
        {
            kept.push(link.clone());
        }
    }
    kept
}

fn flatten_mft_records(base_map: HashMap<u64, ParsedRecord>) -> Vec<MftRawEntry> {
    let mut entries = Vec::with_capacity(base_map.len());
    for rec in base_map.into_values() {
        // Skip NTFS system metafiles (FRN 0..15) except Root Directory (FRN 5).
        if rec.frn < 16 && rec.frn != NTFS_ROOT_FRN {
            continue;
        }
        if rec.frn == NTFS_ROOT_FRN {
            continue;
        }
        let links = deduplicate_dos_aliases(rec.names);
        if links.is_empty() {
            continue;
        }
        let link_count = u32::try_from(links.len()).unwrap_or(u32::MAX);
        for (idx, link) in links.into_iter().enumerate() {
            if link.name.is_empty() || link.name == "." || link.name.starts_with("$") && link.parent_frn == NTFS_ROOT_FRN {
                continue;
            }
            let logical = if rec.has_default_data {
                rec.logical_bytes
            } else {
                link.fn_logical
            };
            let alloc = if rec.has_default_data {
                rec.allocated_bytes
            } else {
                link.fn_alloc
            };
            let attrs = if rec.std_attrs != 0 {
                rec.std_attrs
            } else {
                link.fn_attrs
            };
            let mtime = if rec.std_mtime != 0 {
                rec.std_mtime
            } else {
                link.mtime
            };
            entries.push(MftRawEntry {
                frn: rec.frn,
                parent_frn: link.parent_frn,
                name: link.name,
                is_dir: rec.is_dir,
                logical_bytes: if rec.is_dir { 0 } else { logical },
                allocated_bytes: if rec.is_dir { 0 } else { alloc },
                modified_epoch: mtime,
                file_attributes: attrs,
                link_count,
                is_secondary_hardlink: idx > 0,
            });
        }
    }
    entries
}

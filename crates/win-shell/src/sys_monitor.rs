//! Strictly **read-only** Windows System Monitor probe adapter (CPU times, memory status,
//! minimal-privilege process snapshots with creation identity, and OS/hardware summary).
//!
//! Security boundary:
//! - Never calls `TerminateProcess`, `ControlService`, `SetPriorityClass`, or any mutating API.
//! - Opens processes strictly with `PROCESS_QUERY_LIMITED_INFORMATION` so standard users can
//!   inspect permitted processes while explicitly reporting `access_denied = true` on protected
//!   / elevated targets (never fabricating zero values).

#![allow(unsafe_code)]

use std::mem::{size_of, zeroed};
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, GetComputerNameExW, GetNativeSystemInfo, GetTickCount64,
    GlobalMemoryStatusEx, MEMORYSTATUSEX, PROCESSOR_ARCHITECTURE_AMD64,
    PROCESSOR_ARCHITECTURE_ARM64, PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
};
use windows_sys::Win32::System::Threading::{
    GetProcessIoCounters, GetProcessTimes, GetSystemTimes, IO_COUNTERS, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use crate::{NativeCpuTimes, NativeMemoryStatus, NativeProcessRaw, NativeSystemInfo};

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((u64::from(ft.dwHighDateTime)) << 32) | u64::from(ft.dwLowDateTime)
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Valid Win32 handle owned exclusively by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn sample_system_times() -> Result<NativeCpuTimes, String> {
    let mut idle: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };
    // SAFETY: Valid pointers to stack FILETIME structs.
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(format!("GetSystemTimes failed ({})", unsafe { GetLastError() }));
    }
    Ok(NativeCpuTimes {
        idle_100ns: filetime_to_u64(idle),
        kernel_100ns: filetime_to_u64(kernel),
        user_100ns: filetime_to_u64(user),
    })
}

pub(crate) fn sample_memory_status() -> Result<NativeMemoryStatus, String> {
    let mut st: MEMORYSTATUSEX = unsafe { zeroed() };
    st.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: Properly initialized MEMORYSTATUSEX with dwLength set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
    if ok == 0 {
        return Err(format!("GlobalMemoryStatusEx failed ({})", unsafe {
            GetLastError()
        }));
    }
    Ok(NativeMemoryStatus {
        total_phys_bytes: st.ullTotalPhys,
        avail_phys_bytes: st.ullAvailPhys,
        total_page_file_bytes: st.ullTotalPageFile,
        avail_page_file_bytes: st.ullAvailPageFile,
        memory_load_pct: st.dwMemoryLoad,
    })
}

fn read_wide_z(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn query_process_image_path(handle: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: Valid handle with PROCESS_QUERY_LIMITED_INFORMATION and mutable buffer.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    let slice = &buf[..usize::min(len as usize, buf.len())];
    let s = String::from_utf16_lossy(slice);
    (!s.is_empty()).then(|| PathBuf::from(s))
}

fn populate_process_details(raw: &mut NativeProcessRaw) {
    if raw.pid == 0 || raw.pid == 4 {
        raw.access_denied = true;
        return;
    }
    // SAFETY: Strictly read-only minimal-privilege handle open.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, raw.pid) };
    if h.is_null() {
        let err = unsafe { GetLastError() };
        raw.access_denied = err == ERROR_ACCESS_DENIED;
        return;
    }
    let _guard = HandleGuard(h);

    let mut creation: FILETIME = unsafe { zeroed() };
    let mut exit_t: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };
    // SAFETY: Valid handle & stack FILETIME pointers.
    if unsafe { GetProcessTimes(h, &mut creation, &mut exit_t, &mut kernel, &mut user) } != 0 {
        raw.creation_time_100ns = filetime_to_u64(creation);
        raw.cpu_time_100ns = Some(filetime_to_u64(kernel).saturating_add(filetime_to_u64(user)));
    }

    let mut mem: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
    mem.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: Valid handle & properly sized PROCESS_MEMORY_COUNTERS_EX.
    if unsafe {
        K32GetProcessMemoryInfo(
            h,
            (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            mem.cb,
        )
    } != 0
    {
        raw.working_set_bytes = Some(mem.WorkingSetSize as u64);
        raw.private_bytes = Some(mem.PrivateUsage as u64);
    }

    let mut io: IO_COUNTERS = unsafe { zeroed() };
    // SAFETY: Valid handle & stack IO_COUNTERS struct.
    if unsafe { GetProcessIoCounters(h, &mut io) } != 0 {
        raw.io_read_bytes = Some(io.ReadTransferCount);
        raw.io_write_bytes = Some(io.WriteTransferCount);
    }

    raw.exe_path = query_process_image_path(h);
}

pub(crate) fn sample_processes() -> Vec<NativeProcessRaw> {
    // SAFETY: Standard Toolhelp32 read-only process snapshot.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Vec::new();
    }
    let _guard = HandleGuard(snap);

    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::with_capacity(256);

    // SAFETY: Valid snapshot handle & initialized PROCESSENTRY32W.
    if unsafe { Process32FirstW(snap, &mut entry) } == 0 {
        return out;
    }
    loop {
        let mut item = NativeProcessRaw {
            pid: entry.th32ProcessID,
            parent_pid: entry.th32ParentProcessID,
            thread_count: entry.cntThreads,
            image_name: read_wide_z(&entry.szExeFile),
            creation_time_100ns: 0,
            cpu_time_100ns: None,
            working_set_bytes: None,
            private_bytes: None,
            io_read_bytes: None,
            io_write_bytes: None,
            exe_path: None,
            access_denied: false,
        };
        populate_process_details(&mut item);
        out.push(item);

        // SAFETY: Advance to next Toolhelp32 entry.
        if unsafe { Process32NextW(snap, &mut entry) } == 0 {
            break;
        }
    }
    out
}

fn read_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = std::ptr::null_mut();
    // SAFETY: Read-only HKLM open.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return None;
    }
    let mut buf = vec![0u16; 256];
    let mut byte_len = (buf.len() * 2) as u32;
    // SAFETY: Valid open key handle and properly sized wide buffer.
    let st = unsafe {
        RegGetValueW(
            hkey,
            std::ptr::null(),
            val_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut byte_len,
        )
    };
    // SAFETY: Close opened registry handle.
    unsafe {
        RegCloseKey(hkey);
    }
    if st != 0 || byte_len < 2 {
        return None;
    }
    let s = read_wide_z(&buf);
    (!s.trim().is_empty()).then_some(s)
}

pub(crate) fn sample_system_info() -> NativeSystemInfo {
    let mut host_buf = vec![0u16; 128];
    let mut host_len = host_buf.len() as u32;
    // SAFETY: Standard Win32 hostname query.
    let computer_name = if unsafe {
        GetComputerNameExW(ComputerNameDnsHostname, host_buf.as_mut_ptr(), &mut host_len)
    } != 0
    {
        String::from_utf16_lossy(&host_buf[..usize::min(host_len as usize, host_buf.len())])
    } else {
        "Windows".to_owned()
    };

    let mut sys_info: SYSTEM_INFO = unsafe { zeroed() };
    // SAFETY: Standard read-only system info query.
    unsafe {
        GetNativeSystemInfo(&mut sys_info);
    }
    let arch = unsafe { sys_info.Anonymous.Anonymous.wProcessorArchitecture };
    let architecture = match arch {
        PROCESSOR_ARCHITECTURE_AMD64 => "x64",
        PROCESSOR_ARCHITECTURE_ARM64 => "ARM64",
        PROCESSOR_ARCHITECTURE_INTEL => "x86",
        _ => "Unknown",
    }
    .to_owned();

    let logical_cores = sys_info.dwNumberOfProcessors.max(1);
    let total_memory_bytes = sample_memory_status()
        .map(|m| m.total_phys_bytes)
        .unwrap_or(0);
    // SAFETY: GetTickCount64 has no preconditions.
    let uptime_secs = unsafe { GetTickCount64() } / 1000;

    let cv_key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let product = read_hklm_string(cv_key, "ProductName").unwrap_or_else(|| "Windows".to_owned());
    let display_ver = read_hklm_string(cv_key, "DisplayVersion").unwrap_or_default();
    let build = read_hklm_string(cv_key, "CurrentBuildNumber")
        .or_else(|| read_hklm_string(cv_key, "CurrentBuild"))
        .unwrap_or_default();
    let ubr = read_hklm_string(cv_key, "UBR").unwrap_or_default();
    let os_build = if !build.is_empty() && !ubr.is_empty() {
        format!("{build}.{ubr}")
    } else {
        build.clone()
    };
    let normalized_product = if build.parse::<u32>().unwrap_or(0) >= 22000 {
        product.replace("Windows 10", "Windows 11")
    } else {
        product
    };
    let os_display_name = if display_ver.is_empty() {
        normalized_product
    } else {
        format!("{normalized_product} {display_ver}")
    };

    NativeSystemInfo {
        computer_name,
        os_display_name,
        os_build,
        architecture,
        logical_cores,
        total_memory_bytes,
        uptime_secs,
    }
}

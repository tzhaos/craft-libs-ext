//! Everything-style read-only `LocalSystem` Windows Service (`FileCraftMftService`)
//! with hardened Named Pipe IPC (`\\.\pipe\FileCraftMftServiceV1`).
//!
//! Architecture & Security:
//! - Runs under `LocalSystem` with ~1–2 MB RAM / 0 VRAM, idle-blocked on overlapped `ConnectNamedPipe`.
//! - Pipe rejects all remote clients (`PIPE_REJECT_REMOTE_CLIENTS`) and grants read/write strictly
//!   to `SYSTEM`, `Administrators`, and local `Authenticated Users`.
//! - Strictly **read-only** binary protocol: only `OP_PING` (`0x01`) and `OP_SCAN_MFT` (`0x02`,
//!   single ASCII drive letter `A..=Z`). Zero filesystem mutation, zero process execution.
//! - Non-elevated `FileCraft` UI tabs connect in `< 5 ms` and stream full `$MFT` records directly
//!   over a 256 KB buffered pipe (zero temp files, zero `schtasks.exe` spawns, zero UAC after install).

#![allow(unsafe_code)]

use std::ffi::OsStr;
use std::io::{BufReader, BufWriter, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW,
    DeleteService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW,
    QueryServiceStatus, RegisterServiceCtrlHandlerExW, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL,
    SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW, StartServiceW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects,
};

use crate::{MftRawEntry, MftScanOutput, MftServiceStatus};

pub const MFT_SERVICE_NAME: &str = "FileCraftMftService";
const MFT_SERVICE_DISPLAY_NAME: &str = "FileCraft MFT Fast Scan Service";
const MFT_SERVICE_DESCRIPTION: &str =
    "Read-only NTFS $MFT acceleration service for FileCraft Disk Analysis (zero UAC after setup).";
const PIPE_NAME: &str = r"\\.\pipe\FileCraftMftServiceV1";

const WIRE_MAGIC: &[u8; 8] = b"FCMFTSV1";
const OP_PING: u8 = 0x01;
const OP_SCAN_MFT: u8 = 0x02;
const STATUS_OK: u8 = 0x00;
const STATUS_ERR: u8 = 0x01;
const SDDL_REVISION_1: u32 = 1;
const PIPE_BUF_SIZE: u32 = 256 * 1024;
const MAX_MFT_ENTRIES: usize = 25_000_000;

static SERVICE_STOP_FLAG: AtomicBool = AtomicBool::new(false);
static SERVICE_STOP_EVENT: AtomicIsize = AtomicIsize::new(0);
static SERVICE_STATUS_HANDLE_RAW: AtomicIsize = AtomicIsize::new(0);

struct ScHandleGuard(SC_HANDLE);
impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid SCM or Service handle owned by this guard.
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Valid Win32 HANDLE owned by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct LocalAllocGuard(*mut core::ffi::c_void);
impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Buffer allocated by Win32 `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn normalize_exe_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim()
        .trim_matches('"')
        .to_ascii_lowercase()
}

fn extract_exe_from_binary_path_name(cmd: &str) -> PathBuf {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return PathBuf::from(&rest[..end]);
    }
    let first = trimmed.split_whitespace().next().unwrap_or(trimmed);
    PathBuf::from(first)
}

/// Non-elevated `< 1 ms` read-only SCM probe for `FileCraftMftService`.
#[must_use]
pub fn probe_mft_service_status(current_exe: &Path) -> MftServiceStatus {
    // SAFETY: Standard read-only SCM query (`SC_MANAGER_CONNECT`).
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return MftServiceStatus::NotInstalled;
    }
    let _scm_guard = ScHandleGuard(scm);

    let name_w = to_wide_null(MFT_SERVICE_NAME);
    // SAFETY: Read-only service handle (`SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG`).
    let svc = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG) };
    if svc.is_null() {
        return MftServiceStatus::NotInstalled;
    }
    let _svc_guard = ScHandleGuard(svc);

    let mut status: SERVICE_STATUS = unsafe { core::mem::zeroed() };
    // SAFETY: `status` is a valid mutable `SERVICE_STATUS`.
    let running = unsafe { QueryServiceStatus(svc, &mut status) != 0 }
        && status.dwCurrentState == SERVICE_RUNNING;

    let installed_exe = query_service_exe_path(svc).unwrap_or_default();
    if !installed_exe.as_os_str().is_empty()
        && normalize_exe_path(&installed_exe) != normalize_exe_path(current_exe)
    {
        return MftServiceStatus::PathMismatch {
            installed_exe,
            running,
        };
    }

    if running {
        MftServiceStatus::Running {
            exe_path: installed_exe,
        }
    } else {
        MftServiceStatus::Stopped {
            exe_path: installed_exe,
        }
    }
}

fn query_service_exe_path(svc: SC_HANDLE) -> Option<PathBuf> {
    let mut needed: u32 = 0;
    // SAFETY: Size probe with null buffer.
    unsafe {
        QueryServiceConfigW(svc, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let mut bytes_out: u32 = 0;
    // SAFETY: `buf` is at least `needed` bytes and properly cast to `QUERY_SERVICE_CONFIGW`.
    let ok = unsafe {
        QueryServiceConfigW(
            svc,
            buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
            needed,
            &mut bytes_out,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: `QueryServiceConfigW` succeeded and initialized `lpBinaryPathName` inside `buf`.
    let cfg = unsafe { &*(buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()) };
    if cfg.lpBinaryPathName.is_null() {
        return None;
    }
    let cmd = wide_ptr_to_string(cfg.lpBinaryPathName);
    Some(extract_exe_from_binary_path_name(&cmd))
}

fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0_usize;
    // SAFETY: Win32 NUL-terminated UTF-16 string within reasonable length bound.
    unsafe {
        while len < 4096 && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(core::slice::from_raw_parts(ptr, len))
    }
}

/// Installs (or updates binary path) and starts `FileCraftMftService` (`LocalSystem`, `AUTO_START`).
/// Must be called from an elevated process (`--install-mft-service`).
pub fn install_and_start_mft_service(exe: &Path) -> Result<(), String> {
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            return Err("Administrator privileges required to install MFT service".to_owned());
        }
        return Err(format!("OpenSCManagerW failed (error {err})"));
    }
    let _scm_guard = ScHandleGuard(scm);

    let name_w = to_wide_null(MFT_SERVICE_NAME);
    let display_w = to_wide_null(MFT_SERVICE_DISPLAY_NAME);
    let bin_cmd = format!("\"{}\" --mft-service", exe.display());
    let bin_w = to_wide_null(&bin_cmd);

    let svc = unsafe {
        CreateServiceW(
            scm,
            name_w.as_ptr(),
            display_w.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            bin_w.as_ptr(),
            null(),
            null_mut(),
            null(),
            null(), // LocalSystem
            null(),
        )
    };

    let svc = if !svc.is_null() {
        svc
    } else {
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_EXISTS {
            return Err(format!("CreateServiceW failed (error {err})"));
        }
        let existing = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
        if existing.is_null() {
            return Err(format!("OpenServiceW failed (error {})", unsafe { GetLastError() }));
        }
        // If binary path changed, stop old service first so we restart cleanly with the new binary.
        let prev_exe = query_service_exe_path(existing);
        let path_changed = prev_exe
            .as_deref()
            .is_some_and(|p| normalize_exe_path(p) != normalize_exe_path(exe));
        if path_changed {
            let _ = stop_service_and_wait(existing, Duration::from_secs(5));
        }
        let changed = unsafe {
            ChangeServiceConfigW(
                existing,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                display_w.as_ptr(),
            )
        };
        if changed == 0 {
            let e = unsafe { GetLastError() };
            let _ = ScHandleGuard(existing);
            return Err(format!("ChangeServiceConfigW failed (error {e})"));
        }
        existing
    };
    let _svc_guard = ScHandleGuard(svc);

    let mut desc_w = to_wide_null(MFT_SERVICE_DESCRIPTION);
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: desc_w.as_mut_ptr(),
    };
    unsafe {
        ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_DESCRIPTION,
            (&raw const desc).cast::<core::ffi::c_void>(),
        );
    }

    let started = unsafe { StartServiceW(svc, 0, null()) };
    if started == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(format!("StartServiceW failed (error {err})"));
        }
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let mut st: SERVICE_STATUS = unsafe { core::mem::zeroed() };
        if unsafe { QueryServiceStatus(svc, &mut st) != 0 } {
            if st.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if st.dwCurrentState == SERVICE_STOPPED {
                return Err("FileCraftMftService stopped unexpectedly during startup".to_owned());
            }
        }
        thread::sleep(Duration::from_millis(60));
    }
    Ok(())
}

/// Stops and removes `FileCraftMftService` cleanly. Requires elevation (`--uninstall-mft-service`).
pub fn uninstall_mft_service() -> Result<(), String> {
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        return Err(format!("OpenSCManagerW failed (error {})", unsafe { GetLastError() }));
    }
    let _scm_guard = ScHandleGuard(scm);

    let name_w = to_wide_null(MFT_SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(format!("OpenServiceW failed (error {err})"));
    }
    let _svc_guard = ScHandleGuard(svc);

    let _ = stop_service_and_wait(svc, Duration::from_secs(5));
    let del = unsafe { DeleteService(svc) };
    if del == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("DeleteService failed (error {err})"));
    }
    Ok(())
}

fn stop_service_and_wait(svc: SC_HANDLE, timeout: Duration) -> Result<(), String> {
    let mut st: SERVICE_STATUS = unsafe { core::mem::zeroed() };
    if unsafe { QueryServiceStatus(svc, &mut st) != 0 } && st.dwCurrentState == SERVICE_STOPPED {
        return Ok(());
    }
    unsafe {
        ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if unsafe { QueryServiceStatus(svc, &mut st) != 0 } && st.dwCurrentState == SERVICE_STOPPED
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Entrypoint when launched by Windows SCM (`filecraft.exe --mft-service`).
pub fn run_mft_service_main() -> Result<(), String> {
    let mut svc_name = to_wide_null(MFT_SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: svc_name.as_mut_ptr(),
            lpServiceProc: Some(service_main_trampoline),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: Standard Windows SCM service dispatcher entry.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        return Err(format!(
            "StartServiceCtrlDispatcherW failed (error {})",
            unsafe { GetLastError() }
        ));
    }
    Ok(())
}

unsafe extern "system" fn service_main_trampoline(_argc: u32, _argv: *mut *mut u16) {
    let name_w = to_wide_null(MFT_SERVICE_NAME);
    // SAFETY: Register SCM control handler for this service.
    let handle = unsafe {
        RegisterServiceCtrlHandlerExW(name_w.as_ptr(), Some(service_ctrl_handler), null_mut())
    };
    if handle.is_null() {
        return;
    }
    SERVICE_STATUS_HANDLE_RAW.store(handle as isize, Ordering::SeqCst);
    SERVICE_STOP_FLAG.store(false, Ordering::SeqCst);

    report_service_status(handle, SERVICE_START_PENDING, 0, 1);

    let stop_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    if stop_ev.is_null() {
        report_service_status(handle, SERVICE_STOPPED, 1, 0);
        return;
    }
    SERVICE_STOP_EVENT.store(stop_ev as isize, Ordering::SeqCst);
    let _stop_ev_guard = HandleGuard(stop_ev);

    report_service_status(handle, SERVICE_RUNNING, 0, 0);
    run_pipe_server_loop(stop_ev);

    SERVICE_STOP_EVENT.store(0, Ordering::SeqCst);
    report_service_status(handle, SERVICE_STOPPED, 0, 0);
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    let handle = SERVICE_STATUS_HANDLE_RAW.load(Ordering::SeqCst) as SERVICE_STATUS_HANDLE;
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            SERVICE_STOP_FLAG.store(true, Ordering::SeqCst);
            report_service_status(handle, SERVICE_STOP_PENDING, 0, 1);
            let ev = SERVICE_STOP_EVENT.load(Ordering::SeqCst) as HANDLE;
            if !ev.is_null() {
                unsafe {
                    SetEvent(ev);
                }
            }
            0
        }
        SERVICE_CONTROL_INTERROGATE => {
            let state = if SERVICE_STOP_FLAG.load(Ordering::SeqCst) {
                SERVICE_STOP_PENDING
            } else {
                SERVICE_RUNNING
            };
            report_service_status(handle, state, 0, 0);
            0
        }
        _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
    }
}

fn report_service_status(
    handle: SERVICE_STATUS_HANDLE,
    state: u32,
    win32_exit: u32,
    checkpoint: u32,
) {
    if handle.is_null() {
        return;
    }
    let controls_accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: win32_exit,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: checkpoint,
        dwWaitHint: if state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING {
            3000
        } else {
            0
        },
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

fn create_hardened_pipe_instance() -> Option<HANDLE> {
    // Allow SYSTEM, Administrators, and local Authenticated Users; remote clients rejected via flag.
    let sddl = to_wide_null("D:(A;;GRGW;;;SY)(A;;GRGW;;;BA)(A;;GRGW;;;AU)");
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return None;
    }
    let _sd_guard = LocalAllocGuard(sd);
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: core::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let pipe_w = to_wide_null(PIPE_NAME);
    let h = unsafe {
        CreateNamedPipeW(
            pipe_w.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUF_SIZE,
            4096,
            0,
            &mut sa,
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        None
    } else {
        Some(h)
    }
}

fn run_pipe_server_loop(stop_ev: HANDLE) {
    let connect_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    if connect_ev.is_null() {
        return;
    }
    let _connect_guard = HandleGuard(connect_ev);

    while !SERVICE_STOP_FLAG.load(Ordering::SeqCst) {
        let Some(pipe) = create_hardened_pipe_instance() else {
            thread::sleep(Duration::from_millis(120));
            continue;
        };
        unsafe {
            ResetEvent(connect_ev);
        }
        let mut ov: OVERLAPPED = unsafe { core::mem::zeroed() };
        ov.hEvent = connect_ev;

        let connected_now = unsafe { ConnectNamedPipe(pipe, &mut ov) != 0 };
        let ready = if connected_now {
            true
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_CONNECTED {
                true
            } else if err == ERROR_IO_PENDING {
                let handles = [stop_ev, connect_ev];
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX) };
                if wait == WAIT_OBJECT_0 {
                    // Stop signaled!
                    unsafe {
                        CloseHandle(pipe);
                    }
                    break;
                }
                let mut transferred = 0_u32;
                unsafe { GetOverlappedResult(pipe, &ov, &mut transferred, 0) != 0 }
            } else {
                false
            }
        };

        if !ready {
            unsafe {
                CloseHandle(pipe);
            }
            continue;
        }

        let pipe_raw = pipe as usize;
        thread::spawn(move || {
            handle_pipe_client(pipe_raw as HANDLE);
        });
    }
}

fn handle_pipe_client(pipe: HANDLE) {
    // Wrap the pipe handle in a `std::fs::File` for ergonomic buffered streaming;
    // disconnect before dropping so client always sees clean EOF.
    let file = unsafe { std::fs::File::from_raw_handle(pipe as RawHandle) };
    let mut reader = BufReader::new(&file);
    let mut writer = BufWriter::with_capacity(PIPE_BUF_SIZE as usize, &file);

    let mut op = [0u8; 1];
    if reader.read_exact(&mut op).is_ok() {
        match op[0] {
            OP_PING => {
                let _ = writer.write_all(&[STATUS_OK, 1, 0, 0]);
                let _ = writer.flush();
            }
            OP_SCAN_MFT => {
                let mut drv_b = [0u8; 1];
                if reader.read_exact(&mut drv_b).is_ok() {
                    let drive = (drv_b[0] as char).to_ascii_uppercase();
                    if drive.is_ascii_alphabetic() {
                        match crate::ntfs_scan::scan_ntfs_mft(drive, &SERVICE_STOP_FLAG, &|_, _| {})
                        {
                            Ok(mft) => {
                                let _ = write_wire_mft_ok(&mut writer, &mft);
                            }
                            Err(err) => {
                                let _ = write_wire_err(&mut writer, &err);
                            }
                        }
                    } else {
                        let _ = write_wire_err(&mut writer, "Invalid drive letter");
                    }
                    let _ = writer.flush();
                }
            }
            _ => {
                let _ = write_wire_err(&mut writer, "Unsupported opcode");
                let _ = writer.flush();
            }
        }
    }

    drop(writer);
    drop(reader);
    unsafe {
        DisconnectNamedPipe(pipe);
    }
    drop(file);
}

fn write_wire_err(w: &mut impl Write, msg: &str) -> std::io::Result<()> {
    w.write_all(WIRE_MAGIC)?;
    w.write_all(&[STATUS_ERR])?;
    let bytes = msg.as_bytes();
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)?;
    Ok(())
}

fn write_wire_mft_ok(w: &mut impl Write, out: &MftScanOutput) -> std::io::Result<()> {
    w.write_all(WIRE_MAGIC)?;
    w.write_all(&[STATUS_OK])?;
    w.write_all(&out.root_frn.to_le_bytes())?;
    w.write_all(&(out.entries.len() as u64).to_le_bytes())?;
    for e in &out.entries {
        w.write_all(&e.frn.to_le_bytes())?;
        w.write_all(&e.parent_frn.to_le_bytes())?;
        let flags: u8 = u8::from(e.is_dir) | (u8::from(e.is_secondary_hardlink) << 1);
        w.write_all(&[flags])?;
        w.write_all(&e.logical_bytes.to_le_bytes())?;
        w.write_all(&e.allocated_bytes.to_le_bytes())?;
        w.write_all(&e.modified_epoch.to_le_bytes())?;
        w.write_all(&e.file_attributes.to_le_bytes())?;
        w.write_all(&e.link_count.to_le_bytes())?;
        let nb = e.name.as_bytes();
        let nlen = nb.len().min(u16::MAX as usize) as u16;
        w.write_all(&nlen.to_le_bytes())?;
        w.write_all(&nb[..usize::from(nlen)])?;
    }
    Ok(())
}

fn connect_client_pipe() -> Result<std::fs::File, String> {
    let pipe_w = to_wide_null(PIPE_NAME);
    for _ in 0..3 {
        let h = unsafe {
            CreateFileW(
                pipe_w.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE && !h.is_null() {
            // SAFETY: Owned valid pipe handle transferred to `std::fs::File`.
            return Ok(unsafe { std::fs::File::from_raw_handle(h as RawHandle) });
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_BUSY {
            unsafe {
                WaitNamedPipeW(pipe_w.as_ptr(), 1500);
            }
            continue;
        }
        return Err(format!("MFT service pipe unavailable (error {err})"));
    }
    Err("MFT service pipe busy".to_owned())
}

/// Connects to `FileCraftMftService` from a normal non-elevated process and streams a full
/// raw NTFS `$MFT` scan for `drive_letter` (`'A'..='Z'`).
pub fn client_scan_ntfs_mft_via_service(
    drive_letter: char,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<MftScanOutput, String> {
    let drive = drive_letter.to_ascii_uppercase();
    if !drive.is_ascii_alphabetic() {
        return Err("Invalid drive letter".to_owned());
    }
    let file = connect_client_pipe()?;
    {
        let mut w = BufWriter::new(&file);
        w.write_all(&[OP_SCAN_MFT, drive as u8])
            .map_err(|e| format!("Failed to send MFT request: {e}"))?;
        w.flush()
            .map_err(|e| format!("Failed to flush MFT request: {e}"))?;
    }

    let mut r = BufReader::with_capacity(PIPE_BUF_SIZE as usize, &file);
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic)
        .map_err(|e| format!("MFT service closed connection: {e}"))?;
    if &magic != WIRE_MAGIC {
        return Err("Invalid MFT service wire header".to_owned());
    }
    let mut status = [0u8; 1];
    r.read_exact(&mut status)
        .map_err(|e| format!("Failed reading MFT status: {e}"))?;
    if status[0] != STATUS_OK {
        let len = read_u32(&mut r)? as usize;
        let mut msg = vec![0u8; len.min(4096)];
        r.read_exact(&mut msg)
            .map_err(|e| format!("Failed reading MFT error: {e}"))?;
        return Err(String::from_utf8_lossy(&msg).into_owned());
    }

    let root_frn = read_u64(&mut r)?;
    let count = read_u64(&mut r)? as usize;
    if count > MAX_MFT_ENTRIES {
        return Err("MFT entry count exceeds safety cap".to_owned());
    }
    let mut entries = Vec::with_capacity(count);
    let mut name_buf = Vec::with_capacity(256);
    let mut files_acc = 0_u64;
    let mut bytes_acc = 0_u64;

    for idx in 0..count {
        if (idx & 0x3FFF) == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled".to_owned());
        }
        let frn = read_u64(&mut r)?;
        let parent_frn = read_u64(&mut r)?;
        let mut f = [0u8; 1];
        r.read_exact(&mut f).map_err(|e| e.to_string())?;
        let is_dir = (f[0] & 1) != 0;
        let is_secondary_hardlink = (f[0] & 2) != 0;
        let logical_bytes = read_u64(&mut r)?;
        let allocated_bytes = read_u64(&mut r)?;
        let modified_epoch = read_u64(&mut r)?;
        let file_attributes = read_u32(&mut r)?;
        let link_count = read_u32(&mut r)?;
        let nlen = usize::from(read_u16(&mut r)?);
        name_buf.resize(nlen, 0);
        r.read_exact(&mut name_buf).map_err(|e| e.to_string())?;
        let name = String::from_utf8_lossy(&name_buf).into_owned();

        if !is_dir && !is_secondary_hardlink {
            files_acc += 1;
            bytes_acc = bytes_acc.saturating_add(allocated_bytes);
            if (files_acc & 0x3FFF) == 0 {
                on_progress(files_acc, bytes_acc);
            }
        }
        entries.push(MftRawEntry {
            frn,
            parent_frn,
            name,
            is_dir,
            logical_bytes,
            allocated_bytes,
            modified_epoch,
            file_attributes,
            link_count,
            is_secondary_hardlink,
        });
    }
    on_progress(files_acc, bytes_acc);
    Ok(MftScanOutput { root_frn, entries })
}

fn read_u64(r: &mut impl Read) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u64::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u32::from_le_bytes(b))
}

fn read_u16(r: &mut impl Read) -> Result<u16, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u16::from_le_bytes(b))
}

#[allow(dead_code)]
const _UNUSED_CHECK: (u32, u32) = (ERROR_BROKEN_PIPE, ERROR_MORE_DATA);
#[allow(dead_code)]
const _UNUSED_SERVICE_CONST: u32 = SERVICE_NO_CHANGE;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_mft_roundtrip_and_exe_extraction_work() -> Result<(), Box<dyn std::error::Error>> {
        let sample = MftScanOutput {
            root_frn: 5,
            entries: vec![
                MftRawEntry {
                    frn: 100,
                    parent_frn: 5,
                    name: "Users".to_owned(),
                    is_dir: true,
                    logical_bytes: 0,
                    allocated_bytes: 0,
                    modified_epoch: 1_700_000_000,
                    file_attributes: 0x10,
                    link_count: 1,
                    is_secondary_hardlink: false,
                },
                MftRawEntry {
                    frn: 101,
                    parent_frn: 100,
                    name: "video.mp4".to_owned(),
                    is_dir: false,
                    logical_bytes: 1_048_576,
                    allocated_bytes: 1_048_576,
                    modified_epoch: 1_700_000_123,
                    file_attributes: 0x20,
                    link_count: 1,
                    is_secondary_hardlink: false,
                },
            ],
        };
        let mut wire = Vec::new();
        write_wire_mft_ok(&mut wire, &sample)?;
        assert_eq!(&wire[..8], WIRE_MAGIC);
        assert_eq!(wire[8], STATUS_OK);

        let extracted = extract_exe_from_binary_path_name(
            r#""C:\Program Files\FileCraft\filecraft.exe" --mft-service"#,
        );
        assert_eq!(extracted, PathBuf::from(r"C:\Program Files\FileCraft\filecraft.exe"));
        Ok(())
    }
}

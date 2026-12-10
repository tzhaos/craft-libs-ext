//! Crash-safe, transactional Windows self-update staging, installation, rollback, and logging.
//!
//! Parameterized by [`craft_update::App`] so every application in the ArtCraft desktop suite
//! (LoreCraft, TextCraft, ZipCraft, etc.) shares one hardened update installer with isolated
//! helper directories, plan manifests, diagnostic logs, and automatic rollback.
//!
//! Architecture:
//! - Detects `PortableZip`, `Msi`, and `StandaloneZip` Windows installs cleanly without rejecting
//!   unsigned open-source GitHub Releases (security is enforced via HTTPS-only GitHub URL
//!   confinement + mandatory SHA-256 verification both before staging and again inside the helper).
//! - Uses a kernel-managed exclusive lock file (`parent.lock`, `share_mode(0)`) so the post-exit
//!   update helper detects exact parent process termination with zero `unsafe` and zero polling
//!   subprocesses.
//! - Portable/Standalone ZIP installs extract into an isolated staging directory (defending
//!   against Zip-slip, Zip-bomb, and missing PE binaries), back up every overwritten file,
//!   replace files with AV-lock retry (main executable last), and automatically roll back on any
//!   failure — preserving a permanent `recovery-<ts>` directory if rollback hits a disk error.
//! - MSI installs preserve `INSTALLFOLDER` and scope (`perUser` vs `perMachine`) and automatically
//!   retry Windows Installer error `1618` (`ERROR_INSTALL_ALREADY_RUNNING`).

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use craft_atomic::atomic_write;
use craft_update::self_update::{self, Install};
use craft_update::{App, PackageKind, Paths};
use serde::{Deserialize, Serialize};

use crate::downloader::{sha256_file, verify_sha256};

/// CLI flag invoking the v2 JSON-manifest post-exit update helper.
pub const FINISH_UPDATE_V2_FLAG: &str = "--finish-update-v2";

const PLAN_SCHEMA_VERSION: u32 = 2;
const UPDATE_LOG_FILE: &str = "self-update.log";
const MAX_LOG_BYTES: u64 = 256 * 1024;
#[cfg(windows)]
const MAX_ZIP_FILES: usize = 10_000;
#[cfg(windows)]
const MAX_ZIP_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(windows)]
const MSI_MAX_1618_RETRIES: u32 = 5;

fn helper_dir_name(app_id: &str) -> String {
    format!("{app_id}-update-helper")
}

fn staging_dir_name(app_id: &str) -> String {
    format!("{app_id}-update-staging")
}

fn done_record_file(app_id: &str) -> String {
    format!("{app_id}-self-update-done.txt")
}

fn error_record_file(app_id: &str) -> String {
    format!("{app_id}-self-update-error.txt")
}

fn helper_exe_name(app_id: &str) -> String {
    format!("{app_id}-updater.exe")
}

fn updating_lock_name(app_id: &str) -> String {
    format!("{app_id}-updating.lock")
}

/// Returns the cross-process lock path held exclusively while a post-exit update is actively applying.
#[must_use]
pub fn updating_lock_path(paths: &Paths, app_id: &str) -> PathBuf {
    paths.cache.join(updating_lock_name(app_id))
}

/// Checks whether a post-exit self-update helper is currently replacing this application's files.
///
/// Returns `false` immediately during normal startup. If an update is actively in progress, waits
/// up to `timeout` for the helper to finish releasing its exclusive barrier lock and returns `true`.
#[must_use]
pub fn wait_if_update_in_progress(app: &App, timeout: Duration) -> bool {
    let Ok(paths) = Paths::for_app(app) else {
        return false;
    };
    let lock_path = updating_lock_path(&paths, app.id);
    wait_if_lock_held(&lock_path, timeout)
}

fn wait_if_lock_held(lock_path: &Path, timeout: Duration) -> bool {
    if !lock_path.exists() {
        return false;
    }
    let try_probe = || {
        let mut opts = OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        opts.open(lock_path).is_ok()
    };
    if try_probe() {
        // Stale leftover lock file from an abrupt crash; clean up and continue startup normally.
        let _ = std::fs::remove_file(lock_path);
        return false;
    }
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(120));
        if !lock_path.exists() || try_probe() {
            return true;
        }
    }
    true
}

fn env_prefix(app_id: &str) -> String {
    app_id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// Detected installation mode of the running application executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallKind {
    /// Portable ZIP layout with `portable.txt` next to the main executable.
    PortableZip,
    /// Unpacked standalone folder containing the main executable (updates via portable ZIP).
    StandaloneZip,
    /// Installed via Windows Installer (`.msi`).
    Msi { per_machine: bool },
}

impl InstallKind {
    /// Matching `craft-update` release asset kind for this installation.
    #[must_use]
    pub const fn package_kind(self) -> PackageKind {
        match self {
            Self::Msi { .. } => PackageKind::Msi,
            Self::PortableZip | Self::StandaloneZip => PackageKind::PortableZip,
        }
    }
}

/// Resolved target of the currently running application installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallTarget {
    pub kind: InstallKind,
    pub exe: PathBuf,
    pub dir: PathBuf,
}

fn default_app_id() -> String {
    "craft".to_owned()
}

fn default_app_name() -> String {
    "ArtCraft".to_owned()
}

/// Typed, schema-versioned update plan persisted atomically for the post-exit helper.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub schema_version: u32,
    #[serde(default = "default_app_id")]
    pub app_id: String,
    #[serde(default = "default_app_name")]
    pub app_name: String,
    pub parent_pid: u32,
    pub parent_lock_path: PathBuf,
    pub install_kind: InstallKind,
    pub target_exe: PathBuf,
    pub target_dir: PathBuf,
    pub package_path: PathBuf,
    pub expected_sha256: String,
    pub target_version: String,
    pub previous_version: String,
    pub log_path: PathBuf,
    pub done_path: PathBuf,
    pub error_path: PathBuf,
    pub staging_dir: PathBuf,
    #[serde(default)]
    pub updating_lock_path: Option<PathBuf>,
    #[serde(default)]
    pub relaunch_args: Vec<String>,
    #[serde(default)]
    pub uninstall_product_codes: Vec<String>,
}

/// Verified, staged update ready to execute immediately when the host app exits.
pub struct StagedUpdate {
    app_id: String,
    helper_exe: PathBuf,
    plan_path: PathBuf,
    /// Held exclusively until the parent process exits so the helper detects exit instantaneously.
    _parent_lock: Option<File>,
}

impl std::fmt::Debug for StagedUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagedUpdate")
            .field("app_id", &self.app_id)
            .field("helper_exe", &self.helper_exe)
            .field("plan_path", &self.plan_path)
            .finish()
    }
}

impl StagedUpdate {
    /// Updates optional relaunch arguments and conflicting MSI product codes inside the staged `plan.json`.
    pub fn configure_plan(
        &mut self,
        relaunch_args: Vec<String>,
        uninstall_product_codes: Vec<String>,
    ) -> Result<(), String> {
        let raw = std::fs::read_to_string(&self.plan_path).map_err(|e| format!("Couldn't read staged plan: {e}"))?;
        let mut plan: UpdatePlan = serde_json::from_str(&raw).map_err(|e| format!("Invalid staged plan JSON: {e}"))?;
        for code in &uninstall_product_codes {
            if !is_valid_msi_guid(code) {
                return Err(format!("Refused invalid MSI ProductCode GUID: {code}"));
            }
        }
        plan.relaunch_args = relaunch_args;
        plan.uninstall_product_codes = uninstall_product_codes;
        let json = serde_json::to_vec_pretty(&plan).map_err(|e| format!("Couldn't serialize staged plan: {e}"))?;
        atomic_write(&self.plan_path, &json).map_err(|e| format!("Couldn't update staged plan: {e}"))
    }

    /// Spawns the detached post-exit helper. Call only when the host application is definitely closing.
    pub fn start_on_exit(&mut self) -> Result<(), String> {
        let prefix = env_prefix(&self.app_id);
        let mut cmd = std::process::Command::new(&self.helper_exe);
        cmd.arg(FINISH_UPDATE_V2_FLAG).arg(&self.plan_path);
        cmd.env_remove(format!("{prefix}_UPDATE_DEV")).env_remove("CRAFT_UPDATE_DEV").env_remove(format!("{prefix}_PRETEND_VERSION"));
        spawn_detached(cmd).map_err(|e| format!("Couldn't start update helper: {e}"))
    }
}

/// Result of a previously scheduled self-update, surfaced once on the next launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupUpdateOutcome {
    Installed(String),
    Failed { reason: String, log_path: PathBuf },
}

/// Path to the application's persistent self-update diagnostic log.
#[must_use]
pub fn update_log_path(paths: &Paths) -> PathBuf {
    paths.logs().join(UPDATE_LOG_FILE)
}

/// Executes the Windows post-exit self-update helper if launched with `--finish-update-v2`
/// (or legacy `--finish-update`).
///
/// Must be called at the very start of `main()` before single-instance forwarding or UI creation.
#[must_use]
pub fn try_finish_self_update(app: &App, args: &[OsString]) -> Option<Result<(), String>> {
    if let Some(res) = try_finish_update_v2(args) {
        return Some(res);
    }
    #[cfg(windows)]
    {
        self_update::finish(app, args)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, args);
        None
    }
}

/// Detects how the running application binary was installed, or returns `None` for Cargo dev trees
/// and external package managers (`winget`, `scoop`, `chocolatey`, `WindowsApps`).
#[must_use]
pub fn detect_current_install(app: &App) -> Option<InstallTarget> {
    let exe = std::env::current_exe().ok()?;
    let prefix = env_prefix(app.id);
    let opt_in = std::env::var_os(format!("{prefix}_UPDATE_DEV")).is_some() || std::env::var_os("CRAFT_UPDATE_DEV").is_some();
    detect_install_at(app, &exe, opt_in)
}

pub(crate) fn detect_install_at(app: &App, exe: &Path, opt_in: bool) -> Option<InstallTarget> {
    let canonical = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    if !opt_in && is_cargo_dev_binary(&canonical) {
        return None;
    }
    if is_package_manager_managed(&canonical) {
        return None;
    }
    let dir = canonical.parent()?.to_path_buf();
    if dir.join("portable.txt").is_file() {
        return Some(InstallTarget { kind: InstallKind::PortableZip, exe: canonical, dir });
    }
    if let Some(Install::Msi(_)) = self_update::current(app) {
        let per_machine = looks_like_machine_program_files(&dir);
        return Some(InstallTarget { kind: InstallKind::Msi { per_machine }, exe: canonical, dir });
    }
    if looks_like_msi_install_dir(&dir, app) {
        let per_machine = looks_like_machine_program_files(&dir);
        return Some(InstallTarget { kind: InstallKind::Msi { per_machine }, exe: canonical, dir });
    }
    canonical.is_file().then_some(InstallTarget { kind: InstallKind::StandaloneZip, exe: canonical, dir })
}

/// Verifies cache and target permissions BEFORE downloading the release artifact.
pub fn preflight_check(app: &App, target: &InstallTarget, paths: &Paths) -> Result<(), String> {
    std::fs::create_dir_all(&paths.cache).map_err(|e| format!("Couldn't create update cache folder: {e}"))?;
    std::fs::create_dir_all(paths.downloads()).map_err(|e| format!("Couldn't create downloads folder: {e}"))?;
    std::fs::create_dir_all(paths.logs()).map_err(|e| format!("Couldn't create logs folder: {e}"))?;
    if matches!(target.kind, InstallKind::PortableZip | InstallKind::StandaloneZip) {
        probe_writable_dir(app.id, &target.dir).map_err(|e| {
            format!(
                "{}'s installation folder ({}) is not writable ({e}). Move {} to a user-writable folder or update manually.",
                app.name,
                target.dir.display(),
                app.name
            )
        })?;
    }
    Ok(())
}

/// Parameters for [`stage_update`].
pub struct StageRequest<'a> {
    pub app: &'a App,
    pub target: &'a InstallTarget,
    pub paths: &'a Paths,
    pub package_path: &'a Path,
    pub expected_sha256: &'a str,
    pub target_version: &'a str,
    pub previous_version: &'a str,
}

/// Copies the running executable to the update helper cache, acquires `parent.lock`, and writes
/// `plan.json` atomically so `on_exit()` only needs to spawn the detached helper.
pub fn stage_update(req: &StageRequest<'_>) -> Result<StagedUpdate, String> {
    let app = req.app;
    let helper_dir = req.paths.cache.join(helper_dir_name(app.id));
    let _ = std::fs::remove_dir_all(&helper_dir);
    std::fs::create_dir_all(&helper_dir).map_err(|e| format!("Couldn't create update helper directory: {e}"))?;

    let current_exe = std::env::current_exe().map_err(|e| format!("Couldn't locate current executable: {e}"))?;
    let helper_exe = helper_dir.join(helper_exe_name(app.id));
    copy_retrying(&current_exe, &helper_exe).map_err(|e| format!("Couldn't stage update helper executable: {e}"))?;

    let lock_path = helper_dir.join("parent.lock");
    let parent_lock = acquire_exclusive_lock(&lock_path)?;

    let plan = UpdatePlan {
        schema_version: PLAN_SCHEMA_VERSION,
        app_id: app.id.to_owned(),
        app_name: app.name.to_owned(),
        parent_pid: std::process::id(),
        parent_lock_path: lock_path,
        install_kind: req.target.kind,
        target_exe: req.target.exe.clone(),
        target_dir: req.target.dir.clone(),
        package_path: req.package_path.to_path_buf(),
        expected_sha256: req.expected_sha256.to_ascii_lowercase(),
        target_version: req.target_version.to_owned(),
        previous_version: req.previous_version.to_owned(),
        log_path: update_log_path(req.paths),
        done_path: req.paths.data.join(done_record_file(app.id)),
        error_path: req.paths.logs().join(error_record_file(app.id)),
        staging_dir: req.paths.cache.join(staging_dir_name(app.id)),
        updating_lock_path: Some(updating_lock_path(req.paths, app.id)),
        relaunch_args: Vec::new(),
        uninstall_product_codes: Vec::new(),
    };

    let plan_path = helper_dir.join("plan.json");
    let json = serde_json::to_vec_pretty(&plan).map_err(|e| format!("Couldn't serialize update plan: {e}"))?;
    atomic_write(&plan_path, &json).map_err(|e| format!("Couldn't write update plan: {e}"))?;

    // Clear stale outcome records from any prior attempt before staging the new one.
    let _ = std::fs::remove_file(&plan.done_path);
    let _ = std::fs::remove_file(&plan.error_path);

    Ok(StagedUpdate { app_id: app.id.to_owned(), helper_exe, plan_path, _parent_lock: Some(parent_lock) })
}

/// Validates and stages a user-selected local `.msi` or `.zip` package for transactional installation.
pub fn stage_local_package(
    app: &App,
    target: &InstallTarget,
    paths: &Paths,
    local_path: &Path,
    current_version: &str,
) -> Result<(StagedUpdate, String), String> {
    if !local_path.is_file() {
        return Err(format!("Selected package does not exist: {}", local_path.display()));
    }
    let ext = local_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let effective_kind = match ext.as_str() {
        "msi" => {
            if !has_ole_compound_header(local_path) {
                return Err("Selected .msi file does not have a valid Windows Installer header.".to_owned());
            }
            match target.kind {
                InstallKind::Msi { per_machine } => InstallKind::Msi { per_machine },
                InstallKind::PortableZip | InstallKind::StandaloneZip => InstallKind::Msi { per_machine: false },
            }
        }
        "zip" => {
            if !has_zip_magic_header(local_path) {
                return Err("Selected .zip file is not a valid ZIP archive.".to_owned());
            }
            match target.kind {
                InstallKind::PortableZip => InstallKind::PortableZip,
                _ => InstallKind::StandaloneZip,
            }
        }
        _ => return Err("Only .msi and .zip installation packages are supported.".to_owned()),
    };

    let effective_target = InstallTarget { kind: effective_kind, exe: target.exe.clone(), dir: target.dir.clone() };
    preflight_check(app, &effective_target, paths)?;
    let sha = sha256_file(local_path).map_err(|e| format!("Couldn't hash local package: {e}"))?;
    let label = local_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "local-package".to_owned());

    let staged = stage_update(&StageRequest {
        app,
        target: &effective_target,
        paths,
        package_path: local_path,
        expected_sha256: &sha,
        target_version: &label,
        previous_version: current_version,
    })?;
    Ok((staged, label))
}

/// Executes the v2 post-exit update helper when launched with `--finish-update-v2 <plan.json>`.
#[must_use]
pub fn try_finish_update_v2(args: &[OsString]) -> Option<Result<(), String>> {
    if args.first().is_none_or(|a| a != FINISH_UPDATE_V2_FLAG) {
        return None;
    }
    let Some(plan_arg) = args.get(1) else {
        return Some(Err("Update helper missing plan manifest path.".to_owned()));
    };
    let plan_path = PathBuf::from(plan_arg);
    Some(run_update_helper(&plan_path))
}

/// Reads and consumes the outcome of the previous self-update (v2 or legacy `craft-update`).
#[must_use]
pub fn take_startup_outcome(app: &App, paths: &Paths, running_version: &str) -> Option<StartupUpdateOutcome> {
    let err_path = paths.logs().join(error_record_file(app.id));
    let done_path = paths.data.join(done_record_file(app.id));
    let log_path = update_log_path(paths);

    if let Ok(reason) = std::fs::read_to_string(&err_path) {
        let _ = std::fs::remove_file(&err_path);
        let _ = std::fs::remove_file(&done_path);
        let trimmed = reason.trim();
        let text = if trimmed.is_empty() { "Unknown installation error." } else { trimmed };
        return Some(StartupUpdateOutcome::Failed { reason: text.to_owned(), log_path });
    }
    if let Ok(ver) = std::fs::read_to_string(&done_path) {
        let _ = std::fs::remove_file(&done_path);
        let trimmed = ver.trim().trim_start_matches('v');
        let running = running_version.trim().trim_start_matches('v');
        if !trimmed.is_empty() && trimmed == running {
            return Some(StartupUpdateOutcome::Installed(trimmed.to_owned()));
        }
    }
    match self_update::take_outcome(paths, running_version) {
        Some(self_update::Outcome::Installed(ver)) => Some(StartupUpdateOutcome::Installed(ver.to_string())),
        Some(self_update::Outcome::Failed(reason)) => Some(StartupUpdateOutcome::Failed { reason, log_path }),
        None => None,
    }
}

fn run_update_helper(plan_path: &Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(plan_path).map_err(|e| format!("Couldn't read update plan: {e}"))?;
    let plan: UpdatePlan = serde_json::from_str(&raw).map_err(|e| format!("Invalid update plan JSON: {e}"))?;
    if plan.schema_version != PLAN_SCHEMA_VERSION {
        return Err(format!("Unsupported update plan schema version {}.", plan.schema_version));
    }

    let mut log = UpdateLogger::open(&plan.log_path);
    let updating_lock_guard = plan.updating_lock_path.as_deref().and_then(|p| {
        if let Some(par) = p.parent() {
            let _ = std::fs::create_dir_all(par);
        }
        acquire_exclusive_lock(p).ok().map(|f| (f, p.to_path_buf()))
    });
    log.line(&format!(
        "Helper started (pid={}): updating {} {} -> {} ({:?})",
        std::process::id(),
        plan.app_name,
        plan.previous_version,
        plan.target_version,
        plan.install_kind
    ));

    let parent_exited = wait_for_parent_lock_release(&plan.parent_lock_path, Duration::from_secs(60));
    if !parent_exited {
        let msg = format!("{} did not finish exiting within 60 seconds; update aborted safely.", plan.app_name);
        log.line(&msg);
        record_error(&plan.error_path, &msg);
        if let Some((guard, p)) = updating_lock_guard {
            drop(guard);
            let _ = std::fs::remove_file(p);
        }
        return Err(msg);
    }
    let _ = std::fs::remove_file(&plan.parent_lock_path);
    log.line("Parent process exited cleanly.");

    let install_result = execute_verified_install(&plan, &mut log);
    match &install_result {
        Ok(()) => {
            log.line(&format!("Update to {} succeeded.", plan.target_version));
            // Only delete cached downloads inside our own cache directory; never delete a user's local package.
            if plan.package_path.starts_with(plan.staging_dir.parent().unwrap_or(&plan.staging_dir)) {
                let _ = std::fs::remove_file(&plan.package_path);
            }
            let _ = std::fs::remove_dir_all(&plan.staging_dir);
            let _ = atomic_write(&plan.done_path, plan.target_version.as_bytes());
        }
        Err(err) => {
            log.line(&format!("Update failed: {err}"));
            record_error(&plan.error_path, err);
        }
    }

    // Release updating barrier BEFORE relaunching so the newly launched process starts immediately.
    if let Some((guard, p)) = updating_lock_guard {
        drop(guard);
        let _ = std::fs::remove_file(p);
    }

    // Relaunch the new executable on success, or the intact previous executable on failure.
    if plan.target_exe.is_file() {
        log.line(&format!("Relaunching {}", plan.target_exe.display()));
        let mut cmd = std::process::Command::new(&plan.target_exe);
        for arg in &plan.relaunch_args {
            cmd.arg(arg);
        }
        if let Err(err) = spawn_detached(cmd) {
            let msg = format!("Couldn't relaunch {} after update: {err}", plan.app_name);
            log.line(&msg);
            if install_result.is_ok() {
                let _ = std::fs::remove_file(&plan.done_path);
                record_error(&plan.error_path, &msg);
                return Err(msg);
            }
        }
    }
    install_result
}

fn execute_verified_install(plan: &UpdatePlan, log: &mut UpdateLogger) -> Result<(), String> {
    if !plan.package_path.is_file() {
        return Err(format!("Staged update package missing at {}.", plan.package_path.display()));
    }
    log.line("Re-verifying package SHA-256 inside update helper…");
    let valid = verify_sha256(&plan.package_path, &plan.expected_sha256)?;
    if !valid {
        return Err("Staged update package failed SHA-256 verification inside helper; refusing to install.".to_owned());
    }
    log.line("SHA-256 verified.");

    wait_for_target_unlocked(&plan.target_exe, Duration::from_secs(10));

    #[cfg(windows)]
    if !plan.uninstall_product_codes.is_empty() {
        for code in &plan.uninstall_product_codes {
            if is_valid_msi_guid(code) {
                run_msi_uninstall(code, log)?;
            }
        }
    }

    match plan.install_kind {
        InstallKind::PortableZip | InstallKind::StandaloneZip => {
            #[cfg(windows)]
            {
                let exe_name = plan.target_exe.file_name().ok_or_else(|| "Target executable has no file name.".to_owned())?;
                install_portable_zip(&plan.package_path, &plan.staging_dir, &plan.target_dir, exe_name, log)
            }
            #[cfg(not(windows))]
            {
                let _ = log;
                Err("Windows portable ZIP self-update is only supported on Windows.".to_owned())
            }
        }
        InstallKind::Msi { per_machine } => {
            #[cfg(windows)]
            {
                run_msi_upgrade(&plan.package_path, &plan.target_dir, per_machine, log)
            }
            #[cfg(not(windows))]
            {
                let _ = (per_machine, log);
                Err("MSI self-update is only supported on Windows.".to_owned())
            }
        }
    }
}

/// Transactional portable/standalone ZIP installer with full backup & automatic rollback.
#[cfg(windows)]
pub(crate) fn install_portable_zip(
    zip_path: &Path,
    staging_dir: &Path,
    target_dir: &Path,
    expected_exe_name: &OsStr,
    log: &mut UpdateLogger,
) -> Result<(), String> {
    let backup_dir = staging_dir.join("backup");
    if backup_dir.exists() {
        return Err(format!("A previous failed update left recovery files in {}; inspect or move them before updating again.", backup_dir.display()));
    }
    let _ = std::fs::remove_dir_all(staging_dir);
    let unpacked_dir = staging_dir.join("unpacked");
    std::fs::create_dir_all(&unpacked_dir).map_err(|e| format!("Couldn't create staging directory: {e}"))?;

    let mut keep_staging = false;
    let tx_paths = ZipTxPaths { zip_path, staging_dir, unpacked_dir: &unpacked_dir, backup_dir: &backup_dir, target_dir, expected_exe_name };
    let res = apply_zip_transaction(&tx_paths, log, &mut keep_staging);
    if !keep_staging {
        let _ = std::fs::remove_dir_all(staging_dir);
    }
    res
}

#[cfg(windows)]
struct ZipTxPaths<'a> {
    zip_path: &'a Path,
    staging_dir: &'a Path,
    unpacked_dir: &'a Path,
    backup_dir: &'a Path,
    target_dir: &'a Path,
    expected_exe_name: &'a OsStr,
}

#[cfg(windows)]
fn apply_zip_transaction(p: &ZipTxPaths<'_>, log: &mut UpdateLogger, keep_staging: &mut bool) -> Result<(), String> {
    let (zip_path, staging_dir, unpacked_dir, backup_dir, target_dir, expected_exe_name) =
        (p.zip_path, p.staging_dir, p.unpacked_dir, p.backup_dir, p.target_dir, p.expected_exe_name);
    let extracted = extract_zip_safely(zip_path, unpacked_dir)?;
    let top_wrapper = single_top_folder(&extracted);
    let mut pairs: Vec<(PathBuf, PathBuf)> = extracted
        .into_iter()
        .map(|rel| {
            let dest_rel = match &top_wrapper {
                Some(top) => rel.strip_prefix(top).map(Path::to_path_buf).map_err(|e| e.to_string())?,
                None => rel.clone(),
            };
            Ok((rel, dest_rel))
        })
        .collect::<Result<Vec<_>, String>>()?;

    // Ensure the main executable exists inside the ZIP and has a valid PE header ("MZ").
    let exe_pair = pairs
        .iter()
        .find(|(_, dest_rel)| {
            dest_rel.parent().is_some_and(|p| p.as_os_str().is_empty()) && eq_os_ignore_case(dest_rel.as_os_str(), expected_exe_name)
        })
        .ok_or_else(|| format!("Update archive does not contain {}.", expected_exe_name.to_string_lossy()))?
        .clone();
    let staged_exe_path = unpacked_dir.join(&exe_pair.0);
    if !has_pe_mz_header(&staged_exe_path) {
        return Err("Update archive executable is not a valid Windows PE binary.".to_owned());
    }
    let expected_exe_len = std::fs::metadata(&staged_exe_path).map(|m| m.len()).unwrap_or(0);

    // Replace the primary executable LAST so any mid-copy error triggers rollback before the main binary moves.
    pairs.sort_by_key(|(_, dest_rel)| u8::from(eq_os_ignore_case(dest_rel.as_os_str(), expected_exe_name)));

    log.line(&format!("Extracted {} files cleanly; starting transactional swap into {}.", pairs.len(), target_dir.display()));

    let mut backed_up: Vec<PathBuf> = Vec::new();
    let mut newly_created: Vec<PathBuf> = Vec::new();

    let swap_result = (|| -> Result<(), String> {
        for (src_rel, dest_rel) in &pairs {
            let dst = target_dir.join(dest_rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
            }
            if dst.is_file() {
                let bak = backup_dir.join(dest_rel);
                if let Some(parent) = bak.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create backup dir: {e}"))?;
                }
                copy_retrying(&dst, &bak).map_err(|e| format!("Couldn't back up {}: {e}", dst.display()))?;
                backed_up.push(dest_rel.clone());
            } else {
                newly_created.push(dst.clone());
            }
            let src = unpacked_dir.join(src_rel);
            copy_retrying(&src, &dst).map_err(|e| format!("Couldn't replace {}: {e}", dst.display()))?;
        }

        // Post-swap integrity check on the newly installed executable.
        let installed_exe = target_dir.join(expected_exe_name);
        let actual_len = std::fs::metadata(&installed_exe).map(|m| m.len()).unwrap_or(0);
        if actual_len != expected_exe_len || !has_pe_mz_header(&installed_exe) {
            return Err(format!("Post-install verification of {} failed; rolling back.", expected_exe_name.to_string_lossy()));
        }
        Ok(())
    })();

    if let Err(err) = swap_result {
        log.line(&format!("Swap failed ({err}); initiating automatic rollback of {} file(s).", backed_up.len()));
        for created in &newly_created {
            let _ = std::fs::remove_file(created);
        }
        for rel in &backed_up {
            let bak = backup_dir.join(rel);
            let dst = target_dir.join(rel);
            if let Err(restore_err) = copy_retrying(&bak, &dst) {
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let stem = staging_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "update-staging".to_owned());
                let recovery = staging_dir.with_file_name(format!("{stem}-recovery-{stamp}"));
                let saved_at = if std::fs::rename(backup_dir, &recovery).is_ok() {
                    recovery
                } else {
                    *keep_staging = true;
                    backup_dir.to_path_buf()
                };
                return Err(format!(
                    "{err}; rollback couldn't restore {} ({restore_err}). Backup preserved at {}",
                    dst.display(),
                    saved_at.display()
                ));
            }
        }
        log.line("Automatic rollback restored the previous version cleanly.");
        return Err(err);
    }

    Ok(())
}

#[cfg(windows)]
fn extract_zip_safely(zip_path: &Path, unpacked_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let file = File::open(zip_path).map_err(|e| format!("Couldn't open update ZIP: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Corrupted update ZIP archive: {e}"))?;
    if archive.len() > MAX_ZIP_FILES {
        return Err("Update ZIP contains too many files.".to_owned());
    }
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    let mut seen_lower = std::collections::BTreeSet::new();

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| format!("ZIP read error: {e}"))?;
        let rel = entry.enclosed_name().ok_or_else(|| "Update ZIP contains an unsafe path.".to_owned())?;
        if rel.components().any(|c| !matches!(c, Component::Normal(_)))
            || entry.name().is_err_and(|_| true)
            || entry.name().is_ok_and(|n| n.contains(['\\', ':']))
            || entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000)
        {
            return Err("Update ZIP contains an unsafe path or symlink.".to_owned());
        }
        if !seen_lower.insert(rel.to_string_lossy().to_ascii_lowercase()) {
            return Err("Update ZIP contains duplicate or colliding file paths.".to_owned());
        }
        let target = unpacked_dir.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| format!("Couldn't create directory: {e}"))?;
            continue;
        }
        let declared = entry.size();
        total_bytes = total_bytes
            .checked_add(declared)
            .filter(|&b| b <= MAX_ZIP_UNPACKED_BYTES)
            .ok_or_else(|| "Update ZIP exceeds maximum unpacked size.".to_owned())?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create parent directory: {e}"))?;
        }
        let mut out = OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| format!("Couldn't unpack file: {e}"))?;
        let copied = std::io::copy(&mut (&mut entry).take(declared.saturating_add(1)), &mut out).map_err(|e| format!("Couldn't unpack file: {e}"))?;
        if copied != declared {
            return Err("Update ZIP entry unpacked to unexpected length.".to_owned());
        }
        files.push(rel);
    }
    Ok(files)
}

#[cfg(windows)]
fn run_msi_upgrade(msi_path: &Path, target_dir: &Path, per_machine: bool, log: &mut UpdateLogger) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let msiexec = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join(r"System32\msiexec.exe");
    let msi_log = msi_path.with_extension("msi.log");
    let dir_str = target_dir.to_str().ok_or_else(|| "Install directory contains non-UTF-8 characters.".to_owned())?;
    if dir_str.chars().any(|c| c == '"' || c.is_control()) {
        return Err("Install directory path contains unsafe characters for MSI.".to_owned());
    }

    for attempt in 1..=MSI_MAX_1618_RETRIES {
        log.line(&format!("Running msiexec attempt {attempt}/{MSI_MAX_1618_RETRIES} (per_machine={per_machine})…"));
        let mut cmd = std::process::Command::new(&msiexec);
        cmd.arg("/i").arg(msi_path).arg("/passive").arg("/norestart").arg("/l*v").arg(&msi_log);
        cmd.raw_arg(format!("INSTALLFOLDER=\"{dir_str}\""));
        if per_machine {
            cmd.arg("ALLUSERS=1");
        } else {
            cmd.arg("MSIINSTALLPERUSER=1");
        }

        let status = cmd.status().map_err(|e| format!("Couldn't launch Windows Installer: {e}"))?;
        match status.code() {
            Some(0 | 3010 | 1641) => {
                log.line(&format!("msiexec completed cleanly with exit code {:?}.", status.code()));
                return Ok(());
            }
            Some(1618) if attempt < MSI_MAX_1618_RETRIES => {
                log.line("msiexec returned 1618 (another Windows Installer is busy); waiting 4s before retry…");
                std::thread::sleep(Duration::from_secs(4));
            }
            Some(1618) => {
                return Err("Another Windows Installer operation stayed busy. Please wait a moment and retry.".to_owned());
            }
            Some(1602) => return Err("Windows Installer was cancelled by the user.".to_owned()),
            Some(1925 | 1303) => {
                return Err(format!("Administrator permission is required to update this installation. Log: {}", msi_log.display()));
            }
            Some(code) => {
                return Err(format!("Windows Installer exited with error {code}. Verbose log: {}", msi_log.display()));
            }
            None => return Err("Windows Installer was terminated unexpectedly.".to_owned()),
        }
    }
    Err("Windows Installer did not complete.".to_owned())
}

#[cfg(windows)]
fn run_msi_uninstall(product_code: &str, log: &mut UpdateLogger) -> Result<(), String> {
    let msiexec = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join(r"System32\msiexec.exe");
    for attempt in 1..=3_u32 {
        log.line(&format!("Uninstalling conflicting MSI {product_code} (attempt {attempt}/3)…"));
        let status = std::process::Command::new(&msiexec)
            .arg("/x")
            .arg(product_code)
            .arg("/passive")
            .arg("/norestart")
            .status()
            .map_err(|e| format!("Couldn't launch msiexec uninstall: {e}"))?;
        match status.code() {
            Some(0 | 1605 | 3010 | 1641) => {
                log.line(&format!("Conflicting MSI {product_code} cleaned (exit={:?}).", status.code()));
                return Ok(());
            }
            Some(1618) if attempt < 3 => {
                std::thread::sleep(Duration::from_secs(3));
            }
            Some(code) => {
                return Err(format!("Failed to uninstall conflicting MSI {product_code} (exit code {code})."));
            }
            None => return Err(format!("Uninstall of conflicting MSI {product_code} terminated unexpectedly.")),
        }
    }
    Ok(())
}

fn acquire_exclusive_lock(path: &Path) -> Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(path).map_err(|e| format!("Couldn't create update parent lock: {e}"))
}

fn wait_for_parent_lock_release(lock_path: &Path, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !lock_path.exists() {
            return true;
        }
        let mut opts = OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        if opts.open(lock_path).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    false
}

fn wait_for_target_unlocked(target_exe: &Path, timeout: Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !target_exe.exists() {
            return;
        }
        let mut opts = OpenOptions::new();
        opts.write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        if opts.open(target_exe).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn copy_retrying(from: &Path, to: &Path) -> Result<(), std::io::Error> {
    let mut wait = Duration::from_millis(120);
    loop {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) && wait <= Duration::from_secs(3) => {
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2);
            }
            Err(e) => return Err(e),
        }
    }
}

fn probe_writable_dir(app_id: &str, dir: &Path) -> Result<(), std::io::Error> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let probe = dir.join(format!(".{app_id}-write-probe-{}-{stamp}", std::process::id()));
    let file = OpenOptions::new().write(true).create_new(true).open(&probe)?;
    drop(file);
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn spawn_detached(mut cmd: std::process::Command) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let _ = cmd.spawn()?;
    Ok(())
}

fn record_error(path: &Path, msg: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = atomic_write(path, msg.as_bytes());
}

fn has_ole_compound_header(path: &Path) -> bool {
    let mut magic = [0u8; 8];
    File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok()
        && magic == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

fn has_zip_magic_header(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok()
        && matches!(magic, [0x50, 0x4B, 0x03, 0x04] | [0x50, 0x4B, 0x05, 0x06])
}

/// Validates strict `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` Windows Installer GUID format.
#[must_use]
pub fn is_valid_msi_guid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    for (i, &ch) in b[1..37].iter().enumerate() {
        let is_dash = matches!(i, 8 | 13 | 18 | 23);
        if is_dash {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn has_pe_mz_header(path: &Path) -> bool {
    let mut magic = [0u8; 2];
    File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && magic == *b"MZ"
}

#[cfg(windows)]
fn eq_os_ignore_case(a: &OsStr, b: &OsStr) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(windows)]
fn single_top_folder(files: &[PathBuf]) -> Option<PathBuf> {
    let first = files.first()?.components().next()?;
    files
        .iter()
        .all(|f| {
            let mut comps = f.components();
            comps.next() == Some(first) && comps.next().is_some()
        })
        .then(|| PathBuf::from(first.as_os_str()))
}

fn is_cargo_dev_binary(exe: &Path) -> bool {
    exe.ancestors().skip(1).any(|dir| {
        if dir.join(".rustc_info.json").is_file() {
            return true;
        }
        let is_profile = dir.join(".cargo-lock").is_file() || [".fingerprint", "deps", "build"].iter().all(|n| dir.join(n).is_dir());
        is_profile && dir.parent().is_some_and(|p| p.join("CACHEDIR.TAG").is_file() || p.parent().is_some_and(|gp| gp.join("CACHEDIR.TAG").is_file()))
    })
}

fn is_package_manager_managed(exe: &Path) -> bool {
    let lower = exe.to_string_lossy().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split(['\\', '/']).collect();
    parts.contains(&"windowsapps")
        || parts.windows(2).any(|w| matches!((w[0], w[1]), ("scoop", "apps" | "shims") | ("winget", "packages") | ("chocolatey", "lib" | "bin")))
}

fn looks_like_machine_program_files(dir: &Path) -> bool {
    let lower = dir.to_string_lossy().to_ascii_lowercase();
    lower.contains("\\program files\\") || lower.contains("\\program files (x86)\\")
}

fn looks_like_msi_install_dir(dir: &Path, app: &App) -> bool {
    let lower = dir.to_string_lossy().to_ascii_lowercase();
    let id_lower = app.id.to_ascii_lowercase();
    let name_lower = app.name.to_ascii_lowercase();
    for stem in [&id_lower, &name_lower] {
        if lower.contains(&format!("\\program files\\{stem}"))
            || lower.contains(&format!("\\program files (x86)\\{stem}"))
            || lower.contains(&format!("\\appdata\\local\\programs\\{stem}"))
        {
            return true;
        }
    }
    false
}

pub(crate) struct UpdateLogger {
    file: Option<File>,
}

impl UpdateLogger {
    fn open(path: &Path) -> Self {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
            let _ = std::fs::remove_file(path);
        }
        let file = OpenOptions::new().create(true).append(true).open(path).ok();
        Self { file }
    }

    #[cfg(test)]
    fn noop() -> Self {
        Self { file: None }
    }

    pub(crate) fn line(&mut self, msg: &str) {
        if let Some(file) = self.file.as_mut() {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let _ = writeln!(file, "[{secs}] {msg}");
            let _ = file.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{is_cargo_dev_binary, is_package_manager_managed};

    #[test]
    fn detects_package_managers_and_cargo_trees() {
        assert!(is_package_manager_managed(Path::new(r"C:\Users\Alice\scoop\apps\lorecraft\current\lorecraft.exe")));
        assert!(is_package_manager_managed(Path::new(r"C:\Users\Alice\AppData\Local\Microsoft\WinGet\Packages\LoreCraft\lorecraft.exe")));
        assert!(is_package_manager_managed(Path::new(r"C:\ProgramData\chocolatey\bin\lorecraft.exe")));
        assert!(!is_package_manager_managed(Path::new(r"D:\Tools\LoreCraft\lorecraft.exe")));

        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join(".rustc_info.json"), "{}").expect("marker");
        let dev_exe = tmp.path().join("debug").join("lorecraft.exe");
        std::fs::create_dir_all(dev_exe.parent().expect("parent")).expect("mkdir");
        std::fs::write(&dev_exe, b"MZ").expect("exe");
        assert!(is_cargo_dev_binary(&dev_exe));
    }

    #[cfg(windows)]
    #[test]
    fn portable_zip_atomic_swap_preserves_user_files_and_rejects_zip_slip() {
        use std::ffi::OsStr;
        use std::io::Write;

        use super::{UpdateLogger, install_portable_zip};

        let tmp = tempfile::tempdir().expect("tempdir");
        let install_dir = tmp.path().join("app");
        let staging_dir = tmp.path().join("staging");
        std::fs::create_dir_all(&install_dir).expect("mkdir");
        std::fs::write(install_dir.join("lorecraft.exe"), b"MZ-OLD-BINARY").expect("old exe");
        std::fs::write(install_dir.join("portable.txt"), b"keep-me").expect("portable marker");
        std::fs::write(install_dir.join("user-notes.txt"), b"my-data").expect("user file");

        let good_zip = tmp.path().join("good.zip");
        {
            let f = std::fs::File::create(&good_zip).expect("create zip");
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("lorecraft-0.2.0/lorecraft.exe", opts).expect("start exe");
            z.write_all(b"MZ-NEW-BINARY-V2").expect("write exe");
            z.start_file("lorecraft-0.2.0/lorecraft-cli.exe", opts).expect("start cli");
            z.write_all(b"MZ-NEW-CLI").expect("write cli");
            z.finish().expect("finish zip");
        }

        let mut log = UpdateLogger::noop();
        install_portable_zip(&good_zip, &staging_dir, &install_dir, OsStr::new("lorecraft.exe"), &mut log).expect("swap ok");
        assert_eq!(std::fs::read(install_dir.join("lorecraft.exe")).expect("read exe"), b"MZ-NEW-BINARY-V2");
        assert_eq!(std::fs::read(install_dir.join("lorecraft-cli.exe")).expect("read cli"), b"MZ-NEW-CLI");
        assert_eq!(std::fs::read(install_dir.join("portable.txt")).expect("read marker"), b"keep-me");
        assert_eq!(std::fs::read(install_dir.join("user-notes.txt")).expect("read user"), b"my-data");
        assert!(!staging_dir.exists());

        let evil_zip = tmp.path().join("evil.zip");
        {
            let f = std::fs::File::create(&evil_zip).expect("create evil zip");
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("../escape.exe", opts).expect("start evil");
            z.write_all(b"MZ-EVIL").expect("write evil");
            z.finish().expect("finish evil");
        }
        let err = install_portable_zip(&evil_zip, &staging_dir, &install_dir, OsStr::new("lorecraft.exe"), &mut log).expect_err("must reject");
        assert!(err.contains("unsafe path"));
        assert_eq!(std::fs::read(install_dir.join("lorecraft.exe")).expect("still v2"), b"MZ-NEW-BINARY-V2");
    }

    #[cfg(windows)]
    #[test]
    fn portable_zip_rolls_back_when_main_executable_is_locked() {
        use std::ffi::OsStr;
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;

        use super::{UpdateLogger, install_portable_zip};

        let tmp = tempfile::tempdir().expect("tempdir");
        let install_dir = tmp.path().join("app");
        let staging_dir = tmp.path().join("staging");
        std::fs::create_dir_all(&install_dir).expect("mkdir");
        std::fs::write(install_dir.join("lorecraft.exe"), b"MZ-ORIGINAL-V1").expect("orig exe");
        std::fs::write(install_dir.join("lorecraft-cli.exe"), b"MZ-CLI-V1").expect("orig cli");

        let zip_path = tmp.path().join("update.zip");
        {
            let f = std::fs::File::create(&zip_path).expect("create zip");
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("lorecraft-cli.exe", opts).expect("start cli");
            z.write_all(b"MZ-CLI-V2").expect("write cli");
            z.start_file("lorecraft.exe", opts).expect("start exe");
            z.write_all(b"MZ-V2").expect("write exe");
            z.finish().expect("finish");
        }

        let _lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(install_dir.join("lorecraft.exe")).expect("lock exe");

        let mut log = UpdateLogger::noop();
        let err =
            install_portable_zip(&zip_path, &staging_dir, &install_dir, OsStr::new("lorecraft.exe"), &mut log).expect_err("must fail & rollback");
        assert!(err.contains("Couldn't replace"));
        assert_eq!(std::fs::read(install_dir.join("lorecraft-cli.exe")).expect("cli restored"), b"MZ-CLI-V1");
        assert_eq!(std::fs::read(install_dir.join("lorecraft.exe")).expect("exe intact"), b"MZ-ORIGINAL-V1");
    }

    #[test]
    fn updating_lock_barrier_waits_for_holder_and_cleans_stale_file() {
        use std::time::Duration;

        use super::{acquire_exclusive_lock, is_valid_msi_guid, wait_if_lock_held};

        assert!(is_valid_msi_guid("{9F4E2B61-7D53-4E91-9A2B-41D8C3F0E7A2}"));
        assert!(!is_valid_msi_guid("not-a-guid"));

        let tmp = tempfile::tempdir().expect("tempdir");
        let lock_path = tmp.path().join("filecraft-updating.lock");

        // Missing lock returns false immediately.
        assert!(!wait_if_lock_held(&lock_path, Duration::from_millis(200)));

        // Stale unheld lock returns false and removes stale file.
        std::fs::write(&lock_path, b"stale").expect("write stale");
        assert!(!wait_if_lock_held(&lock_path, Duration::from_millis(200)));
        assert!(!lock_path.exists());

        // Actively held lock blocks caller until holder releases it.
        #[cfg(windows)]
        {
            let holder = acquire_exclusive_lock(&lock_path).expect("acquire");
            let p_clone = lock_path.clone();
            let waiter = std::thread::spawn(move || wait_if_lock_held(&p_clone, Duration::from_secs(3)));
            std::thread::sleep(Duration::from_millis(180));
            drop(holder);
            let _ = std::fs::remove_file(&lock_path);
            assert!(waiter.join().expect("join"));
        }
    }
}

//! UI-agnostic, non-blocking in-app updater state machine.
//!
//! Coordinates `craft-update` release discovery, channel pins, and URL confinement with
//! [`crate::downloader::ChunkedDownloader`] and [`crate::installer`]. Frontends (LoreCraft,
//! TextCraft, ZipCraft, etc.) supply a repaint callback and render either [`UpdaterSnapshot`] or
//! the edge-triggered [`UpdaterEvent`] stream emitted by [`UpdaterEngine::poll`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use craft_update::http::Fetched;
use craft_update::install::check_download_link;
use craft_update::pins::{Choice, Pins};
use craft_update::platform::pick_asset;
use craft_update::release::{Asset, parse_github_release_list, parse_sha256sums, valid_file_name};
use craft_update::version;
use craft_update::{App, CheckError, Http, Paths, Platform, Release, check_for_update};
use serde::{Deserialize, Serialize};

use crate::downloader::{
    ChunkedDownloader, DownloadConfig, DownloadError, DownloadPhase, DownloadRequest, DownloadStop, clean_stale_downloads, discard_partial,
};
use crate::installer::{
    InstallTarget, StageRequest, StagedUpdate, StartupUpdateOutcome, detect_current_install, preflight_check, stage_local_package, stage_update,
    take_startup_outcome,
};

/// Callback invoked from background worker threads to wake the host UI loop.
pub type NotifyUi = Arc<dyn Fn() + Send + Sync>;

/// Runtime preferences controlling update checks and multi-threaded downloads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatePrefs {
    pub max_threads: usize,
    pub include_prereleases: bool,
    pub mirror_prefix: String,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self { max_threads: 6, include_prereleases: false, mirror_prefix: String::new() }
    }
}

/// Immutable, UI-ready snapshot of the updater's current phase.
#[derive(Clone, Debug)]
pub enum UpdaterSnapshot {
    Idle,
    Checking { interactive: bool },
    UpToDate { interactive: bool },
    Managed { choice: Choice, interactive: bool },
    Available { release: Release, can_self_update: bool },
    Downloading { release: Release, phase: DownloadPhase },
    Paused { release: Release, done: u64, total: u64 },
    Ready { release: Release },
    RateLimited { interactive: bool },
    Failed { release: Option<Release>, error: String, can_retry_download: bool, interactive: bool },
}

/// Edge-triggered events emitted by [`UpdaterEngine::poll`] for notification centers / toasts.
#[derive(Clone, Debug)]
pub enum UpdaterEvent {
    StartupInstalled { version: String },
    StartupFailed { reason: String, log_path: PathBuf },
    CheckStarted { interactive: bool },
    Managed { choice: Choice, interactive: bool },
    UpToDate { interactive: bool },
    UpdateAvailable { release: Release, can_self_update: bool },
    RateLimited { interactive: bool },
    CheckFailed { error: String, interactive: bool },
    DownloadStarted { release: Release },
    DownloadProgress { release: Release, phase: DownloadPhase },
    DownloadPaused { release: Release, done: u64, total: u64 },
    DownloadCancelled { release: Release },
    DownloadFailed { release: Release, error: String },
    ManualDownloadRequired { release: Release },
    ReadyToInstall { release: Release },
}

enum CheckWorkerMsg {
    Managed(Choice),
    Found { release: Release, can_self_update: bool },
    UpToDate,
    RateLimited,
    Failed(String),
}

enum DownloadWorkerMsg {
    Phase(DownloadPhase),
    Ready(StagedUpdate),
    Paused { done: u64, total: u64 },
    Cancelled,
    Failed(String),
}

enum EngineState {
    Idle,
    Checking { interactive: bool, rx: Receiver<CheckWorkerMsg> },
    UpToDate { interactive: bool },
    Managed { choice: Choice, interactive: bool },
    Available { release: Release, can_self_update: bool },
    Downloading { release: Release, phase: DownloadPhase, dest: Option<(PathBuf, u64)>, stop: Arc<DownloadStop>, rx: Receiver<DownloadWorkerMsg> },
    Paused { release: Release, done: u64, total: u64, dest: Option<(PathBuf, u64)> },
    Ready { release: Release, staged: Option<StagedUpdate> },
    RateLimited { interactive: bool },
    Failed { release: Option<Release>, error: String, can_retry_download: bool, interactive: bool },
}

/// Owns background update checks, multi-threaded resumable downloads, and staged Windows updates.
pub struct UpdaterEngine {
    app: App,
    current_version: &'static str,
    state: EngineState,
    prefs: UpdatePrefs,
    disable_auto_check: bool,
    startup_check_started: bool,
    startup_notice_checked: bool,
    pending_events: Vec<UpdaterEvent>,
}

impl UpdaterEngine {
    /// Creates a new updater engine for `app`.
    ///
    /// Pass `disable_auto_check = true` for headless/isolated runs, snapshot harnesses, or
    /// launcher-managed instances.
    #[must_use]
    pub fn new(app: App, current_version: &'static str, disable_auto_check: bool) -> Self {
        Self {
            app,
            current_version,
            state: EngineState::Idle,
            prefs: UpdatePrefs::default(),
            disable_auto_check,
            startup_check_started: false,
            startup_notice_checked: false,
            pending_events: Vec::new(),
        }
    }

    /// Returns the bound `craft-update` application identity.
    #[must_use]
    pub const fn app(&self) -> &App {
        &self.app
    }

    /// Returns the compiled running version string.
    #[must_use]
    pub const fn current_version(&self) -> &'static str {
        self.current_version
    }

    /// Returns active update preferences.
    #[must_use]
    pub const fn prefs(&self) -> &UpdatePrefs {
        &self.prefs
    }

    /// Updates live download concurrency, pre-release channel, and optional HTTPS mirror settings.
    pub fn set_prefs(&mut self, prefs: UpdatePrefs) {
        self.prefs = UpdatePrefs { max_threads: prefs.max_threads.clamp(1, 8), ..prefs };
    }

    /// Returns `true` when a verified package is staged and ready to apply on restart/exit.
    #[must_use]
    pub const fn is_ready_to_install(&self) -> bool {
        matches!(self.state, EngineState::Ready { staged: Some(_), .. })
    }

    /// Returns an immutable snapshot suitable for rendering settings panels or status banners.
    #[must_use]
    pub fn snapshot(&self) -> UpdaterSnapshot {
        match &self.state {
            EngineState::Idle => UpdaterSnapshot::Idle,
            EngineState::Checking { interactive, .. } => UpdaterSnapshot::Checking { interactive: *interactive },
            EngineState::UpToDate { interactive } => UpdaterSnapshot::UpToDate { interactive: *interactive },
            EngineState::Managed { choice, interactive } => UpdaterSnapshot::Managed { choice: choice.clone(), interactive: *interactive },
            EngineState::Available { release, can_self_update } => {
                UpdaterSnapshot::Available { release: release.clone(), can_self_update: *can_self_update }
            }
            EngineState::Downloading { release, phase, .. } => UpdaterSnapshot::Downloading { release: release.clone(), phase: *phase },
            EngineState::Paused { release, done, total, .. } => UpdaterSnapshot::Paused { release: release.clone(), done: *done, total: *total },
            EngineState::Ready { release, .. } => UpdaterSnapshot::Ready { release: release.clone() },
            EngineState::RateLimited { interactive } => UpdaterSnapshot::RateLimited { interactive: *interactive },
            EngineState::Failed { release, error, can_retry_download, interactive } => UpdaterSnapshot::Failed {
                release: release.clone(),
                error: error.clone(),
                can_retry_download: *can_retry_download,
                interactive: *interactive,
            },
        }
    }

    /// Starts a user-requested update check in the background.
    pub fn check_now_interactive(&mut self, notify_ui: NotifyUi) {
        if matches!(self.state, EngineState::Checking { .. } | EngineState::Downloading { .. }) {
            return;
        }
        self.pending_events.push(UpdaterEvent::CheckStarted { interactive: true });
        self.spawn_check(notify_ui, true);
    }

    /// Starts or resumes downloading the discovered release across multiple parallel connections.
    pub fn start_download(&mut self, notify_ui: NotifyUi) {
        let release = match &self.state {
            EngineState::Available { release, .. } | EngineState::Paused { release, .. } => release.clone(),
            EngineState::Failed { release: Some(rel), can_retry_download: true, .. } => rel.clone(),
            _ => return,
        };
        let Some(target) = detect_current_install(&self.app) else {
            self.pending_events.push(UpdaterEvent::ManualDownloadRequired { release });
            return;
        };

        let stop = Arc::new(DownloadStop::default());
        let worker_stop = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        let worker_app = self.app;
        let worker_ver = self.current_version;
        let worker_release = release.clone();
        let worker_prefs = self.prefs.clone();
        let planned_dest = Paths::for_app(&self.app).ok().and_then(|paths| {
            let platform = Platform::current()?;
            let (asset, _) = pick_asset(&release, &[self.app.id], platform, &[target.kind.package_kind()])?;
            Some((versioned_download_dest(&paths, &release, &asset.name), asset.size))
        });

        let thread_name = format!("{}-update-download", self.app.id);
        let _ = thread::Builder::new().name(thread_name).spawn(move || {
            let outcome = run_download_and_stage(&worker_app, worker_ver, &worker_release, &target, &worker_prefs, &worker_stop, &tx, &notify_ui);
            match outcome {
                Ok(staged) => {
                    let _ = tx.send(DownloadWorkerMsg::Ready(staged));
                }
                Err(DownloadError::Paused { done, total }) => {
                    let _ = tx.send(DownloadWorkerMsg::Paused { done, total });
                }
                Err(DownloadError::Cancelled) => {
                    let _ = tx.send(DownloadWorkerMsg::Cancelled);
                }
                Err(DownloadError::Failed(err)) => {
                    let _ = tx.send(DownloadWorkerMsg::Failed(err));
                }
            }
            notify_ui();
        });

        self.pending_events.push(UpdaterEvent::DownloadStarted { release: release.clone() });
        self.state = EngineState::Downloading { release, phase: DownloadPhase::Probing, dest: planned_dest, stop, rx };
    }

    /// Pauses an active multi-threaded download while preserving partial chunks on disk.
    pub fn pause_download(&mut self) {
        if let EngineState::Downloading { stop, .. } = &self.state {
            stop.pause();
        }
    }

    /// Cancels an active or paused download and discards any saved partial chunk files.
    pub fn cancel_download(&mut self) {
        match &self.state {
            EngineState::Downloading { stop, .. } => {
                stop.cancel();
            }
            EngineState::Paused { release, dest, .. } => {
                if let Some((path, size)) = dest {
                    discard_partial(path, *size);
                }
                let rel = release.clone();
                self.pending_events.push(UpdaterEvent::DownloadCancelled { release: rel.clone() });
                self.state = EngineState::Available { release: rel, can_self_update: true };
            }
            _ => {}
        }
    }

    /// Polls startup outcomes, automatic startup check, and background worker channels.
    ///
    /// Returns any newly occurred [`UpdaterEvent`] values since the previous poll.
    pub fn poll(&mut self, notify_ui: NotifyUi) -> Vec<UpdaterEvent> {
        let mut events = std::mem::take(&mut self.pending_events);

        if !self.startup_notice_checked {
            self.startup_notice_checked = true;
            if let Ok(paths) = Paths::for_app(&self.app) {
                clean_stale_downloads(&paths.downloads());
                match take_startup_outcome(&self.app, &paths, self.current_version) {
                    Some(StartupUpdateOutcome::Installed(version)) => {
                        events.push(UpdaterEvent::StartupInstalled { version });
                    }
                    Some(StartupUpdateOutcome::Failed { reason, log_path }) => {
                        events.push(UpdaterEvent::StartupFailed { reason, log_path });
                    }
                    None => {}
                }
            }
        }

        if !self.disable_auto_check && !self.startup_check_started {
            self.startup_check_started = true;
            self.spawn_check(notify_ui, false);
        }

        self.poll_check_worker(&mut events);
        self.poll_download_worker(&mut events);
        events
    }

    /// Configures relaunch CLI arguments and optional conflicting MSI product codes on a staged update.
    pub fn configure_staged_plan(
        &mut self,
        relaunch_args: Vec<String>,
        uninstall_product_codes: Vec<String>,
    ) -> Result<(), String> {
        if let EngineState::Ready { staged: Some(staged), .. } = &mut self.state {
            staged.configure_plan(relaunch_args, uninstall_product_codes)?;
        }
        Ok(())
    }

    /// Validates and stages a user-selected local `.msi` or `.zip` file into `Ready` state.
    pub fn stage_local_file(&mut self, local_path: &std::path::Path) -> Result<String, String> {
        let paths = Paths::for_app(&self.app)?;
        let target = detect_current_install(&self.app).ok_or_else(|| {
            "Current binary appears to be a development or package-manager build; set CRAFT_UPDATE_DEV=1 to test locally.".to_owned()
        })?;
        let (staged, label) = stage_local_package(&self.app, &target, &paths, local_path, self.current_version)?;
        let synthetic_release = Release {
            repo: self.app.repo.to_owned(),
            tag: label.clone(),
            version: None,
            name: label.clone(),
            notes: String::new(),
            published_at: None,
            prerelease: false,
            html_url: String::new(),
            assets: Vec::new(),
        };
        self.pending_events.push(UpdaterEvent::ReadyToInstall { release: synthetic_release.clone() });
        self.state = EngineState::Ready { release: synthetic_release, staged: Some(staged) };
        Ok(label)
    }

    /// Spawns any staged post-exit update helper when the application is definitely closing.
    pub fn on_exit(&mut self) {
        if let EngineState::Ready { staged, .. } = &mut self.state
            && let Some(mut helper) = staged.take()
        {
            let _ = helper.start_on_exit();
        }
    }

    fn spawn_check(&mut self, notify_ui: NotifyUi, interactive: bool) {
        let (tx, rx) = mpsc::channel();
        let app = self.app;
        let current_version = self.current_version;
        let include_prereleases = self.prefs.include_prereleases;
        let thread_name = format!("{}-update-check", self.app.id);
        let _ = thread::Builder::new().name(thread_name).spawn(move || {
            let msg = run_check_blocking(&app, current_version, include_prereleases);
            let _ = tx.send(msg);
            notify_ui();
        });
        self.state = EngineState::Checking { interactive, rx };
    }

    fn poll_check_worker(&mut self, events: &mut Vec<UpdaterEvent>) {
        let msg = match &self.state {
            EngineState::Checking { rx, .. } => match rx.try_recv() {
                Ok(m) => Some(m),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Some(CheckWorkerMsg::Failed("Update check interrupted.".to_owned())),
            },
            _ => return,
        };
        let interactive = matches!(self.state, EngineState::Checking { interactive: true, .. });
        let Some(msg) = msg else {
            return;
        };

        match msg {
            CheckWorkerMsg::Managed(choice) => {
                events.push(UpdaterEvent::Managed { choice: choice.clone(), interactive });
                self.state = EngineState::Managed { choice, interactive };
            }
            CheckWorkerMsg::UpToDate => {
                events.push(UpdaterEvent::UpToDate { interactive });
                self.state = EngineState::UpToDate { interactive };
            }
            CheckWorkerMsg::Found { release, can_self_update } => {
                events.push(UpdaterEvent::UpdateAvailable { release: release.clone(), can_self_update });
                self.state = EngineState::Available { release, can_self_update };
            }
            CheckWorkerMsg::RateLimited => {
                events.push(UpdaterEvent::RateLimited { interactive });
                self.state = EngineState::RateLimited { interactive };
            }
            CheckWorkerMsg::Failed(error) => {
                events.push(UpdaterEvent::CheckFailed { error: error.clone(), interactive });
                self.state = EngineState::Failed { release: None, error, can_retry_download: false, interactive };
            }
        }
    }

    fn poll_download_worker(&mut self, events: &mut Vec<UpdaterEvent>) {
        let mut drained = Vec::new();
        let (release, dest) = match &self.state {
            EngineState::Downloading { release, dest, rx, .. } => {
                loop {
                    match rx.try_recv() {
                        Ok(msg) => drained.push(msg),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            drained.push(DownloadWorkerMsg::Failed("Download worker exited unexpectedly.".to_owned()));
                            break;
                        }
                    }
                }
                (release.clone(), dest.clone())
            }
            _ => return,
        };

        for msg in drained {
            match msg {
                DownloadWorkerMsg::Phase(phase) => {
                    if let EngineState::Downloading { phase: cur, .. } = &mut self.state {
                        *cur = phase;
                    }
                    events.push(UpdaterEvent::DownloadProgress { release: release.clone(), phase });
                }
                DownloadWorkerMsg::Ready(staged) => {
                    events.push(UpdaterEvent::ReadyToInstall { release: release.clone() });
                    self.state = EngineState::Ready { release: release.clone(), staged: Some(staged) };
                    return;
                }
                DownloadWorkerMsg::Paused { done, total } => {
                    events.push(UpdaterEvent::DownloadPaused { release: release.clone(), done, total });
                    self.state = EngineState::Paused { release: release.clone(), done, total, dest: dest.clone() };
                    return;
                }
                DownloadWorkerMsg::Cancelled => {
                    events.push(UpdaterEvent::DownloadCancelled { release: release.clone() });
                    self.state = EngineState::Available { release: release.clone(), can_self_update: true };
                    return;
                }
                DownloadWorkerMsg::Failed(error) => {
                    events.push(UpdaterEvent::DownloadFailed { release: release.clone(), error: error.clone() });
                    self.state = EngineState::Failed { release: Some(release.clone()), error, can_retry_download: true, interactive: true };
                    return;
                }
            }
        }
    }
}

/// Validates and prefixes `original_url` with an optional user-configured HTTPS mirror prefix.
#[must_use]
pub fn build_mirrored_url(prefix: &str, original_url: &str) -> Option<String> {
    let trimmed = prefix.trim();
    if trimmed.is_empty() || !trimmed.starts_with("https://") {
        return None;
    }
    let without_trailing = trimmed.trim_end_matches('/');
    let host_and_path = without_trailing.strip_prefix("https://")?;
    if host_and_path.is_empty() || host_and_path.starts_with('/') {
        return None;
    }
    let all_safe = without_trailing.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'|' | b'<' | b'>' | b'"' | b'\'' | b'\\' | b'`'));
    if !all_safe {
        return None;
    }
    Some(format!("{without_trailing}/{original_url}"))
}

/// Formats a release tag with a leading `v` (e.g. `v0.2.0`).
#[must_use]
pub fn display_release_version(release: &Release) -> String {
    if release.tag.starts_with('v') { release.tag.clone() } else { format!("v{}", release.tag) }
}

/// Formats a byte count into a human-readable string (`B`, `KB`, `MB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats an estimated remaining time in seconds (`~12s` or `~2m 05s`).
#[must_use]
pub fn format_eta(secs: u64) -> String {
    if secs < 60 {
        format!("~{secs}s")
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        format!("~{mins}m {rem:02}s")
    }
}

fn run_check_blocking(app: &App, current_version: &str, include_prereleases: bool) -> CheckWorkerMsg {
    let choice = Pins::load_default().choice(app.id);
    if !matches!(choice, Choice::Stable) {
        return CheckWorkerMsg::Managed(choice);
    }
    let http = match Http::new(&format!("{}/Update", app.name)) {
        Ok(client) => client,
        Err(err) => return CheckWorkerMsg::Failed(err),
    };
    let check_res =
        if include_prereleases { check_including_prereleases(app, &http, current_version) } else { check_for_update(app, &http, current_version) };
    match check_res {
        Ok(Some(release)) => {
            let can_self_update = detect_current_install(app).is_some_and(|target| {
                Platform::current().and_then(|plat| pick_asset(&release, &[app.id], plat, &[target.kind.package_kind()])).is_some()
            });
            CheckWorkerMsg::Found { release, can_self_update }
        }
        Ok(None) => CheckWorkerMsg::UpToDate,
        Err(CheckError::RateLimited) => CheckWorkerMsg::RateLimited,
        Err(CheckError::Failed(err)) => CheckWorkerMsg::Failed(err),
    }
}

fn check_including_prereleases(app: &App, http: &Http, current: &str) -> Result<Option<Release>, CheckError> {
    let Some(running) = version::parse(current) else {
        return Ok(None);
    };
    let url = format!("https://api.github.com/repos/{}/releases?per_page=20", app.repo);
    match http.get_api(&url, None) {
        Ok(Fetched::Body { text, .. }) => {
            let best = parse_github_release_list(&text, app.repo, true).map_err(CheckError::Failed)?;
            let Some(release) = best else {
                return Ok(None);
            };
            let is_newer = release.version.as_ref().is_some_and(|latest| version::offers_update(latest, &running));
            Ok(is_newer.then_some(release))
        }
        Ok(Fetched::NotModified | Fetched::NotFound) => Ok(None),
        Ok(Fetched::RateLimited { .. }) => Err(CheckError::RateLimited),
        Err(err) => Err(CheckError::Failed(err)),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_download_and_stage(
    app: &App,
    current_version: &str,
    release: &Release,
    target: &InstallTarget,
    prefs: &UpdatePrefs,
    stop: &DownloadStop,
    tx: &mpsc::Sender<DownloadWorkerMsg>,
    notify_ui: &NotifyUi,
) -> Result<StagedUpdate, DownloadError> {
    let paths = Paths::for_app(app).map_err(DownloadError::Failed)?;
    let platform = Platform::current().ok_or_else(|| DownloadError::Failed("Unsupported platform.".to_owned()))?;
    let (asset, _) = pick_asset(release, &[app.id], platform, &[target.kind.package_kind()])
        .ok_or_else(|| DownloadError::Failed(format!("Release {} has no compatible Windows package.", release.version_label())))?;
    let asset = asset.clone();

    if !valid_file_name(&asset.name) {
        return Err(DownloadError::Failed("Release asset has an unexpected file name.".to_owned()));
    }
    check_download_link(app, release, &asset).map_err(DownloadError::Failed)?;
    preflight_check(app, target, &paths).map_err(DownloadError::Failed)?;

    // Always resolve SHA-256 directly from official GitHub metadata so a mirror can never forge a checksum.
    let ua = format!("{}/Update", app.name);
    let http = Http::new(&ua).map_err(DownloadError::Failed)?;
    let expected_sha = resolve_asset_sha256(release, &asset, &http).map_err(DownloadError::Failed)?;

    let dest = versioned_download_dest(&paths, release, &asset.name);
    let cfg = DownloadConfig { max_threads: prefs.max_threads.clamp(1, 6), ..DownloadConfig::default() };
    let downloader = ChunkedDownloader::new(&ua, cfg);

    let outcome = if let Some(mirrored_url) = build_mirrored_url(&prefs.mirror_prefix, &asset.url) {
        let mirror_req = DownloadRequest { url: &mirrored_url, dest: &dest, expected_size: asset.size, expected_sha256: &expected_sha };
        match downloader.download_verified(&mirror_req, stop, &mut |phase| {
            let _ = tx.send(DownloadWorkerMsg::Phase(phase));
            notify_ui();
        }) {
            Ok(done) => done,
            Err(err @ (DownloadError::Paused { .. } | DownloadError::Cancelled)) => return Err(err),
            Err(DownloadError::Failed(_)) => {
                // Automatic direct fallback to official GitHub URL when mirror is unreachable or fails.
                let direct_req = DownloadRequest { url: &asset.url, dest: &dest, expected_size: asset.size, expected_sha256: &expected_sha };
                downloader.download_verified(&direct_req, stop, &mut |phase| {
                    let _ = tx.send(DownloadWorkerMsg::Phase(phase));
                    notify_ui();
                })?
            }
        }
    } else {
        let req = DownloadRequest { url: &asset.url, dest: &dest, expected_size: asset.size, expected_sha256: &expected_sha };
        downloader.download_verified(&req, stop, &mut |phase| {
            let _ = tx.send(DownloadWorkerMsg::Phase(phase));
            notify_ui();
        })?
    };

    stage_update(&StageRequest {
        app,
        target,
        paths: &paths,
        package_path: &outcome.path,
        expected_sha256: &expected_sha,
        target_version: &release.version_label(),
        previous_version: current_version,
    })
    .map_err(DownloadError::Failed)
}

fn sanitize_version_dir(tag: &str) -> String {
    let cleaned: String = tag
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "latest".to_owned()
    } else {
        cleaned
    }
}

/// Computes a version-isolated download destination (`downloads/<tag>/<asset>`) so unversioned
/// release asset filenames (e.g. `FileCraft-windows-x64.msi`) never collide across versions.
#[must_use]
pub fn versioned_download_dest(paths: &Paths, release: &Release, asset_name: &str) -> PathBuf {
    paths.downloads().join(sanitize_version_dir(&release.tag)).join(asset_name)
}

fn resolve_asset_sha256(release: &Release, asset: &Asset, http: &Http) -> Result<String, String> {
    if let Some(hash) = &asset.sha256 {
        return Ok(hash.clone());
    }
    let sums = release
        .sums_asset()
        .ok_or_else(|| format!("Release publishes no SHA256SUMS.txt for {}; refusing to install unverified artifact.", asset.name))?;
    let text = http
        .get_text(&sums.url)
        .map_err(|e| format!("Couldn't fetch SHA256SUMS.txt ({e})."))?
        .ok_or_else(|| "SHA256SUMS.txt not found on release.".to_owned())?;
    parse_sha256sums(&text)
        .into_iter()
        .find(|(_, name)| name == &asset.name)
        .map(|(hash, _)| hash)
        .ok_or_else(|| format!("SHA256SUMS.txt does not list a checksum for {}.", asset.name))
}

#[cfg(test)]
mod tests {
    use super::{build_mirrored_url, format_bytes, format_eta};

    #[test]
    fn mirror_url_validation_accepts_https_and_rejects_unsafe_inputs() {
        assert_eq!(
            build_mirrored_url("https://gh-proxy.com/", "https://github.com/tzhaos/lorecraft/releases/download/v0.2.0/app.zip").as_deref(),
            Some("https://gh-proxy.com/https://github.com/tzhaos/lorecraft/releases/download/v0.2.0/app.zip")
        );
        assert!(build_mirrored_url("", "https://github.com/a/b").is_none());
        assert!(build_mirrored_url("http://insecure.example", "https://github.com/a/b").is_none());
        assert!(build_mirrored_url("https://bad.example/a b", "https://github.com/a/b").is_none());
    }

    #[test]
    fn byte_and_eta_formatting_matches_expectations() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(4096), "4 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(format_eta(42), "~42s");
        assert_eq!(format_eta(125), "~2m 05s");
    }
}

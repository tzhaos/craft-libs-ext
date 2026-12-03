//! Multi-threaded, resumable, SHA-256-verified HTTPS artifact downloader.
//!
//! Features:
//! - Adaptive parallel HTTP Range chunking (`4..=6` concurrent streams for artifacts `>= 1 MiB`)
//!   with automatic fallback to single-stream resumable download when a server ignores `Range`.
//! - Persistent `.chunks.json` checkpointing via `craft-atomic` so Pause/Resume and mid-transfer
//!   network drops never lose already-downloaded bytes.
//! - Direct zero-copy disjoint-range file writes in 100% safe Rust (`#![forbid(unsafe_code)]`).
//! - Per-chunk exponential backoff retries, live EWMA throughput (`MB/s`), ETA, and active thread
//!   count reporting.
//! - Mandatory streaming SHA-256 verification with automatic single self-healing re-download if a
//!   resumed partial file is corrupted, plus Windows AV-lock retry on atomic final rename.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use craft_atomic::atomic_write;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MIN_MULTITHREAD_BYTES: u64 = 1024 * 1024;
const HIGH_CONCURRENCY_BYTES: u64 = 6 * 1024 * 1024;
const DEFAULT_MAX_THREADS: usize = 6;
const IO_BUF_BYTES: usize = 256 * 1024;
const CHECKPOINT_STRIDE_BYTES: u64 = 512 * 1024;
const MAX_CHUNK_RETRIES: u32 = 6;
const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const PROGRESS_TICK_MS: u64 = 120;

/// Cooperative pause/cancel token shared between UI and all download worker threads.
#[derive(Debug, Default)]
pub struct DownloadStop(AtomicU8);

impl DownloadStop {
    const RUN: u8 = 0;
    const PAUSE: u8 = 1;
    const CANCEL: u8 = 2;

    /// Requests all workers to pause promptly while preserving partial chunks on disk.
    pub fn pause(&self) {
        let _ = self.0.compare_exchange(Self::RUN, Self::PAUSE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Requests all workers to abort immediately and discard partial files.
    pub fn cancel(&self) {
        self.0.store(Self::CANCEL, Ordering::SeqCst);
    }

    /// Returns `true` if cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == Self::CANCEL
    }

    /// Returns `true` if pause was requested (and not overridden by cancel).
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.0.load(Ordering::SeqCst) == Self::PAUSE
    }

    fn check(&self) -> Result<(), WorkerStopKind> {
        match self.0.load(Ordering::SeqCst) {
            Self::PAUSE => Err(WorkerStopKind::Paused),
            Self::CANCEL => Err(WorkerStopKind::Cancelled),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerStopKind {
    Paused,
    Cancelled,
}

/// Live download telemetry emitted to the UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadPhase {
    /// Probing remote asset size and HTTP Range support.
    Probing,
    /// Transferring bytes across `threads` concurrent connections.
    Downloading { done: u64, total: u64, speed_bps: u64, eta_secs: Option<u64>, threads: usize },
    /// One or more workers hit a transient network hiccup and are backing off to resume.
    Reconnecting { done: u64, total: u64 },
    /// Computing streaming SHA-256 of the completed artifact.
    Verifying,
}

/// Terminal error returned by [`ChunkedDownloader::download_verified`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadError {
    /// Paused by user or after exhausting network retries; partial chunks remain saved on disk.
    Paused { done: u64, total: u64 },
    /// Cancelled by user; partial files have been removed.
    Cancelled,
    /// Unrecoverable download or verification failure.
    Failed(String),
}

/// Parameters for a single verified artifact download.
pub struct DownloadRequest<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    pub expected_size: u64,
    pub expected_sha256: &'a str,
}

/// Configuration for [`ChunkedDownloader`].
#[derive(Clone, Copy, Debug)]
pub struct DownloadConfig {
    pub max_threads: usize,
    pub allow_loopback_http: bool,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self { max_threads: DEFAULT_MAX_THREADS, allow_loopback_http: cfg!(test) }
    }
}

/// Metadata summarizing a completed verified download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub total_bytes: u64,
    pub threads_used: usize,
    pub resumed: bool,
    pub cache_hit: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ChunkSlice {
    start: u64,
    end: u64,
    done: u64,
}

impl ChunkSlice {
    const fn len(&self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }

    const fn is_complete(&self) -> bool {
        self.done >= self.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ChunkManifest {
    total_size: u64,
    expected_sha256: String,
    etag: Option<String>,
    chunks: Vec<ChunkSlice>,
}

impl ChunkManifest {
    fn total_done(&self) -> u64 {
        self.chunks.iter().map(|c| c.done.min(c.len())).sum()
    }
}

struct ProbeInfo {
    total_size: u64,
    range_supported: bool,
    etag: Option<String>,
}

/// Multi-threaded resumable HTTPS downloader built on `ureq` + OS TLS verifier.
#[derive(Clone)]
pub struct ChunkedDownloader {
    remote: ureq::Agent,
    loopback: ureq::Agent,
    config: DownloadConfig,
}

impl ChunkedDownloader {
    /// Constructs a downloader using OS root certificates and environment proxy settings.
    #[must_use]
    pub fn new(user_agent: &str, config: DownloadConfig) -> Self {
        let tls = || ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        let proxy = ureq::Proxy::try_from_env();
        let remote = ureq::Agent::config_builder()
            .tls_config(tls())
            .proxy(proxy)
            .https_only(true)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(45)))
            .timeout_recv_body(Some(Duration::from_secs(180)))
            .http_status_as_error(false)
            .user_agent(user_agent)
            .build()
            .new_agent();
        let loopback = ureq::Agent::config_builder()
            .proxy(None)
            .tls_config(tls())
            .https_only(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(120)))
            .http_status_as_error(false)
            .user_agent(user_agent)
            .build()
            .new_agent();
        Self { remote, loopback, config }
    }

    fn agent_for(&self, url: &str) -> Result<&ureq::Agent, String> {
        if is_loopback_http(url) {
            if self.config.allow_loopback_http {
                Ok(&self.loopback)
            } else {
                Err("Refused plain HTTP loopback download outside test mode.".to_owned())
            }
        } else if url.starts_with("https://") {
            Ok(&self.remote)
        } else {
            Err("Update downloads must use HTTPS.".to_owned())
        }
    }

    /// Downloads `req.url` to `req.dest` across parallel byte-range streams and verifies SHA-256.
    pub fn download_verified(
        &self,
        req: &DownloadRequest<'_>,
        stop: &DownloadStop,
        on_phase: &mut dyn FnMut(DownloadPhase),
    ) -> Result<DownloadOutcome, DownloadError> {
        if !is_valid_sha256_hex(req.expected_sha256) {
            return Err(DownloadError::Failed("Release publishes no valid SHA-256 checksum; refusing download.".to_owned()));
        }
        if let Some(dir) = req.dest.parent() {
            std::fs::create_dir_all(dir).map_err(|e| DownloadError::Failed(format!("Couldn't create {}: {e}", dir.display())))?;
        }
        // Fast path: reuse an already-verified package waiting on disk.
        if req.dest.is_file() && verify_sha256(req.dest, req.expected_sha256).unwrap_or(false) {
            let len = std::fs::metadata(req.dest).map(|m| m.len()).unwrap_or(req.expected_size);
            on_phase(DownloadPhase::Downloading { done: len, total: len, speed_bps: 0, eta_secs: Some(0), threads: 1 });
            return Ok(DownloadOutcome { path: req.dest.to_path_buf(), total_bytes: len, threads_used: 1, resumed: false, cache_hit: true });
        }

        let mut fresh_retry_used = false;
        loop {
            stop.check().map_err(|k| match k {
                WorkerStopKind::Paused => DownloadError::Paused { done: 0, total: req.expected_size },
                WorkerStopKind::Cancelled => DownloadError::Cancelled,
            })?;

            on_phase(DownloadPhase::Probing);
            let probe = self.probe_asset(req.url, req.expected_size).map_err(DownloadError::Failed)?;
            let total_size = if probe.total_size > 0 { probe.total_size } else { req.expected_size };
            if req.expected_size > 0 && probe.total_size > 0 && probe.total_size != req.expected_size {
                return Err(DownloadError::Failed(format!(
                    "Server reported {} bytes, but release metadata expects {} bytes.",
                    probe.total_size, req.expected_size
                )));
            }
            if total_size > MAX_DOWNLOAD_BYTES {
                return Err(DownloadError::Failed(format!("Release package exceeds maximum allowed size ({MAX_DOWNLOAD_BYTES} bytes).")));
            }

            let part = part_path(req.dest, total_size);
            let meta = meta_path(req.dest, total_size);
            if fresh_retry_used {
                let _ = std::fs::remove_file(&part);
                let _ = std::fs::remove_file(&meta);
            }

            let threads = choose_thread_count(total_size, probe.range_supported, self.config.max_threads);
            let (used_threads, resumed) = if threads > 1 && total_size > 0 {
                let pspec = ParallelSpec {
                    url: req.url,
                    part: &part,
                    meta: &meta,
                    total_size,
                    expected_sha256: req.expected_sha256,
                    etag: probe.etag.as_deref(),
                    threads,
                };
                self.download_parallel(&pspec, stop, on_phase)?
            } else {
                let _ = std::fs::remove_file(&meta);
                self.download_single_stream(req.url, &part, total_size, stop, on_phase)?;
                (1, false)
            };

            on_phase(DownloadPhase::Verifying);
            let ok = verify_sha256(&part, req.expected_sha256).map_err(DownloadError::Failed)?;
            if ok {
                rename_retrying(&part, req.dest, stop).map_err(|e| {
                    if stop.is_cancelled() {
                        let _ = std::fs::remove_file(&part);
                        let _ = std::fs::remove_file(&meta);
                        DownloadError::Cancelled
                    } else {
                        DownloadError::Failed(e)
                    }
                })?;
                let _ = std::fs::remove_file(&meta);
                let final_bytes = std::fs::metadata(req.dest).map(|m| m.len()).unwrap_or(total_size);
                return Ok(DownloadOutcome {
                    path: req.dest.to_path_buf(),
                    total_bytes: final_bytes,
                    threads_used: used_threads,
                    resumed,
                    cache_hit: false,
                });
            }

            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(&meta);
            if fresh_retry_used {
                return Err(DownloadError::Failed("Downloaded file failed SHA-256 verification twice; refusing to install.".to_owned()));
            }
            fresh_retry_used = true;
        }
    }

    fn probe_asset(&self, url: &str, expected_size: u64) -> Result<ProbeInfo, String> {
        let agent = self.agent_for(url)?;
        let resp = agent
            .get(url)
            .header("Accept-Encoding", "identity")
            .header("Range", "bytes=0-0")
            .call()
            .map_err(|e| format!("Couldn't connect to download server: {e}"))?;
        let status = resp.status().as_u16();
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let etag = header("etag");

        match status {
            206 => {
                let total = header("content-range")
                    .as_deref()
                    .and_then(parse_content_range_total)
                    .or_else(|| (expected_size > 0).then_some(expected_size))
                    .unwrap_or(0);
                Ok(ProbeInfo { total_size: total, range_supported: total > 0, etag })
            }
            200 => {
                let total = header("content-length").and_then(|s| s.parse::<u64>().ok()).unwrap_or(expected_size);
                let accepts_bytes = header("accept-ranges").is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
                Ok(ProbeInfo { total_size: total, range_supported: accepts_bytes && total > 0, etag })
            }
            416 if expected_size > 0 => Ok(ProbeInfo { total_size: expected_size, range_supported: false, etag }),
            404 | 410 => Err("Release file is no longer available on GitHub (HTTP 404).".to_owned()),
            s => Err(format!("Download server returned HTTP {s} while probing release package.")),
        }
    }

    fn download_parallel(
        &self,
        spec: &ParallelSpec<'_>,
        stop: &DownloadStop,
        on_phase: &mut dyn FnMut(DownloadPhase),
    ) -> Result<(usize, bool), DownloadError> {
        let (url, part, meta, total_size, expected_sha256, etag, threads) =
            (spec.url, spec.part, spec.meta, spec.total_size, spec.expected_sha256, spec.etag, spec.threads);
        let (manifest, resumed) = load_or_create_manifest(part, meta, total_size, expected_sha256, etag, threads).map_err(DownloadError::Failed)?;
        let initial_done = manifest.total_done();
        let shared_manifest = Arc::new(Mutex::new(manifest));
        let total_done = Arc::new(AtomicU64::new(initial_done));
        let active_workers = Arc::new(AtomicUsize::new(0));
        let reconnecting_workers = Arc::new(AtomicUsize::new(0));
        let finished_workers = Arc::new(AtomicUsize::new(0));
        let abort_all = Arc::new(AtomicBool::new(false));
        let chunk_count = shared_manifest.lock().map_or(0, |m| m.chunks.len());
        if chunk_count == 0 {
            return Ok((1, resumed));
        }

        let worker_results: Vec<Result<(), ChunkWorkerErr>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunk_count);
            for chunk_idx in 0..chunk_count {
                let downloader = self.clone();
                let manifest_ref = Arc::clone(&shared_manifest);
                let done_ref = Arc::clone(&total_done);
                let active_ref = Arc::clone(&active_workers);
                let reconn_ref = Arc::clone(&reconnecting_workers);
                let finished_ref = Arc::clone(&finished_workers);
                let abort_ref = Arc::clone(&abort_all);
                let ctx = ChunkWorkerCtx {
                    url,
                    part,
                    meta,
                    chunk_idx,
                    stop,
                    manifest: manifest_ref,
                    total_done: done_ref,
                    active_workers: active_ref,
                    reconnecting_workers: reconn_ref,
                    finished_workers: finished_ref,
                    abort_all: abort_ref,
                };
                handles.push(scope.spawn(move || downloader.run_chunk_worker(ctx)));
            }

            let mut tracker = SpeedTracker::new(initial_done);
            on_phase(DownloadPhase::Downloading { done: initial_done, total: total_size, speed_bps: 0, eta_secs: None, threads: chunk_count });
            while finished_workers.load(Ordering::Acquire) < chunk_count {
                std::thread::sleep(Duration::from_millis(PROGRESS_TICK_MS));
                let cur_done = total_done.load(Ordering::Relaxed).min(total_size);
                let active = active_workers.load(Ordering::Relaxed);
                let reconn = reconnecting_workers.load(Ordering::Relaxed);
                let (speed_bps, eta_secs) = tracker.sample(cur_done, total_size);
                if reconn > 0 && active == 0 {
                    on_phase(DownloadPhase::Reconnecting { done: cur_done, total: total_size });
                } else {
                    on_phase(DownloadPhase::Downloading { done: cur_done, total: total_size, speed_bps, eta_secs, threads: active.max(1) });
                }
            }

            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(ChunkWorkerErr::Fatal("Download worker thread terminated unexpectedly.".to_owned()))))
                .collect()
        });

        // Persist latest chunk state before deciding outcome.
        if let Ok(guard) = shared_manifest.lock() {
            let _ = save_manifest(meta, &guard);
        }

        let cur_done = total_done.load(Ordering::Relaxed).min(total_size);
        if stop.is_cancelled() {
            let _ = std::fs::remove_file(part);
            let _ = std::fs::remove_file(meta);
            return Err(DownloadError::Cancelled);
        }
        if stop.is_paused() {
            return Err(DownloadError::Paused { done: cur_done, total: total_size });
        }

        let mut saw_retry_exhausted = false;
        for res in worker_results {
            match res {
                Ok(()) => {}
                Err(ChunkWorkerErr::Stopped(WorkerStopKind::Cancelled)) => {
                    let _ = std::fs::remove_file(part);
                    let _ = std::fs::remove_file(meta);
                    return Err(DownloadError::Cancelled);
                }
                Err(ChunkWorkerErr::Stopped(WorkerStopKind::Paused)) => {
                    return Err(DownloadError::Paused { done: cur_done, total: total_size });
                }
                Err(ChunkWorkerErr::RetriesExhausted) => saw_retry_exhausted = true,
                Err(ChunkWorkerErr::Fatal(msg)) => return Err(DownloadError::Failed(msg)),
            }
        }
        if saw_retry_exhausted {
            return Err(DownloadError::Paused { done: cur_done, total: total_size });
        }

        // Sync completed part file to disk before SHA-256 check.
        if let Ok(file) = OpenOptions::new().write(true).open(part) {
            let _ = file.sync_all();
        }
        on_phase(DownloadPhase::Downloading { done: total_size, total: total_size, speed_bps: 0, eta_secs: Some(0), threads: chunk_count });
        Ok((chunk_count, resumed))
    }

    fn run_chunk_worker(&self, ctx: ChunkWorkerCtx<'_>) -> Result<(), ChunkWorkerErr> {
        let _finish_guard = FinishGuard { finished: Arc::clone(&ctx.finished_workers) };
        let mut fruitless = 0u32;

        loop {
            if ctx.abort_all.load(Ordering::Acquire) {
                return Ok(());
            }
            ctx.stop.check().map_err(ChunkWorkerErr::Stopped)?;

            let slice = {
                let guard = ctx.manifest.lock().map_err(|_| ChunkWorkerErr::Fatal("Download state lock poisoned.".to_owned()))?;
                guard.chunks.get(ctx.chunk_idx).cloned().ok_or_else(|| ChunkWorkerErr::Fatal("Invalid chunk index.".to_owned()))?
            };
            if slice.is_complete() {
                return Ok(());
            }
            if fruitless >= MAX_CHUNK_RETRIES {
                return Err(ChunkWorkerErr::RetriesExhausted);
            }
            if fruitless > 0 {
                ctx.reconnecting_workers.fetch_add(1, Ordering::Relaxed);
                let wait_ms = (500u64 << (fruitless - 1).min(5)).min(15_000);
                let slept = sleep_interruptible(Duration::from_millis(wait_ms), ctx.stop, &ctx.abort_all);
                ctx.reconnecting_workers.fetch_sub(1, Ordering::Relaxed);
                slept?;
            }

            ctx.active_workers.fetch_add(1, Ordering::Relaxed);
            let attempt = self.fetch_chunk_attempt(&ctx, &slice);
            ctx.active_workers.fetch_sub(1, Ordering::Relaxed);

            match attempt {
                Ok(()) => return Ok(()),
                Err(ChunkAttemptErr::Stopped(k)) => return Err(ChunkWorkerErr::Stopped(k)),
                Err(ChunkAttemptErr::Fatal(msg)) => {
                    ctx.abort_all.store(true, Ordering::Release);
                    return Err(ChunkWorkerErr::Fatal(msg));
                }
                Err(ChunkAttemptErr::Retry { progressed }) => {
                    fruitless = if progressed { 1 } else { fruitless + 1 };
                }
            }
        }
    }

    fn fetch_chunk_attempt(&self, ctx: &ChunkWorkerCtx<'_>, slice: &ChunkSlice) -> Result<(), ChunkAttemptErr> {
        let agent = self.agent_for(ctx.url).map_err(ChunkAttemptErr::Fatal)?;
        let start_offset = slice.start.saturating_add(slice.done);
        let range_header = format!("bytes={start_offset}-{}", slice.end);
        let mut resp = match agent.get(ctx.url).header("Accept-Encoding", "identity").header("Range", &range_header).call() {
            Ok(r) => r,
            Err(ureq::Error::RequireHttpsOnly(to)) => {
                return Err(ChunkAttemptErr::Fatal(format!("Refused plain HTTP redirect to {to}.")));
            }
            Err(_) => return Err(ChunkAttemptErr::Retry { progressed: false }),
        };

        let status = resp.status().as_u16();
        match status {
            206 => {}
            404 | 410 => return Err(ChunkAttemptErr::Fatal("Release file disappeared from server (HTTP 404).".to_owned())),
            416 => return Ok(()),
            _ => return Err(ChunkAttemptErr::Retry { progressed: false }),
        }

        if let Some(cr) = resp.headers().get("content-range").and_then(|v| v.to_str().ok())
            && let Some(actual_start) = parse_content_range_start(cr)
            && actual_start != start_offset
        {
            return Err(ChunkAttemptErr::Retry { progressed: false });
        }

        let expected_remaining = slice.len().saturating_sub(slice.done);
        let mut file =
            OpenOptions::new().write(true).open(ctx.part).map_err(|e| ChunkAttemptErr::Fatal(format!("Couldn't open partial download file: {e}")))?;
        file.seek(SeekFrom::Start(start_offset)).map_err(|e| ChunkAttemptErr::Fatal(format!("Couldn't seek partial download file: {e}")))?;

        let mut reader = resp.body_mut().with_config().limit(expected_remaining.saturating_add(1024 * 1024)).reader();
        let mut buf = vec![0u8; IO_BUF_BYTES];
        let mut chunk_done = slice.done;
        let mut since_checkpoint = 0u64;
        let initial_chunk_done = slice.done;

        while chunk_done < slice.len() {
            if ctx.abort_all.load(Ordering::Acquire) {
                return Ok(());
            }
            ctx.stop.check().map_err(ChunkAttemptErr::Stopped)?;

            let to_read = ((slice.len() - chunk_done) as usize).min(buf.len());
            let read_buf = buf.get_mut(..to_read).ok_or_else(|| ChunkAttemptErr::Fatal("Buffer slice out of bounds.".to_owned()))?;
            let n = match reader.read(read_buf) {
                Ok(n) => n,
                Err(_) => {
                    record_chunk_progress(ctx, chunk_done);
                    return Err(ChunkAttemptErr::Retry { progressed: chunk_done > initial_chunk_done });
                }
            };
            if n == 0 {
                break;
            }
            let written = buf.get(..n).ok_or_else(|| ChunkAttemptErr::Fatal("Read slice out of bounds.".to_owned()))?;
            file.write_all(written).map_err(|e| ChunkAttemptErr::Fatal(format!("Disk write error while downloading update: {e}")))?;
            chunk_done = chunk_done.saturating_add(n as u64);
            since_checkpoint = since_checkpoint.saturating_add(n as u64);
            ctx.total_done.fetch_add(n as u64, Ordering::Relaxed);

            if since_checkpoint >= CHECKPOINT_STRIDE_BYTES {
                since_checkpoint = 0;
                record_chunk_progress(ctx, chunk_done);
            }
        }

        record_chunk_progress(ctx, chunk_done);
        if chunk_done < slice.len() {
            return Err(ChunkAttemptErr::Retry { progressed: chunk_done > initial_chunk_done });
        }
        Ok(())
    }

    fn download_single_stream(
        &self,
        url: &str,
        part: &Path,
        expected_total: u64,
        stop: &DownloadStop,
        on_phase: &mut dyn FnMut(DownloadPhase),
    ) -> Result<(), DownloadError> {
        let mut fruitless = 0u32;
        let mut tracker = SpeedTracker::new(0);
        let mut last_emit = Instant::now();

        loop {
            stop.check().map_err(|k| match k {
                WorkerStopKind::Paused => {
                    DownloadError::Paused { done: std::fs::metadata(part).map(|m| m.len()).unwrap_or(0), total: expected_total }
                }
                WorkerStopKind::Cancelled => {
                    let _ = std::fs::remove_file(part);
                    DownloadError::Cancelled
                }
            })?;

            let have = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
            if expected_total > 0 && have == expected_total {
                return Ok(());
            }
            if expected_total > 0 && have > expected_total {
                let _ = std::fs::remove_file(part);
                continue;
            }
            if fruitless >= MAX_CHUNK_RETRIES {
                return Err(DownloadError::Paused { done: have, total: expected_total });
            }
            if fruitless > 0 {
                on_phase(DownloadPhase::Reconnecting { done: have, total: expected_total });
                let wait_ms = (500u64 << (fruitless - 1).min(5)).min(15_000);
                let dummy_abort = AtomicBool::new(false);
                sleep_interruptible(Duration::from_millis(wait_ms), stop, &dummy_abort).map_err(|e| match e {
                    ChunkWorkerErr::Stopped(WorkerStopKind::Cancelled) => {
                        let _ = std::fs::remove_file(part);
                        DownloadError::Cancelled
                    }
                    _ => DownloadError::Paused { done: have, total: expected_total },
                })?;
            }

            let agent = self.agent_for(url).map_err(DownloadError::Failed)?;
            let mut req = agent.get(url).header("Accept-Encoding", "identity");
            if have > 0 {
                req = req.header("Range", &format!("bytes={have}-"));
            }
            let mut resp = match req.call() {
                Ok(r) => r,
                Err(ureq::Error::RequireHttpsOnly(to)) => {
                    return Err(DownloadError::Failed(format!("Refused plain HTTP redirect to {to}.")));
                }
                Err(_) => {
                    fruitless += 1;
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let (appends, total) = match status {
                206 => (true, expected_total),
                200 => {
                    let cl = resp
                        .headers()
                        .get("content-length")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(expected_total);
                    (false, if cl > 0 { cl } else { expected_total })
                }
                404 | 410 => return Err(DownloadError::Failed("Release file is no longer available (HTTP 404).".to_owned())),
                416 if have > 0 => return Ok(()),
                _ => {
                    fruitless += 1;
                    continue;
                }
            };

            let mut file = if appends { OpenOptions::new().append(true).open(part) } else { File::create(part) }
                .map_err(|e| DownloadError::Failed(format!("Couldn't open partial download file: {e}")))?;
            let mut done = if appends { have } else { 0 };
            let at_start = done;
            tracker.reset(done);

            let limit = if total > 0 { total } else { MAX_DOWNLOAD_BYTES };
            let mut reader = resp.body_mut().with_config().limit(limit.saturating_sub(done).saturating_add(1024 * 1024)).reader();
            let mut buf = vec![0u8; IO_BUF_BYTES];

            loop {
                if let Err(k) = stop.check() {
                    let _ = file.sync_all();
                    return match k {
                        WorkerStopKind::Paused => Err(DownloadError::Paused { done, total }),
                        WorkerStopKind::Cancelled => {
                            drop(file);
                            let _ = std::fs::remove_file(part);
                            Err(DownloadError::Cancelled)
                        }
                    };
                }
                let n = match reader.read(&mut buf) {
                    Ok(n) => n,
                    Err(_) => {
                        let _ = file.sync_all();
                        fruitless = if done > at_start { 1 } else { fruitless + 1 };
                        break;
                    }
                };
                if n == 0 {
                    file.sync_all().map_err(|e| DownloadError::Failed(format!("Disk flush failed: {e}")))?;
                    if total > 0 && done < total {
                        fruitless = if done > at_start { 1 } else { fruitless + 1 };
                        break;
                    }
                    on_phase(DownloadPhase::Downloading { done, total: total.max(done), speed_bps: 0, eta_secs: Some(0), threads: 1 });
                    return Ok(());
                }
                let next_done = done.saturating_add(n as u64);
                if next_done > limit {
                    return Err(DownloadError::Failed("Download exceeded maximum permitted size.".to_owned()));
                }
                let slice = buf.get(..n).ok_or_else(|| DownloadError::Failed("Read slice out of bounds.".to_owned()))?;
                file.write_all(slice).map_err(|e| DownloadError::Failed(format!("Disk write error while downloading update: {e}")))?;
                done = next_done;
                if last_emit.elapsed() >= Duration::from_millis(PROGRESS_TICK_MS) {
                    last_emit = Instant::now();
                    let (speed_bps, eta_secs) = tracker.sample(done, total);
                    on_phase(DownloadPhase::Downloading { done, total, speed_bps, eta_secs, threads: 1 });
                }
            }
        }
    }
}

struct ParallelSpec<'a> {
    url: &'a str,
    part: &'a Path,
    meta: &'a Path,
    total_size: u64,
    expected_sha256: &'a str,
    etag: Option<&'a str>,
    threads: usize,
}

struct ChunkWorkerCtx<'a> {
    url: &'a str,
    part: &'a Path,
    meta: &'a Path,
    chunk_idx: usize,
    stop: &'a DownloadStop,
    manifest: Arc<Mutex<ChunkManifest>>,
    total_done: Arc<AtomicU64>,
    active_workers: Arc<AtomicUsize>,
    reconnecting_workers: Arc<AtomicUsize>,
    finished_workers: Arc<AtomicUsize>,
    abort_all: Arc<AtomicBool>,
}

enum ChunkWorkerErr {
    Stopped(WorkerStopKind),
    RetriesExhausted,
    Fatal(String),
}

enum ChunkAttemptErr {
    Stopped(WorkerStopKind),
    Retry { progressed: bool },
    Fatal(String),
}

struct FinishGuard {
    finished: Arc<AtomicUsize>,
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.finished.fetch_add(1, Ordering::Release);
    }
}

fn record_chunk_progress(ctx: &ChunkWorkerCtx<'_>, chunk_done: u64) {
    if let Ok(mut guard) = ctx.manifest.lock() {
        if let Some(slot) = guard.chunks.get_mut(ctx.chunk_idx) {
            slot.done = chunk_done;
        }
        let _ = save_manifest(ctx.meta, &guard);
    }
}

struct SpeedTracker {
    last_bytes: u64,
    last_time: Instant,
    ewma_bps: f64,
}

impl SpeedTracker {
    fn new(initial_bytes: u64) -> Self {
        Self { last_bytes: initial_bytes, last_time: Instant::now(), ewma_bps: 0.0 }
    }

    fn reset(&mut self, bytes: u64) {
        self.last_bytes = bytes;
        self.last_time = Instant::now();
        self.ewma_bps = 0.0;
    }

    fn sample(&mut self, current_bytes: u64, total_bytes: u64) -> (u64, Option<u64>) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_time).as_secs_f64();
        if dt >= 0.08 {
            let delta = current_bytes.saturating_sub(self.last_bytes) as f64;
            let inst = delta / dt;
            self.ewma_bps = if self.ewma_bps <= 0.1 { inst } else { self.ewma_bps * 0.72 + inst * 0.28 };
            self.last_bytes = current_bytes;
            self.last_time = now;
        }
        let bps = self.ewma_bps.round().max(0.0) as u64;
        let eta = if total_bytes > current_bytes && bps >= 1024 { Some((total_bytes - current_bytes).div_ceil(bps)) } else { None };
        (bps, eta)
    }
}

fn sleep_interruptible(dur: Duration, stop: &DownloadStop, abort_all: &AtomicBool) -> Result<(), ChunkWorkerErr> {
    let deadline = Instant::now() + dur;
    while Instant::now() < deadline {
        if abort_all.load(Ordering::Acquire) {
            return Ok(());
        }
        stop.check().map_err(ChunkWorkerErr::Stopped)?;
        std::thread::sleep(Duration::from_millis(80));
    }
    Ok(())
}

fn choose_thread_count(total_size: u64, range_supported: bool, max_threads: usize) -> usize {
    let cap = max_threads.clamp(1, 8);
    if !range_supported || total_size < MIN_MULTITHREAD_BYTES || cap == 1 {
        1
    } else if total_size < HIGH_CONCURRENCY_BYTES {
        4.min(cap)
    } else {
        6.min(cap)
    }
}

fn load_or_create_manifest(
    part: &Path,
    meta: &Path,
    total_size: u64,
    expected_sha256: &str,
    etag: Option<&str>,
    threads: usize,
) -> Result<(ChunkManifest, bool), String> {
    if let Ok(raw) = std::fs::read_to_string(meta)
        && let Ok(existing) = serde_json::from_str::<ChunkManifest>(&raw)
        && existing.total_size == total_size
        && existing.expected_sha256.eq_ignore_ascii_case(expected_sha256)
        && (etag.is_none() || existing.etag.as_deref() == etag)
        && !existing.chunks.is_empty()
        && std::fs::metadata(part).is_ok_and(|m| m.is_file() && m.len() == total_size)
    {
        return Ok((existing, true));
    }

    let file = File::create(part).map_err(|e| format!("Couldn't create partial download file: {e}"))?;
    file.set_len(total_size).map_err(|e| format!("Couldn't pre-allocate {} bytes on disk: {e}", total_size))?;

    let chunks = split_byte_ranges(total_size, threads);
    let manifest = ChunkManifest { total_size, expected_sha256: expected_sha256.to_ascii_lowercase(), etag: etag.map(str::to_owned), chunks };
    save_manifest(meta, &manifest)?;
    Ok((manifest, false))
}

fn split_byte_ranges(total_size: u64, threads: usize) -> Vec<ChunkSlice> {
    let n = (threads.max(1) as u64).min(total_size.max(1));
    let base = total_size / n;
    let rem = total_size % n;
    let mut out = Vec::with_capacity(n as usize);
    let mut cursor = 0u64;
    for i in 0..n {
        let len = base + u64::from(i < rem);
        if len == 0 {
            continue;
        }
        let end = cursor + len - 1;
        out.push(ChunkSlice { start: cursor, end, done: 0 });
        cursor = end + 1;
    }
    out
}

fn save_manifest(meta: &Path, manifest: &ChunkManifest) -> Result<(), String> {
    let bytes = serde_json::to_vec(manifest).map_err(|e| format!("Couldn't serialize download state: {e}"))?;
    atomic_write(meta, &bytes).map_err(|e| format!("Couldn't persist download state: {e}"))
}

fn part_path(dest: &Path, size: u64) -> PathBuf {
    let mut name = dest.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
    name.push(format!(".{size}.part"));
    dest.with_file_name(name)
}

fn meta_path(dest: &Path, size: u64) -> PathBuf {
    let mut name = dest.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
    name.push(format!(".{size}.chunks.json"));
    dest.with_file_name(name)
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total) = header.trim().strip_prefix("bytes ")?.split_once('/')?;
    total.trim().parse::<u64>().ok()
}

fn parse_content_range_start(header: &str) -> Option<u64> {
    let (range, _) = header.trim().strip_prefix("bytes ")?.split_once('/')?;
    range.split_once('-')?.0.trim().parse::<u64>().ok()
}

/// Computes lowercase hex SHA-256 of `path` using a 256 KiB streaming buffer.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Couldn't open {} for checksum: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_BUF_BYTES];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("Couldn't read {} for checksum: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Verifies `path` matches expected 64-hex SHA-256 checksum.
pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<bool, String> {
    if !is_valid_sha256_hex(expected_hex) {
        return Ok(false);
    }
    Ok(sha256_file(path)?.eq_ignore_ascii_case(expected_hex))
}

/// Returns `true` when `s` is a well-formed 64-character ASCII hex SHA-256 string.
#[must_use]
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Removes stale partial files (older than 7 days) and expired finished downloads (older than 14 days).
pub fn clean_stale_downloads(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let age = meta.modified().ok().and_then(|m| now.duration_since(m).ok()).unwrap_or_default();
        if age < Duration::from_secs(60) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_partial = name.ends_with(".part") || name.ends_with(".chunks.json");
        let max_age = if is_partial { Duration::from_secs(7 * 86_400) } else { Duration::from_secs(14 * 86_400) };
        if age > max_age {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Discards partial files for a cancelled download.
pub fn discard_partial(dest: &Path, size: u64) {
    let _ = std::fs::remove_file(part_path(dest, size));
    let _ = std::fs::remove_file(meta_path(dest, size));
}

fn rename_retrying(from: &Path, to: &Path, stop: &DownloadStop) -> Result<(), String> {
    let mut wait = Duration::from_millis(120);
    loop {
        if stop.is_cancelled() {
            return Err("cancelled".to_owned());
        }
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) && wait <= Duration::from_secs(4) => {
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2);
            }
            Err(_) if to.exists() => {
                let _ = std::fs::remove_file(to);
                std::fs::rename(from, to).map_err(|e| format!("Couldn't finalize downloaded file: {e}"))?;
                return Ok(());
            }
            Err(e) => return Err(format!("Couldn't finalize downloaded file: {e}")),
        }
    }
}

fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") && port.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;

    use sha2::{Digest, Sha256};

    use super::{
        ChunkedDownloader, DownloadConfig, DownloadError, DownloadPhase, DownloadRequest, DownloadStop, part_path, sha256_file, split_byte_ranges,
    };

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn spawn_range_http_server(
        payload: Arc<Vec<u8>>,
        support_range: bool,
        abort_after_chunk_bytes: Option<usize>,
    ) -> (String, Arc<AtomicUsize>, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let shutdown = Arc::new(AtomicBool::new(false));
        let range_hits = Arc::new(AtomicUsize::new(0));
        let aborted_once = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&shutdown);
        let hits_clone = Arc::clone(&range_hits);

        let handle = thread::spawn(move || {
            let mut conns = Vec::new();
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let data = Arc::clone(&payload);
                        let hits = Arc::clone(&hits_clone);
                        let ab = Arc::clone(&aborted_once);
                        conns.push(thread::spawn(move || {
                            handle_http_conn(stream, &data, support_range, abort_after_chunk_bytes, &hits, &ab);
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for c in conns {
                let _ = c.join();
            }
        });
        (format!("http://{addr}/textcraft-test.zip"), range_hits, shutdown, handle)
    }

    fn handle_http_conn(
        mut stream: std::net::TcpStream,
        payload: &[u8],
        support_range: bool,
        abort_after: Option<usize>,
        range_hits: &AtomicUsize,
        aborted_once: &AtomicBool,
    ) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
        let mut range_hdr: Option<String> = None;
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':')
                && k.eq_ignore_ascii_case("range")
            {
                range_hdr = Some(v.trim().to_owned());
            }
            line.clear();
        }

        let total = payload.len();
        if support_range
            && let Some(raw) = range_hdr
            && let Some(spec) = raw.strip_prefix("bytes=")
            && let Some((s_str, e_str)) = spec.split_once('-')
            && let Ok(start) = s_str.parse::<usize>()
        {
            let end = if e_str.is_empty() { total - 1 } else { e_str.parse::<usize>().unwrap_or(total - 1).min(total - 1) };
            let slice = &payload[start..=end];
            if slice.len() > 1 {
                range_hits.fetch_add(1, Ordering::Relaxed);
            }
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\nETag: \"v1-test\"\r\nConnection: close\r\n\r\n",
                slice.len()
            );
            let _ = stream.write_all(header.as_bytes());
            if let Some(cut) = abort_after
                && slice.len() > cut
                && !aborted_once.swap(true, Ordering::SeqCst)
            {
                let _ = stream.write_all(&slice[..cut]);
                let _ = stream.flush();
                return;
            }
            let _ = stream.write_all(slice);
            let _ = stream.flush();
            return;
        }

        let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: \"v1-test\"\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(payload);
        let _ = stream.flush();
    }

    #[test]
    fn byte_range_partitioning_covers_entire_file_without_overlap() {
        let chunks = split_byte_ranges(2_500_003, 4);
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0].start, 0);
        assert_eq!(chunks[3].end, 2_500_002);
        let sum: u64 = chunks.iter().map(|c| c.len()).sum();
        assert_eq!(sum, 2_500_003);
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
    }

    #[test]
    fn multithreaded_range_download_matches_sha256_and_recovers_from_midstream_drop() {
        let size: usize = 2 * 1024 * 1024 + 137;
        let payload: Vec<u8> = (0..size).map(|i| ((i.wrapping_mul(31) ^ (i >> 3)) & 0xff) as u8).collect();
        let expected_sha = sha256_hex(&payload);
        let (url, range_hits, shutdown, handle) = spawn_range_http_server(Arc::new(payload), true, Some(64 * 1024));

        let tmp = tempfile::tempdir().expect("tempdir");
        let dest = tmp.path().join("textcraft-1.7.0-windows-x64-portable.zip");
        let dl = ChunkedDownloader::new("TextCraft-Test/1.0", DownloadConfig { max_threads: 4, allow_loopback_http: true });
        let stop = DownloadStop::default();
        let mut saw_verifying = false;
        let outcome = dl
            .download_verified(
                &DownloadRequest { url: &url, dest: &dest, expected_size: size as u64, expected_sha256: &expected_sha },
                &stop,
                &mut |phase| {
                    if matches!(phase, DownloadPhase::Verifying) {
                        saw_verifying = true;
                    }
                },
            )
            .expect("parallel download succeeds");

        assert!(saw_verifying);
        assert_eq!(outcome.threads_used, 4);
        assert_eq!(outcome.total_bytes, size as u64);
        assert!(range_hits.load(Ordering::Relaxed) >= 5, "expected 4 chunks + 1 retry after drop");
        assert_eq!(sha256_file(&dest).expect("sha256"), expected_sha);

        // Second call hits verified local cache immediately.
        let cached = dl
            .download_verified(
                &DownloadRequest { url: &url, dest: &dest, expected_size: size as u64, expected_sha256: &expected_sha },
                &stop,
                &mut |_| {},
            )
            .expect("cache hit");
        assert!(cached.cache_hit);

        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn single_stream_fallback_and_corrupted_partial_self_heal_work() {
        let size = 128 * 1024 + 19;
        let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let expected_sha = sha256_hex(&payload);
        let (url, _, shutdown, handle) = spawn_range_http_server(Arc::new(payload), false, None);

        let tmp = tempfile::tempdir().expect("tempdir");
        let dest = tmp.path().join("single.zip");
        // Seed a corrupted complete-size .part file to verify self-healing re-download.
        let part = part_path(&dest, size as u64);
        std::fs::write(&part, vec![0xAA; size]).expect("write corrupt part");

        let dl = ChunkedDownloader::new("TextCraft-Test/1.0", DownloadConfig { max_threads: 4, allow_loopback_http: true });
        let stop = DownloadStop::default();
        let outcome = dl
            .download_verified(
                &DownloadRequest { url: &url, dest: &dest, expected_size: size as u64, expected_sha256: &expected_sha },
                &stop,
                &mut |_| {},
            )
            .expect("self-heal succeeds");
        assert_eq!(outcome.threads_used, 1);
        assert_eq!(sha256_file(&dest).expect("sha256"), expected_sha);

        // Verify pre-cancelled stop token aborts immediately.
        let dest2 = tmp.path().join("cancelled.zip");
        let stop2 = DownloadStop::default();
        stop2.cancel();
        let err = dl
            .download_verified(
                &DownloadRequest { url: &url, dest: &dest2, expected_size: size as u64, expected_sha256: &expected_sha },
                &stop2,
                &mut |_| {},
            )
            .expect_err("cancelled");
        assert_eq!(err, DownloadError::Cancelled);

        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }
}

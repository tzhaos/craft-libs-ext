//! Shared multi-threaded resumable HTTPS downloader, transactional Windows self-installer/rollback
//! helper, and non-blocking in-app updater state machine for the ArtCraft desktop suite.
//!
//! Combines `craft-update`'s GitHub Releases discovery, channel pins, and URL confinement with:
//! - [`downloader`]: 4–6 thread HTTP Range chunked downloads, `.chunks.json` resumable checkpoints,
//!   Pause/Resume/Cancel, live EWMA speed/ETA/thread telemetry, and self-healing SHA-256 checks.
//! - [`installer`]: Parameterized per-[`App`] transactional Windows Portable ZIP & MSI self-updates
//!   using a kernel-managed `parent.lock` exit detector, automatic rollback on failure, and
//!   persistent diagnostic logs.
//! - [`engine`]: UI-agnostic [`UpdaterEngine`] emitting [`UpdaterSnapshot`] & [`UpdaterEvent`] for
//!   LoreCraft, TextCraft, ZipCraft, and future ArtCraft desktop workstations.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod downloader;
pub mod engine;
pub mod installer;

pub use craft_update::pins::Choice;
pub use craft_update::{App, Asset, Paths, Platform, Release};

pub use crate::downloader::{
    ChunkedDownloader, DownloadConfig, DownloadError, DownloadOutcome, DownloadPhase, DownloadRequest, DownloadStop, clean_stale_downloads,
    discard_partial, is_valid_sha256_hex, sha256_file, verify_sha256,
};
pub use crate::engine::{
    NotifyUi, UpdatePrefs, UpdaterEngine, UpdaterEvent, UpdaterSnapshot, build_mirrored_url, display_release_version, format_bytes, format_eta,
    versioned_download_dest,
};
pub use crate::installer::{
    FINISH_UPDATE_V2_FLAG, InstallKind, InstallTarget, StageRequest, StagedUpdate, StartupUpdateOutcome, UpdatePlan, detect_current_install,
    is_valid_msi_guid, preflight_check, stage_local_package, stage_update, take_startup_outcome, try_finish_self_update, try_finish_update_v2,
    update_log_path, updating_lock_path, wait_if_update_in_progress,
};

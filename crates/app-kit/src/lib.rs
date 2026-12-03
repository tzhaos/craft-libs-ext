//! Shared desktop runtime foundation (`craft-app-kit`) for LoreCraft, ZipCraft, TextCraft,
//! CompareCraft, SpaceCraft, and future x-craft desktop workstations.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(feature = "checksum")]
pub mod checksum;
#[cfg(feature = "fonts")]
pub mod fonts;
#[cfg(feature = "i18n")]
pub mod i18n;
#[cfg(feature = "ipc")]
pub mod ipc;
#[cfg(feature = "storage")]
pub mod storage;
#[cfg(feature = "watch")]
pub mod watch;
#[cfg(feature = "window-icon")]
pub mod window_icon;

#[cfg(feature = "checksum")]
pub use crate::checksum::{DigestEntry, HashMatchStatus, compute_sha256_file, match_pasted_hash, normalize_pasted_digest};
#[cfg(feature = "fonts")]
pub use crate::fonts::{OsFontChoice, discover_mono_fonts, ensure_cjk_installed, preload_cjk_sync, start_cjk_warmup};
#[cfg(feature = "i18n")]
pub use crate::i18n::{I18nCatalog, LanguagePref};
#[cfg(feature = "ipc")]
pub use crate::ipc::{SingleInstanceServer, default_instance_path, try_forward_at, try_forward_to_running};
#[cfg(feature = "theme-bridge")]
pub use crate::storage::SuiteThemeBridge;
#[cfg(feature = "storage")]
pub use crate::storage::{default_config_path, load_json_config, push_recent_path, save_json_config};
#[cfg(feature = "watch")]
pub use crate::watch::DirectoryWatcher;
#[cfg(feature = "window-icon")]
pub use crate::window_icon::{decode_png_rgba, ensure_window_icon_installed, load_png_texture};

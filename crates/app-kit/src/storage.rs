//! Atomic JSON configuration persistence, recent-path LRU helper, and ArtCraft suite theme bridge.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Returns `<os_config_dir>/<app_slug>/config.json`.
#[must_use]
pub fn default_config_path(app_slug: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(app_slug).join("config.json"))
}

/// Loads a JSON config file or returns `T::default()` when absent or malformed.
#[must_use]
pub fn load_json_config<T: DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str::<T>(&raw).ok()).unwrap_or_default()
}

/// Saves a JSON config atomically via `craft-atomic`, creating parent directories automatically.
pub fn save_json_config<T: Serialize>(path: &Path, cfg: &T) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize config error: {e}"))?;
    craft_atomic::atomic_write(path, json.as_bytes()).map_err(|e| format!("write config error: {e}"))
}

/// Inserts `path` at the front of `list`, deduplicating and capping length to `max_len`.
pub fn push_recent_path(list: &mut Vec<PathBuf>, path: &Path, max_len: usize) {
    list.retain(|p| p != path);
    list.insert(0, path.to_path_buf());
    list.truncate(max_len.max(1));
}

#[cfg(feature = "theme-bridge")]
mod bridge {
    use craft_theme::{AppDefaults, ComponentSet, ContrastChoice, ModeChoice, Size, ThemeId, ThemePair};
    use craft_theme_store::{SelectionChange, Store, StoreOptions, SuiteDir};
    use craft_ui::runtime::env::RootEnv;

    /// Bridges any x-craft application with the shared ArtCraft `craft-theme-store` so
    /// Dark / Light / Contrast changes synchronize live across all sibling apps.
    pub struct SuiteThemeBridge {
        store: Store,
        defaults: AppDefaults,
        last_revision: u64,
    }

    impl SuiteThemeBridge {
        /// Opens the shared ArtCraft suite theme store (or an in-memory store for isolated tests).
        #[must_use]
        pub fn open(app_name_version: impl Into<String>, isolated: bool) -> Self {
            let dir = if isolated { SuiteDir::memory() } else { SuiteDir::resolve(false) };
            let mut store = Store::open(&dir, StoreOptions::new(app_name_version.into()));
            let _ = store.load_selection();
            let default_theme = ThemeId::parse("craft.studio").unwrap_or_else(|_| ThemeId::suite_default());
            let defaults = AppDefaults {
                theme: ThemePair::same(default_theme),
                mode: ModeChoice::Light,
                size: Size::Compact,
                sizes: Default::default(),
                set: ComponentSet::Productivity,
            };
            let last_revision = store.accepted().revision;
            Self { store, defaults, last_revision }
        }

        pub fn apply_to_env(&self, env: &mut RootEnv) {
            let shown = self.store.accepted().suite.with_defaults(&self.defaults);
            env.mode = shown.mode;
            env.contrast = shown.contrast;
            env.density = shown.size;
            let theme_id = match shown.mode {
                ModeChoice::Light | ModeChoice::System => shown.theme.light,
                ModeChoice::Dark => shown.theme.dark,
            };
            env.set_theme(theme_id);
        }

        pub fn sync_from_suite(&mut self, env: &mut RootEnv) -> bool {
            let _ = self.store.load_selection();
            let rev = self.store.accepted().revision;
            if rev != self.last_revision {
                self.last_revision = rev;
                self.apply_to_env(env);
                return true;
            }
            false
        }

        pub fn set_mode(&mut self, mode: ModeChoice, env: &mut RootEnv) {
            env.mode = mode;
            let base = self.store.accepted().clone();
            if let Ok(accepted) = self.store.update(&base, SelectionChange::mode(mode)) {
                self.last_revision = accepted.revision;
            }
        }

        pub fn set_contrast(&mut self, contrast: ContrastChoice, env: &mut RootEnv) {
            env.contrast = contrast;
            let base = self.store.accepted().clone();
            if let Ok(accepted) = self.store.update(&base, SelectionChange::contrast(contrast)) {
                self.last_revision = accepted.revision;
            }
        }
    }
}

#[cfg(feature = "theme-bridge")]
pub use self::bridge::SuiteThemeBridge;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_config_roundtrip_and_recent_lru() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cfg/config.json");
        let mut recent = Vec::new();
        push_recent_path(&mut recent, Path::new("a"), 2);
        push_recent_path(&mut recent, Path::new("b"), 2);
        push_recent_path(&mut recent, Path::new("c"), 2);
        assert_eq!(recent, vec![PathBuf::from("c"), PathBuf::from("b")]);

        save_json_config(&path, &recent).expect("save");
        let loaded: Vec<PathBuf> = load_json_config(&path);
        assert_eq!(loaded, recent);
    }
}

//! Declarative plugin manifest (`plugin.toml`) and zero-overhead discovery / capability routing.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::settings::SettingFieldSchema;

/// Current host-to-plugin protocol major.minor version.
pub const HOST_API_VERSION: &str = "2.0";

/// Manifest parsing / discovery errors.
#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to read manifest at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse plugin.toml at {path}: {source}")]
    Toml {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("invalid manifest field: {0}")]
    Invalid(String),
}

/// High-level functional category shown in FileCraft's Settings -> Plugins console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    #[default]
    Viewer,
    Workspace,
    Tool,
    Archive,
}

/// Host UI surface where a plugin can be activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSurface {
    Tab,
    PreviewPane,
    Drawer,
    FolderMode,
    Standalone,
}

/// Core `[plugin]` identity section of `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_min_host_api")]
    pub min_host_api: String,
    #[serde(default)]
    pub executable: String,
    #[serde(default)]
    pub category: PluginCategory,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_idle_unload_secs")]
    pub idle_unload_secs: u64,
    #[serde(default)]
    pub builtin: bool,
}

fn default_min_host_api() -> String {
    HOST_API_VERSION.to_owned()
}

const fn default_idle_unload_secs() -> u64 {
    180
}

/// `[capabilities]` section declaring zero-IPC routing rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCapabilities {
    #[serde(default)]
    pub surfaces: Vec<PluginSurface>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub folder_detectors: Vec<String>,
    #[serde(default)]
    pub multi_select_verbs: Vec<String>,
    #[serde(default)]
    pub drive_verbs: Vec<String>,
}

/// `[ui_slots]` section binding plugin entries into FileCraft's unified Fluent 2 chrome.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUiSlots {
    #[serde(default)]
    pub context_menu_label: String,
    #[serde(default)]
    pub settings_nav_title: String,
    #[serde(default)]
    pub icon_name: String,
}

/// Complete `plugin.toml` manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub plugin: PluginMeta,
    #[serde(default)]
    pub capabilities: PluginCapabilities,
    #[serde(default)]
    pub ui_slots: PluginUiSlots,
    #[serde(default)]
    pub settings: Vec<SettingFieldSchema>,
}

/// Discovered plugin manifest paired with its resolved on-disk root and executable path.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredPlugin {
    pub manifest: PluginManifest,
    pub manifest_dir: PathBuf,
    pub executable_path: Option<PathBuf>,
}

impl PluginManifest {
    /// Parses and validates a `plugin.toml` string.
    pub fn from_toml_str(src: &str, origin: &Path) -> Result<Self, ManifestError> {
        let mut parsed: Self = toml::from_str(src).map_err(|source| ManifestError::Toml {
            path: origin.to_path_buf(),
            source,
        })?;
        if parsed.plugin.id.trim().is_empty() {
            return Err(ManifestError::Invalid("plugin.id must not be empty".to_owned()));
        }
        if parsed.plugin.name.trim().is_empty() {
            return Err(ManifestError::Invalid("plugin.name must not be empty".to_owned()));
        }
        for ext in &mut parsed.capabilities.extensions {
            *ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        }
        Ok(parsed)
    }

    /// Reads and parses a `plugin.toml` file from disk.
    pub fn load_from_file(path: &Path) -> Result<Self, ManifestError> {
        let src = std::fs::read_to_string(path).map_err(|source| ManifestError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&src, path)
    }

    /// Returns true if this plugin handles the given lowercase file extension (without leading dot).
    #[must_use]
    pub fn matches_extension(&self, ext: &str) -> bool {
        let needle = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        !needle.is_empty()
            && self
                .capabilities
                .extensions
                .iter()
                .any(|item| item == &needle)
    }

    /// Returns true if this plugin can open in the requested surface.
    #[must_use]
    pub fn supports_surface(&self, surface: PluginSurface) -> bool {
        self.capabilities.surfaces.contains(&surface)
    }
}

/// Discovers `plugin.toml` files inside each search root (`<root>/*/plugin.toml` or `<root>/plugin.toml`),
/// deduplicating by `plugin.id` (earlier search roots take precedence).
#[must_use]
pub fn discover_plugins(search_roots: &[PathBuf]) -> Vec<DiscoveredPlugin> {
    let mut found: Vec<DiscoveredPlugin> = Vec::new();
    for root in search_roots {
        if !root.exists() {
            continue;
        }
        let direct = root.join("plugin.toml");
        if direct.is_file() {
            push_if_unique(&mut found, &direct);
        }
        if let Ok(rd) = std::fs::read_dir(root) {
            for entry in rd.flatten() {
                let p = entry.path().join("plugin.toml");
                if p.is_file() {
                    push_if_unique(&mut found, &p);
                }
            }
        }
    }
    found
}

fn push_if_unique(out: &mut Vec<DiscoveredPlugin>, manifest_path: &Path) {
    let Ok(manifest) = PluginManifest::load_from_file(manifest_path) else {
        return;
    };
    if out.iter().any(|d| d.manifest.plugin.id == manifest.plugin.id) {
        return;
    }
    let dir = manifest_path
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let executable_path = resolve_executable(&dir, &manifest.plugin.executable);
    out.push(DiscoveredPlugin {
        manifest,
        manifest_dir: dir,
        executable_path,
    });
}

/// Resolves a plugin's executable relative to its manifest directory, sibling release/debug targets,
/// or executable directory.
#[must_use]
pub fn resolve_executable(manifest_dir: &Path, exe_name: &str) -> Option<PathBuf> {
    if exe_name.trim().is_empty() {
        return None;
    }
    let direct = manifest_dir.join(exe_name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(cur_exe) = std::env::current_exe()
        && let Some(exe_dir) = cur_exe.parent()
    {
        let sibling = exe_dir.join(exe_name);
        if sibling.is_file() {
            return Some(sibling);
        }
        let nested = exe_dir.join("plugins").join(exe_name);
        if nested.is_file() {
            return Some(nested);
        }
    }
    None
}

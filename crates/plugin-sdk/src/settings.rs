//! Schema-Driven Plugin Settings rendered natively by FileCraft's Fluent 2 Settings page.
//!
//! Every field strictly maps to a single-row Fluent 2 card (`title` + `subtitle` + one control)
//! so plugins never drift visually and automatically participate in Settings Undo/Redo.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Value stored per plugin setting key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl SettingValue {
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Float(f) => Some(*f as i64),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(*f),
            Self::Int(n) => Some(*n as f64),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Option pair inside a `Select` dropdown control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

/// Supported single-row Fluent 2 settings control types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingControlKind {
    Toggle,
    Select {
        options: Vec<SelectOption>,
    },
    Slider {
        min: f64,
        max: f64,
        step: f64,
        #[serde(default)]
        unit: String,
    },
    Number {
        min: i64,
        max: i64,
        #[serde(default)]
        unit: String,
    },
    Text {
        #[serde(default)]
        hint: String,
    },
}

/// Declarative single-row Fluent 2 setting card specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingFieldSchema {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    pub control: SettingControlKind,
    pub default: SettingValue,
}

/// Persisted configuration values for a single plugin (`plugins/<id>.toml`).
pub type PluginConfigMap = BTreeMap<String, SettingValue>;

/// Merges saved values over schema defaults and clamps numeric/select domains.
#[must_use]
pub fn resolve_plugin_config(
    schema: &[SettingFieldSchema],
    saved: &PluginConfigMap,
) -> PluginConfigMap {
    let mut out = PluginConfigMap::new();
    for field in schema {
        let raw = saved
            .get(&field.key)
            .cloned()
            .unwrap_or_else(|| field.default.clone());
        let sanitized = sanitize_value(&field.control, raw, &field.default);
        out.insert(field.key.clone(), sanitized);
    }
    out
}

fn sanitize_value(
    control: &SettingControlKind,
    val: SettingValue,
    fallback: &SettingValue,
) -> SettingValue {
    match control {
        SettingControlKind::Toggle => SettingValue::Bool(
            val.as_bool()
                .or_else(|| fallback.as_bool())
                .unwrap_or(false),
        ),
        SettingControlKind::Select { options } => {
            let s = val.as_str().unwrap_or_default();
            if options.iter().any(|o| o.value == s) {
                SettingValue::Str(s.to_owned())
            } else {
                fallback.clone()
            }
        }
        SettingControlKind::Slider { min, max, .. } => {
            let f = val
                .as_f64()
                .or_else(|| fallback.as_f64())
                .unwrap_or(*min);
            SettingValue::Float(f.clamp(*min, *max))
        }
        SettingControlKind::Number { min, max, .. } => {
            let n = val
                .as_i64()
                .or_else(|| fallback.as_i64())
                .unwrap_or(*min);
            SettingValue::Int(n.clamp(*min, *max))
        }
        SettingControlKind::Text { .. } => {
            SettingValue::Str(val.as_str().unwrap_or_default().to_owned())
        }
    }
}

/// Loads a plugin's TOML config map if the file exists; returns empty map on missing/invalid files.
#[must_use]
pub fn load_plugin_config_toml(path: &Path) -> PluginConfigMap {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| toml::from_str::<PluginConfigMap>(&s).ok())
        .unwrap_or_default()
}

/// Saves a plugin's config map cleanly to TOML (creating parent dirs as needed).
pub fn save_plugin_config_toml(path: &Path, config: &PluginConfigMap) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path)
}

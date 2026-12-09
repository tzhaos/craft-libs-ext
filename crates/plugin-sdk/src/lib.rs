//! `craft-plugin-sdk` — Shared microkernel plugin contract for the CraftSuite desktop ecosystem.
//!
//! Provides:
//! - Declarative `plugin.toml` manifests & zero-IPC discovery ([`manifest`])
//! - Schema-Driven Fluent 2 single-row settings ([`settings`])
//! - Standardized cross-plugin linkage verbs ([`verb`])
//! - Declarative UI slot & session snapshot protocol ([`protocol`])
//! - Pure-Rust atomic RGBA8 shared surface transport ([`surface`])
//! - Non-blocking sidecar worker stdio JSON-RPC client & server loop ([`transport`])

pub mod manifest;
pub mod protocol;
pub mod settings;
pub mod surface;
pub mod transport;
pub mod verb;

pub use manifest::{
    DiscoveredPlugin, HOST_API_VERSION, ManifestError, PluginCapabilities, PluginCategory,
    PluginManifest, PluginMeta, PluginSurface, PluginUiSlots, discover_plugins, resolve_executable,
};
pub use protocol::{
    DocumentBlock, HostRequest, HostThemeSync, PluginCommand, PluginContentModel,
    PluginSessionSnapshot, SidebarTreeNode, WorkerEvent,
};
pub use settings::{
    PluginConfigMap, SelectOption, SettingControlKind, SettingFieldSchema, SettingValue,
    load_plugin_config_toml, resolve_plugin_config, save_plugin_config_toml,
};
pub use surface::{RgbaSurfaceFrame, read_rgba_surface, write_rgba_surface};
pub use transport::{HostWorkerClient, PluginWorkerHandler, run_worker_stdio_loop};
pub use verb::CraftVerb;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn manifest_parses_extensions_and_schema_settings() {
        let toml_src = r#"
[plugin]
id = "craft.image"
name = "ImageCraft"
version = "0.1.0"
executable = "imagecraft.exe"
category = "viewer"
description = "High-speed RAW, PSD, SVG, HDR, and raster image inspector"
idle_unload_secs = 180

[capabilities]
surfaces = ["tab", "preview_pane", "standalone"]
extensions = [".PNG", "psd", "svg", "webp", "exr"]

[ui_slots]
context_menu_label = "Inspect in ImageCraft"
settings_nav_title = "Images"
icon_name = "Grid"

[[settings]]
key = "default_zoom"
title = "Default zoom"
subtitle = "Initial canvas scale when opening images"
default = 1.0
[settings.control]
type = "slider"
min = 0.5
max = 3.0
step = 0.25
unit = "x"
"#;
        let m = PluginManifest::from_toml_str(toml_src, Path::new("plugin.toml"))
            .expect("valid manifest");
        assert_eq!(m.plugin.id, "craft.image");
        assert!(m.matches_extension("png"));
        assert!(m.matches_extension(".PSD"));
        assert!(!m.matches_extension("exe"));
        assert!(m.supports_surface(PluginSurface::Tab));
        assert!(m.supports_surface(PluginSurface::Standalone));
        assert_eq!(m.settings.len(), 1);

        let mut saved = PluginConfigMap::new();
        saved.insert("default_zoom".to_owned(), SettingValue::Float(9.0));
        let resolved = resolve_plugin_config(&m.settings, &saved);
        assert_eq!(resolved.get("default_zoom"), Some(&SettingValue::Float(3.0)));
    }

    #[test]
    fn rgba_surface_roundtrips_and_validates_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("page0.csrf");
        let pixels = vec![12u8; 4 * 3 * 4];
        write_rgba_surface(&path, 4, 3, 7, &pixels).expect("write surface");
        let frame = read_rgba_surface(&path).expect("read surface");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 3);
        assert_eq!(frame.frame_seq, 7);
        assert_eq!(frame.rgba, pixels);
    }

    #[test]
    fn protocol_request_and_event_json_roundtrip() {
        let req = HostRequest::OpenSession {
            session_id: 42,
            target_path: Path::new("C:\\docs\\report.pdf").to_path_buf(),
            surface: PluginSurface::Tab,
            viewport_px: [1200, 800],
            scale: 2.0,
        };
        let encoded = serde_json::to_string(&req).expect("encode req");
        let decoded: HostRequest = serde_json::from_str(&encoded).expect("decode req");
        assert_eq!(req, decoded);

        let verb_evt = WorkerEvent::Verb(CraftVerb::RevealInFileCraft {
            path: Path::new("C:\\docs\\report.pdf").to_path_buf(),
        });
        let encoded_evt = serde_json::to_string(&verb_evt).expect("encode evt");
        let decoded_evt: WorkerEvent = serde_json::from_str(&encoded_evt).expect("decode evt");
        assert_eq!(verb_evt, decoded_evt);
    }
}

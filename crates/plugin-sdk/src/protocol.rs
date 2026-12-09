//! Host ↔ Plugin Sidecar Worker declarative UI & session RPC protocol.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::manifest::PluginSurface;
use crate::settings::PluginConfigMap;
use crate::verb::CraftVerb;

/// Theme/typography/language tokens pushed by the FileCraft host so every plugin stays visually locked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostThemeSync {
    pub is_dark: bool,
    pub accent_hex: String,
    pub language: String,
    pub ui_scale: f32,
}

impl Default for HostThemeSync {
    fn default() -> Self {
        Self {
            is_dark: false,
            accent_hex: "#005FB8".to_owned(),
            language: "zh-CN".to_owned(),
            ui_scale: 1.0,
        }
    }
}

/// Request sent from FileCraft host to a plugin worker process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum HostRequest {
    Handshake {
        host_version: String,
        theme: HostThemeSync,
        config: PluginConfigMap,
    },
    ThemeUpdated {
        theme: HostThemeSync,
    },
    ConfigUpdated {
        config: PluginConfigMap,
    },
    OpenSession {
        session_id: u64,
        target_path: PathBuf,
        surface: PluginSurface,
        viewport_px: [u32; 2],
        scale: f32,
    },
    CloseSession {
        session_id: u64,
    },
    InvokeCommand {
        session_id: u64,
        command_id: String,
        arg: Option<String>,
    },
    SelectSidebarNode {
        session_id: u64,
        node_id: String,
    },
    SetViewport {
        session_id: u64,
        viewport_px: [u32; 2],
        scale: f32,
        zoom: f32,
        page_or_sheet: usize,
    },
    SearchText {
        session_id: u64,
        query: String,
    },
    Ping,
    Shutdown,
}

/// Declarative CommandBar button rendered natively by the FileCraft host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommand {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub right_aligned: bool,
    #[serde(default)]
    pub accent: bool,
}

const fn default_true() -> bool {
    true
}

/// Declarative node inside the left Outline / Sheet / Structure sidebar tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarTreeNode {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub depth: u8,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub badge: Option<String>,
}

/// Rich read-only document block for Word / Markdown / RTF / Slides text rendering in host typography.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocumentBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String },
    Bullet { depth: u8, text: String },
    Quote { text: String },
    Code { language: Option<String>, text: String },
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    Divider,
}

/// Main canvas payload delivered by a plugin worker to FileCraft's generic `PluginViewport`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginContentModel {
    /// Zero-copy RGBA8 frame written to `surface_path` (PDF page, rasterized slide, image).
    ImageSurface {
        surface_path: PathBuf,
        width: u32,
        height: u32,
        page_index: usize,
        page_count: usize,
        zoom: f32,
        frame_seq: u32,
        #[serde(default)]
        extracted_text: Option<String>,
    },
    /// Structured Word / Markdown / RTF / Slide flow rendered with FileCraft native typography.
    RichBlocks {
        blocks: Vec<DocumentBlock>,
        page_index: usize,
        page_count: usize,
        zoom: f32,
    },
    /// Virtualized spreadsheet / CSV read-only grid (`craft-sheet` / `craft-xlsx` / `craft-csv`).
    VirtualGrid {
        sheet_name: String,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        total_rows: usize,
        total_cols: usize,
        frozen_rows: usize,
    },
    /// Monospace text / code document view.
    PlainText {
        text: String,
        language: Option<String>,
        line_count: usize,
    },
    /// Empty or informational state.
    Empty {
        message: String,
    },
}

/// Complete declarative view state for one open plugin tab / preview session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSessionSnapshot {
    pub session_id: u64,
    pub plugin_id: String,
    pub title: String,
    pub subtitle: String,
    pub format_badge: String,
    #[serde(default)]
    pub commands: Vec<PluginCommand>,
    #[serde(default)]
    pub sidebar_title: Option<String>,
    #[serde(default)]
    pub sidebar_nodes: Vec<SidebarTreeNode>,
    pub content: PluginContentModel,
    #[serde(default)]
    pub status_left: String,
    #[serde(default)]
    pub status_right: String,
    #[serde(default)]
    pub standalone_args: Vec<String>,
    #[serde(default)]
    pub search_query: String,
    #[serde(default)]
    pub search_matches: usize,
}

/// Event emitted from a plugin worker process back to the FileCraft host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkerEvent {
    Ready {
        plugin_id: String,
        pid: u32,
        capabilities: Vec<String>,
    },
    SessionSnapshot(Box<PluginSessionSnapshot>),
    Verb(CraftVerb),
    Toast {
        message: String,
        is_error: bool,
    },
    Pong {
        memory_kb: u64,
        active_sessions: usize,
    },
    SessionError {
        session_id: u64,
        message: String,
    },
}

//! Official Microsoft Fluent UI System Icons (`@fluentui/svg-icons` v1.1.347, MIT License —
//! the exact upstream SVG icon set powering `@fluentui/react-icons` and Windows 11 Fluent 2).
//!
//! Provides two complementary icon families rasterized via `resvg` + `tiny-skia` into DPI-aware,
//! GPU-cached `egui::TextureHandle`s with exact `20×20` / `16×16` viewBox optical centering:
//!
//! - [`FluentColorIcon`]: Authentic Windows 11 multi-stop **Color** gradient icons (`Home`,
//!   `Star`, `Globe`, `DocumentFolder`, `Database`, `Pin`, `AddCircle`, `SearchSparkle`, etc.).
//! - [`FluentUiIcon`]: Authentic Windows 11 Fluent 2 **Regular / Filled** monochrome icons
//!   (`Rename`, `WindowConsole`, `Cut`, `Copy`, `ClipboardPaste`, `ArrowSort`, `AppsListDetail`,
//!   `Eye` / `EyeFilled`, `PanelRight` / `PanelRightFilled`, etc.), rasterized once as crisp
//!   white alpha masks and hardware-tinted to any semantic `Color32`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{Color32, ColorImage, Context, Id, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

const FLUENT_COLOR_CACHE_KEY: &str = "craft_icons_fluent_color_svg_cache";
const FLUENT_UI_CACHE_KEY: &str = "craft_icons_fluent_ui_svg_cache";
const FLUENT_DUOTONE_CACHE_KEY: &str = "craft_icons_fluent_duotone_svg_cache";

const LIBRARY_COLOR_SVG: &str = r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><defs><linearGradient id="lb1" x1="2" y1="3" x2="18" y2="16" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFE47A"/><stop offset="1" stop-color="#E5A21A"/></linearGradient><linearGradient id="lb2" x1="2" y1="7" x2="18" y2="16" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFD65C"/><stop offset="1" stop-color="#F2B129"/></linearGradient></defs><path d="M2 5.25C2 4.01 3.01 3 4.25 3H7.4c.54 0 1.06.21 1.44.6l1.02 1.02c.25.25.58.38.93.38h4.96C16.99 5 18 6.01 18 7.25v6.5C18 14.99 16.99 16 15.75 16H4.25C3.01 16 2 14.99 2 13.75v-8.5z" fill="url(#lb1)"/><rect x="2" y="7" width="16" height="9" rx="2.2" fill="url(#lb2)"/><rect x="3" y="17.2" width="14" height="1.6" rx="0.8" fill="#0078D4"/></svg>"##;

const LINUX_TUX_COLOR_SVG: &str = r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><ellipse cx="10" cy="11.2" rx="5.6" ry="6.2" fill="#232629"/><circle cx="10" cy="5.8" r="3.8" fill="#232629"/><ellipse cx="10" cy="12.2" rx="3.7" ry="4.5" fill="#F6F7F9"/><ellipse cx="5.2" cy="11.4" rx="1.6" ry="3.3" transform="rotate(14 5.2 11.4)" fill="#1A1D20"/><ellipse cx="14.8" cy="11.4" rx="1.6" ry="3.3" transform="rotate(-14 14.8 11.4)" fill="#1A1D20"/><ellipse cx="8.6" cy="5.5" rx="0.95" ry="1.2" fill="#FFFFFF"/><ellipse cx="11.4" cy="5.5" rx="0.95" ry="1.2" fill="#FFFFFF"/><circle cx="8.8" cy="5.6" r="0.52" fill="#181A1C"/><circle cx="11.2" cy="5.6" r="0.52" fill="#181A1C"/><path d="M8.1 7.1c.6-.45 3.2-.45 3.8 0 .45.32.2 1.25-.45 1.55-.85.4-2.05.4-2.9 0-.65-.3-.9-1.23-.45-1.55z" fill="#F5A623"/><ellipse cx="7.0" cy="17.3" rx="2.4" ry="1.25" fill="#F5A623"/><ellipse cx="13.0" cy="17.3" rx="2.4" ry="1.25" fill="#F5A623"/></svg>"##;

/// Authentic Microsoft Fluent 2 multi-color gradient icons (`@fluentui/svg-icons` `*_20_color.svg`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FluentColorIcon {
    Home,
    Star,
    Globe,
    DocumentFolder,
    Briefcase,
    Database,
    Pin,
    AddCircle,
    SearchSparkle,
    SearchVisual,
    AppsListDetail,
    ContentView,
    ShieldCheckmark,
    Settings,
    Clock,
    History,
    Code,
    DocumentText,
    DocumentAdd,
    Edit,
    Clipboard,
    Laptop,
    CheckmarkCircle,
    Cloud,
    Wrench,
    Library,
    Linux,
}

impl FluentColorIcon {
    #[cfg(test)]
    pub const ALL: &'static [Self] = &[
        Self::Home,
        Self::Star,
        Self::Globe,
        Self::DocumentFolder,
        Self::Briefcase,
        Self::Database,
        Self::Pin,
        Self::AddCircle,
        Self::SearchSparkle,
        Self::SearchVisual,
        Self::AppsListDetail,
        Self::ContentView,
        Self::ShieldCheckmark,
        Self::Settings,
        Self::Clock,
        Self::History,
        Self::Code,
        Self::DocumentText,
        Self::DocumentAdd,
        Self::Edit,
        Self::Clipboard,
        Self::Laptop,
        Self::CheckmarkCircle,
        Self::Cloud,
        Self::Wrench,
        Self::Library,
        Self::Linux,
    ];

    #[must_use]
    pub const fn svg_source(self) -> &'static str {
        match self {
            Self::Home => include_str!("../assets/fluent/color/home_20_color.svg"),
            Self::Star => include_str!("../assets/fluent/color/star_20_color.svg"),
            Self::Globe => include_str!("../assets/fluent/color/globe_20_color.svg"),
            Self::DocumentFolder => include_str!("../assets/fluent/color/document_folder_20_color.svg"),
            Self::Briefcase => include_str!("../assets/fluent/color/briefcase_20_color.svg"),
            Self::Database => include_str!("../assets/fluent/color/database_20_color.svg"),
            Self::Pin => include_str!("../assets/fluent/color/pin_20_color.svg"),
            Self::AddCircle => include_str!("../assets/fluent/color/add_circle_20_color.svg"),
            Self::SearchSparkle => include_str!("../assets/fluent/color/search_sparkle_20_color.svg"),
            Self::SearchVisual => include_str!("../assets/fluent/color/search_visual_20_color.svg"),
            Self::AppsListDetail => include_str!("../assets/fluent/color/apps_list_detail_20_color.svg"),
            Self::ContentView => include_str!("../assets/fluent/color/content_view_20_color.svg"),
            Self::ShieldCheckmark => include_str!("../assets/fluent/color/shield_checkmark_20_color.svg"),
            Self::Settings => include_str!("../assets/fluent/color/settings_20_color.svg"),
            Self::Clock => include_str!("../assets/fluent/color/clock_20_color.svg"),
            Self::History => include_str!("../assets/fluent/color/history_20_color.svg"),
            Self::Code => include_str!("../assets/fluent/color/code_20_color.svg"),
            Self::DocumentText => include_str!("../assets/fluent/color/document_text_20_color.svg"),
            Self::DocumentAdd => include_str!("../assets/fluent/color/document_add_20_color.svg"),
            Self::Edit => include_str!("../assets/fluent/color/edit_20_color.svg"),
            Self::Clipboard => include_str!("../assets/fluent/color/clipboard_20_color.svg"),
            Self::Laptop => include_str!("../assets/fluent/color/laptop_20_color.svg"),
            Self::CheckmarkCircle => include_str!("../assets/fluent/color/checkmark_circle_20_color.svg"),
            Self::Cloud => include_str!("../assets/fluent/color/cloud_20_color.svg"),
            Self::Wrench => include_str!("../assets/fluent/color/wrench_20_color.svg"),
            Self::Library => LIBRARY_COLOR_SVG,
            Self::Linux => LINUX_TUX_COLOR_SVG,
        }
    }
}

/// Authentic Microsoft Fluent 2 monochrome UI icons (`@fluentui/svg-icons` `Regular` & `Filled`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FluentUiIcon {
    AddCircle,
    Cut,
    Copy,
    ClipboardPaste,
    Rename,
    Delete,
    WindowConsole,
    ArrowSort,
    AppsListDetail,
    Eye,
    EyeFilled,
    PanelRight,
    PanelRightFilled,
    FolderAdd,
    FolderOpen,
    FolderZip,
    Archive,
    ArchiveArrowBack,
    Database,
    DatabaseSearch,
    Pin,
    PinOff,
    Search,
    Filter,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowClockwise,
    ArrowUndo,
    ArrowExit,
    ArrowExportUp,
    ChevronDown,
    ChevronRight,
    Dismiss,
    Add,
    Checkmark,
    WeatherMoon,
    WeatherSunny,
    Shield,
    ShieldCheckmark,
    Info,
    Open,
    DocumentAdd,
    DocumentText,
    Code,
    FullScreenMaximize,
    FullScreenMinimize,
    Image,
    Grid,
    Apps,
    AppsList,
    TextBulletListLtr,
    TextBulletList,
    ContentView,
    ColumnTriple,
    TextDensity,
    CheckboxChecked,
    Document,
    EyeOff,
    ArrowSortUp,
    ArrowSortDown,
    CalendarLtr,
    Tag,
    HardDrive,
    TextSortAscending,
    Settings,
    ArrowDown,
    ArrowDownload,
    ArrowSync,
    ArrowUpload,
    BranchFork,
    DocumentEdit,
    FolderLink,
    History,
    Notebook,
}

impl FluentUiIcon {
    #[cfg(test)]
    pub const ALL: &'static [Self] = &[
        Self::AddCircle,
        Self::Cut,
        Self::Copy,
        Self::ClipboardPaste,
        Self::Rename,
        Self::Delete,
        Self::WindowConsole,
        Self::ArrowSort,
        Self::AppsListDetail,
        Self::Eye,
        Self::EyeFilled,
        Self::PanelRight,
        Self::PanelRightFilled,
        Self::FolderAdd,
        Self::FolderOpen,
        Self::FolderZip,
        Self::Archive,
        Self::ArchiveArrowBack,
        Self::Database,
        Self::DatabaseSearch,
        Self::Pin,
        Self::PinOff,
        Self::Search,
        Self::Filter,
        Self::ArrowLeft,
        Self::ArrowRight,
        Self::ArrowUp,
        Self::ArrowClockwise,
        Self::ArrowUndo,
        Self::ArrowExit,
        Self::ArrowExportUp,
        Self::ChevronDown,
        Self::ChevronRight,
        Self::Dismiss,
        Self::Add,
        Self::Checkmark,
        Self::WeatherMoon,
        Self::WeatherSunny,
        Self::Shield,
        Self::ShieldCheckmark,
        Self::Info,
        Self::Open,
        Self::DocumentAdd,
        Self::DocumentText,
        Self::Code,
        Self::FullScreenMaximize,
        Self::FullScreenMinimize,
        Self::Image,
        Self::Grid,
        Self::Apps,
        Self::AppsList,
        Self::TextBulletListLtr,
        Self::TextBulletList,
        Self::ContentView,
        Self::ColumnTriple,
        Self::TextDensity,
        Self::CheckboxChecked,
        Self::Document,
        Self::EyeOff,
        Self::ArrowSortUp,
        Self::ArrowSortDown,
        Self::CalendarLtr,
        Self::Tag,
        Self::HardDrive,
        Self::TextSortAscending,
        Self::Settings,
        Self::ArrowDown,
        Self::ArrowDownload,
        Self::ArrowSync,
        Self::ArrowUpload,
        Self::BranchFork,
        Self::DocumentEdit,
        Self::FolderLink,
        Self::History,
        Self::Notebook,
    ];

    #[must_use]
    pub const fn svg_source(self) -> &'static str {
        match self {
            Self::AddCircle => include_str!("../assets/fluent/ui/add_circle_20_regular.svg"),
            Self::Cut => include_str!("../assets/fluent/ui/cut_20_regular.svg"),
            Self::Copy => include_str!("../assets/fluent/ui/copy_20_regular.svg"),
            Self::ClipboardPaste => include_str!("../assets/fluent/ui/clipboard_paste_20_regular.svg"),
            Self::Rename => include_str!("../assets/fluent/ui/rename_20_regular.svg"),
            Self::Delete => include_str!("../assets/fluent/ui/delete_20_regular.svg"),
            Self::WindowConsole => include_str!("../assets/fluent/ui/window_console_20_regular.svg"),
            Self::ArrowSort => include_str!("../assets/fluent/ui/arrow_sort_20_regular.svg"),
            Self::AppsListDetail => include_str!("../assets/fluent/ui/apps_list_detail_20_regular.svg"),
            Self::Eye => include_str!("../assets/fluent/ui/eye_20_regular.svg"),
            Self::EyeFilled => include_str!("../assets/fluent/ui/eye_20_filled.svg"),
            Self::PanelRight => include_str!("../assets/fluent/ui/panel_right_20_regular.svg"),
            Self::PanelRightFilled => include_str!("../assets/fluent/ui/panel_right_20_filled.svg"),
            Self::FolderAdd => include_str!("../assets/fluent/ui/folder_add_20_regular.svg"),
            Self::FolderOpen => include_str!("../assets/fluent/ui/folder_open_20_regular.svg"),
            Self::FolderZip => include_str!("../assets/fluent/ui/folder_zip_20_regular.svg"),
            Self::Archive => include_str!("../assets/fluent/ui/archive_20_regular.svg"),
            Self::ArchiveArrowBack => include_str!("../assets/fluent/ui/archive_arrow_back_20_regular.svg"),
            Self::Database => include_str!("../assets/fluent/ui/database_20_regular.svg"),
            Self::DatabaseSearch => include_str!("../assets/fluent/ui/database_search_20_regular.svg"),
            Self::Pin => include_str!("../assets/fluent/ui/pin_20_regular.svg"),
            Self::PinOff => include_str!("../assets/fluent/ui/pin_off_20_regular.svg"),
            Self::Search => include_str!("../assets/fluent/ui/search_20_regular.svg"),
            Self::Filter => include_str!("../assets/fluent/ui/filter_20_regular.svg"),
            Self::ArrowLeft => include_str!("../assets/fluent/ui/arrow_left_20_regular.svg"),
            Self::ArrowRight => include_str!("../assets/fluent/ui/arrow_right_20_regular.svg"),
            Self::ArrowUp => include_str!("../assets/fluent/ui/arrow_up_20_regular.svg"),
            Self::ArrowClockwise => include_str!("../assets/fluent/ui/arrow_clockwise_20_regular.svg"),
            Self::ArrowUndo => include_str!("../assets/fluent/ui/arrow_undo_20_regular.svg"),
            Self::ArrowExit => include_str!("../assets/fluent/ui/arrow_exit_20_regular.svg"),
            Self::ArrowExportUp => include_str!("../assets/fluent/ui/arrow_export_up_20_regular.svg"),
            Self::ChevronDown => include_str!("../assets/fluent/ui/chevron_down_16_regular.svg"),
            Self::ChevronRight => include_str!("../assets/fluent/ui/chevron_right_16_regular.svg"),
            Self::Dismiss => include_str!("../assets/fluent/ui/dismiss_16_regular.svg"),
            Self::Add => include_str!("../assets/fluent/ui/add_16_regular.svg"),
            Self::Checkmark => include_str!("../assets/fluent/ui/checkmark_16_regular.svg"),
            Self::WeatherMoon => include_str!("../assets/fluent/ui/weather_moon_20_regular.svg"),
            Self::WeatherSunny => include_str!("../assets/fluent/ui/weather_sunny_20_regular.svg"),
            Self::Shield => include_str!("../assets/fluent/ui/shield_20_regular.svg"),
            Self::ShieldCheckmark => include_str!("../assets/fluent/ui/shield_checkmark_20_regular.svg"),
            Self::Info => include_str!("../assets/fluent/ui/info_20_regular.svg"),
            Self::Open => include_str!("../assets/fluent/ui/open_20_regular.svg"),
            Self::DocumentAdd => include_str!("../assets/fluent/ui/document_add_20_regular.svg"),
            Self::DocumentText => include_str!("../assets/fluent/ui/document_text_20_regular.svg"),
            Self::Code => include_str!("../assets/fluent/ui/code_20_regular.svg"),
            Self::FullScreenMaximize => include_str!("../assets/fluent/ui/full_screen_maximize_20_regular.svg"),
            Self::FullScreenMinimize => include_str!("../assets/fluent/ui/full_screen_minimize_20_regular.svg"),
            Self::Image => include_str!("../assets/fluent/ui/image_20_regular.svg"),
            Self::Grid => include_str!("../assets/fluent/ui/grid_20_regular.svg"),
            Self::Apps => include_str!("../assets/fluent/ui/apps_20_regular.svg"),
            Self::AppsList => include_str!("../assets/fluent/ui/apps_list_20_regular.svg"),
            Self::TextBulletList | Self::TextBulletListLtr => include_str!("../assets/fluent/ui/text_bullet_list_ltr_20_regular.svg"),
            Self::ContentView => include_str!("../assets/fluent/ui/content_view_20_regular.svg"),
            Self::ColumnTriple => include_str!("../assets/fluent/ui/column_triple_20_regular.svg"),
            Self::TextDensity => include_str!("../assets/fluent/ui/text_density_20_regular.svg"),
            Self::CheckboxChecked => include_str!("../assets/fluent/ui/checkbox_checked_20_regular.svg"),
            Self::Document => include_str!("../assets/fluent/ui/document_20_regular.svg"),
            Self::EyeOff => include_str!("../assets/fluent/ui/eye_off_20_regular.svg"),
            Self::ArrowSortUp => include_str!("../assets/fluent/ui/arrow_sort_up_20_regular.svg"),
            Self::ArrowSortDown => include_str!("../assets/fluent/ui/arrow_sort_down_20_regular.svg"),
            Self::CalendarLtr => include_str!("../assets/fluent/ui/calendar_ltr_20_regular.svg"),
            Self::Tag => include_str!("../assets/fluent/ui/tag_20_regular.svg"),
            Self::HardDrive => include_str!("../assets/fluent/ui/hard_drive_20_regular.svg"),
            Self::TextSortAscending => include_str!("../assets/fluent/ui/text_sort_ascending_20_regular.svg"),
            Self::Settings => include_str!("../assets/fluent/ui/settings_20_regular.svg"),
            Self::ArrowDown => include_str!("../assets/fluent/ui/arrow_down_20_regular.svg"),
            Self::ArrowDownload => include_str!("../assets/fluent/ui/arrow_download_20_regular.svg"),
            Self::ArrowSync => include_str!("../assets/fluent/ui/arrow_sync_20_regular.svg"),
            Self::ArrowUpload => include_str!("../assets/fluent/ui/arrow_upload_20_regular.svg"),
            Self::BranchFork => include_str!("../assets/fluent/ui/branch_fork_20_regular.svg"),
            Self::DocumentEdit => include_str!("../assets/fluent/ui/document_edit_20_regular.svg"),
            Self::FolderLink => include_str!("../assets/fluent/ui/folder_link_20_regular.svg"),
            Self::History => include_str!("../assets/fluent/ui/history_20_regular.svg"),
            Self::Notebook => include_str!("../assets/fluent/ui/notebook_20_regular.svg"),
        }
    }
}

#[derive(Clone, Default)]
struct FluentColorCache {
    entries: Arc<Mutex<HashMap<(FluentColorIcon, u32), TextureHandle>>>,
}

#[derive(Clone, Default)]
struct FluentUiCache {
    entries: Arc<Mutex<HashMap<(FluentUiIcon, u32), TextureHandle>>>,
}

/// Authentic Windows 11 24H2 two-tone CommandBar icons (neutral outline base + partial accent tint).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FluentDuotoneIcon {
    /// Neutral outline circle + accent `+` (`新建`).
    NewCircle,
    /// Neutral scissor blades + accent finger rings (`剪切`).
    Cut,
    /// Neutral rear document + accent front document (`复制`).
    Copy,
    /// Neutral clipboard + accent foreground sheet (`粘贴`).
    Paste,
    /// Neutral rounded frame + accent `A` and I-beam caret (`重命名`).
    Rename,
    /// Neutral trash body + accent/danger lid and inner bars (`删除`).
    Delete,
    /// Neutral left up-arrow + accent right down-arrow (`排序`).
    Sort,
    /// Neutral console frame + accent `>_` prompt (`终端`).
    Terminal,
    /// Neutral window frame + accent right details panel (`详细信息窗格`).
    DetailsPane,
}

impl FluentDuotoneIcon {
    #[cfg(test)]
    pub const ALL: &'static [Self] =
        &[Self::NewCircle, Self::Cut, Self::Copy, Self::Paste, Self::Rename, Self::Delete, Self::Sort, Self::Terminal, Self::DetailsPane];

    #[must_use]
    const fn layer_svgs(self) -> (&'static str, &'static str) {
        match self {
            Self::NewCircle => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><circle cx="10" cy="10" r="7.5" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M10 6.3v7.4M6.3 10h7.4" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
            ),
            Self::Cut => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M6.4 3.3L12.6 12.6M13.6 3.3L7.4 12.6" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><circle cx="6.2" cy="14.9" r="2.1" fill="none" stroke="#FFFFFF" stroke-width="1.35"/><circle cx="13.8" cy="14.9" r="2.1" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
            ),
            Self::Copy => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M7.2 15.0H5.5A1.6 1.6 0 0 1 3.9 13.4V5.2A1.6 1.6 0 0 1 5.5 3.6h5.8A1.6 1.6 0 0 1 12.9 5.2v1.1" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><rect x="7.6" y="6.4" width="8.5" height="10.4" rx="1.6" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
            ),
            Self::Paste => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M7.5 3.3h5.0c.55 0 1 .45 1 1v1.2h-7.0V4.3c0-.55.45-1 1-1z" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linejoin="round"/><path d="M8.5 16.2H5.2A1.6 1.6 0 0 1 3.6 14.6V6.2A1.6 1.6 0 0 1 5.2 4.6h1.3M13.5 4.6h1.3a1.6 1.6 0 0 1 1.6 1.6v1.8" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><rect x="9.0" y="8.1" width="7.6" height="9.2" rx="1.5" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
            ),
            Self::Rename => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M10.7 5.3H4.6A1.7 1.7 0 0 0 2.9 7.0v6.0a1.7 1.7 0 0 0 1.7 1.7h6.1M15.4 5.3h.4a1.7 1.7 0 0 1 1.7 1.7v6.0a1.7 1.7 0 0 1-1.7 1.7h-.4" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M6.0 12.5L7.9 7.5L9.8 12.5M6.6 11.0h2.6" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><path d="M13.2 3.1v13.8M11.6 3.1h3.2M11.6 16.9h3.2" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round"/></svg>"##,
            ),
            Self::Delete => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M5.3 6.1h9.4l-.75 9.3a1.65 1.65 0 0 1-1.65 1.5H7.7a1.65 1.65 0 0 1-1.65-1.5L5.3 6.1z" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linejoin="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M3.6 5.6h12.8M7.8 5.6V4.1a1.0 1.0 0 0 1 1.0-1.0h2.4a1.0 1.0 0 0 1 1.0 1.0v1.5M8.3 9.1v4.6M11.7 9.1v4.6" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            ),
            Self::Sort => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M6.6 15.8V4.4M3.7 7.3L6.6 4.2L9.5 7.3" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M13.4 4.2v11.4M10.5 12.7l2.9 3.1l2.9-3.1" fill="none" stroke="#FFFFFF" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            ),
            Self::Terminal => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><rect x="2.6" y="3.8" width="14.8" height="12.4" rx="2.2" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M6.0 7.6l2.8 2.4-2.8 2.4M10.2 12.6h3.8" fill="none" stroke="#FFFFFF" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            ),
            Self::DetailsPane => (
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><rect x="2.6" y="3.8" width="14.8" height="12.4" rx="2.2" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
                r##"<svg width="20" height="20" viewBox="0 0 20 20" xmlns="http://www.w3.org/2000/svg"><path d="M11.6 4.4h4.0c.7 0 1.2.55 1.2 1.2v8.8c0 .65-.5 1.2-1.2 1.2h-4.0V4.4z" fill="#FFFFFF"/></svg>"##,
            ),
        }
    }
}

type DuotoneTextureMap = HashMap<(FluentDuotoneIcon, u32), (TextureHandle, TextureHandle)>;

#[derive(Clone, Default)]
struct FluentDuotoneCache {
    entries: Arc<Mutex<DuotoneTextureMap>>,
}

fn snap_fluent_rect(rect: Rect, size_pt: f32, ppp: f32) -> (Rect, u32) {
    let ppp = ppp.clamp(1.0, 4.0);
    let px = (size_pt * ppp).round().clamp(12.0, 128.0) as u32;
    let snapped_w = px as f32 / ppp;
    let min_x = ((rect.center().x - snapped_w * 0.5) * ppp).round() / ppp;
    let min_y = ((rect.center().y - snapped_w * 0.5) * ppp).round() / ppp;
    (Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::splat(snapped_w)), px)
}

fn make_tintable_white_svg(svg: &str) -> String {
    let mut out = svg.replace("fill=\"#212121\"", "fill=\"#FFFFFF\"").replace("fill=\"currentColor\"", "fill=\"#FFFFFF\"");
    if let Some(end_open) = out.find('>') {
        let open_tag = &out[..end_open];
        if !open_tag.contains("fill=\"") {
            out = out.replacen("<svg ", "<svg fill=\"#FFFFFF\" ", 1);
        }
    }
    out
}

pub(crate) fn rasterize_svg_str(svg_str: &str, px: u32) -> Option<ColorImage> {
    let options = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg_str, &options).ok()?;
    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }

    let mut pixmap = Pixmap::new(px, px)?;
    let scale = (px as f32 / size.width()).min(px as f32 / size.height());
    let tx = (px as f32 - size.width() * scale) * 0.5;
    let ty = (px as f32 - size.height() * scale) * 0.5;
    let transform = Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // Convert premultiplied RGBA from tiny-skia to straight RGBA for egui::ColorImage.
    let mut straight = vec![0_u8; pixmap.data().len()];
    for (dst, src) in straight.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.data().as_chunks::<4>().0.iter()) {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst.copy_from_slice(src);
        } else {
            let af = f32::from(a) / 255.0;
            dst[0] = (f32::from(src[0]) / af).round().clamp(0.0, 255.0) as u8;
            dst[1] = (f32::from(src[1]) / af).round().clamp(0.0, 255.0) as u8;
            dst[2] = (f32::from(src[2]) / af).round().clamp(0.0, 255.0) as u8;
            dst[3] = a;
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([px as usize, px as usize], &straight))
}

fn resolve_fluent_color_tex(ctx: &Context, icon: FluentColorIcon, px: u32) -> Option<egui::TextureId> {
    let cache_id = Id::NULL.with(FLUENT_COLOR_CACHE_KEY);
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<FluentColorCache>(cache_id).clone());
    if let Ok(guard) = cache.entries.lock()
        && let Some(handle) = guard.get(&(icon, px))
    {
        return Some(handle.id());
    }
    let img = rasterize_svg_str(icon.svg_source(), px)?;
    let handle = ctx.load_texture(format!("craft_fluent_color_{icon:?}_{px}"), img, TextureOptions::LINEAR);
    let tex_id = handle.id();
    if let Ok(mut guard) = cache.entries.lock() {
        guard.insert((icon, px), handle);
    }
    Some(tex_id)
}

fn resolve_fluent_ui_tex(ctx: &Context, icon: FluentUiIcon, px: u32) -> Option<egui::TextureId> {
    let cache_id = Id::NULL.with(FLUENT_UI_CACHE_KEY);
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<FluentUiCache>(cache_id).clone());
    if let Ok(guard) = cache.entries.lock()
        && let Some(handle) = guard.get(&(icon, px))
    {
        return Some(handle.id());
    }
    let white_svg = make_tintable_white_svg(icon.svg_source());
    let img = rasterize_svg_str(&white_svg, px)?;
    let handle = ctx.load_texture(format!("craft_fluent_ui_{icon:?}_{px}"), img, TextureOptions::LINEAR);
    let tex_id = handle.id();
    if let Ok(mut guard) = cache.entries.lock() {
        guard.insert((icon, px), handle);
    }
    Some(tex_id)
}

/// Paints an authentic multi-color Microsoft Fluent 2 icon centered inside `rect`.
pub fn paint_fluent_color(painter: &Painter, rect: Rect, icon: FluentColorIcon) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_fluent_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some(tex_id) = resolve_fluent_color_tex(ctx, icon, px) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
}

/// Paints an authentic monochrome Microsoft Fluent 2 (`Regular` / `Filled`) icon centered inside
/// `rect` and hardware-tinted to `color`.
pub fn paint_fluent_ui(painter: &Painter, rect: Rect, icon: FluentUiIcon, color: Color32) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_fluent_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some(tex_id) = resolve_fluent_ui_tex(ctx, icon, px) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), color);
    }
}

fn resolve_fluent_duotone_tex(ctx: &Context, icon: FluentDuotoneIcon, px: u32) -> Option<(egui::TextureId, egui::TextureId)> {
    let cache_id = Id::NULL.with(FLUENT_DUOTONE_CACHE_KEY);
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<FluentDuotoneCache>(cache_id).clone());
    if let Ok(guard) = cache.entries.lock()
        && let Some((base_h, accent_h)) = guard.get(&(icon, px))
    {
        return Some((base_h.id(), accent_h.id()));
    }
    let (base_svg, accent_svg) = icon.layer_svgs();
    let base_img = rasterize_svg_str(base_svg, px)?;
    let accent_img = rasterize_svg_str(accent_svg, px)?;
    let base_h = ctx.load_texture(format!("craft_fluent_duo_base_{icon:?}_{px}"), base_img, TextureOptions::LINEAR);
    let accent_h = ctx.load_texture(format!("craft_fluent_duo_acc_{icon:?}_{px}"), accent_img, TextureOptions::LINEAR);
    let ids = (base_h.id(), accent_h.id());
    if let Ok(mut guard) = cache.entries.lock() {
        guard.insert((icon, px), (base_h, accent_h));
    }
    Some(ids)
}

/// Paints an authentic Windows 11 24H2 two-tone CommandBar icon centered inside `rect`:
/// neutral base outline tinted with `base_color` + partial accent detail layer tinted with `accent_color`.
pub fn paint_fluent_duotone(painter: &Painter, rect: Rect, icon: FluentDuotoneIcon, base_color: Color32, accent_color: Color32) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_fluent_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some((base_id, accent_id)) = resolve_fluent_duotone_tex(ctx, icon, px) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(base_id, draw_rect, uv, base_color);
        painter.image(accent_id, draw_rect, uv, accent_color);
    }
}

#[cfg(test)]
mod tests {
    use super::{FluentColorIcon, FluentDuotoneIcon, FluentUiIcon, make_tintable_white_svg, rasterize_svg_str};

    #[test]
    fn all_fluent_duotone_svgs_parse_and_rasterize() {
        for &icon in FluentDuotoneIcon::ALL {
            let (base_svg, acc_svg) = icon.layer_svgs();
            let base = rasterize_svg_str(base_svg, 32).expect("valid duotone base svg");
            let acc = rasterize_svg_str(acc_svg, 32).expect("valid duotone accent svg");
            assert!(base.pixels.iter().filter(|p| p.a() > 0).count() > 8);
            assert!(acc.pixels.iter().filter(|p| p.a() > 0).count() > 8);
        }
    }

    #[test]
    fn all_fluent_color_and_ui_svgs_parse_and_rasterize() {
        for &icon in FluentColorIcon::ALL {
            let img = rasterize_svg_str(icon.svg_source(), 32).expect("valid fluent color svg");
            assert_eq!(img.size, [32, 32]);
            let visible = img.pixels.iter().filter(|p| p.a() > 0).count();
            assert!(visible > 24, "fluent color icon {icon:?} produced too few visible pixels ({visible})");
        }
        for &icon in FluentUiIcon::ALL {
            let white_svg = make_tintable_white_svg(icon.svg_source());
            let img = rasterize_svg_str(&white_svg, 32).expect("valid fluent ui svg");
            assert_eq!(img.size, [32, 32]);
            let visible = img.pixels.iter().filter(|p| p.a() > 0).count();
            assert!(visible > 12, "fluent ui icon {icon:?} produced too few visible pixels ({visible})");
            let opaque_non_white = img.pixels.iter().filter(|p| p.a() == 255 && (p.r() < 250 || p.g() < 250 || p.b() < 250)).count();
            assert_eq!(opaque_non_white, 0, "fluent ui icon {icon:?} has non-white opaque pixels ({opaque_non_white}) — tinting would break!");
        }
    }
}

//! Unified multi-format `egui` Diff & Quick Look Preview UI (`craft-diff-ui`).
//!
//! Pairs directly with [`craft_preview`] and [`craft_preview_ui`] to give **CompareCraft**,
//! **LoreCraft**, **ZipCraft**, **TextCraft**, and **SpaceCraft** instant visual comparison and
//! read-only preview across:
//! - Syntax-highlighted Split & Unified text diffs with inline character emphasis & hunk merging
//! - 4-Mode optical image comparison (Side-by-Side, Swipe, Onion-skin, Difference Heatmap) + PSNR/SSIM
//! - CSV/TSV tabular cell-level diff
//! - Office documents (Word / Excel / PowerPoint / PDF) via `craft-preview-ui`
//! - Binary asset inspector with magic bytes, size delta, and forced-text escape hatch

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod binary_view;
pub mod csv_diff_view;
pub mod image_diff_view;
pub mod text_diff_view;

use std::time::Duration;

use craft_preview::{FilePreview, ImageDiffMode, RgbaBitmap};
use craft_preview_ui::{PreviewLabels, PreviewTheme, PreviewViewState, show_document_content};
use craft_shell_ui::CraftPalette;
use egui::{ColorImage, TextureHandle, TextureOptions, Ui};
use web_time::Instant;

pub use crate::binary_view::{BinaryViewSpec, show_binary_diff};
pub use crate::csv_diff_view::show_csv_diff;
pub use crate::image_diff_view::show_image_diff;
pub use crate::text_diff_view::{TextDiffViewOptions, show_text_diff};

/// Maps the canonical [`CraftPalette`] directly onto [`craft_preview_ui::PreviewTheme`].
#[must_use]
pub fn preview_theme_from_suite(palette: &CraftPalette) -> PreviewTheme {
    PreviewTheme {
        is_dark: palette.is_dark,
        stage_bg: palette.floor,
        card_bg: palette.panel,
        sidebar_bg: palette.panel_hdr,
        code_bg: palette.chip,
        hover_bg: palette.hover,
        border: palette.border,
        divider: palette.divider,
        text: palette.text,
        text_sec: palette.text_sec,
        text_muted: palette.text_muted,
        accent: palette.accent,
        syn_kw: palette.syn_kw,
        syn_str: palette.syn_str,
        syn_num: palette.syn_num,
        syn_fn: palette.syn_fn,
        syn_type: palette.info,
        syn_cmt: palette.syn_cmt,
        log_err: palette.err,
        log_warn: palette.warn,
        log_info: palette.info,
    }
}

/// Interactive view state shared across all [`show_file_preview`] format renderers.
pub struct DiffViewState {
    pub split_text_diff: bool,
    pub active_hunk: usize,
    pub scroll_to_hunk: Option<usize>,
    pub allow_hunk_merge: bool,
    pub image_mode: ImageDiffMode,
    pub swipe_ratio: f32,
    pub onion_alpha: f32,
    pub csv_changed_only: bool,
    pub doc_state: PreviewViewState,
    pub(crate) image_tex_key: String,
    pub(crate) old_tex: Option<TextureHandle>,
    pub(crate) new_tex: Option<TextureHandle>,
    pub(crate) heat_tex: Option<TextureHandle>,
}

impl Default for DiffViewState {
    fn default() -> Self {
        Self {
            split_text_diff: true,
            active_hunk: 0,
            scroll_to_hunk: None,
            allow_hunk_merge: false,
            image_mode: ImageDiffMode::Swipe,
            swipe_ratio: 0.5,
            onion_alpha: 0.5,
            csv_changed_only: false,
            doc_state: PreviewViewState::default(),
            image_tex_key: String::new(),
            old_tex: None,
            new_tex: None,
            heat_tex: None,
        }
    }
}

/// Action emitted by [`show_file_preview`] back to the host application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffUiAction {
    ApplyHunk { hunk_index: usize, left_to_right: bool },
    ForceTextPreview(String),
}

/// One-call multi-format router rendering any [`FilePreview`] variant inside `ui`.
pub fn show_file_preview(ui: &mut Ui, preview: &FilePreview, state: &mut DiffViewState, palette: &CraftPalette) -> Option<DiffUiAction> {
    match preview {
        FilePreview::Text { path, model } => {
            let opts = TextDiffViewOptions { allow_merge: state.allow_hunk_merge, show_toolbar: true };
            show_text_diff(ui, path, model, state, &opts, palette)
        }
        FilePreview::Image { path, model } => {
            show_image_diff(ui, path, model, state, palette);
            None
        }
        FilePreview::Csv { path, model } => {
            show_csv_diff(ui, path, model, state, palette);
            None
        }
        FilePreview::Document { path, model } => {
            let theme = preview_theme_from_suite(palette);
            let labels = PreviewLabels::default();
            show_document_content(ui, path, &model.content, &mut state.doc_state, &theme, &labels);
            None
        }
        FilePreview::Binary { path, extension, old_size, new_size, magic_hex, asset_kind } => {
            let spec = BinaryViewSpec { path, extension, old_size: *old_size, new_size: *new_size, magic_hex, asset_kind, allow_force_text: true };
            show_binary_diff(ui, &spec, palette)
        }
    }
}

/// Debounced cursor-hover Quick Look controller (triggers preview load only after hovering steadily).
pub struct HoverPreviewController {
    delay: Duration,
    pending_key: Option<String>,
    hover_started: Option<Instant>,
    triggered_key: Option<String>,
}

impl Default for HoverPreviewController {
    fn default() -> Self {
        Self::new(Duration::from_millis(260))
    }
}

impl HoverPreviewController {
    #[must_use]
    pub fn new(delay: Duration) -> Self {
        Self { delay, pending_key: None, hover_started: None, triggered_key: None }
    }

    /// Reports that the pointer is currently hovering over `key` during this frame.
    pub fn report_hover(&mut self, key: &str) {
        if self.pending_key.as_deref() != Some(key) {
            self.pending_key = Some(key.to_owned());
            self.hover_started = Some(Instant::now());
        }
    }

    /// Clears hover tracking when pointer leaves all previewable items.
    pub fn clear(&mut self) {
        self.pending_key = None;
        self.hover_started = None;
        self.triggered_key = None;
    }

    /// Returns `Some(key)` once when the user has hovered over `key` longer than `delay`.
    pub fn poll_ready(&mut self) -> Option<String> {
        let key = self.pending_key.as_ref()?;
        if self.triggered_key.as_deref() == Some(key.as_str()) {
            return None;
        }
        let started = self.hover_started?;
        if started.elapsed() >= self.delay {
            let out = key.clone();
            self.triggered_key = Some(out.clone());
            Some(out)
        } else {
            None
        }
    }
}

pub(crate) fn upload_bitmap(ctx: &egui::Context, name: &str, bmp: &RgbaBitmap) -> TextureHandle {
    let img = ColorImage::from_rgba_unmultiplied([bmp.width as usize, bmp.height as usize], &bmp.rgba);
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

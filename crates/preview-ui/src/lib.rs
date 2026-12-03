//! Reusable `egui` read-only document, Markdown, spreadsheet, slide, PDF, and syntax-highlighted
//! code renderer built on [`craft_preview`], [`craft_math`], and [`craft_syntax`].

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod chart_render;
pub mod math_render;
pub mod pdf_render;
pub mod sheet_diff_render;
pub mod slide_diff_render;
pub mod slide_render;
pub mod word_diff_render;
pub mod word_render;

use std::collections::BTreeMap;

use craft_preview::{ChangeCategory, DocumentContent, RgbaBitmap, SpreadsheetSheet, format_bytes};
use craft_syntax::{HighlightRole, LineHighlighter};
use egui::text::LayoutJob;
use egui::{
    Color32, ColorImage, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, TextureHandle, TextureOptions, Ui,
    Vec2,
};

pub use crate::pdf_render::PdfCompareMode;
pub use crate::sheet_diff_render::show_sheet_visual_diff;
pub use crate::slide_diff_render::show_pptx_visual_diff;
pub use crate::word_diff_render::{DiffPaneMeta, show_word_visual_diff, show_word_visual_diff_with_meta};

/// Theme palette tokens supplied by the host Craft application.
#[derive(Clone, Copy, Debug)]
pub struct PreviewTheme {
    pub is_dark: bool,
    pub stage_bg: Color32,
    pub card_bg: Color32,
    pub sidebar_bg: Color32,
    pub code_bg: Color32,
    pub hover_bg: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_sec: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub syn_kw: Color32,
    pub syn_str: Color32,
    pub syn_num: Color32,
    pub syn_fn: Color32,
    pub syn_type: Color32,
    pub syn_cmt: Color32,
    pub log_err: Color32,
    pub log_warn: Color32,
    pub log_info: Color32,
}

/// Optional localized strings for the document viewer chrome.
#[derive(Clone, Copy, Debug)]
pub struct PreviewLabels<'a> {
    pub empty_document: &'a str,
    pub empty_worksheet: &'a str,
    pub truncated_document: &'a str,
    pub truncated_rows_prefix: &'a str,
    pub slide_prefix: &'a str,
    pub showing_pages_prefix: &'a str,
    pub baseline_old: &'a str,
    pub working_new: &'a str,
    pub changes_only: &'a str,
    pub unchanged_blocks: &'a str,
    pub diff_equations: &'a str,
    pub diff_charts: &'a str,
    pub diff_tables: &'a str,
    pub diff_figures: &'a str,
    pub diff_paragraphs: &'a str,
    pub diff_slides: &'a str,
    pub diff_values: &'a str,
    pub diff_formulas: &'a str,
    pub values_mode: &'a str,
    pub formulas_mode: &'a str,
    pub element_changes_title: &'a str,
    pub formula_changes_title: &'a str,
    pub old_formula: &'a str,
    pub new_formula: &'a str,
    pub change_badge_prefix: &'a str,
}

impl Default for PreviewLabels<'static> {
    fn default() -> Self {
        Self {
            empty_document: "Empty document",
            empty_worksheet: "Empty worksheet",
            truncated_document: "Preview truncated for long document",
            truncated_rows_prefix: "Showing first 250 of",
            slide_prefix: "Slide",
            showing_pages_prefix: "Showing first",
            baseline_old: "Baseline (Old)",
            working_new: "Working (New)",
            changes_only: "Changes Only",
            unchanged_blocks: "unchanged blocks",
            diff_equations: "equations",
            diff_charts: "charts",
            diff_tables: "tables",
            diff_figures: "figures",
            diff_paragraphs: "paragraphs",
            diff_slides: "slides",
            diff_values: "values",
            diff_formulas: "formulas",
            values_mode: "Values",
            formulas_mode: "fx Formulas",
            element_changes_title: "Element-Level Semantic Diff",
            formula_changes_title: "Formula Diff Inspector",
            old_formula: "Old Formula",
            new_formula: "New Formula",
            change_badge_prefix: "Change",
        }
    }
}

/// Per-view state for interactive sheet tabs, slide selection, PDF zoom/diff, visual diff navigation, and texture caching.
pub struct PreviewViewState {
    pub active_path: String,
    pub active_sheet: usize,
    pub active_slide: usize,
    pub active_pdf_page: usize,
    pub pdf_zoom: f32,
    pub pdf_compare_mode: PdfCompareMode,
    pub pdf_swipe_ratio: f32,
    pub diff_only_changes: bool,
    pub diff_category_filter: Option<ChangeCategory>,
    pub diff_split_ratio: f32,
    pub sheet_show_formulas: bool,
    pub active_diff_change: usize,
    pub scroll_to_diff_row: Option<usize>,
    pub(crate) pdf_tex_key: String,
    pub(crate) pdf_page_textures: BTreeMap<usize, (TextureHandle, RgbaBitmap)>,
    pub(crate) pdf_base_textures: BTreeMap<usize, (TextureHandle, RgbaBitmap)>,
    pub(crate) pdf_diff_textures: BTreeMap<usize, TextureHandle>,
    embedded_textures: BTreeMap<String, TextureHandle>,
}

impl Default for PreviewViewState {
    fn default() -> Self {
        Self {
            active_path: String::new(),
            active_sheet: 0,
            active_slide: 0,
            active_pdf_page: 0,
            pdf_zoom: 1.0,
            pdf_compare_mode: PdfCompareMode::Working,
            pdf_swipe_ratio: 0.5,
            diff_only_changes: false,
            diff_category_filter: None,
            diff_split_ratio: 0.5,
            sheet_show_formulas: false,
            active_diff_change: 0,
            scroll_to_diff_row: None,
            pdf_tex_key: String::new(),
            pdf_page_textures: BTreeMap::new(),
            pdf_base_textures: BTreeMap::new(),
            pdf_diff_textures: BTreeMap::new(),
            embedded_textures: BTreeMap::new(),
        }
    }
}

impl PreviewViewState {
    pub(crate) fn cached_texture(&mut self, ctx: &egui::Context, key: &str, bmp: &RgbaBitmap) -> TextureHandle {
        if let Some(tex) = self.embedded_textures.get(key) {
            return tex.clone();
        }
        if self.embedded_textures.len() > 96 {
            self.embedded_textures.clear();
        }
        let tex = upload_bitmap(ctx, key, bmp);
        self.embedded_textures.insert(key.to_owned(), tex.clone());
        tex
    }
}

/// Maps a [`HighlightRole`] from `craft-syntax` to a theme color.
#[must_use]
pub const fn color_for_role(role: HighlightRole, theme: &PreviewTheme) -> Color32 {
    match role {
        HighlightRole::Plain | HighlightRole::Operator => theme.text,
        HighlightRole::Comment | HighlightRole::LogDebug => theme.syn_cmt,
        HighlightRole::Keyword | HighlightRole::Heading => theme.syn_kw,
        HighlightRole::String => theme.syn_str,
        HighlightRole::Number => theme.syn_num,
        HighlightRole::Type => theme.syn_type,
        HighlightRole::Function => theme.syn_fn,
        HighlightRole::LogError => theme.log_err,
        HighlightRole::LogWarn => theme.log_warn,
        HighlightRole::LogInfo => theme.log_info,
    }
}

/// Converts one line of code into a syntax-highlighted [`LayoutJob`] via `craft-syntax`.
#[must_use]
pub fn highlight_line_job(text: &str, highlighter: &mut LineHighlighter, font_size: f32, theme: &PreviewTheme) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font = FontId::monospace(font_size);
    let spans = highlighter.highlight_line(text);
    if spans.is_empty() {
        job.append(text, 0.0, TextFormat { font_id: font, color: theme.text, ..Default::default() });
        return job;
    }
    for span in spans {
        if let Some(slice) = text.get(span.start..span.end)
            && !slice.is_empty()
        {
            job.append(slice, 0.0, TextFormat { font_id: font.clone(), color: color_for_role(span.role, theme), ..Default::default() });
        }
    }
    job
}

/// Renders a [`DocumentContent`] (Word, Markdown, Spreadsheet, Presentation, or PDF) into `ui`.
pub fn show_document_content(
    ui: &mut Ui,
    path: &str,
    content: &DocumentContent,
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    if state.active_path != path {
        state.active_path = path.to_owned();
        state.active_sheet = 0;
        state.active_slide = 0;
        state.active_pdf_page = 0;
        state.pdf_zoom = 1.0;
        state.pdf_compare_mode = PdfCompareMode::Working;
        state.diff_category_filter = None;
        state.diff_split_ratio = 0.5;
        state.sheet_show_formulas = false;
        state.active_diff_change = 0;
        state.embedded_textures.clear();
    }

    Frame::new().fill(theme.stage_bg).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        match content {
            DocumentContent::Word { title, blocks, truncated, .. } => {
                word_render::show_word_reader(ui, title.as_deref(), blocks, *truncated, state, theme, labels);
            }
            DocumentContent::Spreadsheet { sheets } => {
                show_spreadsheet_reader(ui, sheets, &mut state.active_sheet, theme, labels);
            }
            DocumentContent::Presentation { title, slides, total_slides, truncated } => {
                slide_render::show_presentation_reader(ui, title.as_deref(), slides, *total_slides, *truncated, state, theme, labels);
            }
            DocumentContent::Pdf { page_count, rendered_pages, raw_pdf, baseline_pages, baseline_raw_pdf } => {
                pdf_render::show_pdf_reader(
                    ui,
                    path,
                    *page_count,
                    rendered_pages,
                    raw_pdf.as_ref(),
                    baseline_pages,
                    baseline_raw_pdf.as_ref(),
                    state,
                    theme,
                    labels,
                );
            }
        }
    });
}

fn show_spreadsheet_reader(ui: &mut Ui, sheets: &[SpreadsheetSheet], active_sheet: &mut usize, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    if sheets.is_empty() {
        return;
    }
    if *active_sheet >= sheets.len() {
        *active_sheet = 0;
    }

    Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            for (idx, sheet) in sheets.iter().enumerate() {
                let selected = idx == *active_sheet;
                let fg = if selected { theme.text } else { theme.text_muted };
                let g = ui.painter().layout_no_wrap(sheet.name.clone(), FontId::proportional(11.5), fg);
                let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 20.0, 24.0), Sense::click());
                let p = ui.painter();
                if selected {
                    p.rect_filled(r, CornerRadius::same(6), theme.card_bg);
                    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_filled(r, CornerRadius::same(6), theme.hover_bg);
                }
                p.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, fg);
                if resp.clicked() {
                    *active_sheet = idx;
                }
            }
        });
    });
    let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(div_r, 0.0, theme.divider);

    let sheet = &sheets[*active_sheet];
    Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
        if sheet.rows.is_empty() {
            ui.label(RichText::new(labels.empty_worksheet).size(12.5).color(theme.text_muted));
            return;
        }
        egui::ScrollArea::both().id_salt(("craft_xlsx_grid", *active_sheet)).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().fill(theme.card_bg).stroke(Stroke::new(1.0, theme.border)).corner_radius(CornerRadius::same(8)).show(ui, |ui| {
                egui::Grid::new(("craft_xlsx_tbl", *active_sheet)).striped(true).spacing(Vec2::new(10.0, 4.0)).show(ui, |ui| {
                    ui.label(RichText::new("#").size(11.0).monospace().color(theme.text_muted));
                    for c in 0..sheet.total_cols {
                        let col_ch = char::from_u32(u32::from(b'A') + (c as u32 % 26)).unwrap_or('?');
                        ui.label(RichText::new(col_ch.to_string()).size(11.0).strong().monospace().color(theme.text_muted));
                    }
                    ui.end_row();

                    for (r_idx, row) in sheet.rows.iter().enumerate() {
                        ui.label(RichText::new((r_idx + 1).to_string()).size(11.0).monospace().color(theme.text_muted));
                        for cell in row {
                            let mut rt = RichText::new(cell).size(12.0).monospace().color(theme.text);
                            if r_idx == 0 {
                                rt = rt.strong();
                            }
                            ui.label(rt);
                        }
                        ui.end_row();
                    }
                });
            });
            if sheet.truncated {
                ui.add_space(8.0);
                ui.label(RichText::new(format!("{} {}", labels.truncated_rows_prefix, sheet.total_rows)).size(11.0).color(theme.text_muted));
            }
        });
    });
}

pub(crate) fn nav_chip(ui: &mut Ui, label: &str, theme: &PreviewTheme) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(28.0, 24.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), if resp.hovered() { theme.hover_bg } else { theme.card_bg });
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let g = p.layout_no_wrap(label.to_owned(), FontId::proportional(11.5), theme.text);
    p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, theme.text);
    resp.clicked()
}

/// FigCraft v4 unified segmented stepper pill (`‹ | 1 / 4 | ›`). Returns `-1` (prev), `+1` (next), or `0`.
pub(crate) fn segmented_stepper(ui: &mut Ui, current_1based: usize, total: usize, theme: &PreviewTheme) -> i32 {
    let label = format!("{current_1based} / {total}");
    let g = ui.painter().layout_no_wrap(label, FontId::monospace(11.0), theme.text);
    let mid_w = (g.size().x + 16.0).max(40.0);
    let btn_w = 24.0;
    let total_w = btn_w * 2.0 + mid_w;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::click());
    let p = ui.painter();

    let left_r = Rect::from_min_size(r.min, Vec2::new(btn_w, 24.0));
    let mid_r = Rect::from_min_size(Pos2::new(r.min.x + btn_w, r.min.y), Vec2::new(mid_w, 24.0));
    let right_r = Rect::from_min_size(Pos2::new(mid_r.max.x, r.min.y), Vec2::new(btn_w, 24.0));

    p.rect_filled(r, CornerRadius::same(6), theme.card_bg);
    if let Some(pos) = resp.hover_pos() {
        if left_r.contains(pos) {
            p.rect_filled(left_r, CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, theme.hover_bg);
        } else if right_r.contains(pos) {
            p.rect_filled(right_r, CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 }, theme.hover_bg);
        }
    }
    p.line_segment([Pos2::new(left_r.max.x, r.min.y + 3.0), Pos2::new(left_r.max.x, r.max.y - 3.0)], Stroke::new(1.0, theme.divider));
    p.line_segment([Pos2::new(right_r.min.x, r.min.y + 3.0), Pos2::new(right_r.min.x, r.max.y - 3.0)], Stroke::new(1.0, theme.divider));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);

    let lg = p.layout_no_wrap("‹".to_owned(), FontId::proportional(14.0), theme.text_sec);
    p.galley(Pos2::new((left_r.center().x - lg.size().x * 0.5).round(), (left_r.center().y - lg.size().y * 0.5 - 1.0).round()), lg, theme.text_sec);
    p.galley(Pos2::new((mid_r.center().x - g.size().x * 0.5).round(), (mid_r.center().y - g.size().y * 0.5).round()), g, theme.text);
    let rg = p.layout_no_wrap("›".to_owned(), FontId::proportional(14.0), theme.text_sec);
    p.galley(Pos2::new((right_r.center().x - rg.size().x * 0.5).round(), (right_r.center().y - rg.size().y * 0.5 - 1.0).round()), rg, theme.text_sec);

    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if left_r.contains(pos) {
            return -1;
        }
        if right_r.contains(pos) {
            return 1;
        }
    }
    0
}

/// Formats Baseline & Working pane right-aligned file size metadata with signed delta (e.g. `7.8 KB` vs `8.9 KB (+1.1 KB)`).
pub(crate) fn format_pane_size_meta(old_size: Option<u64>, new_size: Option<u64>) -> (String, String, Option<i64>) {
    let left = old_size.map(format_bytes).unwrap_or_default();
    let delta = match (old_size, new_size) {
        (Some(o), Some(n)) => Some(n as i64 - o as i64),
        _ => None,
    };
    let right = match (new_size, delta) {
        (Some(n), Some(d)) if d > 0 => format!("{} (+{})", format_bytes(n), format_bytes(d as u64)),
        (Some(n), Some(d)) if d < 0 => format!("{} (−{})", format_bytes(n), format_bytes(d.unsigned_abs())),
        (Some(n), _) => format_bytes(n),
        (None, _) => String::new(),
    };
    (left, right, delta)
}

pub(crate) fn upload_bitmap(ctx: &egui::Context, name: &str, bmp: &RgbaBitmap) -> TextureHandle {
    let img = ColorImage::from_rgba_unmultiplied([bmp.width as usize, bmp.height as usize], &bmp.rgba);
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

//! Reusable `egui` read-only document, Markdown, spreadsheet, slide, PDF, and syntax-highlighted
//! code renderer built on [`craft_preview`] and [`craft_syntax`].

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use craft_preview::{DocumentContent, PdfPagePreview, PresentationSlide, RgbaBitmap, RichSpan, SpreadsheetSheet, WordBlock};
use craft_syntax::{HighlightRole, LineHighlighter};
use egui::text::LayoutJob;
use egui::{
    Color32, ColorImage, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, TextureHandle, TextureOptions, Ui,
    Vec2,
};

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
        }
    }
}

/// Per-view state for interactive sheet tabs and PDF page navigation.
#[derive(Default)]
pub struct PreviewViewState {
    pub active_path: String,
    pub active_sheet: usize,
    pub active_pdf_page: usize,
    pdf_tex_key: String,
    pdf_textures: Vec<TextureHandle>,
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
        state.active_pdf_page = 0;
    }

    Frame::new().fill(theme.stage_bg).inner_margin(Margin::same(0)).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        match content {
            DocumentContent::Word { title, blocks, truncated, .. } => {
                show_word_reader(ui, title.as_deref(), blocks, *truncated, theme, labels);
            }
            DocumentContent::Spreadsheet { sheets } => {
                show_spreadsheet_reader(ui, sheets, &mut state.active_sheet, theme, labels);
            }
            DocumentContent::Presentation { title, slides, total_slides, truncated } => {
                show_presentation_reader(ui, title.as_deref(), slides, *total_slides, *truncated, theme, labels);
            }
            DocumentContent::Pdf { page_count, rendered_pages } => {
                show_pdf_reader(ui, path, *page_count, rendered_pages, state, theme, labels);
            }
        }
    });
}

fn show_word_reader(ui: &mut Ui, title: Option<&str>, blocks: &[WordBlock], truncated: bool, theme: &PreviewTheme, labels: &PreviewLabels<'_>) {
    egui::ScrollArea::vertical().id_salt("craft_doc_reader_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let paper_w = (avail_w - 48.0).clamp(380.0, 780.0);
        let side_pad = ((avail_w - paper_w) * 0.5).max(16.0);
        let inner_w = (paper_w - 72.0).max(280.0);

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(side_pad);
            Frame::new()
                .fill(theme.card_bg)
                .stroke(Stroke::new(1.0, theme.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(36, 32))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 10.0;

                        if let Some(t) = title {
                            ui.label(RichText::new(t).size(20.0).strong().color(theme.text));
                            ui.add_space(2.0);
                            let (dr, _) = ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
                            ui.painter().rect_filled(dr, 0.0, theme.divider);
                            ui.add_space(4.0);
                        }

                        if blocks.is_empty() {
                            ui.label(RichText::new(labels.empty_document).size(13.0).color(theme.text_muted));
                        }

                        for (idx, block) in blocks.iter().enumerate() {
                            show_word_block(ui, idx, block, inner_w, theme);
                        }

                        if truncated {
                            ui.add_space(10.0);
                            ui.label(RichText::new(labels.truncated_document).size(11.5).color(theme.text_muted));
                        }
                    });
                });
        });
        ui.add_space(28.0);
    });
}

fn show_word_block(ui: &mut Ui, idx: usize, block: &WordBlock, inner_w: f32, theme: &PreviewTheme) {
    match block {
        WordBlock::Heading { level, text } => {
            if idx > 0 {
                ui.add_space(6.0);
            }
            let sz = match level {
                1 => 18.0,
                2 => 15.0,
                _ => 13.5,
            };
            ui.label(RichText::new(text).size(sz).strong().color(theme.text));
        }
        WordBlock::Paragraph { text, spans, bullet, indent_level } => {
            let job = build_rich_paragraph_job(text, spans, theme);
            if *bullet {
                ui.horizontal_top(|ui| {
                    ui.add_space(10.0 + f32::from(*indent_level) * 14.0);
                    ui.label(RichText::new("•").size(13.0).color(theme.text_muted));
                    ui.label(job);
                });
            } else {
                ui.label(job);
            }
        }
        WordBlock::Quote { text } => {
            Frame::new().fill(theme.sidebar_bg).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width((inner_w - 24.0).max(160.0));
                let r = ui.max_rect();
                ui.painter().rect_filled(Rect::from_min_size(r.min, Vec2::new(3.0, r.height().max(18.0))), CornerRadius::same(2), theme.accent);
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(text).size(12.5).italics().color(theme.text_sec));
                });
            });
        }
        WordBlock::CodeBlock { text } => {
            Frame::new()
                .fill(theme.code_bg)
                .stroke(Stroke::new(1.0, theme.divider))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width((inner_w - 28.0).max(160.0));
                    ui.label(RichText::new(text).size(12.0).monospace().color(theme.text));
                });
        }
        WordBlock::Rule => {
            ui.add_space(4.0);
            let (dr, _) = ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
            ui.painter().rect_filled(dr, 0.0, theme.divider);
            ui.add_space(4.0);
        }
        WordBlock::Table { rows } => {
            ui.add_space(4.0);
            show_document_table(ui, idx, rows, theme);
            ui.add_space(4.0);
        }
    }
}

fn build_rich_paragraph_job(plain: &str, spans: &[RichSpan], theme: &PreviewTheme) -> LayoutJob {
    let mut job = LayoutJob::default();
    if spans.is_empty() {
        job.append(plain, 0.0, TextFormat { font_id: FontId::proportional(13.0), color: theme.text, ..Default::default() });
        return job;
    }
    for sp in spans {
        let mut fmt = TextFormat {
            font_id: if sp.code { FontId::monospace(12.0) } else { FontId::proportional(13.0) },
            color: if sp.code { theme.syn_kw } else { theme.text },
            italics: sp.italic,
            strikethrough: if sp.strike { Stroke::new(1.0, theme.text_muted) } else { Stroke::NONE },
            background: if sp.code { theme.code_bg } else { Color32::TRANSPARENT },
            ..Default::default()
        };
        if sp.bold {
            fmt.color = theme.text;
        }
        job.append(&sp.text, 0.0, fmt);
    }
    job
}

fn show_document_table(ui: &mut Ui, table_idx: usize, rows: &[Vec<String>], theme: &PreviewTheme) {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return;
    }
    Frame::new()
        .fill(theme.sidebar_bg)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(("craft_doc_tbl", table_idx)).show(ui, |ui| {
                egui::Grid::new(("craft_doc_tbl_grid", table_idx)).striped(true).spacing(Vec2::new(12.0, 6.0)).show(ui, |ui| {
                    for (r_idx, row) in rows.iter().enumerate() {
                        for c_idx in 0..col_count {
                            let val = row.get(c_idx).map_or("", String::as_str);
                            let mut rt = RichText::new(val).size(12.0).color(if r_idx == 0 { theme.text } else { theme.text_sec });
                            if r_idx == 0 {
                                rt = rt.strong();
                            }
                            Frame::new().inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                                ui.label(rt);
                            });
                        }
                        ui.end_row();
                    }
                });
            });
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

fn show_presentation_reader(
    ui: &mut Ui,
    title: Option<&str>,
    slides: &[PresentationSlide],
    total_slides: usize,
    truncated: bool,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    egui::ScrollArea::vertical().id_salt("craft_pptx_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let card_w = (avail_w - 48.0).clamp(380.0, 780.0);
        let side_pad = ((avail_w - card_w) * 0.5).max(16.0);

        ui.add_space(18.0);
        if let Some(t) = title {
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.label(RichText::new(t).size(17.0).strong().color(theme.text));
            });
            ui.add_space(10.0);
        }

        for slide in slides {
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                Frame::new()
                    .fill(theme.card_bg)
                    .stroke(Stroke::new(1.0, theme.border))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(24, 18))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width((card_w - 48.0).max(280.0));
                            ui.spacing_mut().item_spacing.y = 6.0;

                            ui.label(
                                RichText::new(format!("{} {} / {total_slides}", labels.slide_prefix, slide.index))
                                    .size(11.0)
                                    .monospace()
                                    .color(theme.text_muted),
                            );
                            if !slide.title.is_empty() {
                                ui.label(RichText::new(&slide.title).size(16.0).strong().color(theme.text));
                            }
                            for p in &slide.paragraphs {
                                ui.label(RichText::new(p).size(12.5).color(theme.text_sec));
                            }
                            for (ti, tbl) in slide.tables.iter().enumerate() {
                                show_document_table(ui, slide.index * 100 + ti, tbl, theme);
                            }
                            if !slide.notes.is_empty() {
                                ui.add_space(4.0);
                                Frame::new().fill(theme.sidebar_bg).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(10, 6)).show(
                                    ui,
                                    |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(RichText::new(&slide.notes).size(11.5).color(theme.text_muted));
                                    },
                                );
                            }
                        });
                    });
            });
            ui.add_space(12.0);
        }

        if truncated {
            ui.horizontal(|ui| {
                ui.add_space(side_pad);
                ui.label(RichText::new(labels.truncated_document).size(11.5).color(theme.text_muted));
            });
        }
        ui.add_space(24.0);
    });
}

fn show_pdf_reader(
    ui: &mut Ui,
    path: &str,
    page_count: usize,
    rendered_pages: &[PdfPagePreview],
    state: &mut PreviewViewState,
    theme: &PreviewTheme,
    labels: &PreviewLabels<'_>,
) {
    let key = format!("pdf:{path}:{page_count}:{}", rendered_pages.len());
    if state.pdf_tex_key != key {
        state.pdf_tex_key = key;
        state.pdf_textures = rendered_pages.iter().map(|p| upload_bitmap(ui.ctx(), &format!("craft_pdf_p_{}", p.page_index), &p.bitmap)).collect();
    }

    if state.pdf_textures.is_empty() {
        return;
    }
    if state.active_pdf_page >= state.pdf_textures.len() {
        state.active_pdf_page = 0;
    }

    if state.pdf_textures.len() > 1 {
        Frame::new().fill(theme.sidebar_bg).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if nav_chip(ui, "<", theme) && state.active_pdf_page > 0 {
                    state.active_pdf_page -= 1;
                }
                ui.label(RichText::new(format!("{} / {page_count}", state.active_pdf_page + 1)).size(11.5).monospace().color(theme.text));
                if nav_chip(ui, ">", theme) && state.active_pdf_page + 1 < state.pdf_textures.len() {
                    state.active_pdf_page += 1;
                }
                if page_count > state.pdf_textures.len() {
                    ui.label(
                        RichText::new(format!("{} {}", labels.showing_pages_prefix, state.pdf_textures.len())).size(11.0).color(theme.text_muted),
                    );
                }
            });
        });
        let (div_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(div_r, 0.0, theme.divider);
    }

    let tex = &state.pdf_textures[state.active_pdf_page];
    egui::ScrollArea::both().id_salt("craft_pdf_scroll").auto_shrink([false, false]).show(ui, |ui| {
        let avail_w = ui.available_width();
        let tex_sz = tex.size_vec2();
        let target_w = (avail_w - 56.0).clamp(320.0, 920.0);
        let scale = (target_w / tex_sz.x.max(1.0)).min(1.5);
        let draw_sz = tex_sz * scale;
        let pad_x = ((avail_w - draw_sz.x) * 0.5).max(16.0);

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.add_space(pad_x);
            let (r, _) = ui.allocate_exact_size(draw_sz, Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(4), Color32::WHITE);
            p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            p.rect_stroke(r, CornerRadius::same(4), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
        });
        ui.add_space(28.0);
    });
}

fn nav_chip(ui: &mut Ui, label: &str, theme: &PreviewTheme) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(28.0, 24.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), if resp.hovered() { theme.hover_bg } else { theme.card_bg });
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, theme.border), egui::StrokeKind::Inside);
    let g = p.layout_no_wrap(label.to_owned(), FontId::proportional(11.5), theme.text);
    p.galley(Pos2::new((r.center().x - g.size().x * 0.5).round(), (r.center().y - g.size().y * 0.5).round()), g, theme.text);
    resp.clicked()
}

fn upload_bitmap(ctx: &egui::Context, name: &str, bmp: &RgbaBitmap) -> TextureHandle {
    let img = ColorImage::from_rgba_unmultiplied([bmp.width as usize, bmp.height as usize], &bmp.rgba);
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

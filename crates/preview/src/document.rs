//! Pure-Rust read-only Office, Markdown, and PDF document preview powered by official ArtCraft crates:
//! - Word (`.docx`, `.docm`, `.dotx`, `.dotm`) via `craft-docx` + `craft-wordmodel` + `craft-math` + `craft-metafile`
//! - Legacy Word 97–2003 (`.doc`) via `craft-doc-binary` + `craft-wordmodel`
//! - Rich Text Format (`.rtf`) via `craft-rtf`
//! - Markdown (`.md`, `.markdown`, `.mdown`, `.mkd`) via official `craft-markdown` + `craft-flow` + `craft-math` (LaTeX)
//! - Spreadsheets (`.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods`) via `craft-xlsx`, `craft-xls`, and `craft-ods`
//! - Presentations (`.pptx`, `.potx`, `.ppsx`) via `craft-pptx` + `craft-drawingml`
//! - PDF (`.pdf`) via `craft-pdf` (bounded eager pages + on-demand lazy page rasterizer + baseline visual diff)

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use craft_math::math::MNode;

use crate::doc_diff::{WordVisualDiff, compute_word_visual_diff};
use crate::image_diff::RgbaBitmap;
use crate::office_diff::{PptxVisualDiff, SheetVisualDiff, compute_pptx_visual_diff, compute_sheet_visual_diff};
use crate::pptx_extract::parse_pptx_rich;
use crate::rich_doc::{ChartModel, RichInline, RichSpan, RichTable, SlideElement, TextAlign, VectorGraphic};
use crate::text_diff::{TextDiffModel, compute_text_diff_with_meta, decode_text_bytes};
use crate::word_extract::{extract_wordmodel_rich, parse_markdown_math_inlines, rich_table_from_plain_rows};

/// Maximum document byte size parsed eagerly into the preview inspector (64 MiB).
pub const MAX_DOCUMENT_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_WORD_BLOCKS: usize = 600;
pub(crate) const MAX_TABLE_ROWS: usize = 120;
pub(crate) const MAX_TABLE_COLS: usize = 24;
const MAX_SHEET_ROWS: usize = 250;
const MAX_SHEET_COLS: usize = 26;
pub(crate) const MAX_PPTX_SLIDES: usize = 80;
const INITIAL_PDF_PAGES: usize = 6;
const MAX_PDF_TOTAL_PIXELS: u64 = 18_000_000;
const TARGET_PDF_WIDTH_PX: f32 = 1200.0;

/// Supported read-only document formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    Word,
    Markdown,
    Spreadsheet,
    Presentation,
    Pdf,
}

impl DocumentKind {
    /// Classifies a repository path by extension.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = Path::new(path).extension().and_then(|e| e.to_str())?.to_ascii_lowercase();
        match ext.as_str() {
            "docx" | "docm" | "dotx" | "dotm" | "doc" | "rtf" => Some(Self::Word),
            "md" | "markdown" | "mdown" | "mkd" => Some(Self::Markdown),
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Some(Self::Spreadsheet),
            "pptx" | "potx" | "ppsx" => Some(Self::Presentation),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Word => "DOCX",
            Self::Markdown => "MD",
            Self::Spreadsheet => "XLSX",
            Self::Presentation => "PPTX",
            Self::Pdf => "PDF",
        }
    }

    /// Returns the exact uppercase format badge for a repository path (e.g. `DOC`, `RTF`, `XLS`, `ODS`).
    #[must_use]
    pub fn badge_for_path(path: &str) -> &'static str {
        let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
        match ext.to_ascii_lowercase().as_str() {
            "doc" => "DOC",
            "rtf" => "RTF",
            "md" | "markdown" | "mdown" | "mkd" => "MD",
            "xls" => "XLS",
            "ods" => "ODS",
            "xlsx" | "xlsm" | "xlsb" => "XLSX",
            "pptx" | "potx" | "ppsx" => "PPTX",
            "pdf" => "PDF",
            _ => "DOCX",
        }
    }
}

/// Returns `true` when `path` can be previewed as a read-only document via `craft-libs`.
#[must_use]
pub fn is_document_path(path: &str) -> bool {
    DocumentKind::from_path(path).is_some()
}

/// A structural block inside a Word or Markdown document preview.
#[derive(Clone, Debug)]
pub enum WordBlock {
    Heading {
        level: u8,
        text: String,
        align: TextAlign,
    },
    Paragraph {
        text: String,
        spans: Vec<RichSpan>,
        inlines: Vec<RichInline>,
        align: TextAlign,
        bullet: bool,
        indent_level: u8,
    },
    /// Standalone display-mode 2D mathematical equation (Word OMML or Markdown `$$...$$`).
    Equation {
        nodes: Vec<MNode>,
        linear: String,
        number: Option<String>,
    },
    /// Standalone embedded figure or MathType 7 OLE equation preview.
    Image {
        bitmap: RgbaBitmap,
        width_pt: f32,
        height_pt: f32,
        alt: String,
        caption: Option<String>,
        is_ole_math: bool,
    },
    /// Embedded OOXML vector chart (`ChartSpec`).
    Chart(ChartModel),
    /// Embedded neutral vector graphic (SmartArt / complex chart fallback).
    Graphic(VectorGraphic),
    Quote {
        text: String,
    },
    CodeBlock {
        text: String,
    },
    Rule,
    Table {
        rows: Vec<Vec<String>>,
        rich: Option<RichTable>,
    },
    Footnote {
        label: String,
        text: String,
    },
}

/// One worksheet preview grid inside a spreadsheet workbook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpreadsheetSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    /// Parallel dense grid of cell formulas (e.g. `=AVERAGE(RawData!B2:B20)`), empty when a cell has no formula.
    pub formulas: Vec<Vec<String>>,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated: bool,
}

/// One slide inside a presentation deck, carrying both positioned 16:9 canvas elements and outline text.
#[derive(Clone, Debug)]
pub struct PresentationSlide {
    pub index: usize,
    pub title: String,
    pub paragraphs: Vec<String>,
    pub tables: Vec<Vec<Vec<String>>>,
    pub notes: String,
    pub width_pt: f32,
    pub height_pt: f32,
    pub background: Option<[u8; 3]>,
    pub elements: Vec<SlideElement>,
}

/// One rasterized PDF page.
#[derive(Clone, Debug)]
pub struct PdfPagePreview {
    pub page_index: usize,
    pub bitmap: RgbaBitmap,
}

/// Format-specific parsed content for read-only rendering.
#[derive(Clone, Debug)]
pub enum DocumentContent {
    Word {
        title: Option<String>,
        blocks: Vec<WordBlock>,
        word_count: usize,
        paragraph_count: usize,
        table_count: usize,
        truncated: bool,
    },
    Spreadsheet {
        sheets: Vec<SpreadsheetSheet>,
    },
    Presentation {
        title: Option<String>,
        slides: Vec<PresentationSlide>,
        total_slides: usize,
        truncated: bool,
    },
    Pdf {
        page_count: usize,
        rendered_pages: Vec<PdfPagePreview>,
        /// Raw PDF bytes retained (when <= 32 MiB) so viewers can rasterize additional pages on demand.
        raw_pdf: Option<Arc<Vec<u8>>>,
        /// Optional baseline PDF pages when both `old_file` and `new_file` exist (enables PDF Visual Diff).
        baseline_pages: Vec<PdfPagePreview>,
        baseline_raw_pdf: Option<Arc<Vec<u8>>>,
    },
}

/// Headless read-only document preview payload with optional extracted/source text diff and
/// synchronized visual structural diff against baseline.
#[derive(Clone, Debug)]
pub struct DocumentModel {
    pub kind: DocumentKind,
    pub format_badge: &'static str,
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
    pub encoding_label: &'static str,
    pub content: DocumentContent,
    pub plain_text: String,
    pub text_diff: Option<TextDiffModel>,
    pub word_visual_diff: Option<Box<WordVisualDiff>>,
    pub pptx_visual_diff: Option<Box<PptxVisualDiff>>,
    pub sheet_visual_diff: Option<Box<SheetVisualDiff>>,
}

#[derive(Default)]
struct ComputedDocDiffs {
    text_diff: Option<TextDiffModel>,
    word_visual_diff: Option<WordVisualDiff>,
    pptx_visual_diff: Option<PptxVisualDiff>,
    sheet_visual_diff: Option<SheetVisualDiff>,
}

/// Attempts to parse `new_file` (or `old_file` if deleted) into a read-only [`DocumentModel`].
pub fn inspect_document_pair(repo_path: &str, old_file: Option<&Path>, new_file: Option<&Path>) -> Result<DocumentModel, String> {
    let kind = DocumentKind::from_path(repo_path).ok_or_else(|| "unsupported document extension".to_owned())?;
    let format_badge = DocumentKind::badge_for_path(repo_path);
    let old_size = old_file.and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()));
    let new_size = new_file.and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()));

    let target = new_file.or(old_file).ok_or_else(|| "missing document file".to_owned())?;
    let target_size = std::fs::metadata(target).map(|m| m.len()).unwrap_or(0);
    if target_size > MAX_DOCUMENT_PREVIEW_BYTES {
        return Err("document exceeds 64 MiB preview limit".to_owned());
    }

    let target_bytes = std::fs::read(target).map_err(|e| format!("failed to read document: {e}"))?;
    let (mut content, plain_text, encoding_label) = parse_document_for_path(repo_path, kind, &target_bytes)?;

    // For modified PDFs, also attach baseline PDF pages so UI can offer Side-by-Side / Swipe / Pixel Diff!
    if kind == DocumentKind::Pdf
        && let (Some(old_path), Some(_new_path)) = (old_file, new_file)
        && std::fs::metadata(old_path).is_ok_and(|m| m.len() <= MAX_DOCUMENT_PREVIEW_BYTES)
        && let Ok(old_bytes) = std::fs::read(old_path)
        && old_bytes != target_bytes
        && let Ok((DocumentContent::Pdf { rendered_pages: base_pages, raw_pdf: base_raw, .. }, _)) = parse_pdf(&old_bytes)
        && let DocumentContent::Pdf { baseline_pages, baseline_raw_pdf, .. } = &mut content
    {
        *baseline_pages = base_pages;
        *baseline_raw_pdf = base_raw;
    }

    let diffs = compute_optional_doc_diffs(repo_path, kind, old_file, new_file, &content, &plain_text, encoding_label);

    Ok(DocumentModel {
        kind,
        format_badge,
        old_size,
        new_size,
        encoding_label,
        content,
        plain_text,
        text_diff: diffs.text_diff,
        word_visual_diff: diffs.word_visual_diff.map(Box::new),
        pptx_visual_diff: diffs.pptx_visual_diff.map(Box::new),
        sheet_visual_diff: diffs.sheet_visual_diff.map(Box::new),
    })
}

fn compute_optional_doc_diffs(
    repo_path: &str,
    kind: DocumentKind,
    old_file: Option<&Path>,
    new_file: Option<&Path>,
    new_content: &DocumentContent,
    new_plain_text: &str,
    encoding_label: &'static str,
) -> ComputedDocDiffs {
    if kind == DocumentKind::Pdf {
        return ComputedDocDiffs::default();
    }
    if kind == DocumentKind::Markdown {
        let old_text = old_file.and_then(|p| std::fs::read(p).ok()).map(|b| decode_text_bytes(&b).0).unwrap_or_default();
        let new_text = new_file.and_then(|p| std::fs::read(p).ok()).map(|b| decode_text_bytes(&b).0).unwrap_or_default();
        let td = Some(compute_text_diff_with_meta(&old_text, &new_text, encoding_label, "Markdown".to_owned(), false));
        let vd = if old_file.is_some()
            && new_file.is_some()
            && old_text != new_text
            && let DocumentContent::Word { blocks: old_blocks, .. } = parse_markdown_str(&old_text)
            && let DocumentContent::Word { blocks: new_blocks, .. } = new_content
        {
            let computed = compute_word_visual_diff(&old_blocks, new_blocks);
            computed.has_changes().then_some(computed)
        } else {
            None
        };
        return ComputedDocDiffs { text_diff: td, word_visual_diff: vd, ..Default::default() };
    }
    let (Some(old_path), Some(_new_path)) = (old_file, new_file) else {
        return ComputedDocDiffs::default();
    };
    if std::fs::metadata(old_path).ok().is_none_or(|m| m.len() > MAX_DOCUMENT_PREVIEW_BYTES) {
        return ComputedDocDiffs::default();
    }
    let Ok(old_bytes) = std::fs::read(old_path) else {
        return ComputedDocDiffs::default();
    };
    let Ok((old_content, old_plain, _)) = parse_document_for_path(repo_path, kind, &old_bytes) else {
        return ComputedDocDiffs::default();
    };

    let mut out = ComputedDocDiffs::default();
    match (&old_content, new_content) {
        (DocumentContent::Word { blocks: old_blocks, .. }, DocumentContent::Word { blocks: new_blocks, .. }) => {
            let computed = compute_word_visual_diff(old_blocks, new_blocks);
            out.word_visual_diff = computed.has_changes().then_some(computed);
        }
        (DocumentContent::Presentation { slides: old_slides, .. }, DocumentContent::Presentation { slides: new_slides, .. }) => {
            let computed = compute_pptx_visual_diff(old_slides, new_slides);
            out.pptx_visual_diff = computed.has_changes().then_some(computed);
        }
        (DocumentContent::Spreadsheet { sheets: old_sheets }, DocumentContent::Spreadsheet { sheets: new_sheets }) => {
            let computed = compute_sheet_visual_diff(old_sheets, new_sheets);
            out.sheet_visual_diff = computed.has_changes().then_some(computed);
        }
        _ => {}
    }

    if old_plain != new_plain_text {
        out.text_diff = Some(compute_text_diff_with_meta(&old_plain, new_plain_text, "UTF-8", "Plain Text".to_owned(), false));
    }
    out
}

/// Parses raw bytes of a supported document into structured read-only content plus plain text.
pub fn parse_document_bytes(kind: DocumentKind, bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let (content, plain, _) = parse_document_for_path("", kind, bytes)?;
    Ok((content, plain))
}

/// Rasterizes a single page (`0`-indexed) of a PDF on demand for lazy pagination and high-zoom rendering.
pub fn render_pdf_page_on_demand(bytes: &[u8], page_index: usize, target_width_px: f32) -> Result<PdfPagePreview, String> {
    let pdf = craft_pdf::open_slice(bytes, None).map_err(|e| format!("PDF read error: {e}"))?;
    let pages = pdf.pages();
    let page = pages.get(page_index).ok_or_else(|| format!("PDF page {page_index} out of range"))?;
    let cache = craft_pdf::raster::RenderCache::new();
    let settings = Default::default();
    let (pw, ph) = page.render_dimensions();
    let clamped_target = target_width_px.clamp(400.0, 2400.0);
    let scale = if pw.is_finite() && pw > 1.0 && ph.is_finite() && ph > 1.0 { (clamped_target / pw).clamp(0.75, 3.0) } else { 1.5 };
    let opts = craft_pdf::raster::Options { scale: [scale, scale], background: [255, 255, 255, 255], ..Default::default() };
    let raster = craft_pdf::raster::render(page, &cache, &settings, &opts).map_err(|e| format!("PDF raster error: {e}"))?;
    Ok(PdfPagePreview {
        page_index,
        bitmap: RgbaBitmap {
            width: raster.width,
            height: raster.height,
            orig_width: raster.width,
            orig_height: raster.height,
            byte_size: raster.bytes().len() as u64,
            rgba: raster.bytes().to_vec(),
        },
    })
}

fn parse_document_for_path(repo_path: &str, kind: DocumentKind, bytes: &[u8]) -> Result<(DocumentContent, String, &'static str), String> {
    let ext = Path::new(repo_path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match kind {
        DocumentKind::Word => {
            if ext == "rtf" || craft_rtf::is_rtf(bytes) {
                let (c, p) = parse_rtf(bytes)?;
                return Ok((c, p, "RTF"));
            }
            if ext == "doc" || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
                let (c, p) = parse_doc_binary(bytes)?;
                return Ok((c, p, "UTF-8"));
            }
            let (c, p) = parse_docx(bytes)?;
            Ok((c, p, "UTF-8"))
        }
        DocumentKind::Markdown => {
            let (text, enc) = decode_text_bytes(bytes);
            let c = parse_markdown_str(&text);
            Ok((c, text, enc.label()))
        }
        DocumentKind::Spreadsheet => {
            if ext == "xls" || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
                let (c, p) = parse_xls(bytes)?;
                return Ok((c, p, "UTF-8"));
            }
            if ext == "ods" {
                let (c, p) = parse_ods(bytes)?;
                return Ok((c, p, "UTF-8"));
            }
            let (c, p) = parse_xlsx(bytes)?;
            Ok((c, p, "UTF-8"))
        }
        DocumentKind::Presentation => {
            let (c, p) = parse_pptx_rich(bytes)?;
            Ok((c, p, "UTF-8"))
        }
        DocumentKind::Pdf => {
            let (c, p) = parse_pdf(bytes)?;
            Ok((c, p, "Binary"))
        }
    }
}

/// Parses Markdown text into a structured [`DocumentContent::Word`] using official `craft-markdown`,
/// `craft-flow`, and `craft-math` (for inline `$...$` and display `$$...$$` LaTeX equations).
#[must_use]
pub fn parse_markdown_str(text: &str) -> DocumentContent {
    let flow = craft_markdown::parse(text);
    let mut blocks = Vec::new();
    let mut paragraph_count = 0usize;
    let mut table_count = 0usize;
    let mut truncated = false;
    let mut code_accum: Vec<String> = Vec::new();

    let flush_code = |code_accum: &mut Vec<String>, blocks: &mut Vec<WordBlock>| {
        if !code_accum.is_empty() {
            blocks.push(WordBlock::CodeBlock { text: code_accum.join("\n") });
            code_accum.clear();
        }
    };

    for fb in &flow.blocks {
        if blocks.len() >= MAX_WORD_BLOCKS {
            truncated = true;
            break;
        }
        match fb {
            craft_flow::FBlock::Para(p) => {
                if p.kind == craft_flow::Kind::Code {
                    code_accum.push(flow_inlines_plain(&p.inlines));
                    continue;
                }
                flush_code(&mut code_accum, &mut blocks);
                if p.kind == craft_flow::Kind::Rule {
                    blocks.push(WordBlock::Rule);
                    continue;
                }
                let spans = flow_inlines_spans(&p.inlines);
                let plain = flow_inlines_plain(&p.inlines).trim().to_owned();
                if plain.is_empty() {
                    continue;
                }
                paragraph_count += 1;
                push_markdown_para_block(p, plain, spans, &mut blocks);
            }
            craft_flow::FBlock::Table(tbl) => {
                flush_code(&mut code_accum, &mut blocks);
                table_count += 1;
                let rows = extract_flow_table_rows(tbl);
                if !rows.is_empty() {
                    let rich = rich_table_from_plain_rows(&rows);
                    blocks.push(WordBlock::Table { rows, rich: Some(rich) });
                }
            }
        }
    }
    flush_code(&mut code_accum, &mut blocks);

    let word_count = craft_wordmodel::count_words(text);
    DocumentContent::Word { title: None, blocks, word_count, paragraph_count, table_count, truncated }
}

fn push_markdown_para_block(p: &craft_flow::Para, plain: String, spans: Vec<RichSpan>, blocks: &mut Vec<WordBlock>) {
    match p.kind {
        craft_flow::Kind::Title => blocks.push(WordBlock::Heading { level: 1, text: plain, align: TextAlign::Left }),
        craft_flow::Kind::Heading(lvl) => blocks.push(WordBlock::Heading { level: lvl.clamp(1, 3), text: plain, align: TextAlign::Left }),
        craft_flow::Kind::Quote => blocks.push(WordBlock::Quote { text: plain }),
        craft_flow::Kind::Normal | craft_flow::Kind::Code | craft_flow::Kind::Rule => {
            let (display_eq, inlines) = parse_markdown_math_inlines(&spans);
            if let Some((nodes, linear)) = display_eq {
                blocks.push(WordBlock::Equation { nodes, linear, number: None });
            } else {
                let (bullet, indent_level) = p.list.map_or((false, 0), |li| (true, li.level.min(4)));
                blocks.push(WordBlock::Paragraph { text: plain, spans, inlines, align: TextAlign::Left, bullet, indent_level });
            }
        }
    }
}

fn extract_flow_table_rows(tbl: &craft_flow::FTable) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for row in tbl.rows.iter().take(MAX_TABLE_ROWS) {
        let cells: Vec<String> = row
            .iter()
            .take(MAX_TABLE_COLS)
            .map(|c| {
                c.blocks
                    .iter()
                    .filter_map(|b| match b {
                        craft_flow::FBlock::Para(p) => Some(flow_inlines_plain(&p.inlines).trim().to_owned()),
                        craft_flow::FBlock::Table(_) => None,
                    })
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        rows.push(cells);
    }
    rows
}

fn flow_inlines_plain(inlines: &[craft_flow::Inline]) -> String {
    let mut out = String::new();
    for inl in inlines {
        match inl {
            craft_flow::Inline::Text(s, _) => out.push_str(s),
            craft_flow::Inline::Image(img) if !img.alt.is_empty() => out.push_str(&img.alt),
            craft_flow::Inline::Equation { linear, .. } => out.push_str(linear),
            craft_flow::Inline::Field { result, .. } => out.push_str(result),
            craft_flow::Inline::Ruby { base, .. } => out.push_str(base),
            _ => {}
        }
    }
    out
}

fn flow_inlines_spans(inlines: &[craft_flow::Inline]) -> Vec<RichSpan> {
    let mut spans = Vec::new();
    for inl in inlines {
        if let craft_flow::Inline::Text(s, fmt) = inl
            && !s.is_empty()
        {
            spans.push(RichSpan { text: s.clone(), bold: fmt.bold, italic: fmt.italic, code: fmt.code, strike: fmt.strike, ..Default::default() });
        }
    }
    spans
}

fn parse_docx(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let doc = craft_docx::read(bytes).map_err(|e| format!("DOCX read error: {e}"))?;
    Ok(extract_wordmodel_rich(&doc))
}

fn parse_doc_binary(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let doc = craft_doc_binary::read(bytes).map_err(|e| format!("DOC read error: {e}"))?;
    Ok(extract_wordmodel_rich(&doc))
}

fn parse_rtf(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let doc = craft_rtf::read(bytes).map_err(|e| format!("RTF read error: {e}"))?;
    let mut blocks = Vec::new();
    let mut plain_lines = Vec::new();
    let mut paragraph_count = 0usize;
    let mut table_count = 0usize;
    let mut truncated = false;

    for block in &doc.blocks {
        if blocks.len() >= MAX_WORD_BLOCKS {
            truncated = true;
            break;
        }
        match block {
            craft_rtf::Block::Para(para) => {
                let text = clean_rtf_text(&para.text());
                if text.is_empty() {
                    continue;
                }
                paragraph_count += 1;
                plain_lines.push(text.clone());
                if let Some(level) = para.outline_level
                    && level < 3
                {
                    blocks.push(WordBlock::Heading { level: level.saturating_add(1), text, align: TextAlign::Left });
                } else {
                    let spans: Vec<RichSpan> = para
                        .runs
                        .iter()
                        .filter(|r| !r.text.is_empty())
                        .map(|r| RichSpan {
                            text: r.text.clone(),
                            bold: r.fmt.bold,
                            italic: r.fmt.italic,
                            strike: r.fmt.strike,
                            ..Default::default()
                        })
                        .collect();
                    let inlines = spans.iter().cloned().map(RichInline::Text).collect();
                    blocks.push(WordBlock::Paragraph { text, spans, inlines, align: TextAlign::Left, bullet: false, indent_level: 0 });
                }
            }
            craft_rtf::Block::Table(table) => {
                table_count += 1;
                let rows: Vec<Vec<String>> = table
                    .rows
                    .iter()
                    .take(MAX_TABLE_ROWS)
                    .map(|row| {
                        row.iter()
                            .take(MAX_TABLE_COLS)
                            .map(|cell| cell.paras.iter().map(|p| clean_rtf_text(&p.text())).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "))
                            .collect()
                    })
                    .collect();
                for row in &rows {
                    plain_lines.push(row.join("\t"));
                }
                if !rows.is_empty() {
                    let rich = rich_table_from_plain_rows(&rows);
                    blocks.push(WordBlock::Table { rows, rich: Some(rich) });
                }
            }
        }
    }

    let plain_text = plain_lines.join("\n");
    let word_count = craft_wordmodel::count_words(&plain_text);
    Ok((DocumentContent::Word { title: None, blocks, word_count, paragraph_count, table_count, truncated }, plain_text))
}

fn clean_rtf_text(raw: &str) -> String {
    raw.replace(['\u{000C}', '\u{000E}', '\u{FFFC}'], "").trim().to_owned()
}

fn parse_xlsx(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let mut pkg = craft_xlsx::Package::open(bytes, &craft_xlsx::Limits::default()).map_err(|e| format!("XLSX read error: {e}"))?;
    let workbook = pkg.workbook().map_err(|e| format!("XLSX workbook error: {e}"))?;
    let strings = pkg.shared_strings().unwrap_or_default();

    let mut sheets = Vec::new();
    let mut plain_parts = Vec::new();

    for entry in &workbook.sheets {
        if entry.kind != craft_xlsx::SheetKind::Worksheet {
            continue;
        }
        let sheet = read_xlsx_sheet(&mut pkg, entry, &strings, workbook.date_1904);
        plain_parts.push(format!("# {}", sheet.name));
        for row in &sheet.rows {
            plain_parts.push(row.join("\t"));
        }
        sheets.push(sheet);
    }

    if sheets.is_empty() {
        return Err("workbook contains no readable worksheets".to_owned());
    }

    Ok((DocumentContent::Spreadsheet { sheets }, plain_parts.join("\n")))
}

fn read_xlsx_sheet(
    pkg: &mut craft_xlsx::Package<'_>,
    entry: &craft_xlsx::SheetEntry,
    strings: &[craft_xlsx::StringItem],
    date_1904: bool,
) -> SpreadsheetSheet {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut formulas: Vec<Vec<String>> = Vec::new();
    let mut max_col = 0usize;
    let mut total_rows = 0usize;
    let mut truncated = false;

    let _ = pkg.sheet(entry, |row| {
        total_rows += 1;
        if rows.len() >= MAX_SHEET_ROWS {
            truncated = true;
            return Ok(());
        }
        let mut dense = Vec::new();
        let mut dense_f = Vec::new();
        for cell in &row.cells {
            let col = cell.at.col as usize;
            if col >= MAX_SHEET_COLS {
                truncated = true;
                continue;
            }
            let val = format_sheet_value(&cell.value.resolve(strings, date_1904));
            let f_text = cell.formula.as_ref().map(|f| normalize_formula_text(&f.text)).unwrap_or_default();
            if !val.is_empty() || !f_text.is_empty() {
                if dense.len() <= col {
                    dense.resize(col + 1, String::new());
                }
                if dense_f.len() <= col {
                    dense_f.resize(col + 1, String::new());
                }
                if let Some(slot) = dense.get_mut(col) {
                    *slot = val;
                }
                if let Some(slot) = dense_f.get_mut(col) {
                    *slot = f_text;
                }
                max_col = max_col.max(col + 1);
            }
        }
        if !dense.is_empty() || !dense_f.is_empty() {
            rows.push(dense);
            formulas.push(dense_f);
        }
        Ok(())
    });

    for r in &mut rows {
        if r.len() < max_col {
            r.resize(max_col, String::new());
        }
    }
    for f in &mut formulas {
        if f.len() < max_col {
            f.resize(max_col, String::new());
        }
    }

    SpreadsheetSheet { name: entry.name.clone(), rows, formulas, total_rows, total_cols: max_col, truncated }
}

fn normalize_formula_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with('=') {
        trimmed.to_owned()
    } else {
        format!("={trimmed}")
    }
}

fn format_sheet_value(v: &craft_sheet::Value) -> String {
    match v {
        craft_sheet::Value::Empty => String::new(),
        craft_sheet::Value::Number(n) => {
            if n.fract().abs() < 1e-9 && n.abs() < 1e15 {
                format!("{:.0}", n)
            } else {
                format!("{:.4}", n).trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        }
        craft_sheet::Value::Text(s) => s.to_string(),
        craft_sheet::Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        craft_sheet::Value::Error(e) => e.as_str().to_owned(),
    }
}

fn dense_grid_from_cell_map(name: String, cells: &BTreeMap<craft_sheet::CellRef, String>) -> SpreadsheetSheet {
    let mut row_map: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut max_col = 0usize;
    let mut max_row = 0usize;
    let mut truncated = false;

    for (cell_ref, val) in cells {
        if val.is_empty() {
            continue;
        }
        let r = cell_ref.row as usize;
        let c = cell_ref.col as usize;
        max_row = max_row.max(r + 1);
        if r >= MAX_SHEET_ROWS || c >= MAX_SHEET_COLS {
            truncated = true;
            continue;
        }
        let row = row_map.entry(r).or_default();
        if row.len() <= c {
            row.resize(c + 1, String::new());
        }
        if let Some(slot) = row.get_mut(c) {
            *slot = val.clone();
        }
        max_col = max_col.max(c + 1);
    }

    let mut rows: Vec<Vec<String>> = row_map.into_values().collect();
    for r in &mut rows {
        if r.len() < max_col {
            r.resize(max_col, String::new());
        }
    }

    SpreadsheetSheet { name, rows, formulas: Vec::new(), total_rows: max_row, total_cols: max_col, truncated }
}

fn parse_xls(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let read = craft_xls::read(bytes).map_err(|e| format!("XLS read error: {e}"))?;
    let mut sheets = Vec::new();
    let mut plain_parts = Vec::new();

    for sheet in &read.workbook.sheets {
        let cell_texts: BTreeMap<craft_sheet::CellRef, String> = sheet.cells.iter().map(|(k, c)| (*k, format_sheet_value(&c.value))).collect();
        let grid = dense_grid_from_cell_map(sheet.name.clone(), &cell_texts);
        plain_parts.push(format!("# {}", grid.name));
        for row in &grid.rows {
            plain_parts.push(row.join("\t"));
        }
        sheets.push(grid);
    }

    if sheets.is_empty() {
        return Err("XLS workbook contains no readable worksheets".to_owned());
    }
    Ok((DocumentContent::Spreadsheet { sheets }, plain_parts.join("\n")))
}

fn parse_ods(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let book = craft_ods::read(bytes, &craft_ods::Options::default()).map_err(|e| format!("ODS read error: {e}"))?;
    let mut sheets = Vec::new();
    let mut plain_parts = Vec::new();

    for sheet in &book.sheets {
        let cell_texts: BTreeMap<craft_sheet::CellRef, String> = sheet
            .cells
            .iter()
            .map(|(k, c)| {
                let text = if !c.text.is_empty() { c.text.clone() } else { c.value().map(|v| format_sheet_value(&v)).unwrap_or_default() };
                (*k, text)
            })
            .collect();
        let grid = dense_grid_from_cell_map(sheet.name.clone(), &cell_texts);
        plain_parts.push(format!("# {}", grid.name));
        for row in &grid.rows {
            plain_parts.push(row.join("\t"));
        }
        sheets.push(grid);
    }

    if sheets.is_empty() {
        return Err("ODS workbook contains no readable worksheets".to_owned());
    }
    Ok((DocumentContent::Spreadsheet { sheets }, plain_parts.join("\n")))
}

fn parse_pdf(bytes: &[u8]) -> Result<(DocumentContent, String), String> {
    let pdf = craft_pdf::open_slice(bytes, None).map_err(|e| format!("PDF read error: {e}"))?;
    let pages = pdf.pages();
    let page_count = pages.len();
    if page_count == 0 {
        return Err("PDF has 0 pages".to_owned());
    }

    let cache = craft_pdf::raster::RenderCache::new();
    let settings = Default::default();
    let mut rendered_pages = Vec::new();
    let mut total_pixels = 0u64;

    for (idx, page) in pages.iter().take(INITIAL_PDF_PAGES).enumerate() {
        let (pw, ph) = page.render_dimensions();
        let scale = if pw.is_finite() && pw > 1.0 && ph.is_finite() && ph > 1.0 { (TARGET_PDF_WIDTH_PX / pw).clamp(0.75, 2.2) } else { 1.35 };
        let opts = craft_pdf::raster::Options { scale: [scale, scale], background: [255, 255, 255, 255], ..Default::default() };
        if let Ok(raster) = craft_pdf::raster::render(page, &cache, &settings, &opts) {
            let px = u64::from(raster.width) * u64::from(raster.height);
            if total_pixels.saturating_add(px) > MAX_PDF_TOTAL_PIXELS && !rendered_pages.is_empty() {
                break;
            }
            total_pixels = total_pixels.saturating_add(px);
            rendered_pages.push(PdfPagePreview {
                page_index: idx,
                bitmap: RgbaBitmap {
                    width: raster.width,
                    height: raster.height,
                    orig_width: raster.width,
                    orig_height: raster.height,
                    byte_size: raster.bytes().len() as u64,
                    rgba: raster.bytes().to_vec(),
                },
            });
        }
    }

    if rendered_pages.is_empty() {
        return Err("failed to rasterize any PDF page".to_owned());
    }

    let raw_pdf = (bytes.len() <= 32 * 1024 * 1024).then(|| Arc::new(bytes.to_vec()));
    Ok((DocumentContent::Pdf { page_count, rendered_pages, raw_pdf, baseline_pages: Vec::new(), baseline_raw_pdf: None }, String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_parses_headings_quotes_code_tables_and_latex_math() {
        let md = "# Spec\n\nEnergy satisfies $E = mc^2$ in special relativity.\n\n$$\\sum_{i=1}^{n} \\frac{x_i^2}{\\sqrt{n}}$$\n\n> Important note\n\n```rust\nfn main() {}\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
        let content = parse_markdown_str(md);
        match content {
            DocumentContent::Word { blocks, table_count, .. } => {
                assert_eq!(table_count, 1);
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Heading { level: 1, text, .. } if text == "Spec")));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Equation { nodes, .. } if !nodes.is_empty())));
                assert!(blocks.iter().any(|b| match b {
                    WordBlock::Paragraph { inlines, .. } => inlines.iter().any(|i| matches!(i, RichInline::Math { nodes, .. } if !nodes.is_empty())),
                    _ => false,
                }));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Quote { text } if text.contains("Important note"))));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::CodeBlock { text } if text.contains("fn main()"))));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Table { rows, rich: Some(_) } if rows.len() == 2)));
            }
            _ => panic!("expected Word/Flow content for Markdown"),
        }
    }

    #[test]
    fn docx_roundtrip_extracts_omml_equations_charts_and_merged_tables() {
        let mut doc = craft_wordmodel::Document::default();
        doc.core.title = "Quantitative Paper".to_owned();
        doc.body.push(craft_wordmodel::para_block(craft_wordmodel::Paragraph::with_text("1. Model", Default::default()).styled("Heading1")));

        // Display OMML equation
        let mut eq_para = craft_wordmodel::Paragraph::new();
        eq_para.text.push(craft_wordmodel::para::OBJ);
        eq_para.runs.push(craft_wordmodel::Run { len: craft_wordmodel::para::OBJ.len_utf8(), props: Default::default() });
        let tree = craft_math::math_latex::parse_latex(r"Y_{it} = \alpha_i + \beta \frac{X_{it}}{\sqrt{N}}");
        eq_para.objects.push(craft_wordmodel::InlineObject::Equation {
            linear: craft_math::math::to_linear(&tree),
            display: true,
            math: craft_math::Math { nodes: tree, ..Default::default() },
        });
        doc.body.push(craft_wordmodel::para_block(eq_para));

        // Embedded chart
        let mut ch_para = craft_wordmodel::Paragraph::new();
        ch_para.text.push(craft_wordmodel::para::OBJ);
        ch_para.runs.push(craft_wordmodel::Run { len: craft_wordmodel::para::OBJ.len_utf8(), props: Default::default() });
        let mut spec = craft_wordmodel::chart::ChartSpec::sample(craft_wordmodel::chart::ChartType::Column);
        spec.title = Some("Quarterly Performance".to_owned());
        let graphic = craft_wordmodel::graphic::Graphic {
            kind: craft_wordmodel::graphic::GraphicKind::Chart,
            chart: Some(Arc::new(spec)),
            w: 420.0,
            h: 240.0,
            ..Default::default()
        };
        ch_para.objects.push(craft_wordmodel::InlineObject::Graphic {
            w: 420.0,
            h: 240.0,
            alt: "Perf".to_owned(),
            float: Default::default(),
            graphic: Arc::new(graphic),
        });
        doc.body.push(craft_wordmodel::para_block(ch_para));

        let bytes = craft_docx::write(&doc).expect("write docx");
        let (content, plain) = parse_document_bytes(DocumentKind::Word, &bytes).expect("parse docx");
        assert!(plain.contains("1. Model"));
        match content {
            DocumentContent::Word { title, blocks, .. } => {
                assert_eq!(title.as_deref(), Some("Quantitative Paper"));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Equation { nodes, .. } if !nodes.is_empty())));
                assert!(blocks.iter().any(|b| matches!(b, WordBlock::Chart(c) if c.title.as_deref() == Some("Quarterly Performance"))));
            }
            _ => panic!("expected Word content"),
        }
    }

    #[test]
    fn rtf_and_legacy_doc_parse_via_official_craft_crates() {
        let rtf_bytes = br"{\rtf1\ansi\pard\outlinelevel0 Title\par {\b Bold} body\par}";
        let (rtf_content, rtf_plain) = parse_document_bytes(DocumentKind::Word, rtf_bytes).expect("parse rtf");
        assert!(rtf_plain.contains("Bold body"));
        assert!(matches!(rtf_content, DocumentContent::Word { .. }));

        let mut doc = craft_wordmodel::Document::default();
        doc.body.push(craft_wordmodel::para_block(craft_wordmodel::Paragraph::with_text("Legacy Word 97", Default::default())));
        let doc_bytes = craft_doc_binary::write(&doc).expect("write doc");
        let (_, doc_plain) = parse_document_bytes(DocumentKind::Word, &doc_bytes).expect("parse doc");
        assert!(doc_plain.contains("Legacy Word 97"));
    }
}

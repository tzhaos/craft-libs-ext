//! Headless content-first read-only document, Markdown, code, CSV, and image diff/preview models
//! for Craft applications (`craft-libs-ext`).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod csv_diff;
pub mod doc_diff;
pub mod document;
pub mod image_diff;
pub mod media_decode;
pub mod office_diff;
pub mod pptx_extract;
pub mod rich_doc;
pub mod text_diff;
pub mod word_extract;

use std::path::Path;

pub use crate::csv_diff::{CellDiffKind, CsvDiffModel, CsvDiffRow, DiffCell, compute_csv_diff, is_tabular_path};
pub use crate::doc_diff::{
    AlignedBlockDiff, BlockDiffDetail, ChangeCategory, ChangeItem, ChangeKind, ChartPointDelta, ChartVisualDiff, DiffWordSpan, EquationVisualDiff,
    ImageVisualDiff, TableCellDiff, TableRowDiff, TableVisualDiff, WordVisualDiff, collect_math_leaf_tokens, compute_text_word_diff,
    compute_word_visual_diff,
};
pub use crate::document::{
    DocumentContent, DocumentKind, DocumentModel, MAX_DOCUMENT_PREVIEW_BYTES, PdfPagePreview, PresentationSlide, SpreadsheetSheet, WordBlock,
    inspect_document_pair, is_document_path, parse_document_bytes, parse_markdown_str, render_pdf_page_on_demand,
};
pub use crate::image_diff::{
    DecodedImage, ImageDiffMetrics, ImageDiffMode, ImageDiffModel, RgbaBitmap, build_image_diff, build_image_diff_with_meta, decode_image_bytes,
    is_image_path, load_preview_bitmap, load_preview_with_meta, load_thumbnail_bitmap,
};
pub use crate::office_diff::{
    ElementDiffStatus, FormulaDiffEntry, PptxVisualDiff, SheetDiffCell, SheetDiffRow, SheetTabDiff, SheetVisualDiff, SlideElementChange,
    SlideVisualDiff, compute_pptx_visual_diff, compute_sheet_visual_diff,
};
pub use crate::rich_doc::{
    ChartKind, ChartModel, ChartSeriesData, RichInline, RichSpan, RichTable, RichTableCell, SlideElement, SlideParagraph, TextAlign, VectorGraphic,
    VectorGraphicItem,
};
pub use crate::text_diff::{
    FORCED_TEXT_PREVIEW_BYTES, InlineSegment, LineKind, MAX_INLINE_DIFF_BYTES, MAX_TEXT_DIFF_BYTES, SideBySideRow, TextDiffModel, TextDiffOptions,
    UnifiedRow, apply_hunk, compute_inline_char_diff, compute_text_diff, compute_text_diff_with_meta, compute_text_diff_with_options,
    decode_text_bytes, detect_line_ending, format_unified_patch, looks_binary, read_bounded_text_preview,
};

/// Formats a byte count into a compact human-readable label (e.g. `42.5 MB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Classifies a binary asset using official `craft-sniff` magic bytes first, then extension hints.
#[must_use]
pub fn classify_binary_asset(ext: &str, magic_sample: &[u8]) -> &'static str {
    if let Some(kind) = craft_encoding::sniff_binary_format(magic_sample) {
        return match kind.family() {
            craft_sniff::Family::Image => "Raster / Layered Image",
            craft_sniff::Family::Audio => "Audio Media Asset",
            craft_sniff::Family::Video => "Video Media Asset",
            craft_sniff::Family::Model => "3D Model Asset",
            craft_sniff::Family::Archive | craft_sniff::Family::Compressed => "Compressed Archive",
            craft_sniff::Family::Executable => "Executable / Binary Module",
            craft_sniff::Family::Database => "Binary Database",
            craft_sniff::Family::Document => "Binary Document",
            _ => "Binary Asset",
        };
    }
    match ext {
        "uasset" | "umap" | "fbx" | "glb" | "gltf" | "obj" | "blend" => "3D / Game Engine Asset",
        "safetensors" | "pt" | "pth" | "ckpt" | "onnx" | "gguf" => "ML Model Checkpoint / Weights",
        "parquet" | "h5" | "hdf5" | "npz" | "npy" | "arrow" => "Scientific Dataset Archive",
        "wav" | "flac" | "mp3" | "ogg" | "mp4" | "mkv" => "Audio / Video Media Asset",
        "pdf" | "zip" | "tar" | "gz" | "7z" => "Document / Compressed Archive",
        _ => "Binary Asset",
    }
}

/// Content-first inspection result for a pair of optional baseline (`old_file`) and working (`new_file`) paths.
#[derive(Clone, Debug)]
pub enum FilePreview {
    Text { path: String, model: TextDiffModel },
    Image { path: String, model: ImageDiffModel },
    Csv { path: String, model: CsvDiffModel },
    Document { path: String, model: DocumentModel },
    Binary { path: String, extension: String, old_size: Option<u64>, new_size: Option<u64>, magic_hex: String, asset_kind: &'static str },
}

/// Content-first router: images -> Office/Markdown/PDF (`craft-libs`) -> binary check (`craft-encoding` + `craft-sniff`)
/// -> multi-encoding text decode (`craft-encoding`) -> CSV or syntax-aware text diff (`craft-syntax`).
#[must_use]
pub fn inspect_pair(repo_path: &str, old_file: Option<&Path>, new_file: Option<&Path>) -> FilePreview {
    if is_image_path(repo_path) {
        let old_dec = old_file.and_then(|p| load_preview_with_meta(p).ok());
        let new_dec = new_file.and_then(|p| load_preview_with_meta(p).ok());
        if old_dec.is_some() || new_dec.is_some() {
            let format_label = new_dec.as_ref().or(old_dec.as_ref()).map(|d| d.format_label.clone());
            let metadata_tags = new_dec.as_ref().or(old_dec.as_ref()).map(|d| d.metadata_tags.clone()).unwrap_or_default();
            return FilePreview::Image {
                path: repo_path.to_owned(),
                model: build_image_diff_with_meta(old_dec.map(|d| d.bitmap), new_dec.map(|d| d.bitmap), format_label, metadata_tags),
            };
        }
    }

    if is_document_path(repo_path)
        && let Ok(model) = inspect_document_pair(repo_path, old_file, new_file)
    {
        return FilePreview::Document { path: repo_path.to_owned(), model };
    }

    let old_size = old_file.and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()));
    let new_size = new_file.and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()));
    let max_size = old_size.unwrap_or(0).max(new_size.unwrap_or(0));

    if max_size as usize > MAX_TEXT_DIFF_BYTES {
        return build_binary_preview(repo_path, old_size, new_size, new_file.or(old_file));
    }

    let old_bytes = old_file.and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
    let new_bytes = new_file.and_then(|p| std::fs::read(p).ok()).unwrap_or_default();

    if looks_binary(&old_bytes) || looks_binary(&new_bytes) {
        return build_binary_preview(repo_path, old_size, new_size, new_file.or(old_file));
    }

    let (old_text, old_enc) = decode_text_bytes(&old_bytes);
    let (new_text, new_enc) = decode_text_bytes(&new_bytes);
    let encoding_label = if !new_bytes.is_empty() { new_enc.label() } else { old_enc.label() };

    if is_tabular_path(repo_path) {
        let is_tsv = Path::new(repo_path).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("tsv"));
        return FilePreview::Csv { path: repo_path.to_owned(), model: compute_csv_diff(&old_text, &new_text, is_tsv) };
    }

    let language = craft_syntax::fast_syntax_name_for_path(repo_path);
    FilePreview::Text { path: repo_path.to_owned(), model: compute_text_diff_with_meta(&old_text, &new_text, encoding_label, language, false) }
}

/// Builds a bounded preview directly from an in-memory file pair.
///
/// This is intended for callers that already own bytes (for example, a Git object diff) and
/// must not materialize temporary files just to route the content through the preview models.
#[must_use]
pub fn build_file_preview(repo_path: &str, old_bytes: &[u8], new_bytes: &[u8]) -> FilePreview {
    let old_size = (!old_bytes.is_empty()).then_some(old_bytes.len() as u64);
    let new_size = (!new_bytes.is_empty()).then_some(new_bytes.len() as u64);

    if is_image_path(repo_path) {
        let ext = Path::new(repo_path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let old_image = (!old_bytes.is_empty()).then(|| decode_image_bytes(old_bytes, &ext, 1600, true).ok()).flatten();
        let new_image = (!new_bytes.is_empty()).then(|| decode_image_bytes(new_bytes, &ext, 1600, true).ok()).flatten();
        if old_image.is_some() || new_image.is_some() {
            let format_label = new_image.as_ref().or(old_image.as_ref()).map(|image| image.format_label.clone());
            let metadata_tags = new_image.as_ref().or(old_image.as_ref()).map(|image| image.metadata_tags.clone()).unwrap_or_default();
            return FilePreview::Image {
                path: repo_path.to_owned(),
                model: build_image_diff_with_meta(old_image.map(|image| image.bitmap), new_image.map(|image| image.bitmap), format_label, metadata_tags),
            };
        }
    }

    if let Some(kind) = DocumentKind::from_path(repo_path)
        && old_bytes.len().max(new_bytes.len()) as u64 <= MAX_DOCUMENT_PREVIEW_BYTES
    {
        let target = if new_bytes.is_empty() { old_bytes } else { new_bytes };
        if let Ok((content, plain_text)) = parse_document_bytes(kind, target) {
            let old_plain = parse_document_bytes(kind, old_bytes).ok().map(|(_, text)| text).unwrap_or_default();
            let text_diff = if old_plain == plain_text && old_bytes == new_bytes {
                None
            } else {
                Some(compute_text_diff_with_meta(&old_plain, &plain_text, "UTF-8", "文档文本".to_owned(), false))
            };
            return FilePreview::Document {
                path: repo_path.to_owned(),
                model: DocumentModel {
                    kind,
                    format_badge: DocumentKind::badge_for_path(repo_path),
                    old_size,
                    new_size,
                    encoding_label: "UTF-8",
                    content,
                    plain_text,
                    text_diff,
                    word_visual_diff: None,
                    pptx_visual_diff: None,
                    sheet_visual_diff: None,
                },
            };
        }
    }

    let max_size = old_bytes.len().max(new_bytes.len());
    if max_size > MAX_TEXT_DIFF_BYTES || looks_binary(old_bytes) || looks_binary(new_bytes) {
        let ext = Path::new(repo_path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let sample = if new_bytes.is_empty() { old_bytes } else { new_bytes };
        let asset_kind = classify_binary_asset(&ext, sample);
        let magic_hex = sample.iter().take(16).map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ");
        return FilePreview::Binary { path: repo_path.to_owned(), extension: ext, old_size, new_size, magic_hex, asset_kind };
    }

    let (old_text, old_encoding) = decode_text_bytes(old_bytes);
    let (new_text, new_encoding) = decode_text_bytes(new_bytes);
    let encoding = if new_bytes.is_empty() { old_encoding } else { new_encoding };
    if is_tabular_path(repo_path) {
        let is_tsv = Path::new(repo_path).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"));
        return FilePreview::Csv { path: repo_path.to_owned(), model: compute_csv_diff(&old_text, &new_text, is_tsv) };
    }
    FilePreview::Text {
        path: repo_path.to_owned(),
        model: compute_text_diff_with_meta(&old_text, &new_text, encoding.label(), craft_syntax::fast_syntax_name_for_path(repo_path), false),
    }
}

fn build_binary_preview(repo_path: &str, old_size: Option<u64>, new_size: Option<u64>, sample_file: Option<&Path>) -> FilePreview {
    let ext = Path::new(repo_path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let sample_bytes = sample_file
        .and_then(|p| {
            use std::io::Read;
            let mut f = std::fs::File::open(p).ok()?;
            let mut buf = vec![0u8; 512];
            let n = f.read(&mut buf).ok()?;
            buf.truncate(n);
            Some(buf)
        })
        .unwrap_or_default();
    let asset_kind = classify_binary_asset(&ext, &sample_bytes);
    let magic_hex = sample_bytes.iter().take(16).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    FilePreview::Binary { path: repo_path.to_owned(), extension: ext, old_size, new_size, magic_hex, asset_kind }
}

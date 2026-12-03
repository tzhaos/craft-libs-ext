//! Pure-Rust SVG -> optically-sized PNG + Windows `.ico` generator shared across x-craft `xtask` crates.
//!
//! Uses a simplified small-size SVG for crisp 16/24/32px title-bar & tray icons and a primary SVG
//! for 48/64/128/256px desktop & taskbar icons, eliminating copy-pasted icon build scripts across
//! LoreCraft, ZipCraft, TextCraft, CompareCraft, and SpaceCraft.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::fs;
use std::path::{Path, PathBuf};

use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

const ICO_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

/// File path specification for [`build_app_icons`].
#[derive(Clone, Debug)]
pub struct AppIconBuildSpec {
    pub svg_primary: PathBuf,
    pub svg_small: PathBuf,
    pub hicolor_svg: Option<PathBuf>,
    pub ico_output: PathBuf,
    pub png_32_output: PathBuf,
    pub png_64_output: Option<PathBuf>,
    pub png_256_output: PathBuf,
    pub preview_sheet_output: Option<PathBuf>,
}

impl AppIconBuildSpec {
    /// Standard ArtCraft repository convention (`assets/app-icon/<slug>.*`).
    #[must_use]
    pub fn standard(slug: &str, app_id: &str) -> Self {
        Self {
            svg_primary: PathBuf::from(format!("assets/app-icon/{slug}.svg")),
            svg_small: PathBuf::from(format!("assets/app-icon/{slug}-small.svg")),
            hicolor_svg: Some(PathBuf::from(format!("assets/app-icon/hicolor/scalable/apps/{app_id}.svg"))),
            ico_output: PathBuf::from(format!("assets/app-icon/{slug}.ico")),
            png_32_output: PathBuf::from(format!("assets/app-icon/{slug}-32.png")),
            png_64_output: Some(PathBuf::from(format!("assets/app-icon/{slug}-64.png"))),
            png_256_output: PathBuf::from(format!("assets/app-icon/{slug}-256.png")),
            preview_sheet_output: Some(PathBuf::from("target/icon_preview.png")),
        }
    }
}

/// Renders primary + small SVGs into 32/64/256px PNGs, Windows multi-entry `.ico`, hicolor SVG, and preview sheet.
pub fn build_app_icons(spec: &AppIconBuildSpec) -> Result<(), String> {
    let primary_bytes = fs::read(&spec.svg_primary).map_err(|e| format!("failed to read {}: {e}", spec.svg_primary.display()))?;
    let small_bytes = fs::read(&spec.svg_small).map_err(|e| format!("failed to read {}: {e}", spec.svg_small.display()))?;
    let options = usvg::Options::default();
    let primary_tree = usvg::Tree::from_data(&primary_bytes, &options).map_err(|e| format!("invalid SVG {}: {e}", spec.svg_primary.display()))?;
    let small_tree = usvg::Tree::from_data(&small_bytes, &options).map_err(|e| format!("invalid SVG {}: {e}", spec.svg_small.display()))?;

    if let Some(hicolor) = &spec.hicolor_svg {
        write_file_with_parents(hicolor, &primary_bytes)?;
    }

    let mut ico_entries: Vec<(u32, Vec<u8>)> = Vec::with_capacity(ICO_SIZES.len());
    for &size in ICO_SIZES {
        let tree = if size <= 32 { &small_tree } else { &primary_tree };
        let png_bytes = render_svg_png(tree, size)?;
        if size == 32 {
            write_file_with_parents(&spec.png_32_output, &png_bytes)?;
        }
        if size == 64
            && let Some(out_64) = &spec.png_64_output
        {
            write_file_with_parents(out_64, &png_bytes)?;
        }
        if size == 256 {
            write_file_with_parents(&spec.png_256_output, &png_bytes)?;
        }
        ico_entries.push((size, png_bytes));
    }

    let ico_bytes = encode_ico_png_entries(&ico_entries)?;
    write_file_with_parents(&spec.ico_output, &ico_bytes)?;

    if let Some(sheet) = &spec.preview_sheet_output {
        write_preview_sheet(&primary_tree, &small_tree, sheet)?;
    }
    Ok(())
}

/// Rasterizes an SVG tree at square `size x size` straight-RGBA PNG bytes.
pub fn render_svg_png(tree: &usvg::Tree, size: u32) -> Result<Vec<u8>, String> {
    let mut pixmap = Pixmap::new(size, size).ok_or_else(|| format!("failed to allocate {size}x{size} pixmap"))?;
    let src = tree.size();
    let sx = size as f32 / src.width().max(1.0);
    let sy = size as f32 / src.height().max(1.0);
    resvg::render(tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|e| format!("PNG encode error: {e}"))
}

/// Encodes PNG-compressed Windows `.ico` container bytes from `(size, png_bytes)` pairs.
pub fn encode_ico_png_entries(entries: &[(u32, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let count = u16::try_from(entries.len()).map_err(|_| "too many ICO entries".to_owned())?;
    let mut out = Vec::new();
    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + u32::from(count) * 16;
    for (size, data) in entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        let len = u32::try_from(data.len()).map_err(|_| "ICO entry too large".to_owned())?;
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset = offset.saturating_add(len);
    }
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    Ok(out)
}

fn write_preview_sheet(primary: &usvg::Tree, small: &usvg::Tree, output: &Path) -> Result<(), String> {
    let sheet_w = 560u32;
    let sheet_h = 200u32;
    let mut canvas = Pixmap::new(sheet_w, sheet_h).ok_or_else(|| "failed to allocate preview sheet".to_owned())?;
    let pixels = canvas.data_mut();
    for y in 0..sheet_h {
        let bg: [u8; 4] = if y < sheet_h / 2 { [0xF2, 0xF4, 0xF7, 0xFF] } else { [0x14, 0x16, 0x1B, 0xFF] };
        for x in 0..sheet_w {
            let idx = ((y * sheet_w + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&bg);
        }
    }

    let preview_sizes = [16u32, 24, 32, 48, 64];
    for (row, base_y) in [20u32, 120u32].into_iter().enumerate() {
        let mut x = 24u32;
        for &sz in &preview_sizes {
            let tree = if sz <= 32 { small } else { primary };
            let src = tree.size();
            let scale = sz as f32 / src.width().max(1.0);
            let y_off = base_y + (64 - sz) / 2;
            let xform = Transform::from_scale(scale, scale).post_translate(x as f32, y_off as f32);
            resvg::render(tree, xform, &mut canvas.as_mut());
            x += sz + 28;
        }
        let _ = row;
    }

    let encoded = canvas.encode_png().map_err(|e| format!("preview sheet PNG encode error: {e}"))?;
    write_file_with_parents(output, &encoded)
}

fn write_file_with_parents(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_simple_svg_and_encodes_valid_ico_header() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#2B458F"/></svg>"##;
        let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).expect("parse svg");
        let p32 = render_svg_png(&tree, 32).expect("render 32");
        let p256 = render_svg_png(&tree, 256).expect("render 256");
        let ico = encode_ico_png_entries(&[(32, p32), (256, p256)]).expect("ico");
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 2, 0]);
    }
}

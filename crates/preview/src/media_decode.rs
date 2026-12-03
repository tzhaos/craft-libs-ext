//! Pure-Rust embedded media decoder for Office packages (`.docx`, `.pptx`), supporting:
//! - Standard raster formats & SVG via [`crate::image_diff::decode_image_bytes`]
//! - Windows Metafiles (`.wmf`, `.emf`, `.emf+`, `.pict`) via official `craft-metafile` + `tiny-skia`,
//!   enabling high-DPI rendering of MathType 7 OLE equation previews and embedded EMF vector figures.

use std::path::Path;

use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use crate::image_diff::{RgbaBitmap, decode_image_bytes};

const MAX_EMBEDDED_DIM: u32 = 1400;
const METAFILE_MAX_DIM: u32 = 1200;
const METAFILE_MIN_DIM: u32 = 48;

/// Decodes raw bytes of an embedded Office media entry (`word/media/*`, `ppt/media/*`) into an [`RgbaBitmap`].
pub fn decode_embedded_media(name: &str, bytes: &[u8]) -> Option<RgbaBitmap> {
    if bytes.is_empty() {
        return None;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();

    if (matches!(ext.as_str(), "wmf" | "emf" | "pict" | "pct") || craft_metafile::is_metafile(bytes))
        && let Some(bmp) = rasterize_metafile(bytes)
    {
        return Some(bmp);
    }

    decode_image_bytes(bytes, &ext, MAX_EMBEDDED_DIM, false).ok().map(|d| d.bitmap)
}

/// Rasterizes a WMF, EMF, EMF+, or PICT vector metafile into an RGBA bitmap via `craft-metafile` + `tiny-skia`.
pub fn rasterize_metafile(bytes: &[u8]) -> Option<RgbaBitmap> {
    let pic = craft_metafile::parse(bytes).ok()?;
    let pw = if pic.width.is_finite() && pic.width > 0.5 { pic.width } else { 300.0 };
    let ph = if pic.height.is_finite() && pic.height > 0.5 { pic.height } else { 120.0 };

    // Target 2x HiDPI scaling from picture points, bounded to safe GPU dimensions.
    let raw_scale = 2.5f32;
    let max_side = (pw * raw_scale).max(ph * raw_scale);
    let scale = if max_side > METAFILE_MAX_DIM as f32 {
        METAFILE_MAX_DIM as f32 / pw.max(ph)
    } else if max_side < METAFILE_MIN_DIM as f32 {
        (METAFILE_MIN_DIM as f32 / pw.max(ph)).min(6.0)
    } else {
        raw_scale
    };

    let width = ((pw * scale).ceil() as u32).clamp(16, METAFILE_MAX_DIM);
    let height = ((ph * scale).ceil() as u32).clamp(16, METAFILE_MAX_DIM);
    let mut pixmap = Pixmap::new(width, height)?;
    let sx = width as f32 / pw;
    let sy = height as f32 / ph;
    let xf = Transform::from_scale(sx, sy);

    let mut drew_any = false;
    for item in &pic.items {
        match item {
            craft_metafile::Item::Path { segs, fill, stroke, line, even_odd, .. } => {
                if draw_metafile_path(&mut pixmap, segs, *fill, *stroke, line, *even_odd, xf) {
                    drew_any = true;
                }
            }
            craft_metafile::Item::Bitmap { rect, width: bw, height: bh, rgba, .. } => {
                if draw_metafile_bitmap(&mut pixmap, *rect, *bw, *bh, rgba, sx, sy) {
                    drew_any = true;
                }
            }
            craft_metafile::Item::Pattern { .. } | craft_metafile::Item::Text(_) => {}
        }
    }

    if !drew_any {
        return None;
    }

    // tiny-skia stores premultiplied RGBA; unpremultiply for egui::ColorImage::from_rgba_unmultiplied.
    let mut rgba = pixmap.data().to_vec();
    unpremultiply_rgba(&mut rgba);
    let byte_size = rgba.len() as u64;
    Some(RgbaBitmap { width, height, orig_width: width, orig_height: height, byte_size, rgba })
}

fn draw_metafile_path(
    pixmap: &mut Pixmap,
    segs: &[craft_metafile::Seg],
    fill: Option<[u8; 4]>,
    stroke_opt: Option<([u8; 4], f32)>,
    line: &craft_metafile::LineStyle,
    even_odd: bool,
    xf: Transform,
) -> bool {
    let mut pb = PathBuilder::new();
    for seg in segs {
        match *seg {
            craft_metafile::Seg::Move(x, y) => pb.move_to(x, y),
            craft_metafile::Seg::Line(x, y) => pb.line_to(x, y),
            craft_metafile::Seg::Cubic(x1, y1, x2, y2, x3, y3) => pb.cubic_to(x1, y1, x2, y2, x3, y3),
            craft_metafile::Seg::Close => pb.close(),
        }
    }
    let Some(path) = pb.finish() else {
        return false;
    };

    let mut drew = false;
    if let Some([r, g, b, a]) = fill
        && a > 0
    {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(r, g, b, a));
        paint.anti_alias = true;
        let rule = if even_odd { FillRule::EvenOdd } else { FillRule::Winding };
        pixmap.fill_path(&path, &paint, rule, xf, None);
        drew = true;
    }

    if let Some(([r, g, b, a], w)) = stroke_opt
        && a > 0
    {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(r, g, b, a));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: w.max(0.5),
            miter_limit: line.miter_limit.max(1.0),
            line_cap: match line.cap {
                craft_metafile::Cap::Flat => LineCap::Butt,
                craft_metafile::Cap::Square => LineCap::Square,
                craft_metafile::Cap::Round => LineCap::Round,
            },
            line_join: match line.join {
                craft_metafile::Join::Bevel => LineJoin::Bevel,
                craft_metafile::Join::Miter => LineJoin::Miter,
                craft_metafile::Join::Round => LineJoin::Round,
            },
            dash: None,
        };
        pixmap.stroke_path(&path, &paint, &stroke, xf, None);
        drew = true;
    }

    drew
}

fn draw_metafile_bitmap(pixmap: &mut Pixmap, rect: [f32; 4], bw: u32, bh: u32, rgba: &[u8], sx: f32, sy: f32) -> bool {
    if bw == 0 || bh == 0 || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return false;
    }
    let expected = (bw as usize).saturating_mul(bh as usize).saturating_mul(4);
    if rgba.len() < expected {
        return false;
    }
    let mut premul = rgba[..expected].to_vec();
    premultiply_rgba(&mut premul);
    let Some(size) = tiny_skia::IntSize::from_wh(bw, bh) else {
        return false;
    };
    let Some(src) = Pixmap::from_vec(premul, size) else {
        return false;
    };
    let tx = Transform::from_row((rect[2] * sx) / bw as f32, 0.0, 0.0, (rect[3] * sy) / bh as f32, rect[0] * sx, rect[1] * sy);
    let paint = PixmapPaint::default();
    pixmap.draw_pixmap(0, 0, src.as_ref(), &paint, tx, None);
    true
}

fn premultiply_rgba(buf: &mut [u8]) {
    let (chunks, _) = buf.as_chunks_mut::<4>();
    for px in chunks {
        let a = u16::from(px[3]);
        if a < 255 {
            px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
        }
    }
}

fn unpremultiply_rgba(buf: &mut [u8]) {
    let (chunks, _) = buf.as_chunks_mut::<4>();
    for px in chunks {
        let a = u16::from(px[3]);
        if a > 0 && a < 255 {
            px[0] = ((u16::from(px[0]) * 255 + a / 2) / a).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + a / 2) / a).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

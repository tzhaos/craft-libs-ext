//! Four-mode image visual diffing (Side-by-Side, Swipe, Onion Skin, Pixel Diff Heatmap) with PSNR & SSIM,
//! powered by official ArtCraft codecs (`craft-image-codecs`, `craft-psd`, `craft-svg`, `craft-metadata`).

use std::path::Path;

use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};

/// Maximum side dimension for preview textures to keep GPU memory crisp and responsive.
const MAX_PREVIEW_DIM: u32 = 1600;
/// Maximum side dimension for dataset folder gallery thumbnails.
const MAX_THUMB_DIM: u32 = 180;
/// Maximum raw file size read into image preview decoders (128 MiB).
const MAX_IMAGE_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum SVG rasterization draw budget (64 MiB).
const MAX_SVG_RENDER_BUDGET: u64 = 64 * 1024 * 1024;
/// Maximum EXIF/TIFF/GPS metadata rows extracted for the info drawer.
const MAX_METADATA_TAGS: usize = 24;

/// Visual comparison mode for the image diff viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageDiffMode {
    #[default]
    Swipe,
    SideBySide,
    OnionSkin,
    PixelDiff,
}

/// Decoded RGBA bitmap ready to upload to `egui::ColorImage`.
#[derive(Clone, Debug)]
pub struct RgbaBitmap {
    pub width: u32,
    pub height: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub byte_size: u64,
    pub rgba: Vec<u8>,
}

/// Quantitative similarity metrics computed between baseline and working images.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiffMetrics {
    /// Peak Signal-to-Noise Ratio in decibels (`None` if images are bit-identical / infinite PSNR).
    pub psnr_db: Option<f64>,
    /// Luminance Structural Similarity Index in `[0.0, 1.0]`.
    pub ssim: f64,
    /// Percentage of pixels whose RGB delta exceeds noise threshold (`0.0..=100.0`).
    pub changed_pixel_pct: f64,
    /// Mean absolute per-channel delta (`0.0..=255.0`).
    pub mean_abs_delta: f64,
}

/// Complete image diff bundle for a single file.
#[derive(Clone, Debug)]
pub struct ImageDiffModel {
    pub old_image: Option<RgbaBitmap>,
    pub new_image: Option<RgbaBitmap>,
    pub heatmap: Option<RgbaBitmap>,
    pub metrics: Option<ImageDiffMetrics>,
    /// Real codec + channel/bit-depth summary (e.g. `PNG · RGBA 8-bit`, `DDS · RGBA 8-bit`, `PSD · Composite`, `SVG · Vector`).
    pub format_label: Option<String>,
    /// Extracted EXIF / TIFF / GPS metadata `(label, value)` rows via official `craft-metadata`.
    pub metadata_tags: Vec<(String, String)>,
}

/// Decoded image together with optional format summary and EXIF/TIFF/GPS metadata tags.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub bitmap: RgbaBitmap,
    pub format_label: String,
    pub metadata_tags: Vec<(String, String)>,
}

/// Returns `true` if the path has an image/texture/vector extension supported by `craft-image-codecs`, `craft-psd`, or `craft-svg`.
#[must_use]
pub fn is_image_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
    let lower = ext.to_ascii_lowercase();
    if matches!(lower.as_str(), "psd" | "psb" | "svg" | "svgz") {
        return true;
    }
    craft_image_codecs::from_extension(&lower).is_some()
}

/// Loads an image file into a preview-sized [`RgbaBitmap`].
pub fn load_preview_bitmap(path: &Path) -> Result<RgbaBitmap, String> {
    load_preview_with_meta(path).map(|d| d.bitmap)
}

/// Loads an image file into a preview-sized [`DecodedImage`] with codec depth info and `craft-metadata` tags.
pub fn load_preview_with_meta(path: &Path) -> Result<DecodedImage, String> {
    decode_image_file(path, MAX_PREVIEW_DIM, true)
}

/// Loads a compact thumbnail bitmap for dataset folder walls.
pub fn load_thumbnail_bitmap(path: &Path) -> Result<RgbaBitmap, String> {
    decode_image_file(path, MAX_THUMB_DIM, false).map(|d| d.bitmap)
}

fn decode_image_file(path: &Path, max_dim: u32, extract_meta: bool) -> Result<DecodedImage, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("failed to open `{}`: {e}", path.display()))?;
    let bytes = craft_image_codecs::read_bounded(file, MAX_IMAGE_FILE_BYTES).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    decode_image_bytes(&bytes, &ext, max_dim, extract_meta)
}

/// Decodes raw bytes of any supported raster, game texture, PSD, or SVG asset into a bounded [`DecodedImage`].
pub fn decode_image_bytes(bytes: &[u8], ext: &str, max_dim: u32, extract_meta: bool) -> Result<DecodedImage, String> {
    let byte_size = bytes.len() as u64;
    if matches!(ext, "svg" | "svgz") || craft_svg::sniff::is_svg(bytes) || craft_svg::sniff::is_svgz(bytes) {
        let bitmap = decode_svg_bytes(bytes, max_dim, byte_size)?;
        return Ok(DecodedImage { bitmap, format_label: "SVG · Vector".to_owned(), metadata_tags: Vec::new() });
    }
    if matches!(ext, "psd" | "psb") || bytes.starts_with(b"8BPS") {
        let bitmap = decode_psd_bytes(bytes, max_dim, byte_size)?;
        let tags = if extract_meta { extract_metadata_tags(bytes) } else { Vec::new() };
        return Ok(DecodedImage { bitmap, format_label: "PSD · Composite".to_owned(), metadata_tags: tags });
    }

    let metadata_tags = if extract_meta { extract_metadata_tags(bytes) } else { Vec::new() };

    if let Ok(decoded) = craft_image_codecs::decode(bytes) {
        let orig_w = decoded.width();
        let orig_h = decoded.height();
        let format_label = format_codec_label(ext, bytes, decoded.layout(), decoded.sample_type());
        let rgba =
            decoded.into_rgba8(&craft_image_codecs::Limits::default()).map_err(|e| format!("failed to convert decoded image to RGBA8: {e}"))?;
        let bitmap = downscale_rgba_raw(rgba, orig_w, orig_h, max_dim, byte_size)?;
        return Ok(DecodedImage { bitmap, format_label, metadata_tags });
    }

    let img = image::load_from_memory(bytes).map_err(|e| format!("failed to decode image: {e}"))?;
    let format_label = if ext.is_empty() { "IMG · RGBA 8-bit".to_owned() } else { format!("{} · RGBA 8-bit", ext.to_ascii_uppercase()) };
    Ok(DecodedImage { bitmap: downscale_to_bitmap(&img, max_dim, byte_size), format_label, metadata_tags })
}

fn decode_svg_bytes(bytes: &[u8], max_dim: u32, byte_size: u64) -> Result<RgbaBitmap, String> {
    let opts = craft_svg::tree::usvg::Options::default();
    let tree = craft_svg::tree::parse(bytes, &craft_svg::tree::Limits::default(), &opts).map_err(|e| format!("SVG parse error: {e}"))?;
    let sz = tree.size();
    let orig_w = sz.width().ceil().max(1.0) as u32;
    let orig_h = sz.height().ceil().max(1.0) as u32;
    let scale = (f32::from(max_dim as u16) / orig_w.max(orig_h).max(1) as f32).clamp(0.05, 2.0);
    let out_w = ((orig_w as f32 * scale).round() as u32).clamp(1, max_dim);
    let out_h = ((orig_h as f32 * scale).round() as u32).clamp(1, max_dim);
    let sx = out_w as f32 / sz.width().max(1.0);
    let sy = out_h as f32 / sz.height().max(1.0);
    let ts = craft_svg::tree::usvg::Transform::from_scale(sx, sy);
    let pixmap =
        craft_svg::tree::draw::render(&tree, ts, out_w, out_h, 0, MAX_SVG_RENDER_BUDGET).map_err(|e| format!("SVG render refused: {}", e.message))?;
    // `tiny_skia::Pixmap` stores premultiplied RGBA; convert to straight RGBA for `egui`.
    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.data().as_chunks::<4>().0 {
        let a = px[3];
        if a == 0 || a == 255 {
            rgba.extend_from_slice(px);
        } else {
            let af = f32::from(a) / 255.0;
            rgba.push((f32::from(px[0]) / af).round().clamp(0.0, 255.0) as u8);
            rgba.push((f32::from(px[1]) / af).round().clamp(0.0, 255.0) as u8);
            rgba.push((f32::from(px[2]) / af).round().clamp(0.0, 255.0) as u8);
            rgba.push(a);
        }
    }
    Ok(RgbaBitmap { width: out_w, height: out_h, orig_width: orig_w, orig_height: orig_h, byte_size, rgba })
}

fn decode_psd_bytes(bytes: &[u8], max_dim: u32, byte_size: u64) -> Result<RgbaBitmap, String> {
    let psd = craft_psd::PsdFile::from_bytes(bytes).map_err(|e| format!("PSD parse error: {e}"))?;
    let comp = psd.composite_rgba8().map_err(|e| format!("PSD composite decode error: {e}"))?;
    downscale_rgba_raw(comp.data, comp.width, comp.height, max_dim, byte_size)
}

fn format_codec_label(ext: &str, bytes: &[u8], layout: craft_image_codecs::ChannelLayout, sample: craft_image_codecs::SampleType) -> String {
    let fmt_name = match craft_image_codecs::detect(bytes) {
        Some(f) => format!("{f:?}").to_ascii_uppercase(),
        None if !ext.is_empty() => ext.to_ascii_uppercase(),
        None => "IMG".to_owned(),
    };
    let ch = match layout {
        craft_image_codecs::ChannelLayout::Gray => "Gray",
        craft_image_codecs::ChannelLayout::GrayA => "GrayA",
        craft_image_codecs::ChannelLayout::Rgb => "RGB",
        craft_image_codecs::ChannelLayout::Rgba => "RGBA",
        craft_image_codecs::ChannelLayout::Cmyk => "CMYK",
        craft_image_codecs::ChannelLayout::CmykA => "CMYKA",
        craft_image_codecs::ChannelLayout::Lab => "Lab",
        craft_image_codecs::ChannelLayout::LabA => "LabA",
    };
    let depth = match sample {
        craft_image_codecs::SampleType::U8 => "8-bit",
        craft_image_codecs::SampleType::U16 => "16-bit",
        craft_image_codecs::SampleType::F16 => "16F",
        craft_image_codecs::SampleType::F32 => "32F",
    };
    format!("{fmt_name} · {ch} {depth}")
}

fn extract_metadata_tags(bytes: &[u8]) -> Vec<(String, String)> {
    craft_metadata::file_tag_rows(bytes)
        .into_iter()
        .filter(|r| !r.name.is_empty() && !r.value.trim().is_empty())
        .take(MAX_METADATA_TAGS)
        .map(|r| (r.name, r.value))
        .collect()
}

fn downscale_rgba_raw(rgba: Vec<u8>, orig_width: u32, orig_height: u32, max_dim: u32, byte_size: u64) -> Result<RgbaBitmap, String> {
    if orig_width <= max_dim && orig_height <= max_dim {
        return Ok(RgbaBitmap { width: orig_width, height: orig_height, orig_width, orig_height, byte_size, rgba });
    }
    let img_buf = RgbaImage::from_raw(orig_width, orig_height, rgba).ok_or_else(|| "decoded RGBA buffer size mismatch".to_owned())?;
    Ok(downscale_to_bitmap(&DynamicImage::ImageRgba8(img_buf), max_dim, byte_size))
}

fn downscale_to_bitmap(img: &DynamicImage, max_dim: u32, byte_size: u64) -> RgbaBitmap {
    let (orig_width, orig_height) = img.dimensions();
    let resized = if orig_width > max_dim || orig_height > max_dim { img.thumbnail(max_dim, max_dim).to_rgba8() } else { img.to_rgba8() };
    let (width, height) = resized.dimensions();
    RgbaBitmap { width, height, orig_width, orig_height, byte_size, rgba: resized.into_raw() }
}

/// Computes an [`ImageDiffModel`] including PSNR, SSIM, and an amplified Pixel Diff Heatmap.
#[must_use]
pub fn build_image_diff(old_image: Option<RgbaBitmap>, new_image: Option<RgbaBitmap>) -> ImageDiffModel {
    build_image_diff_with_meta(old_image, new_image, None, Vec::new())
}

/// Computes an [`ImageDiffModel`] with codec format summary and `craft-metadata` rows attached.
#[must_use]
pub fn build_image_diff_with_meta(
    old_image: Option<RgbaBitmap>,
    new_image: Option<RgbaBitmap>,
    format_label: Option<String>,
    metadata_tags: Vec<(String, String)>,
) -> ImageDiffModel {
    let (heatmap, metrics) = match (&old_image, &new_image) {
        (Some(old_bmp), Some(new_bmp)) => {
            let (hm, m) = compute_heatmap_and_metrics(old_bmp, new_bmp);
            (Some(hm), Some(m))
        }
        _ => (None, None),
    };
    ImageDiffModel { old_image, new_image, heatmap, metrics, format_label, metadata_tags }
}

fn compute_heatmap_and_metrics(old_bmp: &RgbaBitmap, new_bmp: &RgbaBitmap) -> (RgbaBitmap, ImageDiffMetrics) {
    let w = old_bmp.width.max(new_bmp.width);
    let h = old_bmp.height.max(new_bmp.height);
    let total_pixels = u64::from(w) * u64::from(h);
    let mut out: RgbaImage = ImageBuffer::new(w, h);

    let mut mse_sum = 0.0_f64;
    let mut abs_sum = 0.0_f64;
    let mut changed_count = 0_u64;

    // Luminance accumulators for global SSIM approximation.
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut sum_x2 = 0.0_f64;
    let mut sum_y2 = 0.0_f64;
    let mut sum_xy = 0.0_f64;

    for y in 0..h {
        for x in 0..w {
            let p1 = sample_rgba(old_bmp, x, y);
            let p2 = sample_rgba(new_bmp, x, y);
            let dr = (i32::from(p1[0]) - i32::from(p2[0])).unsigned_abs();
            let dg = (i32::from(p1[1]) - i32::from(p2[1])).unsigned_abs();
            let db = (i32::from(p1[2]) - i32::from(p2[2])).unsigned_abs();
            let da = (i32::from(p1[3]) - i32::from(p2[3])).unsigned_abs();

            let sq = f64::from(dr * dr + dg * dg + db * db) / 3.0;
            mse_sum += sq;
            let mean_d = f64::from(dr + dg + db) / 3.0;
            abs_sum += mean_d;

            let max_d = dr.max(dg).max(db).max(da);
            if max_d > 2 {
                changed_count += 1;
            }

            let lum1 = 0.299 * f64::from(p1[0]) + 0.587 * f64::from(p1[1]) + 0.114 * f64::from(p1[2]);
            let lum2 = 0.299 * f64::from(p2[0]) + 0.587 * f64::from(p2[1]) + 0.114 * f64::from(p2[2]);
            sum_x += lum1;
            sum_y += lum2;
            sum_x2 += lum1 * lum1;
            sum_y2 += lum2 * lum2;
            sum_xy += lum1 * lum2;

            out.put_pixel(x, y, heat_color(max_d, lum2));
        }
    }

    let n = (total_pixels.max(1)) as f64;
    let mse = mse_sum / n;
    let psnr_db = if mse <= 1e-12 { None } else { Some(10.0 * (255.0_f64 * 255.0 / mse).log10()) };

    let mu_x = sum_x / n;
    let mu_y = sum_y / n;
    let var_x = (sum_x2 / n - mu_x * mu_x).max(0.0);
    let var_y = (sum_y2 / n - mu_y * mu_y).max(0.0);
    let cov_xy = sum_xy / n - mu_x * mu_y;
    let c1 = (0.01 * 255.0_f64).powi(2);
    let c2 = (0.03 * 255.0_f64).powi(2);
    let denom = (mu_x * mu_x + mu_y * mu_y + c1) * (var_x + var_y + c2);
    let ssim = if denom > 0.0 { (((2.0 * mu_x * mu_y + c1) * (2.0 * cov_xy + c2)) / denom).clamp(0.0, 1.0) } else { 1.0 };

    let heatmap = RgbaBitmap { width: w, height: h, orig_width: w, orig_height: h, byte_size: 0, rgba: out.into_raw() };
    let metrics = ImageDiffMetrics { psnr_db, ssim, changed_pixel_pct: (changed_count as f64 / n) * 100.0, mean_abs_delta: abs_sum / n };
    (heatmap, metrics)
}

fn sample_rgba(bmp: &RgbaBitmap, x: u32, y: u32) -> [u8; 4] {
    if x >= bmp.width || y >= bmp.height {
        return [0, 0, 0, 0];
    }
    let idx = ((y * bmp.width + x) * 4) as usize;
    if idx + 3 < bmp.rgba.len() { [bmp.rgba[idx], bmp.rgba[idx + 1], bmp.rgba[idx + 2], bmp.rgba[idx + 3]] } else { [0, 0, 0, 0] }
}

/// Maps pixel delta into an indigo -> amber -> coral optical heatmap over a dimmed monochrome base.
fn heat_color(max_delta: u32, base_lum: f64) -> Rgba<u8> {
    if max_delta <= 2 {
        let g = (base_lum * 0.28).round().clamp(14.0, 72.0) as u8;
        return Rgba([g, g, g.saturating_add(6), 255]);
    }
    let t = (f64::from(max_delta) / 96.0).clamp(0.0, 1.0);
    if t < 0.45 {
        let k = t / 0.45;
        let r = (59.0 + k * 74.0) as u8;
        let g = (91.0 + k * 72.0) as u8;
        let b = (219.0 + k * 36.0) as u8;
        Rgba([r, g, b, 255])
    } else {
        let k = (t - 0.45) / 0.55;
        let r = (133.0 + k * 116.0).min(255.0) as u8;
        let g = (163.0 - k * 90.0).max(50.0) as u8;
        let b = (255.0 - k * 195.0).max(48.0) as u8;
        Rgba([r, g, b, 255])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bmp(w: u32, h: u32, rgba: [u8; 4]) -> RgbaBitmap {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        RgbaBitmap { width: w, height: h, orig_width: w, orig_height: h, byte_size: 0, rgba: buf }
    }

    #[test]
    fn identical_images_report_perfect_ssim_and_zero_changed_pixels() {
        let a = solid_bmp(16, 16, [80, 120, 200, 255]);
        let b = solid_bmp(16, 16, [80, 120, 200, 255]);
        let model = build_image_diff(Some(a), Some(b));
        let metrics = model.metrics.expect("metrics present");
        assert!(metrics.psnr_db.is_none());
        assert!((metrics.ssim - 1.0).abs() < 1e-6);
        assert_eq!(metrics.changed_pixel_pct, 0.0);
    }

    #[test]
    fn modified_images_report_finite_psnr_and_nonzero_changed_pixels() {
        let a = solid_bmp(16, 16, [80, 120, 200, 255]);
        let b = solid_bmp(16, 16, [100, 120, 200, 255]);
        let model = build_image_diff(Some(a), Some(b));
        let metrics = model.metrics.expect("metrics present");
        assert!(metrics.psnr_db.is_some_and(|p| p > 20.0 && p < 40.0));
        assert!(metrics.changed_pixel_pct > 99.0);
    }

    #[test]
    fn svg_and_psd_decode_via_official_craft_crates() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#3B5BDB"/></svg>"##;
        let dec_svg = decode_image_bytes(svg, "svg", 128, false).expect("decode svg");
        assert_eq!(dec_svg.format_label, "SVG · Vector");
        assert_eq!(dec_svg.bitmap.orig_width, 32);

        let mut b = craft_psd::PsdBuilder::new(2, 2);
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        b.push_layer(craft_psd::LayerSpec::new("Base", 0, 0, 2, 2, craft_psd::PixelData::Rgba8(rgba.clone())));
        b.composite(craft_psd::PixelData::Rgba8(rgba));
        let psd_bytes = b.to_bytes().expect("write psd");
        let dec_psd = decode_image_bytes(&psd_bytes, "psd", 128, false).expect("decode psd");
        assert_eq!(dec_psd.format_label, "PSD · Composite");
        assert_eq!((dec_psd.bitmap.width, dec_psd.bitmap.height), (2, 2));
    }
}

//! Embedded PNG window/taskbar icon installation and logo texture upload helpers.

use std::sync::Arc;

use egui::{ColorImage, Context, IconData, Id, TextureHandle, TextureOptions, ViewportCommand};

/// Decodes a PNG byte slice into straight-RGBA `(bytes, width, height)`.
#[must_use]
pub fn decode_png_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        _ => return None,
    };
    Some((rgba, info.width, info.height))
}

/// Idempotently installs an embedded PNG (typically 256×256) as the OS window / taskbar icon.
pub fn ensure_window_icon_installed(ctx: &Context, key: &str, png_bytes: &[u8]) {
    let id = Id::NULL.with(("craft_window_icon", key));
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(id, true));
    if let Some((rgba, width, height)) = decode_png_rgba(png_bytes) {
        ctx.send_viewport_cmd(ViewportCommand::Icon(Some(Arc::new(IconData { rgba, width, height }))));
    }
}

/// Uploads an embedded PNG byte slice into `ctx` as an `egui::TextureHandle`.
#[must_use]
pub fn load_png_texture(ctx: &Context, name: &str, png_bytes: &[u8]) -> Option<TextureHandle> {
    let (rgba, w, h) = decode_png_rgba(png_bytes)?;
    let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture(name, image, TextureOptions::LINEAR))
}

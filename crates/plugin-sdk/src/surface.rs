//! Safe, zero-dependency raw RGBA8 shared surface file transport (`#![forbid(unsafe_code)]`).
//!
//! Workers rasterize high-DPI document pages or images to an atomic `.csrf` binary file
//! (`16-byte header + raw RGBA8 pixels`), avoiding PNG encode/decode CPU overhead while keeping
//! host-to-worker pixel handoff sub-millisecond and crash-safe.

use std::io;
use std::path::Path;

const SURFACE_MAGIC: &[u8; 4] = b"CSRF";
const HEADER_LEN: usize = 16;

/// Decoded raw RGBA8 surface frame read from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaSurfaceFrame {
    pub width: u32,
    pub height: u32,
    pub frame_seq: u32,
    pub rgba: Vec<u8>,
}

/// Atomically writes an RGBA8 frame to `path` (`write temp -> rename`).
pub fn write_rgba_surface(
    path: &Path,
    width: u32,
    height: u32,
    frame_seq: u32,
    rgba: &[u8],
) -> io::Result<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "surface dimension overflow"))?;
    if rgba.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("rgba buffer len {} != expected {expected}", rgba.len()),
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut buf = Vec::with_capacity(HEADER_LEN + rgba.len());
    buf.extend_from_slice(SURFACE_MAGIC);
    buf.extend_from_slice(&width.to_le_bytes());
    buf.extend_from_slice(&height.to_le_bytes());
    buf.extend_from_slice(&frame_seq.to_le_bytes());
    buf.extend_from_slice(rgba);

    let tmp = path.with_extension("csrf.tmp");
    std::fs::write(&tmp, &buf)?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path)
}

/// Reads and validates an RGBA8 surface frame written by [`write_rgba_surface`].
pub fn read_rgba_surface(path: &Path) -> io::Result<RgbaSurfaceFrame> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < HEADER_LEN || &bytes[0..4] != SURFACE_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid CSRF surface header",
        ));
    }
    let width = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let height = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let frame_seq = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "surface dimension overflow"))?;
    let payload = &bytes[HEADER_LEN..];
    if payload.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated CSRF surface payload",
        ));
    }
    Ok(RgbaSurfaceFrame {
        width,
        height,
        frame_seq,
        rgba: payload.to_vec(),
    })
}

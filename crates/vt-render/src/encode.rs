//! 可选的 PNG/JPEG/WebP 编码 helper; 由 `encode` feature 控制。

use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crate::RgbaFrame;

/// 编码输出格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeFormat {
    Png,
    Jpeg,
    Webp,
}

impl EncodeFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        match ext.as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn from_path(path: impl AsRef<Path>) -> Option<Self> {
        path.as_ref()
            .extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }
}

fn validate_frame(frame: &RgbaFrame) -> Result<(), String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("cannot encode an empty frame".to_string());
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "frame size overflow".to_string())?;
    if frame.pixels.len() != expected {
        return Err(format!(
            "frame pixel buffer length mismatch: expected {}, got {}",
            expected,
            frame.pixels.len()
        ));
    }
    Ok(())
}

pub fn encode_png(frame: &RgbaFrame) -> Result<Vec<u8>, String> {
    validate_frame(frame)?;
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(
            &frame.pixels,
            frame.width,
            frame.height,
            ExtendedColorType::Rgba8,
        )
        .map_err(|err| format!("png encode failed: {err}"))?;
    Ok(out)
}

pub fn encode_jpeg(frame: &RgbaFrame, quality: u8) -> Result<Vec<u8>, String> {
    validate_frame(frame)?;
    let count = frame.width as usize * frame.height as usize;
    let mut rgb = Vec::with_capacity(count * 3);
    for px in frame.pixels.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    JpegEncoder::new_with_quality(&mut cursor, quality.clamp(1, 100))
        .encode(
            &rgb,
            frame.width,
            frame.height,
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| format!("jpeg encode failed: {err}"))?;
    Ok(out)
}

pub fn encode_webp(frame: &RgbaFrame) -> Result<Vec<u8>, String> {
    validate_frame(frame)?;
    let mut out = Vec::new();
    let cursor = Cursor::new(&mut out);
    WebPEncoder::new_lossless(cursor)
        .write_image(
            &frame.pixels,
            frame.width,
            frame.height,
            ExtendedColorType::Rgba8,
        )
        .map_err(|err| format!("webp encode failed: {err}"))?;
    Ok(out)
}

pub fn encode(
    frame: &RgbaFrame,
    format: EncodeFormat,
    jpeg_quality: Option<u8>,
) -> Result<Vec<u8>, String> {
    match format {
        EncodeFormat::Png => encode_png(frame),
        EncodeFormat::Jpeg => encode_jpeg(frame, jpeg_quality.unwrap_or(90)),
        EncodeFormat::Webp => encode_webp(frame),
    }
}

/// 按路径扩展名编码并写入文件。
pub fn save(frame: &RgbaFrame, path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    let format = EncodeFormat::from_path(path).ok_or_else(|| {
        format!(
            "unsupported output extension: {}",
            path.extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("<none>")
        )
    })?;
    let bytes = encode(frame, format, None)?;
    std::fs::write(path, bytes).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

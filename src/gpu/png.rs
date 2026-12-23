use std::fs;
use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use thiserror::Error;

const PNG_DIM_MAX: u32 = 16384;

#[derive(Debug, Error)]
pub enum PngError {
    #[error("invalid PNG dimensions")]
    InvalidDimensions,
    #[error("invalid RGBA pixel buffer length")]
    InvalidPixelBuffer,
    #[error("PNG encode failed: {0}")]
    Encode(#[from] image::ImageError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Encodes tightly packed 8-bit RGBA pixels into a PNG byte buffer.
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, PngError> {
    if width == 0 || height == 0 || width > PNG_DIM_MAX || height > PNG_DIM_MAX {
        return Err(PngError::InvalidDimensions);
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(PngError::InvalidDimensions)?;
    if rgba.len() != expected {
        return Err(PngError::InvalidPixelBuffer);
    }

    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder.write_image(rgba, width, height, ExtendedColorType::Rgba8)?;
    Ok(out)
}

/// Encodes RGBA8 pixels as PNG and writes the file to disk.
pub fn write_rgba_png(
    path: impl AsRef<Path>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), PngError> {
    let bytes = encode_rgba(width, height, rgba)?;
    fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_rgba_produces_decodable_png() {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
        ];
        let encoded = encode_rgba(2, 2, &pixels).expect("encode");
        assert_eq!(&encoded[0..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

        let decoded = image::load_from_memory(&encoded).expect("decode").to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.as_raw(), &pixels);
    }

    #[test]
    fn encode_rgba_rejects_bad_inputs() {
        assert!(matches!(
            encode_rgba(0, 2, &[]),
            Err(PngError::InvalidDimensions)
        ));
        assert!(matches!(
            encode_rgba(2, 2, &[0u8; 8]),
            Err(PngError::InvalidPixelBuffer)
        ));
    }
}

//! Tightly packed RGBA8 PNG encoding and decoding helpers.

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageFormat};
use thiserror::Error;

const PNG_DIM_MAX: u32 = 16384;

#[derive(Debug, Error)]
pub enum PngError {
    #[error("invalid PNG dimensions")]
    InvalidDimensions,
    #[error("invalid RGBA pixel buffer length")]
    InvalidPixelBuffer,
    #[error("PNG codec failed: {0}")]
    Codec(#[from] image::ImageError),
}

/// Encodes tightly packed 8-bit RGBA pixels into a PNG byte buffer.
///
/// # Errors
/// Returns [`PngError`] when dimensions exceed limits, `rgba` length mismatches, or encoding fails.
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
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder.write_image(rgba, width, height, ExtendedColorType::Rgba8)?;
    Ok(out)
}

/// Decodes PNG bytes into `(width, height, rgba8_pixels)`.
///
/// # Errors
/// Returns [`PngError`] when the input is not valid PNG data or dimensions exceed limits.
pub fn decode_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), PngError> {
    let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)?.to_rgba8();
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 || width > PNG_DIM_MAX || height > PNG_DIM_MAX {
        return Err(PngError::InvalidDimensions);
    }
    Ok((width, height, img.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_rgba_png_preserves_pixels() {
        let src = vec![
            10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 64, 100, 110, 120, 0,
        ];
        let png = encode_rgba(2, 2, &src).unwrap();
        let (w, h, dst) = decode_rgba(&png).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(dst, src);
    }

    #[test]
    fn encode_rejects_mismatched_buffer_and_zero_dims() {
        assert!(matches!(
            encode_rgba(0, 4, &[]),
            Err(PngError::InvalidDimensions)
        ));
        assert!(matches!(
            encode_rgba(2, 2, &[0u8; 4]),
            Err(PngError::InvalidPixelBuffer)
        ));
    }
}

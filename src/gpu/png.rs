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
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder.write_image(rgba, width, height, ExtendedColorType::Rgba8)?;
    Ok(out)
}

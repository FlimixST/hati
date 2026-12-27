//! Material You seed color and dominant palette extraction from RGBA8 images.

use std::cmp::Reverse;
use std::path::Path;

use material_colors::color::Rgb;
use material_colors::quantize::{Quantizer, QuantizerCelebi};
use material_colors::score::Score;
use thiserror::Error;

const SAMPLE_GRID_MAX: u32 = 64;
const DEFAULT_SEED: [u8; 3] = [0x67, 0x50, 0xA4];
const SEED_QUANTIZE_COLORS: usize = 128;
const PALETTE_COUNT_MAX: usize = 16;

#[derive(Debug, Error)]
pub enum PaletteError {
    #[error("invalid image dimensions")]
    InvalidImage,
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("image decode failed: {0}")]
    Decode(#[from] image::ImageError),
}

/// Extracts a Material You seed color from an image file using HCT chroma scoring.
///
/// # Errors
/// Returns [`PaletteError`] if the path is empty, unreadable, or fails image decoding.
pub fn extract_seed_from_file(base_dir: &Path, raw_path: &str) -> Result<[u8; 3], PaletteError> {
    if raw_path.is_empty() {
        return Err(PaletteError::InvalidImage);
    }
    let resolved = base_dir.join(raw_path);
    // Content-sniff format so extensionless files (such as MPRIS cover caches) decode.
    let img = image::ImageReader::open(resolved)?
        .with_guessed_format()?
        .decode()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    extract_seed_from_rgba(img.as_raw(), width, height)
}

/// Extracts a Material You seed color from a tightly packed RGBA8 pixel buffer.
///
/// # Errors
/// Returns [`PaletteError::InvalidImage`] when dimensions are zero or `pixels` is too short.
pub fn extract_seed_from_rgba(
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Result<[u8; 3], PaletteError> {
    validate_rgba_bounds(pixels, width, height)?;

    let samples = sample_opaque_pixels(pixels, width, height);
    if samples.is_empty() {
        return Ok(DEFAULT_SEED);
    }

    let quantized = QuantizerCelebi::quantize(&samples, SEED_QUANTIZE_COLORS);
    let fallback = Rgb::new(DEFAULT_SEED[0], DEFAULT_SEED[1], DEFAULT_SEED[2]);
    let ranked = Score::score(
        &quantized.color_to_count,
        Some(1),
        Some(fallback),
        Some(true),
    );
    let best = ranked.first().copied().unwrap_or(fallback);
    Ok([best.red, best.green, best.blue])
}

/// Extracts up to `count` dominant RGB colors using Celebi quantization.
///
/// # Errors
/// Returns [`PaletteError::InvalidImage`] when dimensions are zero or `pixels` is too short.
pub fn extract_palette_from_rgba(
    pixels: &[u8],
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<[u8; 3]>, PaletteError> {
    validate_rgba_bounds(pixels, width, height)?;
    let target_count = count.clamp(1, PALETTE_COUNT_MAX);

    let samples = sample_opaque_pixels(pixels, width, height);
    if samples.is_empty() {
        return Ok(vec![DEFAULT_SEED]);
    }

    let quantized = QuantizerCelebi::quantize(&samples, target_count);
    let mut ranked: Vec<(u32, Rgb)> = quantized
        .color_to_count
        .into_iter()
        .filter(|(_, population)| *population > 0)
        .map(|(rgb, population)| (population, rgb))
        .collect();
    ranked.sort_by_key(|(population, rgb)| (Reverse(*population), rgb.as_u32()));

    let palette: Vec<[u8; 3]> = ranked
        .into_iter()
        .take(target_count)
        .map(|(_, rgb)| [rgb.red, rgb.green, rgb.blue])
        .collect();

    if palette.is_empty() {
        Ok(vec![DEFAULT_SEED])
    } else {
        Ok(palette)
    }
}

fn validate_rgba_bounds(pixels: &[u8], width: u32, height: u32) -> Result<(), PaletteError> {
    if width == 0 || height == 0 {
        return Err(PaletteError::InvalidImage);
    }
    let min_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(PaletteError::InvalidImage)?;
    if pixels.len() < min_bytes {
        return Err(PaletteError::InvalidImage);
    }
    Ok(())
}

fn sample_opaque_pixels(pixels: &[u8], width: u32, height: u32) -> Vec<Rgb> {
    let step_x = (width / SAMPLE_GRID_MAX).max(1);
    let step_y = (height / SAMPLE_GRID_MAX).max(1);
    let mut out = Vec::new();

    let mut y = 0u32;
    while y < height {
        let row_off = (y as usize) * (width as usize) * 4;
        let mut x = 0u32;
        while x < width {
            let off = row_off + (x as usize) * 4;
            if pixels[off + 3] >= 128 {
                out.push(Rgb::new(pixels[off], pixels[off + 1], pixels[off + 2]));
            }
            x = x.saturating_add(step_x);
        }
        y = y.saturating_add(step_y);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_seed_picks_dominant_vibrant_accent() {
        let mut img = [32, 34, 38, 255].repeat(160);
        img.extend([64, 140, 240, 255].repeat(96));
        assert_eq!(
            extract_seed_from_rgba(&img, 16, 16).unwrap(),
            [64, 140, 240]
        );
    }

    #[test]
    fn extract_seed_falls_back_to_default_for_grayscale() {
        let img = [100, 100, 100, 255].repeat(16);
        assert_eq!(extract_seed_from_rgba(&img, 4, 4).unwrap(), DEFAULT_SEED);
    }

    #[test]
    fn extract_palette_clusters_dominant_colors() {
        let mut img = [220, 20, 20, 255].repeat(180);
        img.extend([20, 20, 220, 255].repeat(76));
        let palette = extract_palette_from_rgba(&img, 16, 16, 2).unwrap();
        assert_eq!(palette.len(), 2);
        assert_eq!(palette[0], [220, 20, 20]);
        assert_eq!(palette[1], [20, 20, 220]);
    }
}

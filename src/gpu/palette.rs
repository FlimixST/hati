use std::path::{Path, PathBuf};

use thiserror::Error;

const SAMPLE_GRID_MAX: u32 = 64;
const DEFAULT_SEED: [u8; 3] = [0x67, 0x50, 0xA4];

#[derive(Debug, Error)]
pub enum PaletteError {
    #[error("invalid image dimensions")]
    InvalidImage,
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("image decode failed: {0}")]
    Decode(#[from] image::ImageError),
}

#[derive(Clone, Copy)]
struct HueBucket {
    weight: u64,
    best_score: f64,
    best_rgb: [u8; 3],
}

impl Default for HueBucket {
    fn default() -> Self {
        Self {
            weight: 0,
            best_score: -1.0,
            best_rgb: DEFAULT_SEED,
        }
    }
}

/// Extracts a Material You seed color from an image file using hue-bucketed chroma scoring.
pub fn extract_seed_from_file(base_dir: &str, raw_path: &str) -> Result<[u8; 3], PaletteError> {
    if raw_path.is_empty() {
        return Err(PaletteError::InvalidImage);
    }
    let path = Path::new(raw_path);
    let resolved: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(base_dir).join(path)
    };

    // Content-sniff format so extensionless files (e.g. MPRIS coverart cache) decode.
    let img = image::ImageReader::open(resolved)?
        .with_guessed_format()?
        .decode()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return Err(PaletteError::InvalidImage);
    }
    Ok(extract_seed_from_rgba(img.as_raw(), width, height))
}

/// Extracts a Material You seed color from an RGBA8 pixel buffer.
pub fn extract_seed_from_rgba(pixels: &[u8], width: u32, height: u32) -> [u8; 3] {
    assert!(width > 0);
    assert!(height > 0);
    assert!(pixels.len() >= (width as usize) * (height as usize) * 4);

    let mut buckets = [HueBucket::default(); 360];
    let mut total_chroma_pixels: u64 = 0;

    let step_x = (width / SAMPLE_GRID_MAX).max(1);
    let step_y = (height / SAMPLE_GRID_MAX).max(1);

    let mut y = 0u32;
    while y < height {
        let row_off = (y as usize) * (width as usize) * 4;
        let mut x = 0u32;
        while x < width {
            let off = row_off + (x as usize) * 4;
            let alpha = pixels[off + 3];
            if alpha >= 128 {
                let r = pixels[off];
                let g = pixels[off + 1];
                let b = pixels[off + 2];

                let (h, s, v) = rgb_to_hsv(r, g, b);
                // Skip near-neutral, very dark, or blown-out pixels.
                if s >= 0.14 && (0.15..=0.97).contains(&v) {
                    let hue_deg = (h.floor() as usize).min(359);
                    let chroma_score = s * (1.0 - (v - 0.58).abs());
                    buckets[hue_deg].weight += 1;
                    if chroma_score > buckets[hue_deg].best_score {
                        buckets[hue_deg].best_score = chroma_score;
                        buckets[hue_deg].best_rgb = [r, g, b];
                    }
                    total_chroma_pixels += 1;
                }
            }
            x += step_x;
        }
        y += step_y;
    }

    if total_chroma_pixels == 0 {
        return DEFAULT_SEED;
    }

    // Score each hue bucket by excited proportion within a +/-15 degree window (Google Score spec).
    let mut best_total = -1.0f64;
    let mut best_rgb = DEFAULT_SEED;
    let total_f = total_chroma_pixels as f64;

    for hue in 0..360usize {
        if buckets[hue].weight == 0 {
            continue;
        }
        let mut window_weight: u64 = 0;
        for delta in -15i32..=15 {
            let idx = (hue as i32 + delta).rem_euclid(360) as usize;
            window_weight += buckets[idx].weight;
        }
        let proportion = (window_weight as f64) / total_f;
        let score = proportion * 70.0 + buckets[hue].best_score * 30.0;
        if score > best_total {
            best_total = score;
            best_rgb = buckets[hue].best_rgb;
        }
    }

    best_rgb
}

fn rgb_to_hsv(r_u8: u8, g_u8: u8, b_u8: u8) -> (f64, f64, f64) {
    let r = f64::from(r_u8) / 255.0;
    let g = f64::from(g_u8) / 255.0;
    let b = f64::from(b_u8) / 255.0;
    let max_c = r.max(g.max(b));
    let min_c = r.min(g.min(b));
    let delta = max_c - min_c;

    let mut h = 0.0;
    if delta > 1e-6 {
        if (max_c - r).abs() < f64::EPSILON {
            h = 60.0 * ((g - b) / delta).rem_euclid(6.0);
        } else if (max_c - g).abs() < f64::EPSILON {
            h = 60.0 * (((b - r) / delta) + 2.0);
        } else {
            h = 60.0 * (((r - g) / delta) + 4.0);
        }
        if h < 0.0 {
            h += 360.0;
        }
    }
    let s = if max_c > 1e-6 { delta / max_c } else { 0.0 };
    (h, s, max_c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_seed_picks_dominant_vibrant_accent() {
        let mut img = [0u8; 16 * 16 * 4];
        for i in 0..(16 * 16) {
            let off = i * 4;
            if i < 160 {
                img[off] = 32;
                img[off + 1] = 34;
                img[off + 2] = 38;
                img[off + 3] = 255;
            } else {
                img[off] = 64;
                img[off + 1] = 140;
                img[off + 2] = 240;
                img[off + 3] = 255;
            }
        }
        assert_eq!(extract_seed_from_rgba(&img, 16, 16), [64, 140, 240]);
    }

    #[test]
    fn extract_seed_falls_back_to_default_for_grayscale() {
        let mut img = [0u8; 4 * 4 * 4];
        for i in 0..16 {
            let off = i * 4;
            img[off] = 100;
            img[off + 1] = 100;
            img[off + 2] = 100;
            img[off + 3] = 255;
        }
        assert_eq!(extract_seed_from_rgba(&img, 4, 4), DEFAULT_SEED);
    }
}

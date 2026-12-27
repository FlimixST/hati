//! Material You seed color and k-means palette extraction from RGBA8 images.

use std::path::Path;

use thiserror::Error;

const SAMPLE_GRID_MAX: u32 = 64;
const DEFAULT_SEED: [u8; 3] = [0x67, 0x50, 0xA4];
const KMEANS_ITERATIONS_MAX: usize = 12;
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
            if pixels[off + 3] >= 128 {
                let r = pixels[off];
                let g = pixels[off + 1];
                let b = pixels[off + 2];
                let (h, s, v) = rgb_to_hsv(r, g, b);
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
            x = x.saturating_add(step_x);
        }
        y = y.saturating_add(step_y);
    }

    if total_chroma_pixels == 0 {
        return Ok(DEFAULT_SEED);
    }
    Ok(pick_best_hue_seed(&buckets, total_chroma_pixels))
}

/// Extracts up to `count` dominant RGB colors using deterministic k-means clustering.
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

    let k = target_count.min(samples.len());
    let mut centroids = init_centroids(&samples, k);
    let mut assignments = vec![0usize; samples.len()];

    for _ in 0..KMEANS_ITERATIONS_MAX {
        let mut changed = false;
        for (sample_idx, &rgb) in samples.iter().enumerate() {
            let nearest = nearest_centroid(rgb, &centroids);
            if assignments[sample_idx] != nearest {
                assignments[sample_idx] = nearest;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        recompute_centroids(&samples, &assignments, &mut centroids);
    }

    let mut counts = vec![0usize; k];
    for &cluster in &assignments {
        counts[cluster] += 1;
    }

    let mut ranked: Vec<(usize, [u8; 3])> = counts
        .into_iter()
        .zip(centroids)
        .filter(|(c, _)| *c > 0)
        .map(|(c, rgb)| {
            (
                c,
                [
                    rgb[0].round() as u8,
                    rgb[1].round() as u8,
                    rgb[2].round() as u8,
                ],
            )
        })
        .collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
    Ok(ranked.into_iter().map(|(_, rgb)| rgb).collect())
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

fn pick_best_hue_seed(buckets: &[HueBucket; 360], total_chroma_pixels: u64) -> [u8; 3] {
    let mut best_total = -1.0f64;
    let mut best_rgb = DEFAULT_SEED;
    let total_f = total_chroma_pixels as f64;

    for (hue, bucket) in buckets.iter().enumerate() {
        if bucket.weight == 0 {
            continue;
        }
        let mut window_weight: u64 = 0;
        for delta in -15i32..=15 {
            let idx = (hue as i32 + delta).rem_euclid(360) as usize;
            window_weight += buckets[idx].weight;
        }
        let proportion = (window_weight as f64) / total_f;
        let score = proportion * 70.0 + bucket.best_score * 30.0;
        if score > best_total {
            best_total = score;
            best_rgb = bucket.best_rgb;
        }
    }
    best_rgb
}

fn sample_opaque_pixels(pixels: &[u8], width: u32, height: u32) -> Vec<[f32; 3]> {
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
                out.push([
                    f32::from(pixels[off]),
                    f32::from(pixels[off + 1]),
                    f32::from(pixels[off + 2]),
                ]);
            }
            x = x.saturating_add(step_x);
        }
        y = y.saturating_add(step_y);
    }
    out
}

fn init_centroids(samples: &[[f32; 3]], k: usize) -> Vec<[f32; 3]> {
    let mut centroids = Vec::with_capacity(k);
    centroids.push(samples[0]);

    for _ in 1..k {
        let mut best_sample = samples[0];
        let mut best_min_dist = -1.0f32;
        for &rgb in samples {
            let mut min_dist = f32::MAX;
            for &c in &centroids {
                let dr = rgb[0] - c[0];
                let dg = rgb[1] - c[1];
                let db = rgb[2] - c[2];
                let dist = dr * dr + dg * dg + db * db;
                if dist < min_dist {
                    min_dist = dist;
                }
            }
            if min_dist > best_min_dist {
                best_min_dist = min_dist;
                best_sample = rgb;
            }
        }
        centroids.push(best_sample);
    }
    centroids
}

fn nearest_centroid(rgb: [f32; 3], centroids: &[[f32; 3]]) -> usize {
    let mut best_idx = 0usize;
    let mut best_dist = f32::MAX;
    for (idx, c) in centroids.iter().enumerate() {
        let dr = rgb[0] - c[0];
        let dg = rgb[1] - c[1];
        let db = rgb[2] - c[2];
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    best_idx
}

fn recompute_centroids(samples: &[[f32; 3]], assignments: &[usize], centroids: &mut [[f32; 3]]) {
    let k = centroids.len();
    let mut sums = vec![[0.0f64; 3]; k];
    let mut counts = vec![0usize; k];

    for (&rgb, &cluster) in samples.iter().zip(assignments.iter()) {
        sums[cluster][0] += f64::from(rgb[0]);
        sums[cluster][1] += f64::from(rgb[1]);
        sums[cluster][2] += f64::from(rgb[2]);
        counts[cluster] += 1;
    }

    for i in 0..k {
        if counts[i] > 0 {
            let inv = 1.0 / (counts[i] as f64);
            centroids[i] = [
                (sums[i][0] * inv) as f32,
                (sums[i][1] * inv) as f32,
                (sums[i][2] * inv) as f32,
            ];
        }
    }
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

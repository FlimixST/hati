use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mani::core::image_loader::{AsyncImageLoader, LoaderOptions};
use mani::gpu::{Device, TextureCache, TextureCacheOptions};
use mani::ui::{FontAtlas, FontId, SvgCache};
use thiserror::Error;

use crate::gpu::fontconfig;
use crate::gpu::palette::{self, PaletteError};
use crate::runtime::Waker;

const IMAGE_BUDGET_BYTES_MAX: usize = 96 * 1024 * 1024;
const IMAGE_ENTRIES_MAX: usize = 256;
const FAILED_IMAGES_MAX: usize = 2048;
const UPLOAD_BATCH_MAX: usize = 2;
const PIXMAPS_MAX: usize = 128;
const PIXMAP_DIM_PX_MAX: u32 = 8192;
const SVG_RECYCLE_THRESHOLD: usize = 512;
const PIXMAP_KEY_HASH_SEED: u64 = 0x5049_584d_4150_5f31;

pub const PIXMAP_URI_PREFIX: &str = "pixmap://";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixmapFormat {
    Rgba,
    Argb,
}

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("invalid pixmap key")]
    InvalidPixmapKey,
    #[error("invalid pixmap size")]
    InvalidPixmapSize,
    #[error("invalid pixmap data")]
    InvalidPixmapData,
    #[error("pixmap limit reached")]
    PixmapLimitReached,
    #[error("pixmap not found")]
    PixmapNotFound,
    #[error("invalid pixmap crop")]
    InvalidPixmap,
}

struct MemoryPixmap {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    revision: u64,
}

pub enum AcquireImageResult {
    Ready {
        view: wgpu::TextureView,
        width: u32,
        height: u32,
    },
    Loading,
    Failed,
}

/// Long-lived UI asset cache preserved across Luau hot reloads.
pub struct UiAssets {
    base_dir: String,
    waker: Waker,
    pub fonts: Option<FontAtlas>,
    pub default_font: Option<FontId>,
    font_paths: HashMap<String, Option<FontId>>,
    pub svgs: Option<SvgCache>,
    tex_cache: TextureCache,
    image_loader: Option<AsyncImageLoader>,
    images_dirty: Arc<AtomicBool>,
    failed_images: HashSet<u64>,
    pixmaps: HashMap<u64, MemoryPixmap>,
    pixmap_revision: u64,
}

impl UiAssets {
    pub fn new(waker: Waker) -> Self {
        Self {
            base_dir: ".".to_string(),
            waker,
            fonts: None,
            default_font: None,
            font_paths: HashMap::new(),
            svgs: None,
            tex_cache: TextureCache::new(TextureCacheOptions {
                budget_bytes_max: IMAGE_BUDGET_BYTES_MAX,
                entries_max: IMAGE_ENTRIES_MAX,
            }),
            image_loader: None,
            images_dirty: Arc::new(AtomicBool::new(false)),
            failed_images: HashSet::new(),
            pixmaps: HashMap::new(),
            pixmap_revision: 0,
        }
    }

    pub fn waker(&self) -> &Waker {
        &self.waker
    }

    pub fn set_base_dir(&mut self, dir: &str) {
        self.base_dir.clear();
        self.base_dir.push_str(dir);
    }

    pub fn base_dir(&self) -> &str {
        &self.base_dir
    }

    /// Releases GPU-owned textures before destroying the WebGPU device.
    pub fn release_gpu(&mut self) {
        self.tex_cache.clear();
    }

    pub fn ensure_fonts(&mut self) -> &mut FontAtlas {
        if self.fonts.is_none() {
            let mut atlas = FontAtlas::new_with_system_fonts(2048);
            fontconfig::load_fallback_chain(&mut atlas, &mut self.default_font);
            if self.default_font.is_none() {
                self.default_font = Some(0);
            }
            self.fonts = Some(atlas);
        }
        self.fonts.as_mut().unwrap()
    }

    pub fn load_font_file(&mut self, raw_path: &str) -> Result<FontId, mani::ui::font::FontError> {
        let resolved = self.resolve_path(raw_path);
        let fonts = self.ensure_fonts();
        let id = fonts.load_font_file(&resolved)?;
        if self.default_font.is_none() {
            self.default_font = Some(id);
        }
        Ok(id)
    }

    pub fn resolve_font(&mut self, opt_path: Option<&str>) -> Option<FontId> {
        if let Some(path) = opt_path
            && !path.is_empty()
        {
            if let Some(&cached) = self.font_paths.get(path) {
                return cached.or(self.default_font);
            }
            let loaded = self.load_font_spec(path);
            self.font_paths.insert(path.to_string(), loaded);
            if loaded.is_some() {
                return loaded;
            }
        }
        self.default_font
    }

    fn load_font_spec(&mut self, spec: &str) -> Option<FontId> {
        let (raw_file, axes) = match spec.find('#') {
            Some(idx) => (&spec[..idx], Some(&spec[idx + 1..])),
            None => (spec, None),
        };
        if raw_file.is_empty() {
            return None;
        }
        let variations = axes.map(parse_font_variations).unwrap_or_default();
        let candidate = self.resolve_path(raw_file);
        let file_path = if candidate.is_file() {
            candidate
        } else {
            fontconfig::resolve_font_family(raw_file)?
        };
        let fonts = self.fonts.as_mut()?;
        fonts
            .load_font_file_with_variations(&file_path, &variations)
            .ok()
    }

    pub fn ensure_svgs(&mut self) -> &mut SvgCache {
        if self.svgs.is_none() {
            self.svgs = Some(SvgCache::new(2048));
        }
        self.svgs.as_mut().unwrap()
    }

    pub fn clear_svgs(&mut self) {
        if let Some(svgs) = self.svgs.as_mut() {
            svgs.clear();
        }
    }

    pub fn maybe_recycle_svgs(&mut self) -> bool {
        let should_clear = self
            .svgs
            .as_ref()
            .is_some_and(|svgs| svgs.entry_count() >= SVG_RECYCLE_THRESHOLD);
        if should_clear {
            self.clear_svgs();
            return true;
        }
        false
    }

    fn ensure_image_loader(&mut self) {
        if self.image_loader.is_some() {
            return;
        }
        let dirty = Arc::clone(&self.images_dirty);
        let waker = self.waker.clone();
        self.image_loader = Some(AsyncImageLoader::new(LoaderOptions {
            worker_count: 2,
            on_ready: Some(Arc::new(move || {
                dirty.store(true, Ordering::Release);
                waker.wake();
            })),
        }));
    }

    /// Looks up a GPU-cached image or queues an async background decode without blocking.
    pub fn acquire_image_gpu(&mut self, raw_path: &str, max_dim_px: u32) -> AcquireImageResult {
        assert!(max_dim_px > 0);
        if raw_path.is_empty() {
            return AcquireImageResult::Failed;
        }

        let bucket = image_size_bucket(max_dim_px);
        let resolved = self.resolve_path(raw_path);
        let resolved_str = resolved.to_string_lossy();
        let key_hash = fnv1a_64(u64::from(bucket), resolved_str.as_bytes());

        if let Some(cached) = self.tex_cache.get(key_hash) {
            return AcquireImageResult::Ready {
                view: cached.view.clone(),
                width: cached.width,
                height: cached.height,
            };
        }
        if self.failed_images.contains(&key_hash) {
            return AcquireImageResult::Failed;
        }

        self.ensure_image_loader();
        if let Some(loader) = self.image_loader.as_ref() {
            loader.request(key_hash, resolved, bucket);
            return AcquireImageResult::Loading;
        }
        AcquireImageResult::Failed
    }

    /// Uploads a bounded batch of decoded images to GPU VRAM. Returns true if any finished.
    pub fn pump_images(&mut self, device: Option<&Device>) -> bool {
        let Some(loader) = self.image_loader.as_ref() else {
            return false;
        };
        let Some(dev) = device else {
            return false;
        };
        if !self.images_dirty.swap(false, Ordering::AcqRel) {
            return false;
        }

        let completed = loader.poll_completed(UPLOAD_BATCH_MAX);
        if completed.is_empty() {
            return false;
        }

        if completed.len() == UPLOAD_BATCH_MAX {
            self.images_dirty.store(true, Ordering::Release);
            self.waker.wake();
        }

        let mut changed = false;
        for item in completed {
            if let Some(img) = item.image {
                let _ = self.tex_cache.put_rgba(
                    dev,
                    item.key_hash,
                    img.width,
                    img.height,
                    &img.pixels,
                );
                changed = true;
            } else {
                self.record_failed_image(item.key_hash);
            }
        }
        changed
    }

    fn record_failed_image(&mut self, key_hash: u64) {
        if self.failed_images.len() >= FAILED_IMAGES_MAX {
            self.failed_images.clear();
        }
        self.failed_images.insert(key_hash);
    }

    pub fn register_pixmap(
        &mut self,
        key: &str,
        width: u32,
        height: u32,
        raw_bytes: &[u8],
        format: PixmapFormat,
    ) -> Result<(), AssetError> {
        if key.is_empty() {
            return Err(AssetError::InvalidPixmapKey);
        }
        if width == 0 || height == 0 || width > PIXMAP_DIM_PX_MAX || height > PIXMAP_DIM_PX_MAX {
            return Err(AssetError::InvalidPixmapSize);
        }
        let byte_count = (width as usize) * (height as usize) * 4;
        if raw_bytes.len() < byte_count {
            return Err(AssetError::InvalidPixmapData);
        }

        let key_hash = pixmap_key_hash(key);
        if !self.pixmaps.contains_key(&key_hash) && self.pixmaps.len() >= PIXMAPS_MAX {
            return Err(AssetError::PixmapLimitReached);
        }

        let pixels = match format {
            PixmapFormat::Rgba => raw_bytes[..byte_count].to_vec(),
            PixmapFormat::Argb => convert_argb_to_rgba(&raw_bytes[..byte_count]),
        };

        self.pixmap_revision += 1;
        self.pixmaps.insert(
            key_hash,
            MemoryPixmap {
                width,
                height,
                pixels,
                revision: self.pixmap_revision,
            },
        );
        Ok(())
    }

    pub fn unregister_pixmap(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        self.pixmaps.remove(&pixmap_key_hash(key));
    }

    pub fn acquire_pixmap_gpu(&mut self, device: &Device, raw_path: &str) -> AcquireImageResult {
        if raw_path.is_empty() {
            return AcquireImageResult::Failed;
        }
        let key_hash = pixmap_key_hash(raw_path);
        let Some(entry) = self.pixmaps.get(&key_hash) else {
            return AcquireImageResult::Failed;
        };
        let tex_key = pixmap_texture_hash(key_hash, entry.revision);
        if let Some(cached) = self.tex_cache.get(tex_key) {
            return AcquireImageResult::Ready {
                view: cached.view.clone(),
                width: cached.width,
                height: cached.height,
            };
        }
        let uploaded = self.tex_cache.put_rgba(
            device,
            tex_key,
            entry.width,
            entry.height,
            &entry.pixels,
        );
        AcquireImageResult::Ready {
            view: uploaded.view.clone(),
            width: uploaded.width,
            height: uploaded.height,
        }
    }

    pub fn extract_seed(&self, raw_path: &str) -> Result<[u8; 3], PaletteError> {
        palette::extract_seed_from_file(&self.base_dir, raw_path)
    }

    /// Creates a pixelated crop of an existing in-memory pixmap and stores it under `dst_uri`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_mosaic_pixmap(
        &mut self,
        src_uri: &str,
        dst_uri: &str,
        crop_x: u32,
        crop_y: u32,
        crop_w: u32,
        crop_h: u32,
        block_px: u32,
    ) -> Result<(), AssetError> {
        if crop_w == 0 || crop_h == 0 {
            return Err(AssetError::InvalidPixmap);
        }
        let src = self
            .pixmaps
            .get(&pixmap_key_hash(src_uri))
            .ok_or(AssetError::PixmapNotFound)?;
        if crop_x >= src.width || crop_y >= src.height {
            return Err(AssetError::InvalidPixmap);
        }

        let w = crop_w.min(src.width - crop_x);
        let h = crop_h.min(src.height - crop_y);
        if w == 0 || h == 0 {
            return Err(AssetError::InvalidPixmap);
        }

        let step = block_px.max(2);
        let mut out = vec![0u8; (w as usize) * (h as usize) * 4];

        let mut by = 0u32;
        while by < h {
            let bh = step.min(h - by);
            let mut bx = 0u32;
            while bx < w {
                let bw = step.min(w - bx);
                let mut sum_r = 0u64;
                let mut sum_g = 0u64;
                let mut sum_b = 0u64;
                let mut sum_a = 0u64;
                let count = u64::from(bw) * u64::from(bh);

                for dy in 0..bh {
                    let sy = (crop_y + by + dy) as usize;
                    let row_off = sy * (src.width as usize) * 4;
                    for dx in 0..bw {
                        let sx = (crop_x + bx + dx) as usize;
                        let p = row_off + sx * 4;
                        sum_r += u64::from(src.pixels[p]);
                        sum_g += u64::from(src.pixels[p + 1]);
                        sum_b += u64::from(src.pixels[p + 2]);
                        sum_a += u64::from(src.pixels[p + 3]);
                    }
                }

                let avg = [
                    (sum_r / count) as u8,
                    (sum_g / count) as u8,
                    (sum_b / count) as u8,
                    (sum_a / count) as u8,
                ];
                for dy in 0..bh {
                    let dst_row = ((by + dy) as usize) * (w as usize) * 4;
                    for dx in 0..bw {
                        let p = dst_row + ((bx + dx) as usize) * 4;
                        out[p..p + 4].copy_from_slice(&avg);
                    }
                }
                bx += step;
            }
            by += step;
        }

        self.register_pixmap(dst_uri, w, h, &out, PixmapFormat::Rgba)
    }

    fn resolve_path(&self, raw_path: &str) -> PathBuf {
        let p = Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(&self.base_dir).join(p)
        }
    }
}

fn fnv1a_64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn pixmap_key_hash(key: &str) -> u64 {
    fnv1a_64(PIXMAP_KEY_HASH_SEED, key.as_bytes())
}

fn pixmap_texture_hash(key_hash: u64, revision: u64) -> u64 {
    fnv1a_64(revision, &key_hash.to_le_bytes())
}

fn convert_argb_to_rgba(source: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; source.len()];
    for (src, dst) in source
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[1];
        dst[1] = src[2];
        dst[2] = src[3];
        dst[3] = src[0];
    }
    out
}

fn parse_font_variations(axes: &str) -> Vec<mani::ui::FontVariation> {
    let mut out = Vec::new();
    for part in axes.split(',') {
        let mut kv = part.split('=');
        let Some(key) = kv.next().map(str::trim) else {
            continue;
        };
        let Some(val) = kv.next().map(str::trim) else {
            continue;
        };
        if key.len() != 4 || !key.is_ascii() {
            continue;
        }
        if let Ok(num) = val.parse::<f32>()
            && num.is_finite()
        {
            let mut tag = [0u8; 4];
            tag.copy_from_slice(key.as_bytes());
            out.push(mani::ui::FontVariation { tag, value: num });
        }
    }
    out
}

fn image_size_bucket(max_dim_px: u32) -> u32 {
    if max_dim_px <= 64 {
        64
    } else if max_dim_px <= 128 {
        128
    } else if max_dim_px <= 256 {
        256
    } else if max_dim_px <= 512 {
        512
    } else if max_dim_px <= 1024 {
        1024
    } else {
        2048
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Reactor, ReactorOptions};

    #[test]
    fn register_pixmap_converts_argb_and_replaces() {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut assets = UiAssets::new(reactor.waker());

        let argb = [0x80, 0x11, 0x22, 0x33, 0xff, 0xaa, 0xbb, 0xcc];
        assets
            .register_pixmap("pixmap://tray/test", 2, 1, &argb, PixmapFormat::Argb)
            .expect("register");

        let key_hash = pixmap_key_hash("pixmap://tray/test");
        let first = &assets.pixmaps[&key_hash];
        assert_eq!(first.width, 2);
        assert_eq!(first.height, 1);
        assert_eq!(
            first.pixels,
            vec![0x11, 0x22, 0x33, 0x80, 0xaa, 0xbb, 0xcc, 0xff]
        );
        let rev1 = first.revision;

        let rgba = [0x01, 0x02, 0x03, 0x04];
        assets
            .register_pixmap("pixmap://tray/test", 1, 1, &rgba, PixmapFormat::Rgba)
            .expect("replace");
        let second = &assets.pixmaps[&key_hash];
        assert!(second.revision > rev1);
        assert_eq!(second.pixels, rgba);

        assets.unregister_pixmap("pixmap://tray/test");
        assert!(!assets.pixmaps.contains_key(&key_hash));
    }
}

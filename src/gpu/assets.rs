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
const FONT_PATHS_MAX: usize = 256;
const UPLOAD_BATCH_MAX: usize = 2;
const PIXMAPS_MAX: usize = 128;
const PIXMAP_DIM_PX_MAX: u32 = 8192;
const PIXMAP_BUDGET_BYTES_MAX: usize = 256 * 1024 * 1024;
const SVG_RECYCLE_THRESHOLD: usize = 512;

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
    #[error("pixmap memory budget exceeded")]
    PixmapBudgetExceeded,
    #[error("pixmap not found")]
    PixmapNotFound,
    #[error("invalid pixmap crop")]
    InvalidPixmap,
}

struct PixmapTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct MemoryPixmap {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    generation: u64,
    gpu: Option<PixmapTexture>,
}

pub enum AcquireImageResult {
    Ready {
        view: wgpu::TextureView,
        width: u32,
        height: u32,
        cache_key: u64,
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
    pixmaps: HashMap<String, MemoryPixmap>,
    pixmap_bytes: usize,
    pixmap_gen: u64,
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
            pixmap_bytes: 0,
            pixmap_gen: 0,
        }
    }

    pub fn waker(&self) -> &Waker {
        &self.waker
    }

    pub fn set_base_dir(&mut self, dir: &str) {
        self.base_dir.clear();
        self.base_dir.push_str(dir);
        self.font_paths.clear();
    }

    /// Releases GPU-owned textures before destroying the WebGPU device.
    pub fn release_gpu(&mut self) {
        self.tex_cache.clear();
        for pixmap in self.pixmaps.values_mut() {
            pixmap.gpu = None;
        }
    }

    pub fn ensure_fonts(&mut self) -> &mut FontAtlas {
        let default_font = &mut self.default_font;
        self.fonts.get_or_insert_with(|| {
            let mut atlas = FontAtlas::new_with_system_fonts(2048);
            fontconfig::load_fallback_chain(&mut atlas, default_font);
            atlas
        })
    }

    pub fn load_font_file(&mut self, raw_path: &str) -> Result<FontId, mani::ui::font::FontError> {
        let resolved = self.resolve_path(raw_path);
        let id = self.ensure_fonts().load_font_file(&resolved)?;
        self.default_font.get_or_insert(id);
        Ok(id)
    }

    pub fn resolve_font(&mut self, opt_path: Option<&str>) -> Option<FontId> {
        let _ = self.ensure_fonts();
        if let Some(path) = opt_path
            && !path.is_empty()
        {
            if let Some(&cached) = self.font_paths.get(path) {
                return cached.or(self.default_font);
            }
            let loaded = self.load_font_spec(path);
            if self.font_paths.len() >= FONT_PATHS_MAX {
                self.font_paths.clear();
            }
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
        self.fonts
            .as_mut()?
            .load_font_file_with_variations(&file_path, &variations)
            .ok()
    }

    pub fn ensure_svgs(&mut self) -> &mut SvgCache {
        self.svgs.get_or_insert_with(|| SvgCache::new(2048))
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
        if max_dim_px == 0 || raw_path.is_empty() {
            return AcquireImageResult::Failed;
        }

        let bucket = image_size_bucket(max_dim_px);
        let resolved = self.resolve_path(raw_path);
        let key_hash = fnv1a_64(u64::from(bucket), resolved.as_os_str().as_encoded_bytes());

        if let Some(cached) = self.tex_cache.get(key_hash) {
            return AcquireImageResult::Ready {
                view: cached.view.clone(),
                width: cached.width,
                height: cached.height,
                cache_key: key_hash,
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

    pub fn images_dirty(&self) -> bool {
        self.image_loader.is_some() && self.images_dirty.load(Ordering::Acquire)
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

        let max_dim = dev.device.limits().max_texture_dimension_2d;
        let mut changed = false;
        for item in completed {
            if let Some(img) = item.image {
                let expected_bytes = (img.width as usize)
                    .checked_mul(img.height as usize)
                    .and_then(|n| n.checked_mul(4));
                if img.width == 0
                    || img.height == 0
                    || img.width > max_dim
                    || img.height > max_dim
                    || expected_bytes.is_none_or(|n| img.pixels.len() < n)
                {
                    log::warn!(
                        "rejecting decoded image {}x{} ({} bytes, max dim {})",
                        img.width,
                        img.height,
                        img.pixels.len(),
                        max_dim
                    );
                    self.record_failed_image(item.key_hash);
                } else {
                    let _ = self.tex_cache.put_rgba(
                        dev,
                        item.key_hash,
                        img.width,
                        img.height,
                        &img.pixels,
                    );
                }
            } else {
                self.record_failed_image(item.key_hash);
            }
            changed = true;
        }
        changed
    }

    fn record_failed_image(&mut self, key_hash: u64) {
        if self.failed_images.len() >= FAILED_IMAGES_MAX {
            self.failed_images.clear();
        }
        self.failed_images.insert(key_hash);
    }

    fn check_pixmap_budget(&self, key: &str, byte_count: usize) -> Result<usize, AssetError> {
        let prev_bytes = self.pixmaps.get(key).map_or(0, |p| p.pixels.len());
        let next_bytes = self
            .pixmap_bytes
            .saturating_sub(prev_bytes)
            .checked_add(byte_count)
            .ok_or(AssetError::PixmapBudgetExceeded)?;
        if next_bytes > PIXMAP_BUDGET_BYTES_MAX {
            return Err(AssetError::PixmapBudgetExceeded);
        }
        Ok(next_bytes)
    }

    fn register_pixmap_owned(
        &mut self,
        key: &str,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> Result<(), AssetError> {
        if key.is_empty() {
            return Err(AssetError::InvalidPixmapKey);
        }
        if width == 0 || height == 0 || width > PIXMAP_DIM_PX_MAX || height > PIXMAP_DIM_PX_MAX {
            return Err(AssetError::InvalidPixmapSize);
        }
        let byte_count = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(AssetError::InvalidPixmapSize)?;
        if pixels.len() != byte_count {
            return Err(AssetError::InvalidPixmapData);
        }
        if !self.pixmaps.contains_key(key) && self.pixmaps.len() >= PIXMAPS_MAX {
            return Err(AssetError::PixmapLimitReached);
        }
        let next_bytes = self.check_pixmap_budget(key, byte_count)?;

        self.pixmap_bytes = next_bytes;
        self.pixmap_gen = self.pixmap_gen.wrapping_add(1);
        let generation = self.pixmap_gen;
        // Replacing an existing entry drops its previous GPU texture immediately.
        self.pixmaps.insert(
            key.to_string(),
            MemoryPixmap {
                width,
                height,
                pixels,
                generation,
                gpu: None,
            },
        );
        Ok(())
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
        let byte_count = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(AssetError::InvalidPixmapSize)?;
        if raw_bytes.len() < byte_count {
            return Err(AssetError::InvalidPixmapData);
        }
        if !self.pixmaps.contains_key(key) && self.pixmaps.len() >= PIXMAPS_MAX {
            return Err(AssetError::PixmapLimitReached);
        }
        let _ = self.check_pixmap_budget(key, byte_count)?;

        let pixels = match format {
            PixmapFormat::Rgba => raw_bytes[..byte_count].to_vec(),
            PixmapFormat::Argb => convert_argb_to_rgba(&raw_bytes[..byte_count]),
        };

        self.register_pixmap_owned(key, width, height, pixels)
    }

    pub fn unregister_pixmap(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        if let Some(removed) = self.pixmaps.remove(key) {
            self.pixmap_bytes = self.pixmap_bytes.saturating_sub(removed.pixels.len());
        }
    }

    pub fn acquire_pixmap_gpu(&mut self, device: &Device, raw_path: &str) -> AcquireImageResult {
        if raw_path.is_empty() {
            return AcquireImageResult::Failed;
        }
        let Some(entry) = self.pixmaps.get_mut(raw_path) else {
            return AcquireImageResult::Failed;
        };
        let max_dim = device.device.limits().max_texture_dimension_2d;
        if entry.width > max_dim || entry.height > max_dim {
            return AcquireImageResult::Failed;
        }
        let gpu = entry.gpu.get_or_insert_with(|| {
            upload_pixmap_texture(device, entry.width, entry.height, &entry.pixels)
        });
        let cache_key = fnv1a_64(entry.generation, raw_path.as_bytes());
        AcquireImageResult::Ready {
            view: gpu.view.clone(),
            width: entry.width,
            height: entry.height,
            cache_key,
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
        if dst_uri.is_empty() {
            return Err(AssetError::InvalidPixmapKey);
        }
        if !self.pixmaps.contains_key(dst_uri) && self.pixmaps.len() >= PIXMAPS_MAX {
            return Err(AssetError::PixmapLimitReached);
        }
        if crop_w == 0 || crop_h == 0 {
            return Err(AssetError::InvalidPixmap);
        }
        let src = self
            .pixmaps
            .get(src_uri)
            .ok_or(AssetError::PixmapNotFound)?;
        if crop_x >= src.width || crop_y >= src.height {
            return Err(AssetError::InvalidPixmap);
        }

        let w = crop_w.min(src.width - crop_x);
        let h = crop_h.min(src.height - crop_y);
        if w == 0 || h == 0 || w > PIXMAP_DIM_PX_MAX || h > PIXMAP_DIM_PX_MAX {
            return Err(AssetError::InvalidPixmap);
        }
        let out_bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(AssetError::InvalidPixmapSize)?;
        let _ = self.check_pixmap_budget(dst_uri, out_bytes)?;
        let src = self
            .pixmaps
            .get(src_uri)
            .ok_or(AssetError::PixmapNotFound)?;

        let step = block_px.max(2);
        let mut out = vec![0u8; out_bytes];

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

        self.register_pixmap_owned(dst_uri, w, h, out)
    }

    pub(crate) fn resolve_path(&self, raw_path: &str) -> PathBuf {
        Path::new(&self.base_dir).join(raw_path)
    }
}

fn upload_pixmap_texture(device: &Device, width: u32, height: u32, rgba: &[u8]) -> PixmapTexture {
    let texture = device.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hati-pixmap"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    PixmapTexture {
        _texture: texture,
        view,
    }
}

pub(crate) fn fnv1a_64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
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

        let first = &assets.pixmaps["pixmap://tray/test"];
        assert_eq!(first.width, 2);
        assert_eq!(first.height, 1);
        assert_eq!(
            first.pixels,
            vec![0x11, 0x22, 0x33, 0x80, 0xaa, 0xbb, 0xcc, 0xff]
        );

        let rgba = [0x01, 0x02, 0x03, 0x04];
        assets
            .register_pixmap("pixmap://tray/test", 1, 1, &rgba, PixmapFormat::Rgba)
            .expect("replace");
        let second = &assets.pixmaps["pixmap://tray/test"];
        assert_eq!(second.width, 1);
        assert_eq!(second.pixels, rgba);

        assets.unregister_pixmap("pixmap://tray/test");
        assert!(!assets.pixmaps.contains_key("pixmap://tray/test"));
    }
}

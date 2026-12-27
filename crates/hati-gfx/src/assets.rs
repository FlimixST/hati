//! Long-lived UI asset cache built on `mani` primitives:
//! `mani::gpu::TextureCache`, `mani::core::AsyncImageLoader`,
//! `mani::render2d::TextEngine` (`parley`), and `vello_svg::usvg::Tree`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hati_core::Waker;
use mani::core::{
    AsyncImageLoader, AsyncImageLoaderConfig, ColorSpace, ImageData, ImageLoadKey,
    LoadRequestResult, LoadSubmitStatus,
};
use mani::gpu::{GpuContext, GpuTexture, TextureCache, TextureId};
use mani::render2d::{Error2D, TextEngine, parley, parse_svg, peniko, vello_svg};
use thiserror::Error;

use crate::fontconfig;
use crate::palette::{self, PaletteError};

const IMAGE_BUDGET_BYTES_MAX: usize = 24 * 1024 * 1024;
const IMAGE_GPU_ENTRIES_MAX: usize = 4;
const IMAGE_DATA_BUDGET_BYTES_MAX: usize = 48 * 1024 * 1024;
const IMAGE_ENTRIES_MAX: usize = 256;
const FAILED_IMAGES_MAX: usize = 2048;
const FONT_SPECS_MAX: usize = 256;
const UPLOAD_BATCH_MAX: usize = 4;
const PIXMAPS_MAX: usize = 128;
const PIXMAP_DIM_PX_MAX: u32 = 8192;
const PIXMAP_BUDGET_BYTES_MAX: usize = 256 * 1024 * 1024;
const SVG_RECYCLE_THRESHOLD: usize = 512;
const IMAGE_WORKERS: usize = 2;
const IMAGE_QUEUE_CAPACITY: usize = 128;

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
    #[error("font load failed: {0}")]
    FontLoad(String),
    #[error("2d render error: {0}")]
    Render2D(#[from] Error2D),
    #[error("gpu upload failed: {0}")]
    Gpu(#[from] mani::gpu::GpuError),
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
}

/// OpenType font variation axis tag and value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontVariation {
    pub tag: [u8; 4],
    pub value: f32,
}

impl FontVariation {
    #[inline]
    pub const fn new(tag: [u8; 4], value: f32) -> Self {
        Self { tag, value }
    }

    #[inline]
    pub const fn weight(value: f32) -> Self {
        Self {
            tag: *b"wght",
            value,
        }
    }
}

/// Resolved text shaping parameters passed to [`UiAssets::layout_text`] and [`UiAssets::measure_text`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub family: Option<String>,
    pub font_size: f32,
    pub line_height: f32,
    pub weight: u16,
    pub italic: bool,
    pub max_width: Option<f32>,
    pub variations: Vec<FontVariation>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            family: None,
            font_size: 14.0,
            line_height: 17.5,
            weight: 400,
            italic: false,
            max_width: None,
            variations: Vec::new(),
        }
    }
}

/// Measured text layout bounds in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
}

/// CPU-backed RGBA8 pixmap stored in memory for Vello drawing and optional GPU upload.
#[derive(Debug, Clone)]
pub struct MemoryPixmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub image: peniko::ImageData,
    pub generation: u64,
}

/// Outcome of requesting an image from [`UiAssets`].
#[derive(Debug)]
pub enum AcquireImageResult<'a> {
    Ready {
        image: &'a peniko::ImageData,
        width: u32,
        height: u32,
        cache_key: u64,
    },
    Loading,
    Failed,
}

struct CachedImageData {
    image: peniko::ImageData,
    bytes: usize,
    last_used: u64,
}

/// Snapshot of CPU asset caches owned by [`UiAssets`].
#[derive(Debug, Default, Clone, Copy)]
pub struct AssetMemStats {
    pub image_data_count: usize,
    pub image_data_bytes: usize,
    pub pixmap_count: usize,
    pub pixmap_bytes: usize,
    pub svg_count: usize,
}

/// Long-lived UI asset cache preserved across script hot reloads.
pub struct UiAssets {
    base_dir: PathBuf,
    waker: Waker,
    text_engine: TextEngine,
    loaded_font_specs: HashMap<String, Option<String>>,
    svg_trees: HashMap<u64, Arc<vello_svg::usvg::Tree>>,
    svg_path_trees: HashMap<PathBuf, Arc<vello_svg::usvg::Tree>>,
    image_cache: TextureCache<u64>,
    image_data_cache: HashMap<u64, CachedImageData>,
    image_data_bytes: usize,
    image_data_tick: u64,
    pixmap_cache: TextureCache<String>,
    pixmap_generations: HashMap<String, u64>,
    image_loader: Option<AsyncImageLoader>,
    pending_decoded: Vec<LoadRequestResult>,
    images_dirty: Arc<AtomicBool>,
    failed_images: HashSet<u64>,
    pixmaps: HashMap<String, MemoryPixmap>,
    pixmap_bytes: usize,
    pixmap_gen: u64,
}

impl UiAssets {
    pub fn new(waker: Waker) -> Self {
        Self {
            base_dir: PathBuf::from("."),
            waker,
            text_engine: TextEngine::new(),
            loaded_font_specs: HashMap::new(),
            svg_trees: HashMap::new(),
            svg_path_trees: HashMap::new(),
            image_cache: TextureCache::new(IMAGE_GPU_ENTRIES_MAX, IMAGE_BUDGET_BYTES_MAX),
            image_data_cache: HashMap::new(),
            image_data_bytes: 0,
            image_data_tick: 0,
            pixmap_cache: TextureCache::new(PIXMAPS_MAX, PIXMAP_BUDGET_BYTES_MAX),
            pixmap_generations: HashMap::new(),
            image_loader: None,
            pending_decoded: Vec::new(),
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

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn set_base_dir(&mut self, dir: impl Into<PathBuf>) {
        self.base_dir = dir.into();
        self.loaded_font_specs.clear();
        self.svg_path_trees.clear();
    }

    /// Drops all GPU textures before destroying the WebGPU device.
    pub fn release_gpu(&mut self) {
        self.image_cache.clear();
        self.image_data_cache.clear();
        self.image_data_bytes = 0;
        self.pixmap_cache.clear();
        self.pixmap_generations.clear();
    }

    pub fn text_engine(&self) -> &TextEngine {
        &self.text_engine
    }

    pub fn text_engine_mut(&mut self) -> &mut TextEngine {
        &mut self.text_engine
    }

    pub fn memory_stats(&self) -> AssetMemStats {
        AssetMemStats {
            image_data_count: self.image_data_cache.len(),
            image_data_bytes: self.image_data_bytes,
            pixmap_count: self.pixmaps.len(),
            pixmap_bytes: self.pixmap_bytes,
            svg_count: self.svg_trees.len() + self.svg_path_trees.len(),
        }
    }

    /// Loads a font file from disk into the text engine and returns its primary family name.
    ///
    /// # Errors
    /// Returns [`AssetError::FontLoad`] if reading the file fails.
    pub fn load_font_file(&mut self, raw_path: &str) -> Result<Option<String>, AssetError> {
        let resolved = self.resolve_path(raw_path);
        let bytes = fs::read(&resolved).map_err(|e| AssetError::FontLoad(e.to_string()))?;
        Ok(self.register_font_bytes(bytes))
    }

    /// Resolves a fontconfig family pattern to a file and loads it into the text engine.
    ///
    /// # Errors
    /// Returns [`AssetError::FontLoad`] if the family cannot be resolved or read.
    pub fn load_font_family(&mut self, family: &str) -> Result<Option<String>, AssetError> {
        let path = fontconfig::resolve_font_family(family)
            .ok_or_else(|| AssetError::FontLoad(format!("font family not found: {family}")))?;
        let bytes = fs::read(&path).map_err(|e| AssetError::FontLoad(e.to_string()))?;
        Ok(self.register_font_bytes(bytes))
    }

    /// Builds a [`TextStyle`] from a font spec (`family`, file path, or `family#wght=700,ital=1`).
    pub fn resolve_text_style(
        &mut self,
        opt_spec: Option<&str>,
        font_size: f32,
        line_height: f32,
        max_width: Option<f32>,
    ) -> Result<TextStyle, AssetError> {
        let mut style = TextStyle {
            font_size: font_size.max(1.0),
            line_height: line_height.max(font_size * 1.2),
            max_width,
            ..TextStyle::default()
        };
        let Some(spec) = opt_spec.filter(|s| !s.is_empty()) else {
            return Ok(style);
        };

        let (raw_name, axes) = match spec.find('#') {
            Some(idx) => (&spec[..idx], Some(&spec[idx + 1..])),
            None => (spec, None),
        };
        if let Some(axes_str) = axes {
            apply_font_axes(&mut style, axes_str);
        }
        if raw_name.is_empty() {
            return Ok(style);
        }

        if let Some(cached_family) = self.loaded_font_specs.get(raw_name) {
            style.family = cached_family.clone();
            return Ok(style);
        }

        let family = self.resolve_font_name(raw_name)?;
        if self.loaded_font_specs.len() >= FONT_SPECS_MAX {
            self.loaded_font_specs.clear();
        }
        self.loaded_font_specs
            .insert(raw_name.to_string(), family.clone());
        style.family = family;
        Ok(style)
    }

    /// Shapes and lays out `text` using Parley with `style` and `color`.
    pub fn layout_text(
        &mut self,
        text: &str,
        style: &TextStyle,
        color: peniko::Color,
    ) -> parley::Layout<peniko::Brush> {
        let font_size = style.font_size.max(1.0);
        let line_height = style.line_height.max(font_size);
        let variations: Vec<parley::FontVariation> = style
            .variations
            .iter()
            .filter(|v| v.value.is_finite())
            .map(|v| parley::FontVariation {
                tag: parley::setting::Tag::new(&v.tag),
                value: v.value,
            })
            .collect();

        let mut builder = self.text_engine.ranged_builder(text, 1.0, true);
        builder.push_default(parley::StyleProperty::FontSize(font_size));
        builder.push_default(parley::StyleProperty::LineHeight(
            parley::LineHeight::Absolute(line_height),
        ));
        builder.push_default(parley::StyleProperty::FontWeight(parley::FontWeight::new(
            f32::from(style.weight),
        )));
        if style.italic {
            builder.push_default(parley::StyleProperty::FontStyle(parley::FontStyle::Italic));
        }
        if let Some(family) = style.family.as_deref() {
            builder.push_default(parley::StyleProperty::FontFamily(
                parley::FontFamily::Source(Cow::Borrowed(family)),
            ));
        }
        if !variations.is_empty() {
            builder.push_default(parley::StyleProperty::FontVariations(
                parley::FontVariations::List(Cow::Owned(variations)),
            ));
        }
        builder.push_default(parley::StyleProperty::Brush(peniko::Brush::Solid(color)));

        let mut layout = builder.build(text);
        layout.break_all_lines(style.max_width);
        layout
    }

    /// Measures text layout bounds without rasterizing glyphs.
    pub fn measure_text(
        &mut self,
        text: &str,
        style: &TextStyle,
    ) -> Result<TextMetrics, AssetError> {
        let layout = self.layout_text(text, style, peniko::Color::WHITE);
        Ok(TextMetrics {
            width: layout.width(),
            height: layout.height(),
        })
    }

    /// Parses and caches an inline SVG string as a [`vello_svg::usvg::Tree`].
    ///
    /// # Errors
    /// Returns [`AssetError::Render2D`] if SVG parsing fails.
    pub fn load_svg_str(&mut self, svg: &str) -> Result<Arc<vello_svg::usvg::Tree>, AssetError> {
        let key = fnv1a_64(0, svg.as_bytes());
        if let Some(tree) = self.svg_trees.get(&key) {
            return Ok(Arc::clone(tree));
        }
        let tree = Arc::new(parse_svg(svg)?);
        if self.svg_trees.len() >= SVG_RECYCLE_THRESHOLD {
            self.svg_trees.clear();
        }
        self.svg_trees.insert(key, Arc::clone(&tree));
        Ok(tree)
    }

    /// Reads, parses, and caches an SVG file from disk as a [`vello_svg::usvg::Tree`].
    ///
    /// # Errors
    /// Returns [`AssetError::Io`] on read failure or [`AssetError::Render2D`] on parse failure.
    pub fn load_svg_path(
        &mut self,
        raw_path: &str,
    ) -> Result<Arc<vello_svg::usvg::Tree>, AssetError> {
        let resolved = self.resolve_path(raw_path);
        if let Some(tree) = self.svg_path_trees.get(&resolved) {
            return Ok(Arc::clone(tree));
        }
        let source = fs::read_to_string(&resolved)?;
        let tree = Arc::new(parse_svg(&source)?);
        if self.svg_path_trees.len() >= SVG_RECYCLE_THRESHOLD {
            self.svg_path_trees.clear();
        }
        self.svg_path_trees.insert(resolved, Arc::clone(&tree));
        Ok(tree)
    }

    pub fn clear_svgs(&mut self) {
        self.svg_trees.clear();
        self.svg_path_trees.clear();
    }

    pub fn maybe_recycle_svgs(&mut self) -> bool {
        let total = self
            .svg_trees
            .len()
            .saturating_add(self.svg_path_trees.len());
        if total >= SVG_RECYCLE_THRESHOLD {
            self.clear_svgs();
            return true;
        }
        false
    }

    /// Looks up a cached image or queues an off-thread decode without blocking.
    pub fn acquire_image(&mut self, raw_path: &str, max_dim_px: u32) -> AcquireImageResult<'_> {
        if max_dim_px == 0 || raw_path.is_empty() {
            return AcquireImageResult::Failed;
        }

        let bucket = image_size_bucket(max_dim_px);
        let resolved = self.resolve_path(raw_path);
        let key_hash = fnv1a_64(u64::from(bucket), resolved.as_os_str().as_encoded_bytes());

        if self.image_data_cache.contains_key(&key_hash) {
            self.image_data_tick = self.image_data_tick.wrapping_add(1);
            let tick = self.image_data_tick;
            if let Some(entry) = self.image_data_cache.get_mut(&key_hash) {
                entry.last_used = tick;
                let width = entry.image.width;
                let height = entry.image.height;
                return AcquireImageResult::Ready {
                    image: &entry.image,
                    width,
                    height,
                    cache_key: key_hash,
                };
            }
            return AcquireImageResult::Failed;
        }
        if self.failed_images.contains(&key_hash) {
            return AcquireImageResult::Failed;
        }

        self.ensure_image_loader();
        let Some(loader) = self.image_loader.as_ref() else {
            return AcquireImageResult::Failed;
        };
        match loader.request_resized(ImageLoadKey::new(key_hash), resolved, Some(bucket)) {
            LoadSubmitStatus::Queued | LoadSubmitStatus::AlreadyInFlight => {
                AcquireImageResult::Loading
            }
            LoadSubmitStatus::QueueFull => AcquireImageResult::Loading,
            LoadSubmitStatus::ShuttingDown => AcquireImageResult::Failed,
        }
    }

    /// Returns a cached GPU texture for `raw_path`, uploading from `image_data_cache` on demand.
    ///
    /// Used for full-window direct quad backdrops (such as wallpapers) so large images stay
    /// out of Vello's square image atlas.
    pub fn acquire_image_gpu(
        &mut self,
        ctx: &GpuContext,
        raw_path: &str,
        max_dim_px: u32,
    ) -> Option<(wgpu::TextureView, u32, u32)> {
        let (blob, width, height, cache_key) = match self.acquire_image(raw_path, max_dim_px) {
            AcquireImageResult::Ready {
                image,
                width,
                height,
                cache_key,
            } => (image.data.clone(), width, height, cache_key),
            AcquireImageResult::Loading | AcquireImageResult::Failed => return None,
        };
        if !self.image_cache.contains_key(&cache_key) {
            let decoded = ImageData::from_rgba(width, height, blob.as_ref().to_vec()).ok()?;
            self.image_cache
                .insert_image(ctx, cache_key, &decoded, ColorSpace::Linear, false)
                .ok()?;
        }
        let tex = self.image_cache.get(&cache_key)?;
        Some((tex.view().clone(), width, height))
    }

    /// Returns a cached image texture by its `TextureCache` key without issuing a load.
    pub fn get_cached_image(&mut self, key_hash: u64) -> Option<&GpuTexture> {
        self.image_cache.get(&key_hash)
    }

    /// Returns a cached CPU-backed [`peniko::ImageData`] by key without issuing a load.
    pub fn get_cached_image_data(&self, key_hash: u64) -> Option<&peniko::ImageData> {
        self.image_data_cache.get(&key_hash).map(|e| &e.image)
    }

    /// Inserts an externally constructed GPU texture (such as an imported DMA-BUF) into the cache.
    pub fn insert_external_image(
        &mut self,
        key_hash: u64,
        texture: GpuTexture,
        color_space: ColorSpace,
    ) -> TextureId {
        self.failed_images.remove(&key_hash);
        self.image_cache
            .insert_texture(key_hash, texture, color_space, false)
    }

    pub fn images_dirty(&self) -> bool {
        !self.pending_decoded.is_empty() || self.images_dirty.load(Ordering::Acquire)
    }

    /// Drains a bounded batch of decoded images into the CPU `peniko::ImageData` cache.
    /// Returns true if any changed.
    pub fn pump_images(&mut self, ctx: Option<&GpuContext>) -> bool {
        if self.images_dirty.swap(false, Ordering::AcqRel)
            && let Some(loader) = self.image_loader.as_ref()
        {
            loader.drain_completed(&mut self.pending_decoded);
        }
        if self.pending_decoded.is_empty() {
            return false;
        }

        let batch_count = self.pending_decoded.len().min(UPLOAD_BATCH_MAX);
        let max_dim = ctx.map_or(4096, |c| c.limits().max_texture_dimension_2d);
        let mut changed = false;

        for item in self.pending_decoded.drain(..batch_count) {
            let key_hash = item.key.raw();
            match item.result {
                Ok(img)
                    if img.width > 0
                        && img.height > 0
                        && img.width <= max_dim
                        && img.height <= max_dim =>
                {
                    let bytes = img.rgba.len();
                    let peniko_img = rgba_to_peniko_image(img.width, img.height, img.rgba);
                    insert_image_data(
                        &mut self.image_data_cache,
                        &mut self.image_data_bytes,
                        &mut self.image_data_tick,
                        key_hash,
                        peniko_img,
                        bytes,
                    );
                }
                Ok(img) => {
                    log::warn!(
                        "rejecting decoded image {}x{} (max dim {})",
                        img.width,
                        img.height,
                        max_dim
                    );
                    record_failed_image(&mut self.failed_images, key_hash);
                }
                Err(_) => {
                    record_failed_image(&mut self.failed_images, key_hash);
                }
            }
            changed = true;
        }

        if !self.pending_decoded.is_empty() {
            self.images_dirty.store(true, Ordering::Release);
            self.waker.wake();
        }
        changed
    }

    /// Stores or replaces an in-memory RGBA/ARGB pixmap under `key`.
    ///
    /// # Errors
    /// Returns [`AssetError`] if dimensions, data length, count, or byte budget are invalid.
    pub fn set_pixmap(
        &mut self,
        key: &str,
        width: u32,
        height: u32,
        data: &[u8],
        format: PixmapFormat,
    ) -> Result<(), AssetError> {
        if key.is_empty() {
            return Err(AssetError::InvalidPixmapKey);
        }
        if width == 0 || height == 0 || width > PIXMAP_DIM_PX_MAX || height > PIXMAP_DIM_PX_MAX {
            return Err(AssetError::InvalidPixmapSize);
        }
        let expected_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(AssetError::InvalidPixmapSize)?;
        if data.len() != expected_bytes {
            return Err(AssetError::InvalidPixmapData);
        }

        let prev_bytes = self.pixmaps.get(key).map_or(0, |p| p.pixels.len());
        if !self.pixmaps.contains_key(key) && self.pixmaps.len() >= PIXMAPS_MAX {
            return Err(AssetError::PixmapLimitReached);
        }
        let next_total = self
            .pixmap_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(expected_bytes);
        if next_total > PIXMAP_BUDGET_BYTES_MAX {
            return Err(AssetError::PixmapBudgetExceeded);
        }

        let mut pixels = vec![0u8; expected_bytes];
        match format {
            PixmapFormat::Rgba => pixels.copy_from_slice(data),
            PixmapFormat::Argb => {
                for (src, dst) in data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(pixels.as_chunks_mut::<4>().0.iter_mut())
                {
                    dst[0] = src[1];
                    dst[1] = src[2];
                    dst[2] = src[3];
                    dst[3] = src[0];
                }
            }
        }

        let image = rgba_to_peniko_image(width, height, pixels.clone());
        self.pixmap_gen = self.pixmap_gen.wrapping_add(1);
        self.pixmap_bytes = next_total;
        self.pixmaps.insert(
            key.to_string(),
            MemoryPixmap {
                width,
                height,
                pixels,
                image,
                generation: self.pixmap_gen,
            },
        );
        Ok(())
    }

    pub fn remove_pixmap(&mut self, key: &str) -> bool {
        self.pixmap_cache.remove(key);
        self.pixmap_generations.remove(key);
        if let Some(removed) = self.pixmaps.remove(key) {
            self.pixmap_bytes = self.pixmap_bytes.saturating_sub(removed.pixels.len());
            return true;
        }
        false
    }

    pub fn pixmap(&self, key: &str) -> Option<&MemoryPixmap> {
        self.pixmaps.get(key)
    }

    /// Returns a cheap cloned [`peniko::ImageData`] handle for the stored pixmap.
    pub fn pixmap_image(&self, key: &str) -> Option<peniko::ImageData> {
        self.pixmaps.get(key).map(|p| p.image.clone())
    }

    /// Uploads a stored `MemoryPixmap` to `TextureCache` on demand and returns its GPU texture.
    ///
    /// # Errors
    /// Returns [`AssetError`] if `key` is missing or GPU upload fails.
    pub fn acquire_pixmap_gpu(
        &mut self,
        ctx: &GpuContext,
        key: &str,
    ) -> Result<&GpuTexture, AssetError> {
        let Some(pixmap) = self.pixmaps.get(key) else {
            return Err(AssetError::PixmapNotFound);
        };
        let generation = pixmap.generation;
        let up_to_date = self.pixmap_generations.get(key).copied() == Some(generation)
            && self.pixmap_cache.contains_key(key);

        if !up_to_date {
            let img = ImageData::from_rgba(pixmap.width, pixmap.height, pixmap.pixels.clone())
                .map_err(|_| AssetError::InvalidPixmapData)?;
            let tex =
                GpuTexture::from_image(ctx, &img, ColorSpace::Linear, false, Some("hati-pixmap"))?;
            let _ =
                self.pixmap_cache
                    .insert_texture(key.to_string(), tex, ColorSpace::Linear, false);
            self.pixmap_generations.insert(key.to_string(), generation);
        }

        self.pixmap_cache.get(key).ok_or(AssetError::PixmapNotFound)
    }

    /// Extracts a Material You seed color from an image path relative to `base_dir`.
    ///
    /// # Errors
    /// Returns [`PaletteError`] on I/O or decode failure.
    pub fn extract_seed_color(&self, raw_path: &str) -> Result<[u8; 3], PaletteError> {
        palette::extract_seed_from_file(&self.base_dir, raw_path)
    }

    fn register_font_bytes(&mut self, bytes: Vec<u8>) -> Option<String> {
        let blob = peniko::Blob::new(Arc::new(bytes));
        let registered = self
            .text_engine
            .font_context_mut()
            .collection
            .register_fonts(blob, None);
        let (family_id, _) = registered.first()?;
        self.text_engine
            .font_context_mut()
            .collection
            .family_name(*family_id)
            .map(str::to_owned)
    }

    fn resolve_path(&self, raw_path: &str) -> PathBuf {
        let path = Path::new(raw_path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.base_dir.join(path)
        }
    }

    fn resolve_font_name(&mut self, raw_name: &str) -> Result<Option<String>, AssetError> {
        let candidate = self.resolve_path(raw_name);
        if candidate.is_file() {
            if let Ok(bytes) = fs::read(&candidate)
                && let Some(family) = self.register_font_bytes(bytes)
            {
                return Ok(Some(family));
            }
            return Ok(candidate
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_owned));
        }
        if let Some(path) = fontconfig::resolve_font_family(raw_name)
            && let Ok(bytes) = fs::read(&path)
            && let Some(family) = self.register_font_bytes(bytes)
        {
            return Ok(Some(family));
        }
        Ok(Some(raw_name.to_string()))
    }

    fn ensure_image_loader(&mut self) {
        if self.image_loader.is_some() {
            return;
        }
        let dirty = Arc::clone(&self.images_dirty);
        let waker = self.waker.clone();
        let config = AsyncImageLoaderConfig {
            workers: IMAGE_WORKERS,
            queue_capacity: IMAGE_QUEUE_CAPACITY,
            completed_capacity: IMAGE_QUEUE_CAPACITY,
        };
        self.image_loader = Some(AsyncImageLoader::with_wake(
            config,
            Arc::new(move || {
                dirty.store(true, Ordering::Release);
                waker.wake();
            }),
        ));
    }
}

fn insert_image_data(
    cache: &mut HashMap<u64, CachedImageData>,
    total_bytes: &mut usize,
    tick: &mut u64,
    key_hash: u64,
    image: peniko::ImageData,
    bytes: usize,
) {
    *tick = tick.wrapping_add(1);
    if let Some(prev) = cache.insert(
        key_hash,
        CachedImageData {
            image,
            bytes,
            last_used: *tick,
        },
    ) {
        *total_bytes = total_bytes.saturating_sub(prev.bytes);
    }
    *total_bytes = total_bytes.saturating_add(bytes);

    while (cache.len() > IMAGE_ENTRIES_MAX || *total_bytes > IMAGE_DATA_BUDGET_BYTES_MAX)
        && cache.len() > 1
    {
        let victim = cache
            .iter()
            .filter(|&(&k, _)| k != key_hash)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(&k, _)| k);
        let Some(victim_key) = victim else {
            break;
        };
        if let Some(removed) = cache.remove(&victim_key) {
            *total_bytes = total_bytes.saturating_sub(removed.bytes);
        }
    }
}

fn rgba_to_peniko_image(width: u32, height: u32, rgba: Vec<u8>) -> peniko::ImageData {
    peniko::ImageData {
        data: peniko::Blob::new(Arc::new(rgba)),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width,
        height,
    }
}

fn record_failed_image(failed_images: &mut HashSet<u64>, key_hash: u64) {
    if failed_images.len() >= FAILED_IMAGES_MAX {
        failed_images.clear();
    }
    failed_images.insert(key_hash);
}

fn apply_font_axes(style: &mut TextStyle, axes_str: &str) {
    for part in axes_str.split(',') {
        let Some((raw_key, raw_val)) = part.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let Ok(value) = raw_val.trim().parse::<f32>() else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        match key {
            "wght" => {
                style.weight = value.round().clamp(100.0, 900.0) as u16;
                style.variations.push(FontVariation::weight(value));
            }
            "ital" => {
                style.italic = value >= 0.5;
                style.variations.push(FontVariation::new(*b"ital", value));
            }
            tag if tag.len() == 4 && tag.is_ascii() => {
                let bytes = tag.as_bytes();
                style.variations.push(FontVariation::new(
                    [bytes[0], bytes[1], bytes[2], bytes[3]],
                    value,
                ));
            }
            _ => {}
        }
    }
}

fn image_size_bucket(max_dim_px: u32) -> u32 {
    if max_dim_px <= 128 {
        128
    } else if max_dim_px <= 256 {
        256
    } else if max_dim_px <= 512 {
        512
    } else if max_dim_px <= 1024 {
        1024
    } else if max_dim_px <= 1920 {
        1920
    } else if max_dim_px <= 2048 {
        2048
    } else {
        4096
    }
}

fn fnv1a_64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use hati_core::{Reactor, ReactorOptions};

    fn test_waker() -> (Reactor, Waker) {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .unwrap();
        let waker = reactor.waker();
        (reactor, waker)
    }

    #[test]
    fn pixmap_argb_conversion_and_gpu_upload() {
        let (_reactor, waker) = test_waker();
        let mut assets = UiAssets::new(waker);

        // ARGB: [A=255, R=10, G=20, B=30] -> RGBA: [10, 20, 30, 255]
        assets
            .set_pixmap("icon", 1, 1, &[255, 10, 20, 30], PixmapFormat::Argb)
            .unwrap();
        let stored = assets.pixmap("icon").unwrap();
        assert_eq!(stored.pixels, vec![10, 20, 30, 255]);
        assert_eq!(stored.image.width, 1);
        assert_eq!(stored.image.height, 1);

        if let Ok(ctx) = GpuContext::new_headless(mani::gpu::GpuConfig::default()) {
            let tex = assets.acquire_pixmap_gpu(&ctx, "icon").unwrap();
            assert_eq!(tex.size(), (1, 1));
            let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
        }

        assert!(assets.remove_pixmap("icon"));
        assert!(assets.pixmap("icon").is_none());
    }

    #[test]
    fn font_axes_parse_weight_italic_and_custom_tags() {
        let mut style = TextStyle::default();
        apply_font_axes(&mut style, "wght=700,ital=1,opsz=24");
        assert_eq!(style.weight, 700);
        assert!(style.italic);
        assert_eq!(style.variations.len(), 3);
        assert_eq!(style.variations[2], FontVariation::new(*b"opsz", 24.0));
    }

    #[test]
    fn svg_tree_parses_and_caches_inline() {
        let (_reactor, waker) = test_waker();
        let mut assets = UiAssets::new(waker);
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#fff"/></svg>"##;
        let first = assets.load_svg_str(svg).unwrap();
        let second = assets.load_svg_str(svg).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
    }
}

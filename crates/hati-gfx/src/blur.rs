//! GPU Dual Kawase blur engine backed by `mani::render2d::KawaseBlur`,
//! `mani::gpu::TransientTexturePool`, and `mani::gpu::TextureCache`.

use std::num::NonZeroU32;
use std::sync::Arc;

use mani::core::ColorSpace;
use mani::gpu::{
    GpuContext, GpuTexture, PooledTexture, TextureCache, TransientTextureDesc, TransientTexturePool,
};
use mani::render2d::{Error2D, FullscreenPass, KawaseBlur};
use mani::shader::ShaderRegistry;

pub const BLUR_RADIUS_PX_MAX: f32 = 256.0;
const BLUR_CACHE_ENTRIES_MAX: usize = 64;
const BLUR_CACHE_BYTES_MAX: usize = 64 * 1024 * 1024;
pub const BLUR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct BlurCacheKey {
    source_key: u64,
    radius_bucket: u32,
}

/// Dual Kawase blur engine with transient single-encoder passes and LRU caching for static images.
#[derive(Debug)]
pub struct BlurEngine {
    kawase: KawaseBlur,
    cache: TextureCache<BlurCacheKey>,
}

impl BlurEngine {
    /// Registers Dual Kawase blur shaders in `shaders` and initializes the bounded texture cache.
    ///
    /// # Errors
    /// Returns [`Error2D`] if the Kawase shaders fail to compile.
    pub fn new(shaders: &mut ShaderRegistry) -> Result<Self, Error2D> {
        Ok(Self {
            kawase: KawaseBlur::new(shaders)?,
            cache: TextureCache::new(BLUR_CACHE_ENTRIES_MAX, BLUR_CACHE_BYTES_MAX),
        })
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    /// Acquires a pooled texture and encodes a Dual Kawase blur into `encoder`.
    ///
    /// Allocates zero per-frame GPU textures once `pool` is warmed up and performs no queue submit.
    #[allow(clippy::too_many_arguments)]
    pub fn blur_transient_into(
        &self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        shaders: &ShaderRegistry,
        fullscreen: &mut FullscreenPass,
        pool: &mut TransientTexturePool,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<Arc<PooledTexture>, Error2D> {
        let Some(w) = NonZeroU32::new(width) else {
            return Err(Error2D::InvalidDimensions { width, height });
        };
        let Some(h) = NonZeroU32::new(height) else {
            return Err(Error2D::InvalidDimensions { width, height });
        };

        let target = pool.acquire(
            ctx,
            TransientTextureDesc {
                width: w,
                height: h,
                format: BLUR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
            },
        );
        self.blur_into_view(
            ctx,
            encoder,
            shaders,
            fullscreen,
            pool,
            src_view,
            &target.view,
            width,
            height,
            radius_px,
        )?;
        Ok(target)
    }

    /// Encodes a Dual Kawase blur from `src_view` into `dst_view` on the caller's `encoder`.
    #[allow(clippy::too_many_arguments)]
    pub fn blur_into_view(
        &self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        shaders: &ShaderRegistry,
        fullscreen: &mut FullscreenPass,
        pool: &mut TransientTexturePool,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<(), Error2D> {
        if width == 0 || height == 0 {
            return Err(Error2D::InvalidDimensions { width, height });
        }
        let clamped = radius_px.clamp(0.5, BLUR_RADIUS_PX_MAX);
        let (passes, offset) = radius_to_kawase(clamped);
        self.kawase.apply(
            ctx,
            encoder,
            shaders,
            fullscreen,
            pool,
            src_view,
            (width, height),
            dst_view,
            BLUR_FORMAT,
            passes,
            offset,
        )
    }

    /// Returns a cached blurred texture for `(source_key, radius_px)`, encoding into `encoder` on miss.
    #[allow(clippy::too_many_arguments)]
    pub fn blur_cached_into(
        &mut self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        shaders: &ShaderRegistry,
        fullscreen: &mut FullscreenPass,
        pool: &mut TransientTexturePool,
        source_key: u64,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<&GpuTexture, Error2D> {
        if width == 0 || height == 0 {
            return Err(Error2D::InvalidDimensions { width, height });
        }
        let clamped = radius_px.clamp(0.5, BLUR_RADIUS_PX_MAX);
        let key = BlurCacheKey {
            source_key,
            radius_bucket: (clamped * 2.0).round() as u32,
        };
        if self.cache.contains_key(&key) {
            return self
                .cache
                .get(&key)
                .ok_or(Error2D::InvalidDimensions { width, height });
        }

        let out_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("hati-blur-cached"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BLUR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let gpu_tex = GpuTexture::from_texture(out_tex);
        self.blur_into_view(
            ctx,
            encoder,
            shaders,
            fullscreen,
            pool,
            src_view,
            gpu_tex.view(),
            width,
            height,
            clamped,
        )?;
        let _ = self
            .cache
            .insert_texture(key, gpu_tex, ColorSpace::Linear, false);
        self.cache
            .get(&key)
            .ok_or(Error2D::InvalidDimensions { width, height })
    }

    /// Standalone convenience wrapper that creates and submits one encoder only on cache miss.
    #[allow(clippy::too_many_arguments)]
    pub fn blur_cached(
        &mut self,
        ctx: &GpuContext,
        shaders: &ShaderRegistry,
        fullscreen: &mut FullscreenPass,
        pool: &mut TransientTexturePool,
        source_key: u64,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<&GpuTexture, Error2D> {
        if width == 0 || height == 0 {
            return Err(Error2D::InvalidDimensions { width, height });
        }
        let clamped = radius_px.clamp(0.5, BLUR_RADIUS_PX_MAX);
        let key = BlurCacheKey {
            source_key,
            radius_bucket: (clamped * 2.0).round() as u32,
        };
        if self.cache.contains_key(&key) {
            return self
                .cache
                .get(&key)
                .ok_or(Error2D::InvalidDimensions { width, height });
        }

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-kawase-blur-cached"),
            });
        fullscreen.begin_frame();
        self.blur_cached_into(
            ctx,
            &mut encoder,
            shaders,
            fullscreen,
            pool,
            source_key,
            src_view,
            width,
            height,
            clamped,
        )?;
        ctx.queue().submit(std::iter::once(encoder.finish()));
        self.cache
            .get(&key)
            .ok_or(Error2D::InvalidDimensions { width, height })
    }
}

fn radius_to_kawase(radius_px: f32) -> (u32, f32) {
    let passes = (radius_px.log2().ceil() as i32).clamp(1, 7) as u32;
    let scale = (1u32 << passes) as f32;
    let offset = (radius_px / scale).clamp(0.25, 3.0);
    (passes, offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mani::gpu::GpuConfig;

    #[test]
    fn blur_engine_caches_by_key_and_reuses_transient_pool() {
        let Ok(ctx) = GpuContext::new_headless(GpuConfig::default()) else {
            return;
        };
        let mut shaders = ShaderRegistry::new();
        let mut fullscreen = FullscreenPass::new(&ctx);
        let mut pool = TransientTexturePool::default();
        let mut engine = BlurEngine::new(&mut shaders).unwrap();

        let src_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("test-blur-src"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BLUR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let _ = engine
            .blur_cached(
                &ctx,
                &shaders,
                &mut fullscreen,
                &mut pool,
                42,
                &src_view,
                64,
                64,
                16.0,
            )
            .unwrap();
        assert_eq!(engine.cached_count(), 1);
        let _ = engine
            .blur_cached(
                &ctx,
                &shaders,
                &mut fullscreen,
                &mut pool,
                42,
                &src_view,
                64,
                64,
                16.0,
            )
            .unwrap();
        assert_eq!(engine.cached_count(), 1);

        pool.begin_frame();
        fullscreen.begin_frame();
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-blur-transient"),
            });
        let pooled = engine
            .blur_transient_into(
                &ctx,
                &mut encoder,
                &shaders,
                &mut fullscreen,
                &mut pool,
                &src_view,
                64,
                64,
                12.0,
            )
            .unwrap();
        assert_eq!(
            (pooled.desc.width.get(), pooled.desc.height.get()),
            (64, 64)
        );
        ctx.queue().submit(std::iter::once(encoder.finish()));
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
    }
}

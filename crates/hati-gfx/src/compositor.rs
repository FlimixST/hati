//! Shared WebGPU compositor managing Wayland `SurfaceTarget`s, single-frame
//! rendering (3D backdrop + transient Kawase blur + Vello 2D UI), and offscreen readback.

use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;
use std::sync::{Arc, mpsc};

use bytemuck::{Pod, Zeroable};
use hati_core::WindowId;
use mani::gpu::{
    BlendMode, GpuConfig, GpuContext, GpuError, GpuTexture, PooledTexture, SamplerKey,
    SurfaceConfig, SurfaceTarget, TransientTextureDesc, TransientTexturePool,
};
use mani::render2d::{Error2D, FullscreenPass, Renderer2D, peniko, vello};
use mani::shader::{ShaderError, ShaderId, ShaderRegistry};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use thiserror::Error;

use crate::blur::{BLUR_FORMAT, BlurEngine};
use crate::canvas_shader::{CanvasShaderPass, CanvasShaderUniform};

const GPU_MEM_BLOCK_MIN_BYTES: u64 = 8 * 1024 * 1024;
const GPU_MEM_BLOCK_MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) const OFFSCREEN_DIM_MAX: u32 = 8192;
const CACHED_EXTERNALS_MAX: usize = 64;

const WGSL_BLIT: &str = r#"
// #import "mani::fullscreen"

struct BlitUniform {
    premultiply: u32,
    force_opaque: u32,
    _pad0: u32,
    _pad1: u32,
    uv_rect: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: BlitUniform;
@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let uv = mix(params.uv_rect.xy, params.uv_rect.zw, in.uv);
    var c = textureSample(src_tex, src_sampler, uv);
    if (params.force_opaque != 0u) {
        c.a = 1.0;
    } else if (params.premultiply != 0u) {
        c = vec4<f32>(c.rgb * c.a, c.a);
    }
    return c;
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlitUniform {
    premultiply: u32,
    force_opaque: u32,
    _pad0: u32,
    _pad1: u32,
    uv_rect: [f32; 4],
}

const _: () = assert!(size_of::<BlitUniform>() == 32);

#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("gpu error: {0}")]
    Gpu(#[from] GpuError),
    #[error("2d render error: {0}")]
    Render2D(#[from] Error2D),
    #[error("shader error: {0}")]
    Shader(#[from] ShaderError),
    #[error("invalid render dimensions")]
    InvalidDimensions,
    #[error("null native surface handle")]
    NullSurfaceHandle,
    #[error("window surface not found")]
    SurfaceNotFound,
    #[error("gpu context unavailable")]
    ContextUnavailable,
    #[error("gpu readback failed")]
    ReadbackFailed,
    #[error("backdrop hook failed: {0}")]
    Backdrop(String),
    #[error("invalid canvas shader: {0}")]
    InvalidCanvasShader(String),
}

/// Callback invoked inside `render_window` to draw a 3D or custom backdrop onto the surface.
pub type BackdropHook<'a> = dyn FnMut(
        &GpuContext,
        &mut ShaderRegistry,
        &mut FullscreenPass,
        ShaderId,
        &mut wgpu::CommandEncoder,
        &wgpu::TextureView,
        wgpu::TextureFormat,
        u32,
        u32,
        bool,
    ) -> Result<(), CompositorError>
    + 'a;

struct PendingBlur {
    src_view: wgpu::TextureView,
    target: Arc<PooledTexture>,
    width: u32,
    height: u32,
    radius_px: f32,
}

struct CachedExternalImage {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    image: peniko::ImageData,
    width: u32,
    height: u32,
    revision: u64,
}

/// Split-borrow handle allowing callers to queue transient Kawase blurs while holding `&GpuContext`.
pub struct BlurQueue<'a> {
    transient_pool: &'a mut TransientTexturePool,
    pending_blurs: &'a mut Vec<PendingBlur>,
}

impl BlurQueue<'_> {
    /// Queues a transient Dual Kawase blur into the next `render_window` submission.
    ///
    /// # Errors
    /// Returns [`CompositorError::InvalidDimensions`] when width or height is zero.
    pub fn queue(
        &mut self,
        ctx: &GpuContext,
        src_view: wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<GpuTexture, CompositorError> {
        let Some(w) = NonZeroU32::new(width) else {
            return Err(CompositorError::InvalidDimensions);
        };
        let Some(h) = NonZeroU32::new(height) else {
            return Err(CompositorError::InvalidDimensions);
        };
        let target = self.transient_pool.acquire(
            ctx,
            TransientTextureDesc {
                width: w,
                height: h,
                format: BLUR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
            },
        );
        let view = target
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let handle = GpuTexture::from_external_view(view, width, height, BLUR_FORMAT);
        self.pending_blurs.push(PendingBlur {
            src_view,
            target,
            width,
            height,
            radius_px,
        });
        Ok(handle)
    }
}

/// Snapshot of GPU and surface memory usage owned by [`Compositor`].
#[derive(Debug, Default)]
pub struct CompositorMemStats {
    pub surface_count: usize,
    pub surface_est_bytes: u64,
    pub cached_external_count: usize,
    pub cached_external_bytes: u64,
    pub allocator: Option<wgpu::AllocatorReport>,
}

/// Shared WebGPU context, shader registry, blur engine, Vello 2D renderer, and Wayland surfaces.
pub struct Compositor {
    ctx: Option<GpuContext>,
    shaders: ShaderRegistry,
    blit_shader: ShaderId,
    transient_pool: TransientTexturePool,
    fullscreen: Option<FullscreenPass>,
    canvas_shader_pass: Option<CanvasShaderPass>,
    renderer_2d: Option<Renderer2D>,
    blur_engine: Option<BlurEngine>,
    surfaces: HashMap<WindowId, SurfaceTarget<'static>>,
    cached_externals: HashMap<u64, CachedExternalImage>,
    pending_blurs: Vec<PendingBlur>,
    ui_time_sec: f32,
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compositor {
    pub fn new() -> Self {
        let mut shaders = ShaderRegistry::new();
        let blit_shader = shaders.register_source("hati_blit", WGSL_BLIT);
        Self {
            ctx: None,
            shaders,
            blit_shader,
            transient_pool: TransientTexturePool::default(),
            fullscreen: None,
            canvas_shader_pass: None,
            renderer_2d: None,
            blur_engine: None,
            surfaces: HashMap::new(),
            cached_externals: HashMap::new(),
            pending_blurs: Vec::new(),
            ui_time_sec: 0.0,
        }
    }

    /// Destroys all surfaces and GPU resources in safe teardown order.
    pub fn shutdown(&mut self) {
        self.clear_cached_external_images();
        self.pending_blurs.clear();
        self.surfaces.clear();
        if let Some(ctx) = self.ctx.as_ref() {
            let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
        }
        self.blur_engine = None;
        self.renderer_2d = None;
        self.canvas_shader_pass = None;
        self.fullscreen = None;
        self.transient_pool.clear();
        self.ctx = None;
    }

    pub fn context(&self) -> Option<&GpuContext> {
        self.ctx.as_ref()
    }

    pub fn shaders(&self) -> &ShaderRegistry {
        &self.shaders
    }

    pub fn shaders_mut(&mut self) -> &mut ShaderRegistry {
        &mut self.shaders
    }

    pub fn blit_shader(&self) -> ShaderId {
        self.blit_shader
    }

    pub fn set_ui_time(&mut self, time_sec: f32) {
        self.ui_time_sec = time_sec;
    }

    pub fn ui_time(&self) -> f32 {
        self.ui_time_sec
    }

    pub fn renderer_2d(&self) -> Option<&Renderer2D> {
        self.renderer_2d.as_ref()
    }

    /// Lazily initializes the GPU context and returns a mutable reference to [`Renderer2D`].
    ///
    /// # Errors
    /// Returns [`CompositorError`] if GPU or Vello initialization fails.
    pub fn renderer_2d_mut(&mut self) -> Result<&mut Renderer2D, CompositorError> {
        self.ensure_context()?;
        self.ensure_2d_pipelines()?;
        self.renderer_2d
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)
    }

    /// Registers an external `Rgba8Unorm` (`COPY_SRC`) texture so it can be drawn in a `vello::Scene`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if GPU or Vello initialization fails.
    pub fn register_external_texture(
        &mut self,
        texture: wgpu::Texture,
    ) -> Result<peniko::ImageData, CompositorError> {
        Ok(self.renderer_2d_mut()?.register_texture(texture))
    }

    /// Unregisters a texture previously registered with [`Self::register_external_texture`].
    pub fn unregister_external_texture(&mut self, handle: peniko::ImageData) {
        if let Some(r2d) = self.renderer_2d.as_mut() {
            r2d.unregister_texture(handle);
        }
    }

    /// Marks an override texture dirty so Vello re-copies it into its image atlas on the next render.
    pub fn mark_external_texture_dirty(&mut self, image: &peniko::ImageData) {
        if let Some(r2d) = self.renderer_2d.as_mut() {
            r2d.mark_override_image_dirty(image);
        }
    }

    /// Blits `src_view` into a persistent `Rgba8Unorm` external Vello texture keyed by `key`.
    ///
    /// Reuses the same `Blob` ID across frames while `(width_px, height_px)` stays unchanged.
    /// When `revision` matches the already-blitted revision, returns the cached handle with no
    /// GPU work or atlas re-upload.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if dimensions are invalid or GPU initialization fails.
    pub fn blit_cached_external_image(
        &mut self,
        key: u64,
        src_view: &wgpu::TextureView,
        width_px: u32,
        height_px: u32,
        force_opaque: bool,
        revision: u64,
    ) -> Result<peniko::ImageData, CompositorError> {
        if width_px == 0 || height_px == 0 {
            return Err(CompositorError::InvalidDimensions);
        }
        self.ensure_context()?;
        self.ensure_2d_pipelines()?;

        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let max_dim = OFFSCREEN_DIM_MAX.min(ctx.limits().max_texture_dimension_2d.max(1));
        let w = width_px.min(max_dim);
        let h = height_px.min(max_dim);

        if let Some(entry) = self.cached_externals.get(&key)
            && entry.width == w
            && entry.height == h
            && entry.revision == revision
        {
            return Ok(entry.image.clone());
        }

        let needs_alloc = self
            .cached_externals
            .get(&key)
            .is_none_or(|entry| entry.width != w || entry.height != h);

        if needs_alloc {
            if self.cached_externals.len() >= CACHED_EXTERNALS_MAX
                && !self.cached_externals.contains_key(&key)
            {
                self.clear_cached_external_images();
            } else if let Some(prev) = self.cached_externals.remove(&key)
                && let Some(r2d) = self.renderer_2d.as_mut()
            {
                r2d.unregister_texture(prev.image);
            }

            let ctx = self
                .ctx
                .as_ref()
                .ok_or(CompositorError::ContextUnavailable)?;
            let texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("hati-cached-external"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let r2d = self
                .renderer_2d
                .as_mut()
                .ok_or(CompositorError::ContextUnavailable)?;
            let image = r2d.register_texture(texture.clone());
            self.cached_externals.insert(
                key,
                CachedExternalImage {
                    _texture: texture,
                    view,
                    image,
                    width: w,
                    height: h,
                    revision: u64::MAX,
                },
            );
        }

        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let fullscreen = self
            .fullscreen
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        let entry = self
            .cached_externals
            .get_mut(&key)
            .ok_or(CompositorError::ContextUnavailable)?;
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-cached-external-blit"),
            });
        encode_blit(
            ctx,
            &self.shaders,
            fullscreen,
            self.blit_shader,
            &mut encoder,
            src_view,
            &entry.view,
            wgpu::TextureFormat::Rgba8Unorm,
            false,
            force_opaque,
        )?;
        ctx.queue().submit(std::iter::once(encoder.finish()));
        entry.revision = revision;

        let image = entry.image.clone();
        if let Some(r2d) = self.renderer_2d.as_mut() {
            r2d.mark_override_image_dirty(&image);
        }
        Ok(image)
    }

    /// Returns a cached external image handle if already registered under `key`.
    pub fn get_cached_external_image(&self, key: u64) -> Option<peniko::ImageData> {
        self.cached_externals.get(&key).map(|e| e.image.clone())
    }

    /// Unregisters and drops all cached external textures created via [`Self::blit_cached_external_image`].
    pub fn clear_cached_external_images(&mut self) {
        if let Some(r2d) = self.renderer_2d.as_mut() {
            for (_, entry) in self.cached_externals.drain() {
                r2d.unregister_texture(entry.image);
            }
        } else {
            self.cached_externals.clear();
        }
    }

    /// Renders a registered 2D WGSL fragment shader into a pooled `Rgba8Unorm` texture and
    /// registers it as an external Vello image.
    ///
    /// Callers must pass the returned handle to [`Self::unregister_external_texture`] after
    /// `render_window` or `render_offscreen`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if dimensions are zero, shader validation or compilation
    /// fails, or GPU initialization fails.
    pub fn render_canvas_shader(
        &mut self,
        shader_id: ShaderId,
        width_px: u32,
        height_px: u32,
        uniform: &CanvasShaderUniform,
    ) -> Result<peniko::ImageData, CompositorError> {
        self.ensure_context()?;
        self.ensure_2d_pipelines()?;

        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let fullscreen = self
            .fullscreen
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        let pass = self
            .canvas_shader_pass
            .get_or_insert_with(|| CanvasShaderPass::new(ctx, fullscreen));
        let target = pass.render(
            ctx,
            &self.shaders,
            fullscreen,
            &mut self.transient_pool,
            shader_id,
            width_px,
            height_px,
            uniform,
        )?;
        let r2d = self
            .renderer_2d
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        Ok(r2d.register_texture(target.texture.clone()))
    }

    /// Lazily initializes the headless-first `GpuContext`.
    ///
    /// # Errors
    /// Returns [`CompositorError::Gpu`] if no compatible GPU adapter/device is available.
    pub fn ensure_context(&mut self) -> Result<&GpuContext, CompositorError> {
        if self.ctx.is_none() {
            let config = GpuConfig {
                memory_hints: wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: GPU_MEM_BLOCK_MIN_BYTES
                        ..GPU_MEM_BLOCK_MAX_BYTES,
                },
                ..GpuConfig::default()
            };
            self.ctx = Some(GpuContext::new_headless(config)?);
        }
        self.ctx.as_ref().ok_or(CompositorError::ContextUnavailable)
    }

    /// Lazily initializes `GpuContext` and returns both the context and mutable `ShaderRegistry`.
    ///
    /// # Errors
    /// Returns [`CompositorError::Gpu`] if GPU initialization fails.
    pub fn ensure_context_and_shaders(
        &mut self,
    ) -> Result<(&GpuContext, &mut ShaderRegistry), CompositorError> {
        if self.ctx.is_none() {
            let config = GpuConfig {
                memory_hints: wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: GPU_MEM_BLOCK_MIN_BYTES
                        ..GPU_MEM_BLOCK_MAX_BYTES,
                },
                ..GpuConfig::default()
            };
            self.ctx = Some(GpuContext::new_headless(config)?);
        }
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        Ok((ctx, &mut self.shaders))
    }

    /// Returns live surface, cached external texture, and `wgpu` allocator memory stats.
    pub fn memory_stats(&self) -> CompositorMemStats {
        let surface_est_bytes: u64 = self
            .surfaces
            .values()
            .map(|s| {
                let (w, h) = s.size();
                u64::from(w) * u64::from(h) * 4 * 2
            })
            .sum();
        let cached_external_bytes: u64 = self
            .cached_externals
            .values()
            .map(|e| u64::from(e.width) * u64::from(e.height) * 4)
            .sum();
        let allocator = self
            .ctx
            .as_ref()
            .and_then(|ctx| ctx.device().generate_allocator_report());
        CompositorMemStats {
            surface_count: self.surfaces.len(),
            surface_est_bytes,
            cached_external_count: self.cached_externals.len(),
            cached_external_bytes,
            allocator,
        }
    }

    /// Creates or resizes a Wayland `SurfaceTarget` keyed by `id`.
    ///
    /// # Safety
    /// `raw_display_ptr` and `raw_surface_ptr` must remain valid until [`Self::destroy_surface`]
    /// is called for `id` (or the compositor is shut down).
    ///
    /// # Errors
    /// Returns [`CompositorError`] if handles are null or surface configuration fails.
    pub unsafe fn ensure_surface(
        &mut self,
        id: WindowId,
        raw_display_ptr: *mut c_void,
        raw_surface_ptr: *mut c_void,
        width_px: u32,
        height_px: u32,
    ) -> Result<(), CompositorError> {
        let Some(display_nn) = NonNull::new(raw_display_ptr) else {
            return Err(CompositorError::NullSurfaceHandle);
        };
        let Some(surface_nn) = NonNull::new(raw_surface_ptr) else {
            return Err(CompositorError::NullSurfaceHandle);
        };
        self.ensure_context()?;
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let max_dim = ctx.limits().max_texture_dimension_2d.max(1);
        let w = width_px.clamp(1, max_dim);
        let h = height_px.clamp(1, max_dim);

        if let Some(existing) = self.surfaces.get_mut(&id) {
            if existing.size() != (w, h) {
                existing.resize(ctx, w, h)?;
            }
            return Ok(());
        }

        let mut config = SurfaceConfig::new(w, h)?;
        config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        config.present_mode = wgpu::PresentMode::Fifo;
        config.srgb = false;

        let raw_display_handle = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_nn));
        let raw_window_handle = RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_nn));

        // SAFETY: Caller guarantees Wayland display and surface outlive SurfaceTarget.
        let surface = unsafe {
            ctx.instance()
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display_handle),
                    raw_window_handle,
                })
                .map_err(GpuError::from)?
        };
        let target = SurfaceTarget::from_surface(ctx, surface, config)?;
        self.surfaces.insert(id, target);
        Ok(())
    }

    /// Resizes an existing window surface.
    ///
    /// # Errors
    /// Returns [`CompositorError::SurfaceNotFound`] if `id` has no surface.
    pub fn resize_surface(
        &mut self,
        id: WindowId,
        width_px: u32,
        height_px: u32,
    ) -> Result<(), CompositorError> {
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let max_dim = ctx.limits().max_texture_dimension_2d.max(1);
        let w = width_px.clamp(1, max_dim);
        let h = height_px.clamp(1, max_dim);
        let target = self
            .surfaces
            .get_mut(&id)
            .ok_or(CompositorError::SurfaceNotFound)?;
        target.resize(ctx, w, h)?;
        Ok(())
    }

    /// Drops the `wgpu::Surface` for `id` and drains GPU work so the caller can safely
    /// destroy the underlying `wl_surface` immediately afterwards.
    pub fn destroy_surface(&mut self, id: WindowId) {
        if self.surfaces.remove(&id).is_some()
            && let Some(ctx) = self.ctx.as_ref()
        {
            let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
        }
    }

    pub fn has_surface(&self, id: WindowId) -> bool {
        self.surfaces.contains_key(&id)
    }

    pub fn surface_size(&self, id: WindowId) -> Option<(u32, u32)> {
        self.surfaces.get(&id).map(SurfaceTarget::size)
    }

    /// Returns `&GpuContext` alongside a mutable [`BlurQueue`] via disjoint field borrows.
    pub fn context_and_blur_queue(&mut self) -> Option<(&GpuContext, BlurQueue<'_>)> {
        let ctx = self.ctx.as_ref()?;
        Some((
            ctx,
            BlurQueue {
                transient_pool: &mut self.transient_pool,
                pending_blurs: &mut self.pending_blurs,
            },
        ))
    }

    /// Queues a transient Kawase blur to execute before the next `render_window` Vello pass.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if dimensions are zero or GPU context is unavailable.
    pub fn queue_transient_blur(
        &mut self,
        src_view: wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<GpuTexture, CompositorError> {
        let Some(w) = NonZeroU32::new(width) else {
            return Err(CompositorError::InvalidDimensions);
        };
        let Some(h) = NonZeroU32::new(height) else {
            return Err(CompositorError::InvalidDimensions);
        };
        self.ensure_context()?;
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let target = self.transient_pool.acquire(
            ctx,
            TransientTextureDesc {
                width: w,
                height: h,
                format: BLUR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
            },
        );
        let view = target
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let handle = GpuTexture::from_external_view(view, width, height, BLUR_FORMAT);
        self.pending_blurs.push(PendingBlur {
            src_view,
            target,
            width,
            height,
            radius_px,
        });
        Ok(handle)
    }

    /// Blurs a static image and caches the result in `BlurEngine`'s `TextureCache`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if GPU or blur initialization fails.
    pub fn blur_image_cached(
        &mut self,
        source_key: u64,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Result<&GpuTexture, CompositorError> {
        self.ensure_context()?;
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let fullscreen = self
            .fullscreen
            .get_or_insert_with(|| FullscreenPass::new(ctx));
        if self.blur_engine.is_none() {
            self.blur_engine = Some(BlurEngine::new(&mut self.shaders)?);
        }
        let engine = self
            .blur_engine
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        Ok(engine.blur_cached(
            ctx,
            &self.shaders,
            fullscreen,
            &mut self.transient_pool,
            source_key,
            src_view,
            width,
            height,
            radius_px,
        )?)
    }

    /// Renders queued transient blurs, optional 3D/custom backdrop, and a `vello::Scene`
    /// onto window `id`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the window surface is missing or GPU submission fails.
    pub fn render_window(
        &mut self,
        id: WindowId,
        scene: &vello::Scene,
        backdrop: Option<&mut BackdropHook<'_>>,
    ) -> Result<(), CompositorError> {
        self.ensure_context()?;
        self.ensure_2d_pipelines()?;

        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let target = self
            .surfaces
            .get(&id)
            .ok_or(CompositorError::SurfaceNotFound)?;
        let (w, h) = target.size();
        let format = target.format();
        let premul = target.alpha_mode() == wgpu::CompositeAlphaMode::PreMultiplied;

        let frame = target.acquire(ctx)?;
        let back_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let fullscreen = self
            .fullscreen
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        fullscreen.begin_frame();

        if !self.pending_blurs.is_empty() {
            if self.blur_engine.is_none() {
                self.blur_engine = Some(BlurEngine::new(&mut self.shaders)?);
            }
            let engine = self
                .blur_engine
                .as_ref()
                .ok_or(CompositorError::ContextUnavailable)?;
            let mut blur_encoder =
                ctx.device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("hati-window-blur"),
                    });
            for job in self.pending_blurs.drain(..) {
                engine.blur_into_view(
                    ctx,
                    &mut blur_encoder,
                    &self.shaders,
                    fullscreen,
                    &mut self.transient_pool,
                    &job.src_view,
                    &job.target.view,
                    job.width,
                    job.height,
                    job.radius_px,
                )?;
            }
            // Submit pending blurs before Vello submits compute passes that may sample them.
            ctx.queue().submit(std::iter::once(blur_encoder.finish()));
        }

        let params = vello::RenderParams {
            base_color: peniko::Color::TRANSPARENT,
            width: w,
            height: h,
            antialiasing_method: vello::AaConfig::Area,
        };

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-window-frame"),
            });

        let r2d = self
            .renderer_2d
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;

        if let Some(hook) = backdrop {
            hook(
                ctx,
                &mut self.shaders,
                fullscreen,
                self.blit_shader,
                &mut encoder,
                &back_view,
                format,
                w,
                h,
                premul,
            )?;

            if !scene.encoding().is_empty() {
                let Some(nw) = NonZeroU32::new(w) else {
                    return Err(CompositorError::InvalidDimensions);
                };
                let Some(nh) = NonZeroU32::new(h) else {
                    return Err(CompositorError::InvalidDimensions);
                };
                let ui_tex = self.transient_pool.acquire(
                    ctx,
                    TransientTextureDesc {
                        width: nw,
                        height: nh,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                    },
                );
                r2d.render_to_storage_texture(ctx, scene, &ui_tex.view, &params)?;
                encode_composite_over(
                    ctx,
                    &self.shaders,
                    fullscreen,
                    self.blit_shader,
                    &mut encoder,
                    &ui_tex.view,
                    &back_view,
                    format,
                )?;
            }
        } else if premul {
            let Some(nw) = NonZeroU32::new(w) else {
                return Err(CompositorError::InvalidDimensions);
            };
            let Some(nh) = NonZeroU32::new(h) else {
                return Err(CompositorError::InvalidDimensions);
            };
            // Vello writes straight alpha (fine.wgsl unpremultiplies); Wayland PreMultiplied
            // surfaces require rgb * a so low-alpha fades do not glow additively.
            let ui_tex = self.transient_pool.acquire(
                ctx,
                TransientTextureDesc {
                    width: nw,
                    height: nh,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                },
            );
            r2d.render_to_storage_texture(ctx, scene, &ui_tex.view, &params)?;
            encode_blit(
                ctx,
                &self.shaders,
                fullscreen,
                self.blit_shader,
                &mut encoder,
                &ui_tex.view,
                &back_view,
                format,
                true,
                false,
            )?;
        } else {
            r2d.render_to_view_in_encoder(ctx, &mut encoder, scene, &back_view, format, &params)?;
        }

        ctx.queue().submit(std::iter::once(encoder.finish()));
        frame.present();
        self.transient_pool.begin_frame();
        Ok(())
    }

    /// Renders a `vello::Scene` into an offscreen RGBA8 texture and reads back tightly packed bytes.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if dimensions are invalid or GPU readback fails.
    pub fn render_offscreen(
        &mut self,
        scene: &vello::Scene,
        width_px: u32,
        height_px: u32,
    ) -> Result<Vec<u8>, CompositorError> {
        let (unpadded_row, padded_row, out_len) = compute_readback_layout(width_px, height_px)?;

        self.ensure_context()?;
        self.ensure_2d_pipelines()?;

        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        let max_dim = OFFSCREEN_DIM_MAX.min(ctx.limits().max_texture_dimension_2d);
        if width_px > max_dim || height_px > max_dim {
            return Err(CompositorError::InvalidDimensions);
        }

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("hati-offscreen"),
            size: wgpu::Extent3d {
                width: width_px,
                height: height_px,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

        let params = vello::RenderParams {
            base_color: peniko::Color::TRANSPARENT,
            width: width_px,
            height: height_px,
            antialiasing_method: vello::AaConfig::Area,
        };
        let r2d = self
            .renderer_2d
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        r2d.render_to_storage_texture(ctx, scene, &view, &params)?;

        let staging = ctx.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("hati-offscreen-readback"),
            size: u64::from(padded_row) * u64::from(height_px),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-offscreen-copy"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height_px),
                },
            },
            wgpu::Extent3d {
                width: width_px,
                height: height_px,
                depth_or_array_layers: 1,
            },
        );
        ctx.queue().submit(std::iter::once(encoder.finish()));

        let pixels =
            readback_staging_buffer(ctx, &staging, unpadded_row, padded_row, height_px, out_len);
        if let Some(fullscreen) = self.fullscreen.as_mut() {
            fullscreen.begin_frame();
        }
        self.transient_pool.begin_frame();
        pixels
    }

    fn ensure_2d_pipelines(&mut self) -> Result<(), CompositorError> {
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        if self.renderer_2d.is_none() {
            self.renderer_2d = Some(Renderer2D::new(
                ctx,
                vello::RendererOptions {
                    antialiasing_support: vello::AaSupport::area_only(),
                    ..Default::default()
                },
            )?);
        }
        if self.fullscreen.is_none() {
            self.fullscreen = Some(FullscreenPass::new(ctx));
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_composite_over(
    ctx: &GpuContext,
    shaders: &ShaderRegistry,
    fullscreen: &mut FullscreenPass,
    blit_shader: ShaderId,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    dst_format: wgpu::TextureFormat,
) -> Result<(), CompositorError> {
    let pipeline = fullscreen.prepare_pipeline(
        ctx,
        shaders,
        blit_shader,
        dst_format,
        BlendMode::AlphaPremultiplied,
    )?;
    let offset = fullscreen.push_uniform(&BlitUniform {
        // Vello outputs straight alpha; premultiply before AlphaPremultiplied blending.
        premultiply: 1,
        force_opaque: 0,
        _pad0: 0,
        _pad1: 0,
        uv_rect: [0.0, 0.0, 1.0, 1.0],
    })?;
    fullscreen.flush_uniforms(ctx);
    let tex_bg = fullscreen.create_texture_bind_group(ctx, src_view, SamplerKey::LINEAR_CLAMP);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hati-ui-composite-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });
    fullscreen.draw(&mut pass, &pipeline, &tex_bg, offset);
    Ok(())
}

/// Blits `src_view` into `dst_view` with optional premultiplication or forced alpha = 1.
///
/// # Errors
/// Returns [`CompositorError`] if pipeline creation or uniform staging fails.
#[allow(clippy::too_many_arguments)]
pub fn encode_blit(
    ctx: &GpuContext,
    shaders: &ShaderRegistry,
    fullscreen: &mut FullscreenPass,
    blit_shader: ShaderId,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    dst_format: wgpu::TextureFormat,
    premultiply: bool,
    force_opaque: bool,
) -> Result<(), CompositorError> {
    encode_blit_uv(
        ctx,
        shaders,
        fullscreen,
        blit_shader,
        encoder,
        src_view,
        dst_view,
        dst_format,
        premultiply,
        force_opaque,
        [0.0, 0.0, 1.0, 1.0],
    )
}

/// Blits `src_view` into `dst_view` sampling the normalized `uv_rect` (`[min_u, min_v, max_u, max_v]`).
///
/// # Errors
/// Returns [`CompositorError`] if pipeline creation or uniform staging fails.
#[allow(clippy::too_many_arguments)]
pub fn encode_blit_uv(
    ctx: &GpuContext,
    shaders: &ShaderRegistry,
    fullscreen: &mut FullscreenPass,
    blit_shader: ShaderId,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    dst_format: wgpu::TextureFormat,
    premultiply: bool,
    force_opaque: bool,
    uv_rect: [f32; 4],
) -> Result<(), CompositorError> {
    let pipeline =
        fullscreen.prepare_pipeline(ctx, shaders, blit_shader, dst_format, BlendMode::Opaque)?;
    let offset = fullscreen.push_uniform(&BlitUniform {
        premultiply: u32::from(premultiply),
        force_opaque: u32::from(force_opaque),
        _pad0: 0,
        _pad1: 0,
        uv_rect,
    })?;
    fullscreen.flush_uniforms(ctx);
    let tex_bg = fullscreen.create_texture_bind_group(ctx, src_view, SamplerKey::LINEAR_CLAMP);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hati-blit-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });
    fullscreen.draw(&mut pass, &pipeline, &tex_bg, offset);
    Ok(())
}

/// Runs a user-registered fullscreen post-processing WGSL shader reading `src_view` into `dst_view`.
///
/// The shader imports `mani::fullscreen` and binds [`crate::CustomPostUniforms`] at
/// `@group(0) @binding(0)` plus `src_tex` / `src_sampler` at `@group(1) @binding(0..1)`.
///
/// # Errors
/// Returns [`CompositorError`] if shader compilation, pipeline creation, or uniform staging fails.
#[allow(clippy::too_many_arguments)]
pub fn encode_custom_post(
    ctx: &GpuContext,
    shaders: &ShaderRegistry,
    fullscreen: &mut FullscreenPass,
    shader_id: ShaderId,
    params: [f32; 12],
    time_sec: f32,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    dst_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> Result<(), CompositorError> {
    let pipeline =
        fullscreen.prepare_pipeline(ctx, shaders, shader_id, dst_format, BlendMode::Opaque)?;
    let offset = fullscreen.push_uniform(&crate::CustomPostUniforms {
        params,
        viewport_time: [width as f32, height as f32, time_sec, 0.0],
    })?;
    fullscreen.flush_uniforms(ctx);
    let tex_bg = fullscreen.create_texture_bind_group(ctx, src_view, SamplerKey::LINEAR_CLAMP);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hati-custom-post-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });
    fullscreen.draw(&mut pass, &pipeline, &tex_bg, offset);
    Ok(())
}

fn compute_readback_layout(
    width_px: u32,
    height_px: u32,
) -> Result<(u32, u32, usize), CompositorError> {
    if width_px == 0
        || height_px == 0
        || width_px > OFFSCREEN_DIM_MAX
        || height_px > OFFSCREEN_DIM_MAX
    {
        return Err(CompositorError::InvalidDimensions);
    }
    let unpadded_row = width_px
        .checked_mul(4)
        .ok_or(CompositorError::InvalidDimensions)?;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row
        .div_ceil(align)
        .checked_mul(align)
        .ok_or(CompositorError::InvalidDimensions)?;
    let out_len = (unpadded_row as usize)
        .checked_mul(height_px as usize)
        .ok_or(CompositorError::InvalidDimensions)?;
    Ok((unpadded_row, padded_row, out_len))
}

fn readback_staging_buffer(
    ctx: &GpuContext,
    staging: &wgpu::Buffer,
    unpadded_row: u32,
    padded_row: u32,
    height_px: u32,
    out_len: usize,
) -> Result<Vec<u8>, CompositorError> {
    let slice = staging.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());

    rx.recv()
        .map_err(|_| CompositorError::ReadbackFailed)?
        .map_err(|_| CompositorError::ReadbackFailed)?;

    let mapped = slice.get_mapped_range();
    let unpadded = unpadded_row as usize;
    let padded = padded_row as usize;
    let mut out = vec![0u8; out_len];
    for y in 0..(height_px as usize) {
        let src = &mapped[y * padded..y * padded + unpadded];
        let dst = &mut out[y * unpadded..(y + 1) * unpadded];
        dst.copy_from_slice(src);
    }
    drop(mapped);
    staging.unmap();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mani::render2d::kurbo::{Affine, Rect};

    #[test]
    fn offscreen_render_produces_expected_rgba_size_and_pixels() {
        let mut compositor = Compositor::new();
        if compositor.ensure_context().is_err() {
            return;
        }
        let mut scene = vello::Scene::new();
        scene.fill(
            peniko::Fill::NonZero,
            Affine::IDENTITY,
            peniko::Color::from_rgb8(255, 0, 0),
            None,
            &Rect::new(0.0, 0.0, 8.0, 8.0),
        );
        let rgba = compositor.render_offscreen(&scene, 8, 8).unwrap();
        assert_eq!(rgba.len(), 8 * 8 * 4);
        let center = (4 * 8 + 4) * 4;
        assert!(rgba[center] > 200);
        assert!(rgba[center + 3] > 200);
        compositor.shutdown();
    }

    #[test]
    fn canvas_shader_renders_uniform_output_into_vello_scene() {
        const TEST_WGSL: &str = r#"
// #import "mani::fullscreen"

struct CanvasShaderUniform {
    size_time: vec4<f32>,
    color: vec4<f32>,
    extra: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: CanvasShaderUniform;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    return vec4<f32>(u.params.x, u.extra.y, u.params.z, 1.0);
}
"#;

        let mut compositor = Compositor::new();
        if compositor.ensure_context().is_err() {
            return;
        }
        let shader_id = compositor
            .shaders_mut()
            .register_source("test_canvas_shader", TEST_WGSL);
        let uniform = CanvasShaderUniform {
            size_time: [16.0, 16.0, 1.0, 0.0],
            // Fallback base color is pure red; shader ignores color and outputs green-blue.
            color: [1.0, 0.0, 0.0, 1.0],
            extra: [0.0, 0.9, 0.0, 1.0],
            params: [0.1, 0.0, 0.8, 0.0],
            radii: [0.0; 4],
        };
        let image = compositor
            .render_canvas_shader(shader_id, 16, 16, &uniform)
            .expect("valid canvas shader should render");

        let mut scene = vello::Scene::new();
        let brush = peniko::ImageBrush::new(image.clone());
        scene.draw_image(&brush, Affine::IDENTITY);

        let rgba = compositor.render_offscreen(&scene, 16, 16).unwrap();
        compositor.unregister_external_texture(image);

        let center = (8 * 16 + 8) * 4;
        assert!(rgba[center] < 50, "red channel was {}", rgba[center]);
        assert!(
            rgba[center + 1] > 200,
            "green channel was {}",
            rgba[center + 1]
        );
        assert!(
            rgba[center + 2] > 180,
            "blue channel was {}",
            rgba[center + 2]
        );
        assert!(
            rgba[center + 3] > 240,
            "alpha channel was {}",
            rgba[center + 3]
        );
        compositor.shutdown();
    }

    #[test]
    fn canvas_shader_rejects_invalid_wgsl_without_panicking() {
        let mut compositor = Compositor::new();
        if compositor.ensure_context().is_err() {
            return;
        }
        let uniform = CanvasShaderUniform {
            size_time: [8.0, 8.0, 0.0, 0.0],
            color: [1.0, 1.0, 1.0, 1.0],
            extra: [0.0; 4],
            params: [0.0; 4],
            radii: [0.0; 4],
        };

        let syntax_err = compositor
            .shaders_mut()
            .register_source("bad_syntax", "not valid wgsl {{{");
        assert!(
            compositor
                .render_canvas_shader(syntax_err, 8, 8, &uniform)
                .is_err()
        );

        let missing_vs = compositor.shaders_mut().register_source(
            "missing_vs",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        );
        assert!(matches!(
            compositor.render_canvas_shader(missing_vs, 8, 8, &uniform),
            Err(CompositorError::InvalidCanvasShader(_))
        ));

        compositor.shutdown();
    }
}

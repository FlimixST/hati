//! Shared WebGPU compositor managing Wayland `SurfaceTarget`s, single-encoder
//! frame rendering (3D backdrop + transient blur + 2D UI), and offscreen readback.

use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;
use std::sync::{Arc, mpsc};

use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use hati_core::WindowId;
use mani::gpu::{
    BlendMode, GpuConfig, GpuContext, GpuError, GpuTexture, PooledTexture, SamplerKey,
    SurfaceConfig, SurfaceTarget, TextureId, TransientTextureDesc, TransientTexturePool,
};
use mani::render2d::{Error2D, FontAtlas, FullscreenPass, UiDrawList, UiRenderer};
use mani::shader::{ShaderError, ShaderId, ShaderRegistry};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use thiserror::Error;

use crate::blur::{BLUR_FORMAT, BlurEngine};

const OFFSCREEN_DIM_MAX: u32 = 8192;

const WGSL_BLIT: &str = r#"
// #import "mani::fullscreen"

struct BlitUniform {
    premultiply: u32,
    force_opaque: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var<uniform> params: BlitUniform;
@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    var c = textureSample(src_tex, src_sampler, in.uv);
    if (params.force_opaque != 0u) {
        c.a = 1.0;
    } else if (params.premultiply != 0u) {
        c = vec4<f32>(c.rgb * c.a, c.a);
    }
    return c;
}
"#;

const WGSL_UI_CUSTOM_PREAMBLE: &str = r#"
struct UiViewUniform {
    viewport: vec2<f32>,
    premultiply_output: u32,
    _pad: u32,
};

struct CustomUiUniform {
    color: vec4<f32>,
    extra: vec4<f32>,
    params: vec4<f32>,
    radii: vec4<f32>,
    rect: vec4<f32>,
    uv_rect: vec4<f32>,
    time: vec4<f32>,
};

struct UiShaderInput {
    px_pos: vec2<f32>,
    local_pos: vec2<f32>,
    half_size: vec2<f32>,
    uv: vec2<f32>,
    color: vec4<f32>,
    extra: vec4<f32>,
    radii: vec4<f32>,
    params: vec4<f32>,
    tex_color: vec4<f32>,
    viewport: vec2<f32>,
    time: f32,
};

fn sdRoundedBox(p: vec2<f32>, b: vec2<f32>, r: vec4<f32>) -> f32 {
    let rx = select(r.xw, r.yz, p.x > 0.0);
    let raw_rad = select(rx.x, rx.y, p.y > 0.0);
    let rad = clamp(raw_rad, 0.0, max(min(b.x, b.y), 0.0));
    let q = abs(p) - b + vec2<f32>(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rad;
}

struct CustomVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) px_pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) local_pos: vec2<f32>,
};

@group(0) @binding(0) var<uniform> view: UiViewUniform;
@group(1) @binding(0) var<uniform> custom: CustomUiUniform;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> CustomVertexOut {
    var corner = vec2<f32>(0.0, 0.0);
    switch vid {
        case 0u: { corner = vec2<f32>(0.0, 0.0); }
        case 1u: { corner = vec2<f32>(1.0, 0.0); }
        case 2u: { corner = vec2<f32>(1.0, 1.0); }
        case 3u: { corner = vec2<f32>(0.0, 0.0); }
        case 4u: { corner = vec2<f32>(1.0, 1.0); }
        default: { corner = vec2<f32>(0.0, 1.0); }
    }
    let pos = custom.rect.xy + corner * custom.rect.zw;
    let inv_vp = 1.0 / max(view.viewport, vec2<f32>(1.0, 1.0));
    let ndc_x = pos.x * inv_vp.x * 2.0 - 1.0;
    let ndc_y = 1.0 - pos.y * inv_vp.y * 2.0;

    var out: CustomVertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.px_pos = pos;
    out.uv = mix(custom.uv_rect.xy, custom.uv_rect.zw, corner);
    out.local_pos = (corner - vec2<f32>(0.5)) * custom.rect.zw;
    return out;
}
"#;

const WGSL_UI_CUSTOM_EPILOGUE: &str = r#"
@fragment
fn fs_main(in: CustomVertexOut) -> @location(0) vec4<f32> {
    var inp: UiShaderInput;
    inp.px_pos = in.px_pos;
    inp.local_pos = in.local_pos;
    inp.half_size = custom.rect.zw * 0.5;
    inp.uv = in.uv;
    inp.color = custom.color;
    inp.extra = custom.extra;
    inp.radii = custom.radii;
    inp.params = custom.params;
    inp.tex_color = vec4<f32>(1.0);
    inp.viewport = view.viewport;
    inp.time = custom.time.x;
    var out_color = ui_shader(inp);
    if (out_color.a <= 0.0001) {
        discard;
    }
    if (view.premultiply_output != 0u) {
        out_color = vec4<f32>(out_color.rgb * out_color.a, out_color.a);
    }
    return out_color;
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlitUniform {
    premultiply: u32,
    force_opaque: u32,
    _pad0: u32,
    _pad1: u32,
}

const _: () = assert!(size_of::<BlitUniform>() == 16);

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
}

/// Callback invoked inside `render_window`'s single `CommandEncoder` to draw a 3D or custom backdrop.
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

/// Split-borrow handle allowing callers to queue transient Kawase blurs while holding `&GpuContext`.
pub struct BlurQueue<'a> {
    transient_pool: &'a mut TransientTexturePool,
    pending_blurs: &'a mut Vec<PendingBlur>,
}

impl BlurQueue<'_> {
    /// Queues a transient Dual Kawase blur into the next `render_window` command encoder.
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
                    | wgpu::TextureUsages::TEXTURE_BINDING,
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

/// Shared WebGPU context, shader registry, blur engine, and Wayland surface manager.
pub struct Compositor {
    ctx: Option<GpuContext>,
    shaders: ShaderRegistry,
    blit_shader: ShaderId,
    transient_pool: TransientTexturePool,
    fullscreen: Option<FullscreenPass>,
    ui_renderer: Option<UiRenderer>,
    blur_engine: Option<BlurEngine>,
    surfaces: HashMap<WindowId, SurfaceTarget<'static>>,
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
            ui_renderer: None,
            blur_engine: None,
            surfaces: HashMap::new(),
            pending_blurs: Vec::new(),
            ui_time_sec: 0.0,
        }
    }

    /// Destroys all surfaces and GPU resources in safe teardown order.
    pub fn shutdown(&mut self) {
        self.pending_blurs.clear();
        self.surfaces.clear();
        if let Some(ctx) = self.ctx.as_ref() {
            ctx.device().poll(wgpu::Maintain::Wait);
        }
        self.blur_engine = None;
        self.ui_renderer = None;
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

    /// Lazily initializes the headless-first `GpuContext`.
    ///
    /// # Errors
    /// Returns [`CompositorError::Gpu`] if no compatible GPU adapter/device is available.
    pub fn ensure_context(&mut self) -> Result<&GpuContext, CompositorError> {
        if self.ctx.is_none() {
            self.ctx = Some(GpuContext::new_headless(GpuConfig::default())?);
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
            self.ctx = Some(GpuContext::new_headless(GpuConfig::default())?);
        }
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        Ok((ctx, &mut self.shaders))
    }

    /// Registers and CPU-validates a custom UI WGSL shader via `ShaderRegistry`.
    ///
    /// # Errors
    /// Returns [`CompositorError::Shader`] if WGSL validation fails.
    pub fn register_ui_shader(&mut self, wgsl_source: &str) -> Result<ShaderId, CompositorError> {
        let full_source = if wgsl_source.contains("@vertex") || wgsl_source.contains("@fragment") {
            wgsl_source.to_string()
        } else {
            format!("{WGSL_UI_CUSTOM_PREAMBLE}\n{wgsl_source}\n{WGSL_UI_CUSTOM_EPILOGUE}")
        };
        let id = self.shaders.register_source("hati_ui_custom", full_source);
        let _ = self.shaders.compile(id, &[])?;
        Ok(id)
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
        config.present_mode = wgpu::PresentMode::Mailbox;
        config.srgb = false;

        let raw_display_handle = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_nn));
        let raw_window_handle = RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_nn));

        // SAFETY: Caller guarantees Wayland display and surface outlive SurfaceTarget.
        let surface = unsafe {
            ctx.instance()
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle,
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
            ctx.device().poll(wgpu::Maintain::Wait);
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

    /// Queues a transient Kawase blur to execute inside the next `render_window` encoder.
    ///
    /// Returns a `GpuTexture` wrapping the pooled target so the caller can bind its `TextureId`
    /// in the current frame's `UiDrawList` without creating a fresh texture or submitting early.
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
                    | wgpu::TextureUsages::TEXTURE_BINDING,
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

    /// Renders optional queued transient blurs, optional 3D/custom backdrop, and `draw_list`
    /// for window `id` in a single `CommandEncoder` submission.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the window surface is missing or GPU submission fails.
    #[allow(clippy::too_many_arguments)]
    pub fn render_window(
        &mut self,
        id: WindowId,
        viewport: Vec2,
        draw_list: &UiDrawList,
        font_atlas: Option<&mut FontAtlas>,
        textures: &HashMap<TextureId, &GpuTexture>,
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
        let blend = if premul {
            BlendMode::AlphaPremultiplied
        } else {
            BlendMode::AlphaStraight
        };

        let ur = self
            .ui_renderer
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        ur.begin_frame();
        if let Some(fonts) = font_atlas {
            ur.sync_font_atlas(ctx, fonts);
        }

        let frame = target.acquire(ctx)?;
        let back_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let ui_viewport = if viewport.x > 0.0 && viewport.y > 0.0 {
            viewport
        } else {
            Vec2::new(w as f32, h as f32)
        };
        let prepared = ur.prepare(
            ctx,
            &self.shaders,
            draw_list,
            ui_viewport,
            format,
            blend,
            textures,
        )?;

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-window-frame"),
            });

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
            for job in self.pending_blurs.drain(..) {
                engine.blur_into_view(
                    ctx,
                    &mut encoder,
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
        }

        let has_backdrop = if let Some(hook) = backdrop {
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
            true
        } else {
            false
        };

        let load_op = if has_backdrop {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        };

        if !has_backdrop || !draw_list.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hati-ui-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &back_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: load_op,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            ur.render(&mut pass, &prepared);
        }

        ctx.queue().submit(std::iter::once(encoder.finish()));
        frame.present();
        self.transient_pool.begin_frame();
        Ok(())
    }

    /// Renders a 2D UI draw list into an offscreen RGBA8 texture and reads back tightly packed bytes.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if dimensions are invalid or GPU readback fails.
    pub fn render_offscreen(
        &mut self,
        draw_list: &UiDrawList,
        font_atlas: Option<&mut FontAtlas>,
        textures: &HashMap<TextureId, &GpuTexture>,
        width_px: u32,
        height_px: u32,
        viewport: Vec2,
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

        let ur = self
            .ui_renderer
            .as_mut()
            .ok_or(CompositorError::ContextUnavailable)?;
        ur.begin_frame();
        if let Some(fonts) = font_atlas {
            ur.sync_font_atlas(ctx, fonts);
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

        let prepared = ur.prepare(
            ctx,
            &self.shaders,
            draw_list,
            viewport,
            format,
            BlendMode::AlphaStraight,
            textures,
        )?;

        let staging = ctx.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("hati-offscreen-readback"),
            size: u64::from(padded_row) * u64::from(height_px),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-offscreen-encode"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hati-offscreen-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            ur.render(&mut pass, &prepared);
        }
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

        readback_staging_buffer(ctx, &staging, unpadded_row, padded_row, height_px, out_len)
    }

    fn ensure_2d_pipelines(&mut self) -> Result<(), CompositorError> {
        let ctx = self
            .ctx
            .as_ref()
            .ok_or(CompositorError::ContextUnavailable)?;
        if self.ui_renderer.is_none() {
            self.ui_renderer = Some(UiRenderer::new(ctx, &mut self.shaders)?);
        }
        if self.fullscreen.is_none() {
            self.fullscreen = Some(FullscreenPass::new(ctx));
        }
        Ok(())
    }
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
    let pipeline =
        fullscreen.prepare_pipeline(ctx, shaders, blit_shader, dst_format, BlendMode::Opaque)?;
    let offset = fullscreen.push_uniform(&BlitUniform {
        premultiply: u32::from(premultiply),
        force_opaque: u32::from(force_opaque),
        _pad0: 0,
        _pad1: 0,
    })?;
    fullscreen.flush_uniforms(ctx);
    let tex_bg = fullscreen.create_texture_bind_group(ctx, src_view, SamplerKey::LINEAR_CLAMP);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hati-blit-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        ..Default::default()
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
    ctx.device().poll(wgpu::Maintain::Wait);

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
    use mani::render2d::RoundedRectDesc;

    #[test]
    fn offscreen_render_produces_expected_rgba_size_and_pixels() {
        let mut compositor = Compositor::new();
        if compositor.ensure_context().is_err() {
            return;
        }
        let mut draw_list = UiDrawList::new();
        draw_list.push_rounded_rect(&RoundedRectDesc {
            pos: Vec2::ZERO,
            size: Vec2::new(8.0, 8.0),
            color: mani::core::LinearColor::new(1.0, 0.0, 0.0, 1.0),
            ..RoundedRectDesc::default()
        });
        let textures = HashMap::new();
        let rgba = compositor
            .render_offscreen(&draw_list, None, &textures, 8, 8, Vec2::new(8.0, 8.0))
            .unwrap();
        assert_eq!(rgba.len(), 8 * 8 * 4);
        let center = (4 * 8 + 4) * 4;
        assert!(rgba[center] > 200);
        assert!(rgba[center + 3] > 200);
        compositor.shutdown();
    }

    #[test]
    fn custom_ui_shader_wraps_and_validates_with_naga() {
        let mut compositor = Compositor::new();
        let src = r#"
fn ui_shader(in: UiShaderInput) -> vec4<f32> {
    return in.color;
}
"#;
        let id = compositor.register_ui_shader(src).unwrap();
        assert!(compositor.shaders().compile(id, &[]).is_ok());
    }
}

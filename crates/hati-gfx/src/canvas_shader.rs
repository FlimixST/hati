//! Offscreen custom 2D WGSL fragment shader pass for canvas drawing.

use std::num::NonZeroU32;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mani::gpu::{
    BlendMode, GpuContext, PooledTexture, SamplerKey, TransientTextureDesc, TransientTexturePool,
};
use mani::render2d::FullscreenPass;
use mani::shader::{BindingKind, ShaderId, ShaderReflection, ShaderRegistry};

use crate::compositor::{CompositorError, OFFSCREEN_DIM_MAX};

/// Uniform buffer passed at `@group(0) @binding(0)` to custom 2D canvas shaders.
///
/// Full shaders import `mani::fullscreen` for `vs_fullscreen` and `FullscreenOut`, and
/// expose `@fragment fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32>`.
/// Legacy `fn ui_shader(in: UiShaderInput) -> vec4<f32>` snippets are wrapped via
/// [`wrap_canvas_shader_source`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct CanvasShaderUniform {
    /// `(width_px, height_px, time_sec, 0.0)`.
    pub size_time: [f32; 4],
    /// Base sRGB RGBA color in `0.0..=1.0`.
    pub color: [f32; 4],
    /// User-supplied `extra` vec4.
    pub extra: [f32; 4],
    /// User-supplied `params` vec4.
    pub params: [f32; 4],
    /// Corner radii `(top_left, top_right, bottom_right, bottom_left)` in pixels.
    pub radii: [f32; 4],
}

const _: () = assert!(size_of::<CanvasShaderUniform>() == 80);

const WGSL_UI_SHADER_PREAMBLE: &str = r#"
// #import "mani::fullscreen"

struct CanvasShaderUniform {
    size_time: vec4<f32>,
    color: vec4<f32>,
    extra: vec4<f32>,
    params: vec4<f32>,
    radii: vec4<f32>,
};

@group(0) @binding(0) var<uniform> _hati_canvas_u: CanvasShaderUniform;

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
"#;

const WGSL_UI_SHADER_EPILOGUE: &str = r#"
@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let size = _hati_canvas_u.size_time.xy;
    let half_size = size * 0.5;
    let px_pos = in.uv * size;
    var inp: UiShaderInput;
    inp.px_pos = px_pos;
    inp.local_pos = px_pos - half_size;
    inp.half_size = half_size;
    inp.uv = in.uv;
    inp.color = _hati_canvas_u.color;
    inp.extra = _hati_canvas_u.extra;
    inp.radii = _hati_canvas_u.radii;
    inp.params = _hati_canvas_u.params;
    inp.tex_color = vec4<f32>(1.0);
    inp.viewport = size;
    inp.time = _hati_canvas_u.size_time.z;
    return ui_shader(inp);
}
"#;

/// Wraps `fn ui_shader(in: UiShaderInput) -> vec4<f32>` snippets with the fullscreen
/// vertex/fragment harness; full `@fragment` shaders are returned unchanged.
#[must_use]
pub fn wrap_canvas_shader_source(src: &str) -> String {
    if src.contains("@fragment") {
        return src.to_owned();
    }
    format!("{WGSL_UI_SHADER_PREAMBLE}\n{src}\n{WGSL_UI_SHADER_EPILOGUE}")
}

/// Holds a reusable 1x1 dummy texture bind group so `FullscreenPass` can draw
/// procedural 2D shaders that do not sample `@group(1)`.
pub(crate) struct CanvasShaderPass {
    _dummy_texture: wgpu::Texture,
    dummy_bind_group: wgpu::BindGroup,
}

impl CanvasShaderPass {
    pub(crate) fn new(ctx: &GpuContext, fullscreen: &FullscreenPass) -> Self {
        let dummy_texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("hati-canvas-shader-dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let dummy_bind_group =
            fullscreen.create_texture_bind_group(ctx, &dummy_view, SamplerKey::LINEAR_CLAMP);
        Self {
            _dummy_texture: dummy_texture,
            dummy_bind_group,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &self,
        ctx: &GpuContext,
        shaders: &ShaderRegistry,
        fullscreen: &mut FullscreenPass,
        transient_pool: &mut TransientTexturePool,
        shader_id: ShaderId,
        width_px: u32,
        height_px: u32,
        uniform: &CanvasShaderUniform,
    ) -> Result<Arc<PooledTexture>, CompositorError> {
        let max_dim = OFFSCREEN_DIM_MAX.min(ctx.limits().max_texture_dimension_2d.max(1));
        let Some(width) = NonZeroU32::new(width_px.min(max_dim)) else {
            return Err(CompositorError::InvalidDimensions);
        };
        let Some(height) = NonZeroU32::new(height_px.min(max_dim)) else {
            return Err(CompositorError::InvalidDimensions);
        };

        // CPU-validate WGSL and bindings before pipeline creation so bad user shaders never panic wgpu.
        let compiled = shaders.compile_cached(shader_id, &[])?;
        let max_uniform_bytes = u64::from(ctx.limits().min_uniform_buffer_offset_alignment)
            .min(size_of::<CanvasShaderUniform>() as u64);
        validate_canvas_shader_reflection(&compiled.reflection, max_uniform_bytes)?;

        let pipeline = fullscreen.prepare_pipeline(
            ctx,
            shaders,
            shader_id,
            wgpu::TextureFormat::Rgba8Unorm,
            BlendMode::Opaque,
        )?;
        let offset = fullscreen.push_uniform(uniform)?;
        fullscreen.flush_uniforms(ctx);

        let target = transient_pool.acquire(
            ctx,
            TransientTextureDesc {
                width,
                height,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
            },
        );

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-canvas-shader"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hati-canvas-shader-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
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
            fullscreen.draw(&mut pass, &pipeline, &self.dummy_bind_group, offset);
        }
        ctx.queue().submit(std::iter::once(encoder.finish()));
        Ok(target)
    }
}

fn validate_canvas_shader_reflection(
    reflection: &ShaderReflection,
    max_uniform_bytes: u64,
) -> Result<(), CompositorError> {
    let has_vs = reflection
        .entry_points
        .iter()
        .any(|ep| ep.name == "vs_fullscreen" && ep.stage == wgpu::ShaderStages::VERTEX);
    if !has_vs {
        return Err(CompositorError::InvalidCanvasShader(
            "missing vertex entry point `vs_fullscreen` (add `// #import \"mani::fullscreen\"`)"
                .to_string(),
        ));
    }

    let has_fs = reflection
        .entry_points
        .iter()
        .any(|ep| ep.name == "fs_main" && ep.stage == wgpu::ShaderStages::FRAGMENT);
    if !has_fs {
        return Err(CompositorError::InvalidCanvasShader(
            "missing fragment entry point `fs_main`".to_string(),
        ));
    }

    for binding in &reflection.bindings {
        match (binding.group, binding.binding, &binding.kind) {
            (0, 0, BindingKind::UniformBuffer { min_size }) if *min_size <= max_uniform_bytes => {}
            (
                1,
                0,
                BindingKind::Texture2D {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    multisampled: false,
                },
            ) => {}
            (1, 1, BindingKind::Sampler { comparison: false }) => {}
            _ => {
                return Err(CompositorError::InvalidCanvasShader(format!(
                    "unsupported binding @group({}) @binding({})",
                    binding.group, binding.binding
                )));
            }
        }
    }
    Ok(())
}

//! Per-scene post-processing configuration and `PostProcessStack` synchronization.

use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};
use mani::gpu::{BlendMode, GpuContext, MsaaSamples, RenderPipelineKey, SamplerKey};
use mani::render3d::{
    AgxTonemapEffect, BloomConfig, BloomEffect, BuiltinShaders, ChromaticVignetteConfig,
    ChromaticVignetteEffect, DofConfig, DofEffect, FogConfig, FogEffect, PostContext, PostEffect,
    PostProcessStack, RenderError, SsaoConfig, SsaoEffect,
};
use mani::shader::ShaderId;

/// Uniform payload passed to custom fullscreen post-processing WGSL shaders.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct CustomPostUniforms {
    pub params: [f32; 12],
    pub viewport_time: [f32; 4],
}

const _: () = assert!(size_of::<CustomPostUniforms>() == 64);

impl Default for CustomPostUniforms {
    fn default() -> Self {
        Self {
            params: [0.0; 12],
            viewport_time: [1.0, 1.0, 0.0, 0.0],
        }
    }
}

/// Declarative entry for a user-registered custom post-processing shader pass.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomPostEffectSpec {
    pub name: String,
    pub shader_id: ShaderId,
    pub enabled: bool,
    pub params: [f32; 12],
}

/// Custom fullscreen WGSL post-process effect plugged into `PostProcessStack`.
#[derive(Debug)]
pub struct CustomPostEffect {
    name: String,
    shader_id: ShaderId,
    bgl: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    pub enabled: bool,
    pub params: [f32; 12],
    pub time_sec: f32,
}

impl CustomPostEffect {
    pub fn new(ctx: &GpuContext, spec: &CustomPostEffectSpec) -> Self {
        let device = ctx.device();
        let size = u64::try_from(size_of::<CustomPostUniforms>()).unwrap_or(64);
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hati_custom_post_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size),
                    },
                    count: None,
                },
            ],
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hati_custom_post_uniforms"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            name: spec.name.clone(),
            shader_id: spec.shader_id,
            bgl,
            uniform_buffer,
            enabled: spec.enabled,
            params: spec.params,
            time_sec: 0.0,
        }
    }
}

impl PostEffect for CustomPostEffect {
    fn name(&self) -> &str {
        &self.name
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn execute(&mut self, ctx: &mut PostContext<'_>) -> Result<(), RenderError> {
        let uniforms = CustomPostUniforms {
            params: self.params,
            viewport_time: [ctx.width as f32, ctx.height as f32, self.time_sec, 0.0],
        };
        ctx.ctx
            .queue()
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let sampler = ctx.ctx.sampler(SamplerKey::LINEAR_CLAMP);
        let bind_group = ctx
            .ctx
            .device()
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hati_custom_post_bg"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(ctx.input_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.uniform_buffer.as_entire_binding(),
                    },
                ],
            });

        let key = RenderPipelineKey {
            shader_id: self.shader_id.raw(),
            target_format: ctx.output_format,
            depth_format: None,
            msaa: MsaaSamples::Off,
            blend: BlendMode::Opaque,
            cull_mode: None,
        };
        let shader_id = self.shader_id;
        let bgl = &self.bgl;
        let pipeline = ctx
            .pipelines
            .get_or_create_render(key, || -> Result<_, RenderError> {
                let (module, _) =
                    ctx.shaders
                        .create_wgpu_module(ctx.ctx.device(), shader_id, &[])?;
                let layout =
                    ctx.ctx
                        .device()
                        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some("hati_custom_post_layout"),
                            bind_group_layouts: &[bgl],
                            push_constant_ranges: &[],
                        });
                Ok(ctx
                    .ctx
                    .device()
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("hati_custom_post_pipeline"),
                        layout: Some(&layout),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some("vs_main"),
                            compilation_options: wgpu::PipelineCompilationOptions::default(),
                            buffers: &[],
                        },
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some("fs_main"),
                            compilation_options: wgpu::PipelineCompilationOptions::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format: ctx.output_format,
                                blend: BlendMode::Opaque.to_wgpu(),
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        primitive: wgpu::PrimitiveState::default(),
                        depth_stencil: None,
                        multisample: wgpu::MultisampleState::default(),
                        multiview: None,
                        cache: None,
                    }))
            })?;

        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hati_custom_post_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.output_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

/// Complete per-scene post-processing configuration synced to that scene's `PostProcessStack`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenePostState {
    pub tonemap_enabled: bool,
    pub exposure: f32,
    pub vignette_strength: f32,
    pub vignette_radius: f32,
    pub bloom: BloomConfig,
    pub dof: DofConfig,
    pub ssao: SsaoConfig,
    pub chromatic_vignette: ChromaticVignetteConfig,
    pub custom_effects: Vec<CustomPostEffectSpec>,
    last_synced_fog: Option<FogConfig>,
    last_camera_bounds: Option<(f32, f32)>,
    dirty: bool,
}

impl Default for ScenePostState {
    fn default() -> Self {
        Self {
            tonemap_enabled: true,
            exposure: 1.0,
            vignette_strength: 0.0,
            vignette_radius: 0.45,
            bloom: BloomConfig {
                enabled: false,
                ..BloomConfig::default()
            },
            dof: DofConfig {
                enabled: false,
                ..DofConfig::default()
            },
            ssao: SsaoConfig {
                enabled: false,
                ..SsaoConfig::default()
            },
            chromatic_vignette: ChromaticVignetteConfig {
                enabled: false,
                ..ChromaticVignetteConfig::default()
            },
            custom_effects: Vec::new(),
            last_synced_fog: None,
            last_camera_bounds: None,
            dirty: true,
        }
    }
}

impl ScenePostState {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn set_exposure(&mut self, exposure: f32) {
        self.exposure = exposure.clamp(0.01, 32.0);
        self.dirty = true;
    }

    pub fn set_bloom(&mut self, config: BloomConfig) {
        self.bloom = config;
        self.dirty = true;
    }

    pub fn set_dof(&mut self, config: DofConfig) {
        self.dof = config;
        self.dirty = true;
    }

    pub fn set_ssao(&mut self, config: SsaoConfig) {
        self.ssao = config;
        self.dirty = true;
    }

    pub fn set_chromatic_vignette(&mut self, config: ChromaticVignetteConfig) {
        self.chromatic_vignette = config;
        self.dirty = true;
    }

    pub fn push_custom_effect(&mut self, spec: CustomPostEffectSpec) {
        self.custom_effects.push(spec);
        self.dirty = true;
    }

    pub fn clear_custom_effects(&mut self) {
        self.custom_effects.clear();
        self.dirty = true;
    }

    /// Rebuilds the scene's `PostProcessStack` when any effect, fog, or camera depth bound changed.
    pub fn sync_to_stack(
        &mut self,
        ctx: &GpuContext,
        shaders: &BuiltinShaders,
        fog: FogConfig,
        camera_near: f32,
        camera_far: f32,
        stack: &mut PostProcessStack,
    ) {
        let fog_changed = self.last_synced_fog != Some(fog);
        let bounds_changed = self.last_camera_bounds != Some((camera_near, camera_far));
        if !self.dirty && !fog_changed && !bounds_changed {
            return;
        }

        stack.clear();

        if self.ssao.enabled {
            stack.push(Box::new(SsaoEffect::new(ctx, shaders.post_ssao, self.ssao)));
        }

        if fog.enabled {
            let mut effect = FogEffect::new(ctx, shaders.post_fog, fog);
            effect.near = camera_near;
            effect.far = camera_far;
            stack.push(Box::new(effect));
        }

        if self.dof.enabled {
            let mut cfg = self.dof;
            cfg.near = camera_near;
            cfg.far = camera_far;
            stack.push(Box::new(DofEffect::new(ctx, shaders.post_dof, cfg)));
        }

        if self.bloom.enabled {
            stack.push(Box::new(BloomEffect::new(ctx, shaders, self.bloom)));
        }

        if self.chromatic_vignette.enabled {
            stack.push(Box::new(ChromaticVignetteEffect::new(
                ctx,
                shaders.post_chromatic_vignette,
                self.chromatic_vignette,
            )));
        }

        for spec in &self.custom_effects {
            if spec.enabled {
                stack.push(Box::new(CustomPostEffect::new(ctx, spec)));
            }
        }

        if self.tonemap_enabled {
            let mut tonemap = AgxTonemapEffect::new(ctx, shaders.post_agx);
            tonemap.exposure = self.exposure;
            tonemap.vignette_strength = self.vignette_strength;
            tonemap.vignette_radius = self.vignette_radius;
            stack.push(Box::new(tonemap));
        }

        self.last_synced_fog = Some(fog);
        self.last_camera_bounds = Some((camera_near, camera_far));
        self.dirty = false;
    }
}

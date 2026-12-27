//! Per-scene post-processing configuration synced to `myth_scene::Scene` (Bloom, SSAO, ToneMapping).

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use mani::render3d::myth_resources::{AgxLook, ToneMappingMode};
use mani::render3d::{RenderPath, RendererSettings};
use mani::scene::Scene;
use mani::shader::ShaderId;

/// Uniform payload for custom fullscreen post-processing WGSL shaders.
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

/// Runtime state for a custom post-processing shader entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomPostEffect {
    pub name: String,
    pub shader_id: ShaderId,
    pub enabled: bool,
    pub params: [f32; 12],
    pub time_sec: f32,
}

impl CustomPostEffect {
    #[must_use]
    pub fn from_spec(spec: &CustomPostEffectSpec) -> Self {
        Self {
            name: spec.name.clone(),
            shader_id: spec.shader_id,
            enabled: spec.enabled,
            params: spec.params,
            time_sec: 0.0,
        }
    }
}

/// Bloom configuration mapped to `myth_resources::BloomSettings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomConfig {
    pub enabled: bool,
    pub strength: f32,
    pub radius: f32,
    pub max_mip_levels: u32,
    pub karis_average: bool,
}

impl Default for BloomConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 0.04,
            radius: 0.005,
            max_mip_levels: 6,
            karis_average: true,
        }
    }
}

/// SSAO configuration mapped to `myth_resources::SsaoSettings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SsaoConfig {
    pub enabled: bool,
    pub radius: f32,
    pub bias: f32,
    pub intensity: f32,
    pub sample_count: u32,
}

impl Default for SsaoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 0.5,
            bias: 0.025,
            intensity: 1.0,
            sample_count: 32,
        }
    }
}

/// Vignette and color grading configuration mapped to `myth_resources::ToneMappingSettings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VignetteConfig {
    pub enabled: bool,
    pub intensity: f32,
    pub smoothness: f32,
    pub chromatic_aberration: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub film_grain: f32,
    pub color: Vec3,
}

impl Default for VignetteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.0,
            smoothness: 0.5,
            chromatic_aberration: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            film_grain: 0.0,
            color: Vec3::ZERO,
        }
    }
}

/// Complete per-scene post-processing state synced to `myth_scene::Scene`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenePostState {
    pub tonemap_enabled: bool,
    pub tonemap_mode: ToneMappingMode,
    pub exposure: f32,
    pub bloom: BloomConfig,
    pub ssao: SsaoConfig,
    pub vignette: VignetteConfig,
    pub custom_effects: Vec<CustomPostEffectSpec>,
    dirty: bool,
}

impl Default for ScenePostState {
    fn default() -> Self {
        Self {
            tonemap_enabled: true,
            tonemap_mode: ToneMappingMode::AgX(AgxLook::Punchy),
            exposure: 1.0,
            bloom: BloomConfig::default(),
            ssao: SsaoConfig::default(),
            vignette: VignetteConfig::default(),
            custom_effects: Vec::new(),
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

    pub fn set_tonemap_mode(&mut self, mode: ToneMappingMode) {
        self.tonemap_mode = mode;
        self.dirty = true;
    }

    pub fn set_bloom(&mut self, config: BloomConfig) {
        self.bloom = config;
        self.dirty = true;
    }

    pub fn set_ssao(&mut self, config: SsaoConfig) {
        self.ssao = config;
        self.dirty = true;
    }

    pub fn set_vignette(&mut self, config: VignetteConfig) {
        self.vignette = config;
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

    /// Returns the number of active built-in post-processing stages.
    #[must_use]
    pub fn active_count(&self) -> usize {
        usize::from(self.tonemap_enabled)
            + usize::from(self.bloom.enabled)
            + usize::from(self.ssao.enabled)
            + usize::from(self.vignette.enabled)
    }

    /// Builds matching [`RendererSettings`] for the current post-processing state.
    #[must_use]
    pub fn renderer_settings(&self) -> RendererSettings {
        let path = if self.active_count() > 0 {
            RenderPath::HighFidelity
        } else {
            RenderPath::BasicForward
        };
        RendererSettings {
            path,
            ..RendererSettings::default()
        }
    }

    /// Synchronizes Bloom, SSAO, and ToneMapping settings onto `scene` when dirty.
    pub fn sync_to_myth_scene(&mut self, scene: &mut Scene) {
        if !self.dirty {
            return;
        }

        let strength = if self.bloom.strength.is_finite() {
            self.bloom.strength.max(0.0)
        } else {
            0.0
        };
        let radius = if self.bloom.radius.is_finite() {
            self.bloom.radius.max(0.0)
        } else {
            0.0
        };
        scene.bloom.set_enabled(self.bloom.enabled);
        scene.bloom.set_strength(strength);
        scene.bloom.set_radius(radius);
        scene.bloom.set_max_mip_levels(self.bloom.max_mip_levels);
        scene.bloom.set_karis_average(self.bloom.karis_average);

        scene.ssao.set_enabled(self.ssao.enabled);
        scene.ssao.set_radius(self.ssao.radius);
        scene.ssao.set_bias(self.ssao.bias);
        scene.ssao.set_intensity(self.ssao.intensity);
        scene.ssao.set_sample_count(self.ssao.sample_count);

        let mode = if self.tonemap_enabled {
            self.tonemap_mode
        } else {
            ToneMappingMode::Linear
        };
        scene.tone_mapping.set_mode(mode);
        scene.tone_mapping.set_exposure(self.exposure);

        if self.vignette.enabled {
            scene
                .tone_mapping
                .set_vignette_intensity(self.vignette.intensity.max(0.0));
            scene
                .tone_mapping
                .set_vignette_smoothness(self.vignette.smoothness.clamp(0.05, 1.0));
            scene.tone_mapping.set_vignette_color(self.vignette.color);
            scene
                .tone_mapping
                .set_chromatic_aberration(self.vignette.chromatic_aberration.max(0.0));
            scene
                .tone_mapping
                .set_saturation(self.vignette.saturation.max(0.0));
            scene
                .tone_mapping
                .set_contrast(self.vignette.contrast.max(0.0));
            scene
                .tone_mapping
                .set_film_grain(self.vignette.film_grain.max(0.0));
        } else {
            scene.tone_mapping.set_vignette_intensity(0.0);
            scene.tone_mapping.set_chromatic_aberration(0.0);
            scene.tone_mapping.set_saturation(1.0);
            scene.tone_mapping.set_contrast(1.0);
            scene.tone_mapping.set_film_grain(0.0);
        }

        self.dirty = false;
    }
}

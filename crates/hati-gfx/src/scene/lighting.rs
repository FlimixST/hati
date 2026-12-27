//! Per-scene lighting, procedural sky or equirectangular `.hdr` IBL environments, and fog config.

use std::path::PathBuf;

use glam::Vec3;
use mani::core::LinearColor;
use mani::gpu::GpuContext;
use mani::render3d::{
    DirectionalLight, FogConfig, FogMode, IblBaker, Light, RenderError, Renderer3D, SkyBakeParams,
};
use slotmap::SlotMap;

use super::LightId;

/// Environment lighting source baked into a scene's own `IblEnv`.
#[derive(Debug, Clone, PartialEq)]
pub enum EnvSource {
    ProceduralSky(SkyBakeParams),
    EquirectHdr(PathBuf),
}

impl Default for EnvSource {
    fn default() -> Self {
        Self::ProceduralSky(SkyBakeParams::default())
    }
}

/// Per-scene lighting, environment IBL, punctual lights, and fog settings.
#[derive(Debug, Clone)]
pub struct SceneLighting {
    pub sun: DirectionalLight,
    pub ambient_color: LinearColor,
    pub ibl_intensity: f32,
    pub draw_skybox: bool,
    pub clear_color: LinearColor,
    pub fog: FogConfig,
    env: EnvSource,
    env_dirty: bool,
    lights: SlotMap<LightId, Light>,
}

impl Default for SceneLighting {
    fn default() -> Self {
        Self {
            sun: DirectionalLight::default(),
            ambient_color: LinearColor::rgb(0.15, 0.18, 0.22),
            ibl_intensity: 1.0,
            draw_skybox: true,
            clear_color: LinearColor::rgb(0.04, 0.05, 0.07),
            fog: FogConfig {
                enabled: false,
                ..FogConfig::default()
            },
            env: EnvSource::default(),
            env_dirty: false,
            lights: SlotMap::with_key(),
        }
    }
}

impl SceneLighting {
    pub fn set_sun(&mut self, direction: Vec3, color: LinearColor, intensity: f32) {
        let dir = direction
            .try_normalize()
            .unwrap_or_else(|| Vec3::new(0.4, 0.85, 0.35).normalize());
        self.sun = DirectionalLight {
            direction: dir,
            color,
            intensity: intensity.max(0.0),
        };
        if let EnvSource::ProceduralSky(ref mut sky) = self.env {
            sky.sun_direction = dir;
            sky.sun_color = color;
            self.env_dirty = true;
        }
    }

    pub fn set_sky(&mut self, params: SkyBakeParams) {
        self.env = EnvSource::ProceduralSky(params);
        self.env_dirty = true;
    }

    /// Configures a Radiance `.hdr` equirectangular file as this scene's IBL environment (`set_env`).
    pub fn set_env_hdr(&mut self, path: impl Into<PathBuf>) {
        self.env = EnvSource::EquirectHdr(path.into());
        self.env_dirty = true;
    }

    pub fn set_fog(
        &mut self,
        enabled: bool,
        color: LinearColor,
        near: f32,
        far: f32,
        density: f32,
        mode: FogMode,
    ) {
        self.fog = FogConfig {
            enabled,
            color,
            start: near.max(0.0),
            end: far.max(near + 0.01),
            density: density.max(0.0),
            mode,
        };
    }

    pub fn env_source(&self) -> &EnvSource {
        &self.env
    }

    pub fn add_light(&mut self, light: Light) -> LightId {
        self.lights.insert(light)
    }

    pub fn update_light(&mut self, id: LightId, light: Light) -> bool {
        if let Some(slot) = self.lights.get_mut(id) {
            *slot = light;
            true
        } else {
            false
        }
    }

    pub fn remove_light(&mut self, id: LightId) -> bool {
        self.lights.remove(id).is_some()
    }

    pub fn light(&self, id: LightId) -> Option<&Light> {
        self.lights.get(id)
    }

    pub fn collect_lights(&self) -> Vec<Light> {
        self.lights.values().copied().collect()
    }

    /// Re-bakes this scene's IBL environment when dirty and binds it on `renderer`.
    ///
    /// # Errors
    /// Returns [`RenderError`] if loading the `.hdr` file or baking the cubemap fails.
    pub fn sync_ibl(
        &mut self,
        ctx: &GpuContext,
        baker: &IblBaker,
        renderer: &mut Renderer3D,
    ) -> Result<(), RenderError> {
        if !self.env_dirty {
            return Ok(());
        }
        let ibl = match &self.env {
            EnvSource::ProceduralSky(params) => baker.bake_procedural_sky(ctx, params)?,
            EnvSource::EquirectHdr(path) => baker.load_equirect_hdr(ctx, path)?,
        };
        renderer.set_ibl(ctx, ibl);
        self.env_dirty = false;
        Ok(())
    }
}

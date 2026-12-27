//! Per-scene lighting, procedural sky or equirectangular `.hdr` IBL environments, and punctual lights.

use std::collections::HashMap;
use std::path::PathBuf;

use glam::{Quat, Vec3, Vec4};
use mani::anim::AssetServer;
use mani::core::LinearColor;
use mani::scene::{
    BackgroundMapping, BackgroundMode, Light, NodeHandle, ProceduralSkyParams, Scene,
};
use slotmap::SlotMap;

use super::{LightId, SceneError};

/// Environment lighting source synced to `myth_scene::Scene` background and environment.
#[derive(Debug, Clone, PartialEq)]
pub enum EnvSource {
    SolidColor(LinearColor),
    GradientSky {
        top: LinearColor,
        bottom: LinearColor,
    },
    ProceduralSky(ProceduralSkyParams),
    EquirectHdr(PathBuf),
}

impl Default for EnvSource {
    fn default() -> Self {
        Self::ProceduralSky(ProceduralSkyParams::default())
    }
}

/// Directional sun light parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunLight {
    pub direction: Vec3,
    pub color: LinearColor,
    pub intensity: f32,
}

impl Default for SunLight {
    fn default() -> Self {
        Self {
            direction: Vec3::new(0.4, 0.85, 0.35).normalize(),
            color: LinearColor::WHITE,
            intensity: 2.5,
        }
    }
}

/// Punctual light kind for [`SceneLight`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SceneLightKind {
    Point,
    Spot {
        direction: Vec3,
        inner_cone: f32,
        outer_cone: f32,
    },
}

/// Punctual light entry managed by [`SceneLighting`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneLight {
    pub position: Vec3,
    pub color: LinearColor,
    pub intensity: f32,
    pub range: f32,
    pub kind: SceneLightKind,
}

impl SceneLight {
    #[must_use]
    pub fn point(position: Vec3, color: LinearColor, intensity: f32, range: f32) -> Self {
        Self {
            position,
            color,
            intensity: intensity.max(0.0),
            range: range.max(0.01),
            kind: SceneLightKind::Point,
        }
    }

    #[must_use]
    pub fn spot(
        position: Vec3,
        direction: Vec3,
        color: LinearColor,
        intensity: f32,
        range: f32,
        inner_cone: f32,
        outer_cone: f32,
    ) -> Self {
        Self {
            position,
            color,
            intensity: intensity.max(0.0),
            range: range.max(0.01),
            kind: SceneLightKind::Spot {
                direction: direction.try_normalize().unwrap_or(Vec3::NEG_Y),
                inner_cone: inner_cone.max(0.0),
                outer_cone: outer_cone.max(inner_cone.max(0.0)),
            },
        }
    }
}

/// Per-scene lighting, environment IBL, punctual lights, and skybox settings.
#[derive(Debug)]
pub struct SceneLighting {
    pub sun: SunLight,
    pub ambient_color: LinearColor,
    pub ibl_intensity: f32,
    pub draw_skybox: bool,
    pub clear_color: LinearColor,
    env: EnvSource,
    env_dirty: bool,
    sun_dirty: bool,
    sun_node: Option<NodeHandle>,
    lights: SlotMap<LightId, SceneLight>,
    light_nodes: HashMap<LightId, NodeHandle>,
    dirty_lights: Vec<LightId>,
    removed_light_nodes: Vec<NodeHandle>,
}

impl Default for SceneLighting {
    fn default() -> Self {
        Self {
            sun: SunLight::default(),
            ambient_color: LinearColor::rgb(0.15, 0.18, 0.22),
            ibl_intensity: 1.0,
            draw_skybox: true,
            clear_color: LinearColor::rgb(0.04, 0.05, 0.07),
            env: EnvSource::default(),
            env_dirty: true,
            sun_dirty: true,
            sun_node: None,
            lights: SlotMap::with_key(),
            light_nodes: HashMap::new(),
            dirty_lights: Vec::new(),
            removed_light_nodes: Vec::new(),
        }
    }
}

impl SceneLighting {
    pub fn set_sun(&mut self, direction: Vec3, color: LinearColor, intensity: f32) {
        let dir = direction
            .try_normalize()
            .unwrap_or_else(|| Vec3::new(0.4, 0.85, 0.35).normalize());
        self.sun = SunLight {
            direction: dir,
            color,
            intensity: intensity.max(0.0),
        };
        self.sun_dirty = true;
        if let EnvSource::ProceduralSky(ref mut sky) = self.env {
            sky.set_sun_direction(dir);
            self.env_dirty = true;
        }
    }

    pub fn set_sky(&mut self, params: ProceduralSkyParams) {
        self.env = EnvSource::ProceduralSky(params);
        self.env_dirty = true;
    }

    /// Configures a flat color sky without enabling the daytime physical sky IBL.
    pub fn set_solid_sky(&mut self, color: LinearColor) {
        self.env = EnvSource::SolidColor(color);
        self.env_dirty = true;
    }

    /// Configures a vertical two-stop gradient background without daytime physical sky IBL.
    pub fn set_gradient_sky(&mut self, top: LinearColor, bottom: LinearColor) {
        self.env = EnvSource::GradientSky { top, bottom };
        self.env_dirty = true;
    }

    /// Configures a Radiance `.hdr` equirectangular file as this scene's IBL environment.
    pub fn set_env_hdr(&mut self, path: impl Into<PathBuf>) {
        self.env = EnvSource::EquirectHdr(path.into());
        self.env_dirty = true;
    }

    pub fn set_draw_skybox(&mut self, draw: bool) {
        if self.draw_skybox != draw {
            self.draw_skybox = draw;
            self.env_dirty = true;
        }
    }

    pub fn set_clear_color(&mut self, color: LinearColor) {
        if self.clear_color != color {
            self.clear_color = color;
            if !self.draw_skybox {
                self.env_dirty = true;
            }
        }
    }

    #[must_use]
    pub fn env_source(&self) -> &EnvSource {
        &self.env
    }

    pub fn add_light(&mut self, light: SceneLight) -> LightId {
        let id = self.lights.insert(light);
        self.dirty_lights.push(id);
        id
    }

    pub fn update_light(&mut self, id: LightId, light: SceneLight) -> bool {
        if let Some(slot) = self.lights.get_mut(id) {
            *slot = light;
            self.dirty_lights.push(id);
            true
        } else {
            false
        }
    }

    pub fn remove_light(&mut self, id: LightId) -> bool {
        if self.lights.remove(id).is_some() {
            if let Some(handle) = self.light_nodes.remove(&id) {
                self.removed_light_nodes.push(handle);
            }
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn light(&self, id: LightId) -> Option<&SceneLight> {
        self.lights.get(id)
    }

    /// Synchronizes sun, punctual lights, skybox, and IBL environment onto `scene`.
    ///
    /// # Errors
    /// Returns [`SceneError::TextureLoad`] if loading an `.hdr` environment file fails.
    pub fn sync_to_myth_scene(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        shadows_enabled: bool,
    ) -> Result<(), SceneError> {
        scene.environment.set_intensity(self.ibl_intensity.max(0.0));
        scene.environment.set_ambient_light(Vec3::new(
            self.ambient_color.r,
            self.ambient_color.g,
            self.ambient_color.b,
        ));

        self.sync_sun(scene, shadows_enabled);
        self.sync_punctual_lights(scene);
        self.sync_environment(scene, assets)?;
        Ok(())
    }

    fn sync_sun(&mut self, scene: &mut Scene, shadows_enabled: bool) {
        let color = Vec3::new(self.sun.color.r, self.sun.color.g, self.sun.color.b);
        let cast_shadows = shadows_enabled && self.sun.intensity > 0.0;
        let node = match self.sun_node {
            Some(handle) if scene.node(handle).is_some() => handle,
            _ => {
                let mut light = Light::new_directional(color, self.sun.intensity);
                light.cast_shadows = cast_shadows;
                let handle = scene.add_light(light);
                self.sun_node = Some(handle);
                self.sun_dirty = true;
                handle
            }
        };

        if let Some(light) = scene.light_mut(node) {
            if light.cast_shadows != cast_shadows {
                light.cast_shadows = cast_shadows;
            }
            if self.sun_dirty {
                light.color = color;
                light.intensity = self.sun.intensity;
            }
        }
        if self.sun_dirty {
            // Myth directional lights emit along local -Z; orient -Z opposite to sun_direction.
            let emit_dir = (-self.sun.direction).try_normalize().unwrap_or(Vec3::NEG_Y);
            let rot = rotation_from_neg_z(emit_dir);
            if let Some(n) = scene.node_mut(node) {
                n.transform.rotation = rot;
            }
            self.sun_dirty = false;
        }
    }

    fn sync_punctual_lights(&mut self, scene: &mut Scene) {
        for handle in self.removed_light_nodes.drain(..) {
            scene.remove_node(handle);
        }
        for id in self.dirty_lights.drain(..) {
            let Some(&spec) = self.lights.get(id) else {
                continue;
            };
            let color = Vec3::new(spec.color.r, spec.color.g, spec.color.b);
            let light = match spec.kind {
                SceneLightKind::Point => Light::new_point(color, spec.intensity, spec.range),
                SceneLightKind::Spot {
                    inner_cone,
                    outer_cone,
                    ..
                } => Light::new_spot(color, spec.intensity, spec.range, inner_cone, outer_cone),
            };
            let handle = if let Some(&existing) = self.light_nodes.get(&id) {
                if let Some(existing_light) = scene.light_mut(existing) {
                    existing_light.color = color;
                    existing_light.intensity = spec.intensity;
                    existing_light.kind = light.kind;
                }
                existing
            } else {
                let h = scene.add_light(light);
                self.light_nodes.insert(id, h);
                h
            };

            if let Some(node) = scene.node_mut(handle) {
                node.transform.position = spec.position;
                if let SceneLightKind::Spot { direction, .. } = spec.kind {
                    node.transform.rotation = rotation_from_neg_z(direction);
                }
            }
        }
    }

    fn sync_environment(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
    ) -> Result<(), SceneError> {
        if !self.env_dirty {
            return Ok(());
        }

        if !self.draw_skybox {
            scene.background.set_mode(BackgroundMode::Color(Vec4::new(
                self.clear_color.r,
                self.clear_color.g,
                self.clear_color.b,
                self.clear_color.a,
            )));
            scene
                .environment
                .set_env_map(None::<mani::render3d::myth_resources::TextureHandle>);
            self.env_dirty = false;
            return Ok(());
        }

        match &self.env {
            EnvSource::SolidColor(color) => {
                scene.background.set_mode(BackgroundMode::Color(Vec4::new(
                    color.r, color.g, color.b, color.a,
                )));
                scene
                    .environment
                    .set_env_map(None::<mani::render3d::myth_resources::TextureHandle>);
            }
            EnvSource::GradientSky { top, bottom } => {
                scene.background.set_mode(BackgroundMode::Gradient {
                    top: Vec4::new(top.r, top.g, top.b, 1.0),
                    bottom: Vec4::new(bottom.r, bottom.g, bottom.b, 1.0),
                });
                scene
                    .environment
                    .set_env_map(None::<mani::render3d::myth_resources::TextureHandle>);
            }
            EnvSource::ProceduralSky(params) => {
                scene
                    .background
                    .set_mode(BackgroundMode::Procedural(params.clone()));
                scene
                    .environment
                    .set_env_map(None::<mani::render3d::myth_resources::TextureHandle>);
            }
            EnvSource::EquirectHdr(path) => {
                let path_str = path.to_string_lossy();
                let handle = assets
                    .load_hdr_texture_blocking(path_str.as_ref())
                    .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?;
                scene.environment.set_env_map(Some(handle));
                scene.background.set_mode(BackgroundMode::Texture {
                    source: handle.into(),
                    rotation: 0.0,
                    intensity: self.ibl_intensity.max(0.0),
                    mapping: BackgroundMapping::Equirectangular,
                });
            }
        }
        self.env_dirty = false;
        Ok(())
    }
}

fn rotation_from_neg_z(dir: Vec3) -> Quat {
    let target = dir.try_normalize().unwrap_or(Vec3::NEG_Z);
    Quat::from_rotation_arc(Vec3::NEG_Z, target)
}

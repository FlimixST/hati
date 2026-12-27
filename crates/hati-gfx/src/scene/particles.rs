//! 3D particle emitters wired directly into `mani::render3d::ParticlePass` via `RenderPassNode`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use glam::{Mat4, Vec3};
use mani::gpu::{BlendMode, MsaaSamples};
use mani::render3d::{
    ParticleDrawInstance, ParticlePass, ParticleShape, PassContext, PassStage, PrepareContext,
    RenderError, RenderPassNode,
};
use mani::scene::{ParticleConfig, ParticleSystem};
use mani::shader::ShaderId;
use slotmap::SlotMap;

use super::EmitterId;

const EMITTER_CAPACITY_MAX: usize = 16_384;

/// Configuration for creating a particle emitter in a scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterDesc {
    pub capacity: usize,
    pub config: ParticleConfig,
    pub shape: ParticleShape,
    pub blend: BlendMode,
    pub seed: u64,
    pub emitting: bool,
}

impl Default for EmitterDesc {
    fn default() -> Self {
        Self {
            capacity: 512,
            config: ParticleConfig::default(),
            shape: ParticleShape::Soft,
            blend: BlendMode::Additive,
            seed: 1,
            emitting: true,
        }
    }
}

#[derive(Debug)]
struct EmitterEntry {
    system: ParticleSystem,
    shape: ParticleShape,
    blend: BlendMode,
}

#[derive(Debug, Default)]
pub(crate) struct ParticleFrameBatch {
    pub camera_view: Mat4,
    pub camera_proj: Mat4,
    pub groups: HashMap<(ParticleShape, BlendMode), Vec<ParticleDrawInstance>>,
}

/// Manages all particle emitters in a scene and prepares instanced billboard batches for rendering.
#[derive(Debug)]
pub struct SceneParticles {
    emitters: SlotMap<EmitterId, EmitterEntry>,
    shared_batch: Arc<Mutex<ParticleFrameBatch>>,
}

impl Default for SceneParticles {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneParticles {
    pub fn new() -> Self {
        Self {
            emitters: SlotMap::with_key(),
            shared_batch: Arc::new(Mutex::new(ParticleFrameBatch::default())),
        }
    }

    pub(crate) fn create_render_pass_node(
        &self,
        particle_shader: ShaderId,
    ) -> Box<dyn RenderPassNode> {
        Box::new(SceneParticlePassNode {
            particle_shader,
            passes: HashMap::new(),
            shared_batch: Arc::clone(&self.shared_batch),
        })
    }

    pub fn add_emitter(&mut self, desc: EmitterDesc) -> EmitterId {
        let cap = desc.capacity.clamp(1, EMITTER_CAPACITY_MAX);
        let mut system = ParticleSystem::new(cap, desc.config, desc.seed);
        system.set_emitting(desc.emitting);
        self.emitters.insert(EmitterEntry {
            system,
            shape: desc.shape,
            blend: desc.blend,
        })
    }

    pub fn remove_emitter(&mut self, id: EmitterId) -> bool {
        self.emitters.remove(id).is_some()
    }

    pub fn set_emitting(&mut self, id: EmitterId, emitting: bool) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.set_emitting(emitting);
            true
        } else {
            false
        }
    }

    pub fn set_origin(&mut self, id: EmitterId, origin: Vec3) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.config.origin = origin;
            true
        } else {
            false
        }
    }

    pub fn emitter_config_mut(&mut self, id: EmitterId) -> Option<&mut ParticleConfig> {
        self.emitters
            .get_mut(id)
            .map(|entry| &mut entry.system.config)
    }

    pub fn burst(&mut self, id: EmitterId, count: usize) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.burst(count);
            true
        } else {
            false
        }
    }

    pub fn clear_emitter(&mut self, id: EmitterId) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.clear();
            true
        } else {
            false
        }
    }

    pub fn alive_count(&self, id: EmitterId) -> usize {
        self.emitters
            .get(id)
            .map_or(0, |entry| entry.system.alive_count())
    }

    pub fn total_alive_count(&self) -> usize {
        self.emitters
            .values()
            .map(|entry| entry.system.alive_count())
            .sum()
    }

    /// Advances all emitters by `dt_sec`.
    pub fn update(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        for entry in self.emitters.values_mut() {
            entry.system.update(dt_sec);
        }
    }

    /// Copies live particles into the shared batch read by `SceneParticlePassNode` inside `Renderer3D`.
    pub(crate) fn publish_frame(&self, camera_view: Mat4, camera_proj: Mat4) {
        let mut batch = self
            .shared_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        batch.camera_view = camera_view;
        batch.camera_proj = camera_proj;
        for list in batch.groups.values_mut() {
            list.clear();
        }

        for entry in self.emitters.values() {
            let src = entry.system.gpu_particles();
            if src.is_empty() {
                continue;
            }
            let dst = batch.groups.entry((entry.shape, entry.blend)).or_default();
            for p in src {
                dst.push(ParticleDrawInstance {
                    position: p.position,
                    size: p.size,
                    color: p.color.to_array(),
                });
            }
        }
    }
}

/// `RenderPassNode` registered on `Renderer3D` (`PassStage::AfterMain`) that draws all scene particles.
#[derive(Debug)]
struct SceneParticlePassNode {
    particle_shader: ShaderId,
    passes: HashMap<(ParticleShape, BlendMode), ParticlePass>,
    shared_batch: Arc<Mutex<ParticleFrameBatch>>,
}

impl RenderPassNode for SceneParticlePassNode {
    fn name(&self) -> &str {
        "hati_scene_particles"
    }

    fn stage(&self) -> PassStage {
        PassStage::AfterMain
    }

    fn prepare(&mut self, _ctx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        for pass in self.passes.values_mut() {
            pass.begin_frame();
        }
        Ok(())
    }

    fn execute(&mut self, ctx: &mut PassContext<'_>) -> Result<(), RenderError> {
        let batch = self
            .shared_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let view = batch.camera_view;
        let proj = batch.camera_proj;

        for (&(shape, blend), instances) in &batch.groups {
            if instances.is_empty() {
                continue;
            }
            if !self.passes.contains_key(&(shape, blend)) {
                let pass = ParticlePass::new(ctx.ctx, self.particle_shader)?;
                self.passes.insert((shape, blend), pass);
            }
            if let Some(pass) = self.passes.get_mut(&(shape, blend)) {
                pass.draw(
                    ctx.ctx,
                    ctx.encoder,
                    ctx.shaders,
                    ctx.color_view,
                    None,
                    Some(ctx.depth_view),
                    ctx.color_format,
                    MsaaSamples::Off,
                    blend,
                    shape,
                    view,
                    proj,
                    instances,
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_emitter_bursts_updates_and_publishes_groups() {
        let mut particles = SceneParticles::new();
        let id = particles.add_emitter(EmitterDesc {
            capacity: 64,
            emitting: false,
            shape: ParticleShape::Star,
            blend: BlendMode::Additive,
            ..EmitterDesc::default()
        });
        assert!(particles.burst(id, 10));
        particles.update(0.016);
        assert_eq!(particles.alive_count(id), 10);

        particles.publish_frame(Mat4::IDENTITY, Mat4::IDENTITY);
        let batch = particles
            .shared_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let group = batch
            .groups
            .get(&(ParticleShape::Star, BlendMode::Additive))
            .unwrap();
        assert_eq!(group.len(), 10);
    }
}

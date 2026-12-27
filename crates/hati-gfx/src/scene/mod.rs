//! Complete 3D scene engine over `mani-scene`, `mani-render`, `mani-anim`, `mani-physics`,
//! and `mani-mmd`, with per-scene `PostProcessStack`, IBL, and wired `ParticlePass`.

pub mod camera;
pub mod lighting;
pub mod loader;
pub mod mmd;
pub mod particles;
pub mod physics;
pub mod post;

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{Mat4, Quat, Vec3};
use hati_core::Waker;
use mani::anim::{
    AlphaMode, AnimationClip, AnimationPlayer, LoadedGltf, PlaybackMode, Pose, Skeleton,
};
use mani::audio::{AudioBus, AudioEngine, PlayOptions, VoiceHandle};
use mani::core::{ColorSpace, Handle, ImageData, LinearColor, Transform};
use mani::gpu::{
    BlendMode, GpuContext, GpuTexture, MsaaSamples, RenderTarget, RenderTargetDesc, TextureId,
};
use mani::mmd::{LoadedPmx, MmdError, MmdShaders, MmdSkinKind, register_mmd_shaders};
use mani::physics::PhysicsError;
use mani::render3d::{
    BuiltinShaders, CascadeConfig, DrawItem, GpuMaterial, GpuMesh, IblBaker, MaterialStore,
    MeshStore, PbrMaterial, RenderError, Renderer3D, SceneFrame, register_builtin_3d_shaders,
};
use mani::shader::{DynamicMaterial, ShaderId, ShaderRegistry};
use slotmap::{SlotMap, new_key_type};
use thiserror::Error;

use crate::scene::camera::SceneCamera;
use crate::scene::lighting::SceneLighting;
use crate::scene::loader::{
    AsyncModelLoader, CompletedModelLoad, LoadedModel, ModelLoadError, PrimitiveKind,
    load_model_sync,
};
use crate::scene::mmd::MmdCharacter;
use crate::scene::particles::SceneParticles;
use crate::scene::physics::ScenePhysics;
use crate::scene::post::ScenePostState;

new_key_type! {
    /// Generational handle identifying a 3D scene owned by [`SceneManager`].
    pub struct SceneId;
    /// Generational handle identifying a node within a [`SceneInstance`].
    pub struct NodeId;
    /// Generational handle identifying a punctual light within a [`SceneInstance`].
    pub struct LightId;
    /// Generational handle identifying a particle emitter within a [`SceneInstance`].
    pub struct EmitterId;
}

const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SCENE_DIM_MAX: u32 = 8192;

#[derive(Debug, Error)]
pub enum SceneError {
    #[error("scene not found")]
    SceneNotFound,
    #[error("node not found")]
    NodeNotFound,
    #[error("invalid scene dimensions")]
    InvalidDimensions,
    #[error("render error: {0}")]
    Render(#[from] RenderError),
    #[error("gpu error: {0}")]
    Gpu(#[from] mani::gpu::GpuError),
    #[error("model load error: {0}")]
    ModelLoad(#[from] ModelLoadError),
    #[error("mmd error: {0}")]
    Mmd(#[from] MmdError),
    #[error("physics error: {0}")]
    Physics(#[from] PhysicsError),
    #[error("texture load error: {0}")]
    TextureLoad(String),
}

/// Optional skeletal animation state for non-MMD skinned glTF nodes.
#[derive(Debug)]
pub struct SkinnedRig {
    pub skeleton: Skeleton,
    pub pose: Pose,
    pub player: AnimationPlayer,
    pub clips: Vec<AnimationClip>,
}

/// Transformable node in a [`SceneInstance`] graph.
#[derive(Debug)]
pub struct SceneNode {
    pub name: String,
    pub parent: Option<NodeId>,
    pub transform: Transform,
    pub visible: bool,
    pub cast_shadows: bool,
    pub tint: LinearColor,
    pub mesh: Option<Handle<GpuMesh>>,
    pub materials: Vec<Handle<GpuMaterial>>,
    pub pbr_materials: Vec<PbrMaterial>,
    pub skinned: Option<SkinnedRig>,
}

impl SceneNode {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            parent: None,
            transform: Transform::IDENTITY,
            visible: true,
            cast_shadows: true,
            tint: LinearColor::WHITE,
            mesh: None,
            materials: Vec::new(),
            pbr_materials: Vec::new(),
            skinned: None,
        }
    }
}

/// Independent 3D scene owning its own `Renderer3D`, `PostProcessStack`, `IblEnv`,
/// `ParticlePass`, camera, lighting, physics world, and node graph.
#[derive(Debug)]
pub struct SceneInstance {
    pub camera: SceneCamera,
    pub lighting: SceneLighting,
    pub post: ScenePostState,
    pub particles: SceneParticles,
    pub physics: ScenePhysics,
    pub nodes: SlotMap<NodeId, SceneNode>,
    pub mmd_rigs: HashMap<NodeId, MmdCharacter>,
    owned_meshes: Vec<Handle<GpuMesh>>,
    owned_materials: Vec<Handle<GpuMaterial>>,
    owned_textures: Vec<TextureId>,
    renderer: Renderer3D,
    render_target: Option<RenderTarget>,
    audio: Option<AudioEngine>,
    music_voice: Option<VoiceHandle>,
    music_started_at: Option<Instant>,
    music_paused_elapsed: f32,
    music_duration_sec: f32,
    music_looping: bool,
    pub paused: bool,
    pub shadows_enabled: bool,
    pub msaa: MsaaSamples,
    fps_limit: Option<f32>,
    next_frame_at: Option<Instant>,
    last_render_at: Option<Instant>,
    time_sec: f32,
    fps_ema: f32,
}

impl SceneInstance {
    fn new(
        ctx: &GpuContext,
        shaders: &mut ShaderRegistry,
        builtin: &BuiltinShaders,
    ) -> Result<Self, SceneError> {
        let mut renderer = Renderer3D::new(ctx, shaders, CascadeConfig::default())?;
        let particles = SceneParticles::new();
        renderer.add_pass(particles.create_render_pass_node(builtin.particle_3d));

        Ok(Self {
            camera: SceneCamera::default(),
            lighting: SceneLighting::default(),
            post: ScenePostState::default(),
            particles,
            physics: ScenePhysics::new(),
            nodes: SlotMap::with_key(),
            mmd_rigs: HashMap::new(),
            owned_meshes: Vec::new(),
            owned_materials: Vec::new(),
            owned_textures: Vec::new(),
            renderer,
            render_target: None,
            audio: None,
            music_voice: None,
            music_started_at: None,
            music_paused_elapsed: 0.0,
            music_duration_sec: 0.0,
            music_looping: false,
            paused: false,
            shadows_enabled: true,
            msaa: MsaaSamples::Off,
            fps_limit: None,
            next_frame_at: None,
            last_render_at: None,
            time_sec: 0.0,
            fps_ema: 0.0,
        })
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            if let Some(started) = self.music_started_at.take() {
                self.music_paused_elapsed += started.elapsed().as_secs_f32();
            }
            if let (Some(engine), Some(voice)) = (self.audio.as_mut(), self.music_voice) {
                let _ = engine.pause_voice(voice, Duration::ZERO);
            }
        } else {
            self.next_frame_at = None;
            if self.music_voice.is_some() {
                self.music_started_at = Some(Instant::now());
            }
            if let (Some(engine), Some(voice)) = (self.audio.as_mut(), self.music_voice) {
                let _ = engine.resume_voice(voice, Duration::ZERO);
            }
        }
    }

    pub fn set_fps_limit(&mut self, fps: Option<f32>) {
        self.fps_limit = fps
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.clamp(1.0, 240.0));
        self.next_frame_at = None;
    }

    pub fn is_due(&self, now: Instant) -> bool {
        !self.paused && self.next_frame_at.is_none_or(|t| now >= t)
    }

    pub fn next_frame_at(&self) -> Option<Instant> {
        if self.paused {
            None
        } else {
            self.next_frame_at
        }
    }

    pub fn mark_rendered(&mut self, now: Instant) {
        if let Some(prev) = self.last_render_at {
            let dt = now.saturating_duration_since(prev).as_secs_f32();
            if dt > 1e-4 {
                let inst_fps = (1.0 / dt).clamp(1.0, 1000.0);
                self.fps_ema = if self.fps_ema <= 0.0 {
                    inst_fps
                } else {
                    self.fps_ema * 0.9 + inst_fps * 0.1
                };
            }
        }
        self.last_render_at = Some(now);
        if let Some(fps) = self.fps_limit {
            let interval = Duration::from_secs_f32(1.0 / fps);
            let next = match self.next_frame_at {
                Some(prev) if prev + interval > now => prev + interval,
                _ => now + interval,
            };
            self.next_frame_at = Some(next);
        } else {
            self.next_frame_at = None;
        }
    }

    /// Sets or clears `node`'s parent, rejecting self-links and ancestor cycles.
    pub fn set_parent(&mut self, node: NodeId, parent: Option<NodeId>) -> bool {
        if !self.nodes.contains_key(node) {
            return false;
        }
        if let Some(p) = parent {
            if p == node || !self.nodes.contains_key(p) {
                return false;
            }
            let mut cur = Some(p);
            for _ in 0..64 {
                let Some(id) = cur else {
                    break;
                };
                if id == node {
                    return false;
                }
                cur = self.nodes.get(id).and_then(|n| n.parent);
            }
        }
        if let Some(entry) = self.nodes.get_mut(node) {
            entry.parent = parent;
            return true;
        }
        false
    }

    /// Loads and plays a background music track on this scene's audio engine.
    ///
    /// # Errors
    /// Returns an error string if the audio device or audio file fails to open.
    pub fn play_music(&mut self, path: &Path, looping: bool, volume: f32) -> Result<(), String> {
        if self.audio.is_none() {
            self.audio = Some(AudioEngine::new().map_err(|e| e.to_string())?);
        }
        let Some(ref mut engine) = self.audio else {
            return Err("audio engine unavailable".to_string());
        };
        if let Some(prev) = self.music_voice.take() {
            let _ = engine.stop_voice(prev, Duration::ZERO);
        }
        let sound = engine
            .load_sound_from_file(path)
            .map_err(|e| e.to_string())?;
        let duration_sec = engine
            .sound_duration(sound)
            .map(|d| d.as_secs_f32())
            .unwrap_or(0.0);
        let voice = engine
            .play(
                sound,
                PlayOptions {
                    bus: AudioBus::Music,
                    volume: volume.clamp(0.0, 2.0),
                    looping,
                    ..PlayOptions::default()
                },
            )
            .map_err(|e| e.to_string())?;
        self.music_voice = Some(voice);
        self.music_duration_sec = duration_sec;
        self.music_looping = looping;
        self.music_paused_elapsed = 0.0;
        self.music_started_at = (!self.paused).then(Instant::now);
        Ok(())
    }

    fn master_music_time(&self) -> Option<f32> {
        self.music_voice?;
        let elapsed = self.music_paused_elapsed
            + self
                .music_started_at
                .map_or(0.0, |t| t.elapsed().as_secs_f32());
        if self.music_duration_sec > 0.0 {
            if self.music_looping {
                Some(elapsed.rem_euclid(self.music_duration_sec))
            } else {
                Some(elapsed.min(self.music_duration_sec))
            }
        } else {
            Some(elapsed)
        }
    }

    pub fn time_sec(&self) -> f32 {
        self.time_sec
    }

    pub fn fps(&self) -> f32 {
        self.fps_ema
    }

    pub fn post_stack(&self) -> &mani::render3d::PostProcessStack {
        self.renderer.post_stack()
    }

    pub fn add_empty_node(&mut self, name: impl Into<String>) -> NodeId {
        self.nodes.insert(SceneNode::new(name))
    }

    pub fn remove_node(&mut self, node: NodeId) -> bool {
        self.physics.remove_body(node);
        self.mmd_rigs.remove(&node);
        for other in self.nodes.values_mut() {
            if other.parent == Some(node) {
                other.parent = None;
            }
        }
        self.nodes.remove(node).is_some()
    }

    pub fn set_pos(&mut self, node: NodeId, pos: Vec3) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.transform.position = pos;
        let transform = entry.transform;
        if self.physics.body_handle(node).is_some() {
            let _ = self.physics.set_transform(node, transform);
        }
        true
    }

    pub fn set_rot(&mut self, node: NodeId, rot: Quat) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.transform.rotation = rot;
        let transform = entry.transform;
        if self.physics.body_handle(node).is_some() {
            let _ = self.physics.set_transform(node, transform);
        }
        true
    }

    pub fn set_scale(&mut self, node: NodeId, scale: Vec3) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.transform.scale = scale;
        true
    }

    pub fn set_tint(&mut self, node: NodeId, tint: LinearColor) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.tint = tint;
        true
    }

    pub fn set_visible(&mut self, node: NodeId, visible: bool) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.visible = visible;
        true
    }

    pub fn set_cast_shadows(&mut self, node: NodeId, cast: bool) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.cast_shadows = cast;
        true
    }

    pub fn get_pos(&self, node: NodeId) -> Option<Vec3> {
        self.nodes.get(node).map(|n| n.transform.position)
    }

    pub fn get_rot(&self, node: NodeId) -> Option<Quat> {
        self.nodes.get(node).map(|n| n.transform.rotation)
    }

    pub fn get_scale(&self, node: NodeId) -> Option<Vec3> {
        self.nodes.get(node).map(|n| n.transform.scale)
    }

    pub fn get_velocity(&self, node: NodeId) -> Option<Vec3> {
        self.physics.velocity(node)
    }

    /// Computes world transform for `node`, walking up parent links with cycle protection.
    pub fn world_matrix(&self, node: NodeId) -> Mat4 {
        let mut chain = Vec::with_capacity(8);
        let mut cur = Some(node);
        for _ in 0..64 {
            let Some(id) = cur else {
                break;
            };
            let Some(entry) = self.nodes.get(id) else {
                break;
            };
            chain.push(entry.transform.to_mat4());
            cur = entry.parent;
        }
        let mut mat = Mat4::IDENTITY;
        for local in chain.into_iter().rev() {
            mat *= local;
        }
        mat
    }

    pub fn color_view(&self) -> Option<&wgpu::TextureView> {
        self.render_target.as_ref().map(RenderTarget::color_view)
    }
}

/// Shared GPU asset store and multi-scene coordinator.
pub struct SceneManager {
    builtin_shaders: BuiltinShaders,
    mmd_shaders: MmdShaders,
    ibl_baker: IblBaker,
    meshes: MeshStore,
    materials: MaterialStore,
    texture_cache: HashMap<PathBuf, TextureId>,
    scenes: SlotMap<SceneId, SceneInstance>,
    async_loader: AsyncModelLoader,
}

impl SceneManager {
    /// Initializes shared 3D shader modules, `IblBaker`, `MeshStore`, and `MaterialStore`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if built-in shaders or GPU resources fail to initialize.
    pub fn new(
        ctx: &GpuContext,
        shaders: &mut ShaderRegistry,
        waker: Waker,
    ) -> Result<Self, SceneError> {
        let builtin_shaders = register_builtin_3d_shaders(shaders);
        let mmd_shaders = register_mmd_shaders(shaders);
        let ibl_baker = IblBaker::new(ctx, shaders, &builtin_shaders)?;
        let meshes = MeshStore::new();
        let materials = MaterialStore::new(ctx, builtin_shaders.pbr)?;

        Ok(Self {
            builtin_shaders,
            mmd_shaders,
            ibl_baker,
            meshes,
            materials,
            texture_cache: HashMap::new(),
            scenes: SlotMap::with_key(),
            async_loader: AsyncModelLoader::new(waker),
        })
    }

    pub fn builtin_shaders(&self) -> BuiltinShaders {
        self.builtin_shaders
    }

    pub fn mmd_shaders(&self) -> MmdShaders {
        self.mmd_shaders
    }

    pub fn meshes(&self) -> &MeshStore {
        &self.meshes
    }

    pub fn meshes_mut(&mut self) -> &mut MeshStore {
        &mut self.meshes
    }

    pub fn materials(&self) -> &MaterialStore {
        &self.materials
    }

    pub fn materials_mut(&mut self) -> &mut MaterialStore {
        &mut self.materials
    }

    /// Creates a new isolated [`SceneInstance`] with its own `PostProcessStack`, IBL, and `ParticlePass`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene's `Renderer3D` fails to initialize.
    pub fn create_scene(
        &mut self,
        ctx: &GpuContext,
        shaders: &mut ShaderRegistry,
    ) -> Result<SceneId, SceneError> {
        let instance = SceneInstance::new(ctx, shaders, &self.builtin_shaders)?;
        Ok(self.scenes.insert(instance))
    }

    pub fn destroy_scene(&mut self, id: SceneId) -> bool {
        let Some(scene) = self.scenes.remove(id) else {
            return false;
        };
        for mesh in scene.owned_meshes {
            let _ = self.meshes.remove(mesh);
        }
        for mat in scene.owned_materials {
            let _ = self.materials.remove(mat);
        }
        for tex in scene.owned_textures {
            let _ = self.materials.remove_texture(tex);
        }
        if self.scenes.is_empty() {
            for (_, tex) in self.texture_cache.drain() {
                let _ = self.materials.remove_texture(tex);
            }
        }
        true
    }

    pub fn scene(&self, id: SceneId) -> Option<&SceneInstance> {
        self.scenes.get(id)
    }

    pub fn scene_mut(&mut self, id: SceneId) -> Option<&mut SceneInstance> {
        self.scenes.get_mut(id)
    }

    /// Loads an image file as an sRGB GPU texture, reusing cached textures by path.
    ///
    /// # Errors
    /// Returns [`SceneError::TextureLoad`] if reading or decoding the image fails.
    pub fn load_texture_srgb(
        &mut self,
        ctx: &GpuContext,
        path: &Path,
    ) -> Result<TextureId, SceneError> {
        if let Some(&id) = self.texture_cache.get(path) {
            return Ok(id);
        }
        let rgba = image::ImageReader::open(path)
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .with_guessed_format()
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .decode()
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .to_rgba8();
        let (w, h) = rgba.dimensions();
        let img = ImageData::from_rgba(w, h, rgba.into_raw())
            .map_err(|e| SceneError::TextureLoad(e.to_string()))?;
        let gpu_tex = GpuTexture::from_image(ctx, &img, ColorSpace::Srgb, true, None)?;
        let id = self.materials.register_texture(Arc::new(gpu_tex));
        self.texture_cache.insert(path.to_path_buf(), id);
        Ok(id)
    }

    /// Picks the closest visible mesh node intersected by a screen-space ray at `(x, y)` in `(w, h)`.
    pub fn pick_node(
        &self,
        scene_id: SceneId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Option<NodeId> {
        let scene = self.scenes.get(scene_id)?;
        let w = width.max(1.0);
        let h = height.max(1.0);
        let cam = scene.camera.to_render_camera(w as u32, h as u32);
        let inv_vp = (cam.proj * cam.view).inverse();
        let ndc_x = (x / w) * 2.0 - 1.0;
        let ndc_y = 1.0 - (y / h) * 2.0;
        let near_h = inv_vp * glam::Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
        let far_h = inv_vp * glam::Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
        if near_h.w.abs() <= 1e-6 || far_h.w.abs() <= 1e-6 {
            return None;
        }
        let origin = near_h.truncate() / near_h.w;
        let far_pt = far_h.truncate() / far_h.w;
        let dir = (far_pt - origin).try_normalize()?;

        let mut best: Option<(NodeId, f32)> = None;
        for (node_id, node) in &scene.nodes {
            if !node.visible {
                continue;
            }
            let Some(mesh_handle) = node.mesh else {
                continue;
            };
            let Some(gpu_mesh) = self.meshes.get(mesh_handle) else {
                continue;
            };
            let bs = gpu_mesh.bounding_sphere();
            let world = scene.world_matrix(node_id);
            let center = world.transform_point3(bs.center);
            let sx = world.x_axis.truncate().length();
            let sy = world.y_axis.truncate().length();
            let sz = world.z_axis.truncate().length();
            let radius = (bs.radius * sx.max(sy).max(sz)).max(0.05);

            let oc = origin - center;
            let b = oc.dot(dir);
            let c = oc.dot(oc) - radius * radius;
            let disc = b * b - c;
            if disc < 0.0 {
                continue;
            }
            let sqrt_d = disc.sqrt();
            let t = if -b - sqrt_d >= 0.0 {
                -b - sqrt_d
            } else if -b + sqrt_d >= 0.0 {
                -b + sqrt_d
            } else {
                continue;
            };
            if best.is_none_or(|(_, best_t)| t < best_t) {
                best = Some((node_id, t));
            }
        }
        best.map(|(id, _)| id)
    }

    /// Creates a primitive mesh node (`Box`, `Plane`, `Sphere`, or `Cylinder`) in `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if `scene_id` is invalid or GPU upload fails.
    pub fn add_primitive(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        name: impl Into<String>,
        kind: PrimitiveKind,
        material: &PbrMaterial,
    ) -> Result<NodeId, SceneError> {
        let mesh_data = kind.build_mesh();
        let mesh_handle = self.meshes.upload(ctx, &mesh_data)?;
        let mat_handle = self.materials.insert_pbr(ctx, material)?;
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        scene.owned_meshes.push(mesh_handle);
        scene.owned_materials.push(mat_handle);
        let mut node = SceneNode::new(name);
        node.mesh = Some(mesh_handle);
        node.materials.push(mat_handle);
        node.pbr_materials.push(material.clone());
        Ok(scene.nodes.insert(node))
    }

    /// Creates a node sharing `proto`'s GPU mesh (and materials when `material` is `None`).
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene or prototype node is missing, or material upload fails.
    pub fn add_instance(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        proto: NodeId,
        material: Option<&PbrMaterial>,
    ) -> Result<NodeId, SceneError> {
        let (mesh, proto_mats, proto_pbrs, proto_name, cast_shadows) = {
            let scene = self.scenes.get(scene_id).ok_or(SceneError::SceneNotFound)?;
            let src = scene.nodes.get(proto).ok_or(SceneError::NodeNotFound)?;
            (
                src.mesh,
                src.materials.clone(),
                src.pbr_materials.clone(),
                src.name.clone(),
                src.cast_shadows,
            )
        };
        let (materials, pbr_materials, new_mat) = if let Some(pbr) = material {
            let handle = self.materials.insert_pbr(ctx, pbr)?;
            (vec![handle], vec![pbr.clone()], Some(handle))
        } else {
            (proto_mats, proto_pbrs, None)
        };
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        if let Some(handle) = new_mat {
            scene.owned_materials.push(handle);
        }
        let mut node = SceneNode::new(proto_name);
        node.mesh = mesh;
        node.materials = materials;
        node.pbr_materials = pbr_materials;
        node.cast_shadows = cast_shadows;
        Ok(scene.nodes.insert(node))
    }

    /// Synchronously loads a `.gltf`, `.glb`, or `.pmx` model into `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if loading or GPU upload fails.
    pub fn load_model(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        path: impl AsRef<Path>,
    ) -> Result<Vec<NodeId>, SceneError> {
        let loaded = load_model_sync(path)?;
        self.instantiate_loaded_model(ctx, scene_id, loaded)
    }

    /// Queues an off-thread model load (`model_async`) and returns a correlation ID.
    ///
    /// # Errors
    /// Returns [`SceneError::ModelLoad`] if the async queue is full.
    pub fn load_model_async(&mut self, path: impl AsRef<Path>) -> Result<u64, SceneError> {
        Ok(self.async_loader.request(path.as_ref().to_path_buf())?)
    }

    /// Drains completed off-thread model loads so callers can instantiate them on the main thread.
    pub fn drain_async_models(&self, out: &mut Vec<CompletedModelLoad>) {
        self.async_loader.drain_completed(out);
    }

    /// Uploads a decoded [`LoadedModel`] into `scene_id` and returns the created node IDs.
    ///
    /// # Errors
    /// Returns [`SceneError`] if `scene_id` is missing or GPU upload fails.
    pub fn instantiate_loaded_model(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        loaded: LoadedModel,
    ) -> Result<Vec<NodeId>, SceneError> {
        match loaded {
            LoadedModel::Gltf(gltf) => self.instantiate_gltf(ctx, scene_id, *gltf),
            LoadedModel::Pmx(pmx) => {
                let node = self.instantiate_pmx(ctx, scene_id, *pmx)?;
                Ok(vec![node])
            }
        }
    }

    /// Updates a node's PBR material parameters on the GPU.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene, node, or material slot is missing.
    pub fn set_node_material(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        node_id: NodeId,
        slot: usize,
        material: &PbrMaterial,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let node = scene
            .nodes
            .get_mut(node_id)
            .ok_or(SceneError::NodeNotFound)?;
        if let Some(&existing) = node.materials.get(slot) {
            self.materials.update_pbr(ctx, existing, material)?;
        } else {
            let handle = self.materials.insert_pbr(ctx, material)?;
            if node.materials.len() <= slot {
                node.materials.resize(slot + 1, handle);
            }
            node.materials[slot] = handle;
            scene.owned_materials.push(handle);
        }
        if node.pbr_materials.len() <= slot {
            node.pbr_materials.resize(slot + 1, PbrMaterial::default());
        }
        node.pbr_materials[slot] = material.clone();
        Ok(())
    }

    /// Assigns a custom WGSL shader material (or resets to default PBR when `shader_id` is `None`).
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene/node is missing or shader compilation/reflection fails.
    pub fn set_node_custom_shader(
        &mut self,
        ctx: &GpuContext,
        shaders: &ShaderRegistry,
        scene_id: SceneId,
        node_id: NodeId,
        slot: usize,
        shader_id: Option<ShaderId>,
    ) -> Result<(), SceneError> {
        let handle = match shader_id {
            Some(sid) => {
                let dyn_mat = DynamicMaterial::new(sid);
                self.materials.insert_custom(ctx, shaders, &dyn_mat)?
            }
            None => self.materials.insert_pbr(ctx, &PbrMaterial::default())?,
        };
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let node = scene
            .nodes
            .get_mut(node_id)
            .ok_or(SceneError::NodeNotFound)?;
        if node.materials.len() <= slot {
            node.materials.resize(slot + 1, handle);
        }
        node.materials[slot] = handle;
        scene.owned_materials.push(handle);
        Ok(())
    }

    /// Enables PMX rigid-body and joint physics for an MMD character node.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene is missing or physics rig spawning fails.
    pub fn enable_mmd_physics(
        &mut self,
        scene_id: SceneId,
        node_id: NodeId,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let model_world = scene.world_matrix(node_id);
        let SceneInstance {
            mmd_rigs, physics, ..
        } = scene;
        if let Some(mmd) = mmd_rigs.get_mut(&node_id) {
            mmd.enable_physics(physics, node_id, model_world)?;
        }
        Ok(())
    }

    /// Advances camera tracks, physics, particles, glTF animations, and MMD rigs for `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if `scene_id` is missing or bone/material GPU updates fail.
    pub fn update_scene(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        dt_sec: f32,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        if scene.paused {
            return Ok(());
        }
        if dt_sec.is_finite() && dt_sec > 0.0 {
            scene.time_sec += dt_sec;
        }

        let master_t = scene.master_music_time();
        if let Some(mt) = master_t
            && scene.camera.has_vmd_playback()
        {
            scene.camera.set_vmd_time(mt);
        } else {
            scene.camera.update(dt_sec);
        }
        scene.particles.update(dt_sec);
        if let Some(ref mut audio) = scene.audio {
            audio.update();
        }

        for (node_id, transform) in scene.physics.step(dt_sec) {
            if let Some(node) = scene.nodes.get_mut(node_id) {
                node.transform = transform;
            }
        }

        let mmd_worlds: Vec<(NodeId, Mat4)> = scene
            .mmd_rigs
            .keys()
            .copied()
            .map(|nid| (nid, scene.world_matrix(nid)))
            .collect();

        let sun_dir = scene.lighting.sun.direction;
        let SceneInstance {
            mmd_rigs,
            physics,
            nodes,
            ..
        } = scene;
        for &(node_id, model_world) in &mmd_worlds {
            let Some(mmd) = mmd_rigs.get_mut(&node_id) else {
                continue;
            };
            let use_cpu_mmd_skinning = mmd.use_cpu_mmd_skinning;
            let skin_matrices =
                mmd.update(dt_sec, master_t, physics, node_id, model_world, sun_dir);
            if let Some(node) = nodes.get_mut(node_id) {
                if let Some(mesh_handle) = node.mesh {
                    if use_cpu_mmd_skinning {
                        if mmd.take_vertices_updated() {
                            self.meshes
                                .update_vertices(ctx, mesh_handle, &mmd.skinned_vertices)?;
                        }
                    } else {
                        if !skin_matrices.is_empty() {
                            self.meshes.update_bones(ctx, mesh_handle, skin_matrices)?;
                        }
                        if mmd.take_vertices_updated() {
                            self.meshes
                                .update_vertices(ctx, mesh_handle, &mmd.morphed_vertices)?;
                        }
                    }
                }
                if let Some(vis) = mmd.show_ik_visible {
                    node.visible = vis;
                }
                if mmd.take_materials_updated() {
                    for (idx, &mat_handle) in node.materials.iter().enumerate() {
                        if let Some(ov) = mmd.material_overrides.get(idx) {
                            let mut pbr = node.pbr_materials.get(idx).cloned().unwrap_or_default();
                            pbr.base_color = LinearColor::new(
                                ov.diffuse[0],
                                ov.diffuse[1],
                                ov.diffuse[2],
                                ov.diffuse[3],
                            );
                            pbr.blend_mode = if ov.diffuse[3] < 0.999 {
                                BlendMode::AlphaStraight
                            } else {
                                BlendMode::Opaque
                            };
                            pbr.double_sided =
                                mmd.base_materials.get(idx).is_some_and(|m| m.double_sided);
                            let _ = self.materials.update_pbr(ctx, mat_handle, &pbr);
                            if let Some(slot) = node.pbr_materials.get_mut(idx) {
                                *slot = pbr;
                            }
                        }
                    }
                }
            }
        }

        for node in scene.nodes.values_mut() {
            if let Some(ref mut skinned) = node.skinned {
                if dt_sec.is_finite() && dt_sec > 0.0 {
                    skinned.player.update(dt_sec, &skinned.clips);
                }
                skinned
                    .player
                    .evaluate(&skinned.clips, &skinned.skeleton, &mut skinned.pose, None);
                skinned.pose.compute_matrices(&skinned.skeleton);
                if let Some(mesh_handle) = node.mesh {
                    let mats = skinned.pose.skin_matrices();
                    if !mats.is_empty() {
                        self.meshes.update_bones(ctx, mesh_handle, mats)?;
                    }
                }
            }
        }

        Ok(())
    }

    /// Renders `scene_id` into its internal `RenderTarget` at `(width, height)` and returns its color view.
    ///
    /// # Errors
    /// Returns [`SceneError`] if dimensions are invalid, `scene_id` is missing, or rendering fails.
    pub fn render_scene(
        &mut self,
        ctx: &GpuContext,
        shaders: &ShaderRegistry,
        scene_id: SceneId,
        width: u32,
        height: u32,
    ) -> Result<&wgpu::TextureView, SceneError> {
        let max_dim = SCENE_DIM_MAX.min(ctx.limits().max_texture_dimension_2d);
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(SceneError::InvalidDimensions);
        }

        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;

        let now = Instant::now();
        let reuse_cached = scene.render_target.as_ref().is_some_and(|target| {
            let desc = target.desc();
            desc.width.get() == width && desc.height.get() == height && !scene.is_due(now)
        });
        if reuse_cached {
            return scene
                .render_target
                .as_ref()
                .map(RenderTarget::color_view)
                .ok_or(SceneError::InvalidDimensions);
        }

        scene
            .lighting
            .sync_ibl(ctx, &self.ibl_baker, &mut scene.renderer)?;

        let camera = scene.camera.to_render_camera(width, height);
        scene.post.sync_to_stack(
            ctx,
            &self.builtin_shaders,
            scene.lighting.fog,
            camera.near,
            camera.far,
            scene.renderer.post_stack_mut(),
        );

        // mani-render runs post-processing on a 1x HDR color target using target.depth_view(),
        // so the render target must stay at 1x MSAA whenever any post effect is active.
        let effective_msaa = if scene.renderer.post_stack().active_count() > 0 {
            MsaaSamples::Off
        } else {
            scene.msaa
        };
        ensure_scene_target(ctx, &mut scene.render_target, width, height, effective_msaa)?;

        scene.particles.publish_frame(camera.view, camera.proj);

        let mut draws = Vec::with_capacity(scene.nodes.len());
        for (node_id, node) in &scene.nodes {
            if !node.visible {
                continue;
            }
            let Some(mesh_handle) = node.mesh else {
                continue;
            };
            let Some(gpu_mesh) = self.meshes.get(mesh_handle) else {
                continue;
            };
            let world_matrix = scene.world_matrix(node_id);
            for (sub_idx, submesh) in gpu_mesh.submeshes().iter().enumerate() {
                let mat_handle = node
                    .materials
                    .get(submesh.material_slot as usize)
                    .or_else(|| node.materials.first())
                    .copied();
                let Some(material) = mat_handle else {
                    continue;
                };
                let Ok(submesh_index) = u32::try_from(sub_idx) else {
                    continue;
                };
                draws.push(DrawItem {
                    mesh: mesh_handle,
                    submesh_index,
                    material,
                    world_matrix,
                    cast_shadows: scene.shadows_enabled && node.cast_shadows,
                });
            }
        }

        let frame = SceneFrame {
            camera,
            sun: scene.lighting.sun,
            ambient_color: scene.lighting.ambient_color,
            ibl_intensity: scene.lighting.ibl_intensity,
            time: scene.time_sec,
            clear_color: scene.lighting.clear_color,
            draw_skybox: scene.lighting.draw_skybox,
            lights: scene.lighting.collect_lights(),
            draws,
        };

        scene.renderer.begin_frame();
        if let Some(ref target) = scene.render_target {
            scene.renderer.render_view(
                ctx,
                shaders,
                &self.meshes,
                &self.materials,
                &frame,
                target,
            )?;
        }

        scene.mark_rendered(Instant::now());
        scene
            .render_target
            .as_ref()
            .map(RenderTarget::color_view)
            .ok_or(SceneError::InvalidDimensions)
    }

    fn instantiate_gltf(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        gltf: LoadedGltf,
    ) -> Result<Vec<NodeId>, SceneError> {
        let mut srgb_tex_ids = Vec::with_capacity(gltf.textures.len());
        let mut linear_tex_ids = Vec::with_capacity(gltf.textures.len());
        for tex in &gltf.textures {
            let srgb = GpuTexture::from_image(ctx, &tex.image, ColorSpace::Srgb, true, None)?;
            let linear = GpuTexture::from_image(ctx, &tex.image, ColorSpace::Linear, true, None)?;
            srgb_tex_ids.push(self.materials.register_texture(Arc::new(srgb)));
            linear_tex_ids.push(self.materials.register_texture(Arc::new(linear)));
        }

        let mut mat_handles = Vec::with_capacity(gltf.materials.len());
        for mat in &gltf.materials {
            let (blend_mode, alpha_cutoff) = match mat.alpha_mode {
                AlphaMode::Opaque => (BlendMode::Opaque, 0.0),
                AlphaMode::Mask { cutoff } => (BlendMode::Opaque, cutoff),
                AlphaMode::Blend => (BlendMode::AlphaStraight, 0.0),
            };
            let pbr = PbrMaterial {
                base_color: mat.base_color_factor,
                metallic: mat.metallic_factor,
                roughness: mat.roughness_factor,
                emissive: mat.emissive_factor.to_array(),
                alpha_cutoff,
                normal_scale: mat.normal_scale,
                occlusion_strength: mat.occlusion_strength,
                blend_mode,
                double_sided: mat.double_sided,
                albedo_texture: mat
                    .base_color_texture
                    .and_then(|r| srgb_tex_ids.get(r.image_index).copied()),
                normal_texture: mat
                    .normal_texture
                    .and_then(|r| linear_tex_ids.get(r.image_index).copied()),
                metallic_roughness_texture: mat
                    .metallic_roughness_texture
                    .and_then(|r| linear_tex_ids.get(r.image_index).copied()),
                emissive_texture: mat
                    .emissive_texture
                    .and_then(|r| srgb_tex_ids.get(r.image_index).copied()),
            };
            mat_handles.push(self.materials.insert_pbr(ctx, &pbr)?);
        }
        if mat_handles.is_empty() {
            mat_handles.push(self.materials.insert_pbr(ctx, &PbrMaterial::default())?);
        }

        let mut mesh_handles = Vec::with_capacity(gltf.meshes.len());
        for loaded_mesh in &gltf.meshes {
            let handle = if loaded_mesh.mesh.is_skinned() {
                let bones = gltf
                    .skeletons
                    .first()
                    .and_then(|s| u32::try_from(s.bone_count()).ok())
                    .unwrap_or(1)
                    .max(1);
                self.meshes.upload_skinned(ctx, &loaded_mesh.mesh, bones)?
            } else {
                self.meshes.upload(ctx, &loaded_mesh.mesh)?
            };
            mesh_handles.push(handle);
        }

        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        scene.owned_textures.extend(srgb_tex_ids);
        scene.owned_textures.extend(linear_tex_ids);
        scene.owned_materials.extend(mat_handles.iter().copied());
        scene.owned_meshes.extend(mesh_handles.iter().copied());
        let mut created = Vec::with_capacity(gltf.nodes.len());
        for loaded_node in &gltf.nodes {
            let mut node = SceneNode::new(loaded_node.name.clone());
            node.transform = loaded_node.local_transform;
            if let Some(mesh_idx) = loaded_node.mesh {
                node.mesh = mesh_handles.get(mesh_idx).copied();
                node.materials = mat_handles.clone();
            }
            if let Some(skin_idx) = loaded_node.skin
                && let Some(skel) = gltf.skeletons.get(skin_idx)
            {
                let mut player = AnimationPlayer::new(skel);
                if !gltf.clips.is_empty() {
                    player.play(0, PlaybackMode::Loop);
                }
                node.skinned = Some(SkinnedRig {
                    skeleton: skel.clone(),
                    pose: Pose::from_skeleton(skel),
                    player,
                    clips: gltf.clips.clone(),
                });
            }
            created.push(scene.nodes.insert(node));
        }

        for (idx, loaded_node) in gltf.nodes.iter().enumerate() {
            if let Some(parent_idx) = loaded_node.parent
                && let Some(&parent_id) = created.get(parent_idx as usize)
                && let Some(&child_id) = created.get(idx)
                && let Some(child) = scene.nodes.get_mut(child_id)
            {
                child.parent = Some(parent_id);
            }
        }
        Ok(created)
    }

    fn instantiate_pmx(
        &mut self,
        ctx: &GpuContext,
        scene_id: SceneId,
        pmx: LoadedPmx,
    ) -> Result<NodeId, SceneError> {
        let mut tex_ids = Vec::with_capacity(pmx.texture_paths.len());
        for path in &pmx.texture_paths {
            let resolved = resolve_case_insensitive_path(Path::new(path));
            let loaded = mani::core::image::decode_file_resized(&resolved, None)
                .ok()
                .and_then(|img| {
                    GpuTexture::from_image(ctx, &img, ColorSpace::Srgb, true, None).ok()
                })
                .map(|tex| self.materials.register_texture(Arc::new(tex)));
            tex_ids.push(loaded);
        }

        let mut mat_handles = Vec::with_capacity(pmx.materials.len());
        let mut pbr_list = Vec::with_capacity(pmx.materials.len());
        for mat in &pmx.materials {
            let albedo_texture = mat
                .albedo_texture
                .and_then(|idx| tex_ids.get(idx as usize).copied().flatten());
            let pbr = PbrMaterial {
                base_color: LinearColor::new(
                    mat.diffuse[0],
                    mat.diffuse[1],
                    mat.diffuse[2],
                    mat.diffuse[3],
                ),
                metallic: 0.0,
                roughness: 0.75,
                emissive: [0.0, 0.0, 0.0],
                blend_mode: if mat.diffuse[3] < 0.999 {
                    BlendMode::AlphaStraight
                } else {
                    BlendMode::Opaque
                },
                double_sided: mat.double_sided,
                albedo_texture,
                ..PbrMaterial::default()
            };
            mat_handles.push(self.materials.insert_pbr(ctx, &pbr)?);
            pbr_list.push(pbr);
        }
        if mat_handles.is_empty() {
            let pbr = PbrMaterial::default();
            mat_handles.push(self.materials.insert_pbr(ctx, &pbr)?);
            pbr_list.push(pbr);
        }

        let bone_count = u32::try_from(pmx.skeleton.bone_count()).unwrap_or(0);
        let use_cpu_mmd_skinning = pmx.mesh.skin.as_ref().is_some_and(|w| !w.is_empty())
            && pmx.skin_kinds.iter().any(|&k| k != MmdSkinKind::Lbs);
        let mesh_handle = if pmx.mesh.is_skinned() && bone_count > 0 && !use_cpu_mmd_skinning {
            self.meshes.upload_skinned(ctx, &pmx.mesh, bone_count)?
        } else {
            self.meshes.upload(ctx, &pmx.mesh)?
        };

        let character = MmdCharacter::from_loaded_pmx(pmx, self.mmd_shaders.toon);
        let name = character.name.clone();

        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        scene.owned_textures.extend(tex_ids.into_iter().flatten());
        scene.owned_materials.extend(mat_handles.iter().copied());
        scene.owned_meshes.push(mesh_handle);
        let mut node = SceneNode::new(name);
        node.mesh = Some(mesh_handle);
        node.materials = mat_handles;
        node.pbr_materials = pbr_list;
        let node_id = scene.nodes.insert(node);
        scene.mmd_rigs.insert(node_id, character);
        Ok(node_id)
    }
}

/// Resolves Windows-authored PMX texture paths case-insensitively on Linux filesystems.
fn resolve_case_insensitive_path(path: &Path) -> PathBuf {
    if path.exists() {
        return path.to_path_buf();
    }
    let mut cur = PathBuf::new();
    for comp in path.components() {
        let next = cur.join(comp);
        if next.exists() {
            cur = next;
            continue;
        }
        let Some(target) = comp.as_os_str().to_str() else {
            return path.to_path_buf();
        };
        let found = std::fs::read_dir(&cur).ok().and_then(|entries| {
            entries.flatten().find_map(|entry| {
                let name = entry.file_name();
                name.to_str()
                    .filter(|s| s.eq_ignore_ascii_case(target))
                    .map(|_| entry.path())
            })
        });
        match found {
            Some(matched) => cur = matched,
            None => return path.to_path_buf(),
        }
    }
    cur
}

fn ensure_scene_target(
    ctx: &GpuContext,
    slot: &mut Option<RenderTarget>,
    width: u32,
    height: u32,
    msaa: MsaaSamples,
) -> Result<(), SceneError> {
    let Some(w) = NonZeroU32::new(width) else {
        return Err(SceneError::InvalidDimensions);
    };
    let Some(h) = NonZeroU32::new(height) else {
        return Err(SceneError::InvalidDimensions);
    };
    if let Some(target) = slot.as_ref()
        && target.desc().msaa != msaa
    {
        *slot = None;
    }
    match slot {
        Some(target) => {
            let _ = target.resize(ctx, width, height)?;
        }
        None => {
            let target = RenderTarget::new(
                ctx,
                RenderTargetDesc {
                    width: w,
                    height: h,
                    format: SCENE_FORMAT,
                    msaa,
                    with_depth: true,
                },
            );
            *slot = Some(target);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hati_core::{Reactor, ReactorOptions};
    use mani::gpu::GpuConfig;
    use mani::render3d::{BloomConfig, FogMode};

    #[test]
    fn scenes_isolate_post_stacks_and_render_with_particles() {
        let Ok(ctx) = GpuContext::new_headless(GpuConfig::default()) else {
            return;
        };
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .unwrap();
        let mut shaders = ShaderRegistry::new();
        let mut manager = SceneManager::new(&ctx, &mut shaders, reactor.waker()).unwrap();

        let scene_a = manager.create_scene(&ctx, &mut shaders).unwrap();
        let scene_b = manager.create_scene(&ctx, &mut shaders).unwrap();

        let _box_node = manager
            .add_primitive(
                &ctx,
                scene_a,
                "cube",
                PrimitiveKind::Box {
                    size: Vec3::splat(1.0),
                },
                &PbrMaterial::default(),
            )
            .unwrap();

        if let Some(a) = manager.scene_mut(scene_a) {
            a.post.set_bloom(BloomConfig {
                enabled: true,
                ..BloomConfig::default()
            });
            a.lighting.set_fog(
                true,
                LinearColor::rgb(0.4, 0.5, 0.6),
                2.0,
                50.0,
                0.02,
                FogMode::Linear,
            );
            let em = a.particles.add_emitter(particles::EmitterDesc::default());
            a.particles.burst(em, 16);
        }

        manager.update_scene(&ctx, scene_a, 0.016).unwrap();
        let _view_a = manager
            .render_scene(&ctx, &shaders, scene_a, 64, 64)
            .unwrap();
        let _view_b = manager
            .render_scene(&ctx, &shaders, scene_b, 64, 64)
            .unwrap();

        // Scene A has Fog + Bloom + AgX (3 effects); Scene B keeps default AgX (1 effect).
        assert_eq!(manager.scene(scene_a).unwrap().post_stack().len(), 3);
        assert_eq!(manager.scene(scene_b).unwrap().post_stack().len(), 1);
        ctx.device().poll(wgpu::Maintain::Wait);
    }
}

//! Complete 3D scene engine over `mani::render3d` (`myth_render`), `mani::scene` (`myth_scene`),
//! `mani::anim` (`myth_animation` + `myth_assets`), `mani::physics`, and `mani::mmd`.

pub mod camera;
pub mod lighting;
pub mod loader;
pub mod mmd;
pub mod particles;
pub mod physics;
pub mod post;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{Mat4, Quat, Vec3, Vec4};
use hati_core::Waker;
use mani::anim::{AssetServer, LoopMode, Prefab, SceneExt};
use mani::audio::{AudioBus, AudioEngine, PlayOptions, VoiceHandle};
use mani::core::{LinearColor, Transform};
use mani::gpu::{GpuContext, MsaaSamples};
use mani::mmd::{
    MmdError, MmdModel, SHADER_MMD_EDGE, SHADER_MMD_TOON, WGSL_MMD_EDGE_BODY, WGSL_MMD_TOON_BODY,
};
use mani::physics::PhysicsError;
use mani::render3d::myth_render::renderer::FrameTime;
use mani::render3d::myth_resources::image::{ColorSpace, Image, ImageDimension, PixelFormat};
use mani::render3d::myth_resources::texture::Texture;
use mani::render3d::myth_resources::{
    AntiAliasingMode, GeometryHandle, Input, Material, MaterialHandle, Mesh, PhysicalMaterial,
    Ray3, TextureHandle,
};
use mani::render3d::{RenderError, Renderer3D, RendererSettings, ShaderTemplateMode};
use mani::scene::{NodeHandle, Scene, SceneRaycastOptions};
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

// Myth renders linear light and expects an sRGB target for hardware linear-to-sRGB encoding.
// Sampling into our non-sRGB (Bgra8Unorm) Wayland surface uses the paired Unorm view.
const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SCENE_SAMPLE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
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

/// Animation playback handle for an instantiated glTF prefab backed by `myth_animation::AnimationMixer`.
#[derive(Debug, Clone)]
pub struct SkinnedRig {
    pub myth_root: NodeHandle,
    pub clips: Vec<String>,
}

/// Transformable node in a [`SceneInstance`] graph, mirrored to a `myth_scene::NodeHandle`.
#[derive(Debug)]
pub struct SceneNode {
    pub name: String,
    pub myth_handle: NodeHandle,
    pub parent: Option<NodeId>,
    pub transform: Transform,
    pub visible: bool,
    pub cast_shadows: bool,
    pub tint: LinearColor,
    pub geometry: Option<GeometryHandle>,
    pub materials: Vec<MaterialHandle>,
    pub skinned: Option<SkinnedRig>,
}

impl SceneNode {
    fn new(name: impl Into<String>, myth_handle: NodeHandle) -> Self {
        Self {
            name: name.into(),
            myth_handle,
            parent: None,
            transform: Transform::IDENTITY,
            visible: true,
            cast_shadows: true,
            tint: LinearColor::WHITE,
            geometry: None,
            materials: Vec::new(),
            skinned: None,
        }
    }
}

/// Independent 3D scene owning its own `Renderer3D`, `myth_scene::Scene`, camera, lighting,
/// post-processing state, particles, physics world, and node graph.
pub struct SceneInstance {
    pub camera: SceneCamera,
    pub lighting: SceneLighting,
    pub post: ScenePostState,
    pub particles: SceneParticles,
    pub physics: ScenePhysics,
    pub nodes: SlotMap<NodeId, SceneNode>,
    pub mmd_rigs: HashMap<NodeId, MmdCharacter>,
    myth_to_node: HashMap<NodeHandle, NodeId>,
    myth_scene: Scene,
    renderer: Renderer3D,
    headless_view: Option<wgpu::TextureView>,
    empty_input: Input,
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
    last_dt_sec: f32,
    frame_count: u64,
    fps_ema: f32,
}

impl std::fmt::Debug for SceneInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceneInstance")
            .field("node_count", &self.nodes.len())
            .field("mmd_rig_count", &self.mmd_rigs.len())
            .field("paused", &self.paused)
            .field("shadows_enabled", &self.shadows_enabled)
            .field("msaa", &self.msaa)
            .field("time_sec", &self.time_sec)
            .field("fps_ema", &self.fps_ema)
            .finish()
    }
}

impl SceneInstance {
    fn new(ctx: &GpuContext) -> Result<Self, SceneError> {
        let post = ScenePostState::default();
        let settings = post.renderer_settings();
        let mut renderer = Renderer3D::from_gpu_context(ctx, 1, 1, SCENE_FORMAT, settings)?;
        renderer.register_shader_template_with_mode(
            SHADER_MMD_TOON,
            WGSL_MMD_TOON_BODY,
            ShaderTemplateMode::MaterialBody,
        )?;
        renderer.register_shader_template_with_mode(
            SHADER_MMD_EDGE,
            WGSL_MMD_EDGE_BODY,
            ShaderTemplateMode::MaterialBody,
        )?;
        let headless_view = renderer.headless_texture().map(|tex| {
            tex.create_view(&wgpu::TextureViewDescriptor {
                format: Some(SCENE_SAMPLE_FORMAT),
                ..Default::default()
            })
        });

        Ok(Self {
            camera: SceneCamera::default(),
            lighting: SceneLighting::default(),
            post,
            particles: SceneParticles::new(),
            physics: ScenePhysics::new(),
            nodes: SlotMap::with_key(),
            mmd_rigs: HashMap::new(),
            myth_to_node: HashMap::new(),
            myth_scene: Scene::new(),
            renderer,
            headless_view,
            empty_input: Input::default(),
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
            last_dt_sec: 0.0,
            frame_count: 0,
            fps_ema: 0.0,
        })
    }

    #[must_use]
    pub fn myth_scene(&self) -> &Scene {
        &self.myth_scene
    }

    pub fn myth_scene_mut(&mut self) -> &mut Scene {
        &mut self.myth_scene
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

    #[must_use]
    pub fn is_due(&self, now: Instant) -> bool {
        !self.paused && self.next_frame_at.is_none_or(|t| now >= t)
    }

    #[must_use]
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
        let Some(child_myth) = self.nodes.get(node).map(|n| n.myth_handle) else {
            return false;
        };
        let parent_myth = if let Some(p) = parent {
            if p == node {
                return false;
            }
            let Some(pm) = self.nodes.get(p).map(|n| n.myth_handle) else {
                return false;
            };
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
            Some(pm)
        } else {
            None
        };

        if let Some(entry) = self.nodes.get_mut(node) {
            entry.parent = parent;
        }
        if let Some(pm) = parent_myth {
            self.myth_scene.attach(child_myth, pm);
        } else if let Some(n) = self.myth_scene.node_mut(child_myth) {
            n.set_parent(None);
        }
        true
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

    #[must_use]
    pub fn time_sec(&self) -> f32 {
        self.time_sec
    }

    #[must_use]
    pub fn fps(&self) -> f32 {
        self.fps_ema
    }

    pub fn add_empty_node(&mut self, name: impl Into<String>) -> NodeId {
        let name = name.into();
        let myth_handle = self.myth_scene.create_node_with_name(&name);
        self.myth_scene.push_root_node(myth_handle);
        let id = self.nodes.insert(SceneNode::new(name, myth_handle));
        self.myth_to_node.insert(myth_handle, id);
        id
    }

    pub fn remove_node(&mut self, node: NodeId) -> bool {
        self.physics.remove_body(node);
        if let Some(mmd) = self.mmd_rigs.remove(&node) {
            for sub in mmd.submesh_nodes {
                self.myth_to_node.remove(&sub);
            }
        }
        for other in self.nodes.values_mut() {
            if other.parent == Some(node) {
                other.parent = None;
            }
        }
        if let Some(removed) = self.nodes.remove(node) {
            self.myth_to_node.remove(&removed.myth_handle);
            self.myth_scene.remove_node(removed.myth_handle);
            true
        } else {
            false
        }
    }

    pub fn set_pos(&mut self, node: NodeId, pos: Vec3) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.transform.position = pos;
        let myth_handle = entry.myth_handle;
        let transform = entry.transform;
        if let Some(mn) = self.myth_scene.node_mut(myth_handle) {
            mn.transform.position = pos;
        }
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
        let myth_handle = entry.myth_handle;
        let transform = entry.transform;
        if let Some(mn) = self.myth_scene.node_mut(myth_handle) {
            mn.transform.rotation = rot;
        }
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
        let myth_handle = entry.myth_handle;
        if let Some(mn) = self.myth_scene.node_mut(myth_handle) {
            mn.transform.scale = scale;
        }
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
        let myth_handle = entry.myth_handle;
        if let Some(mn) = self.myth_scene.node_mut(myth_handle) {
            mn.visible = visible;
        }
        true
    }

    pub fn set_cast_shadows(&mut self, node: NodeId, cast: bool) -> bool {
        let Some(entry) = self.nodes.get_mut(node) else {
            return false;
        };
        entry.cast_shadows = cast;
        let myth_handle = entry.myth_handle;
        if let Some(mesh) = self.myth_scene.mesh_mut(myth_handle) {
            mesh.cast_shadows = cast && self.shadows_enabled;
        }
        true
    }

    #[must_use]
    pub fn get_pos(&self, node: NodeId) -> Option<Vec3> {
        self.nodes.get(node).map(|n| n.transform.position)
    }

    #[must_use]
    pub fn get_rot(&self, node: NodeId) -> Option<Quat> {
        self.nodes.get(node).map(|n| n.transform.rotation)
    }

    #[must_use]
    pub fn get_scale(&self, node: NodeId) -> Option<Vec3> {
        self.nodes.get(node).map(|n| n.transform.scale)
    }

    #[must_use]
    pub fn get_velocity(&self, node: NodeId) -> Option<Vec3> {
        self.physics.velocity(node)
    }

    /// Plays a glTF animation clip by index on a node with a [`SkinnedRig`].
    pub fn play_gltf_clip(&mut self, node: NodeId, clip_index: usize, looping: bool) -> bool {
        let Some((myth_root, clip_name)) = self.nodes.get(node).and_then(|n| {
            let rig = n.skinned.as_ref()?;
            let name = rig.clips.get(clip_index)?.clone();
            Some((rig.myth_root, name))
        }) else {
            return false;
        };
        let Some(mixer) = self.myth_scene.animation_mixers.get_mut(myth_root) else {
            return false;
        };
        mixer.stop_all();
        mixer.play(&clip_name);
        if let Some(ctrl) = mixer.action(&clip_name) {
            let mode = if looping {
                LoopMode::Loop
            } else {
                LoopMode::Once
            };
            let _ = ctrl.set_loop_mode(mode);
        }
        true
    }

    /// Pauses or stops glTF animations on a node with a [`SkinnedRig`].
    pub fn stop_gltf_anim(&mut self, node: NodeId) -> bool {
        let Some(myth_root) = self
            .nodes
            .get(node)
            .and_then(|n| n.skinned.as_ref().map(|r| r.myth_root))
        else {
            return false;
        };
        let Some(mixer) = self.myth_scene.animation_mixers.get_mut(myth_root) else {
            return false;
        };
        mixer.stop_all();
        true
    }

    /// Computes world transform for `node`, walking up parent links with cycle protection.
    #[must_use]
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

    #[must_use]
    pub fn color_view(&self) -> Option<&wgpu::TextureView> {
        self.headless_view.as_ref()
    }

    /// Registers a custom WGSL shader template on this scene's renderer.
    ///
    /// # Errors
    /// Returns [`SceneError::Render`] if `name` is empty.
    pub fn register_shader_template(
        &mut self,
        name: &str,
        source: &str,
        mode: ShaderTemplateMode,
    ) -> Result<(), SceneError> {
        self.renderer
            .register_shader_template_with_mode(name, source, mode)?;
        Ok(())
    }

    /// Updates dynamic [`RendererSettings`] on this scene's renderer.
    pub fn update_renderer_settings(&mut self, settings: RendererSettings) {
        self.renderer.update_settings(settings);
    }

    fn resolve_node_for_myth_handle(&self, mut handle: NodeHandle) -> Option<NodeId> {
        for _ in 0..64 {
            if let Some(&id) = self.myth_to_node.get(&handle) {
                return Some(id);
            }
            handle = self.myth_scene.node(handle)?.parent()?;
        }
        None
    }
}

/// Shared asset server and multi-scene coordinator.
pub struct SceneManager {
    assets: Arc<AssetServer>,
    texture_cache: HashMap<PathBuf, TextureHandle>,
    scenes: SlotMap<SceneId, SceneInstance>,
    async_loader: AsyncModelLoader,
}

impl std::fmt::Debug for SceneManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceneManager")
            .field("scene_count", &self.scenes.len())
            .field("cached_textures", &self.texture_cache.len())
            .finish()
    }
}

impl SceneManager {
    /// Initializes a multi-scene manager backed by a shared `myth_assets::AssetServer`.
    #[must_use]
    pub fn new(waker: Waker) -> Self {
        let assets = Arc::new(AssetServer::new());
        let async_loader = AsyncModelLoader::new(waker, Arc::clone(&assets));
        Self {
            assets,
            texture_cache: HashMap::new(),
            scenes: SlotMap::with_key(),
            async_loader,
        }
    }

    #[must_use]
    pub fn assets(&self) -> &Arc<AssetServer> {
        &self.assets
    }

    /// Creates a new isolated [`SceneInstance`] sharing `ctx`'s WebGPU device and queue.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene's `Renderer3D` fails to initialize.
    pub fn create_scene(&mut self, ctx: &GpuContext) -> Result<SceneId, SceneError> {
        let instance = SceneInstance::new(ctx)?;
        Ok(self.scenes.insert(instance))
    }

    pub fn destroy_scene(&mut self, id: SceneId) -> bool {
        let removed = self.scenes.remove(id).is_some();
        if self.scenes.is_empty() {
            self.texture_cache.clear();
        }
        removed
    }

    #[must_use]
    pub fn scene(&self, id: SceneId) -> Option<&SceneInstance> {
        self.scenes.get(id)
    }

    pub fn scene_mut(&mut self, id: SceneId) -> Option<&mut SceneInstance> {
        self.scenes.get_mut(id)
    }

    /// Loads an image file as an sRGB texture in `AssetServer`, reusing cached handles by path.
    ///
    /// # Errors
    /// Returns [`SceneError::TextureLoad`] if reading or decoding the image fails.
    pub fn load_texture_srgb(&mut self, path: &Path) -> Result<TextureHandle, SceneError> {
        if let Some(&handle) = self.texture_cache.get(path) {
            return Ok(handle);
        }
        let rgba = image::ImageReader::open(path)
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .with_guessed_format()
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .decode()
            .map_err(|e| SceneError::TextureLoad(format!("{}: {e}", path.display())))?
            .to_rgba8();
        let (w, h) = rgba.dimensions();
        let img = Image::new(
            w,
            h,
            1,
            ImageDimension::D2,
            PixelFormat::Rgba8Unorm,
            Some(rgba.into_raw()),
        );
        let img_handle = self.assets.images.add(img);
        let mut tex = Texture::new_2d(path.to_str(), img_handle);
        tex.color_space = ColorSpace::Srgb;
        let handle = self.assets.textures.add(tex);
        self.texture_cache.insert(path.to_path_buf(), handle);
        Ok(handle)
    }

    /// Picks the closest visible mesh node intersected by a screen-space ray at `(x, y)` in `(w, h)`.
    #[must_use]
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
        let view = scene.camera.view_matrix();
        let proj = scene.camera.proj_matrix(w as u32, h as u32);
        let inv_vp = (proj * view).inverse();
        let ndc_x = (x / w) * 2.0 - 1.0;
        let ndc_y = 1.0 - (y / h) * 2.0;
        let near_h = inv_vp * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
        let far_h = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
        if near_h.w.abs() <= 1e-6 || far_h.w.abs() <= 1e-6 {
            return None;
        }
        let origin = near_h.truncate() / near_h.w;
        let far_pt = far_h.truncate() / far_h.w;
        let dir = (far_pt - origin).try_normalize()?;
        let ray = Ray3::new(origin, dir)?;

        let outcome =
            scene
                .myth_scene
                .raycast(ray, self.assets.as_ref(), SceneRaycastOptions::default());
        let hit = outcome.hit?;
        scene.resolve_node_for_myth_handle(hit.node)
    }

    /// Creates a primitive mesh node (`Box`, `Plane`, `Sphere`, or `Cylinder`) in `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError::SceneNotFound`] if `scene_id` is invalid.
    pub fn add_primitive(
        &mut self,
        scene_id: SceneId,
        name: impl Into<String>,
        kind: PrimitiveKind,
        material: PhysicalMaterial,
    ) -> Result<NodeId, SceneError> {
        let geom = kind.build_geometry();
        let geom_handle = self.assets.geometries.add(geom);
        let mat_handle = self.assets.materials.add(Material::from(material));

        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let name_str = name.into();
        let mut mesh = Mesh::new(geom_handle, mat_handle);
        mesh.cast_shadows = scene.shadows_enabled;
        let myth_handle = scene.myth_scene.add_mesh(mesh);
        scene.myth_scene.set_name(myth_handle, &name_str);

        let mut node = SceneNode::new(name_str, myth_handle);
        node.geometry = Some(geom_handle);
        node.materials.push(mat_handle);
        let id = scene.nodes.insert(node);
        scene.myth_to_node.insert(myth_handle, id);
        Ok(id)
    }

    /// Creates a node sharing `proto`'s geometry (and material when `material` is `None`).
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene or prototype node is missing.
    pub fn add_instance(
        &mut self,
        scene_id: SceneId,
        proto: NodeId,
        material: Option<PhysicalMaterial>,
    ) -> Result<NodeId, SceneError> {
        let (geom_handle, proto_mats, proto_name, cast_shadows) = {
            let scene = self.scenes.get(scene_id).ok_or(SceneError::SceneNotFound)?;
            let src = scene.nodes.get(proto).ok_or(SceneError::NodeNotFound)?;
            (
                src.geometry,
                src.materials.clone(),
                src.name.clone(),
                src.cast_shadows,
            )
        };
        let materials = if let Some(pbr) = material {
            vec![self.assets.materials.add(Material::from(pbr))]
        } else {
            proto_mats
        };

        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let myth_handle = if let (Some(gh), Some(&mh)) = (geom_handle, materials.first()) {
            let mut mesh = Mesh::new(gh, mh);
            mesh.cast_shadows = cast_shadows && scene.shadows_enabled;
            let h = scene.myth_scene.add_mesh(mesh);
            scene.myth_scene.set_name(h, &proto_name);
            h
        } else {
            let h = scene.myth_scene.create_node_with_name(&proto_name);
            scene.myth_scene.push_root_node(h);
            h
        };

        let mut node = SceneNode::new(proto_name, myth_handle);
        node.geometry = geom_handle;
        node.materials = materials;
        node.cast_shadows = cast_shadows;
        let id = scene.nodes.insert(node);
        scene.myth_to_node.insert(myth_handle, id);
        Ok(id)
    }

    /// Synchronously loads a `.gltf`, `.glb`, or `.pmx` model into `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if loading or instantiation fails.
    pub fn load_model(
        &mut self,
        scene_id: SceneId,
        path: impl AsRef<Path>,
    ) -> Result<Vec<NodeId>, SceneError> {
        let loaded = load_model_sync(path, Arc::clone(&self.assets))?;
        self.instantiate_loaded_model(scene_id, loaded)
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

    /// Instantiates a decoded [`LoadedModel`] into `scene_id` and returns the created node IDs.
    ///
    /// # Errors
    /// Returns [`SceneError`] if `scene_id` is missing or instantiation fails.
    pub fn instantiate_loaded_model(
        &mut self,
        scene_id: SceneId,
        loaded: LoadedModel,
    ) -> Result<Vec<NodeId>, SceneError> {
        match loaded {
            LoadedModel::Gltf(prefab) => self.instantiate_gltf(scene_id, &prefab),
            LoadedModel::Pmx { model, base_dir } => {
                let node = self.instantiate_pmx(scene_id, model, &base_dir)?;
                Ok(vec![node])
            }
        }
    }

    /// Replaces a node's PBR material at `slot` with `material`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene or node is missing.
    pub fn set_node_material(
        &mut self,
        scene_id: SceneId,
        node_id: NodeId,
        slot: usize,
        material: PhysicalMaterial,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let node = scene
            .nodes
            .get_mut(node_id)
            .ok_or(SceneError::NodeNotFound)?;
        let myth_handle = node.myth_handle;
        let mat_handle = if let Some(&existing) = node.materials.get(slot) {
            self.assets
                .materials
                .update(existing, Material::from(material));
            existing
        } else {
            let handle = self.assets.materials.add(Material::from(material));
            if node.materials.len() <= slot {
                node.materials.resize(slot + 1, handle);
            }
            node.materials[slot] = handle;
            handle
        };
        if slot == 0
            && let Some(mesh) = scene.myth_scene.mesh_mut(myth_handle)
        {
            mesh.material = mat_handle;
        }
        Ok(())
    }

    /// Replaces a node's material at `slot` with any `myth_resources::Material`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene or node is missing.
    pub fn set_node_custom_material(
        &mut self,
        scene_id: SceneId,
        node_id: NodeId,
        slot: usize,
        material: Material,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let node = scene
            .nodes
            .get_mut(node_id)
            .ok_or(SceneError::NodeNotFound)?;
        let myth_handle = node.myth_handle;
        let handle = self.assets.materials.add(material);
        if node.materials.len() <= slot {
            node.materials.resize(slot + 1, handle);
        }
        node.materials[slot] = handle;
        if slot == 0
            && let Some(mesh) = scene.myth_scene.mesh_mut(myth_handle)
        {
            mesh.material = handle;
        }
        Ok(())
    }

    /// Enables PMX rigid-body and joint physics for an MMD character node.
    ///
    /// # Errors
    /// Returns [`SceneError`] if the scene is missing or Bullet physics initialization fails.
    pub fn enable_mmd_physics(
        &mut self,
        scene_id: SceneId,
        node_id: NodeId,
    ) -> Result<(), SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        if let Some(mmd) = scene.mmd_rigs.get_mut(&node_id) {
            mmd.enable_physics()?;
        }
        Ok(())
    }

    /// Advances camera tracks, physics, particles, glTF animations, and MMD rigs for `scene_id`.
    ///
    /// # Errors
    /// Returns [`SceneError`] if `scene_id` is missing or MMD physics stepping fails.
    pub fn update_scene(&mut self, scene_id: SceneId, dt_sec: f32) -> Result<(), SceneError> {
        self.assets.process_loading_events();
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        if scene.paused {
            return Ok(());
        }
        let safe_dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec
        } else {
            0.0
        };
        scene.time_sec += safe_dt;
        scene.last_dt_sec = safe_dt;

        let master_t = scene.master_music_time();
        if let Some(mt) = master_t
            && scene.camera.has_vmd_playback()
        {
            scene.camera.set_vmd_time(mt);
        } else {
            scene.camera.update(safe_dt);
        }
        scene.particles.update(safe_dt);
        if let Some(ref mut audio) = scene.audio {
            audio.update();
        }

        for (node_id, transform) in scene.physics.step(safe_dt) {
            if let Some(node) = scene.nodes.get_mut(node_id) {
                node.transform = transform;
                if let Some(mn) = scene.myth_scene.node_mut(node.myth_handle) {
                    mn.transform.position = transform.position;
                    mn.transform.rotation = transform.rotation;
                    mn.transform.scale = transform.scale;
                }
            }
        }

        // Advance glTF animation mixers and transforms in myth_scene.
        scene.myth_scene.update(&scene.empty_input, safe_dt);

        let sun_dir = scene.lighting.sun.direction;
        let SceneInstance {
            mmd_rigs,
            myth_scene,
            ..
        } = scene;
        for mmd in mmd_rigs.values_mut() {
            mmd.update(safe_dt, master_t, myth_scene, &self.assets, sun_dir)?;
        }

        Ok(())
    }

    /// Renders `scene_id` into its headless target at `(width, height)` and returns its texture view.
    ///
    /// # Errors
    /// Returns [`SceneError`] if dimensions are invalid, `scene_id` is missing, or rendering fails.
    pub fn render_scene(
        &mut self,
        ctx: &GpuContext,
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
        let (cur_w, cur_h) = scene.renderer.size();
        // Multiple monitor windows sharing one SceneId render within the same tick;
        // reuse the fresh headless frame instead of re-running the full 3D pass per output.
        let rendered_this_tick = scene
            .last_render_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(4));
        let reuse_cached = cur_w == width
            && cur_h == height
            && scene.headless_view.is_some()
            && (!scene.is_due(now) || rendered_this_tick);
        if reuse_cached {
            return scene
                .headless_view
                .as_ref()
                .ok_or(SceneError::InvalidDimensions);
        }

        if cur_w != width || cur_h != height {
            scene.renderer.resize(width, height)?;
            scene.headless_view = scene.renderer.headless_texture().map(|tex| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(SCENE_SAMPLE_FORMAT),
                    ..Default::default()
                })
            });
        }

        scene.lighting.sync_to_myth_scene(
            &mut scene.myth_scene,
            &self.assets,
            scene.shadows_enabled,
        )?;
        scene.post.sync_to_myth_scene(&mut scene.myth_scene);

        let desired_settings = scene.post.renderer_settings();
        if scene.renderer.settings().path != desired_settings.path {
            scene.renderer.update_settings(desired_settings);
        }

        scene.camera.aa_mode = match scene.msaa {
            MsaaSamples::Off => AntiAliasingMode::None,
            MsaaSamples::X4 => AntiAliasingMode::MSAA(4),
        };
        let render_camera = scene.camera.extract_render_camera(width, height);
        scene
            .particles
            .sync_to_myth_scene(&mut scene.myth_scene, &self.assets, &scene.camera);

        scene.myth_scene.prepare_render();

        scene.frame_count = scene.frame_count.wrapping_add(1);
        let frame_time = FrameTime {
            time: scene.time_sec,
            delta_time: scene.last_dt_sec,
            frame_count: scene.frame_count,
        };
        if let Some(composer) = scene.renderer.inner_mut().begin_frame(
            &mut scene.myth_scene,
            render_camera,
            &self.assets,
            frame_time,
        ) {
            composer.render();
        }

        scene.mark_rendered(Instant::now());
        scene
            .headless_view
            .as_ref()
            .ok_or(SceneError::InvalidDimensions)
    }

    fn instantiate_gltf(
        &mut self,
        scene_id: SceneId,
        prefab: &Prefab,
    ) -> Result<Vec<NodeId>, SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let (myth_root, _node_map) = scene.myth_scene.instantiate_with_node_map(prefab);
        let clip_names: Vec<String> = scene
            .myth_scene
            .animation_mixers
            .get(myth_root)
            .map(|mixer| mixer.list_animations())
            .unwrap_or_default();
        if let Some(first_clip) = clip_names.first() {
            scene.myth_scene.play_animation(myth_root, first_clip);
        }

        let mut node = SceneNode::new("gltf_root", myth_root);
        if !clip_names.is_empty() {
            node.skinned = Some(SkinnedRig {
                myth_root,
                clips: clip_names,
            });
        }
        let id = scene.nodes.insert(node);
        scene.myth_to_node.insert(myth_root, id);
        Ok(vec![id])
    }

    fn instantiate_pmx(
        &mut self,
        scene_id: SceneId,
        model: Arc<MmdModel>,
        base_dir: &Path,
    ) -> Result<NodeId, SceneError> {
        let scene = self
            .scenes
            .get_mut(scene_id)
            .ok_or(SceneError::SceneNotFound)?;
        let name = if model.parsed().metadata.name.is_empty() {
            "mmd_model".to_owned()
        } else {
            model.parsed().metadata.name.clone()
        };
        let root_myth = scene.myth_scene.create_node_with_name(&name);
        scene.myth_scene.push_root_node(root_myth);

        let character = MmdCharacter::spawn_in_scene(
            model,
            base_dir,
            &mut scene.myth_scene,
            &self.assets,
            root_myth,
        )?;
        let mat_handles = character.material_handles.clone();
        let sub_nodes = character.submesh_nodes.clone();

        let mut node = SceneNode::new(name, root_myth);
        node.materials = mat_handles;
        let node_id = scene.nodes.insert(node);
        scene.myth_to_node.insert(root_myth, node_id);
        for sub in sub_nodes {
            scene.myth_to_node.insert(sub, node_id);
        }
        scene.mmd_rigs.insert(node_id, character);
        Ok(node_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::post::BloomConfig;
    use hati_core::{Reactor, ReactorOptions};
    use mani::gpu::GpuConfig;

    #[test]
    fn scenes_isolate_post_settings_and_render_with_particles() {
        let Ok(ctx) = GpuContext::new_headless(GpuConfig::default()) else {
            return;
        };
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .unwrap();
        let mut manager = SceneManager::new(reactor.waker());

        let scene_a = manager.create_scene(&ctx).unwrap();
        let scene_b = manager.create_scene(&ctx).unwrap();

        let _box_node = manager
            .add_primitive(
                scene_a,
                "cube",
                PrimitiveKind::Box {
                    size: Vec3::splat(1.0),
                },
                PhysicalMaterial::new(Vec4::ONE),
            )
            .unwrap();

        if let Some(a) = manager.scene_mut(scene_a) {
            a.post.set_bloom(BloomConfig {
                enabled: true,
                ..BloomConfig::default()
            });
            let em = a.particles.add_emitter(particles::EmitterDesc::default());
            a.particles.burst(em, 16);
        }

        manager.update_scene(scene_a, 0.016).unwrap();
        let _view_a = manager.render_scene(&ctx, scene_a, 64, 64).unwrap();
        let _view_b = manager.render_scene(&ctx, scene_b, 64, 64).unwrap();

        assert!(manager.scene(scene_a).unwrap().myth_scene().bloom.enabled);
        assert!(!manager.scene(scene_b).unwrap().myth_scene().bloom.enabled);
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
    }
}

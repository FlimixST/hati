mod anim;
mod camera;
mod geometry;
mod loader;
mod lua_args;
mod nodes;
mod particles;
mod physics;
mod shaders;
mod world;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use mani::audio::{AudioClock, AudioEngine, EngineConfig};
use mani::core::asset::{Bounds, Material};
use mani::core::surface::AlphaMode as SurfaceAlphaMode;
use mani::gpu::{Device, RenderTarget};
use mani::render3d::Renderer;
use mani::scene::world::{LightId, ModelId, World};
use mlua::{Lua, MultiValue, Result as LuaResult, Table};

use crate::gpu::{Compositor, CompositorError};
use crate::runtime::Waker;

use anim::{
    lua_node_clips, lua_node_morph, lua_node_morphs, lua_node_play, lua_node_stop, step_scene,
};
use camera::{
    OrbitState, VmdCameraTrack, lua_pick, lua_project, lua_set_camera, lua_set_camera_vmd,
};
use geometry::{lua_add_group, lua_add_mesh, lua_add_primitive};
use loader::{AsyncLoader, lua_add_model, lua_add_model_async, pump_async_loads};
use nodes::{
    SceneNode, lua_add_instances, lua_node_bounds, lua_node_clone, lua_node_get_pos,
    lua_node_get_rot, lua_node_get_scale, lua_node_look_at, lua_node_material, lua_node_materials,
    lua_node_pos, lua_node_remove, lua_node_rot, lua_node_scale, lua_node_set, lua_node_tint,
    lua_node_visible,
};
use particles::{
    ParticleStore, lua_add_particles, lua_particles_burst, lua_particles_clear,
    lua_particles_count, lua_particles_remove, lua_particles_set,
};
use physics::{
    PhysicsStore, lua_node_body, lua_node_get_velocity, lua_node_impulse, lua_node_velocity,
    lua_raycast, lua_set_physics,
};
use shaders::{
    lua_node_shader, lua_register_post_shader, lua_register_shader, lua_unregister_post_shader,
    lua_unregister_shader,
};
use world::{
    lua_add_light, lua_create, lua_destroy, lua_fps, lua_light_remove, lua_light_set, lua_set_bg,
    lua_set_env, lua_set_fog, lua_set_fps_limit, lua_set_msaa, lua_set_music, lua_set_paused,
    lua_set_post, lua_set_shadows, lua_set_sky, lua_set_sun, lua_step,
};

const MIN_BACKDROP_STEP_SECONDS: f64 = 1.0 / 180.0;
const MAX_STATIC_MODELS: usize = 16;
pub(super) const MAX_ASSET_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const MAX_SHADER_FILE_BYTES: u64 = 1024 * 1024;

pub(super) fn read_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|err| format!("failed to stat {}: {err}", path.display()))?;
    if meta.len() > max_bytes {
        return Err(format!(
            "file {} exceeds {} byte limit",
            path.display(),
            max_bytes
        ));
    }
    std::fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))
}

pub(super) fn read_to_string_bounded(path: &Path, max_bytes: u64) -> Result<String, String> {
    let bytes = read_file_bounded(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|err| format!("invalid utf-8 in {}: {err}", path.display()))
}

#[derive(Clone, PartialEq, Eq)]
struct ModelKey {
    path: PathBuf,
    modified: std::time::SystemTime,
    len: u64,
}

impl ModelKey {
    fn read(path: &Path) -> Option<Self> {
        let meta = path.metadata().ok()?;
        Some(Self {
            path: path.to_owned(),
            modified: meta.modified().ok()?,
            len: meta.len(),
        })
    }
}

struct CachedStaticModel {
    key: ModelKey,
    model_id: ModelId,
    bounds: Bounds,
    materials: Vec<Material>,
}

/// Long-lived 3D GPU renderer and static model cache preserved across Luau hot reloads.
pub struct SceneGpu {
    renderer: Option<Renderer>,
    static_models: Vec<Arc<CachedStaticModel>>,
    next_rt_gen: u64,
}

impl SceneGpu {
    pub fn new() -> Self {
        Self {
            renderer: None,
            static_models: Vec::new(),
            next_rt_gen: 100,
        }
    }

    fn next_rt_generation(&mut self) -> u64 {
        lua_args::next_u64_id(&mut self.next_rt_gen)
    }

    pub fn shutdown(&mut self) {
        self.static_models.clear();
        self.renderer = None;
    }

    fn cached_model(&self, key: &ModelKey) -> Option<Arc<CachedStaticModel>> {
        self.static_models
            .iter()
            .find(|model| model.key == *key)
            .cloned()
    }

    // A node or queued callback pins its entry. If all slots are pinned the
    // caller keeps ownership of the new model and releases it with the scene.
    fn cache_model(&mut self, model: CachedStaticModel) -> Option<Arc<CachedStaticModel>> {
        if self.static_models.len() >= MAX_STATIC_MODELS {
            let idx = self
                .static_models
                .iter()
                .position(|m| Arc::strong_count(m) == 1)?;
            let old = self.static_models.remove(idx);
            self.unload_model(old.model_id);
        }
        let model = Arc::new(model);
        self.static_models.push(Arc::clone(&model));
        Some(model)
    }

    fn destroy_ibl(&mut self, id: u32) {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.destroy_ibl(id);
        }
    }

    fn ensure_renderer(
        &mut self,
        device: &Device,
        msaa_samples: u8,
    ) -> Result<&mut Renderer, String> {
        if let Some(ref mut renderer) = self.renderer {
            return Ok(renderer);
        }
        let rt = RenderTarget::new(device, 1, 1, msaa_samples);
        let renderer = Renderer::new(device, &rt).map_err(|e| e.to_string())?;
        Ok(self.renderer.insert(renderer))
    }

    fn unload_model(&mut self, id: ModelId) {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.unload_model(id);
        }
    }

    fn unregister_custom_shader(&mut self, id: u32) -> bool {
        self.renderer
            .as_mut()
            .is_some_and(|r| r.unregister_custom_shader(id))
    }

    fn unregister_post_shader(&mut self, id: u32) -> bool {
        self.renderer
            .as_mut()
            .is_some_and(|r| r.unregister_post_shader(id))
    }
}

impl Default for SceneGpu {
    fn default() -> Self {
        Self::new()
    }
}

struct ViewportTarget {
    render_target: RenderTarget,
    _output_tex: wgpu::Texture,
    output_view: wgpu::TextureView,
    width_px: u32,
    height_px: u32,
    msaa_samples: u8,
    last_rev: u64,
}

impl ViewportTarget {
    fn new(
        device: &Device,
        width_px: u32,
        height_px: u32,
        msaa_samples: u8,
        generation: u64,
    ) -> Self {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let mut render_target = RenderTarget::new(device, w, h, msaa_samples);
        // Distinct generation forces mani's shared Renderer to rebind post/blur targets.
        render_target.generation = generation;
        let (output_tex, output_view) = create_output_texture(device, w, h);
        Self {
            render_target,
            _output_tex: output_tex,
            output_view,
            width_px: w,
            height_px: h,
            msaa_samples,
            last_rev: 0,
        }
    }

    fn ensure_size(
        &mut self,
        device: &Device,
        width_px: u32,
        height_px: u32,
        msaa_samples: u8,
        next_gen: impl FnOnce() -> u64,
    ) {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if self.width_px == w && self.height_px == h && self.msaa_samples == msaa_samples {
            return;
        }
        self.render_target.set_msaa_samples(device, msaa_samples);
        self.render_target.resize(device, w, h);
        self.render_target.generation = next_gen();
        let (output_tex, output_view) = create_output_texture(device, w, h);
        self._output_tex = output_tex;
        self.output_view = output_view;
        self.width_px = w;
        self.height_px = h;
        self.msaa_samples = msaa_samples;
        self.last_rev = 0;
    }
}

fn create_output_texture(
    device: &Device,
    width_px: u32,
    height_px: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hati-scene-viewport"),
        size: wgpu::Extent3d {
            width: width_px,
            height: height_px,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: Device::swapchain_format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

struct SceneInstance {
    world: World,
    msaa_samples: u8,
    shadows_enabled: bool,
    sky_dirty: bool,
    env_hdr: Option<String>,
    env_dirty: bool,
    ibl_id: Option<u32>,
    orbit: OrbitState,
    camera_vmd: Option<VmdCameraTrack>,
    music: Option<AudioClock>,
    fps: f32,
    fps_window_s: f32,
    fps_frames: u32,
    paused: bool,
    fps_limit: Option<f32>,
    last_render_frame: u64,
    last_auto_step_s: f64,
    next_auto_step_s: f64,
    revision: u64,
    backdrop_last_rev: u64,
    nodes: HashMap<u32, SceneNode>,
    owned_model_refs: HashMap<ModelId, u32>,
    lights: HashMap<u32, LightId>,
    particles: ParticleStore,
    physics: PhysicsStore,
    mesh_shaders: Vec<u32>,
    post_shaders: Vec<u32>,
    viewports: Vec<ViewportTarget>,
    backdrop_rt: Option<RenderTarget>,
}

impl SceneInstance {
    fn new() -> Self {
        Self {
            world: World::new(),
            msaa_samples: 4,
            shadows_enabled: true,
            sky_dirty: false,
            env_hdr: None,
            env_dirty: false,
            ibl_id: None,
            orbit: OrbitState::default(),
            camera_vmd: None,
            music: None,
            fps: 0.0,
            fps_window_s: 0.0,
            fps_frames: 0,
            paused: false,
            fps_limit: None,
            last_render_frame: 0,
            last_auto_step_s: 0.0,
            next_auto_step_s: 0.0,
            revision: 1,
            backdrop_last_rev: 0,
            nodes: HashMap::new(),
            owned_model_refs: HashMap::new(),
            lights: HashMap::new(),
            particles: ParticleStore::new(),
            physics: PhysicsStore::new(),
            mesh_shaders: Vec::new(),
            post_shaders: Vec::new(),
            viewports: Vec::new(),
            backdrop_rt: None,
        }
    }

    fn retain_model(&mut self, id: ModelId) {
        if id.is_valid() {
            *self.owned_model_refs.entry(id).or_insert(0) += 1;
        }
    }

    fn release_model(&mut self, id: ModelId) -> bool {
        if !id.is_valid() {
            return false;
        }
        if let Some(count) = self.owned_model_refs.get_mut(&id) {
            if *count > 1 {
                *count -= 1;
                return false;
            }
            self.owned_model_refs.remove(&id);
            return true;
        }
        false
    }

    fn is_shared_model(&self, node: &SceneNode) -> bool {
        node.cached.is_some()
            || self
                .owned_model_refs
                .get(&node.model_id)
                .copied()
                .unwrap_or(0)
                > 1
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub(super) fn has_active_mesh_shader(&self) -> bool {
        self.nodes
            .values()
            .any(|node| node.materials.iter().any(|m| m.custom_shader.is_some()))
    }

    fn needs_frame(&self) -> bool {
        if self.last_render_frame == 0 || self.backdrop_last_rev != self.revision {
            return true;
        }
        if self.paused {
            return false;
        }
        let has_music = self.music.is_some();
        self.camera_vmd
            .as_ref()
            .is_some_and(|cam| cam.is_active(has_music))
            || self.world.post.glitch > 0.0
            || self.world.post.grain > 0.0
            || self.world.post.custom_shader.is_some()
            || self.has_active_mesh_shader()
            || self.physics.is_active()
            || self.particles.is_active()
            || self
                .nodes
                .values()
                .any(|node| node.anim.is_active(has_music))
    }

    fn clear_color_is_opaque(&self) -> bool {
        self.world.sky.enabled || self.world.clear_color[3] >= 0.999
    }
}

/// Manages 3D scenes owned by a single Luau runtime session.
pub struct SceneManager {
    compositor: Rc<RefCell<Compositor>>,
    gpu: Rc<RefCell<SceneGpu>>,
    base_dir: Rc<RefCell<String>>,
    audio: Option<AudioEngine>,
    loader: AsyncLoader,
    scenes: HashMap<u32, SceneInstance>,
    next_scene_id: u32,
    next_node_id: u32,
    next_light_id: u32,
}

impl Drop for SceneManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl SceneInstance {
    pub(super) fn release_gpu(&mut self, gpu: &mut SceneGpu) {
        if let Some(mut clock) = self.music.take() {
            clock.unload();
        }
        for &id in self.owned_model_refs.keys() {
            gpu.unload_model(id);
        }
        self.owned_model_refs.clear();
        for &id in &self.mesh_shaders {
            gpu.unregister_custom_shader(id);
        }
        self.mesh_shaders.clear();
        for &id in &self.post_shaders {
            gpu.unregister_post_shader(id);
        }
        self.post_shaders.clear();
        if let Some(id) = self.ibl_id.take() {
            gpu.destroy_ibl(id);
        }
        self.viewports.clear();
        self.backdrop_rt = None;
    }
}

impl SceneManager {
    pub fn new(
        compositor: Rc<RefCell<Compositor>>,
        gpu: Rc<RefCell<SceneGpu>>,
        base_dir: Rc<RefCell<String>>,
        waker: Waker,
    ) -> Self {
        Self {
            compositor,
            gpu,
            base_dir,
            audio: None,
            loader: AsyncLoader::new(waker),
            scenes: HashMap::new(),
            next_scene_id: 1,
            next_node_id: 1,
            next_light_id: 1,
        }
    }

    /// Releases all scene GPU resources, audio clocks, async loader state, and the audio engine.
    pub fn shutdown(&mut self) {
        let mut gpu = self.gpu.borrow_mut();
        for scene in self.scenes.values_mut() {
            scene.release_gpu(&mut gpu);
        }
        self.scenes.clear();
        self.loader.clear();
        self.audio = None;
    }

    pub fn pump(this: &Rc<RefCell<Self>>, lua: &Lua) {
        pump_async_loads(this, lua);
    }

    // Material buffers and shader slots belong to the GPU model. Transfer an
    // exclusively used cache entry to the scene before editing those buffers.
    fn make_model_private(&mut self, scene_id: u32, node_id: u32) -> Result<(), String> {
        let scene = self.scenes.get_mut(&scene_id).ok_or("invalid scene")?;
        let node = scene.nodes.get_mut(&node_id).ok_or("invalid node")?;
        let id = node.model_id;
        if let Some(model) = &node.cached {
            let mut gpu = self.gpu.borrow_mut();
            if Arc::strong_count(model) == 2 {
                gpu.static_models.retain(|m| !Arc::ptr_eq(m, model));
            } else {
                // Re-upload only on first edit. Keep the shared original intact.
                if ModelKey::read(&model.key.path).as_ref() != Some(&model.key) {
                    return Err("model changed on disk, reload before editing".into());
                }
                let data =
                    mani::formats::gltf::load_file(&model.key.path).map_err(|e| e.to_string())?;
                let mut comp = self.compositor.borrow_mut();
                let dev = comp.ensure_device().map_err(|e| e.to_string())?;
                let renderer = gpu.ensure_renderer(dev, scene.msaa_samples)?;
                let wn = scene
                    .world
                    .get_node_mut(node.world_node)
                    .ok_or("invalid world node")?;
                node.model_id = renderer.upload_model(dev, &data.asset);
                wn.model = node.model_id;
            }
            node.cached = None;
            let private_id = node.model_id;
            scene.retain_model(private_id);
        } else if scene
            .owned_model_refs
            .get(&id)
            .is_some_and(|count| *count > 1)
        {
            return Err("shared model: use node:tint() or edit the material before cloning".into());
        }
        Ok(())
    }

    pub(super) fn with_renderer<R>(
        &self,
        msaa: u8,
        update: impl FnOnce(&Device, &mut Renderer) -> R,
    ) -> Result<R, String> {
        let mut comp = self.compositor.borrow_mut();
        let dev = comp.ensure_device().map_err(|e| e.to_string())?;
        let mut gpu = self.gpu.borrow_mut();
        let renderer = gpu.ensure_renderer(dev, msaa)?;
        Ok(update(dev, renderer))
    }

    fn ensure_audio(&mut self) -> Result<&mut AudioEngine, String> {
        if let Some(ref mut engine) = self.audio {
            return Ok(engine);
        }
        let engine = AudioEngine::new(EngineConfig::default()).map_err(|e| e.to_string())?;
        Ok(self.audio.insert(engine))
    }

    fn resolve_path(&self, raw: &str) -> PathBuf {
        let p = Path::new(raw);
        if p.is_absolute() {
            return p.to_path_buf();
        }
        Path::new(&*self.base_dir.borrow()).join(p)
    }

    pub fn has_scene(&self, scene_id: u32) -> bool {
        self.scenes.contains_key(&scene_id)
    }

    pub fn backdrop_is_active(&self, scene_id: u32) -> bool {
        self.scenes
            .get(&scene_id)
            .is_some_and(SceneInstance::needs_frame)
    }

    pub(crate) fn backdrop_frame(&self, id: u32) -> u64 {
        self.scenes.get(&id).map_or(0, |s| s.last_render_frame)
    }

    pub(crate) fn frame_time(&self, id: u32, now_s: f64) -> f64 {
        match self.scenes.get(&id) {
            Some(scene)
                if scene.fps_limit.is_some() && !step_due(scene.next_auto_step_s, now_s) =>
            {
                scene.last_auto_step_s
            }
            _ => now_s,
        }
    }

    pub(crate) fn backdrop_deadline(&self, id: u32, presented: u64, callback: bool) -> Option<f64> {
        let scene = self.scenes.get(&id)?;
        if presented != scene.last_render_frame {
            // Another output already rendered the next frame of this scene.
            return Some(0.0);
        }
        if !callback && !scene.needs_frame() {
            return None;
        }
        Some(if scene.fps_limit.is_some() {
            scene.next_auto_step_s
        } else {
            0.0
        })
    }

    /// Renders a scene into its offscreen viewport texture when resized or dirty, returning the view and opacity flag.
    pub fn render_viewport(
        &mut self,
        scene_id: u32,
        width_px: u32,
        height_px: u32,
    ) -> Result<(wgpu::TextureView, bool), String> {
        let Some(scene) = self.scenes.get_mut(&scene_id) else {
            return Err("invalid scene".to_string());
        };

        let mut comp = self.compositor.borrow_mut();
        let dev = comp.ensure_device().map_err(|e| e.to_string())?;
        let mut gpu = self.gpu.borrow_mut();
        {
            let renderer = gpu.ensure_renderer(dev, scene.msaa_samples)?;
            sync_scene_env(renderer, dev, scene)?;
        }

        let opaque = scene.clear_color_is_opaque();
        let msaa_samples = scene.msaa_samples;
        let max_dim = dev.device.limits().max_texture_dimension_2d.max(1);
        let w = width_px.clamp(1, max_dim);
        let h = height_px.clamp(1, max_dim);

        let vt_idx = if let Some(idx) = scene
            .viewports
            .iter()
            .position(|vt| vt.width_px == w && vt.height_px == h)
        {
            scene.viewports[idx].ensure_size(dev, w, h, msaa_samples, || gpu.next_rt_generation());
            idx
        } else {
            if scene.viewports.len() >= 4 {
                scene.viewports.remove(0);
            }
            let generation = gpu.next_rt_generation();
            scene
                .viewports
                .push(ViewportTarget::new(dev, w, h, msaa_samples, generation));
            scene.viewports.len() - 1
        };
        let vt = &mut scene.viewports[vt_idx];

        if vt.last_rev != scene.revision {
            let renderer = gpu.ensure_renderer(dev, msaa_samples)?;
            renderer
                .set_msaa_samples(dev, &mut vt.render_target, msaa_samples)
                .map_err(|e| e.to_string())?;
            let alpha_mode = if opaque {
                SurfaceAlphaMode::Opaque
            } else {
                SurfaceAlphaMode::Premultiplied
            };
            renderer.shadows_enabled = scene.shadows_enabled;
            renderer.render_to_view(
                dev,
                &vt.render_target,
                &vt.output_view,
                &mut scene.world,
                Some(scene.particles.pool()),
                alpha_mode,
            );
            vt.last_rev = scene.revision;
        }

        Ok((vt.output_view.clone(), opaque))
    }

    /// Steps and renders the offscreen 3D scene once per `frame_id`, then encodes the post pass directly into `back_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn present_backdrop(
        &mut self,
        scene_id: u32,
        dev: &Device,
        encoder: &mut wgpu::CommandEncoder,
        back_view: &wgpu::TextureView,
        size_px: [u32; 2],
        premul: bool,
        now_s: f64,
        frame_id: u64,
    ) -> Result<(), CompositorError> {
        let Some(scene) = self.scenes.get_mut(&scene_id) else {
            return Ok(());
        };
        let mut gpu = self.gpu.borrow_mut();
        {
            let renderer = gpu
                .ensure_renderer(dev, scene.msaa_samples)
                .map_err(CompositorError::LayerHook)?;
            sync_scene_env(renderer, dev, scene).map_err(CompositorError::LayerHook)?;
        }

        let opaque = scene.clear_color_is_opaque();
        let msaa_samples = scene.msaa_samples;
        let alpha_mode = if premul && !opaque {
            SurfaceAlphaMode::Premultiplied
        } else {
            SurfaceAlphaMode::Opaque
        };

        let max_dim = dev.device.limits().max_texture_dimension_2d.max(1);
        let w = size_px[0].clamp(1, max_dim);
        let h = size_px[1].clamp(1, max_dim);
        let mut rt_changed = false;
        let rt = match scene.backdrop_rt.as_mut() {
            Some(rt) => {
                let prev_gen = rt.generation;
                rt.set_msaa_samples(dev, msaa_samples);
                rt.resize(dev, w, h);
                if rt.generation != prev_gen {
                    rt.generation = gpu.next_rt_generation();
                    rt_changed = true;
                }
                rt
            }
            None => {
                let mut rt = RenderTarget::new(dev, w, h, msaa_samples);
                rt.generation = gpu.next_rt_generation();
                rt_changed = true;
                scene.backdrop_rt.insert(rt)
            }
        };

        let renderer = gpu
            .ensure_renderer(dev, msaa_samples)
            .map_err(CompositorError::LayerHook)?;
        renderer
            .set_msaa_samples(dev, rt, msaa_samples)
            .map_err(|e| CompositorError::LayerHook(e.to_string()))?;

        let min_step_s = match scene.fps_limit {
            Some(fps) if fps > 0.0 => 1.0 / f64::from(fps),
            _ => MIN_BACKDROP_STEP_SECONDS,
        };
        let due_for_step = step_due(scene.next_auto_step_s, now_s);
        let step = scene.last_render_frame != frame_id && due_for_step;
        if step {
            let dt = if scene.last_auto_step_s > 0.0 {
                (now_s - scene.last_auto_step_s).clamp(0.0, 0.1) as f32
            } else {
                0.0
            };
            scene.last_auto_step_s = now_s;
            advance_step_schedule(&mut scene.next_auto_step_s, now_s, min_step_s);
            if !scene.paused {
                step_scene(scene, Some((dev, renderer)), dt);
            }
            scene.last_render_frame = frame_id;
        }
        let Some(rt) = scene.backdrop_rt.as_ref() else {
            return Ok(());
        };
        if rt_changed || scene.backdrop_last_rev != scene.revision {
            renderer.shadows_enabled = scene.shadows_enabled;
            renderer.render_offscreen(
                dev,
                rt,
                &mut scene.world,
                Some(scene.particles.pool()),
                alpha_mode,
            );
            scene.backdrop_last_rev = scene.revision;
        }

        renderer.encode_post_to_view(dev, rt, encoder, back_view, &scene.world, alpha_mode);
        Ok(())
    }

    pub fn create_module(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let tbl = lua.create_table()?;

        macro_rules! bind {
            ($name:expr, $f:expr) => {{
                let mgr = Rc::clone(&this);
                tbl.set(
                    $name,
                    lua.create_function(move |lua, args: MultiValue| $f(&mgr, lua, args))?,
                )?;
            }};
        }

        bind!("create", lua_create);
        bind!("destroy", lua_destroy);
        bind!("set_bg", lua_set_bg);
        bind!("set_camera", lua_set_camera);
        bind!("set_camera_vmd", lua_set_camera_vmd);
        bind!("set_music", lua_set_music);
        bind!("set_paused", lua_set_paused);
        bind!("set_fps_limit", lua_set_fps_limit);
        bind!("fps", lua_fps);
        bind!("set_sun", lua_set_sun);
        bind!("set_sky", lua_set_sky);
        bind!("set_env", lua_set_env);
        bind!("set_fog", lua_set_fog);
        bind!("set_post", lua_set_post);
        bind!("set_shadows", lua_set_shadows);
        bind!("set_msaa", lua_set_msaa);
        bind!("add_model", lua_add_model);
        bind!("add_model_async", lua_add_model_async);
        bind!("add_primitive", lua_add_primitive);
        bind!("add_group", lua_add_group);
        bind!("add_mesh", lua_add_mesh);
        bind!("node_clone", lua_node_clone);
        bind!("add_instances", lua_add_instances);
        bind!("set_physics", lua_set_physics);
        bind!("node_body", lua_node_body);
        bind!("node_impulse", lua_node_impulse);
        bind!("node_velocity", lua_node_velocity);
        bind!("node_get_velocity", lua_node_get_velocity);
        bind!("raycast", lua_raycast);
        bind!("node_set", lua_node_set);
        bind!("node_pos", lua_node_pos);
        bind!("node_get_pos", lua_node_get_pos);
        bind!("node_rot", lua_node_rot);
        bind!("node_get_rot", lua_node_get_rot);
        bind!("node_scale", lua_node_scale);
        bind!("node_get_scale", lua_node_get_scale);
        bind!("node_visible", lua_node_visible);
        bind!("node_look_at", lua_node_look_at);
        bind!("node_bounds", lua_node_bounds);
        bind!("node_morphs", lua_node_morphs);
        bind!("node_materials", lua_node_materials);
        bind!("node_material", lua_node_material);
        bind!("node_tint", lua_node_tint);
        bind!("node_shader", lua_node_shader);
        bind!("node_play", lua_node_play);
        bind!("node_stop", lua_node_stop);
        bind!("node_clips", lua_node_clips);
        bind!("node_morph", lua_node_morph);
        bind!("node_remove", lua_node_remove);
        bind!("register_shader", lua_register_shader);
        bind!("unregister_shader", lua_unregister_shader);
        bind!("register_post_shader", lua_register_post_shader);
        bind!("unregister_post_shader", lua_unregister_post_shader);
        bind!("add_particles", lua_add_particles);
        bind!("particles_burst", lua_particles_burst);
        bind!("particles_set", lua_particles_set);
        bind!("particles_clear", lua_particles_clear);
        bind!("particles_count", lua_particles_count);
        bind!("particles_remove", lua_particles_remove);
        bind!("add_light", lua_add_light);
        bind!("light_set", lua_light_set);
        bind!("light_remove", lua_light_remove);
        bind!("step", lua_step);
        bind!("pick", lua_pick);
        bind!("project", lua_project);

        Ok(tbl)
    }
}

fn sync_scene_env(
    renderer: &mut Renderer,
    dev: &Device,
    scene: &mut SceneInstance,
) -> Result<(), String> {
    if scene.env_dirty {
        scene.env_dirty = false;
        scene.sky_dirty = false;
        if let Some(path) = scene.env_hdr.as_deref() {
            let had_ibl = scene.ibl_id.is_some();
            let ibl_id = *scene.ibl_id.get_or_insert_with(|| renderer.create_ibl(dev));
            if let Err(err) = renderer.load_hdr_ibl(dev, ibl_id, Path::new(path)) {
                scene.env_hdr = None;
                if !had_ibl && let Some(new_id) = scene.ibl_id.take() {
                    renderer.destroy_ibl(new_id);
                }
                return Err(err.to_string());
            }
        } else if scene.world.sky.enabled {
            let ibl_id = *scene.ibl_id.get_or_insert_with(|| renderer.create_ibl(dev));
            renderer.bake_sky_ibl(dev, ibl_id, &scene.world.sky);
        } else if let Some(ibl_id) = scene.ibl_id.take() {
            renderer.destroy_ibl(ibl_id);
        }
    } else if scene.sky_dirty {
        scene.sky_dirty = false;
        if scene.env_hdr.is_none() {
            if scene.world.sky.enabled {
                let ibl_id = *scene.ibl_id.get_or_insert_with(|| renderer.create_ibl(dev));
                renderer.bake_sky_ibl(dev, ibl_id, &scene.world.sky);
            } else if let Some(ibl_id) = scene.ibl_id.take() {
                renderer.destroy_ibl(ibl_id);
            }
        }
    }
    renderer.set_active_ibl(scene.ibl_id);
    Ok(())
}

fn step_due(next_step_s: f64, now_s: f64) -> bool {
    next_step_s == 0.0 || now_s + 0.0005 >= next_step_s
}

fn advance_step_schedule(next_step_s: &mut f64, now_s: f64, min_step_s: f64) {
    if *next_step_s == 0.0 || now_s - *next_step_s > min_step_s {
        *next_step_s = now_s + min_step_s;
    } else {
        *next_step_s += min_step_s;
    }
}

#[cfg(test)]
mod tests;

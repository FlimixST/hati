mod anim;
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
use std::sync::atomic::{AtomicU64, Ordering};

use mani::audio::{AudioClock, AudioEngine, EngineConfig};
use mani::core::asset::{Bounds, Material};
use mani::core::surface::AlphaMode as SurfaceAlphaMode;
use mani::gpu::{Device, RenderTarget};
use mani::render3d::Renderer;
use mani::scene::world::{LightId, ModelId, World};
use mlua::{Lua, MultiValue, Result as LuaResult, Table};

use crate::gpu::{Compositor, CompositorError};
use crate::runtime::Waker;

use anim::{lua_node_clips, lua_node_morph, lua_node_morphs, lua_node_play, lua_node_stop, step_scene};
use geometry::{lua_add_group, lua_add_mesh, lua_add_primitive};
use loader::{AsyncLoader, lua_add_model_async, pump_async_loads};
use nodes::{
    SceneNode, lua_add_instances, lua_add_model, lua_node_bounds, lua_node_clone,
    lua_node_get_pos, lua_node_get_rot, lua_node_get_scale, lua_node_look_at, lua_node_material,
    lua_node_materials, lua_node_pos, lua_node_remove, lua_node_rot, lua_node_scale, lua_node_set,
    lua_node_tint, lua_node_visible,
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
    OrbitState, VmdCameraTrack, lua_add_light, lua_create, lua_destroy, lua_fps, lua_light_remove,
    lua_light_set, lua_pick, lua_project, lua_set_bg, lua_set_camera, lua_set_camera_vmd,
    lua_set_env, lua_set_fog, lua_set_fps_limit, lua_set_msaa, lua_set_music, lua_set_paused,
    lua_set_post, lua_set_shadows, lua_set_sky, lua_set_sun, lua_step,
};

static NEXT_RT_GEN: AtomicU64 = AtomicU64::new(100);
const MIN_BACKDROP_STEP_SECONDS: f64 = 1.0 / 180.0;

fn next_rt_generation() -> u64 {
    NEXT_RT_GEN.fetch_add(1, Ordering::Relaxed)
}

struct CachedStaticModel {
    model_id: ModelId,
    bounds: Bounds,
    materials: Vec<Material>,
}

/// Long-lived 3D GPU renderer and static model cache preserved across Luau hot reloads.
pub struct SceneGpu {
    renderer: Option<Renderer>,
    static_models: HashMap<String, CachedStaticModel>,
}

impl SceneGpu {
    pub fn new() -> Self {
        Self {
            renderer: None,
            static_models: HashMap::new(),
        }
    }

    pub fn shutdown(&mut self) {
        self.static_models.clear();
        self.renderer = None;
    }

    fn destroy_ibl(&mut self, id: u32) {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.destroy_ibl(id);
        }
    }

    fn ensure_renderer(&mut self, device: &Device, msaa_samples: u8) -> Result<&mut Renderer, String> {
        if self.renderer.is_none() {
            let rt = RenderTarget::new(device, 1, 1, msaa_samples);
            let renderer = Renderer::new(device, &rt).map_err(|e| e.to_string())?;
            self.renderer = Some(renderer);
        }
        Ok(self.renderer.as_mut().unwrap())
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
    fn new(device: &Device, width_px: u32, height_px: u32, msaa_samples: u8) -> Self {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let mut render_target = RenderTarget::new(device, w, h, msaa_samples);
        // Distinct generation forces mani's shared Renderer to rebind post/blur targets.
        render_target.generation = next_rt_generation();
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

    fn ensure_size(&mut self, device: &Device, width_px: u32, height_px: u32, msaa_samples: u8) -> bool {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if self.width_px == w && self.height_px == h && self.msaa_samples == msaa_samples {
            return false;
        }
        self.render_target.set_msaa_samples(device, msaa_samples);
        self.render_target.resize(device, w, h);
        self.render_target.generation = next_rt_generation();
        let (output_tex, output_view) = create_output_texture(device, w, h);
        self._output_tex = output_tex;
        self.output_view = output_view;
        self.width_px = w;
        self.height_px = h;
        self.msaa_samples = msaa_samples;
        self.last_rev = 0;
        true
    }
}

fn create_output_texture(device: &Device, width_px: u32, height_px: u32) -> (wgpu::Texture, wgpu::TextureView) {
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
        !node.owns_model || self.owned_model_refs.get(&node.model_id).copied().unwrap_or(0) > 1
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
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
        let mut gpu = self.gpu.borrow_mut();
        for scene in self.scenes.values() {
            for &model_id in scene.owned_model_refs.keys() {
                gpu.unload_model(model_id);
            }
            for &shader_id in &scene.mesh_shaders {
                gpu.unregister_custom_shader(shader_id);
            }
            for &shader_id in &scene.post_shaders {
                gpu.unregister_post_shader(shader_id);
            }
            if let Some(ibl_id) = scene.ibl_id {
                gpu.destroy_ibl(ibl_id);
            }
        }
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

    pub fn pump(this: &Rc<RefCell<Self>>, lua: &Lua) {
        if this.borrow().loader.has_pending() {
            pump_async_loads(this, lua);
        }
    }

    fn ensure_audio(&mut self) -> Result<&mut AudioEngine, String> {
        if self.audio.is_none() {
            let engine = AudioEngine::new(EngineConfig::default()).map_err(|e| e.to_string())?;
            self.audio = Some(engine);
        }
        Ok(self.audio.as_mut().unwrap())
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
        let Some(scene) = self.scenes.get(&scene_id) else {
            return false;
        };
        if !scene.paused {
            return true;
        }
        scene.backdrop_rt.is_none() || scene.backdrop_last_rev != scene.revision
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
        let renderer = gpu.ensure_renderer(dev, scene.msaa_samples)?;

        sync_scene_env(renderer, dev, scene)?;

        let opaque = scene.clear_color_is_opaque();
        let msaa_samples = scene.msaa_samples;
        let w = width_px.max(1);
        let h = height_px.max(1);

        let vt_idx = if let Some(idx) = scene
            .viewports
            .iter()
            .position(|vt| vt.width_px == w && vt.height_px == h)
        {
            scene.viewports[idx].ensure_size(dev, w, h, msaa_samples);
            idx
        } else {
            if scene.viewports.len() >= 4 {
                scene.viewports.remove(0);
            }
            scene
                .viewports
                .push(ViewportTarget::new(dev, w, h, msaa_samples));
            scene.viewports.len() - 1
        };
        let vt = &mut scene.viewports[vt_idx];

        if vt.last_rev != scene.revision {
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
        let renderer = gpu
            .ensure_renderer(dev, scene.msaa_samples)
            .map_err(CompositorError::LayerHook)?;
        sync_scene_env(renderer, dev, scene).map_err(CompositorError::LayerHook)?;

        let opaque = scene.clear_color_is_opaque();
        let msaa_samples = scene.msaa_samples;
        let alpha_mode = if premul && !opaque {
            SurfaceAlphaMode::Premultiplied
        } else {
            SurfaceAlphaMode::Opaque
        };

        let w = size_px[0].max(1);
        let h = size_px[1].max(1);
        let mut rt_changed = false;
        let rt = match scene.backdrop_rt.as_mut() {
            Some(rt) => {
                let prev_gen = rt.generation;
                let max_w = rt.width_px.max(w);
                let max_h = rt.height_px.max(h);
                rt.set_msaa_samples(dev, msaa_samples);
                rt.resize(dev, max_w, max_h);
                if rt.generation != prev_gen {
                    rt.generation = next_rt_generation();
                    rt_changed = true;
                }
                rt
            }
            None => {
                let mut rt = RenderTarget::new(dev, w, h, msaa_samples);
                rt.generation = next_rt_generation();
                scene.backdrop_rt = Some(rt);
                rt_changed = true;
                scene.backdrop_rt.as_mut().unwrap()
            }
        };

        renderer
            .set_msaa_samples(dev, rt, msaa_samples)
            .map_err(|e| CompositorError::LayerHook(e.to_string()))?;

        let min_step_s = match scene.fps_limit {
            Some(fps) if fps > 0.0 => 1.0 / f64::from(fps),
            _ => MIN_BACKDROP_STEP_SECONDS,
        };
        let due_for_step = rt_changed || step_due(scene.next_auto_step_s, now_s);
        if (scene.last_render_frame != frame_id && due_for_step) || rt_changed {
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
            if rt_changed || scene.backdrop_last_rev != scene.revision {
                renderer.shadows_enabled = scene.shadows_enabled;
                let rt = scene.backdrop_rt.as_ref().unwrap();
                renderer.render_offscreen(
                    dev,
                    rt,
                    &mut scene.world,
                    Some(scene.particles.pool()),
                    alpha_mode,
                );
                scene.backdrop_last_rev = scene.revision;
            }
            scene.last_render_frame = frame_id;
        }

        let rt = scene.backdrop_rt.as_ref().unwrap();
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
        bind!("node_rot", lua_node_rot);
        bind!("node_scale", lua_node_scale);
        bind!("node_visible", lua_node_visible);
        bind!("node_look_at", lua_node_look_at);
        bind!("node_get_pos", lua_node_get_pos);
        bind!("node_get_rot", lua_node_get_rot);
        bind!("node_get_scale", lua_node_get_scale);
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
        let ibl_id = *scene.ibl_id.get_or_insert_with(|| renderer.create_ibl(dev));
        if let Some(path) = scene.env_hdr.as_deref() {
            renderer
                .load_hdr_ibl(dev, ibl_id, Path::new(path))
                .map_err(|e| e.to_string())?;
        } else {
            renderer.bake_sky_ibl(dev, ibl_id, &scene.world.sky);
        }
    } else if scene.sky_dirty {
        scene.sky_dirty = false;
        if scene.world.sky.enabled && scene.env_hdr.is_none() {
            let ibl_id = *scene.ibl_id.get_or_insert_with(|| renderer.create_ibl(dev));
            renderer.bake_sky_ibl(dev, ibl_id, &scene.world.sky);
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
mod tests {
    use glam::Vec3;

    use super::*;
    use crate::runtime::{Host, Reactor, ReactorOptions, Runtime};

    #[test]
    fn luau_scene_api_configures_world_lights_viewport_and_window_backdrop() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        rt.load_and_run_buffer(
            r##"
            local ui = require("@hati/ui")
            local scene = require("@hati/scene")

            local s = scene.new({
                bg = "transparent",
                camera = { orbit = { target = { 0, 1, 0 }, distance = 4, yaw = 30, pitch = 15 }, fov = 50 },
                sun = { dir = { 0, -1, 0 }, color = "#ffeedd", intensity = 1.5, ambient = "#202030" },
                sky = { zenith = "#102040", horizon = "#80a0c0", ibl = 0.8 },
                post = { tone = "aces", bloom = 0.3, vignette = 0.25 },
                shadows = false,
                msaa = 1,
            })
            assert(s ~= nil)

            s:camera({ orbit = { yaw = 90 } })
            local l, lerr = s:light({ kind = "point", pos = { 1, 2, 3 }, color = "#00ff88", intensity = 2.0, range = 10 })
            assert(l ~= nil and lerr == nil)
            l:pos(2, 3, 4):intensity(3.0):color("#ff00aa")
            assert(l:remove() == true)

            local missing, merr = s:add("nonexistent.glb")
            assert(missing == nil and type(merr) == "string")

            local g, gerr = s:group({ pos = { 1, 2, 3 }, rot = { 10, 20, 30 }, scale = { 2, 3, 4 } })
            assert(g ~= nil and gerr == nil)
            local gx, gy, gz = g:get_pos()
            assert(gx == 1 and gy == 2 and gz == 3)
            g:pos(4, 5, 6):rot(0, 90, 0):scale(2):visible(false)
            gx, gy, gz = g:get_pos()
            assert(gx == 4 and gy == 5 and gz == 6)
            local rp, ry, rr = g:get_rot()
            assert(rp == 0 and ry == 90 and rr == 0)
            local sx, sy, sz = g:get_scale()
            assert(sx == 2 and sy == 2 and sz == 2)
            g:look_at(4, 5, 16)
            local lp, ly, lr = g:get_rot()
            assert(math.abs(lp) < 0.01 and math.abs(ly) < 0.01 and lr == 0)
            assert(#g:materials() == 0 and #g:morphs() == 0)

            s:camera({ pos = { 0, 0, 5 }, target = { 0, 0, 0 }, fov = 60 })
            local px, py, pz = s:project(0, 0, 0, 200, 100)
            assert(px ~= nil and math.abs(px - 100) < 0.5 and math.abs(py - 50) < 0.5 and pz ~= nil)
            local bx = s:project(0, 0, 10, 200, 100)
            assert(bx == nil)

            local p, perr = s:particles({ capacity = 64, additive = true, rate = 60, shape = "star", color_start = "#ffaa00ff", color_end = "#ff000000" })
            assert(p ~= nil and perr == nil)
            p:burst(10, { pos = { 0, 1, 0 }, life_min = 0.5, life_max = 0.5 })
            assert(p:count() == 10)
            s:step(0.05)
            assert(p:count() > 10)
            p:clear()
            assert(p:count() == 0)
            assert(p:remove() == true)

            local bad_sh, sh_err = s:shader("nonexistent_shader.wgsl")
            assert(bad_sh == nil and type(sh_err) == "string")

            local bad_post, post_err = s:post_shader("nonexistent_post.wgsl")
            assert(bad_post == nil and type(post_err) == "string")

            s:fog({ color = "#101828", start = 5, end_dist = 40, mode = "linear" })
            s:fog({ color = "#080c14", density = 0.03, mode = "exp2" })
            s:fog(false)
            s:post({ shader = false, params = { 0.5, 1.0, 2.0, 3.0 } })

            local bad_mesh, mesh_err = s:mesh({ positions = { 0, 0, 0, 1, 0, 0, 0, 1, 0 }, indices = { 0, 1, 9 } })
            assert(bad_mesh == nil and type(mesh_err) == "string")

            local cloned, cerr = g:clone({ pos = { 2, 3, 4 }, scale = 3, color = "#ff3366", emissive = "#00ff88", emissive_strength = 2.0 })
            assert(cloned ~= nil and cerr == nil)
            cloned:tint("#33aaff"):tint({ color = "#ffaa00", opacity = 0.75, emissive = "#ffaa00", emissive_strength = 1.5 })
            local cx, cy, cz = cloned:get_pos()
            assert(cx == 2 and cy == 3 and cz == 4)
            local batch, berr = s:instances(g, {
                { pos = { 1, 0, 0 }, color = "#ff0000" },
                { pos = { 2, 0, 0 }, scale = 0.5, color = "#00ff00", emissive = "#00ff00", emissive_strength = 3.0 },
            })
            assert(batch ~= nil and berr == nil and #batch == 2)
            assert(cloned:remove() == true)
            assert(batch[1]:remove() == true and batch[2]:remove() == true)

            s:physics({ gravity = { 0, -9.81, 0 } })
            local floor_g = s:group({ pos = { 0, -0.5, 0 } })
            floor_g:body({ motion = "static", shape = "box", size = { 20, 1, 20 } })
            local ball_g = s:group({ pos = { 0, 3, 0 } })
            ball_g:body({ motion = "dynamic", shape = "sphere", radius = 0.5, restitution = 0.1 })
            for _ = 1, 90 do
                s:step(1 / 60)
            end
            local _, by, _ = ball_g:get_pos()
            assert(by < 1.5 and by > 0.3)
            ball_g:velocity(1, 2, 3)
            local vx, vy, vz = ball_g:get_velocity()
            assert(vx ~= nil and math.abs(vx - 1) < 0.01 and math.abs(vy - 2) < 0.01 and math.abs(vz - 3) < 0.01)
            ball_g:impulse(0, 1, 0)
            local hit = s:raycast({ 0, 5, 0 }, { 0, -1, 0 }, 10)
            assert(hit ~= nil and hit.node == ball_g and hit.distance > 0)
            ball_g:body(false)
            assert(ball_g:get_velocity() == nil)
            assert(ball_g:remove() == true and floor_g:remove() == true)

            local bad_ext_ok, bad_ext_err = s:add_async("model.obj", function() end)
            assert(bad_ext_ok == false and type(bad_ext_err) == "string")

            s:fps_limit(60)
            s:fps_limit(false)
            s:step(0.016)
            assert(s:pick(100, 100, 200, 200) == nil)
            assert(g:remove() == true)

            local win = ui.window({
                width = 400,
                height = 300,
                scene = s,
            }, function()
                return ui.viewport(s, { width = 200, height = 150, radius = 12 })
            end)
            assert(win ~= nil)

            win:scene(nil)
            win:delete()
            assert(s:destroy() == true)
            "##,
            "@test_scene",
        )
        .expect("luau scene script");

        drop(rt);
        host.shutdown();
    }

    #[test]
    fn luau_scene_add_async_dispatches_callback_via_pump() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let state = rt.lua.create_table().expect("state table");
        state.set("done", false).expect("set done");
        rt.lua.globals().set("test_state", state).expect("set test_state");

        rt.load_and_run_buffer(
            r##"
            local scene = require("@hati/scene")
            local s = scene.new()
            test_state.scene = s
            local ok, err = s:add_async("nonexistent_async_model.glb", { pos = { 1, 2, 3 } }, function(node, load_err)
                test_state.done = true
                test_state.node = node
                test_state.err = load_err
            end)
            assert(ok == true and err == nil)
            "##,
            "@test_scene_async",
        )
        .expect("luau async script");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut done = false;
        while std::time::Instant::now() < deadline {
            rt.pump();
            let tbl: Table = rt.lua.globals().get("test_state").expect("test_state");
            done = tbl.get::<bool>("done").unwrap_or(false);
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(done, "async load callback did not fire");
        let tbl: Table = rt.lua.globals().get("test_state").expect("test_state");
        let async_err: Option<String> = tbl.get("err").expect("err");
        assert!(async_err.is_some());

        drop(rt);
        host.shutdown();
    }

    #[test]
    fn ray_sphere_hit_returns_nearest_positive_distance() {
        let hit = world::ray_sphere_hit(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
        assert!(hit.is_some());
        assert!((hit.unwrap() - 4.0).abs() < 1e-4);

        let miss = world::ray_sphere_hit(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
        assert!(miss.is_none());
    }

    #[test]
    fn step_schedule_holds_60fps_on_100hz_and_144hz_vblanks() {
        for refresh_hz in [100.0_f64, 144.0_f64, 165.0_f64] {
            let mut next_s = 0.0_f64;
            let mut steps = 0_u32;
            let ticks = (refresh_hz * 2.0) as u32;
            for i in 1..=ticks {
                let now_s = f64::from(i) / refresh_hz;
                if step_due(next_s, now_s) {
                    advance_step_schedule(&mut next_s, now_s, 1.0 / 60.0);
                    steps += 1;
                }
            }
            let avg_fps = f64::from(steps) / 2.0;
            assert!((avg_fps - 60.0).abs() <= 1.0, "refresh={refresh_hz} avg_fps={avg_fps}");
        }
    }
}


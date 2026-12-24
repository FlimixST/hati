use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::Vec3;
use mani::anim::{BlendOptions, GltfRig, MorphState, Skeleton, VmdBoneClip, VmdMorphClip};
use mani::audio::{AudioClock, AudioEngine, EngineConfig};
use mani::core::asset::{
    AlphaMode, AssetData, Bounds, Material, ShadingModel, Submesh, TextureColorSpace, TextureData,
    TextureSource, Vertex,
};
use mani::core::surface::AlphaMode as SurfaceAlphaMode;
use mani::core::transform::Transform;
use mani::formats::{gltf as mani_gltf, mmd as mani_mmd, pmx as rmmd_pmx, vmd as rmmd_vmd};
use mani::gpu::{Device, RenderTarget};
use mani::physics::{MmdPhysicsOptions, MmdPhysicsWorld};
use mani::render3d::Renderer;
use mani::scene::camera::Projection;
use mani::scene::world::{Light, LightId, LightKind, ModelId, NodeId, ToneMapper, World};
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::gpu::{Compositor, CompositorError};
use crate::runtime::vm;

static NEXT_RT_GEN: AtomicU64 = AtomicU64::new(100);
const MIN_BACKDROP_STEP_SECONDS: f64 = 1.0 / 180.0;

fn next_rt_generation() -> u64 {
    NEXT_RT_GEN.fetch_add(1, Ordering::Relaxed)
}

struct CachedStaticModel {
    model_id: ModelId,
    bounds: Bounds,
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
}

impl Default for SceneGpu {
    fn default() -> Self {
        Self::new()
    }
}

struct OrbitState {
    target: Vec3,
    distance: f32,
    yaw_deg: f32,
    pitch_deg: f32,
}

impl Default for OrbitState {
    fn default() -> Self {
        Self {
            target: Vec3::new(0.0, 1.0, 0.0),
            distance: 3.2,
            yaw_deg: 0.0,
            pitch_deg: 7.0,
        }
    }
}

struct GltfAnimState {
    rig: GltfRig,
    clip: Option<usize>,
    time: f32,
    looping: bool,
    speed: f32,
    prev_clip: Option<usize>,
    prev_time: f32,
    prev_looping: bool,
    fade_elapsed: f32,
    fade_duration: f32,
}

struct MmdAnimState {
    skeleton: Skeleton,
    morphs: MorphState,
    base_materials: Vec<Material>,
    work_materials: Vec<Material>,
    physics: Option<MmdPhysicsWorld>,
    bone_clip: Option<VmdBoneClip>,
    morph_clip: Option<VmdMorphClip>,
    manual_morphs: HashMap<String, f32>,
    time: f32,
    looping: bool,
    speed: f32,
    playing: bool,
    morphs_dirty: bool,
    physics_needs_reset: bool,
    last_eval_t: f32,
}

enum NodeAnim {
    None,
    Gltf(Box<GltfAnimState>),
    Mmd(Box<MmdAnimState>),
}

struct SceneNode {
    world_node: NodeId,
    model_id: ModelId,
    owns_model: bool,
    bounds: Bounds,
    euler_deg: [f32; 3],
    anim: NodeAnim,
    material: Option<Material>,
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

struct VmdCameraTrack {
    frames: Vec<rmmd_vmd::CameraFrame>,
    duration_seconds: f32,
    time: f32,
    looping: bool,
    speed: f32,
}

struct SceneInstance {
    world: World,
    msaa_samples: u8,
    shadows_enabled: bool,
    sky_dirty: bool,
    env_hdr: Option<String>,
    env_dirty: bool,
    orbit: OrbitState,
    camera_vmd: Option<VmdCameraTrack>,
    music: Option<AudioClock>,
    fps: f32,
    fps_window_s: f32,
    fps_frames: u32,
    paused: bool,
    last_render_frame: u64,
    last_auto_step_s: f64,
    revision: u64,
    nodes: HashMap<u32, SceneNode>,
    lights: HashMap<u32, LightId>,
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
            orbit: OrbitState::default(),
            camera_vmd: None,
            music: None,
            fps: 0.0,
            fps_window_s: 0.0,
            fps_frames: 0,
            paused: false,
            last_render_frame: 0,
            last_auto_step_s: 0.0,
            revision: 1,
            nodes: HashMap::new(),
            lights: HashMap::new(),
            viewports: Vec::new(),
            backdrop_rt: None,
        }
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
    scenes: HashMap<u32, SceneInstance>,
    next_scene_id: u32,
    next_node_id: u32,
    next_light_id: u32,
}

impl Drop for SceneManager {
    fn drop(&mut self) {
        let mut gpu = self.gpu.borrow_mut();
        for scene in self.scenes.values() {
            for node in scene.nodes.values() {
                if node.owns_model {
                    gpu.unload_model(node.model_id);
                }
            }
        }
    }
}

impl SceneManager {
    pub fn new(
        compositor: Rc<RefCell<Compositor>>,
        gpu: Rc<RefCell<SceneGpu>>,
        base_dir: Rc<RefCell<String>>,
    ) -> Self {
        Self {
            compositor,
            gpu,
            base_dir,
            audio: None,
            scenes: HashMap::new(),
            next_scene_id: 1,
            next_node_id: 1,
            next_light_id: 1,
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
                None,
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

        let due_for_step = rt_changed
            || scene.last_auto_step_s == 0.0
            || (now_s - scene.last_auto_step_s) >= MIN_BACKDROP_STEP_SECONDS;
        if (scene.last_render_frame != frame_id && due_for_step) || rt_changed {
            let dt = if scene.last_auto_step_s > 0.0 {
                (now_s - scene.last_auto_step_s).clamp(0.0, 0.05) as f32
            } else {
                0.0
            };
            scene.last_auto_step_s = now_s;
            if !scene.paused {
                step_scene(scene, Some((dev, renderer)), dt);
            }
            renderer.shadows_enabled = scene.shadows_enabled;
            let rt = scene.backdrop_rt.as_ref().unwrap();
            renderer.render_offscreen(dev, rt, &mut scene.world, None, alpha_mode);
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
        bind!("fps", lua_fps);
        bind!("set_sun", lua_set_sun);
        bind!("set_sky", lua_set_sky);
        bind!("set_env", lua_set_env);
        bind!("set_post", lua_set_post);
        bind!("set_shadows", lua_set_shadows);
        bind!("set_msaa", lua_set_msaa);
        bind!("add_model", lua_add_model);
        bind!("add_primitive", lua_add_primitive);
        bind!("node_set", lua_node_set);
        bind!("node_play", lua_node_play);
        bind!("node_stop", lua_node_stop);
        bind!("node_clips", lua_node_clips);
        bind!("node_morph", lua_node_morph);
        bind!("node_remove", lua_node_remove);
        bind!("add_light", lua_add_light);
        bind!("light_set", lua_light_set);
        bind!("light_remove", lua_light_remove);
        bind!("step", lua_step);
        bind!("pick", lua_pick);

        Ok(tbl)
    }
}

fn sync_scene_env(renderer: &mut Renderer, dev: &Device, scene: &mut SceneInstance) -> Result<(), String> {
    if scene.env_dirty {
        scene.env_dirty = false;
        if let Some(path) = scene.env_hdr.as_deref() {
            renderer
                .set_environment_hdr(dev, Path::new(path))
                .map_err(|e| e.to_string())?;
        } else if scene.world.sky.enabled {
            renderer.bake_procedural_sky_ibl(dev, &scene.world.sky);
        }
    } else if scene.sky_dirty {
        scene.sky_dirty = false;
        if scene.world.sky.enabled && scene.env_hdr.is_none() {
            renderer.bake_procedural_sky_ibl(dev, &scene.world.sky);
        }
    }
    Ok(())
}

fn ok_bool(v: bool) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Boolean(v)]))
}

fn arg_u32(args: &[Value], idx: usize) -> Option<u32> {
    match args.get(idx)? {
        Value::Integer(i) if *i >= 0 => u32::try_from(*i).ok(),
        Value::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Some(*n as u32),
        _ => None,
    }
}

fn arg_f32(args: &[Value], idx: usize) -> Option<f32> {
    match args.get(idx)? {
        Value::Number(n) if n.is_finite() => Some(*n as f32),
        Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

fn arg_str(args: &[Value], idx: usize) -> Option<String> {
    match args.get(idx)? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn arg_bool(args: &[Value], idx: usize) -> Option<bool> {
    match args.get(idx)? {
        Value::Boolean(b) => Some(*b),
        _ => None,
    }
}

fn arg_table(args: &[Value], idx: usize) -> Option<&Table> {
    match args.get(idx)? {
        Value::Table(t) => Some(t),
        _ => None,
    }
}

fn tbl_f32(tbl: &Table, key: &str) -> Option<f32> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Number(n) if n.is_finite() => Some(n as f32),
        Value::Integer(i) => Some(i as f32),
        _ => None,
    }
}

fn tbl_bool(tbl: &Table, key: &str) -> Option<bool> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Boolean(b) => Some(b),
        _ => None,
    }
}

fn tbl_str(tbl: &Table, key: &str) -> Option<String> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn tbl_vec3(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let Value::Table(v) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let mut out = [0.0f32; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = match v.raw_get::<Value>(i + 1).ok()? {
            Value::Number(n) if n.is_finite() => n as f32,
            Value::Integer(n) => n as f32,
            _ => return None,
        };
    }
    Some(out)
}

fn tbl_rgb(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let raw = tbl_vec3(tbl, key)?;
    // Accept either 0..255 (matching @hati/ui color) or 0..1 normalized floats.
    if raw[0] > 1.0 || raw[1] > 1.0 || raw[2] > 1.0 {
        Some([
            (raw[0] / 255.0).clamp(0.0, 1.0),
            (raw[1] / 255.0).clamp(0.0, 1.0),
            (raw[2] / 255.0).clamp(0.0, 1.0),
        ])
    } else {
        Some([
            raw[0].clamp(0.0, 1.0),
            raw[1].clamp(0.0, 1.0),
            raw[2].clamp(0.0, 1.0),
        ])
    }
}

fn tbl_scale(tbl: &Table, key: &str) -> Option<Vec3> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Number(n) if n.is_finite() => Some(Vec3::splat(n as f32)),
        Value::Integer(i) => Some(Vec3::splat(i as f32)),
        Value::Table(_) => tbl_vec3(tbl, key).map(Vec3::from_array),
        _ => None,
    }
}

fn lua_create(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    let id = mgr.next_scene_id;
    mgr.next_scene_id = mgr.next_scene_id.wrapping_add(1).max(1);
    mgr.scenes.insert(id, SceneInstance::new());
    Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)]))
}

fn lua_destroy(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.remove(&scene_id) else {
        return ok_bool(false);
    };
    let mut gpu = mgr.gpu.borrow_mut();
    for node in scene.nodes.values() {
        if node.owns_model {
            gpu.unload_model(node.model_id);
        }
    }
    ok_bool(true)
}

fn lua_set_bg(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let r = arg_f32(&args, 1).unwrap_or(0.0);
    let g = arg_f32(&args, 2).unwrap_or(0.0);
    let b = arg_f32(&args, 3).unwrap_or(0.0);
    let a = arg_f32(&args, 4).unwrap_or(255.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    scene.world.clear_color = [
        (r / 255.0).clamp(0.0, 1.0),
        (g / 255.0).clamp(0.0, 1.0),
        (b / 255.0).clamp(0.0, 1.0),
        (a / 255.0).clamp(0.0, 1.0),
    ];
    scene.bump();
    ok_bool(true)
}

fn lua_set_camera(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected camera table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    if let Ok(Value::Table(orbit_tbl)) = opts.raw_get::<Value>("orbit") {
        if let Some(t) = tbl_vec3(&orbit_tbl, "target") {
            scene.orbit.target = Vec3::from_array(t);
        }
        if let Some(d) = tbl_f32(&orbit_tbl, "distance") {
            scene.orbit.distance = d.max(0.05);
        }
        if let Some(y) = tbl_f32(&orbit_tbl, "yaw") {
            scene.orbit.yaw_deg = y;
        }
        if let Some(p) = tbl_f32(&orbit_tbl, "pitch") {
            scene.orbit.pitch_deg = p.clamp(-85.0, 85.0);
        }
        scene.world.camera.set_orbit(
            scene.orbit.target,
            scene.orbit.distance,
            scene.orbit.yaw_deg.to_radians(),
            scene.orbit.pitch_deg.to_radians(),
        );
    } else {
        if let Some(p) = tbl_vec3(opts, "pos") {
            scene.world.camera.position = Vec3::from_array(p);
        }
        if let Some(t) = tbl_vec3(opts, "target") {
            scene.world.camera.target = Vec3::from_array(t);
        }
        if let Some(u) = tbl_vec3(opts, "up") {
            scene.world.camera.up = Vec3::from_array(u).normalize_or(Vec3::Y);
        }
    }

    if let Some(ortho_h) = tbl_f32(opts, "ortho") {
        let (near, far) = match scene.world.camera.projection {
            Projection::Perspective { near, far, .. } | Projection::Orthographic { near, far, .. } => {
                (near, far)
            }
        };
        scene.world.camera.projection = Projection::Orthographic {
            half_height: ortho_h.max(0.01),
            near: tbl_f32(opts, "near").unwrap_or(near),
            far: tbl_f32(opts, "far").unwrap_or(far),
        };
    } else if tbl_f32(opts, "fov").is_some()
        || tbl_f32(opts, "near").is_some()
        || tbl_f32(opts, "far").is_some()
    {
        let (cur_fov, cur_near, cur_far) = match scene.world.camera.projection {
            Projection::Perspective {
                fov_y_rad,
                near,
                far,
            } => (fov_y_rad, near, far),
            Projection::Orthographic { near, far, .. } => (45.0_f32.to_radians(), near, far),
        };
        let fov = tbl_f32(opts, "fov")
            .map(|deg| deg.clamp(5.0, 150.0).to_radians())
            .unwrap_or(cur_fov);
        let near = tbl_f32(opts, "near").unwrap_or(cur_near).max(0.001);
        let far = tbl_f32(opts, "far").unwrap_or(cur_far).max(near + 0.1);
        scene.world.camera.projection = Projection::Perspective {
            fov_y_rad: fov,
            near,
            far,
        };
    }

    scene.bump();
    ok_bool(true)
}

fn lua_set_camera_vmd(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let path_opt = arg_str(&args, 1);
    let opts = arg_table(&args, 2);
    let looping = opts.and_then(|t| tbl_bool(t, "loop")).unwrap_or(true);
    let speed = opts.and_then(|t| tbl_f32(t, "speed")).unwrap_or(1.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(raw_path) = path_opt else {
        if let Some(scene) = mgr.scenes.get_mut(&scene_id) {
            scene.camera_vmd = None;
            scene.bump();
        }
        return ok_bool(true);
    };

    let resolved = mgr.resolve_path(&raw_path);
    let bytes = match std::fs::read(&resolved) {
        Ok(b) => b,
        Err(err) => return vm::nil_err(lua, format!("failed to read camera vmd: {err}")),
    };
    let motion = match rmmd_vmd::parse(&bytes) {
        Ok(m) => m,
        Err(err) => return vm::nil_err(lua, format!("camera vmd parse failed: {err}")),
    };
    if motion.camera_frames.is_empty() {
        return vm::nil_err(lua, "vmd file has no camera frames");
    }

    let duration_seconds = motion.duration_seconds();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if let Some(sample) = rmmd_vmd::sample_camera(&motion.camera_frames, 0.0) {
        apply_vmd_camera_sample(&mut scene.world, sample);
    }
    scene.camera_vmd = Some(VmdCameraTrack {
        frames: motion.camera_frames,
        duration_seconds,
        time: 0.0,
        looping,
        speed,
    });
    scene.bump();
    ok_bool(true)
}

fn apply_vmd_camera_sample(world: &mut World, sample: rmmd_vmd::CameraSample) {
    world.camera.position = Vec3::from_array(sample.position);
    world.camera.target = Vec3::from_array(sample.target);
    world.camera.up = Vec3::from_array(sample.up).normalize_or(Vec3::Y);
    let (near, far) = match world.camera.projection {
        Projection::Perspective { near, far, .. } | Projection::Orthographic { near, far, .. } => {
            (near, far)
        }
    };
    world.camera.projection = Projection::Perspective {
        fov_y_rad: sample.fov_y_rad,
        near,
        far,
    };
}

fn lua_set_music(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let path_opt = arg_str(&args, 1);
    let opts = arg_table(&args, 2);
    let looping = opts.and_then(|t| tbl_bool(t, "loop")).unwrap_or(true);
    let volume = opts.and_then(|t| tbl_f32(t, "volume")).unwrap_or(0.5).clamp(0.0, 2.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(raw_path) = path_opt else {
        if let Some(scene) = mgr.scenes.get_mut(&scene_id)
            && let Some(mut clock) = scene.music.take()
        {
            clock.unload();
        }
        return ok_bool(true);
    };

    if !mgr.scenes.contains_key(&scene_id) {
        return vm::nil_err(lua, "invalid scene");
    }
    let resolved = mgr.resolve_path(&raw_path);
    let engine = match mgr.ensure_audio() {
        Ok(e) => e,
        Err(err) => return vm::nil_err(lua, err),
    };
    let mut clock = AudioClock::new();
    if let Err(err) = clock.load(engine, &resolved, looping) {
        return vm::nil_err(lua, err.to_string());
    }
    clock.set_volume(volume);
    if let Err(err) = clock.play() {
        return vm::nil_err(lua, err.to_string());
    }
    if let Some(scene) = mgr.scenes.get_mut(&scene_id) {
        if let Some(mut prev) = scene.music.take() {
            prev.unload();
        }
        scene.music = Some(clock);
    }
    ok_bool(true)
}

fn lua_set_paused(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let paused = arg_bool(&args, 1).unwrap_or(false);
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    scene.paused = paused;
    ok_bool(true)
}

fn lua_fps(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let fps = arg_u32(&args, 0)
        .and_then(|id| mgr_rc.borrow().scenes.get(&id).map(|s| s.fps))
        .unwrap_or(0.0);
    Ok(MultiValue::from_vec(vec![Value::Number(f64::from(fps))]))
}

fn lua_set_sun(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected sun table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    if let Some(d) = tbl_vec3(opts, "dir") {
        let v = Vec3::from_array(d).normalize_or(Vec3::new(-0.4, -0.7, -0.6));
        scene.world.sun.direction = v.to_array();
    }
    if let Some(c) = tbl_rgb(opts, "color") {
        scene.world.sun.color = c;
    }
    if let Some(i) = tbl_f32(opts, "intensity") {
        scene.world.sun.intensity = i.max(0.0);
    }
    if let Some(a) = tbl_rgb(opts, "ambient") {
        scene.world.sun.ambient_color = a;
    }

    scene.bump();
    ok_bool(true)
}

fn lua_set_sky(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    if let Some(enabled) = arg_bool(&args, 1) {
        scene.world.sky.enabled = enabled;
        scene.sky_dirty = true;
    } else if let Some(opts) = arg_table(&args, 1) {
        scene.world.sky.enabled = tbl_bool(opts, "enabled").unwrap_or(true);
        if let Some(c) = tbl_rgb(opts, "zenith") {
            scene.world.sky.zenith_color = c;
        }
        if let Some(c) = tbl_rgb(opts, "horizon") {
            scene.world.sky.horizon_color = c;
        }
        if let Some(c) = tbl_rgb(opts, "ground") {
            scene.world.sky.ground_color = c;
        }
        if let Some(v) = tbl_f32(opts, "sun_disk") {
            scene.world.sky.sun_disk_size = v;
        }
        if let Some(v) = tbl_f32(opts, "ibl") {
            scene.world.sky.ibl_intensity = v.max(0.0);
        }
        scene.sky_dirty = true;
    } else {
        return vm::nil_err(lua, "expected boolean or sky table");
    }

    scene.bump();
    ok_bool(true)
}

fn lua_set_env(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let path_opt = arg_str(&args, 1);

    let mut mgr = mgr_rc.borrow_mut();
    let resolved = path_opt.map(|p| mgr.resolve_path(&p).to_string_lossy().into_owned());
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    scene.env_hdr = resolved;
    scene.env_dirty = true;
    scene.bump();
    ok_bool(true)
}

fn lua_set_post(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected post table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    let p = &mut scene.world.post;
    if let Some(t) = tbl_str(opts, "tone") {
        p.tone_mapper = match t.as_str() {
            "aces" => ToneMapper::Aces,
            "none" => ToneMapper::None,
            _ => ToneMapper::Agx,
        };
    }
    if let Some(v) = tbl_f32(opts, "bloom") {
        p.bloom_intensity = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "bloom_threshold") {
        p.bloom_threshold = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "exposure") {
        p.exposure = v.max(0.0);
    }
    if let Some(c) = tbl_rgb(opts, "tint") {
        p.tint = c;
    }
    if let Some(v) = tbl_f32(opts, "saturation") {
        p.saturation = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "contrast") {
        p.contrast = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "vignette") {
        p.vignette_strength = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "vignette_softness") {
        p.vignette_softness = v.max(0.01);
    }
    if let Some(v) = tbl_f32(opts, "dof") {
        p.dof_strength = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "dof_focus") {
        p.dof_focus = v.max(0.01);
    }
    if let Some(v) = tbl_f32(opts, "dof_range") {
        p.dof_range = v.max(0.01);
    }
    if let Some(v) = tbl_f32(opts, "ssao") {
        p.ssao_strength = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "ssao_radius") {
        p.ssao_radius = v.max(0.01);
    }
    if let Some(v) = tbl_f32(opts, "chromatic") {
        p.chromatic_aberration = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "glitch") {
        p.glitch = v.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "grain") {
        p.grain = v.max(0.0);
    }

    scene.bump();
    ok_bool(true)
}

fn lua_set_shadows(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let enabled = arg_bool(&args, 1).unwrap_or(true);
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    scene.shadows_enabled = enabled;
    scene.bump();
    ok_bool(true)
}

fn lua_set_msaa(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let samples = match arg_u32(&args, 1).unwrap_or(4) {
        1 => 1,
        _ => 4,
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    scene.msaa_samples = samples;
    scene.bump();
    ok_bool(true)
}

fn lua_add_model(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(raw_path) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected model path");
    };
    let opts = arg_table(&args, 2);
    let enable_physics = opts.and_then(|t| tbl_bool(t, "physics")).unwrap_or(false);

    let (resolved, msaa) = {
        let mgr = mgr_rc.borrow();
        let Some(scene) = mgr.scenes.get(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        (mgr.resolve_path(&raw_path), scene.msaa_samples)
    };
    let cache_key = resolved.to_string_lossy().into_owned();
    let ext = resolved
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let (model_id, owns_model, bounds, anim) = {
        let mgr = mgr_rc.borrow();
        let mut comp = mgr.compositor.borrow_mut();
        let dev = match comp.ensure_device() {
            Ok(d) => d,
            Err(err) => return vm::nil_err(lua, err.to_string()),
        };
        let mut gpu = mgr.gpu.borrow_mut();

        if ext == "pmx" {
            let bytes = match std::fs::read(&resolved) {
                Ok(b) => b,
                Err(err) => return vm::nil_err(lua, format!("failed to read {cache_key}: {err}")),
            };
            let pmx = match rmmd_pmx::parse(&bytes) {
                Ok(m) => m,
                Err(err) => return vm::nil_err(lua, format!("pmx parse failed: {err}")),
            };
            let res_dir = resolved
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let asset = mani_mmd::from_pmx(&pmx, &res_dir);
            let base_materials = asset.materials.clone();
            let work_materials = asset.materials.clone();
            let renderer = match gpu.ensure_renderer(dev, msaa) {
                Ok(r) => r,
                Err(err) => return vm::nil_err(lua, err),
            };
            let model_id = renderer.upload_model(dev, &asset);
            let bounds = renderer
                .models
                .get(model_id)
                .map(|m| m.bounds)
                .unwrap_or(Bounds {
                    min: [-0.5, 0.0, -0.5],
                    max: [0.5, 1.7, 0.5],
                });
            let mut skeleton = Skeleton::from_pmx(&pmx);
            let morphs = MorphState::from_pmx(&pmx);
            skeleton.update_before_physics();
            skeleton.update_after_physics();
            let physics = if enable_physics {
                Some(MmdPhysicsWorld::from_pmx(&pmx, MmdPhysicsOptions::default()))
            } else {
                None
            };
            renderer.update_bones(dev, model_id, &skeleton.skin_matrices);
            let mmd_state = MmdAnimState {
                skeleton,
                morphs,
                base_materials,
                work_materials,
                physics,
                bone_clip: None,
                morph_clip: None,
                manual_morphs: HashMap::new(),
                time: 0.0,
                looping: true,
                speed: 1.0,
                playing: false,
                morphs_dirty: false,
                physics_needs_reset: true,
                last_eval_t: 0.0,
            };
            (model_id, true, bounds, NodeAnim::Mmd(Box::new(mmd_state)))
        } else if ext == "glb" || ext == "gltf" {
            if let Some(cached) = gpu.static_models.get(&cache_key) {
                (cached.model_id, false, cached.bounds, NodeAnim::None)
            } else {
                let loaded = match mani_gltf::load_file(&resolved) {
                    Ok(l) => l,
                    Err(err) => return vm::nil_err(lua, err.to_string()),
                };
                let renderer = match gpu.ensure_renderer(dev, msaa) {
                    Ok(r) => r,
                    Err(err) => return vm::nil_err(lua, err),
                };
                let model_id = renderer.upload_model(dev, &loaded.asset);
                let bounds = renderer
                    .models
                    .get(model_id)
                    .map(|m| m.bounds)
                    .unwrap_or(Bounds {
                        min: [-0.5, -0.5, -0.5],
                        max: [0.5, 0.5, 0.5],
                    });
                if let Some(rig) = loaded.rig {
                    let state = GltfAnimState {
                        rig,
                        clip: None,
                        time: 0.0,
                        looping: true,
                        speed: 1.0,
                        prev_clip: None,
                        prev_time: 0.0,
                        prev_looping: true,
                        fade_elapsed: 0.0,
                        fade_duration: 0.0,
                    };
                    (model_id, true, bounds, NodeAnim::Gltf(Box::new(state)))
                } else {
                    gpu.static_models
                        .insert(cache_key, CachedStaticModel { model_id, bounds });
                    (model_id, false, bounds, NodeAnim::None)
                }
            }
        } else {
            return vm::nil_err(lua, format!("unsupported model format: .{ext}"));
        }
    };

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = mgr.next_node_id;
    mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        if owns_model {
            mgr.gpu.borrow_mut().unload_model(model_id);
        }
        return vm::nil_err(lua, "invalid scene");
    };

    let mut tf = Transform::IDENTITY;
    let mut euler_deg = [0.0f32; 3];
    if let Some(opts) = opts {
        if let Some(p) = tbl_vec3(opts, "pos") {
            tf.position = Vec3::from_array(p);
        }
        if let Some(r) = tbl_vec3(opts, "rot") {
            euler_deg = r;
            tf.set_euler(r[0].to_radians(), r[1].to_radians(), r[2].to_radians());
        }
        if let Some(s) = tbl_scale(opts, "scale") {
            tf.scale = s;
        }
    }

    let world_node = scene.world.spawn(model_id, tf);
    if let Some(opts) = opts {
        if let Some(vis) = tbl_bool(opts, "visible") {
            scene.world.set_visible(world_node, vis);
        }
        if let Ok(Value::Integer(pid)) = opts.raw_get::<Value>("parent")
            && let Some(parent_node) = scene.nodes.get(&(pid as u32))
        {
            scene.world.set_parent(world_node, parent_node.world_node);
        }
    }

    scene.nodes.insert(
        node_id,
        SceneNode {
            world_node,
            model_id,
            owns_model,
            bounds,
            euler_deg,
            anim,
            material: None,
        },
    );
    scene.bump();

    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

fn lua_add_primitive(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(kind) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected primitive kind");
    };
    let opts = arg_table(&args, 2);

    let (msaa, texture_path) = {
        let mgr = mgr_rc.borrow();
        let Some(scene) = mgr.scenes.get(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        let tex = opts
            .and_then(|t| t.raw_get::<Value>("texture").ok())
            .and_then(|v| match v {
                Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .map(|raw| mgr.resolve_path(&raw).to_string_lossy().into_owned());
        (scene.msaa_samples, tex)
    };

    let mut mat = Material {
        roughness: opts.and_then(|t| tbl_f32(t, "roughness")).unwrap_or(0.4).clamp(0.04, 1.0),
        metallic: opts.and_then(|t| tbl_f32(t, "metallic")).unwrap_or(0.0).clamp(0.0, 1.0),
        ..Default::default()
    };
    if texture_path.is_some() {
        mat.albedo_texture = Some(0);
    }
    if let Some(opts) = opts {
        if let Some(c) = tbl_rgb(opts, "color") {
            mat.base_color = [c[0], c[1], c[2], 1.0];
        }
        if let Some(e) = tbl_rgb(opts, "emissive") {
            let strength = tbl_f32(opts, "emissive_strength").unwrap_or(1.0).max(0.0);
            mat.emissive_color = [e[0] * strength, e[1] * strength, e[2] * strength];
        }
        if tbl_bool(opts, "unlit").unwrap_or(false) {
            mat.shading = ShadingModel::Unlit;
        }
        if tbl_bool(opts, "transparent").unwrap_or(false) {
            mat.alpha_mode = AlphaMode::Blend;
        }
        if let Some(cs) = tbl_bool(opts, "cast_shadow") {
            mat.cast_shadow = cs;
        }
    }

    let mut asset = match kind.as_str() {
        "box" => {
            let s = opts
                .and_then(|t| tbl_scale(t, "size"))
                .unwrap_or(Vec3::ONE);
            build_box_asset(s.x.max(0.001), s.y.max(0.001), s.z.max(0.001), mat)
        }
        "sphere" => {
            let r = opts
                .and_then(|t| tbl_f32(t, "radius"))
                .unwrap_or(0.5)
                .max(0.001);
            build_sphere_asset(r, 24, 16, mat)
        }
        "plane" => {
            let (w, d) = if let Some(opts) = opts {
                match opts.raw_get::<Value>("size").ok() {
                    Some(Value::Number(n)) if n.is_finite() => (n as f32, n as f32),
                    Some(Value::Integer(n)) => (n as f32, n as f32),
                    Some(Value::Table(sz)) => {
                        let a = match sz.raw_get::<Value>(1).ok() {
                            Some(Value::Number(n)) => n as f32,
                            Some(Value::Integer(n)) => n as f32,
                            _ => 10.0,
                        };
                        let b = match sz.raw_get::<Value>(2).ok() {
                            Some(Value::Number(n)) => n as f32,
                            Some(Value::Integer(n)) => n as f32,
                            _ => a,
                        };
                        (a, b)
                    }
                    _ => (10.0, 10.0),
                }
            } else {
                (10.0, 10.0)
            };
            build_plane_asset(w.max(0.001), d.max(0.001), mat)
        }
        _ => return vm::nil_err(lua, format!("unknown primitive: {kind}")),
    };
    if let Some(path) = texture_path {
        asset.textures.push(TextureSource {
            data: TextureData::FilePath(path),
            color_space: TextureColorSpace::Srgb,
        });
    }

    let bounds = asset.bounds;
    let saved_mat = asset.materials.first().cloned();
    let model_id = {
        let mgr = mgr_rc.borrow();
        let mut comp = mgr.compositor.borrow_mut();
        let dev = match comp.ensure_device() {
            Ok(d) => d,
            Err(err) => return vm::nil_err(lua, err.to_string()),
        };
        let mut gpu = mgr.gpu.borrow_mut();
        let renderer = match gpu.ensure_renderer(dev, msaa) {
            Ok(r) => r,
            Err(err) => return vm::nil_err(lua, err),
        };
        renderer.upload_model(dev, &asset)
    };

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = mgr.next_node_id;
    mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        mgr.gpu.borrow_mut().unload_model(model_id);
        return vm::nil_err(lua, "invalid scene");
    };

    let mut tf = Transform::IDENTITY;
    let mut euler_deg = [0.0f32; 3];
    if let Some(opts) = opts {
        if let Some(p) = tbl_vec3(opts, "pos") {
            tf.position = Vec3::from_array(p);
        }
        if let Some(r) = tbl_vec3(opts, "rot") {
            euler_deg = r;
            tf.set_euler(r[0].to_radians(), r[1].to_radians(), r[2].to_radians());
        }
        if let Some(s) = tbl_scale(opts, "scale") {
            tf.scale = s;
        }
    }

    let world_node = scene.world.spawn(model_id, tf);
    if let Some(opts) = opts {
        if let Some(vis) = tbl_bool(opts, "visible") {
            scene.world.set_visible(world_node, vis);
        }
        if let Ok(Value::Integer(pid)) = opts.raw_get::<Value>("parent")
            && let Some(parent_node) = scene.nodes.get(&(pid as u32))
        {
            scene.world.set_parent(world_node, parent_node.world_node);
        }
    }

    scene.nodes.insert(
        node_id,
        SceneNode {
            world_node,
            model_id,
            owns_model: true,
            bounds,
            euler_deg,
            anim: NodeAnim::None,
            material: saved_mat,
        },
    );
    scene.bump();

    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

fn build_box_asset(w: f32, h: f32, d: f32, mat: Material) -> AssetData {
    let (hx, hy, hz) = (w * 0.5, h * 0.5, d * 0.5);
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 0.0, 1.0], [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]]),
        ([0.0, 0.0, -1.0], [[hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz]]),
        ([1.0, 0.0, 0.0], [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]]),
        ([-1.0, 0.0, 0.0], [[-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz]]),
        ([0.0, 1.0, 0.0], [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]]),
        ([0.0, -1.0, 0.0], [[-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz]]),
    ];
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, corners) in faces {
        let base = vertices.len() as u32;
        for (i, pos) in corners.into_iter().enumerate() {
            vertices.push(Vertex {
                position: pos,
                normal,
                uv: uvs[i],
                ..Default::default()
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let bounds = AssetData::compute_bounds(&vertices);
    AssetData {
        name: "box".to_string(),
        submeshes: vec![Submesh {
            first_index: 0,
            index_count: indices.len() as u32,
            material_index: 0,
        }],
        vertices,
        indices,
        materials: vec![mat],
        bounds,
        ..Default::default()
    }
}

fn build_plane_asset(w: f32, d: f32, mut mat: Material) -> AssetData {
    mat.double_sided = true;
    let (hx, hz) = (w * 0.5, d * 0.5);
    let vertices = vec![
        Vertex { position: [-hx, 0.0, hz], normal: [0.0, 1.0, 0.0], uv: [0.0, 1.0], ..Default::default() },
        Vertex { position: [hx, 0.0, hz], normal: [0.0, 1.0, 0.0], uv: [1.0, 1.0], ..Default::default() },
        Vertex { position: [hx, 0.0, -hz], normal: [0.0, 1.0, 0.0], uv: [1.0, 0.0], ..Default::default() },
        Vertex { position: [-hx, 0.0, -hz], normal: [0.0, 1.0, 0.0], uv: [0.0, 0.0], ..Default::default() },
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    let bounds = AssetData::compute_bounds(&vertices);
    AssetData {
        name: "plane".to_string(),
        submeshes: vec![Submesh {
            first_index: 0,
            index_count: 6,
            material_index: 0,
        }],
        vertices,
        indices,
        materials: vec![mat],
        bounds,
        ..Default::default()
    }
}

fn build_sphere_asset(radius: f32, segs: u32, rings: u32, mat: Material) -> AssetData {
    let mut vertices = Vec::with_capacity(((rings + 1) * (segs + 1)) as usize);
    let mut indices = Vec::with_capacity((rings * segs * 6) as usize);
    for r in 0..=rings {
        let v = (r as f32) / (rings as f32);
        let theta = v * std::f32::consts::PI;
        let (st, ct) = theta.sin_cos();
        for s in 0..=segs {
            let u = (s as f32) / (segs as f32);
            let phi = u * std::f32::consts::TAU;
            let (sp, cp) = phi.sin_cos();
            let nx = st * cp;
            let ny = ct;
            let nz = st * sp;
            vertices.push(Vertex {
                position: [nx * radius, ny * radius, nz * radius],
                normal: [nx, ny, nz],
                uv: [u, v],
                ..Default::default()
            });
        }
    }
    let stride = segs + 1;
    for r in 0..rings {
        for s in 0..segs {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    let bounds = AssetData::compute_bounds(&vertices);
    AssetData {
        name: "sphere".to_string(),
        submeshes: vec![Submesh {
            first_index: 0,
            index_count: indices.len() as u32,
            material_index: 0,
        }],
        vertices,
        indices,
        materials: vec![mat],
        bounds,
        ..Default::default()
    }
}

fn lua_node_set(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let Some(opts) = arg_table(&args, 2) else {
        return vm::nil_err(lua, "expected node options");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    let parent_world = match opts.raw_get::<Value>("parent") {
        Ok(Value::Integer(pid)) if pid > 0 => scene.nodes.get(&(pid as u32)).map(|n| Some(n.world_node)),
        Ok(Value::Boolean(false)) | Ok(Value::Integer(0)) => Some(None),
        _ => None,
    };

    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let world_node = node.world_node;

    if let Some(wn) = scene.world.get_node(world_node) {
        let mut tf = wn.transform;
        let mut changed = false;
        if let Some(p) = tbl_vec3(opts, "pos") {
            tf.position = Vec3::from_array(p);
            changed = true;
        }
        if let Some(r) = tbl_vec3(opts, "rot") {
            node.euler_deg = r;
            tf.set_euler(r[0].to_radians(), r[1].to_radians(), r[2].to_radians());
            changed = true;
        }
        if let Some(s) = tbl_scale(opts, "scale") {
            tf.scale = s;
            changed = true;
        }
        if changed {
            scene.world.set_transform(world_node, tf);
        }
    }

    let mut mat_update: Option<(ModelId, Material, u8)> = None;
    if let Some(mat) = node.material.as_mut() {
        let mut mat_changed = false;
        if let Some(c) = tbl_rgb(opts, "color") {
            mat.base_color = [c[0], c[1], c[2], 1.0];
            mat_changed = true;
        }
        if let Some(e) = tbl_rgb(opts, "emissive") {
            let strength = tbl_f32(opts, "emissive_strength").unwrap_or(1.0).max(0.0);
            mat.emissive_color = [e[0] * strength, e[1] * strength, e[2] * strength];
            mat_changed = true;
        }
        if let Some(r) = tbl_f32(opts, "roughness") {
            mat.roughness = r.clamp(0.04, 1.0);
            mat_changed = true;
        }
        if let Some(m) = tbl_f32(opts, "metallic") {
            mat.metallic = m.clamp(0.0, 1.0);
            mat_changed = true;
        }
        if mat_changed {
            mat_update = Some((node.model_id, mat.clone(), scene.msaa_samples));
        }
    }

    if let Some(vis) = tbl_bool(opts, "visible") {
        scene.world.set_visible(world_node, vis);
    }
    if let Some(target_parent) = parent_world {
        scene
            .world
            .set_parent(world_node, target_parent.unwrap_or(NodeId::INVALID));
    }

    scene.bump();
    drop(mgr);

    if let Some((model_id, mat, msaa)) = mat_update {
        let mgr = mgr_rc.borrow();
        let mut comp = mgr.compositor.borrow_mut();
        if let Ok(dev) = comp.ensure_device() {
            let mut gpu = mgr.gpu.borrow_mut();
            if let Ok(renderer) = gpu.ensure_renderer(dev, msaa) {
                renderer.update_materials(dev, model_id, &[mat]);
            }
        }
    }
    ok_bool(true)
}

fn lua_node_play(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let clip_val = args.get(2).cloned().unwrap_or(Value::Nil);
    let opts = arg_table(&args, 3);
    let looping = opts.and_then(|t| tbl_bool(t, "loop")).unwrap_or(true);
    let speed = opts.and_then(|t| tbl_f32(t, "speed")).unwrap_or(1.0);
    let fade = opts.and_then(|t| tbl_f32(t, "fade")).unwrap_or(0.0).max(0.0);

    let resolved_vmd = match &clip_val {
        Value::String(s) => s
            .to_str()
            .ok()
            .map(|p| mgr_rc.borrow().resolve_path(&p)),
        _ => None,
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };

    match &mut node.anim {
        NodeAnim::Gltf(state) => {
            let idx = match &clip_val {
                Value::String(s) => {
                    let name = s.to_str().map(|s| s.to_string()).unwrap_or_default();
                    state.rig.find_clip(&name)
                }
                Value::Integer(i) if *i >= 1 => {
                    let i0 = (*i - 1) as usize;
                    if i0 < state.rig.clips.len() { Some(i0) } else { None }
                }
                Value::Number(n) if n.is_finite() && *n >= 1.0 => {
                    let i0 = (*n as usize) - 1;
                    if i0 < state.rig.clips.len() { Some(i0) } else { None }
                }
                Value::Nil => {
                    if !state.rig.clips.is_empty() { Some(0) } else { None }
                }
                _ => None,
            };
            let Some(next_idx) = idx else {
                return vm::nil_err(lua, "animation clip not found");
            };
            if fade > 0.0 && state.clip.is_some() {
                state.prev_clip = state.clip;
                state.prev_time = state.time;
                state.prev_looping = state.looping;
                state.fade_elapsed = 0.0;
                state.fade_duration = fade;
            } else {
                state.prev_clip = None;
                state.fade_duration = 0.0;
            }
            state.clip = Some(next_idx);
            state.time = 0.0;
            state.looping = looping;
            state.speed = speed;
        }
        NodeAnim::Mmd(state) => {
            let Some(vmd_path) = resolved_vmd else {
                return vm::nil_err(lua, "expected vmd file path");
            };
            let bytes = match std::fs::read(&vmd_path) {
                Ok(b) => b,
                Err(err) => return vm::nil_err(lua, format!("failed to read vmd: {err}")),
            };
            let motion = match rmmd_vmd::parse(&bytes) {
                Ok(m) => m,
                Err(err) => return vm::nil_err(lua, format!("vmd parse failed: {err}")),
            };
            let motions = [motion];
            state.bone_clip = Some(VmdBoneClip::from_motions(&state.skeleton, &motions));
            state.morph_clip = Some(VmdMorphClip::from_motions(&state.morphs, &motions));
            state.time = 0.0;
            state.looping = looping;
            state.speed = speed;
            state.playing = true;
            state.physics_needs_reset = true;
            state.last_eval_t = 0.0;
        }
        NodeAnim::None => {
            return vm::nil_err(lua, "model has no animation rig");
        }
    }

    scene.bump();
    ok_bool(true)
}

fn lua_node_stop(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    match &mut node.anim {
        NodeAnim::Gltf(s) => {
            s.clip = None;
            s.prev_clip = None;
        }
        NodeAnim::Mmd(s) => {
            s.playing = false;
        }
        NodeAnim::None => {}
    }
    scene.bump();
    ok_bool(true)
}

fn lua_node_clips(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let mgr = mgr_rc.borrow();
    let out = lua.create_table()?;
    if let Some(scene) = mgr.scenes.get(&scene_id)
        && let Some(node) = scene.nodes.get(&node_id)
        && let NodeAnim::Gltf(state) = &node.anim
    {
        for (i, clip) in state.rig.clips.iter().enumerate() {
            out.raw_set(i + 1, clip.name.as_str())?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

fn lua_node_morph(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let Some(name) = arg_str(&args, 2) else {
        return vm::nil_err(lua, "expected morph name");
    };
    let weight = arg_f32(&args, 3).unwrap_or(0.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };

    if let NodeAnim::Mmd(state) = &mut node.anim {
        if state.morphs.find_morph(&name).is_none() {
            return ok_bool(false);
        }
        if weight.abs() < 1e-6 {
            state.manual_morphs.remove(&name);
        } else {
            state.manual_morphs.insert(name, weight);
        }
        state.morphs_dirty = true;
        scene.bump();
        return ok_bool(true);
    }
    ok_bool(false)
}

fn lua_node_remove(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return ok_bool(false);
    };
    let Some(node) = scene.nodes.remove(&node_id) else {
        return ok_bool(false);
    };
    scene.world.despawn(node.world_node);
    scene.bump();
    if node.owns_model {
        mgr.gpu.borrow_mut().unload_model(node.model_id);
    }
    ok_bool(true)
}

fn lua_add_light(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let opts = arg_table(&args, 1);

    let mut light = Light::default();
    if let Some(opts) = opts {
        apply_light_opts(&mut light, opts);
    }

    let mut mgr = mgr_rc.borrow_mut();
    let light_handle = mgr.next_light_id;
    mgr.next_light_id = mgr.next_light_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(light_id) = scene.world.add_light(light) else {
        return vm::nil_err(lua, "max scene lights reached");
    };
    scene.lights.insert(light_handle, light_id);
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(light_handle as i32)]))
}

fn lua_light_set(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(light_handle) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid light");
    };
    let Some(opts) = arg_table(&args, 2) else {
        return vm::nil_err(lua, "expected light options");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(&light_id) = scene.lights.get(&light_handle) else {
        return vm::nil_err(lua, "invalid light");
    };
    let Some(light) = scene.world.get_light_mut(light_id) else {
        return vm::nil_err(lua, "invalid light");
    };
    apply_light_opts(light, opts);
    scene.bump();
    ok_bool(true)
}

fn lua_light_remove(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(light_handle) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid light");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return ok_bool(false);
    };
    let Some(light_id) = scene.lights.remove(&light_handle) else {
        return ok_bool(false);
    };
    scene.world.remove_light(light_id);
    scene.bump();
    ok_bool(true)
}

fn apply_light_opts(light: &mut Light, opts: &Table) {
    if let Some(kind) = tbl_str(opts, "kind") {
        light.kind = if kind == "spot" {
            LightKind::Spot
        } else {
            LightKind::Point
        };
    }
    if let Some(p) = tbl_vec3(opts, "pos") {
        light.position = p;
    }
    if let Some(c) = tbl_rgb(opts, "color") {
        light.color = c;
    }
    if let Some(i) = tbl_f32(opts, "intensity") {
        light.intensity = i.max(0.0);
    }
    if let Some(r) = tbl_f32(opts, "range") {
        light.range = r.max(0.01);
    }
    if let Some(d) = tbl_vec3(opts, "dir") {
        light.direction = Vec3::from_array(d).normalize_or(Vec3::NEG_Y).to_array();
    }
    if let Some(deg) = tbl_f32(opts, "inner") {
        light.inner_cone_rad = deg.clamp(0.0, 89.0).to_radians();
    }
    if let Some(deg) = tbl_f32(opts, "outer") {
        light.outer_cone_rad = deg.clamp(0.0, 89.5).to_radians();
    }
    if let Some(vis) = tbl_bool(opts, "visible") {
        light.visible = vis;
    }
}

fn lua_step(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let dt = arg_f32(&args, 1).unwrap_or(1.0 / 60.0).clamp(0.0, 0.1);

    let mut mgr = mgr_rc.borrow_mut();
    let compositor_rc = Rc::clone(&mgr.compositor);
    let gpu_rc = Rc::clone(&mgr.gpu);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    let comp = compositor_rc.borrow();
    let mut gpu = gpu_rc.borrow_mut();
    let gpu_pair = match (comp.device(), gpu.renderer.as_mut()) {
        (Some(dev), Some(renderer)) => Some((dev, renderer)),
        _ => None,
    };
    step_scene(scene, gpu_pair, dt);
    ok_bool(true)
}

fn step_scene(scene: &mut SceneInstance, gpu_pair: Option<(&Device, &mut Renderer)>, dt: f32) {
    scene.world.post.time_seconds += dt;
    if dt > 0.0 {
        scene.fps_window_s += dt;
        scene.fps_frames += 1;
        if scene.fps_window_s >= 0.5 {
            scene.fps = (scene.fps_frames as f32) / scene.fps_window_s;
            scene.fps_window_s = 0.0;
            scene.fps_frames = 0;
        }
    }

    let synced_time = scene
        .music
        .as_ref()
        .and_then(|c| c.position_seconds());

    let mut any_gpu_updates = false;
    if let Some(cam_vmd) = scene.camera_vmd.as_mut() {
        let eval_t = if let Some(st) = synced_time {
            st
        } else {
            cam_vmd.time += dt * cam_vmd.speed;
            if cam_vmd.duration_seconds > 0.0 {
                if cam_vmd.looping {
                    cam_vmd.time.rem_euclid(cam_vmd.duration_seconds)
                } else {
                    cam_vmd.time.min(cam_vmd.duration_seconds)
                }
            } else {
                cam_vmd.time
            }
        };
        if let Some(sample) = rmmd_vmd::sample_camera(&cam_vmd.frames, eval_t) {
            apply_vmd_camera_sample(&mut scene.world, sample);
            any_gpu_updates = true;
        }
    }

    scene.world.update_transforms();

    if let Some((dev, renderer)) = gpu_pair {
        for node in scene.nodes.values_mut() {
            let world_mat = scene
                .world
                .get_node(node.world_node)
                .map(|n| n.world_matrix);
            match &mut node.anim {
                NodeAnim::Gltf(state) => {
                    let Some(clip_idx) = state.clip else {
                        continue;
                    };
                    state.time += dt * state.speed;
                    if let Some(prev_idx) = state.prev_clip {
                        state.prev_time += dt * state.speed;
                        state.fade_elapsed += dt;
                        let w = if state.fade_duration > 0.0 {
                            (state.fade_elapsed / state.fade_duration).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        state.rig.evaluate_blended(BlendOptions {
                            clip_a: prev_idx,
                            time_a_seconds: state.prev_time,
                            clip_b: clip_idx,
                            time_b_seconds: state.time,
                            blend_weight: w,
                            loop_a: state.prev_looping,
                            loop_b: state.looping,
                        });
                        if w >= 1.0 {
                            state.prev_clip = None;
                        }
                    } else {
                        state.rig.evaluate(clip_idx, state.time, state.looping);
                    }
                    let mats = state.rig.skin_matrices_raw();
                    renderer.update_bones(dev, node.model_id, &mats);
                    any_gpu_updates = true;
                }
                NodeAnim::Mmd(state) => {
                    if !state.playing && state.physics.is_none() && !state.morphs_dirty {
                        continue;
                    }
                    let has_bones = state
                        .bone_clip
                        .as_ref()
                        .is_some_and(|c| !c.tracks.is_empty());
                    let has_morphs = state
                        .morph_clip
                        .as_ref()
                        .is_some_and(|c| !c.tracks.is_empty())
                        || !state.manual_morphs.is_empty()
                        || state.morphs_dirty;
                    if !has_bones && !has_morphs && state.physics.is_none() {
                        continue;
                    }
                    state.morphs_dirty = false;
                    state.skeleton.reset_pose();
                    state.morphs.clear_weights();

                    if state.playing {
                        let dur = state
                            .bone_clip
                            .as_ref()
                            .map(|c| c.duration_seconds)
                            .unwrap_or(0.0);
                        let eval_t = if let Some(st) = synced_time {
                            if dur > 0.0 && state.looping {
                                st.rem_euclid(dur)
                            } else {
                                st
                            }
                        } else {
                            state.time += dt * state.speed;
                            if dur > 0.0 {
                                if state.looping {
                                    state.time.rem_euclid(dur)
                                } else {
                                    state.time.min(dur)
                                }
                            } else {
                                state.time
                            }
                        };
                        if eval_t + 0.5 < state.last_eval_t {
                            state.physics_needs_reset = true;
                        }
                        state.last_eval_t = eval_t;
                        if let Some(clip) = state.bone_clip.as_ref() {
                            state.skeleton.apply_vmd(clip, eval_t);
                        }
                        if let Some(mclip) = state.morph_clip.as_ref() {
                            state.morphs.apply_vmd(mclip, eval_t);
                        }
                    }

                    for (name, &w) in &state.manual_morphs {
                        state.morphs.set_weight_by_name(name, w);
                    }
                    state.morphs.apply_bone_morphs(&mut state.skeleton);
                    state.skeleton.update_before_physics();
                    if let Some(pw) = state.physics.as_mut() {
                        if state.physics_needs_reset {
                            pw.reset_pose_with_root(&state.skeleton, world_mat);
                            state.physics_needs_reset = false;
                        } else {
                            pw.step_with_model_root(&mut state.skeleton, dt, world_mat);
                        }
                    }
                    state.skeleton.update_after_physics();
                    renderer.update_bones(dev, node.model_id, &state.skeleton.skin_matrices);

                    if let Some(weights) = state.morphs.sync_vertex_weights() {
                        renderer.update_morph_weights(dev, node.model_id, weights);
                    }
                    if state
                        .morphs
                        .apply_material_morphs(&state.base_materials, &mut state.work_materials)
                    {
                        renderer.update_materials(dev, node.model_id, &state.work_materials);
                    }
                    any_gpu_updates = true;
                }
                NodeAnim::None => {}
            }
        }
    }

    if any_gpu_updates || scene.world.post.glitch > 0.0 || scene.world.post.grain > 0.0 {
        scene.bump();
    }
}

fn lua_pick(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(x), Some(y), Some(w), Some(h)) = (
        arg_u32(&args, 0),
        arg_f32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
    ) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    scene.world.update_transforms();

    let Some(ray) = scene.world.camera.screen_ray(x, y, w, h) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };

    let mut best_id: Option<u32> = None;
    let mut best_t = f32::INFINITY;

    for (&node_id, node) in &scene.nodes {
        let Some(wn) = scene.world.get_node(node.world_node) else {
            continue;
        };
        if !wn.world_visible {
            continue;
        }
        let local_center = Vec3::from_array(node.bounds.center());
        let local_extents = (Vec3::from_array(node.bounds.max) - Vec3::from_array(node.bounds.min)) * 0.5;
        let local_radius = local_extents.length().max(0.05);

        let world_center = wn.world_matrix.transform_point3(local_center);
        let sx = wn.world_matrix.x_axis.truncate().length();
        let sy = wn.world_matrix.y_axis.truncate().length();
        let sz = wn.world_matrix.z_axis.truncate().length();
        let world_radius = local_radius * sx.max(sy).max(sz);

        if let Some(t) = ray_sphere_hit(ray.origin, ray.direction, world_center, world_radius)
            && t < best_t
        {
            best_t = t;
            best_id = Some(node_id);
        }
    }

    match best_id {
        Some(id) => Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)])),
        None => Ok(MultiValue::from_vec(vec![Value::Nil])),
    }
}

fn ray_sphere_hit(origin: Vec3, dir: Vec3, center: Vec3, radius: f32) -> Option<f32> {
    let oc = origin - center;
    let b = oc.dot(dir);
    let c = oc.dot(oc) - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = disc.sqrt();
    let t0 = -b - sqrt_d;
    if t0 >= 0.0 {
        return Some(t0);
    }
    let t1 = -b + sqrt_d;
    if t1 >= 0.0 { Some(t1) } else { None }
}

#[cfg(test)]
mod tests {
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

            s:step(0.016)
            assert(s:pick(100, 100, 200, 200) == nil)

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
    fn ray_sphere_hit_returns_nearest_positive_distance() {
        let hit = ray_sphere_hit(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
        assert!(hit.is_some());
        assert!((hit.unwrap() - 4.0).abs() < 1e-4);

        let miss = ray_sphere_hit(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
        assert!(miss.is_none());
    }
}


use std::cell::RefCell;
use std::rc::Rc;

use glam::Vec3;
use mani::audio::AudioClock;
use mani::scene::world::{Light, LightKind, ToneMapper};
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::runtime::vm;

use super::anim::step_scene;
use super::lua_args::*;
use super::{SceneInstance, SceneManager};

pub(super) fn lua_create(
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

pub(super) fn lua_destroy(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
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
    mgr.loader.cancel_scene(scene_id, lua);
    scene.release_gpu(&mut mgr.gpu.borrow_mut());
    ok_bool(true)
}

pub(super) fn lua_set_bg(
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

pub(super) fn lua_set_music(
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
    let volume = opts
        .and_then(|t| tbl_f32(t, "volume"))
        .unwrap_or(0.5)
        .clamp(0.0, 2.0);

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

pub(super) fn lua_set_paused(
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

pub(super) fn lua_set_fps_limit(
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
    scene.fps_limit = match args.get(1) {
        Some(Value::Boolean(false)) | Some(Value::Nil) => None,
        _ => arg_f32(&args, 1)
            .filter(|&v| v > 0.0)
            .map(|v| v.clamp(1.0, 240.0)),
    };
    scene.next_auto_step_s = 0.0;
    ok_bool(true)
}

pub(super) fn lua_fps(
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

pub(super) fn lua_set_sun(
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

pub(super) fn lua_set_sky(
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

pub(super) fn lua_set_env(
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

pub(super) fn lua_set_post(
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

    let shader = opts.raw_get::<Value>("shader")?;
    if let Value::Integer(id) = shader
        && !scene.post_shaders.contains(&(id as u32))
    {
        return vm::nil_err(lua, "post shader does not belong to this scene");
    }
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
    if let Some(params) = tbl_custom_params(opts, "params") {
        p.custom_params = params;
    }
    match shader {
        Value::Integer(id) => p.custom_shader = Some(id as u32),
        Value::Boolean(false) => p.custom_shader = None,
        _ => {}
    }

    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_set_fog(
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
        scene.world.fog.enabled = enabled;
    } else if let Some(opts) = arg_table(&args, 1) {
        scene.world.fog.enabled = tbl_bool(opts, "enabled").unwrap_or(true);
        if let Some(c) = tbl_rgb(opts, "color") {
            scene.world.fog.color = c;
        }
        if let Some(s) = tbl_f32(opts, "start") {
            scene.world.fog.start = s.max(0.0);
        }
        if let Some(e) = tbl_f32(opts, "end_dist").or_else(|| tbl_f32(opts, "end")) {
            scene.world.fog.end = e.max(scene.world.fog.start + 0.01);
        }
        if let Some(d) = tbl_f32(opts, "density") {
            scene.world.fog.density = d.max(0.0);
        }
        if let Some(m) = tbl_str(opts, "mode") {
            scene.world.fog.exponential = m == "exp" || m == "exp2";
        }
    } else {
        return vm::nil_err(lua, "expected boolean or fog table");
    }
    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_set_shadows(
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

pub(super) fn lua_set_msaa(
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

pub(super) fn lua_add_light(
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
    Ok(MultiValue::from_vec(vec![Value::Integer(
        light_handle as i32,
    )]))
}

pub(super) fn lua_light_set(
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

pub(super) fn lua_light_remove(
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

pub(super) fn lua_step(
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

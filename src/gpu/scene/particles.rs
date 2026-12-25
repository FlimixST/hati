use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mani::scene::particles::{EmitterConfig, ParticlePool, ParticleShape, ParticleSystemId};
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::runtime::vm;

use super::SceneManager;
use super::lua_args::*;

const PARTICLES_CAPACITY_MAX: u32 = 100_000;
const PARTICLES_RATE_MAX: f32 = 100_000.0;
const PARTICLES_SYSTEMS_MAX: usize = 256;

struct ParticleEntry {
    id: ParticleSystemId,
    rate: f32,
    accumulator: f32,
    emitter: EmitterConfig,
}

pub(super) struct ParticleStore {
    pool: ParticlePool,
    handles: HashMap<u32, ParticleEntry>,
    next_id: u32,
}

impl ParticleStore {
    pub(super) fn new() -> Self {
        Self {
            pool: ParticlePool::new(),
            handles: HashMap::new(),
            next_id: 1,
        }
    }

    pub(super) fn pool(&self) -> &ParticlePool {
        &self.pool
    }

    pub(super) fn len(&self) -> usize {
        self.handles.len()
    }

    pub(super) fn is_active(&self) -> bool {
        self.handles.values().any(|entry| entry.rate > 0.0)
            || self.pool.iter().any(|(_, system)| system.count() > 0)
    }

    pub(super) fn step(&mut self, dt: f32) -> bool {
        if self.handles.is_empty() {
            return false;
        }
        for entry in self.handles.values_mut() {
            if entry.rate > 0.0
                && let Some(sys) = self.pool.get_mut(entry.id)
            {
                sys.emit_rate(dt, entry.rate, &mut entry.accumulator, entry.emitter);
            }
        }
        let had_particles = self.pool.iter().any(|(_, s)| s.count() > 0);
        self.pool.step_all(dt);
        had_particles || self.pool.iter().any(|(_, s)| s.count() > 0)
    }

    fn create(
        &mut self,
        capacity: u32,
        seed: Option<u64>,
        additive: bool,
        visible: bool,
        rate: f32,
        emitter: EmitterConfig,
    ) -> u32 {
        let handle = next_u32_id(&mut self.next_id);
        let seed = seed.unwrap_or(u64::from(handle) * 2654435761);
        let id = self.pool.create(capacity, seed, additive);
        if let Some(sys) = self.pool.get_mut(id) {
            sys.visible = visible;
        }
        self.handles.insert(
            handle,
            ParticleEntry {
                id,
                rate,
                accumulator: 0.0,
                emitter,
            },
        );
        handle
    }

    fn burst(&mut self, handle: u32, count: u32, opts: Option<&Table>) -> bool {
        let Some(entry) = self.handles.get(&handle) else {
            return false;
        };
        let mut cfg = entry.emitter;
        if let Some(opts) = opts {
            apply_emitter_opts(&mut cfg, opts);
        }
        if let Some(sys) = self.pool.get_mut(entry.id) {
            sys.burst(count.min(PARTICLES_CAPACITY_MAX), cfg);
        }
        true
    }

    fn update(&mut self, handle: u32, opts: &Table) -> bool {
        let Some(entry) = self.handles.get_mut(&handle) else {
            return false;
        };
        if let Some(r) = tbl_f32(opts, "rate") {
            entry.rate = r.clamp(0.0, PARTICLES_RATE_MAX);
        }
        apply_emitter_opts(&mut entry.emitter, opts);
        if let Some(sys) = self.pool.get_mut(entry.id) {
            if let Some(v) = tbl_bool(opts, "visible") {
                sys.visible = v;
            }
            if let Some(a) = tbl_bool(opts, "additive") {
                sys.additive = a;
            }
        }
        true
    }

    fn clear(&mut self, handle: u32) -> bool {
        let Some(entry) = self.handles.get(&handle) else {
            return false;
        };
        if let Some(sys) = self.pool.get_mut(entry.id) {
            sys.clear();
        }
        true
    }

    fn count(&self, handle: u32) -> u32 {
        self.handles
            .get(&handle)
            .and_then(|e| self.pool.get(e.id))
            .map(|sys| sys.count())
            .unwrap_or(0)
    }

    fn remove(&mut self, handle: u32) -> bool {
        let Some(entry) = self.handles.remove(&handle) else {
            return false;
        };
        self.pool.destroy(entry.id);
        true
    }
}

fn apply_emitter_opts(cfg: &mut EmitterConfig, opts: &Table) {
    if let Some(p) = tbl_vec3(opts, "pos") {
        cfg.position = p;
    }
    if let Some(s) = tbl_vec3(opts, "spread") {
        cfg.spread = s;
    } else if let Some(s) = tbl_f32(opts, "spread") {
        cfg.spread = [s, s, s];
    }
    if let Some(v) = tbl_vec3(opts, "vel_min") {
        cfg.velocity_min = v;
    }
    if let Some(v) = tbl_vec3(opts, "vel_max") {
        cfg.velocity_max = v;
    }
    for i in 0..3 {
        if cfg.velocity_max[i] < cfg.velocity_min[i] {
            cfg.velocity_max[i] = cfg.velocity_min[i];
        }
    }
    if let Some(g) = tbl_vec3(opts, "gravity") {
        cfg.gravity = g;
    }
    if let Some(d) = tbl_f32(opts, "drag") {
        cfg.drag = d.max(0.0);
    }
    if let Some(v) = tbl_f32(opts, "size_start") {
        cfg.size_start = v.max(0.001);
    }
    if let Some(v) = tbl_f32(opts, "size_end") {
        cfg.size_end = v.max(0.0);
    }
    if let Some(c) = tbl_rgba(opts, "color_start") {
        cfg.color_start = c;
    }
    if let Some(c) = tbl_rgba(opts, "color_end") {
        cfg.color_end = c;
    }
    if let Some(v) = tbl_f32(opts, "life_min") {
        cfg.life_min = v.max(0.01);
    }
    if let Some(v) = tbl_f32(opts, "life_max") {
        cfg.life_max = v.max(0.01);
    }
    if cfg.life_max < cfg.life_min {
        cfg.life_max = cfg.life_min;
    }
    if let Some(shape) = tbl_str(opts, "shape") {
        cfg.shape = match shape.as_str() {
            "star" => ParticleShape::Star,
            "petal" => ParticleShape::Petal,
            "ring" => ParticleShape::Ring,
            "smoke" => ParticleShape::Smoke,
            _ => ParticleShape::Circle,
        };
    }
    if let Some(v) = tbl_f32(opts, "rot_min") {
        cfg.rotation_min = v.to_radians();
    }
    if let Some(v) = tbl_f32(opts, "rot_max") {
        cfg.rotation_max = v.to_radians();
    }
    if cfg.rotation_max < cfg.rotation_min {
        cfg.rotation_max = cfg.rotation_min;
    }
    if let Some(v) = tbl_f32(opts, "spin_min") {
        cfg.spin_min = v.to_radians();
    }
    if let Some(v) = tbl_f32(opts, "spin_max") {
        cfg.spin_max = v.to_radians();
    }
    if cfg.spin_max < cfg.spin_min {
        cfg.spin_max = cfg.spin_min;
    }
}

pub(super) fn lua_add_particles(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let opts = arg_table(&args, 1);

    let capacity = opts
        .and_then(|t| tbl_f32(t, "capacity"))
        .map(|v| v.clamp(1.0, PARTICLES_CAPACITY_MAX as f32) as u32)
        .unwrap_or(1024);
    let additive = opts.and_then(|t| tbl_bool(t, "additive")).unwrap_or(true);
    let visible = opts.and_then(|t| tbl_bool(t, "visible")).unwrap_or(true);
    let rate = opts
        .and_then(|t| tbl_f32(t, "rate"))
        .unwrap_or(0.0)
        .clamp(0.0, PARTICLES_RATE_MAX);
    let mut emitter = EmitterConfig::default();
    if let Some(opts) = opts {
        apply_emitter_opts(&mut emitter, opts);
    }

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if scene.particles.len() >= PARTICLES_SYSTEMS_MAX {
        return vm::nil_err(lua, "max particle systems reached");
    }
    let seed = opts
        .and_then(|t| tbl_num(t, "seed"))
        .filter(|&v| v >= 0.0)
        .map(|v| v as u64);
    let handle = scene
        .particles
        .create(capacity, seed, additive, visible, rate, emitter);
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(handle as i32)]))
}

pub(super) fn lua_particles_burst(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(handle), Some(count)) =
        (arg_u32(&args, 0), arg_u32(&args, 1), arg_u32(&args, 2))
    else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let opts = arg_table(&args, 3);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if !scene.particles.burst(handle, count, opts) {
        return vm::nil_err(lua, "invalid particles");
    }
    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_particles_set(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(handle), Some(opts)) =
        (arg_u32(&args, 0), arg_u32(&args, 1), arg_table(&args, 2))
    else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if !scene.particles.update(handle, opts) {
        return vm::nil_err(lua, "invalid particles");
    }
    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_particles_clear(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(handle)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if !scene.particles.clear(handle) {
        return vm::nil_err(lua, "invalid particles");
    }
    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_particles_count(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(handle)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::from_vec(vec![Value::Integer(0)]));
    };
    let mgr = mgr_rc.borrow();
    let count = mgr
        .scenes
        .get(&scene_id)
        .map(|s| s.particles.count(handle))
        .unwrap_or(0);
    Ok(MultiValue::from_vec(vec![Value::Integer(count as i32)]))
}

pub(super) fn lua_particles_remove(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(handle)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return ok_bool(false);
    };
    if !scene.particles.remove(handle) {
        return ok_bool(false);
    }
    scene.bump();
    ok_bool(true)
}

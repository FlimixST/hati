use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use glam::{EulerRot, Vec3};
use mani::core::asset::Bounds;
use mani::core::transform::Transform;
use mani::physics::{
    ALL_GROUPS, Axis, BodyDesc, BodyId, DEFAULT_GROUP, MotionType, RayHit, ShapeDesc, WorldPhysics,
};
use mani::scene::world::World;
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::runtime::vm;

use super::SceneManager;
use super::lua_args::*;
use super::nodes::SceneNode;

const DEFAULT_GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

struct BodyEntry {
    body_id: BodyId,
    motion: MotionType,
}

pub(super) struct PhysicsStore {
    world: Option<WorldPhysics>,
    enabled: bool,
    bodies: HashMap<u32, BodyEntry>,
}

impl PhysicsStore {
    pub(super) fn new() -> Self {
        Self {
            world: None,
            enabled: true,
            bodies: HashMap::new(),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.enabled && self.bodies.values().any(|body| body.motion == MotionType::Dynamic)
    }

    fn ensure_world(&mut self) -> &mut WorldPhysics {
        self.world
            .get_or_insert_with(|| WorldPhysics::new(DEFAULT_GRAVITY))
    }

    pub(super) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(super) fn set_gravity(&mut self, gravity: Vec3) {
        self.ensure_world().set_gravity(gravity);
    }

    pub(super) fn attach_body(&mut self, node_id: u32, desc: BodyDesc) {
        let motion = desc.motion;
        let prev = self.bodies.remove(&node_id);
        let world = self.ensure_world();
        if let Some(prev) = prev {
            world.remove_body(prev.body_id);
        }
        let body_id = world.add_body(desc);
        self.bodies.insert(node_id, BodyEntry { body_id, motion });
    }

    pub(super) fn remove_body(&mut self, node_id: u32) -> bool {
        let Some(entry) = self.bodies.remove(&node_id) else {
            return false;
        };
        if let Some(world) = self.world.as_mut() {
            world.remove_body(entry.body_id);
        }
        true
    }

    pub(super) fn sync_node_transform(&mut self, node_id: u32, tf: Transform) {
        let Some(entry) = self.bodies.get(&node_id) else {
            return;
        };
        if let Some(world) = self.world.as_mut() {
            world.set_transform(entry.body_id, tf);
        }
    }

    pub(super) fn step(
        &mut self,
        scene_world: &mut World,
        nodes: &mut HashMap<u32, SceneNode>,
        dt: f32,
    ) -> bool {
        if !self.enabled || self.bodies.is_empty() || dt <= 0.0 {
            return false;
        }
        let Some(phys) = self.world.as_mut() else {
            return false;
        };

        for (&node_id, entry) in &self.bodies {
            if entry.motion == MotionType::Kinematic
                && let Some(node) = nodes.get(&node_id)
                && let Some(wn) = scene_world.get_node(node.world_node)
            {
                phys.set_transform(entry.body_id, wn.transform);
            }
        }

        phys.step(dt);

        let mut moved = false;
        for (&node_id, entry) in &self.bodies {
            if entry.motion != MotionType::Dynamic {
                continue;
            }
            let Some(phys_tf) = phys.transform(entry.body_id) else {
                continue;
            };
            let Some(node) = nodes.get_mut(&node_id) else {
                continue;
            };
            let Some(wn) = scene_world.get_node(node.world_node) else {
                continue;
            };
            let mut next_tf = wn.transform;
            if (next_tf.position - phys_tf.position).length_squared() > 1e-8
                || next_tf.rotation.dot(phys_tf.rotation).abs() < 0.999999
            {
                next_tf.position = phys_tf.position;
                next_tf.rotation = phys_tf.rotation;
                let (yaw, pitch, roll) = phys_tf.rotation.to_euler(EulerRot::YXZ);
                node.euler_deg = [pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees()];
                scene_world.set_transform(node.world_node, next_tf);
                moved = true;
            }
        }
        moved
    }

    pub(super) fn apply_impulse(&mut self, node_id: u32, impulse: Vec3) -> bool {
        let Some(entry) = self.bodies.get(&node_id) else {
            return false;
        };
        self.world
            .as_mut()
            .is_some_and(|w| w.apply_impulse(entry.body_id, impulse))
    }

    pub(super) fn set_velocity(&mut self, node_id: u32, vel: Vec3) -> bool {
        let Some(entry) = self.bodies.get(&node_id) else {
            return false;
        };
        self.world
            .as_mut()
            .is_some_and(|w| w.set_linear_velocity(entry.body_id, vel))
    }

    pub(super) fn velocity(&self, node_id: u32) -> Option<Vec3> {
        let entry = self.bodies.get(&node_id)?;
        self.world.as_ref()?.linear_velocity(entry.body_id)
    }

    pub(super) fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        mask: u16,
    ) -> Option<RayHit> {
        self.world
            .as_ref()?
            .raycast(origin, direction, max_distance, mask)
    }
}

fn parse_axis(s: Option<String>) -> Axis {
    match s.as_deref() {
        Some("x") | Some("X") => Axis::X,
        Some("z") | Some("Z") => Axis::Z,
        _ => Axis::Y,
    }
}

fn parse_shape(opts: Option<&Table>, bounds: Bounds, scale: Vec3) -> ShapeDesc {
    let half_from_bounds = [
        ((bounds.max[0] - bounds.min[0]).abs() * 0.5 * scale.x.abs()).max(0.05),
        ((bounds.max[1] - bounds.min[1]).abs() * 0.5 * scale.y.abs()).max(0.05),
        ((bounds.max[2] - bounds.min[2]).abs() * 0.5 * scale.z.abs()).max(0.05),
    ];

    let shape_name = opts
        .and_then(|t| tbl_str(t, "shape"))
        .unwrap_or_else(|| "box".to_string());

    match shape_name.as_str() {
        "sphere" => {
            let radius = opts
                .and_then(|t| tbl_f32(t, "radius"))
                .unwrap_or_else(|| half_from_bounds[0].max(half_from_bounds[1]).max(half_from_bounds[2]));
            ShapeDesc::Sphere { radius }
        }
        "capsule" => {
            let axis = parse_axis(opts.and_then(|t| tbl_str(t, "axis")));
            let radius = opts
                .and_then(|t| tbl_f32(t, "radius"))
                .unwrap_or_else(|| half_from_bounds[0].max(half_from_bounds[2]));
            let height = opts
                .and_then(|t| tbl_f32(t, "height"))
                .unwrap_or_else(|| (half_from_bounds[1] * 2.0 - radius * 2.0).max(0.1));
            ShapeDesc::Capsule {
                radius,
                height,
                axis,
            }
        }
        "cylinder" => {
            let axis = parse_axis(opts.and_then(|t| tbl_str(t, "axis")));
            let half_extents = if let Some(he) = opts.and_then(|t| tbl_vec3(t, "half_extents")) {
                he
            } else if let Some(r) = opts.and_then(|t| tbl_f32(t, "radius")) {
                let hh = opts
                    .and_then(|t| tbl_f32(t, "height"))
                    .map(|h| h * 0.5)
                    .unwrap_or(half_from_bounds[1]);
                [r, hh, r]
            } else {
                half_from_bounds
            };
            ShapeDesc::Cylinder { half_extents, axis }
        }
        _ => {
            let half_extents = if let Some(he) = opts.and_then(|t| tbl_vec3(t, "half_extents")) {
                he
            } else if let Some(sz) = opts.and_then(|t| tbl_scale(t, "size")) {
                [sz.x * 0.5, sz.y * 0.5, sz.z * 0.5]
            } else {
                half_from_bounds
            };
            ShapeDesc::Box { half_extents }
        }
    }
}

pub(super) fn lua_set_physics(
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
        scene.physics.set_enabled(enabled);
        if enabled {
            scene.physics.ensure_world();
        }
    } else if let Some(opts) = arg_table(&args, 1) {
        if let Some(enabled) = tbl_bool(opts, "enabled") {
            scene.physics.set_enabled(enabled);
        } else {
            scene.physics.set_enabled(true);
        }
        if let Some(g) = tbl_vec3(opts, "gravity") {
            scene.physics.set_gravity(Vec3::from_array(g));
        } else {
            scene.physics.ensure_world();
        }
    } else {
        scene.physics.set_enabled(true);
        scene.physics.ensure_world();
    }
    ok_bool(true)
}

pub(super) fn lua_node_body(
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
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };

    if matches!(args.get(2), Some(Value::Boolean(false)) | Some(Value::Nil)) {
        scene.physics.remove_body(node_id);
        return ok_bool(true);
    }

    let opts = arg_table(&args, 2);
    let tf = scene
        .world
        .get_node(node.world_node)
        .map(|wn| wn.transform)
        .unwrap_or(Transform::IDENTITY);

    let shape = parse_shape(opts, node.bounds, tf.scale);
    let motion = match opts.and_then(|t| tbl_str(t, "motion")).as_deref() {
        Some("static") => MotionType::Static,
        Some("kinematic") => MotionType::Kinematic,
        _ => MotionType::Dynamic,
    };

    let mut desc = BodyDesc {
        user_id: node_id as i32,
        shape,
        transform: tf,
        motion,
        collision_group: DEFAULT_GROUP,
        collision_mask: ALL_GROUPS,
        ..Default::default()
    };

    if let Some(opts) = opts {
        if let Some(m) = tbl_f32(opts, "mass") {
            desc.mass = m;
        }
        if let Some(f) = tbl_f32(opts, "friction") {
            desc.friction = f.max(0.0);
        }
        if let Some(r) = tbl_f32(opts, "restitution") {
            desc.restitution = r.max(0.0);
        }
        if let Some(d) = tbl_f32(opts, "linear_damping") {
            desc.linear_damping = d.max(0.0);
        }
        if let Some(d) = tbl_f32(opts, "angular_damping") {
            desc.angular_damping = d.max(0.0);
        }
        if let Some(lt) = tbl_bool(opts, "lock_tilt") {
            desc.lock_tilt = lt;
        }
        if let Some(g) = tbl_f32(opts, "group") {
            desc.collision_group = (g as u32).min(u32::from(u16::MAX)) as u16;
        }
        if let Some(m) = tbl_f32(opts, "mask") {
            desc.collision_mask = (m as u32).min(u32::from(u16::MAX)) as u16;
        }
    }

    scene.physics.attach_body(node_id, desc);
    ok_bool(true)
}

pub(super) fn lua_node_impulse(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id), Some(x), Some(y), Some(z)) = (
        arg_u32(&args, 0),
        arg_u32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
    ) else {
        return vm::nil_err(lua, "expected scene, node, x, y, z");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let applied = scene.physics.apply_impulse(node_id, Vec3::new(x, y, z));
    ok_bool(applied)
}

pub(super) fn lua_node_velocity(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id), Some(x), Some(y), Some(z)) = (
        arg_u32(&args, 0),
        arg_u32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
    ) else {
        return vm::nil_err(lua, "expected scene, node, x, y, z");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let updated = scene.physics.set_velocity(node_id, Vec3::new(x, y, z));
    ok_bool(updated)
}

pub(super) fn lua_node_get_velocity(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let mgr = mgr_rc.borrow();
    let Some(scene) = mgr.scenes.get(&scene_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let Some(v) = scene.physics.velocity(node_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(v.x)),
        Value::Number(f64::from(v.y)),
        Value::Number(f64::from(v.z)),
    ]))
}

pub(super) fn lua_raycast(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(ox), Some(oy), Some(oz), Some(dx), Some(dy), Some(dz)) = (
        arg_u32(&args, 0),
        arg_f32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
        arg_f32(&args, 5),
        arg_f32(&args, 6),
    ) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let max_dist = arg_f32(&args, 7).unwrap_or(1000.0).max(0.001);
    let mask = arg_u32(&args, 8)
        .map(|m| m.min(u32::from(u16::MAX)) as u16)
        .unwrap_or(ALL_GROUPS);

    let mgr = mgr_rc.borrow();
    let Some(scene) = mgr.scenes.get(&scene_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let Some(hit) = scene
        .physics
        .raycast(Vec3::new(ox, oy, oz), Vec3::new(dx, dy, dz), max_dist, mask)
    else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };

    let tbl = lua.create_table()?;
    if hit.user_id > 0 {
        tbl.set("node_id", hit.user_id)?;
    }
    let pt = lua.create_table()?;
    pt.set(1, f64::from(hit.point.x))?;
    pt.set(2, f64::from(hit.point.y))?;
    pt.set(3, f64::from(hit.point.z))?;
    tbl.set("point", pt)?;

    let norm = lua.create_table()?;
    norm.set(1, f64::from(hit.normal.x))?;
    norm.set(2, f64::from(hit.normal.y))?;
    norm.set(3, f64::from(hit.normal.z))?;
    tbl.set("normal", norm)?;

    tbl.set("distance", f64::from(hit.fraction * max_dist))?;
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

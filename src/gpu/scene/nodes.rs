use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use glam::Vec3;
use mani::core::asset::{Bounds, Material};
use mani::core::transform::Transform;
use mani::scene::world::{ModelId, NodeId};
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::anim::NodeAnim;
use super::lua_args::*;
use super::{CachedStaticModel, SceneManager};

const INSTANCES_BATCH_MAX: usize = 65_536;
const HIERARCHY_DEPTH_MAX: usize = 256;

fn would_create_cycle(world: &mani::scene::world::World, child: NodeId, parent: NodeId) -> bool {
    let mut cursor = parent;
    for _ in 0..HIERARCHY_DEPTH_MAX {
        if !cursor.is_valid() {
            return false;
        }
        if cursor == child {
            return true;
        }
        let Some(node) = world.get_node(cursor) else {
            return false;
        };
        cursor = node.parent;
    }
    true
}

#[derive(Clone)]
pub(super) struct NodeMaterial {
    pub(super) mat: Material,
    pub(super) emissive_rgb: [f32; 3],
    pub(super) emissive_strength: f32,
    pub(super) custom_shader: Option<u32>,
}

impl NodeMaterial {
    pub(super) fn from_material(mat: Material) -> Self {
        let e = mat.emissive_color;
        let peak = e[0].max(e[1]).max(e[2]);
        let (emissive_rgb, emissive_strength) = if peak > 1.0 {
            ([e[0] / peak, e[1] / peak, e[2] / peak], peak)
        } else {
            (e, 1.0)
        };
        Self {
            mat,
            emissive_rgb,
            emissive_strength,
            custom_shader: None,
        }
    }
}

pub(super) struct NodeTransform {
    transform: Transform,
    euler_deg: [f32; 3],
    visible: Option<bool>,
    parent: Option<u32>,
}

impl NodeTransform {
    pub(super) fn from_opts(opts: Option<&mlua::Table>) -> Self {
        let mut transform = Transform::IDENTITY;
        let euler_deg = opts.and_then(|t| tbl_vec3(t, "rot")).unwrap_or_default();
        if let Some(opts) = opts {
            if let Some(p) = tbl_vec3(opts, "pos") {
                transform.position = Vec3::from_array(p);
            }
            let [x, y, z] = euler_deg.map(f32::to_radians);
            transform.set_euler(x, y, z);
            transform.scale = tbl_scale(opts, "scale").unwrap_or(Vec3::ONE);
        }
        Self {
            transform,
            euler_deg,
            visible: opts.and_then(|t| tbl_bool(t, "visible")),
            parent: opts.and_then(|t| tbl_u32(t, "parent")).filter(|&id| id > 0),
        }
    }

    pub(super) fn spawn(
        self,
        scene: &mut super::SceneInstance,
        model_id: ModelId,
    ) -> (NodeId, [f32; 3]) {
        let id = scene.world.spawn(model_id, self.transform);
        if let Some(visible) = self.visible {
            scene.world.set_visible(id, visible);
        }
        if let Some(parent) = self.parent.and_then(|id| scene.nodes.get(&id)) {
            scene.world.set_parent(id, parent.world_node);
        }
        (id, self.euler_deg)
    }
}

pub(super) struct SceneNode {
    pub(super) world_node: NodeId,
    pub(super) model_id: ModelId,
    pub(super) cached: Option<Arc<CachedStaticModel>>,
    pub(super) bounds: Bounds,
    pub(super) euler_deg: [f32; 3],
    pub(super) inst_emissive_rgb: [f32; 3],
    pub(super) inst_emissive_strength: f32,
    pub(super) anim: NodeAnim,
    pub(super) materials: Rc<Vec<NodeMaterial>>,
}

impl SceneNode {
    pub(super) fn new(
        world_node: NodeId,
        model_id: ModelId,
        cached: Option<Arc<CachedStaticModel>>,
        bounds: Bounds,
        euler_deg: [f32; 3],
        anim: NodeAnim,
        materials: Rc<Vec<NodeMaterial>>,
    ) -> Self {
        Self {
            world_node,
            model_id,
            cached,
            bounds,
            euler_deg,
            inst_emissive_rgb: [0.0; 3],
            inst_emissive_strength: 1.0,
            anim,
            materials,
        }
    }
}

pub(super) fn lua_node_set(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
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

    let Some(child_world_node) = scene.nodes.get(&node_id).map(|n| n.world_node) else {
        return vm::nil_err(lua, "invalid node");
    };

    let parent_world = match opts.raw_get::<Value>("parent") {
        Ok(Value::Boolean(false)) => Some(None),
        Ok(v) => match value_u32(&v).filter(|&pid| pid > 0) {
            Some(pid) if pid == node_id => {
                return vm::nil_err(lua, "cannot parent node to itself");
            }
            Some(pid) => match scene.nodes.get(&pid) {
                Some(parent_node) => {
                    if would_create_cycle(&scene.world, child_world_node, parent_node.world_node) {
                        return vm::nil_err(lua, "parenting would create a cycle");
                    }
                    Some(Some(parent_node.world_node))
                }
                None => None,
            },
            None => None,
        },
        Err(_) => None,
    };

    let shared_model = scene
        .nodes
        .get(&node_id)
        .is_some_and(|n| scene.is_shared_model(n));

    let pos = tbl_vec3(opts, "pos").map(Vec3::from_array);
    let rot = tbl_vec3(opts, "rot");
    let scale = tbl_scale(opts, "scale");
    let Some(world_node) = scene
        .update_transform(node_id, pos, rot, scale)
        .map(|n| n.world_node)
    else {
        return vm::nil_err(lua, "invalid node");
    };

    let mut mat_update: Option<(ModelId, Vec<Material>, Option<bool>, u8)> = None;
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    if shared_model {
        apply_instance_material_opts(&mut scene.world, node, opts);
    } else if !node.materials.is_empty() {
        let mut any_changed = false;
        let mut blend_override = None;
        for nm in Rc::make_mut(&mut node.materials) {
            let (changed, blend) = apply_material_opts(nm, opts);
            any_changed |= changed;
            if blend.is_some() {
                blend_override = blend;
            }
        }
        if any_changed {
            let mats: Vec<Material> = node.materials.iter().map(|nm| nm.mat.clone()).collect();
            node.anim.sync_materials(&mats);
            mat_update = Some((node.model_id, mats, blend_override, scene.msaa_samples));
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

    if let Some((model_id, mats, blend_override, msaa)) = mat_update
        && model_id.is_valid()
        && let Err(err) = mgr_rc.borrow().with_renderer(msaa, |dev, renderer| {
            renderer.update_materials(dev, model_id, &mats);
            if let Some(blend) = blend_override {
                for i in 0..mats.len() {
                    renderer.set_material_blend(model_id, i, blend);
                }
            }
        })
    {
        return vm::nil_err(lua, err);
    }
    ok_bool(true)
}

impl super::SceneInstance {
    fn update_transform(
        &mut self,
        id: u32,
        pos: Option<Vec3>,
        rot: Option<[f32; 3]>,
        scale: Option<Vec3>,
    ) -> Option<&mut SceneNode> {
        let node = self.nodes.get_mut(&id)?;
        if pos.is_none() && rot.is_none() && scale.is_none() {
            return Some(node);
        }
        let Some(world_node) = self.world.get_node(node.world_node) else {
            return Some(node);
        };
        let mut tf = world_node.transform;
        if let Some(pos) = pos {
            tf.position = pos;
        }
        if let Some(r) = rot {
            node.euler_deg = r;
            tf.set_euler(r[0].to_radians(), r[1].to_radians(), r[2].to_radians());
        }
        if let Some(scale) = scale {
            tf.scale = scale;
        }
        self.world.set_transform(node.world_node, tf);
        self.physics.sync_node_transform(id, tf);
        Some(node)
    }
}

fn set_node_xyz(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
    uniform_default: bool,
    apply: impl FnOnce(&mut super::SceneInstance, u32, [f32; 3]) -> bool,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(id), Some(x)) =
        (arg_u32(&args, 0), arg_u32(&args, 1), arg_f32(&args, 2))
    else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let (y, z) = match (arg_f32(&args, 3), arg_f32(&args, 4)) {
        (Some(y), Some(z)) => (y, z),
        (y, z) if uniform_default => (y.unwrap_or(x), z.or(y).unwrap_or(x)),
        _ => return vm::nil_err(lua, "invalid arguments"),
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if !apply(scene, id, [x, y, z]) {
        return vm::nil_err(lua, "invalid node");
    }
    scene.bump();
    ok_bool(true)
}

fn pack_xyz(lua: &Lua, xyz: Option<[f32; 3]>) -> LuaResult<MultiValue> {
    match xyz {
        Some([x, y, z]) => lua.pack_multi((x, y, z)),
        None => Ok(MultiValue::new()),
    }
}

pub(super) fn lua_node_pos(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    set_node_xyz(mgr_rc, lua, args, false, |scene, id, xyz| {
        scene
            .update_transform(id, Some(Vec3::from_array(xyz)), None, None)
            .is_some()
    })
}

pub(super) fn lua_node_rot(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    set_node_xyz(mgr_rc, lua, args, false, |scene, id, xyz| {
        scene.update_transform(id, None, Some(xyz), None).is_some()
    })
}

pub(super) fn lua_node_scale(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    set_node_xyz(mgr_rc, lua, args, true, |scene, id, xyz| {
        scene
            .update_transform(id, None, None, Some(Vec3::from_array(xyz)))
            .is_some()
    })
}

pub(super) fn lua_node_get_pos(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mgr = mgr_rc.borrow();
    let xyz = arg_u32(&args, 0)
        .and_then(|sid| mgr.scenes.get(&sid))
        .and_then(|s| {
            let node = s.nodes.get(&arg_u32(&args, 1)?)?;
            Some(
                s.world
                    .get_node(node.world_node)?
                    .transform
                    .position
                    .to_array(),
            )
        });
    pack_xyz(lua, xyz)
}

pub(super) fn lua_node_get_rot(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mgr = mgr_rc.borrow();
    let xyz = arg_u32(&args, 0)
        .and_then(|sid| mgr.scenes.get(&sid))
        .and_then(|s| s.nodes.get(&arg_u32(&args, 1)?).map(|n| n.euler_deg));
    pack_xyz(lua, xyz)
}

pub(super) fn lua_node_get_scale(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mgr = mgr_rc.borrow();
    let xyz = arg_u32(&args, 0)
        .and_then(|sid| mgr.scenes.get(&sid))
        .and_then(|s| {
            let node = s.nodes.get(&arg_u32(&args, 1)?)?;
            Some(
                s.world
                    .get_node(node.world_node)?
                    .transform
                    .scale
                    .to_array(),
            )
        });
    pack_xyz(lua, xyz)
}

pub(super) fn lua_node_visible(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(node_id), Some(vis)) =
        (arg_u32(&args, 0), arg_u32(&args, 1), arg_bool(&args, 2))
    else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    scene.world.set_visible(node.world_node, vis);
    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_node_look_at(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(node_id), Some(tx), Some(ty), Some(tz)) = (
        arg_u32(&args, 0),
        arg_u32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
    ) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(wn_id) = scene.nodes.get(&node_id).map(|n| n.world_node) else {
        return vm::nil_err(lua, "invalid node");
    };
    scene.world.update_transforms();
    if let Some(wn) = scene.world.get_node(wn_id) {
        let world_pos = wn.world_matrix.w_axis.truncate();
        let world_dir = Vec3::new(tx, ty, tz) - world_pos;
        if world_dir.length_squared() > 1e-8 {
            let local_dir = if wn.parent.is_valid()
                && let Some(parent) = scene.world.get_node(wn.parent)
                && parent.world_matrix.determinant().abs() > 1e-8
            {
                let (_, parent_rot, _) = parent.world_matrix.to_scale_rotation_translation();
                parent_rot.inverse() * world_dir
            } else {
                world_dir
            };
            if local_dir.length_squared() > 1e-8 {
                let d = local_dir.normalize();
                let yaw = d.x.atan2(d.z);
                let pitch = (-d.y).clamp(-1.0, 1.0).asin();
                let rot = [pitch.to_degrees(), yaw.to_degrees(), 0.0];
                scene.update_transform(node_id, None, Some(rot), None);
                scene.bump();
            }
        }
    }
    ok_bool(true)
}

pub(super) fn lua_node_bounds(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let mgr = mgr_rc.borrow();
    let Some(b) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&node_id))
        .map(|n| n.bounds)
    else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let out = lua.create_table()?;
    out.raw_set("min", vec3_table(lua, b.min)?)?;
    out.raw_set("max", vec3_table(lua, b.max)?)?;
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

pub(super) fn lua_node_materials(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let mgr = mgr_rc.borrow();
    let out = lua.create_table()?;
    if let Some(scene) = mgr.scenes.get(&scene_id)
        && let Some(node) = scene.nodes.get(&node_id)
    {
        for (i, nm) in node.materials.iter().enumerate() {
            out.raw_set(i + 1, nm.mat.name.as_str())?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

pub(super) fn lua_node_material(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    // Accept either (sid, nid, opts) for all materials or (sid, nid, index, opts) for one material.
    let (mat_idx_opt, opts) = if let Some(t) = arg_table(&args, 2) {
        (None, t)
    } else if let (Some(idx), Some(t)) = (arg_u32(&args, 2), arg_table(&args, 3)) {
        if idx == 0 {
            return vm::nil_err(lua, "material index is 1-based");
        }
        (Some((idx - 1) as usize), t)
    } else {
        return vm::nil_err(lua, "expected material options table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    if node.materials.is_empty() || !node.model_id.is_valid() {
        return ok_bool(false);
    }

    let range = if let Some(idx) = mat_idx_opt {
        if idx >= node.materials.len() {
            return vm::nil_err(lua, "material index out of bounds");
        }
        idx..idx + 1
    } else {
        0..node.materials.len()
    };

    if scene.is_shared_model(node)
        && mat_idx_opt.is_none()
        && opts.pairs::<String, Value>().all(|pair| {
            pair.is_ok_and(|(k, _)| {
                matches!(
                    k.as_str(),
                    "color" | "opacity" | "emissive" | "emissive_strength"
                )
            })
        })
    {
        let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        let Some(node) = scene.nodes.get_mut(&node_id) else {
            return vm::nil_err(lua, "invalid node");
        };
        if apply_instance_material_opts(&mut scene.world, node, opts) {
            scene.bump();
        }
        return ok_bool(true);
    }
    if let Err(err) = mgr.make_model_private(scene_id, node_id) {
        return vm::nil_err(lua, err);
    }
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let mats_mut = Rc::make_mut(&mut node.materials);
    let mut updates: Vec<(usize, Material, Option<bool>)> = Vec::new();
    for i in range {
        let (changed, blend) = apply_material_opts(&mut mats_mut[i], opts);
        if changed {
            let mat = mats_mut[i].mat.clone();
            node.anim.sync_material(i, &mat);
            updates.push((i, mat, blend));
        }
    }

    let model_id = node.model_id;
    let msaa = scene.msaa_samples;
    if !updates.is_empty() {
        scene.bump();
    }
    drop(mgr);

    if !updates.is_empty()
        && let Err(err) = mgr_rc.borrow().with_renderer(msaa, |dev, renderer| {
            for (i, mat, blend) in updates {
                renderer.update_material(dev, model_id, i, &mat);
                if let Some(b) = blend {
                    renderer.set_material_blend(model_id, i, b);
                }
            }
        })
    {
        return vm::nil_err(lua, err);
    }
    ok_bool(true)
}

pub(super) fn lua_node_remove(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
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
    scene.physics.remove_body(node_id);
    scene.world.despawn(node.world_node);
    scene.bump();
    if node.cached.is_none() && scene.release_model(node.model_id) {
        mgr.gpu.borrow_mut().unload_model(node.model_id);
    }
    ok_bool(true)
}

fn apply_instance_material_opts(
    world: &mut mani::scene::world::World,
    node: &mut SceneNode,
    opts: &mlua::Table,
) -> bool {
    let Some(wn) = world.get_node_mut(node.world_node) else {
        return false;
    };
    let mut changed = false;
    if let Some(c) = tbl_rgba(opts, "color") {
        wn.color_tint = c;
        changed = true;
    }
    if let Some(op) = tbl_f32(opts, "opacity") {
        wn.color_tint[3] = op.clamp(0.0, 1.0);
        changed = true;
    }
    let mut emissive_changed = false;
    if let Some(e) = tbl_rgb(opts, "emissive") {
        node.inst_emissive_rgb = e;
        emissive_changed = true;
    }
    if let Some(s) = tbl_f32(opts, "emissive_strength") {
        node.inst_emissive_strength = s.max(0.0);
        emissive_changed = true;
    }
    if emissive_changed {
        let s = node.inst_emissive_strength;
        wn.emissive_add = [
            node.inst_emissive_rgb[0] * s,
            node.inst_emissive_rgb[1] * s,
            node.inst_emissive_rgb[2] * s,
            wn.emissive_add[3],
        ];
        changed = true;
    }
    changed
}

pub(super) fn lua_node_tint(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let Some(opts) = arg_table(&args, 2) else {
        return vm::nil_err(lua, "expected tint options");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    if apply_instance_material_opts(&mut scene.world, node, opts) {
        scene.bump();
    }
    ok_bool(true)
}

fn spawn_instance_node(
    scene: &mut super::SceneInstance,
    node_id: u32,
    model_id: ModelId,
    cached: Option<Arc<CachedStaticModel>>,
    bounds: Bounds,
    materials: Rc<Vec<NodeMaterial>>,
    opts: Option<&mlua::Table>,
) {
    let (world_node, euler_deg) = NodeTransform::from_opts(opts).spawn(scene, model_id);
    let mut node = SceneNode::new(
        world_node,
        model_id,
        cached,
        bounds,
        euler_deg,
        NodeAnim::None,
        materials,
    );
    if let Some(opts) = opts {
        apply_instance_material_opts(&mut scene.world, &mut node, opts);
    }

    if node.cached.is_none() {
        scene.retain_model(model_id);
    }
    scene.nodes.insert(node_id, node);
}

pub(super) fn lua_node_clone(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(source_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let opts = arg_table(&args, 2);

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = next_u32_id(&mut mgr.next_node_id);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(src) = scene.nodes.get(&source_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let (model_id, cached, bounds, materials) = (
        src.model_id,
        src.cached.clone(),
        src.bounds,
        Rc::clone(&src.materials),
    );

    spawn_instance_node(scene, node_id, model_id, cached, bounds, materials, opts);
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

pub(super) fn lua_add_instances(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(source_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let Some(list) = arg_table(&args, 2) else {
        return vm::nil_err(lua, "expected transforms array");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some((model_id, cached, bounds, materials)) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&source_id))
        .map(|src| {
            (
                src.model_id,
                src.cached.clone(),
                src.bounds,
                Rc::clone(&src.materials),
            )
        })
    else {
        return vm::nil_err(lua, "invalid scene or node");
    };

    let count = list.raw_len();
    if count > INSTANCES_BATCH_MAX {
        return vm::nil_err(lua, "instance batch exceeds maximum size");
    }
    let out = lua.create_table_with_capacity(count, 0)?;
    for i in 1..=count {
        let item = list.raw_get::<Value>(i)?;
        let item_opts = match &item {
            Value::Table(t) => Some(t),
            _ => None,
        };
        let node_id = next_u32_id(&mut mgr.next_node_id);
        let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        spawn_instance_node(
            scene,
            node_id,
            model_id,
            cached.clone(),
            bounds,
            Rc::clone(&materials),
            item_opts,
        );
        out.raw_set(i, node_id as i32)?;
    }
    if count > 0
        && let Some(scene) = mgr.scenes.get_mut(&scene_id)
    {
        scene.bump();
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

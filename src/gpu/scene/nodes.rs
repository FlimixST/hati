use std::cell::RefCell;
use std::rc::Rc;

use glam::Vec3;
use mani::anim::{MorphState, Skeleton};
use mani::core::asset::{Bounds, Material};
use mani::core::transform::Transform;
use mani::formats::{gltf as mani_gltf, mmd as mani_mmd, pmx as rmmd_pmx};
use mani::physics::{MmdPhysicsOptions, MmdPhysicsWorld};
use mani::scene::world::{ModelId, NodeId};
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::anim::NodeAnim;
use super::lua_args::*;
use super::{CachedStaticModel, SceneManager};

#[derive(Clone)]
pub(super) struct NodeMaterial {
    pub(super) mat: Material,
    pub(super) emissive_rgb: [f32; 3],
    pub(super) emissive_strength: f32,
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
        }
    }
}

pub(super) struct SceneNode {
    pub(super) world_node: NodeId,
    pub(super) model_id: ModelId,
    pub(super) owns_model: bool,
    pub(super) bounds: Bounds,
    pub(super) euler_deg: [f32; 3],
    pub(super) anim: NodeAnim,
    pub(super) materials: Vec<NodeMaterial>,
}

pub(super) fn lua_add_model(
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

    let (model_id, owns_model, bounds, anim, materials) = {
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
            let node_materials: Vec<NodeMaterial> = asset
                .materials
                .iter()
                .cloned()
                .map(NodeMaterial::from_material)
                .collect();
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
            (
                model_id,
                true,
                bounds,
                NodeAnim::mmd(skeleton, morphs, base_materials, physics),
                node_materials,
            )
        } else if ext == "glb" || ext == "gltf" {
            if let Some(cached) = gpu.static_models.get(&cache_key) {
                let node_materials = cached
                    .materials
                    .iter()
                    .cloned()
                    .map(NodeMaterial::from_material)
                    .collect();
                (
                    cached.model_id,
                    false,
                    cached.bounds,
                    NodeAnim::None,
                    node_materials,
                )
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
                let node_materials: Vec<NodeMaterial> = loaded
                    .asset
                    .materials
                    .iter()
                    .cloned()
                    .map(NodeMaterial::from_material)
                    .collect();
                if let Some(rig) = loaded.rig {
                    (
                        model_id,
                        true,
                        bounds,
                        NodeAnim::gltf(rig),
                        node_materials,
                    )
                } else {
                    gpu.static_models.insert(
                        cache_key,
                        CachedStaticModel {
                            model_id,
                            bounds,
                            materials: loaded.asset.materials,
                        },
                    );
                    (model_id, false, bounds, NodeAnim::None, node_materials)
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

    if owns_model {
        scene.retain_model(model_id);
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
            materials,
        },
    );
    scene.bump();

    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}


pub(super) fn lua_node_set(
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

    let shared_model = scene
        .nodes
        .get(&node_id)
        .is_some_and(|n| scene.is_shared_model(n));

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
            scene.physics.sync_node_transform(node_id, tf);
        }
    }

    let mut mat_update: Option<(ModelId, Vec<Material>, Option<bool>, u8)> = None;
    if shared_model {
        apply_instance_material_opts(&mut scene.world, world_node, opts);
    } else if !node.materials.is_empty() {
        let mut any_changed = false;
        let mut blend_override = None;
        for nm in &mut node.materials {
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
    {
        let mgr = mgr_rc.borrow();
        let mut comp = mgr.compositor.borrow_mut();
        if let Ok(dev) = comp.ensure_device() {
            let mut gpu = mgr.gpu.borrow_mut();
            if let Ok(renderer) = gpu.ensure_renderer(dev, msaa) {
                renderer.update_materials(dev, model_id, &mats);
                if let Some(blend) = blend_override {
                    for i in 0..mats.len() {
                        renderer.set_material_blend(model_id, i, blend);
                    }
                }
            }
        }
    }
    ok_bool(true)
}

pub(super) fn lua_node_pos(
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
        return vm::nil_err(lua, "invalid arguments");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let wn_id = node.world_node;
    if let Some(wn) = scene.world.get_node(wn_id) {
        let mut tf = wn.transform;
        tf.position = Vec3::new(x, y, z);
        scene.world.set_transform(wn_id, tf);
        scene.physics.sync_node_transform(node_id, tf);
        scene.bump();
    }
    ok_bool(true)
}

pub(super) fn lua_node_rot(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id), Some(p), Some(y), Some(r)) = (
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
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    node.euler_deg = [p, y, r];
    let wn_id = node.world_node;
    if let Some(wn) = scene.world.get_node(wn_id) {
        let mut tf = wn.transform;
        tf.set_euler(p.to_radians(), y.to_radians(), r.to_radians());
        scene.world.set_transform(wn_id, tf);
        scene.physics.sync_node_transform(node_id, tf);
        scene.bump();
    }
    ok_bool(true)
}

pub(super) fn lua_node_scale(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id), Some(sx)) = (
        arg_u32(&args, 0),
        arg_u32(&args, 1),
        arg_f32(&args, 2),
    ) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let sy = arg_f32(&args, 3).unwrap_or(sx);
    let sz = arg_f32(&args, 4).unwrap_or(sy);
    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let wn_id = node.world_node;
    if let Some(wn) = scene.world.get_node(wn_id) {
        let mut tf = wn.transform;
        tf.scale = Vec3::new(sx, sy, sz);
        scene.world.set_transform(wn_id, tf);
        scene.bump();
    }
    ok_bool(true)
}

pub(super) fn lua_node_visible(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id), Some(vis)) = (
        arg_u32(&args, 0),
        arg_u32(&args, 1),
        arg_bool(&args, 2),
    ) else {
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
    let args: Vec<Value> = args.into_iter().collect();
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
    let Some(node) = scene.nodes.get_mut(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let wn_id = node.world_node;
    if let Some(wn) = scene.world.get_node(wn_id) {
        let mut tf = wn.transform;
        let dir = Vec3::new(tx, ty, tz) - tf.position;
        if dir.length_squared() > 1e-8 {
            let d = dir.normalize();
            let yaw = d.x.atan2(d.z);
            let pitch = (-d.y).clamp(-1.0, 1.0).asin();
            node.euler_deg = [pitch.to_degrees(), yaw.to_degrees(), 0.0];
            tf.set_euler(pitch, yaw, 0.0);
            scene.world.set_transform(wn_id, tf);
            scene.physics.sync_node_transform(node_id, tf);
            scene.bump();
        }
    }
    ok_bool(true)
}

pub(super) fn lua_node_get_pos(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::new());
    };
    let mgr = mgr_rc.borrow();
    let Some(p) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&node_id).and_then(|n| s.world.get_node(n.world_node)))
        .map(|wn| wn.transform.position)
    else {
        return Ok(MultiValue::new());
    };
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(p.x)),
        Value::Number(f64::from(p.y)),
        Value::Number(f64::from(p.z)),
    ]))
}

pub(super) fn lua_node_get_rot(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::new());
    };
    let mgr = mgr_rc.borrow();
    let Some(r) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&node_id))
        .map(|n| n.euler_deg)
    else {
        return Ok(MultiValue::new());
    };
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(r[0])),
        Value::Number(f64::from(r[1])),
        Value::Number(f64::from(r[2])),
    ]))
}

pub(super) fn lua_node_get_scale(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return Ok(MultiValue::new());
    };
    let mgr = mgr_rc.borrow();
    let Some(sc) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&node_id).and_then(|n| s.world.get_node(n.world_node)))
        .map(|wn| wn.transform.scale)
    else {
        return Ok(MultiValue::new());
    };
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(sc.x)),
        Value::Number(f64::from(sc.y)),
        Value::Number(f64::from(sc.z)),
    ]))
}

pub(super) fn lua_node_bounds(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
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
    let min_t = lua.create_table()?;
    min_t.raw_set(1, b.min[0])?;
    min_t.raw_set(2, b.min[1])?;
    min_t.raw_set(3, b.min[2])?;
    let max_t = lua.create_table()?;
    max_t.raw_set(1, b.max[0])?;
    max_t.raw_set(2, b.max[1])?;
    max_t.raw_set(3, b.max[2])?;
    let out = lua.create_table()?;
    out.raw_set("min", min_t)?;
    out.raw_set("max", max_t)?;
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}


pub(super) fn lua_node_materials(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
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
    let args: Vec<Value> = args.into_iter().collect();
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
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(node) = scene.nodes.get_mut(&node_id) else {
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

    let mut updates: Vec<(usize, Material, Option<bool>)> = Vec::new();
    for i in range {
        let (changed, blend) = apply_material_opts(&mut node.materials[i], opts);
        if changed {
            let mat = node.materials[i].mat.clone();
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

    if !updates.is_empty() {
        let mgr = mgr_rc.borrow();
        let mut comp = mgr.compositor.borrow_mut();
        if let Ok(dev) = comp.ensure_device() {
            let mut gpu = mgr.gpu.borrow_mut();
            if let Ok(renderer) = gpu.ensure_renderer(dev, msaa) {
                for (i, mat, blend) in updates {
                    renderer.update_material(dev, model_id, i, &mat);
                    if let Some(b) = blend {
                        renderer.set_material_blend(model_id, i, b);
                    }
                }
            }
        }
    }
    ok_bool(true)
}


pub(super) fn lua_node_remove(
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
    scene.physics.remove_body(node_id);
    scene.world.despawn(node.world_node);
    scene.bump();
    if node.owns_model && scene.release_model(node.model_id) {
        mgr.gpu.borrow_mut().unload_model(node.model_id);
    }
    ok_bool(true)
}

fn apply_instance_material_opts(
    world: &mut mani::scene::world::World,
    world_node: NodeId,
    opts: &mlua::Table,
) -> bool {
    let Some(wn) = world.get_node_mut(world_node) else {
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
    let has_emissive = tbl_rgb(opts, "emissive");
    let has_strength = tbl_f32(opts, "emissive_strength");
    if has_emissive.is_some() || has_strength.is_some() {
        let base_rgb = has_emissive.unwrap_or([
            wn.emissive_add[0],
            wn.emissive_add[1],
            wn.emissive_add[2],
        ]);
        let strength = has_strength.unwrap_or(1.0).max(0.0);
        wn.emissive_add = [
            base_rgb[0] * strength,
            base_rgb[1] * strength,
            base_rgb[2] * strength,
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
    let args: Vec<Value> = args.into_iter().collect();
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
    let Some(node) = scene.nodes.get(&node_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let wn_id = node.world_node;
    if apply_instance_material_opts(&mut scene.world, wn_id, opts) {
        scene.bump();
    }
    ok_bool(true)
}

fn spawn_instance_node(
    scene: &mut super::SceneInstance,
    node_id: u32,
    model_id: ModelId,
    owns_model: bool,
    bounds: Bounds,
    materials: Vec<NodeMaterial>,
    opts: Option<&mlua::Table>,
) {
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
            && pid > 0
            && let Some(parent_node) = scene.nodes.get(&(pid as u32))
        {
            scene.world.set_parent(world_node, parent_node.world_node);
        }
        apply_instance_material_opts(&mut scene.world, world_node, opts);
    }

    if owns_model {
        scene.retain_model(model_id);
    }
    scene.nodes.insert(
        node_id,
        SceneNode {
            world_node,
            model_id,
            owns_model,
            bounds,
            euler_deg,
            anim: NodeAnim::None,
            materials,
        },
    );
}

pub(super) fn lua_node_clone(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(source_id) = arg_u32(&args, 1) else {
        return vm::nil_err(lua, "invalid node");
    };
    let opts = arg_table(&args, 2);

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = mgr.next_node_id;
    mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(src) = scene.nodes.get(&source_id) else {
        return vm::nil_err(lua, "invalid node");
    };
    let (model_id, owns_model, bounds, materials) =
        (src.model_id, src.owns_model, src.bounds, src.materials.clone());

    spawn_instance_node(scene, node_id, model_id, owns_model, bounds, materials, opts);
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

pub(super) fn lua_add_instances(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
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
    let Some((model_id, owns_model, bounds, materials)) = mgr
        .scenes
        .get(&scene_id)
        .and_then(|s| s.nodes.get(&source_id))
        .map(|src| (src.model_id, src.owns_model, src.bounds, src.materials.clone()))
    else {
        return vm::nil_err(lua, "invalid scene or node");
    };

    let count = list.raw_len();
    let out = lua.create_table_with_capacity(count, 0)?;
    for i in 1..=count {
        let item = list.raw_get::<Value>(i)?;
        let item_opts = match &item {
            Value::Table(t) => Some(t),
            _ => None,
        };
        let node_id = mgr.next_node_id;
        mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);
        let scene = mgr.scenes.get_mut(&scene_id).unwrap();
        spawn_instance_node(
            scene,
            node_id,
            model_id,
            owns_model,
            bounds,
            materials.clone(),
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


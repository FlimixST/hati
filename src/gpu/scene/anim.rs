use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mani::anim::{BlendOptions, GltfRig, MorphState, Skeleton, VmdBoneClip, VmdMorphClip};
use mani::core::asset::Material;
use mani::formats::vmd as rmmd_vmd;
use mani::gpu::Device;
use mani::physics::MmdPhysicsWorld;
use mani::render3d::Renderer;
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::lua_args::*;
use super::{SceneInstance, SceneManager};

pub(super) struct GltfAnimState {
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

pub(super) struct MmdAnimState {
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

pub(super) enum NodeAnim {
    None,
    Gltf(Box<GltfAnimState>),
    Mmd(Box<MmdAnimState>),
}

impl NodeAnim {
    pub(super) fn is_active(&self) -> bool {
        match self {
            Self::None => false,
            Self::Gltf(state) => state.clip.is_some(),
            Self::Mmd(state) => state.playing || state.physics.is_some() || state.morphs_dirty,
        }
    }

    pub(super) fn gltf(rig: GltfRig) -> Self {
        Self::Gltf(Box::new(GltfAnimState {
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
        }))
    }

    pub(super) fn mmd(
        skeleton: Skeleton,
        morphs: MorphState,
        base_materials: Vec<Material>,
        physics: Option<MmdPhysicsWorld>,
    ) -> Self {
        let work_materials = base_materials.clone();
        Self::Mmd(Box::new(MmdAnimState {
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
        }))
    }

    pub(super) fn sync_materials(&mut self, mats: &[Material]) {
        if let Self::Mmd(state) = self {
            state.base_materials.clear();
            state.base_materials.extend_from_slice(mats);
            state.work_materials.clear();
            state.work_materials.extend_from_slice(mats);
        }
    }

    pub(super) fn sync_material(&mut self, idx: usize, mat: &Material) {
        if let Self::Mmd(state) = self {
            if let Some(bm) = state.base_materials.get_mut(idx) {
                *bm = mat.clone();
            }
            if let Some(wm) = state.work_materials.get_mut(idx) {
                *wm = mat.clone();
            }
        }
    }
}

pub(super) fn step_scene(scene: &mut SceneInstance, gpu_pair: Option<(&Device, &mut Renderer)>, dt: f32) {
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
    if let Some(cam_vmd) = scene.camera_vmd.as_mut()
        && cam_vmd.step(&mut scene.world, synced_time, dt)
    {
        any_gpu_updates = true;
    }

    if scene.physics.step(&mut scene.world, &mut scene.nodes, dt) {
        any_gpu_updates = true;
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

    if scene.particles.step(dt) {
        any_gpu_updates = true;
    }

    if any_gpu_updates
        || scene.world.post.glitch > 0.0
        || scene.world.post.grain > 0.0
        || !scene.mesh_shaders.is_empty()
        || scene.world.post.custom_shader.is_some()
    {
        scene.bump();
    }
}



pub(super) fn lua_node_morphs(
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
        && let NodeAnim::Mmd(state) = &node.anim
    {
        for (i, m) in state.morphs.morphs.iter().enumerate() {
            let name = if !m.name_en.is_empty() {
                m.name_en.as_str()
            } else {
                m.name_jp.as_str()
            };
            out.raw_set(i + 1, name)?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}


pub(super) fn lua_node_play(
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

pub(super) fn lua_node_stop(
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

pub(super) fn lua_node_clips(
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

pub(super) fn lua_node_morph(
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


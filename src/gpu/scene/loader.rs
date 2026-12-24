use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use glam::Vec3;
use mani::anim::{MorphState, Skeleton};
use mani::core::asset::{AssetData, Bounds, Material};
use mani::core::transform::Transform;
use mani::formats::{gltf as mani_gltf, mmd as mani_mmd, pmx as rmmd_pmx};
use mani::physics::{MmdPhysicsOptions, MmdPhysicsWorld};
use mani::scene::world::ModelId;
use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Value};

use crate::runtime::{Waker, vm};

use super::anim::NodeAnim;
use super::lua_args::*;
use super::nodes::{NodeMaterial, SceneNode};
use super::{CachedStaticModel, SceneManager};

struct PendingTransform {
    pos: Vec3,
    euler_deg: [f32; 3],
    scale: Vec3,
    visible: Option<bool>,
    parent: Option<u32>,
}

enum LoadedPayload {
    Gltf(Box<mani_gltf::LoadedGltf>),
    Pmx {
        asset: Box<AssetData>,
        skeleton: Box<Skeleton>,
        morphs: Box<MorphState>,
        physics: Option<Box<MmdPhysicsWorld>>,
    },
    CachedStatic {
        model_id: ModelId,
        bounds: Bounds,
        materials: Vec<Material>,
    },
}

struct LoadResult {
    job_id: u64,
    cache_key: String,
    payload: Result<LoadedPayload, String>,
}

struct PendingJob {
    scene_id: u32,
    tf: PendingTransform,
    callback: RegistryKey,
}

pub(super) struct AsyncLoader {
    tx: mpsc::Sender<LoadResult>,
    rx: mpsc::Receiver<LoadResult>,
    waker: Waker,
    pending: HashMap<u64, PendingJob>,
    next_job_id: u64,
}

impl AsyncLoader {
    pub(super) fn new(waker: Waker) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            waker,
            pending: HashMap::new(),
            next_job_id: 1,
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn cancel_scene(&mut self, scene_id: u32) {
        self.pending.retain(|_, job| job.scene_id != scene_id);
    }

    fn alloc_job_id(&mut self) -> u64 {
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        id
    }
}

pub(super) fn lua_add_model_async(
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

    let (opts, cb_val) = match (args.get(2), args.get(3)) {
        (Some(Value::Function(f)), _) => (None, Some(f.clone())),
        (Some(Value::Table(t)), Some(Value::Function(f))) => (Some(t), Some(f.clone())),
        (Some(Value::Nil), Some(Value::Function(f))) => (None, Some(f.clone())),
        _ => (None, None),
    };
    let Some(cb_fn) = cb_val else {
        return vm::nil_err(lua, "expected callback function");
    };

    let mut tf = PendingTransform {
        pos: Vec3::ZERO,
        euler_deg: [0.0; 3],
        scale: Vec3::ONE,
        visible: None,
        parent: None,
    };
    let mut enable_physics = false;
    if let Some(opts) = opts {
        if let Some(p) = tbl_vec3(opts, "pos") {
            tf.pos = Vec3::from_array(p);
        }
        if let Some(r) = tbl_vec3(opts, "rot") {
            tf.euler_deg = r;
        }
        if let Some(s) = tbl_scale(opts, "scale") {
            tf.scale = s;
        }
        tf.visible = tbl_bool(opts, "visible");
        if let Ok(Value::Integer(pid)) = opts.raw_get::<Value>("parent")
            && pid > 0
        {
            tf.parent = Some(pid as u32);
        }
        enable_physics = tbl_bool(opts, "physics").unwrap_or(false);
    }

    let resolved = {
        let mgr = mgr_rc.borrow();
        if !mgr.scenes.contains_key(&scene_id) {
            return vm::nil_err(lua, "invalid scene");
        }
        mgr.resolve_path(&raw_path)
    };

    let ext = resolved
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "pmx" && ext != "glb" && ext != "gltf" {
        return vm::nil_err(lua, format!("unsupported model format: .{ext}"));
    }

    let cache_key = resolved.to_string_lossy().into_owned();
    let callback = lua.create_registry_value(cb_fn)?;

    let mut mgr = mgr_rc.borrow_mut();
    let job_id = mgr.loader.alloc_job_id();
    mgr.loader.pending.insert(
        job_id,
        PendingJob {
            scene_id,
            tf,
            callback,
        },
    );

    if (ext == "glb" || ext == "gltf")
        && let Some(cached) = mgr.gpu.borrow().static_models.get(&cache_key)
    {
        let payload = LoadedPayload::CachedStatic {
            model_id: cached.model_id,
            bounds: cached.bounds,
            materials: cached.materials.clone(),
        };
        let _ = mgr.loader.tx.send(LoadResult {
            job_id,
            cache_key,
            payload: Ok(payload),
        });
        mgr.loader.waker.wake();
        return ok_bool(true);
    }

    let tx = mgr.loader.tx.clone();
    let waker = mgr.loader.waker.clone();
    let spawn_res = std::thread::Builder::new()
        .name("hati-model-load".into())
        .spawn(move || {
            let payload = load_model_cpu(resolved, ext, enable_physics);
            let _ = tx.send(LoadResult {
                job_id,
                cache_key,
                payload,
            });
            waker.wake();
        });

    if let Err(err) = spawn_res {
        if let Some(job) = mgr.loader.pending.remove(&job_id) {
            let _ = lua.remove_registry_value(job.callback);
        }
        return vm::nil_err(lua, format!("failed to spawn loader thread: {err}"));
    }

    ok_bool(true)
}

fn load_model_cpu(
    resolved: PathBuf,
    ext: String,
    enable_physics: bool,
) -> Result<LoadedPayload, String> {
    if ext == "pmx" {
        let bytes = std::fs::read(&resolved)
            .map_err(|err| format!("failed to read {}: {err}", resolved.display()))?;
        let pmx = rmmd_pmx::parse(&bytes).map_err(|err| format!("pmx parse failed: {err}"))?;
        let res_dir = resolved
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let asset = mani_mmd::from_pmx(&pmx, &res_dir);
        let mut skeleton = Skeleton::from_pmx(&pmx);
        let morphs = MorphState::from_pmx(&pmx);
        skeleton.update_before_physics();
        skeleton.update_after_physics();
        let physics = if enable_physics {
            Some(Box::new(MmdPhysicsWorld::from_pmx(
                &pmx,
                MmdPhysicsOptions::default(),
            )))
        } else {
            None
        };
        Ok(LoadedPayload::Pmx {
            asset: Box::new(asset),
            skeleton: Box::new(skeleton),
            morphs: Box::new(morphs),
            physics,
        })
    } else {
        let loaded = mani_gltf::load_file(&resolved).map_err(|err| err.to_string())?;
        Ok(LoadedPayload::Gltf(Box::new(loaded)))
    }
}

pub(super) fn pump_async_loads(mgr_rc: &Rc<RefCell<SceneManager>>, lua: &Lua) {
    let mut ready = Vec::new();
    {
        let mut mgr = mgr_rc.borrow_mut();
        while let Ok(res) = mgr.loader.rx.try_recv() {
            if let Some(job) = mgr.loader.pending.remove(&res.job_id) {
                ready.push((job, res.cache_key, res.payload));
            }
        }
    }

    for (job, cache_key, payload) in ready {
        let cb_fn = lua.registry_value::<Function>(&job.callback).ok();
        let _ = lua.remove_registry_value(job.callback);

        let result = finalize_loaded_model(mgr_rc, job.scene_id, &cache_key, job.tf, payload);
        if let Some(func) = cb_fn {
            let call_res = match result {
                Ok(Some(node_id)) => func.call::<()>((node_id as i32, Value::Nil)),
                Ok(None) => Ok(()),
                Err(err) => func.call::<()>((Value::Nil, err)),
            };
            if let Err(err) = call_res {
                log::error!("scene add_async callback: {err}");
            }
        }
    }
}

fn finalize_loaded_model(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    scene_id: u32,
    cache_key: &str,
    pending_tf: PendingTransform,
    payload: Result<LoadedPayload, String>,
) -> Result<Option<u32>, String> {
    let msaa = {
        let mgr = mgr_rc.borrow();
        let Some(scene) = mgr.scenes.get(&scene_id) else {
            return Ok(None);
        };
        scene.msaa_samples
    };

    let payload = payload?;

    let (model_id, owns_model, bounds, anim, materials) = match payload {
        LoadedPayload::CachedStatic {
            model_id,
            bounds,
            materials,
        } => {
            let node_materials = materials
                .into_iter()
                .map(NodeMaterial::from_material)
                .collect();
            (model_id, false, bounds, NodeAnim::None, node_materials)
        }
        LoadedPayload::Pmx {
            asset,
            skeleton,
            morphs,
            physics,
        } => {
            let mgr = mgr_rc.borrow();
            let mut comp = mgr.compositor.borrow_mut();
            let dev = comp.ensure_device().map_err(|e| e.to_string())?;
            let mut gpu = mgr.gpu.borrow_mut();
            let renderer = gpu.ensure_renderer(dev, msaa)?;

            let base_materials = asset.materials.clone();
            let node_materials: Vec<NodeMaterial> = asset
                .materials
                .iter()
                .cloned()
                .map(NodeMaterial::from_material)
                .collect();
            let model_id = renderer.upload_model(dev, &asset);
            let bounds = renderer
                .models
                .get(model_id)
                .map(|m| m.bounds)
                .unwrap_or(Bounds {
                    min: [-0.5, 0.0, -0.5],
                    max: [0.5, 1.7, 0.5],
                });
            renderer.update_bones(dev, model_id, &skeleton.skin_matrices);
            (
                model_id,
                true,
                bounds,
                NodeAnim::mmd(*skeleton, *morphs, base_materials, physics.map(|p| *p)),
                node_materials,
            )
        }
        LoadedPayload::Gltf(loaded) => {
            let mgr = mgr_rc.borrow();
            let mut comp = mgr.compositor.borrow_mut();
            let dev = comp.ensure_device().map_err(|e| e.to_string())?;
            let mut gpu = mgr.gpu.borrow_mut();

            if loaded.rig.is_none()
                && let Some(cached) = gpu.static_models.get(cache_key)
            {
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
                let renderer = gpu.ensure_renderer(dev, msaa)?;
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
                        cache_key.to_string(),
                        CachedStaticModel {
                            model_id,
                            bounds,
                            materials: loaded.asset.materials,
                        },
                    );
                    (model_id, false, bounds, NodeAnim::None, node_materials)
                }
            }
        }
    };

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = mgr.next_node_id;
    mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        if owns_model {
            mgr.gpu.borrow_mut().unload_model(model_id);
        }
        return Ok(None);
    };

    let mut tf = Transform::IDENTITY;
    tf.position = pending_tf.pos;
    tf.set_euler(
        pending_tf.euler_deg[0].to_radians(),
        pending_tf.euler_deg[1].to_radians(),
        pending_tf.euler_deg[2].to_radians(),
    );
    tf.scale = pending_tf.scale;

    let world_node = scene.world.spawn(model_id, tf);
    if let Some(vis) = pending_tf.visible {
        scene.world.set_visible(world_node, vis);
    }
    if let Some(pid) = pending_tf.parent
        && let Some(parent_node) = scene.nodes.get(&pid)
    {
        scene.world.set_parent(world_node, parent_node.world_node);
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
            euler_deg: pending_tf.euler_deg,
            anim,
            materials,
        },
    );
    scene.bump();
    Ok(Some(node_id))
}

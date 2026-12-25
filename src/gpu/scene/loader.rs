use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use mani::anim::{MorphState, Skeleton};
use mani::core::asset::{AssetData, Bounds};
use mani::formats::{gltf as mani_gltf, mmd as mani_mmd, pmx as rmmd_pmx};
use mani::physics::{MmdPhysicsOptions, MmdPhysicsWorld};
use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Value};

use crate::runtime::{Waker, vm};

use super::anim::NodeAnim;
use super::lua_args::*;
use super::nodes::{NodeMaterial, NodeTransform, SceneNode};
use super::{CachedStaticModel, MAX_ASSET_FILE_BYTES, ModelKey, SceneManager, read_file_bounded};

const UPLOAD_BATCH_MAX: usize = 2;
const PENDING_MAX: usize = 128;

enum LoadedPayload {
    Gltf(Box<mani_gltf::LoadedGltf>),
    Pmx {
        asset: Box<AssetData>,
        skeleton: Box<Skeleton>,
        morphs: Box<MorphState>,
        physics: Option<Box<MmdPhysicsWorld>>,
    },
    CachedStatic(Arc<CachedStaticModel>),
}

struct LoadRequest {
    job_id: u64,
    path: PathBuf,
    ext: String,
    physics: bool,
    active: Weak<()>,
}

struct LoadResult {
    job_id: u64,
    payload: Result<LoadedPayload, String>,
}

struct PendingJob {
    scene_id: u32,
    tf: NodeTransform,
    callback: RegistryKey,
    key: Option<ModelKey>,
    active: Arc<()>,
}

pub(super) struct AsyncLoader {
    requests: Option<Sender<LoadRequest>>,
    tx: Sender<LoadResult>,
    rx: Receiver<LoadResult>,
    waker: Waker,
    pending: HashMap<u64, PendingJob>,
    next_job_id: u64,
}

impl AsyncLoader {
    pub(super) fn new(waker: Waker) -> Self {
        let (tx, rx) = unbounded();
        Self {
            requests: None,
            tx,
            rx,
            waker,
            pending: HashMap::new(),
            next_job_id: 1,
        }
    }

    pub(super) fn cancel_scene(&mut self, scene_id: u32, lua: &Lua) {
        for (_, job) in self.pending.extract_if(|_, job| job.scene_id == scene_id) {
            let _ = lua.remove_registry_value(job.callback);
        }
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.requests = None;
        while self.rx.try_recv().is_ok() {}
    }

    fn enqueue(&mut self, request: LoadRequest) -> Result<(), String> {
        let tx = match self.requests.as_ref() {
            Some(tx) => tx,
            None => {
                let (tx, rx) = bounded::<LoadRequest>(64);
                for _ in 0..2 {
                    let rx = rx.clone();
                    let results = self.tx.clone();
                    let waker = self.waker.clone();
                    std::thread::Builder::new()
                        .name("hati-model-load".into())
                        .spawn(move || {
                            for req in rx {
                                if req.active.strong_count() == 0 {
                                    continue;
                                }
                                let payload = load_model_cpu(req.path, req.ext, req.physics);
                                if req.active.strong_count() > 0 {
                                    if results
                                        .send(LoadResult {
                                            job_id: req.job_id,
                                            payload,
                                        })
                                        .is_err()
                                    {
                                        break;
                                    }
                                    waker.wake();
                                }
                            }
                        })
                        .map_err(|err| err.to_string())?;
                }
                self.requests.insert(tx)
            }
        };
        tx.try_send(request).map_err(|err| err.to_string())
    }

    fn alloc_job_id(&mut self) -> u64 {
        next_u64_id(&mut self.next_job_id)
    }
}

pub(super) fn lua_add_model(
    mgr: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    add_model(mgr, lua, args, false)
}

pub(super) fn lua_add_model_async(
    mgr: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    add_model(mgr, lua, args, true)
}

fn add_model(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
    asynchronous: bool,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(raw_path) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected model path");
    };

    let opts = arg_table(&args, 2);
    let callback = if asynchronous {
        match args.get(3) {
            Some(Value::Function(f)) => Some(f.clone()),
            _ => return vm::nil_err(lua, "expected callback function"),
        }
    } else {
        None
    };

    let tf = NodeTransform::from_opts(opts);
    let enable_physics = opts.and_then(|t| tbl_bool(t, "physics")).unwrap_or(false);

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

    let key = if ext == "pmx" {
        None
    } else {
        ModelKey::read(&resolved)
    };
    let cached = key
        .as_ref()
        .and_then(|key| mgr_rc.borrow().gpu.borrow().cached_model(key));
    let Some(callback) = callback else {
        let payload = match cached {
            Some(model) => Ok(LoadedPayload::CachedStatic(model)),
            None => load_model_cpu(resolved, ext, enable_physics),
        };
        return match finalize_loaded_model(mgr_rc, scene_id, key, tf, payload) {
            Ok(Some(id)) => Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)])),
            Ok(None) => vm::nil_err(lua, "invalid scene"),
            Err(err) => vm::nil_err(lua, err),
        };
    };

    let mut mgr = mgr_rc.borrow_mut();
    let loader = &mut mgr.loader;
    if loader.pending.len() >= PENDING_MAX {
        return vm::nil_err(lua, "too many pending async model loads");
    }
    let job_id = loader.alloc_job_id();
    let job = PendingJob {
        scene_id,
        tf,
        callback: lua.create_registry_value(callback)?,
        key,
        active: Arc::new(()),
    };
    if let Some(model) = cached {
        let _ = loader.tx.send(LoadResult {
            job_id,
            payload: Ok(LoadedPayload::CachedStatic(model)),
        });
        loader.waker.wake();
    } else if let Err(err) = loader.enqueue(LoadRequest {
        job_id,
        path: resolved,
        ext,
        physics: enable_physics,
        active: Arc::downgrade(&job.active),
    }) {
        let _ = lua.remove_registry_value(job.callback);
        return vm::nil_err(lua, err);
    }
    loader.pending.insert(job_id, job);
    ok_bool(true)
}

fn load_model_cpu(
    resolved: PathBuf,
    ext: String,
    enable_physics: bool,
) -> Result<LoadedPayload, String> {
    if ext == "pmx" {
        let bytes = read_file_bounded(&resolved, MAX_ASSET_FILE_BYTES)?;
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
        let meta = std::fs::metadata(&resolved)
            .map_err(|err| format!("failed to stat {}: {err}", resolved.display()))?;
        if meta.len() > MAX_ASSET_FILE_BYTES {
            return Err(format!(
                "file {} exceeds {} byte limit",
                resolved.display(),
                MAX_ASSET_FILE_BYTES
            ));
        }
        let loaded = mani_gltf::load_file(&resolved).map_err(|err| err.to_string())?;
        Ok(LoadedPayload::Gltf(Box::new(loaded)))
    }
}

pub(super) fn pump_async_loads(mgr_rc: &Rc<RefCell<SceneManager>>, lua: &Lua) {
    let mut ready = Vec::with_capacity(UPLOAD_BATCH_MAX);
    {
        let mut mgr = mgr_rc.borrow_mut();
        while ready.len() < UPLOAD_BATCH_MAX {
            let Ok(res) = mgr.loader.rx.try_recv() else {
                break;
            };
            if let Some(job) = mgr.loader.pending.remove(&res.job_id) {
                ready.push((job, res.payload));
            }
        }
        if ready.len() == UPLOAD_BATCH_MAX && !mgr.loader.rx.is_empty() {
            mgr.loader.waker.wake();
        }
    }

    for (job, payload) in ready {
        let cb_fn = lua.registry_value::<Function>(&job.callback).ok();
        let _ = lua.remove_registry_value(job.callback);

        let result = finalize_loaded_model(mgr_rc, job.scene_id, job.key, job.tf, payload);
        if let Some(func) = cb_fn {
            let call_res = match result {
                Ok(Some(node_id)) => func.call::<()>((node_id as i32, Value::Nil)),
                Ok(None) => Ok(()),
                Err(err) => func.call::<()>((Value::Nil, err)),
            };
            if let Err(err) = call_res {
                log::error!("scene model_async callback: {err}");
            }
        }
    }
}

fn finalize_loaded_model(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    scene_id: u32,
    key: Option<ModelKey>,
    pending_tf: NodeTransform,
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

    let (model_id, cached, bounds, anim, materials) = match payload {
        LoadedPayload::CachedStatic(model) => {
            let materials = model
                .materials
                .iter()
                .cloned()
                .map(NodeMaterial::from_material)
                .collect();
            (
                model.model_id,
                Some(Arc::clone(&model)),
                model.bounds,
                NodeAnim::None,
                materials,
            )
        }
        LoadedPayload::Pmx {
            asset,
            skeleton,
            morphs,
            physics,
        } => {
            let (model_id, bounds) = mgr_rc.borrow().with_renderer(msaa, |dev, renderer| {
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
                (model_id, bounds)
            })?;
            let node_materials: Vec<NodeMaterial> = asset
                .materials
                .iter()
                .cloned()
                .map(NodeMaterial::from_material)
                .collect();
            (
                model_id,
                None,
                bounds,
                NodeAnim::mmd(*skeleton, *morphs, asset.materials, physics.map(|p| *p)),
                node_materials,
            )
        }
        LoadedPayload::Gltf(loaded) => {
            let mgr = mgr_rc.borrow();
            let mut comp = mgr.compositor.borrow_mut();
            let dev = comp.ensure_device().map_err(|e| e.to_string())?;
            let mut gpu = mgr.gpu.borrow_mut();

            let cached = key.as_ref().and_then(|key| gpu.cached_model(key));
            let (id, cached, bounds, anim) = if let Some(model) = cached {
                (
                    model.model_id,
                    Some(Arc::clone(&model)),
                    model.bounds,
                    NodeAnim::None,
                )
            } else {
                let renderer = gpu.ensure_renderer(dev, msaa)?;
                let id = renderer.upload_model(dev, &loaded.asset);
                let bounds = renderer.models.get(id).map(|m| m.bounds).unwrap_or(Bounds {
                    min: [-0.5; 3],
                    max: [0.5; 3],
                });
                let anim = loaded.rig.map_or(NodeAnim::None, NodeAnim::gltf);
                let cached = if matches!(anim, NodeAnim::None) {
                    key.and_then(|key| {
                        gpu.cache_model(CachedStaticModel {
                            key,
                            model_id: id,
                            bounds,
                            materials: loaded.asset.materials.clone(),
                        })
                    })
                } else {
                    None
                };
                (id, cached, bounds, anim)
            };
            let materials = loaded
                .asset
                .materials
                .into_iter()
                .map(NodeMaterial::from_material)
                .collect();
            (id, cached, bounds, anim, materials)
        }
    };

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = next_u32_id(&mut mgr.next_node_id);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        if cached.is_none() {
            mgr.gpu.borrow_mut().unload_model(model_id);
        }
        return Ok(None);
    };

    let (world_node, euler_deg) = pending_tf.spawn(scene, model_id);
    if cached.is_none() {
        scene.retain_model(model_id);
    }
    scene.nodes.insert(
        node_id,
        SceneNode::new(
            world_node,
            model_id,
            cached,
            bounds,
            euler_deg,
            anim,
            Rc::new(materials),
        ),
    );
    scene.bump();
    Ok(Some(node_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_last_load_drops_late_payload_without_calling_lua() {
        let mut rt = crate::runtime::test_runtime();
        let state = rt.lua.create_table().unwrap();
        rt.lua.globals().set("load_state", state.clone()).unwrap();
        rt.load_and_run_buffer(
            r#"
            local s = require("@hati/scene").new()
            assert(s:model_async("cancelled.glb", function() load_state.called = true end))
            assert(s:destroy())
        "#,
            "@cancel_load",
        )
        .unwrap();
        let mgr = rt.scenes.borrow();
        assert!(mgr.loader.pending.is_empty());
        // Simulate the worker winning the race with cancellation.
        mgr.loader
            .tx
            .send(LoadResult {
                job_id: 1,
                payload: Err("late result".into()),
            })
            .unwrap();
        drop(mgr);
        rt.pump();
        assert!(rt.scenes.borrow().loader.rx.try_recv().is_err());
        assert!(!state.get::<bool>("called").unwrap());
    }
}

use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use mani::render3d::{BlendKind, CustomShaderOptions};
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::SceneManager;
use super::lua_args::*;

fn poll_wgpu_error_scope(device: &wgpu::Device) -> Option<wgpu::Error> {
    let mut fut = pin!(device.pop_error_scope());
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    for _ in 0..64 {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(err) => return err,
            Poll::Pending => {
                device.poll(wgpu::Maintain::Poll);
            }
        }
    }
    None
}

fn shader_source(mgr: &SceneManager, scene_id: u32, raw: String) -> Result<(u8, String), String> {
    let scene = mgr.scenes.get(&scene_id).ok_or("invalid scene")?;
    let source = if raw.contains('\n')
        || raw.contains("@vertex")
        || raw.contains("@fragment")
        || raw.contains("fn ")
    {
        raw
    } else {
        std::fs::read_to_string(mgr.resolve_path(&raw))
            .map_err(|err| format!("failed to read shader: {err}"))?
    };
    Ok((scene.msaa_samples, source))
}

pub(super) fn lua_register_shader(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(raw_src) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected WGSL source or file path");
    };
    let opts = arg_table(&args, 2);

    let (msaa, wgsl_source) = match shader_source(&mgr_rc.borrow(), scene_id, raw_src) {
        Ok(pair) => pair,
        Err(err) => return vm::nil_err(lua, err),
    };

    let cull_mode = match opts.and_then(|t| tbl_str(t, "cull")).as_deref() {
        Some("none") => None,
        Some("front") => Some(wgpu::Face::Front),
        _ => Some(wgpu::Face::Back),
    };
    let blend_kind = match opts.and_then(|t| tbl_str(t, "blend")).as_deref() {
        Some("alpha") | Some("straight") => BlendKind::Straight,
        Some("premul") | Some("premultiplied") => BlendKind::Premultiplied,
        _ => BlendKind::None,
    };
    let depth_write = opts
        .and_then(|t| tbl_bool(t, "depth_write"))
        .unwrap_or(true);

    let shader_id = {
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
        dev.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let res = renderer.register_custom_shader(
            dev,
            &CustomShaderOptions {
                wgsl_source: &wgsl_source,
                cull_mode,
                blend_kind,
                depth_write,
            },
        );
        let wgpu_err = poll_wgpu_error_scope(&dev.device);
        if let Some(err) = wgpu_err {
            if let Ok(id) = res {
                renderer.unregister_custom_shader(id);
            }
            return vm::nil_err(lua, format!("shader validation failed: {err}"));
        }
        match res {
            Ok(id) => id,
            Err(err) => return vm::nil_err(lua, err.to_string()),
        }
    };

    if let Some(scene) = mgr_rc.borrow_mut().scenes.get_mut(&scene_id) {
        scene.mesh_shaders.push(shader_id);
    }

    Ok(MultiValue::from_vec(vec![Value::Integer(shader_id as i32)]))
}

pub(super) fn lua_unregister_shader(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(shader_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    if let Some(scene) = mgr.scenes.get_mut(&scene_id)
        && let Some(idx) = scene.mesh_shaders.iter().position(|&id| id == shader_id)
    {
        scene.mesh_shaders.swap_remove(idx);
        scene.bump();
    } else {
        return ok_bool(false);
    }
    let removed = mgr.gpu.borrow_mut().unregister_custom_shader(shader_id);
    ok_bool(removed)
}

pub(super) fn lua_register_post_shader(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(raw_src) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected WGSL source or file path");
    };

    let (msaa, wgsl_source) = match shader_source(&mgr_rc.borrow(), scene_id, raw_src) {
        Ok(pair) => pair,
        Err(err) => return vm::nil_err(lua, err),
    };

    let shader_id = {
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
        dev.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let res = renderer.register_post_shader(dev, &wgsl_source);
        let wgpu_err = poll_wgpu_error_scope(&dev.device);
        if let Some(err) = wgpu_err {
            if let Ok(id) = res {
                renderer.unregister_post_shader(id);
            }
            return vm::nil_err(lua, format!("post shader validation failed: {err}"));
        }
        match res {
            Ok(id) => id,
            Err(err) => return vm::nil_err(lua, err.to_string()),
        }
    };

    if let Some(scene) = mgr_rc.borrow_mut().scenes.get_mut(&scene_id) {
        scene.post_shaders.push(shader_id);
    }

    Ok(MultiValue::from_vec(vec![Value::Integer(shader_id as i32)]))
}

pub(super) fn lua_unregister_post_shader(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(shader_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    if let Some(scene) = mgr.scenes.get_mut(&scene_id)
        && let Some(idx) = scene.post_shaders.iter().position(|&id| id == shader_id)
    {
        scene.post_shaders.swap_remove(idx);
        if scene.world.post.custom_shader == Some(shader_id) {
            scene.world.post.custom_shader = None;
        }
        scene.bump();
    } else {
        return ok_bool(false);
    }
    let removed = mgr.gpu.borrow_mut().unregister_post_shader(shader_id);
    ok_bool(removed)
}

pub(super) fn lua_node_shader(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let (Some(scene_id), Some(node_id)) = (arg_u32(&args, 0), arg_u32(&args, 1)) else {
        return vm::nil_err(lua, "invalid arguments");
    };
    let shader_id = arg_u32(&args, 2);
    let mat_idx_opt = arg_u32(&args, 3);
    if mat_idx_opt == Some(0) {
        return vm::nil_err(lua, "material index is 1-based");
    }

    let (model_id, mat_count, msaa) = {
        let mut mgr = mgr_rc.borrow_mut();
        let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        let Some(node) = scene.nodes.get(&node_id) else {
            return vm::nil_err(lua, "invalid node");
        };
        if !node.model_id.is_valid() {
            return ok_bool(false);
        }
        let count = node.materials.len().max(1);
        if let Some(idx) = mat_idx_opt
            && (idx as usize) > count
        {
            return vm::nil_err(lua, "material index out of bounds");
        }
        if shader_id.is_some_and(|id| !scene.mesh_shaders.contains(&id)) {
            return vm::nil_err(lua, "shader does not belong to this scene");
        }
        if let Err(err) = mgr.make_model_private(scene_id, node_id) {
            return vm::nil_err(lua, err);
        }
        let scene = mgr.scenes.get_mut(&scene_id).unwrap();
        let mid = scene.nodes[&node_id].model_id;
        let msaa = scene.msaa_samples;
        scene.bump();
        (mid, count, msaa)
    };

    mgr_rc.borrow().with_renderer(msaa, |_, renderer| {
        let range = match mat_idx_opt {
            Some(idx) => (idx - 1) as usize..idx as usize,
            None => 0..mat_count,
        };
        for i in range {
            renderer.set_material_custom_shader(model_id, i, shader_id);
        }
    })?;
    ok_bool(true)
}

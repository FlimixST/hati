use std::cell::RefCell;
use std::rc::Rc;

use glam::Vec3;
use mani::core::asset::{
    AssetData, Bounds, Material, Submesh, TextureColorSpace, TextureData, TextureSource, Vertex,
};
use mani::core::transform::Transform;
use mani::scene::world::ModelId;
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::SceneManager;
use super::anim::NodeAnim;
use super::lua_args::*;
use super::nodes::{NodeMaterial, SceneNode};

pub(super) fn lua_add_primitive(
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

    let mut nm = NodeMaterial::from_material(Material {
        roughness: opts.and_then(|t| tbl_f32(t, "roughness")).unwrap_or(0.4).clamp(0.04, 1.0),
        metallic: opts.and_then(|t| tbl_f32(t, "metallic")).unwrap_or(0.0).clamp(0.0, 1.0),
        ..Default::default()
    });
    if texture_path.is_some() {
        nm.mat.albedo_texture = Some(0);
    }
    if let Some(opts) = opts {
        apply_material_opts(&mut nm, opts);
    }
    let mat = nm.mat.clone();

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
            let segs = opts
                .and_then(|t| tbl_f32(t, "segments"))
                .map(|v| (v as u32).clamp(6, 128))
                .unwrap_or(24);
            build_sphere_asset(r, segs, (segs * 2 / 3).max(4), mat)
        }
        "cylinder" => {
            let r = opts
                .and_then(|t| tbl_f32(t, "radius"))
                .unwrap_or(0.5)
                .max(0.001);
            let h = opts
                .and_then(|t| tbl_f32(t, "height"))
                .unwrap_or(1.0)
                .max(0.001);
            let segs = opts
                .and_then(|t| tbl_f32(t, "segments"))
                .map(|v| (v as u32).clamp(6, 128))
                .unwrap_or(24);
            build_cylinder_asset(r, h, segs, mat)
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
    if let Some(built_mat) = asset.materials.first() {
        nm.mat = built_mat.clone();
    }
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

    scene.retain_model(model_id);
    scene.nodes.insert(
        node_id,
        SceneNode {
            world_node,
            model_id,
            owns_model: true,
            bounds,
            euler_deg,
            anim: NodeAnim::None,
            materials: vec![nm],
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

fn build_cylinder_asset(radius: f32, height: f32, segs: u32, mat: Material) -> AssetData {
    let hh = height * 0.5;
    let mut vertices = Vec::with_capacity(((segs + 1) * 4 + 2) as usize);
    let mut indices = Vec::with_capacity((segs * 12) as usize);

    for i in 0..=segs {
        let u = (i as f32) / (segs as f32);
        let a = u * std::f32::consts::TAU;
        let (sa, ca) = a.sin_cos();
        let x = ca * radius;
        let z = sa * radius;
        vertices.push(Vertex {
            position: [x, -hh, z],
            normal: [ca, 0.0, sa],
            uv: [u, 1.0],
            ..Default::default()
        });
        vertices.push(Vertex {
            position: [x, hh, z],
            normal: [ca, 0.0, sa],
            uv: [u, 0.0],
            ..Default::default()
        });
    }
    for i in 0..segs {
        let b = i * 2;
        indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }

    let top_center = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, hh, 0.0],
        normal: [0.0, 1.0, 0.0],
        uv: [0.5, 0.5],
        ..Default::default()
    });
    let top_ring = vertices.len() as u32;
    for i in 0..=segs {
        let a = (i as f32) / (segs as f32) * std::f32::consts::TAU;
        let (sa, ca) = a.sin_cos();
        vertices.push(Vertex {
            position: [ca * radius, hh, sa * radius],
            normal: [0.0, 1.0, 0.0],
            uv: [ca * 0.5 + 0.5, sa * 0.5 + 0.5],
            ..Default::default()
        });
    }
    for i in 0..segs {
        indices.extend_from_slice(&[top_center, top_ring + i + 1, top_ring + i]);
    }

    let bot_center = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, -hh, 0.0],
        normal: [0.0, -1.0, 0.0],
        uv: [0.5, 0.5],
        ..Default::default()
    });
    let bot_ring = vertices.len() as u32;
    for i in 0..=segs {
        let a = (i as f32) / (segs as f32) * std::f32::consts::TAU;
        let (sa, ca) = a.sin_cos();
        vertices.push(Vertex {
            position: [ca * radius, -hh, sa * radius],
            normal: [0.0, -1.0, 0.0],
            uv: [ca * 0.5 + 0.5, sa * 0.5 + 0.5],
            ..Default::default()
        });
    }
    for i in 0..segs {
        indices.extend_from_slice(&[bot_center, bot_ring + i, bot_ring + i + 1]);
    }

    let bounds = AssetData::compute_bounds(&vertices);
    AssetData {
        name: "cylinder".to_string(),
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

pub(super) fn lua_add_group(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let opts = arg_table(&args, 1);

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = mgr.next_node_id;
    mgr.next_node_id = mgr.next_node_id.wrapping_add(1).max(1);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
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

    let world_node = scene.world.spawn(ModelId::INVALID, tf);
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
            model_id: ModelId::INVALID,
            owns_model: false,
            bounds: Bounds {
                min: [0.0; 3],
                max: [0.0; 3],
            },
            euler_deg,
            anim: NodeAnim::None,
            materials: Vec::new(),
        },
    );
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}


pub(super) fn lua_add_mesh(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected mesh table");
    };

    let Some(positions) = read_f32_array(opts, "positions") else {
        return vm::nil_err(lua, "expected positions array");
    };
    if positions.len() < 9 || positions.len() % 3 != 0 {
        return vm::nil_err(lua, "positions length must be a multiple of 3 (>= 9)");
    }
    let vert_count = positions.len() / 3;

    let normals = read_f32_array(opts, "normals");
    if let Some(ref n) = normals
        && n.len() != positions.len()
    {
        return vm::nil_err(lua, "normals length must match positions");
    }
    let uvs = read_f32_array(opts, "uvs");
    if let Some(ref u) = uvs
        && u.len() != vert_count * 2
    {
        return vm::nil_err(lua, "uvs length must be 2 * vertex count");
    }

    let indices = if let Some(idx) = read_u32_array(opts, "indices") {
        if idx.len() < 3 || idx.len() % 3 != 0 {
            return vm::nil_err(lua, "indices length must be a multiple of 3");
        }
        if idx.iter().any(|&i| (i as usize) >= vert_count) {
            return vm::nil_err(lua, "mesh index out of bounds");
        }
        idx
    } else {
        if vert_count % 3 != 0 {
            return vm::nil_err(lua, "non-indexed vertex count must be a multiple of 3");
        }
        (0..vert_count as u32).collect()
    };

    let mut vertices: Vec<Vertex> = (0..vert_count)
        .map(|i| Vertex {
            position: [positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]],
            normal: if let Some(ref n) = normals {
                [n[i * 3], n[i * 3 + 1], n[i * 3 + 2]]
            } else {
                [0.0, 0.0, 0.0]
            },
            uv: if let Some(ref u) = uvs {
                [u[i * 2], u[i * 2 + 1]]
            } else {
                [0.0, 0.0]
            },
            ..Default::default()
        })
        .collect();

    if normals.is_none() {
        for &tri in indices.as_chunks::<3>().0 {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            let p0 = Vec3::from_array(vertices[i0].position);
            let p1 = Vec3::from_array(vertices[i1].position);
            let p2 = Vec3::from_array(vertices[i2].position);
            let n = (p1 - p0).cross(p2 - p0);
            for idx in [i0, i1, i2] {
                vertices[idx].normal[0] += n.x;
                vertices[idx].normal[1] += n.y;
                vertices[idx].normal[2] += n.z;
            }
        }
        for v in &mut vertices {
            v.normal = Vec3::from_array(v.normal).normalize_or(Vec3::Y).to_array();
        }
    }

    let (msaa, texture_path) = {
        let mgr = mgr_rc.borrow();
        let Some(scene) = mgr.scenes.get(&scene_id) else {
            return vm::nil_err(lua, "invalid scene");
        };
        let tex = tbl_str(opts, "texture")
            .filter(|s| !s.is_empty())
            .map(|raw| mgr.resolve_path(&raw).to_string_lossy().into_owned());
        (scene.msaa_samples, tex)
    };

    let mut nm = NodeMaterial::from_material(Material {
        roughness: tbl_f32(opts, "roughness").unwrap_or(0.4).clamp(0.04, 1.0),
        metallic: tbl_f32(opts, "metallic").unwrap_or(0.0).clamp(0.0, 1.0),
        ..Default::default()
    });
    if texture_path.is_some() {
        nm.mat.albedo_texture = Some(0);
    }
    apply_material_opts(&mut nm, opts);

    let bounds = AssetData::compute_bounds(&vertices);
    let mut asset = AssetData {
        name: "mesh".to_string(),
        submeshes: vec![Submesh {
            first_index: 0,
            index_count: indices.len() as u32,
            material_index: 0,
        }],
        vertices,
        indices,
        materials: vec![nm.mat.clone()],
        bounds,
        ..Default::default()
    };
    if let Some(path) = texture_path {
        asset.textures.push(TextureSource {
            data: TextureData::FilePath(path),
            color_space: TextureColorSpace::Srgb,
        });
    }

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

    let world_node = scene.world.spawn(model_id, tf);
    if let Some(vis) = tbl_bool(opts, "visible") {
        scene.world.set_visible(world_node, vis);
    }
    if let Ok(Value::Integer(pid)) = opts.raw_get::<Value>("parent")
        && let Some(parent_node) = scene.nodes.get(&(pid as u32))
    {
        scene.world.set_parent(world_node, parent_node.world_node);
    }

    scene.retain_model(model_id);
    scene.nodes.insert(
        node_id,
        SceneNode {
            world_node,
            model_id,
            owns_model: true,
            bounds,
            euler_deg,
            anim: NodeAnim::None,
            materials: vec![nm],
        },
    );
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}


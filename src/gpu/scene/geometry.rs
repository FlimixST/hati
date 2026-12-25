use std::cell::RefCell;
use std::rc::Rc;

use glam::Vec3;
use mani::core::asset::{
    AssetData, Bounds, Material, Submesh, TextureColorSpace, TextureData, TextureSource, Vertex,
};
use mani::scene::world::ModelId;
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::SceneManager;
use super::anim::NodeAnim;
use super::lua_args::*;
use super::nodes::{NodeMaterial, NodeTransform, SceneNode};

const MESH_VERTICES_MAX: usize = 500_000;
const MESH_INDICES_MAX: usize = 1_500_000;

fn prepare_geometry_material(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    scene_id: u32,
    opts: Option<&mlua::Table>,
) -> Result<(u8, NodeMaterial, Option<String>), &'static str> {
    let (msaa, texture_path) = {
        let mgr = mgr_rc.borrow();
        let Some(scene) = mgr.scenes.get(&scene_id) else {
            return Err("invalid scene");
        };
        let tex = opts
            .and_then(|t| tbl_str(t, "texture"))
            .filter(|s| !s.is_empty())
            .map(|raw| mgr.resolve_path(&raw).to_string_lossy().into_owned());
        (scene.msaa_samples, tex)
    };

    let mut nm = NodeMaterial::from_material(Material {
        roughness: opts
            .and_then(|t| tbl_f32(t, "roughness"))
            .unwrap_or(0.4)
            .clamp(0.04, 1.0),
        metallic: opts
            .and_then(|t| tbl_f32(t, "metallic"))
            .unwrap_or(0.0)
            .clamp(0.0, 1.0),
        ..Default::default()
    });
    if texture_path.is_some() {
        nm.mat.albedo_texture = Some(0);
    }
    if let Some(opts) = opts {
        apply_material_opts(&mut nm, opts);
    }
    Ok((msaa, nm, texture_path))
}

pub(super) fn lua_add_primitive(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(kind) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected primitive kind");
    };
    let opts = arg_table(&args, 2);

    let (msaa, nm, texture_path) = match prepare_geometry_material(mgr_rc, scene_id, opts) {
        Ok(v) => v,
        Err(err) => return vm::nil_err(lua, err),
    };
    let mat = nm.mat.clone();

    let mut asset = match kind.as_str() {
        "box" => {
            let s = opts.and_then(|t| tbl_scale(t, "size")).unwrap_or(Vec3::ONE);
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
                    Some(v) => {
                        if let Some(s) = value_f32(&v) {
                            (s, s)
                        } else if let Value::Table(sz) = v {
                            let a = sz
                                .raw_get::<Value>(1)
                                .ok()
                                .and_then(|v| value_f32(&v))
                                .unwrap_or(10.0);
                            let b = sz
                                .raw_get::<Value>(2)
                                .ok()
                                .and_then(|v| value_f32(&v))
                                .unwrap_or(a);
                            (a, b)
                        } else {
                            (10.0, 10.0)
                        }
                    }
                    None => (10.0, 10.0),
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

    upload_geometry(mgr_rc, lua, scene_id, msaa, asset, nm, opts)
}

fn upload_geometry(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    scene_id: u32,
    msaa: u8,
    asset: AssetData,
    mut nm: NodeMaterial,
    opts: Option<&mlua::Table>,
) -> LuaResult<MultiValue> {
    let bounds = asset.bounds;
    if let Some(built_mat) = asset.materials.first() {
        nm.mat = built_mat.clone();
    }
    let model_id = match mgr_rc
        .borrow()
        .with_renderer(msaa, |dev, renderer| renderer.upload_model(dev, &asset))
    {
        Ok(id) => id,
        Err(err) => return vm::nil_err(lua, err),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = next_u32_id(&mut mgr.next_node_id);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        mgr.gpu.borrow_mut().unload_model(model_id);
        return vm::nil_err(lua, "invalid scene");
    };

    let (world_node, euler_deg) = NodeTransform::from_opts(opts).spawn(scene, model_id);
    scene.retain_model(model_id);
    scene.nodes.insert(
        node_id,
        SceneNode::new(
            world_node,
            model_id,
            None,
            bounds,
            euler_deg,
            NodeAnim::None,
            Rc::new(vec![nm]),
        ),
    );
    scene.bump();

    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

fn build_box_asset(w: f32, h: f32, d: f32, mat: Material) -> AssetData {
    let (hx, hy, hz) = (w * 0.5, h * 0.5, d * 0.5);
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [hx, -hy, -hz],
                [-hx, -hy, -hz],
                [-hx, hy, -hz],
                [hx, hy, -hz],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-hx, -hy, -hz],
                [-hx, -hy, hz],
                [-hx, hy, hz],
                [-hx, hy, -hz],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-hx, -hy, -hz],
                [hx, -hy, -hz],
                [hx, -hy, hz],
                [-hx, -hy, hz],
            ],
        ),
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
        Vertex {
            position: [-hx, 0.0, hz],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 1.0],
            ..Default::default()
        },
        Vertex {
            position: [hx, 0.0, hz],
            normal: [0.0, 1.0, 0.0],
            uv: [1.0, 1.0],
            ..Default::default()
        },
        Vertex {
            position: [hx, 0.0, -hz],
            normal: [0.0, 1.0, 0.0],
            uv: [1.0, 0.0],
            ..Default::default()
        },
        Vertex {
            position: [-hx, 0.0, -hz],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
            ..Default::default()
        },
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
    assert!(radius > 0.0);
    assert!(segs >= 3);
    assert!(rings >= 2);
    let mut vertices = Vec::with_capacity(((rings + 1) * (segs + 1)) as usize);
    let mut indices = Vec::with_capacity((rings * segs * 6) as usize);
    for r in 0..=rings {
        let v = (r as f32) / (rings as f32);
        let (st, ct) = if r == 0 {
            (0.0, 1.0)
        } else if r == rings {
            (0.0, -1.0)
        } else {
            (v * std::f32::consts::PI).sin_cos()
        };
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
            if r > 0 {
                indices.extend_from_slice(&[a, a + 1, b]);
            }
            if r + 1 < rings {
                indices.extend_from_slice(&[a + 1, b + 1, b]);
            }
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
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let opts = arg_table(&args, 1);

    let mut mgr = mgr_rc.borrow_mut();
    let node_id = next_u32_id(&mut mgr.next_node_id);

    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    let (world_node, euler_deg) = NodeTransform::from_opts(opts).spawn(scene, ModelId::INVALID);
    scene.nodes.insert(
        node_id,
        SceneNode::new(
            world_node,
            ModelId::INVALID,
            None,
            Bounds {
                min: [0.0; 3],
                max: [0.0; 3],
            },
            euler_deg,
            NodeAnim::None,
            Rc::new(Vec::new()),
        ),
    );
    scene.bump();
    Ok(MultiValue::from_vec(vec![Value::Integer(node_id as i32)]))
}

pub(super) fn lua_add_mesh(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected mesh table");
    };

    let positions = match read_f32_array(opts, "positions", MESH_VERTICES_MAX * 3) {
        Ok(Some(p)) => p,
        Ok(None) => return vm::nil_err(lua, "expected positions array"),
        Err(err) => return vm::nil_err(lua, err),
    };
    if positions.len() < 9 || positions.len() % 3 != 0 {
        return vm::nil_err(lua, "positions length must be a multiple of 3 (>= 9)");
    }
    let vert_count = positions.len() / 3;
    if vert_count > MESH_VERTICES_MAX {
        return vm::nil_err(lua, "mesh exceeds maximum vertex count");
    }

    let normals = match read_f32_array(opts, "normals", MESH_VERTICES_MAX * 3) {
        Ok(n) => n,
        Err(err) => return vm::nil_err(lua, err),
    };
    if let Some(ref n) = normals
        && n.len() != positions.len()
    {
        return vm::nil_err(lua, "normals length must match positions");
    }
    let uvs = match read_f32_array(opts, "uvs", MESH_VERTICES_MAX * 2) {
        Ok(u) => u,
        Err(err) => return vm::nil_err(lua, err),
    };
    if let Some(ref u) = uvs
        && u.len() != vert_count * 2
    {
        return vm::nil_err(lua, "uvs length must be 2 * vertex count");
    }

    let indices = match read_u32_array(opts, "indices", MESH_INDICES_MAX) {
        Ok(Some(idx)) => {
            if idx.len() < 3 || idx.len() % 3 != 0 {
                return vm::nil_err(lua, "indices length must be a multiple of 3");
            }
            if idx.iter().any(|&i| (i as usize) >= vert_count) {
                return vm::nil_err(lua, "mesh index out of bounds");
            }
            idx
        }
        Ok(None) => {
            if vert_count % 3 != 0 {
                return vm::nil_err(lua, "non-indexed vertex count must be a multiple of 3");
            }
            if vert_count > MESH_INDICES_MAX {
                return vm::nil_err(lua, "mesh exceeds maximum index count");
            }
            let Ok(vert_count_u32) = u32::try_from(vert_count) else {
                return vm::nil_err(lua, "mesh vertex count overflow");
            };
            (0..vert_count_u32).collect()
        }
        Err(err) => return vm::nil_err(lua, err),
    };
    let Ok(index_count) = u32::try_from(indices.len()) else {
        return vm::nil_err(lua, "mesh index count overflow");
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

    let (msaa, nm, texture_path) = match prepare_geometry_material(mgr_rc, scene_id, Some(opts)) {
        Ok(v) => v,
        Err(err) => return vm::nil_err(lua, err),
    };

    let bounds = AssetData::compute_bounds(&vertices);
    let mut asset = AssetData {
        name: "mesh".to_string(),
        submeshes: vec![Submesh {
            first_index: 0,
            index_count,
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

    upload_geometry(mgr_rc, lua, scene_id, msaa, asset, nm, Some(opts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sphere_triangles_are_outward_ccw_and_non_degenerate() {
        let asset = build_sphere_asset(0.5, 24, 16, Material::default());
        assert!(!asset.indices.is_empty());
        let (tris, rem) = asset.indices.as_chunks::<3>();
        assert!(rem.is_empty());
        for tri in tris {
            let p0 = Vec3::from_array(asset.vertices[tri[0] as usize].position);
            let p1 = Vec3::from_array(asset.vertices[tri[1] as usize].position);
            let p2 = Vec3::from_array(asset.vertices[tri[2] as usize].position);
            let cross = (p1 - p0).cross(p2 - p0);
            let center = (p0 + p1 + p2) / 3.0;
            assert!(
                cross.dot(center) > 0.0,
                "triangle {tri:?} is degenerate or inward-facing"
            );
        }

        let stride = 25usize;
        let south_start = 16 * stride;
        for v in &asset.vertices[..stride] {
            assert_eq!(v.position, [0.0, 0.5, 0.0]);
            assert_eq!(v.normal, [0.0, 1.0, 0.0]);
        }
        for v in &asset.vertices[south_start..] {
            assert_eq!(v.position, [0.0, -0.5, 0.0]);
            assert_eq!(v.normal, [0.0, -1.0, 0.0]);
        }
    }
}

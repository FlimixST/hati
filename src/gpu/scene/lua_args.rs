use glam::Vec3;
use mani::core::asset::{AlphaMode, ShadingModel};
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use super::nodes::NodeMaterial;
use crate::runtime::args::arg_num;
pub(super) use crate::runtime::args::{arg_str, ok_bool, tbl_bool, tbl_num, tbl_str};

const U32_ID_MAX: u32 = i32::MAX as u32;

pub(super) fn next_u32_id(counter: &mut u32) -> u32 {
    // Keep IDs within positive i32 range so Luau integer handles never wrap negative.
    let id = if *counter == 0 || *counter > U32_ID_MAX {
        1
    } else {
        *counter
    };
    *counter = if id >= U32_ID_MAX { 1 } else { id + 1 };
    id
}

pub(super) fn next_u64_id(counter: &mut u64) -> u64 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

pub(super) fn value_f32(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => {
            let f = *n as f32;
            f.is_finite().then_some(f)
        }
        Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

pub(super) fn value_u32(v: &Value) -> Option<u32> {
    match v {
        Value::Integer(i) if *i >= 0 => u32::try_from(*i).ok(),
        Value::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
            if *n <= f64::from(u32::MAX) {
                Some(*n as u32)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn arg_u32(args: &MultiValue, idx: usize) -> Option<u32> {
    value_u32(args.get(idx)?)
}

pub(super) fn arg_f32(args: &MultiValue, idx: usize) -> Option<f32> {
    arg_num(args, idx).and_then(|n| {
        let f = n as f32;
        f.is_finite().then_some(f)
    })
}

pub(super) fn arg_bool(args: &MultiValue, idx: usize) -> Option<bool> {
    match args.get(idx)? {
        Value::Boolean(b) => Some(*b),
        _ => None,
    }
}

pub(super) fn arg_table(args: &MultiValue, idx: usize) -> Option<&Table> {
    match args.get(idx)? {
        Value::Table(t) => Some(t),
        _ => None,
    }
}

pub(super) fn tbl_f32(tbl: &Table, key: &str) -> Option<f32> {
    tbl_num(tbl, key).and_then(|n| {
        let f = n as f32;
        f.is_finite().then_some(f)
    })
}

pub(super) fn tbl_u32(tbl: &Table, key: &str) -> Option<u32> {
    tbl.raw_get::<Value>(key).ok().and_then(|v| value_u32(&v))
}

pub(super) fn tbl_vec3(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let Value::Table(v) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let mut out = [0.0f32; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = value_f32(&v.raw_get::<Value>(i + 1).ok()?)?;
    }
    Some(out)
}

pub(super) fn vec3_table(lua: &Lua, v: [f32; 3]) -> LuaResult<Table> {
    let tbl = lua.create_table_with_capacity(3, 0)?;
    tbl.raw_set(1, f64::from(v[0]))?;
    tbl.raw_set(2, f64::from(v[1]))?;
    tbl.raw_set(3, f64::from(v[2]))?;
    Ok(tbl)
}

pub(super) fn tbl_rgba(tbl: &Table, key: &str) -> Option<[f32; 4]> {
    let Value::Table(v) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let r = value_f32(&v.raw_get::<Value>(1).ok()?)?;
    let g = value_f32(&v.raw_get::<Value>(2).ok()?)?;
    let b = value_f32(&v.raw_get::<Value>(3).ok()?)?;
    let a = v
        .raw_get::<Value>(4)
        .ok()
        .and_then(|val| value_f32(&val))
        .unwrap_or(255.0);
    Some([
        (r / 255.0).clamp(0.0, 1.0),
        (g / 255.0).clamp(0.0, 1.0),
        (b / 255.0).clamp(0.0, 1.0),
        (a / 255.0).clamp(0.0, 1.0),
    ])
}

pub(super) fn tbl_rgb(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let [r, g, b, _] = tbl_rgba(tbl, key)?;
    Some([r, g, b])
}

pub(super) fn apply_material_opts(nm: &mut NodeMaterial, opts: &Table) -> (bool, Option<bool>) {
    let mut changed = false;
    let mut blend_override = None;
    if let Some(c) = tbl_rgba(opts, "color") {
        nm.mat.base_color = c;
        changed = true;
    }
    if let Some(op) = tbl_f32(opts, "opacity") {
        nm.mat.base_color[3] = op.clamp(0.0, 1.0);
        changed = true;
    }
    let mut emissive_changed = false;
    if let Some(e) = tbl_rgb(opts, "emissive") {
        nm.emissive_rgb = e;
        emissive_changed = true;
    }
    if let Some(s) = tbl_f32(opts, "emissive_strength") {
        nm.emissive_strength = s.max(0.0);
        emissive_changed = true;
    }
    if emissive_changed {
        let s = nm.emissive_strength;
        nm.mat.emissive_color = [
            nm.emissive_rgb[0] * s,
            nm.emissive_rgb[1] * s,
            nm.emissive_rgb[2] * s,
        ];
        changed = true;
    }
    if let Some(r) = tbl_f32(opts, "roughness") {
        nm.mat.roughness = r.clamp(0.04, 1.0);
        changed = true;
    }
    if let Some(m) = tbl_f32(opts, "metallic") {
        nm.mat.metallic = m.clamp(0.0, 1.0);
        changed = true;
    }
    if let Some(unlit) = tbl_bool(opts, "unlit") {
        nm.mat.shading = if unlit {
            ShadingModel::Unlit
        } else {
            ShadingModel::Pbr
        };
        changed = true;
    }
    if let Some(ds) = tbl_bool(opts, "double_sided") {
        nm.mat.double_sided = ds;
        changed = true;
    }
    if let Some(cs) = tbl_bool(opts, "cast_shadow") {
        nm.mat.cast_shadow = cs;
        changed = true;
    }
    if let Some(rs) = tbl_bool(opts, "receive_shadow") {
        nm.mat.receive_shadow = rs;
        changed = true;
    }
    if let Some(tr) = tbl_bool(opts, "transparent") {
        nm.mat.alpha_mode = if tr {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };
        blend_override = Some(tr);
        changed = true;
    }
    if let Some(params) = tbl_custom_params(opts, "params") {
        nm.mat.custom_params = params;
        changed = true;
    }
    (changed, blend_override)
}

pub(super) fn tbl_custom_params(tbl: &Table, key: &str) -> Option<[[f32; 4]; 4]> {
    let Value::Table(arr) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let mut out = [[0.0f32; 4]; 4];
    let len = arr.raw_len();
    for i in 1..=len.min(16) {
        let Some(v) = arr.raw_get::<Value>(i).ok().and_then(|val| value_f32(&val)) else {
            continue;
        };
        let idx = i - 1;
        out[idx / 4][idx % 4] = v;
    }
    Some(out)
}

pub(super) fn tbl_scale(tbl: &Table, key: &str) -> Option<Vec3> {
    let val = tbl.raw_get::<Value>(key).ok()?;
    if let Some(s) = value_f32(&val) {
        return Some(Vec3::splat(s));
    }
    if matches!(val, Value::Table(_)) {
        return tbl_vec3(tbl, key).map(Vec3::from_array);
    }
    None
}

pub(super) fn read_f32_array(
    tbl: &Table,
    key: &str,
    max_len: usize,
) -> Result<Option<Vec<f32>>, &'static str> {
    let Ok(Value::Table(arr)) = tbl.raw_get::<Value>(key) else {
        return Ok(None);
    };
    let len = arr.raw_len();
    if len > max_len {
        return Err("array exceeds maximum length");
    }
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let Ok(val) = arr.raw_get::<Value>(i) else {
            return Ok(None);
        };
        let Some(f) = value_f32(&val) else {
            return Ok(None);
        };
        out.push(f);
    }
    Ok(Some(out))
}

pub(super) fn read_u32_array(
    tbl: &Table,
    key: &str,
    max_len: usize,
) -> Result<Option<Vec<u32>>, &'static str> {
    let Ok(Value::Table(arr)) = tbl.raw_get::<Value>(key) else {
        return Ok(None);
    };
    let len = arr.raw_len();
    if len > max_len {
        return Err("array exceeds maximum length");
    }
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let Ok(val) = arr.raw_get::<Value>(i) else {
            return Ok(None);
        };
        let Some(u) = value_u32(&val) else {
            return Ok(None);
        };
        out.push(u);
    }
    Ok(Some(out))
}

use glam::Vec3;
use mani::core::asset::{AlphaMode, ShadingModel};
use mlua::{MultiValue, Result as LuaResult, Table, Value};

use super::nodes::NodeMaterial;

pub(super) fn ok_bool(v: bool) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Boolean(v)]))
}

pub(super) fn arg_u32(args: &[Value], idx: usize) -> Option<u32> {
    match args.get(idx)? {
        Value::Integer(i) if *i >= 0 => u32::try_from(*i).ok(),
        Value::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Some(*n as u32),
        _ => None,
    }
}

pub(super) fn arg_f32(args: &[Value], idx: usize) -> Option<f32> {
    match args.get(idx)? {
        Value::Number(n) if n.is_finite() => Some(*n as f32),
        Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

pub(super) fn arg_str(args: &[Value], idx: usize) -> Option<String> {
    match args.get(idx)? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

pub(super) fn arg_bool(args: &[Value], idx: usize) -> Option<bool> {
    match args.get(idx)? {
        Value::Boolean(b) => Some(*b),
        _ => None,
    }
}

pub(super) fn arg_table(args: &[Value], idx: usize) -> Option<&Table> {
    match args.get(idx)? {
        Value::Table(t) => Some(t),
        _ => None,
    }
}

pub(super) fn tbl_f32(tbl: &Table, key: &str) -> Option<f32> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Number(n) if n.is_finite() => Some(n as f32),
        Value::Integer(i) => Some(i as f32),
        _ => None,
    }
}

pub(super) fn tbl_bool(tbl: &Table, key: &str) -> Option<bool> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Boolean(b) => Some(b),
        _ => None,
    }
}

pub(super) fn tbl_str(tbl: &Table, key: &str) -> Option<String> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

pub(super) fn tbl_vec3(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let Value::Table(v) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let mut out = [0.0f32; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = match v.raw_get::<Value>(i + 1).ok()? {
            Value::Number(n) if n.is_finite() => n as f32,
            Value::Integer(n) => n as f32,
            _ => return None,
        };
    }
    Some(out)
}

pub(super) fn tbl_rgb(tbl: &Table, key: &str) -> Option<[f32; 3]> {
    let raw = tbl_vec3(tbl, key)?;
    // Accept either 0..255 (matching @hati/ui color) or 0..1 normalized floats.
    if raw[0] > 1.0 || raw[1] > 1.0 || raw[2] > 1.0 {
        Some([
            (raw[0] / 255.0).clamp(0.0, 1.0),
            (raw[1] / 255.0).clamp(0.0, 1.0),
            (raw[2] / 255.0).clamp(0.0, 1.0),
        ])
    } else {
        Some([
            raw[0].clamp(0.0, 1.0),
            raw[1].clamp(0.0, 1.0),
            raw[2].clamp(0.0, 1.0),
        ])
    }
}

pub(super) fn tbl_rgba(tbl: &Table, key: &str) -> Option<[f32; 4]> {
    let Value::Table(v) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let mut raw = [0.0f32; 4];
    for (i, slot) in raw.iter_mut().take(3).enumerate() {
        *slot = match v.raw_get::<Value>(i + 1).ok()? {
            Value::Number(n) if n.is_finite() => n as f32,
            Value::Integer(n) => n as f32,
            _ => return None,
        };
    }
    let has_alpha = match v.raw_get::<Value>(4).ok() {
        Some(Value::Number(n)) if n.is_finite() => {
            raw[3] = n as f32;
            true
        }
        Some(Value::Integer(n)) => {
            raw[3] = n as f32;
            true
        }
        _ => false,
    };
    let is_byte = raw[0] > 1.0 || raw[1] > 1.0 || raw[2] > 1.0 || (has_alpha && raw[3] > 1.0);
    if is_byte {
        Some([
            (raw[0] / 255.0).clamp(0.0, 1.0),
            (raw[1] / 255.0).clamp(0.0, 1.0),
            (raw[2] / 255.0).clamp(0.0, 1.0),
            if has_alpha {
                (raw[3] / 255.0).clamp(0.0, 1.0)
            } else {
                1.0
            },
        ])
    } else {
        Some([
            raw[0].clamp(0.0, 1.0),
            raw[1].clamp(0.0, 1.0),
            raw[2].clamp(0.0, 1.0),
            if has_alpha {
                raw[3].clamp(0.0, 1.0)
            } else {
                1.0
            },
        ])
    }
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
        let v = match arr.raw_get::<Value>(i).ok()? {
            Value::Number(n) if n.is_finite() => n as f32,
            Value::Integer(n) => n as f32,
            _ => continue,
        };
        let idx = i - 1;
        out[idx / 4][idx % 4] = v;
    }
    Some(out)
}

pub(super) fn tbl_scale(tbl: &Table, key: &str) -> Option<Vec3> {
    match tbl.raw_get::<Value>(key).ok()? {
        Value::Number(n) if n.is_finite() => Some(Vec3::splat(n as f32)),
        Value::Integer(i) => Some(Vec3::splat(i as f32)),
        Value::Table(_) => tbl_vec3(tbl, key).map(Vec3::from_array),
        _ => None,
    }
}


pub(super) fn read_f32_array(tbl: &Table, key: &str) -> Option<Vec<f32>> {
    let Value::Table(arr) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let len = arr.raw_len();
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let v = match arr.raw_get::<Value>(i).ok()? {
            Value::Number(n) if n.is_finite() => n as f32,
            Value::Integer(n) => n as f32,
            _ => return None,
        };
        out.push(v);
    }
    Some(out)
}

pub(super) fn read_u32_array(tbl: &Table, key: &str) -> Option<Vec<u32>> {
    let Value::Table(arr) = tbl.raw_get::<Value>(key).ok()? else {
        return None;
    };
    let len = arr.raw_len();
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let v = match arr.raw_get::<Value>(i).ok()? {
            Value::Integer(n) if n >= 0 => u32::try_from(n).ok()?,
            Value::Number(n) if n.is_finite() && n >= 0.0 && n.fract() == 0.0 => n as u32,
            _ => return None,
        };
        out.push(v);
    }
    Some(out)
}


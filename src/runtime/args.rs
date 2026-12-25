use mlua::{MultiValue, Result as LuaResult, Table, Value};

pub(crate) fn ok_bool(v: bool) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Boolean(v)]))
}

pub(crate) fn arg_i32(args: &MultiValue, idx: usize, min: i32, max: i32) -> Option<i32> {
    let v = arg_num(args, idx)?;
    if v.fract() != 0.0 || v < f64::from(min) || v > f64::from(max) {
        return None;
    }
    Some(v as i32)
}

pub(crate) fn arg_num(args: &MultiValue, idx: usize) -> Option<f64> {
    match args.get(idx)? {
        Value::Number(n) if n.is_finite() => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

pub(crate) fn arg_str(args: &MultiValue, idx: usize) -> Option<String> {
    match args.get(idx)? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

// Shared helper for Luau binding modules.
#[allow(dead_code)]
pub(crate) fn arg_bool(args: &MultiValue, idx: usize) -> Option<bool> {
    match args.get(idx)? {
        Value::Boolean(b) => Some(*b),
        _ => None,
    }
}

pub(crate) fn tbl_str(tbl: &Table, key: &str) -> Option<String> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::String(s)) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

pub(crate) fn tbl_bool(tbl: &Table, key: &str) -> Option<bool> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Boolean(b)) => Some(b),
        _ => None,
    }
}

pub(crate) fn tbl_num(tbl: &Table, key: &str) -> Option<f64> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) if n.is_finite() => Some(n),
        Ok(Value::Integer(i)) => Some(i as f64),
        _ => None,
    }
}

// Shared helper for Luau binding modules.
#[allow(dead_code)]
pub(crate) fn tbl_i32(tbl: &Table, key: &str, min: i32, max: i32) -> Option<i32> {
    let v = tbl_num(tbl, key)?;
    if v.fract() != 0.0 || v < f64::from(min) || v > f64::from(max) {
        return None;
    }
    Some(v as i32)
}

use mlua::{Lua, LuaSerdeExt, MultiValue, Result as LuaResult, SerializeOptions, Table, Value};
use serde_json::Value as JsonValue;

use crate::runtime::vm;

const MAX_DEPTH: u32 = 64;

pub fn create_module(lua: &Lua) -> LuaResult<Table> {
    let table = lua.create_table()?;
    table.set("encode", lua.create_function(lua_encode)?)?;
    table.set("decode", lua.create_function(lua_decode)?)?;
    Ok(table)
}

fn lua_decode(lua: &Lua, value: Value) -> LuaResult<MultiValue> {
    let Value::String(input) = value else {
        return vm::nil_err(lua, "expected a json string");
    };
    let parsed: JsonValue = match serde_json::from_slice(&input.as_bytes()) {
        Ok(v) => v,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };
    if !within_depth(&parsed, 0) {
        return vm::nil_err(lua, "JsonTooDeep");
    }
    let opts = SerializeOptions::new()
        .set_array_metatable(false)
        .serialize_unit_to_null(false);
    match lua.to_value_with(&parsed, opts) {
        Ok(v) => Ok(MultiValue::from_vec(vec![v])),
        Err(err) => vm::nil_err(lua, err.to_string()),
    }
}

fn within_depth(value: &JsonValue, depth: u32) -> bool {
    depth < MAX_DEPTH
        && match value {
            JsonValue::Array(items) => items.iter().all(|v| within_depth(v, depth + 1)),
            JsonValue::Object(map) => map.values().all(|v| within_depth(v, depth + 1)),
            _ => true,
        }
}

fn lua_encode(lua: &Lua, value: Value) -> LuaResult<MultiValue> {
    let mut out = Vec::with_capacity(64);
    if let Err(msg) = write_lua_value(&mut out, &value, 0) {
        return vm::nil_err(lua, msg);
    }
    let s = lua.create_string(&out)?;
    Ok(MultiValue::from_vec(vec![Value::String(s)]))
}

fn write_lua_value(out: &mut Vec<u8>, value: &Value, depth: u32) -> Result<(), &'static str> {
    if depth >= MAX_DEPTH {
        return Err("JsonTooDeep");
    }
    match value {
        Value::String(s) => write_json_string(out, s)?,
        Value::Table(tbl) => {
            if let Some(len) = lua_array_len(tbl) {
                out.push(b'[');
                for i in 1..=len {
                    if i > 1 {
                        out.push(b',');
                    }
                    let item = tbl.raw_get::<Value>(i).unwrap_or(Value::Nil);
                    write_lua_value(out, &item, depth + 1)?;
                }
                out.push(b']');
            } else {
                out.push(b'{');
                let mut first = true;
                for pair in tbl.pairs::<Value, Value>() {
                    let Ok((k, v)) = pair else { continue };
                    if let Value::String(ks) = k {
                        if !first {
                            out.push(b',');
                        }
                        first = false;
                        write_json_string(out, &ks)?;
                        out.push(b':');
                        write_lua_value(out, &v, depth + 1)?;
                    }
                }
                out.push(b'}');
            }
        }
        Value::Boolean(_) | Value::Integer(_) | Value::Number(_) => {
            serde_json::to_writer(out, value).map_err(|_| "JsonEncodeFailed")?;
        }
        _ => out.extend_from_slice(b"null"),
    }
    Ok(())
}

fn lua_array_len(tbl: &Table) -> Option<usize> {
    let mut count: usize = 0;
    let mut max_key: usize = 0;
    for pair in tbl.pairs::<Value, Value>() {
        let Ok((k, _)) = pair else { return None };
        let n = match k {
            Value::Integer(i) => i as f64,
            Value::Number(f) => f,
            _ => return None,
        };
        if !n.is_finite() || n < 1.0 || n.fract() != 0.0 || n > 1e9 {
            return None;
        }
        let idx = n as usize;
        if idx > max_key {
            max_key = idx;
        }
        count += 1;
    }
    if count > 0 && count == max_key {
        Some(max_key)
    } else {
        None
    }
}

fn write_json_string(out: &mut Vec<u8>, value: &mlua::String) -> Result<(), &'static str> {
    let text = value.to_str().map_err(|_| "InvalidUtf8")?;
    serde_json::to_writer(out, &*text).map_err(|_| "JsonEncodeFailed")
}

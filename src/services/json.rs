use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};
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
    match json_to_lua(lua, &parsed, 0) {
        Ok(v) => Ok(MultiValue::from_vec(vec![v])),
        Err(msg) => vm::nil_err(lua, msg),
    }
}

fn json_to_lua(lua: &Lua, value: &JsonValue, depth: u32) -> Result<Value, String> {
    if depth >= MAX_DEPTH {
        return Err("JsonTooDeep".to_string());
    }
    match value {
        JsonValue::Null => Ok(Value::Nil),
        JsonValue::Bool(b) => Ok(Value::Boolean(*b)),
        JsonValue::Number(n) => Ok(Value::Number(n.as_f64().unwrap_or(0.0))),
        JsonValue::String(s) => lua
            .create_string(s.as_bytes())
            .map(Value::String)
            .map_err(|e| e.to_string()),
        JsonValue::Array(arr) => {
            let tbl = lua
                .create_table_with_capacity(arr.len(), 0)
                .map_err(|e| e.to_string())?;
            for (i, item) in arr.iter().enumerate() {
                let v = json_to_lua(lua, item, depth + 1)?;
                tbl.raw_set(i + 1, v).map_err(|e| e.to_string())?;
            }
            Ok(Value::Table(tbl))
        }
        JsonValue::Object(map) => {
            let tbl = lua
                .create_table_with_capacity(0, map.len())
                .map_err(|e| e.to_string())?;
            for (k, v) in map {
                let lv = json_to_lua(lua, v, depth + 1)?;
                tbl.raw_set(k.as_str(), lv).map_err(|e| e.to_string())?;
            }
            Ok(Value::Table(tbl))
        }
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
        Value::Nil => out.extend_from_slice(b"null"),
        Value::Boolean(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Integer(n) => {
            use std::io::Write;
            let _ = write!(out, "{n}");
        }
        Value::Number(val) => {
            use std::io::Write;
            if !val.is_finite() {
                out.extend_from_slice(b"null");
                return Ok(());
            }
            if val.fract() == 0.0 && (-9_007_199_254_740_992.0..=9_007_199_254_740_992.0).contains(val)
            {
                let n = *val as i64;
                let _ = write!(out, "{n}");
            } else {
                let _ = write!(out, "{val}");
            }
        }
        Value::String(s) => write_json_string(out, &s.as_bytes()),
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
                        write_json_string(out, &ks.as_bytes());
                        out.push(b':');
                        write_lua_value(out, &v, depth + 1)?;
                    }
                }
                out.push(b'}');
            }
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

fn write_json_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'"');
    for &ch in bytes {
        match ch {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            0x00..=0x1f => {
                use std::io::Write;
                let _ = write!(out, "\\u{ch:04x}");
            }
            _ => out.push(ch),
        }
    }
    out.push(b'"');
}

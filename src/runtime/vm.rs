use mlua::{Function, IntoLuaMulti, Lua, MultiValue, RegistryKey, Result as LuaResult, Value};

/// Strips UTF-8 BOM and a leading shebang line before compiling Luau source.
pub(crate) fn strip_header(source: &str) -> &str {
    let s = source.strip_prefix('\u{feff}').unwrap_or(source);
    if s.starts_with("#!") {
        match s.find('\n') {
            Some(pos) => &s[pos..],
            None => "",
        }
    } else {
        s
    }
}

/// Returns `(nil, message)` matching the hati Luau error tuple convention.
pub fn nil_err(lua: &Lua, msg: impl AsRef<str>) -> LuaResult<MultiValue> {
    let s = lua.create_string(msg.as_ref())?;
    Ok(MultiValue::from_vec(vec![Value::Nil, Value::String(s)]))
}

/// Invokes a stored registry callback, logging errors instead of unwinding into the event loop.
pub fn call_registry(lua: &Lua, key: &RegistryKey, args: impl IntoLuaMulti, label: &str) -> bool {
    let func = match lua.registry_value::<Function>(key) {
        Ok(f) => f,
        Err(err) => {
            log::error!("{label}: registry lookup failed: {err}");
            return false;
        }
    };
    if let Err(err) = func.call::<()>(args) {
        log::error!("{label}: {err}");
        return false;
    }
    true
}

/// Loads a Luau chunk into a callable function without running it.
pub fn load_chunk(lua: &Lua, source: &str, name: &str) -> LuaResult<Function> {
    let clean = strip_header(source);
    lua.load(clean).set_name(name).into_function()
}

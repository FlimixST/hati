use std::rc::Rc;

use mlua::{Lua, RegistryKey, Table, Value};

pub mod audio;
pub mod audio_monitor;
pub mod dbus;
pub mod fs;
pub mod ipc;
pub mod json;
pub mod net;
pub mod process;
pub mod time;

pub use audio::AudioService;
pub use dbus::DbusService;
pub use fs::FsService;
pub use ipc::IpcService;
pub use net::NetService;
pub use process::ProcessService;
pub use time::TimeService;

pub(crate) fn next_id(counter: &mut u32) -> u32 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

pub(crate) fn next_id_u64(counter: &mut u64) -> u64 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

pub(crate) fn read_hook(lua: &Lua, opts: Option<&Table>, name: &str) -> Option<Rc<RegistryKey>> {
    let tbl = opts?;
    let Ok(Value::Function(func)) = tbl.get::<Value>(name) else {
        return None;
    };
    lua.create_registry_value(func).ok().map(Rc::new)
}

pub(crate) fn remove_rc_key(lua: &Lua, key: Rc<RegistryKey>) {
    if let Ok(key) = Rc::try_unwrap(key) {
        let _ = lua.remove_registry_value(key);
    }
}

pub(crate) fn lua_to_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

pub(crate) fn lua_to_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Integer(i) => Some(i64::from(*i)),
        Value::Number(n)
            if n.is_finite()
                && n.fract() == 0.0
                && *n >= i64::MIN as f64
                && *n <= i64::MAX as f64 =>
        {
            Some(*n as i64)
        }
        _ => None,
    }
}

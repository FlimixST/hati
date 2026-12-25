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
        // i64::MAX rounds up to 2^63 in f64, so use strict upper bound.
        Value::Number(n)
            if n.is_finite()
                && n.fract() == 0.0
                && *n >= i64::MIN as f64
                && *n < (i64::MAX as f64) =>
        {
            Some(*n as i64)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_to_i64_rejects_two_pow_63_and_accepts_bounds() {
        assert_eq!(lua_to_i64(&Value::Number(9223372036854775808.0)), None);
        assert_eq!(lua_to_i64(&Value::Number(i64::MAX as f64)), None);
        assert_eq!(lua_to_i64(&Value::Number(i64::MIN as f64)), Some(i64::MIN));
        assert_eq!(lua_to_i64(&Value::Number(42.0)), Some(42));
        assert_eq!(lua_to_i64(&Value::Number(1.5)), None);
        assert_eq!(lua_to_i64(&Value::Number(f64::NAN)), None);
        assert_eq!(lua_to_i64(&Value::Number(f64::INFINITY)), None);
        assert_eq!(lua_to_i64(&Value::Integer(-7)), Some(-7));
    }
}

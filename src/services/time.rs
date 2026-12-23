use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};

use crate::runtime::{Reactor, ReactorEvent, TimerToken, vm};

struct TimerEntry {
    token: TimerToken,
    one_shot: bool,
    callback: Rc<RegistryKey>,
}

struct TimeInner {
    reactor: Rc<RefCell<Reactor>>,
    by_id: HashMap<u32, TimerEntry>,
    by_token: HashMap<TimerToken, u32>,
    next_id: u32,
}

impl TimeInner {
    fn schedule(&mut self, lua: &Lua, ms: u32, one_shot: bool, cb: mlua::Function) -> LuaResult<u32> {
        let key = Rc::new(lua.create_registry_value(cb)?);
        let delay = Duration::from_millis(ms as u64);
        let interval = if one_shot { None } else { Some(delay) };
        let token = self.reactor.borrow_mut().add_timer(delay, interval);

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }

        self.by_token.insert(token, id);
        self.by_id.insert(
            id,
            TimerEntry {
                token,
                one_shot,
                callback: key,
            },
        );
        Ok(id)
    }

    fn cancel_by_id(&mut self, id: u32) {
        if let Some(entry) = self.by_id.remove(&id) {
            self.by_token.remove(&entry.token);
            self.reactor.borrow_mut().cancel_timer(entry.token);
        }
    }
}

pub struct TimeService {
    // Separate RefCell from Runtime's outer borrow so timer callbacks can re-entrantly call time APIs.
    inner: Rc<RefCell<TimeInner>>,
}

impl TimeService {
    pub fn new(reactor: Rc<RefCell<Reactor>>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(TimeInner {
                reactor,
                by_id: HashMap::new(),
                by_token: HashMap::new(),
                next_id: 1,
            })),
        }
    }

    pub fn create_module(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&this.borrow().inner);
        let table = lua.create_table()?;

        table.set("now", lua.create_function(|_, ()| Ok(monotonic_ms()))?)?;

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "every",
                lua.create_function(move |lua, (ms, cb): (Value, Value)| {
                    lua_schedule(&inner_c, lua, ms, cb, false)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "after",
                lua.create_function(move |lua, (ms, cb): (Value, Value)| {
                    lua_schedule(&inner_c, lua, ms, cb, true)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "cancel",
                lua.create_function(move |_, id: Value| {
                    if let Some(id) = parse_positive_i32(&id) {
                        inner_c.borrow_mut().cancel_by_id(id as u32);
                    }
                    Ok(())
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&mut self, lua: &Lua, event: ReactorEvent) -> bool {
        let ReactorEvent::Timer { token } = event else {
            return false;
        };

        let fired = {
            let mut inner = self.inner.borrow_mut();
            let Some(&id) = inner.by_token.get(&token) else {
                return false;
            };
            let Some(entry) = inner.by_id.get(&id) else {
                inner.by_token.remove(&token);
                return false;
            };
            let one_shot = entry.one_shot;
            let callback = Rc::clone(&entry.callback);
            if one_shot {
                inner.by_token.remove(&token);
                inner.by_id.remove(&id);
            }
            (id, one_shot, callback)
        };

        let (id, one_shot, callback) = fired;
        let ok = vm::call_registry(lua, &callback, (), "timer");
        if !one_shot && !ok {
            self.inner.borrow_mut().cancel_by_id(id);
        }
        true
    }

    pub fn shutdown(&mut self) {
        let mut inner = self.inner.borrow_mut();
        let tokens: Vec<TimerToken> = inner.by_id.values().map(|e| e.token).collect();
        inner.by_id.clear();
        inner.by_token.clear();
        let mut reactor = inner.reactor.borrow_mut();
        for token in tokens {
            reactor.cancel_timer(token);
        }
    }
}

fn lua_schedule(
    inner: &Rc<RefCell<TimeInner>>,
    lua: &Lua,
    ms: Value,
    cb: Value,
    one_shot: bool,
) -> LuaResult<MultiValue> {
    let Some(ms) = parse_positive_i32(&ms) else {
        return vm::nil_err(lua, "expected positive delay in milliseconds");
    };
    let Value::Function(func) = cb else {
        return vm::nil_err(lua, "expected a callback function");
    };
    let id = inner.borrow_mut().schedule(lua, ms as u32, one_shot, func)?;
    Ok(MultiValue::from_vec(vec![Value::Number(id as f64)]))
}

fn parse_positive_i32(value: &Value) -> Option<i32> {
    let n = match *value {
        Value::Integer(i) => i as f64,
        Value::Number(f) => f,
        _ => return None,
    };
    if !n.is_finite() || n < 1.0 || n > i32::MAX as f64 {
        return None;
    }
    Some(n as i32)
}

fn monotonic_ms() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid stack-allocated timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0.0;
    }
    (ts.tv_sec as f64) * 1000.0 + (ts.tv_nsec as f64) / 1_000_000.0
}

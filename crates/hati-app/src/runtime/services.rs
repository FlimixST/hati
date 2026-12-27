//! Luau bindings for `@hati/time`, `@hati/json`, `@hati/fs`, `@hati/net`,
//! `@hati/process`, `@hati/ipc`, `@hati/dbus`, and `@hati/audio`.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use hati_services::{
    BusKind, DbusValue, ExportMethodMeta, ExportPropMeta, HttpMethod, HttpRequest, IpcConnId,
    IpcServerId, MixerSnapshot, MonitorConfig, MonitorSource, ProcessId, SignalFilterSpec,
    SpawnOptions, SpectrumFrame, fs as svc_fs,
};
use mlua::{Function, Lua, LuaSerdeExt, Table, UserData, UserDataMethods, Value};

use crate::runtime::{
    DbusExportCallbacks, ProcessCallbacks, SharedHost, SharedVm, TimerEntry,
    duration_from_ms_clamped,
};

pub fn create_time_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        t.set(
            "now",
            lua.create_function(move |_, ()| Ok(host.borrow().elapsed_ms()))?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "after",
            lua.create_function(move |lua, (delay_ms, cb): (f64, Function)| {
                let delay = duration_from_ms_clamped(delay_ms);
                let token = host.borrow_mut().reactor.add_timer(delay, None);
                let key = lua.create_registry_value(cb)?;
                let mut v = vm.borrow_mut();
                let id = v.alloc_timer_id();
                v.timer_by_token.insert(token, id);
                v.timers.insert(
                    id,
                    TimerEntry {
                        token,
                        callback: key,
                        repeating: false,
                    },
                );
                Ok(id)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "every",
            lua.create_function(move |lua, (interval_ms, cb): (f64, Function)| {
                let interval = duration_from_ms_clamped(interval_ms);
                let token = host
                    .borrow_mut()
                    .reactor
                    .add_timer(interval, Some(interval));
                let key = lua.create_registry_value(cb)?;
                let mut v = vm.borrow_mut();
                let id = v.alloc_timer_id();
                v.timer_by_token.insert(token, id);
                v.timers.insert(
                    id,
                    TimerEntry {
                        token,
                        callback: key,
                        repeating: true,
                    },
                );
                Ok(id)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "cancel",
            lua.create_function(move |_, id: u32| {
                let token = {
                    let mut v = vm.borrow_mut();
                    v.timers.remove(&id).map(|entry| {
                        v.timer_by_token.remove(&entry.token);
                        entry.token
                    })
                };
                if let Some(tok) = token {
                    Ok(host.borrow_mut().reactor.cancel_timer(tok))
                } else {
                    Ok(false)
                }
            })?,
        )?;
    }

    Ok(t)
}

pub fn create_json_module(lua: &Lua) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    t.set(
        "encode",
        lua.create_function(|_, val: Value| {
            let json_val: serde_json::Value = serde_json::to_value(&val)
                .map_err(|e| mlua::Error::RuntimeError(format!("json encode failed: {e}")))?;
            serde_json::to_string(&json_val)
                .map_err(|e| mlua::Error::RuntimeError(format!("json encode failed: {e}")))
        })?,
    )?;

    t.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let parsed: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(format!("json decode failed: {e}")))?;
            lua.to_value(&parsed)
        })?,
    )?;

    Ok(t)
}

pub fn create_fs_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    t.set(
        "read",
        lua.create_function(|lua, path: String| {
            match svc_fs::read_file(&path, svc_fs::READ_BYTES_MAX) {
                Ok(bytes) => Ok((Value::String(lua.create_string(&bytes)?), None)),
                Err(err) => Ok((Value::Nil, Some(err.to_string()))),
            }
        })?,
    )?;

    t.set(
        "env",
        lua.create_function(|_, name: String| Ok(std::env::var(name).ok()))?,
    )?;

    t.set(
        "cwd",
        lua.create_function(|_, ()| match std::env::current_dir() {
            Ok(p) => Ok((Some(p.to_string_lossy().into_owned()), None)),
            Err(err) => Ok((None, Some(err.to_string()))),
        })?,
    )?;

    t.set(
        "statvfs",
        lua.create_function(|lua, path: String| match svc_fs::statvfs(&path) {
            Ok(sp) => {
                let tbl = lua.create_table()?;
                tbl.set("total", sp.total)?;
                tbl.set("used", sp.used)?;
                tbl.set("avail", sp.avail)?;
                tbl.set("free", sp.free)?;
                Ok((Value::Table(tbl), None))
            }
            Err(err) => Ok((Value::Nil, Some(err.to_string()))),
        })?,
    )?;

    t.set(
        "write",
        lua.create_function(|_, (path, data): (String, mlua::String)| {
            match svc_fs::write_file(&path, &data.as_bytes()) {
                Ok(()) => Ok((true, None)),
                Err(err) => Ok((false, Some(err.to_string()))),
            }
        })?,
    )?;

    t.set(
        "append",
        lua.create_function(|_, (path, data): (String, mlua::String)| {
            match svc_fs::append_file(&path, &data.as_bytes()) {
                Ok(()) => Ok((true, None)),
                Err(err) => Ok((false, Some(err.to_string()))),
            }
        })?,
    )?;

    t.set(
        "exists",
        lua.create_function(|_, path: String| Ok(svc_fs::exists(&path)))?,
    )?;

    t.set(
        "stat",
        lua.create_function(|lua, path: String| match svc_fs::stat(&path) {
            Ok(st) => {
                let tbl = lua.create_table()?;
                tbl.set("kind", st.kind.as_str())?;
                tbl.set("size", st.size)?;
                tbl.set("mtime", st.mtime)?;
                Ok((Value::Table(tbl), None))
            }
            Err(err) => Ok((Value::Nil, Some(err.to_string()))),
        })?,
    )?;

    t.set(
        "list",
        lua.create_function(|lua, path: String| match svc_fs::list_dir(&path) {
            Ok(entries) => {
                let tbl = lua.create_table()?;
                for (i, name) in entries.into_iter().enumerate() {
                    tbl.set(i + 1, name)?;
                }
                Ok((Value::Table(tbl), None))
            }
            Err(err) => Ok((Value::Nil, Some(err.to_string()))),
        })?,
    )?;

    t.set(
        "mkdir",
        lua.create_function(|_, path: String| match svc_fs::mkdir_all(&path) {
            Ok(()) => Ok((true, None)),
            Err(err) => Ok((false, Some(err.to_string()))),
        })?,
    )?;

    t.set(
        "remove",
        lua.create_function(|_, path: String| match svc_fs::remove_path(&path) {
            Ok(()) => Ok((true, None)),
            Err(err) => Ok((false, Some(err.to_string()))),
        })?,
    )?;

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "watch",
            lua.create_function(move |lua, (path, cb): (String, Function)| {
                let wid = {
                    let mut h = host.borrow_mut();
                    let h_ref = &mut *h;
                    match h_ref.fs_watcher.add_watch(&mut h_ref.reactor, &path) {
                        Ok(id) => id,
                        Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                    }
                };
                let key = lua.create_registry_value(cb)?;
                vm.borrow_mut().fs_watches.insert(wid, key);

                let host_u = Rc::clone(&host);
                let vm_u = Rc::clone(&vm);
                let unwatch = lua.create_function(move |_, ()| {
                    vm_u.borrow_mut().fs_watches.remove(&wid);
                    host_u.borrow_mut().fs_watcher.remove_watch(wid);
                    Ok(())
                })?;
                Ok((Value::Function(unwatch), None))
            })?,
        )?;
    }

    Ok(t)
}

pub fn create_net_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    t.set(
        "request",
        lua.create_function(move |lua, (opts, cb): (Table, Function)| {
            let url = opts.get::<String>("url")?;
            let method_str = opts
                .get::<Option<String>>("method")?
                .unwrap_or_else(|| "GET".to_string());
            let method = match HttpMethod::parse(&method_str) {
                Ok(m) => m,
                Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
            };
            let body = opts
                .get::<Option<mlua::String>>("body")?
                .map(|s| s.as_bytes().to_vec());
            let mut headers = Vec::new();
            if let Ok(hdr_tbl) = opts.get::<Table>("headers") {
                for (k, v) in hdr_tbl.pairs::<String, String>().flatten() {
                    headers.push((k, v));
                }
            }
            let timeout = opts
                .get::<Option<u64>>("timeout_ms")?
                .map(Duration::from_millis);

            let req = HttpRequest {
                method,
                url,
                body,
                headers,
                timeout,
            };
            let id = match host.borrow_mut().http.send(req) {
                Ok(id) => id,
                Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
            };
            let key = lua.create_registry_value(cb)?;
            vm.borrow_mut().http_callbacks.insert(id, key);
            Ok((Value::Number(id.0 as f64), None))
        })?,
    )?;

    Ok(t)
}

#[derive(Clone)]
pub struct ProcessHandle {
    pub id: ProcessId,
    host: SharedHost,
}

impl UserData for ProcessHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |_, this, data: mlua::String| {
            let mut h = this.host.borrow_mut();
            let h_ref = &mut *h;
            let ok = h_ref
                .processes
                .write_stdin(&mut h_ref.reactor, this.id, &data.as_bytes());
            Ok(ok)
        });
        methods.add_method("kill", |_, this, sig: Option<i32>| {
            let signal = sig.unwrap_or(libc::SIGTERM);
            let ok = this.host.borrow().processes.kill(this.id, signal).is_ok();
            Ok(ok)
        });
        methods.add_method("close_stdin", |_, this, ()| {
            let mut h = this.host.borrow_mut();
            let h_ref = &mut *h;
            h_ref.processes.close_stdin(&mut h_ref.reactor, this.id);
            Ok(())
        });
    }
}

pub fn create_process_module(
    lua: &Lua,
    host: SharedHost,
    vm: SharedVm,
) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "spawn",
            lua.create_function(move |lua, opts: Table| {
                let cmd = opts.get::<String>("cmd")?;
                let mut argv = vec![cmd];
                if let Ok(args_tbl) = opts.get::<Table>("args") {
                    for arg in args_tbl.sequence_values::<String>() {
                        argv.push(arg?);
                    }
                }
                let spawn_opts = SpawnOptions {
                    cwd: opts.get::<Option<String>>("cwd")?.map(PathBuf::from),
                };
                let id = {
                    let mut h = host.borrow_mut();
                    let h_ref = &mut *h;
                    match h_ref
                        .processes
                        .spawn(&mut h_ref.reactor, &argv, &spawn_opts)
                    {
                        Ok(id) => id,
                        Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                    }
                };
                let cbs = ProcessCallbacks {
                    on_stdout: opts
                        .get::<Option<Function>>("on_stdout")?
                        .map(|f| lua.create_registry_value(f))
                        .transpose()?,
                    on_stderr: opts
                        .get::<Option<Function>>("on_stderr")?
                        .map(|f| lua.create_registry_value(f))
                        .transpose()?,
                    on_exit: opts
                        .get::<Option<Function>>("on_exit")?
                        .map(|f| lua.create_registry_value(f))
                        .transpose()?,
                    on_exec_done: None,
                };
                vm.borrow_mut().process_callbacks.insert(id, cbs);
                let handle = ProcessHandle {
                    id,
                    host: Rc::clone(&host),
                };
                Ok((Value::UserData(lua.create_userdata(handle)?), None))
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "exec",
            lua.create_function(
                move |lua, (cmd, args_or_cb, cb_opt): (String, Value, Option<Function>)| {
                    let mut argv = vec![cmd];
                    let cb = match args_or_cb {
                        Value::Function(f) => f,
                        Value::Table(args_tbl) => {
                            for arg in args_tbl.sequence_values::<String>() {
                                argv.push(arg?);
                            }
                            cb_opt.ok_or_else(|| {
                                mlua::Error::RuntimeError("process.exec requires callback".into())
                            })?
                        }
                        Value::Nil => cb_opt.ok_or_else(|| {
                            mlua::Error::RuntimeError("process.exec requires callback".into())
                        })?,
                        _ => {
                            return Err(mlua::Error::RuntimeError(
                                "invalid args to process.exec".into(),
                            ));
                        }
                    };
                    let id = {
                        let mut h = host.borrow_mut();
                        let h_ref = &mut *h;
                        match h_ref.processes.exec(
                            &mut h_ref.reactor,
                            &argv,
                            &SpawnOptions::default(),
                        ) {
                            Ok(id) => id,
                            Err(err) => return Ok((false, Some(err.to_string()))),
                        }
                    };
                    let key = lua.create_registry_value(cb)?;
                    vm.borrow_mut().process_callbacks.insert(
                        id,
                        ProcessCallbacks {
                            on_exec_done: Some(key),
                            ..ProcessCallbacks::default()
                        },
                    );
                    Ok((true, None))
                },
            )?,
        )?;
    }

    t.set(
        "spawn_detached",
        lua.create_function(|_, (cmd, args): (String, Option<Table>)| {
            let mut argv = vec![cmd];
            if let Some(args_tbl) = args {
                for arg in args_tbl.sequence_values::<String>() {
                    argv.push(arg?);
                }
            }
            match hati_services::ProcessManager::spawn_detached(&argv, &SpawnOptions::default()) {
                Ok(()) => Ok((true, None)),
                Err(err) => Ok((false, Some(err.to_string()))),
            }
        })?,
    )?;

    Ok(t)
}

#[derive(Clone)]
pub struct IpcServerHandle {
    pub id: IpcServerId,
    host: SharedHost,
    vm: SharedVm,
}

impl UserData for IpcServerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("close", |_, this, ()| {
            this.vm.borrow_mut().ipc_servers.remove(&this.id);
            let mut h = this.host.borrow_mut();
            let h_ref = &mut *h;
            h_ref.ipc.close_server(&mut h_ref.reactor, this.id);
            Ok(())
        });
    }
}

#[derive(Clone)]
pub struct IpcConnHandle {
    pub id: IpcConnId,
    host: SharedHost,
    vm: SharedVm,
}

impl IpcConnHandle {
    pub fn new(id: IpcConnId, host: SharedHost, vm: SharedVm) -> Self {
        Self { id, host, vm }
    }
}

impl UserData for IpcConnHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("send", |_, this, data: mlua::String| {
            let mut h = this.host.borrow_mut();
            let h_ref = &mut *h;
            let mut dummy = Vec::new();
            let ok = h_ref
                .ipc
                .write(&mut h_ref.reactor, this.id, &data.as_bytes(), &mut dummy);
            Ok(ok)
        });
        methods.add_method("close", |_, this, ()| {
            this.vm.borrow_mut().ipc_conns.remove(&this.id);
            let mut h = this.host.borrow_mut();
            let h_ref = &mut *h;
            h_ref.ipc.close_conn(&mut h_ref.reactor, this.id);
            Ok(())
        });
    }
}

pub fn create_ipc_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "listen",
            lua.create_function(move |lua, (path, cb): (String, Function)| {
                let id = {
                    let mut h = host.borrow_mut();
                    let h_ref = &mut *h;
                    match h_ref.ipc.listen(&mut h_ref.reactor, &path) {
                        Ok(id) => id,
                        Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                    }
                };
                let key = lua.create_registry_value(cb)?;
                vm.borrow_mut().ipc_servers.insert(id, key);
                let handle = IpcServerHandle {
                    id,
                    host: Rc::clone(&host),
                    vm: Rc::clone(&vm),
                };
                Ok((Value::UserData(lua.create_userdata(handle)?), None))
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "connect",
            lua.create_function(move |lua, (path, cb): (String, Function)| {
                let id = {
                    let mut h = host.borrow_mut();
                    let h_ref = &mut *h;
                    match h_ref.ipc.connect(&mut h_ref.reactor, &path) {
                        Ok(id) => id,
                        Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                    }
                };
                let key = lua.create_registry_value(cb)?;
                vm.borrow_mut().ipc_conns.insert(id, key);
                let handle = IpcConnHandle {
                    id,
                    host: Rc::clone(&host),
                    vm: Rc::clone(&vm),
                };
                Ok((Value::UserData(lua.create_userdata(handle)?), None))
            })?,
        )?;
    }

    Ok(t)
}

#[derive(Clone)]
pub struct DbusHandle {
    pub kind: BusKind,
    host: SharedHost,
    vm: SharedVm,
}

impl UserData for DbusHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "call",
            |lua,
             this,
             (dest, path, iface, member, opts_or_cb, cb_opt): (
                String,
                String,
                String,
                String,
                Value,
                Option<Function>,
            )| {
                let (sig, args, cb) = match opts_or_cb {
                    Value::Function(f) => (None, Vec::new(), f),
                    Value::Table(opts) => {
                        let sig = opts.get::<Option<String>>("signature")?;
                        let mut args = Vec::new();
                        if let Ok(arg_tbl) = opts.get::<Table>("args") {
                            for v in arg_tbl.sequence_values::<Value>() {
                                args.push(lua_to_dbus_value(&v?)?);
                            }
                        }
                        let cb = cb_opt.ok_or_else(|| {
                            mlua::Error::RuntimeError("dbus:call missing callback".into())
                        })?;
                        (sig, args, cb)
                    }
                    Value::Nil => (
                        None,
                        Vec::new(),
                        cb_opt.ok_or_else(|| {
                            mlua::Error::RuntimeError("dbus:call missing callback".into())
                        })?,
                    ),
                    _ => {
                        return Err(mlua::Error::RuntimeError(
                            "invalid arguments to dbus:call".into(),
                        ));
                    }
                };

                let call_id = {
                    let mut h = this.host.borrow_mut();
                    let res = match sig.as_deref() {
                        Some(s) => h
                            .dbus
                            .call_typed(this.kind, dest, path, iface, member, s, &args),
                        None => h
                            .dbus
                            .call_untyped(this.kind, dest, path, iface, member, &args),
                    };
                    match res {
                        Ok(id) => id,
                        Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                    }
                };

                let key = lua.create_registry_value(cb)?;
                this.vm
                    .borrow_mut()
                    .dbus_calls
                    .insert((this.kind, call_id), key);
                Ok((Value::Number(call_id as f64), None))
            },
        );

        methods.add_method("subscribe", |lua, this, (filter, cb): (Table, Function)| {
            let spec = SignalFilterSpec {
                sender: filter.get::<Option<String>>("sender")?,
                path: filter.get::<Option<String>>("path")?,
                interface: filter.get::<Option<String>>("interface")?,
                member: filter.get::<Option<String>>("member")?,
            };
            let match_id = match this
                .host
                .borrow_mut()
                .dbus
                .add_signal_match(this.kind, spec)
            {
                Ok(id) => id,
                Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
            };
            let key = lua.create_registry_value(cb)?;
            this.vm
                .borrow_mut()
                .dbus_signals
                .insert((this.kind, match_id), key);

            let host_u = Rc::clone(&this.host);
            let vm_u = Rc::clone(&this.vm);
            let kind = this.kind;
            let unsub = lua.create_function(move |_, ()| {
                vm_u.borrow_mut().dbus_signals.remove(&(kind, match_id));
                host_u.borrow_mut().dbus.remove_signal_match(kind, match_id);
                Ok(())
            })?;
            Ok((Value::Function(unsub), None))
        });

        methods.add_method("request_name", |_, this, name: String| {
            match this.host.borrow_mut().dbus.own_name(this.kind, &name) {
                Ok(()) => Ok((true, None)),
                Err(err) => Ok((false, Some(err.to_string()))),
            }
        });

        methods.add_method(
            "emit_signal",
            |_, this, (path, iface, member, opts): (String, String, String, Option<Table>)| {
                let mut sig = String::new();
                let mut args = Vec::new();
                if let Some(tbl) = opts {
                    if let Some(s) = tbl.get::<Option<String>>("signature")? {
                        sig = s;
                    }
                    if let Ok(arg_tbl) = tbl.get::<Table>("args") {
                        for v in arg_tbl.sequence_values::<Value>() {
                            args.push(lua_to_dbus_value(&v?)?);
                        }
                    }
                }
                match this
                    .host
                    .borrow()
                    .dbus
                    .emit_signal(this.kind, path, iface, member, &sig, &args)
                {
                    Ok(()) => Ok((true, None)),
                    Err(err) => Ok((false, Some(err.to_string()))),
                }
            },
        );

        methods.add_method(
            "export",
            |lua, this, (path, iface, spec): (String, String, Table)| {
                let mut methods_meta = Vec::new();
                let mut props_meta = Vec::new();
                let mut cbs = DbusExportCallbacks::default();

                if let Ok(m_tbl) = spec.get::<Table>("methods") {
                    for pair in m_tbl.pairs::<String, Table>() {
                        let (name, entry) = pair?;
                        let input = entry.get::<Option<String>>("input")?.unwrap_or_default();
                        let output = entry.get::<Option<String>>("output")?.unwrap_or_default();
                        if let Ok(handler) = entry.get::<Function>("handler") {
                            cbs.methods
                                .insert(name.clone(), lua.create_registry_value(handler)?);
                        }
                        methods_meta.push(ExportMethodMeta {
                            name,
                            input,
                            output,
                        });
                    }
                }

                if let Ok(p_tbl) = spec.get::<Table>("properties") {
                    for pair in p_tbl.pairs::<String, Table>() {
                        let (name, entry) = pair?;
                        let signature = entry
                            .get::<Option<String>>("signature")?
                            .unwrap_or_else(|| "s".to_string());
                        let mut writable = false;
                        if let Ok(getter) = entry.get::<Function>("get") {
                            cbs.prop_getters.insert(
                                name.clone(),
                                (signature.clone(), lua.create_registry_value(getter)?),
                            );
                        }
                        if let Ok(setter) = entry.get::<Function>("set") {
                            writable = true;
                            cbs.prop_setters
                                .insert(name.clone(), lua.create_registry_value(setter)?);
                        }
                        props_meta.push(ExportPropMeta {
                            name,
                            signature,
                            writable,
                        });
                    }
                }

                let export_id = match this.host.borrow_mut().dbus.export_object(
                    this.kind,
                    path,
                    iface,
                    methods_meta,
                    props_meta,
                ) {
                    Ok(id) => id,
                    Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                };
                this.vm
                    .borrow_mut()
                    .dbus_exports
                    .insert((this.kind, export_id), cbs);
                Ok((Value::Number(f64::from(export_id)), None))
            },
        );
    }
}

pub fn create_dbus_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    for (name, kind) in [("session", BusKind::Session), ("system", BusKind::System)] {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            name,
            lua.create_function(move |lua, ()| {
                if let Err(err) = host.borrow_mut().dbus.ensure_bus(kind) {
                    return Ok((Value::Nil, Some(err.to_string())));
                }
                let handle = DbusHandle {
                    kind,
                    host: Rc::clone(&host),
                    vm: Rc::clone(&vm),
                };
                Ok((Value::UserData(lua.create_userdata(handle)?), None))
            })?,
        )?;
    }

    Ok(t)
}

pub fn dbus_value_to_lua(lua: &Lua, val: &DbusValue) -> Result<Value, mlua::Error> {
    match val {
        DbusValue::Bool(b) => Ok(Value::Boolean(*b)),
        DbusValue::Byte(n) => Ok(Value::Integer(i32::from(*n))),
        DbusValue::Int16(n) => Ok(Value::Integer(i32::from(*n))),
        DbusValue::Uint16(n) => Ok(Value::Integer(i32::from(*n))),
        DbusValue::Int32(n) => Ok(Value::Integer(*n)),
        DbusValue::Uint32(n) => Ok(Value::Number(f64::from(*n))),
        DbusValue::Int64(n) => Ok(Value::Number(*n as f64)),
        DbusValue::Uint64(n) => Ok(Value::Number(*n as f64)),
        DbusValue::Double(n) => Ok(Value::Number(*n)),
        DbusValue::String(s) | DbusValue::ObjectPath(s) | DbusValue::Signature(s) => {
            Ok(Value::String(lua.create_string(s)?))
        }
        DbusValue::Bytes(bytes) => Ok(Value::String(lua.create_string(bytes)?)),
        DbusValue::Array(items) | DbusValue::Struct(items) => {
            let tbl = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                tbl.set(i + 1, dbus_value_to_lua(lua, item)?)?;
            }
            Ok(Value::Table(tbl))
        }
        DbusValue::Dict(entries) => {
            let tbl = lua.create_table()?;
            for (k, v) in entries {
                tbl.set(dbus_value_to_lua(lua, k)?, dbus_value_to_lua(lua, v)?)?;
            }
            Ok(Value::Table(tbl))
        }
        DbusValue::Variant(inner) => dbus_value_to_lua(lua, inner),
    }
}

pub fn lua_to_dbus_value(val: &Value) -> Result<DbusValue, mlua::Error> {
    match val {
        Value::Boolean(b) => Ok(DbusValue::Bool(*b)),
        Value::Integer(i) => Ok(DbusValue::Int64(i64::from(*i))),
        Value::Number(n) => Ok(DbusValue::Double(*n)),
        Value::String(s) => Ok(DbusValue::String(s.to_str()?.to_string())),
        Value::Table(tbl) => {
            let len = tbl.raw_len();
            if len > 0 {
                let mut items = Vec::with_capacity(len);
                for v in tbl.sequence_values::<Value>() {
                    items.push(lua_to_dbus_value(&v?)?);
                }
                Ok(DbusValue::Array(items))
            } else {
                let mut entries = Vec::new();
                for pair in tbl.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    entries.push((lua_to_dbus_value(&k)?, lua_to_dbus_value(&v)?));
                }
                Ok(DbusValue::Dict(entries))
            }
        }
        _ => Ok(DbusValue::String(String::new())),
    }
}

#[derive(Clone)]
pub struct MonitorHandle {
    host: SharedHost,
    vm: SharedVm,
}

impl UserData for MonitorHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("stop", |_, this, ()| {
            this.vm.borrow_mut().audio_monitor_cb = None;
            this.host.borrow_mut().audio_monitor.stop();
            Ok(())
        });
    }
}

pub fn mixer_snapshot_to_lua(lua: &Lua, snap: &MixerSnapshot) -> Result<Table, mlua::Error> {
    let out = lua.create_table()?;
    out.set("loaded", snap.loaded)?;
    out.set("default_sink", snap.default_sink.as_str())?;
    out.set("default_source", snap.default_source.as_str())?;

    let nodes = lua.create_table()?;
    for (idx, n) in snap.nodes.iter().enumerate() {
        let item = lua.create_table()?;
        item.set("id", n.id)?;
        item.set("kind", n.kind.as_str())?;
        item.set("name", n.name.as_str())?;
        item.set("nick", n.nick.as_str())?;
        item.set("description", n.description.as_str())?;
        item.set("app_name", n.app_name.as_str())?;
        item.set("icon", n.icon.as_str())?;
        item.set("media_name", n.media_name.as_str())?;
        item.set("form_factor", n.form_factor.as_str())?;
        item.set("bus", n.bus.as_str())?;
        if let Some(v) = n.volume {
            item.set("volume", v)?;
        }
        item.set("muted", n.muted)?;
        item.set("corked", n.corked)?;
        nodes.set(idx + 1, item)?;
    }
    out.set("nodes", nodes)?;
    Ok(out)
}

pub fn spectrum_frame_to_lua(lua: &Lua, frame: &SpectrumFrame) -> Result<Table, mlua::Error> {
    let out = lua.create_table()?;
    out.set("active", frame.active)?;
    out.set("bass", frame.bass)?;
    out.set("mid", frame.mid)?;
    out.set("treble", frame.treble)?;
    out.set("rms", frame.rms)?;
    out.set("peak", frame.peak)?;
    out.set("beat", frame.beat)?;

    let bands = lua.create_table()?;
    for (i, &b) in frame.bands.iter().enumerate() {
        bands.set(i + 1, b)?;
    }
    out.set("bands", bands)?;

    let wave = lua.create_table()?;
    for (i, &w) in frame.waveform.iter().enumerate() {
        wave.set(i + 1, w)?;
    }
    out.set("waveform", wave)?;
    Ok(out)
}

pub fn create_audio_module(
    lua: &Lua,
    host: SharedHost,
    vm: SharedVm,
) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        t.set(
            "mixer_snapshot",
            lua.create_function(move |lua, ()| {
                let mut h = host.borrow_mut();
                let _ = h.audio_mixer.connect();
                let snap = h.audio_mixer.snapshot();
                mixer_snapshot_to_lua(lua, &snap)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "watch_mixer",
            lua.create_function(move |lua, cb: Function| {
                let _ = host.borrow_mut().audio_mixer.connect();
                let key = lua.create_registry_value(cb)?;
                let idx = {
                    let mut v = vm.borrow_mut();
                    let idx = v.audio_mixer_watchers.len();
                    v.audio_mixer_watchers.push(key);
                    idx
                };
                let vm_u = Rc::clone(&vm);
                let unsub = lua.create_function(move |_, ()| {
                    let mut v = vm_u.borrow_mut();
                    if idx < v.audio_mixer_watchers.len() {
                        v.audio_mixer_watchers.remove(idx);
                    }
                    Ok(())
                })?;
                Ok(unsub)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "set_volume",
            lua.create_function(move |_, (id, pct): (u32, u16)| {
                let mut h = host.borrow_mut();
                match h.audio_mixer.set_node_volume(id, pct) {
                    Ok(()) => Ok((true, None)),
                    Err(err) => Ok((false, Some(err.to_string()))),
                }
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "set_mute",
            lua.create_function(move |_, (id, muted): (u32, bool)| {
                let mut h = host.borrow_mut();
                match h.audio_mixer.set_node_mute(id, muted) {
                    Ok(()) => Ok((true, None)),
                    Err(err) => Ok((false, Some(err.to_string()))),
                }
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "set_default",
            lua.create_function(move |_, (kind, name): (String, String)| {
                let is_sink = kind != "source";
                let mut h = host.borrow_mut();
                match h.audio_mixer.set_default(is_sink, &name) {
                    Ok(()) => Ok((true, None)),
                    Err(err) => Ok((false, Some(err.to_string()))),
                }
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "start_monitor",
            lua.create_function(move |lua, (opts, cb): (Option<Table>, Function)| {
                let mut cfg = MonitorConfig::default();
                if let Some(t) = opts {
                    if let Ok(Some(b)) = t.get::<Option<usize>>("bands") {
                        cfg.bands = b;
                    }
                    if let Ok(Some(s)) = t.get::<Option<f32>>("smoothing") {
                        cfg.smoothing = s;
                    }
                    if let Ok(Some(w)) = t.get::<Option<usize>>("waveform_len") {
                        cfg.waveform_len = w;
                    }
                    if let Ok(Some(src)) = t.get::<Option<String>>("source") {
                        cfg.source = match src.as_str() {
                            "mic" | "default_mic" => MonitorSource::DefaultMic,
                            "sink" | "default_sink" => MonitorSource::DefaultSink,
                            target => MonitorSource::Target {
                                object: target.to_string(),
                                capture_sink: true,
                            },
                        };
                    }
                }
                if let Err(err) = host.borrow_mut().audio_monitor.start(cfg) {
                    return Ok((Value::Nil, Some(err.to_string())));
                }
                let key = lua.create_registry_value(cb)?;
                vm.borrow_mut().audio_monitor_cb = Some(key);
                let handle = MonitorHandle {
                    host: Rc::clone(&host),
                    vm: Rc::clone(&vm),
                };
                Ok((Value::UserData(lua.create_userdata(handle)?), None))
            })?,
        )?;
    }

    Ok(t)
}

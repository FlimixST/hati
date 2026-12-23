use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use mlua::{
    Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value as LuaValue,
};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Message, Type as MsgType};
use zbus::zvariant::{
    Array, Dict, ObjectPath, Signature, Str, Structure, StructureBuilder, Value as ZValue,
};

use crate::runtime::{Waker, vm};

const OWN_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CALL_WORKERS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BusKind {
    Session,
    System,
}

enum BodyPayload {
    Empty,
    Fields(Structure<'static>),
}

impl BodyPayload {
    fn from_values(values: Vec<ZValue<'static>>) -> Result<Self, String> {
        if values.is_empty() {
            return Ok(Self::Empty);
        }
        let mut builder = StructureBuilder::new();
        for val in values {
            builder.push_value(val);
        }
        let structure = builder.build().map_err(|err| err.to_string())?;
        Ok(Self::Fields(structure))
    }

    fn build_message(self, builder: zbus::message::Builder<'_>) -> zbus::Result<Message> {
        match self {
            Self::Empty => builder.build(&()),
            Self::Fields(structure) => builder.build(&structure),
        }
    }
}

struct SignalFilter {
    id: u32,
    sender: Option<String>,
    resolved_owner: Option<String>,
    path: Option<String>,
    interface: Option<String>,
    member: Option<String>,
    rule: String,
}

#[derive(Clone)]
struct ExportMethodMeta {
    name: String,
    input: String,
    output: String,
}

#[derive(Clone)]
struct ExportPropMeta {
    name: String,
    signature: String,
    writable: bool,
}

#[derive(Clone)]
struct ExportMeta {
    id: u32,
    path: String,
    interface: String,
    methods: Vec<ExportMethodMeta>,
    properties: Vec<ExportPropMeta>,
}

struct SharedBusState {
    filters: Mutex<Vec<SignalFilter>>,
    exports: Mutex<Vec<ExportMeta>>,
    shutdown: AtomicBool,
}

struct CallJob {
    call_id: u64,
    destination: String,
    path: String,
    interface: String,
    member: String,
    body: BodyPayload,
}

enum BusCmd {
    AddMatch {
        id: u32,
        sender: Option<String>,
        path: Option<String>,
        interface: Option<String>,
        member: Option<String>,
        rule: String,
    },
    RemoveMatch {
        id: u32,
    },
    OwnName {
        name: String,
        reply: Sender<Result<(), String>>,
    },
    EmitSignal {
        path: String,
        interface: String,
        member: String,
        body: BodyPayload,
    },
    SendMethodReturn {
        call_msg: Message,
        body: BodyPayload,
    },
    SendMethodError {
        call_msg: Message,
        error_name: String,
        detail: String,
    },
    Shutdown,
}

enum BusEvent {
    CallReply {
        bus: BusKind,
        call_id: u64,
        result: Result<Message, String>,
    },
    Signal {
        bus: BusKind,
        match_id: u32,
        msg: Message,
    },
    IncomingMethod {
        bus: BusKind,
        export_id: u32,
        method_name: String,
        output_sig: String,
        msg: Message,
    },
    IncomingPropGet {
        bus: BusKind,
        export_id: u32,
        prop_name: String,
        prop_sig: String,
        msg: Message,
    },
    IncomingPropSet {
        bus: BusKind,
        export_id: u32,
        prop_name: String,
        msg: Message,
    },
    IncomingPropGetAll {
        bus: BusKind,
        export_id: u32,
        msg: Message,
    },
}

struct ExportMethodEntry {
    name: String,
    callback: RegistryKey,
}

struct ExportPropEntry {
    name: String,
    signature: String,
    get_callback: RegistryKey,
    set_callback: Option<RegistryKey>,
}

struct ExportEntry {
    id: u32,
    path: String,
    interface: String,
    methods: Vec<ExportMethodEntry>,
    properties: Vec<ExportPropEntry>,
}

struct BusHandle {
    cmd_tx: Sender<BusCmd>,
    call_tx: Option<Sender<CallJob>>,
    shared: Arc<SharedBusState>,
    next_match_id: u32,
    next_call_id: u64,
    next_export_id: u32,
    matches: HashMap<u32, RegistryKey>,
    calls: HashMap<u64, RegistryKey>,
    exports: Vec<ExportEntry>,
    threads: Vec<JoinHandle<()>>,
}

impl BusHandle {
    fn open(kind: BusKind, evt_tx: Sender<BusEvent>, waker: Waker) -> Result<Self, String> {
        let (ready_tx, ready_rx) = unbounded::<Result<(), String>>();
        let (cmd_tx, cmd_rx) = unbounded::<BusCmd>();
        let (call_tx, call_rx) = unbounded::<CallJob>();
        let shared = Arc::new(SharedBusState {
            filters: Mutex::new(Vec::new()),
            exports: Mutex::new(Vec::new()),
            shutdown: AtomicBool::new(false),
        });

        let shared_c = Arc::clone(&shared);
        let cmd_tx_c = cmd_tx.clone();
        let name = match kind {
            BusKind::Session => "hati-dbus-session",
            BusKind::System => "hati-dbus-system",
        };

        let worker = thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                run_bus_worker(kind, cmd_rx, call_rx, evt_tx, waker, shared_c, ready_tx);
            })
            .map_err(|err| format!("dbus thread: {err}"))?;

        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx: cmd_tx_c,
                call_tx: Some(call_tx),
                shared,
                next_match_id: 1,
                next_call_id: 1,
                next_export_id: 1,
                matches: HashMap::new(),
                calls: HashMap::new(),
                exports: Vec::new(),
                threads: vec![worker],
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => Err("dbus connect timeout".to_string()),
        }
    }

    fn shutdown(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.call_tx.take();
        let _ = self.cmd_tx.send(BusCmd::Shutdown);
        self.matches.clear();
        self.calls.clear();
        self.exports.clear();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

struct DbusInner {
    waker: Waker,
    evt_tx: Sender<BusEvent>,
    evt_rx: Receiver<BusEvent>,
    session: Option<BusHandle>,
    system: Option<BusHandle>,
}

impl DbusInner {
    fn bus_mut(&mut self, kind: BusKind) -> Option<&mut BusHandle> {
        match kind {
            BusKind::Session => self.session.as_mut(),
            BusKind::System => self.system.as_mut(),
        }
    }

    fn ensure_bus(&mut self, kind: BusKind) -> Result<(), String> {
        let slot = match kind {
            BusKind::Session => &mut self.session,
            BusKind::System => &mut self.system,
        };
        if slot.is_some() {
            return Ok(());
        }
        let handle = BusHandle::open(kind, self.evt_tx.clone(), self.waker.clone())?;
        *slot = Some(handle);
        Ok(())
    }
}

/// D-Bus client and object server service backed by zbus worker threads.
pub struct DbusService {
    // Inner RefCell is separate from Runtime's outer RefCell<DbusService> so
    // Luau callbacks invoked during pump() can call bus methods without panicking.
    inner: Rc<RefCell<DbusInner>>,
}

impl DbusService {
    pub fn new(waker: Waker) -> Self {
        let (evt_tx, evt_rx) = unbounded();
        Self {
            inner: Rc::new(RefCell::new(DbusInner {
                waker,
                evt_tx,
                evt_rx,
                session: None,
                system: None,
            })),
        }
    }

    pub fn create_module(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&this.borrow().inner);
        let tbl = lua.create_table()?;

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "session",
                lua.create_function(move |lua, ()| open_bus(lua, &inner_c, BusKind::Session))?,
            )?;
        }
        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "system",
                lua.create_function(move |lua, ()| open_bus(lua, &inner_c, BusKind::System))?,
            )?;
        }

        Ok(tbl)
    }

    pub fn pump(&mut self, lua: &Lua) {
        let events: Vec<BusEvent> = {
            let state = self.inner.borrow();
            let mut batch = Vec::new();
            while let Ok(ev) = state.evt_rx.try_recv() {
                batch.push(ev);
            }
            batch
        };

        for event in events {
            match event {
                BusEvent::CallReply {
                    bus,
                    call_id,
                    result,
                } => {
                    let key = {
                        let mut state = self.inner.borrow_mut();
                        state.bus_mut(bus).and_then(|b| b.calls.remove(&call_id))
                    };
                    let Some(key) = key else {
                        continue;
                    };
                    match result {
                        Ok(msg) => match decode_message_body(lua, &msg) {
                            Ok(table) => {
                                vm::call_registry(lua, &key, (true, table), "dbus.call");
                            }
                            Err(_) => {
                                vm::call_registry(
                                    lua,
                                    &key,
                                    (false, "cannot decode reply"),
                                    "dbus.call",
                                );
                            }
                        },
                        Err(err) => {
                            vm::call_registry(lua, &key, (false, err), "dbus.call");
                        }
                    }
                    let _ = lua.remove_registry_value(key);
                }
                BusEvent::Signal { bus, match_id, msg } => {
                    let func: Option<Function> = {
                        let state = self.inner.borrow();
                        let bus_opt = match bus {
                            BusKind::Session => state.session.as_ref(),
                            BusKind::System => state.system.as_ref(),
                        };
                        bus_opt
                            .and_then(|b| b.matches.get(&match_id))
                            .and_then(|key| lua.registry_value::<Function>(key).ok())
                    };
                    let Some(func) = func else {
                        continue;
                    };
                    match decode_message_body(lua, &msg) {
                        Ok(args) => {
                            if let Err(err) = func.call::<()>(args) {
                                log::error!("dbus signal callback: {err}");
                            }
                        }
                        Err(err) => {
                            log::warn!("dbus signal decode: {err}");
                        }
                    }
                }
                BusEvent::IncomingMethod {
                    bus,
                    export_id,
                    method_name,
                    output_sig,
                    msg,
                } => {
                    self.handle_incoming_method(lua, bus, export_id, &method_name, &output_sig, msg);
                }
                BusEvent::IncomingPropGet {
                    bus,
                    export_id,
                    prop_name,
                    prop_sig,
                    msg,
                } => {
                    self.handle_incoming_prop_get(lua, bus, export_id, &prop_name, &prop_sig, msg);
                }
                BusEvent::IncomingPropSet {
                    bus,
                    export_id,
                    prop_name,
                    msg,
                } => {
                    self.handle_incoming_prop_set(lua, bus, export_id, &prop_name, msg);
                }
                BusEvent::IncomingPropGetAll {
                    bus,
                    export_id,
                    msg,
                } => {
                    self.handle_incoming_prop_get_all(lua, bus, export_id, msg);
                }
            }
        }
    }

    pub fn shutdown(&mut self) {
        let mut state = self.inner.borrow_mut();
        if let Some(mut bus) = state.session.take() {
            bus.shutdown();
        }
        if let Some(mut bus) = state.system.take() {
            bus.shutdown();
        }
    }

    fn send_cmd(&self, kind: BusKind, cmd: BusCmd) {
        let state = self.inner.borrow();
        let bus = match kind {
            BusKind::Session => state.session.as_ref(),
            BusKind::System => state.system.as_ref(),
        };
        if let Some(bus) = bus {
            let _ = bus.cmd_tx.send(cmd);
        }
    }

    fn handle_incoming_method(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        method_name: &str,
        output_sig: &str,
        msg: Message,
    ) {
        let func: Option<Function> = {
            let state = self.inner.borrow();
            let bus_opt = match bus {
                BusKind::Session => state.session.as_ref(),
                BusKind::System => state.system.as_ref(),
            };
            bus_opt.and_then(|b| {
                b.exports
                    .iter()
                    .find(|e| e.id == export_id)
                    .and_then(|e| e.methods.iter().find(|m| m.name == method_name))
                    .and_then(|m| lua.registry_value::<Function>(&m.callback).ok())
            })
        };

        let Some(func) = func else {
            self.send_cmd(
                bus,
                BusCmd::SendMethodError {
                    call_msg: msg,
                    error_name: "org.freedesktop.DBus.Error.UnknownMethod".to_string(),
                    detail: "unknown method".to_string(),
                },
            );
            return;
        };

        let args = match decode_message_body(lua, &msg) {
            Ok(tbl) => tbl,
            Err(_) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot decode arguments".to_string(),
                    },
                );
                return;
            }
        };

        let sender = msg.header().sender().map(|s| s.to_string());
        let ret = match func.call::<LuaValue>((args, sender)) {
            Ok(val) => val,
            Err(err) => {
                log::error!("dbus method {method_name}: {err}");
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "callback failed".to_string(),
                    },
                );
                return;
            }
        };

        if output_sig.is_empty() {
            self.send_cmd(
                bus,
                BusCmd::SendMethodReturn {
                    call_msg: msg,
                    body: BodyPayload::Empty,
                },
            );
            return;
        }

        let ret_table = match ret {
            LuaValue::Table(t) => Some(t),
            LuaValue::Nil => None,
            _ => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot encode reply".to_string(),
                    },
                );
                return;
            }
        };

        match encode_typed_args(output_sig, ret_table.as_ref()) {
            Ok(body) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodReturn {
                        call_msg: msg,
                        body,
                    },
                );
            }
            Err(err) => {
                log::error!("dbus method {method_name} reply encode: {err}");
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot encode reply".to_string(),
                    },
                );
            }
        }
    }

    fn handle_incoming_prop_get(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        prop_name: &str,
        prop_sig: &str,
        msg: Message,
    ) {
        let getter: Option<Function> = {
            let state = self.inner.borrow();
            let bus_opt = match bus {
                BusKind::Session => state.session.as_ref(),
                BusKind::System => state.system.as_ref(),
            };
            bus_opt.and_then(|b| {
                b.exports
                    .iter()
                    .find(|e| e.id == export_id)
                    .and_then(|e| e.properties.iter().find(|p| p.name == prop_name))
                    .and_then(|p| lua.registry_value::<Function>(&p.get_callback).ok())
            })
        };

        let Some(getter) = getter else {
            self.send_cmd(
                bus,
                BusCmd::SendMethodError {
                    call_msg: msg,
                    error_name: "org.freedesktop.DBus.Error.UnknownProperty".to_string(),
                    detail: "unknown property".to_string(),
                },
            );
            return;
        };

        let val = match getter.call::<LuaValue>(()) {
            Ok(v) => v,
            Err(err) => {
                log::error!("dbus property get {prop_name}: {err}");
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "property getter failed".to_string(),
                    },
                );
                return;
            }
        };

        let mut cursor = 0usize;
        match encode_type(prop_sig, &mut cursor, &val) {
            Ok(zval) => {
                let variant = ZValue::Value(Box::new(zval));
                match BodyPayload::from_values(vec![variant]) {
                    Ok(body) => {
                        self.send_cmd(
                            bus,
                            BusCmd::SendMethodReturn {
                                call_msg: msg,
                                body,
                            },
                        );
                    }
                    Err(_) => {
                        self.send_cmd(
                            bus,
                            BusCmd::SendMethodError {
                                call_msg: msg,
                                error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                                detail: "cannot encode property".to_string(),
                            },
                        );
                    }
                }
            }
            Err(_) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot encode property".to_string(),
                    },
                );
            }
        }
    }

    fn handle_incoming_prop_set(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        prop_name: &str,
        msg: Message,
    ) {
        let setter_state: Option<Option<Function>> = {
            let state = self.inner.borrow();
            let bus_opt = match bus {
                BusKind::Session => state.session.as_ref(),
                BusKind::System => state.system.as_ref(),
            };
            bus_opt.and_then(|b| {
                b.exports
                    .iter()
                    .find(|e| e.id == export_id)
                    .and_then(|e| e.properties.iter().find(|p| p.name == prop_name))
                    .map(|p| {
                        p.set_callback
                            .as_ref()
                            .and_then(|k| lua.registry_value::<Function>(k).ok())
                    })
            })
        };

        let Some(maybe_setter) = setter_state else {
            self.send_cmd(
                bus,
                BusCmd::SendMethodError {
                    call_msg: msg,
                    error_name: "org.freedesktop.DBus.Error.UnknownProperty".to_string(),
                    detail: "unknown property".to_string(),
                },
            );
            return;
        };

        let Some(setter) = maybe_setter else {
            self.send_cmd(
                bus,
                BusCmd::SendMethodError {
                    call_msg: msg,
                    error_name: "org.freedesktop.DBus.Error.PropertyReadOnly".to_string(),
                    detail: "read-only property".to_string(),
                },
            );
            return;
        };

        let args = match decode_message_body(lua, &msg) {
            Ok(tbl) => tbl,
            Err(_) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot decode property".to_string(),
                    },
                );
                return;
            }
        };

        let val: LuaValue = args.raw_get(3).unwrap_or(LuaValue::Nil);
        if let Err(err) = setter.call::<()>(val) {
            log::error!("dbus property set {prop_name}: {err}");
            self.send_cmd(
                bus,
                BusCmd::SendMethodError {
                    call_msg: msg,
                    error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                    detail: "property setter failed".to_string(),
                },
            );
            return;
        }

        self.send_cmd(
            bus,
            BusCmd::SendMethodReturn {
                call_msg: msg,
                body: BodyPayload::Empty,
            },
        );
    }

    fn handle_incoming_prop_get_all(&self, lua: &Lua, bus: BusKind, export_id: u32, msg: Message) {
        let props: Vec<(String, String, Function)> = {
            let state = self.inner.borrow();
            let bus_opt = match bus {
                BusKind::Session => state.session.as_ref(),
                BusKind::System => state.system.as_ref(),
            };
            bus_opt
                .and_then(|b| b.exports.iter().find(|e| e.id == export_id))
                .map(|e| {
                    e.properties
                        .iter()
                        .filter_map(|p| {
                            let f = lua.registry_value::<Function>(&p.get_callback).ok()?;
                            Some((p.name.clone(), p.signature.clone(), f))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (name, sig, getter) in props {
            let val = match getter.call::<LuaValue>(()) {
                Ok(v) => v,
                Err(err) => {
                    log::error!("dbus property get {name}: {err}");
                    continue;
                }
            };
            let mut cursor = 0usize;
            if let Ok(zval) = encode_type(&sig, &mut cursor, &val) {
                let _ = dict.append(ZValue::Str(Str::from(name)), ZValue::Value(Box::new(zval)));
            }
        }

        match BodyPayload::from_values(vec![ZValue::Dict(dict)]) {
            Ok(body) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodReturn {
                        call_msg: msg,
                        body,
                    },
                );
            }
            Err(_) => {
                self.send_cmd(
                    bus,
                    BusCmd::SendMethodError {
                        call_msg: msg,
                        error_name: "org.freedesktop.DBus.Error.Failed".to_string(),
                        detail: "cannot encode properties".to_string(),
                    },
                );
            }
        }
    }
}

impl Drop for DbusService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn open_bus(lua: &Lua, inner: &Rc<RefCell<DbusInner>>, kind: BusKind) -> LuaResult<MultiValue> {
    if let Err(err) = inner.borrow_mut().ensure_bus(kind) {
        return vm::nil_err(lua, err);
    }
    let api = make_bus_table(lua, Rc::clone(inner), kind)?;
    Ok(MultiValue::from_vec(vec![LuaValue::Table(api)]))
}

fn make_bus_table(lua: &Lua, inner: Rc<RefCell<DbusInner>>, kind: BusKind) -> LuaResult<Table> {
    let tbl = lua.create_table()?;

    {
        let inner_c = Rc::clone(&inner);
        tbl.set(
            "call",
            lua.create_function(
                move |lua,
                      (
                    _self,
                    dest,
                    path,
                    iface,
                    member,
                    args,
                    cb,
                ): (
                    LuaValue,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    LuaValue,
                    Option<Function>,
                )| {
                    let Some(dest) = dest else {
                        return vm::nil_err(lua, "expected a destination");
                    };
                    let Some(path) = path else {
                        return vm::nil_err(lua, "expected an object path");
                    };
                    let Some(iface) = iface else {
                        return vm::nil_err(lua, "expected an interface");
                    };
                    let Some(member) = member else {
                        return vm::nil_err(lua, "expected a member");
                    };
                    let Some(cb) = cb else {
                        return vm::nil_err(lua, "expected a callback");
                    };
                    let body = match encode_untyped_args(&args) {
                        Ok(b) => b,
                        Err(err) => return vm::nil_err(lua, err),
                    };
                    let key = lua.create_registry_value(cb)?;
                    let mut state = inner_c.borrow_mut();
                    let Some(bus) = state.bus_mut(kind) else {
                        let _ = lua.remove_registry_value(key);
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    let call_id = bus.next_call_id;
                    bus.next_call_id = bus.next_call_id.wrapping_add(1).max(1);
                    bus.calls.insert(call_id, key);
                    let sent = bus.call_tx.as_ref().is_some_and(|tx| {
                        tx.send(CallJob {
                            call_id,
                            destination: dest,
                            path,
                            interface: iface,
                            member,
                            body,
                        })
                        .is_ok()
                    });
                    if !sent {
                        if let Some(k) = bus.calls.remove(&call_id) {
                            let _ = lua.remove_registry_value(k);
                        }
                        return vm::nil_err(lua, "DbusCallFailed");
                    }
                    Ok(MultiValue::new())
                },
            )?,
        )?;
    }

    {
        let inner_c = Rc::clone(&inner);
        tbl.set(
            "call_typed",
            lua.create_function(
                move |lua,
                      (
                    _self,
                    dest,
                    path,
                    iface,
                    member,
                    sig,
                    args,
                    cb,
                ): (
                    LuaValue,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<Table>,
                    Option<Function>,
                )| {
                    let Some(dest) = dest else {
                        return vm::nil_err(lua, "expected a destination");
                    };
                    let Some(path) = path else {
                        return vm::nil_err(lua, "expected an object path");
                    };
                    let Some(iface) = iface else {
                        return vm::nil_err(lua, "expected an interface");
                    };
                    let Some(member) = member else {
                        return vm::nil_err(lua, "expected a member");
                    };
                    let Some(sig) = sig else {
                        return vm::nil_err(lua, "expected a signature");
                    };
                    let Some(cb) = cb else {
                        return vm::nil_err(lua, "expected a callback");
                    };
                    let body = match encode_typed_args(&sig, args.as_ref()) {
                        Ok(b) => b,
                        Err(err) => return vm::nil_err(lua, err),
                    };
                    let key = lua.create_registry_value(cb)?;
                    let mut state = inner_c.borrow_mut();
                    let Some(bus) = state.bus_mut(kind) else {
                        let _ = lua.remove_registry_value(key);
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    let call_id = bus.next_call_id;
                    bus.next_call_id = bus.next_call_id.wrapping_add(1).max(1);
                    bus.calls.insert(call_id, key);
                    let sent = bus.call_tx.as_ref().is_some_and(|tx| {
                        tx.send(CallJob {
                            call_id,
                            destination: dest,
                            path,
                            interface: iface,
                            member,
                            body,
                        })
                        .is_ok()
                    });
                    if !sent {
                        if let Some(k) = bus.calls.remove(&call_id) {
                            let _ = lua.remove_registry_value(k);
                        }
                        return vm::nil_err(lua, "DbusCallFailed");
                    }
                    Ok(MultiValue::new())
                },
            )?,
        )?;
    }

    let on_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(
            move |lua,
                  (
                _self,
                sender,
                path,
                iface,
                member,
                cb,
            ): (
                LuaValue,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<Function>,
            )| {
                let Some(cb) = cb else {
                    return vm::nil_err(lua, "expected a callback");
                };
                let rule = build_match_rule(
                    sender.as_deref(),
                    path.as_deref(),
                    iface.as_deref(),
                    member.as_deref(),
                );
                let key = lua.create_registry_value(cb)?;
                let match_id = {
                    let mut state = inner_c.borrow_mut();
                    let Some(bus) = state.bus_mut(kind) else {
                        let _ = lua.remove_registry_value(key);
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    let id = bus.next_match_id;
                    bus.next_match_id = bus.next_match_id.wrapping_add(1).max(1);
                    bus.matches.insert(id, key);
                    let _ = bus.cmd_tx.send(BusCmd::AddMatch {
                        id,
                        sender,
                        path,
                        interface: iface,
                        member,
                        rule,
                    });
                    id
                };

                let inner_unsub = Rc::clone(&inner_c);
                let unsub = lua.create_function(move |lua, ()| {
                    let mut state = inner_unsub.borrow_mut();
                    if let Some(bus) = state.bus_mut(kind) {
                        if let Some(k) = bus.matches.remove(&match_id) {
                            let _ = lua.remove_registry_value(k);
                        }
                        let _ = bus.cmd_tx.send(BusCmd::RemoveMatch { id: match_id });
                    }
                    Ok(())
                })?;
                Ok(MultiValue::from_vec(vec![LuaValue::Function(unsub)]))
            },
        )?
    };
    tbl.set("on", on_fn.clone())?;
    tbl.set("subscribe", on_fn)?;

    let own_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(move |lua, (_self, name): (LuaValue, Option<String>)| {
            let Some(name) = name else {
                return vm::nil_err(lua, "expected a bus name");
            };
            let (reply_tx, reply_rx) = unbounded();
            {
                let mut state = inner_c.borrow_mut();
                let Some(bus) = state.bus_mut(kind) else {
                    return vm::nil_err(lua, "DbusClosed");
                };
                if bus
                    .cmd_tx
                    .send(BusCmd::OwnName {
                        name,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return vm::nil_err(lua, "DbusClosed");
                }
            }
            match reply_rx.recv_timeout(OWN_TIMEOUT) {
                Ok(Ok(())) => Ok(MultiValue::from_vec(vec![LuaValue::Boolean(true)])),
                Ok(Err(err)) => vm::nil_err(lua, err),
                Err(_) => vm::nil_err(lua, "cannot own the bus name"),
            }
        })?
    };
    tbl.set("own", own_fn.clone())?;
    tbl.set("own_name", own_fn)?;

    let export_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(
            move |lua,
                  (
                _self,
                path,
                iface,
                methods,
                props,
            ): (
                LuaValue,
                Option<String>,
                Option<String>,
                Option<Table>,
                Option<Table>,
            )| {
                let Some(path) = path else {
                    return vm::nil_err(lua, "expected an object path");
                };
                let Some(iface) = iface else {
                    return vm::nil_err(lua, "expected an interface");
                };
                let Some(methods_tbl) = methods else {
                    return vm::nil_err(lua, "expected a method table");
                };

                let parsed_methods = match parse_export_methods(lua, &methods_tbl) {
                    Ok(m) => m,
                    Err(err) => return vm::nil_err(lua, err),
                };
                let parsed_props = match props.as_ref() {
                    Some(ptbl) => match parse_export_properties(lua, ptbl) {
                        Ok(p) => p,
                        Err(err) => {
                            for m in parsed_methods {
                                let _ = lua.remove_registry_value(m.callback);
                            }
                            return vm::nil_err(lua, err);
                        }
                    },
                    None => Vec::new(),
                };

                let mut state = inner_c.borrow_mut();
                let Some(bus) = state.bus_mut(kind) else {
                    for m in parsed_methods {
                        let _ = lua.remove_registry_value(m.callback);
                    }
                    for p in parsed_props {
                        let _ = lua.remove_registry_value(p.get_callback);
                        if let Some(s) = p.set_callback {
                            let _ = lua.remove_registry_value(s);
                        }
                    }
                    return vm::nil_err(lua, "DbusClosed");
                };

                let export_id = bus.next_export_id;
                bus.next_export_id = bus.next_export_id.wrapping_add(1).max(1);

                let meta = ExportMeta {
                    id: export_id,
                    path: path.clone(),
                    interface: iface.clone(),
                    methods: parsed_methods
                        .iter()
                        .map(|m| ExportMethodMeta {
                            name: m.name.clone(),
                            input: m.input.clone(),
                            output: m.output.clone(),
                        })
                        .collect(),
                    properties: parsed_props
                        .iter()
                        .map(|p| ExportPropMeta {
                            name: p.name.clone(),
                            signature: p.signature.clone(),
                            writable: p.set_callback.is_some(),
                        })
                        .collect(),
                };

                if let Ok(mut guard) = bus.shared.exports.lock() {
                    guard.push(meta);
                }

                bus.exports.push(ExportEntry {
                    id: export_id,
                    path,
                    interface: iface,
                    methods: parsed_methods
                        .into_iter()
                        .map(|m| ExportMethodEntry {
                            name: m.name,
                            callback: m.callback,
                        })
                        .collect(),
                    properties: parsed_props,
                });

                Ok(MultiValue::from_vec(vec![LuaValue::Boolean(true)]))
            },
        )?
    };
    tbl.set("export", export_fn.clone())?;
    tbl.set("add_object", export_fn)?;

    {
        let inner_c = Rc::clone(&inner);
        tbl.set(
            "emit",
            lua.create_function(
                move |lua,
                      (
                    _self,
                    path,
                    iface,
                    member,
                    sig,
                    args,
                ): (
                    LuaValue,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    Option<Table>,
                )| {
                    let Some(path) = path else {
                        return vm::nil_err(lua, "expected an object path");
                    };
                    let Some(iface) = iface else {
                        return vm::nil_err(lua, "expected an interface");
                    };
                    let Some(member) = member else {
                        return vm::nil_err(lua, "expected a member");
                    };
                    let sig = sig.unwrap_or_default();
                    let body = match encode_typed_args(&sig, args.as_ref()) {
                        Ok(b) => b,
                        Err(err) => return vm::nil_err(lua, err),
                    };
                    let state = inner_c.borrow();
                    let bus = match kind {
                        BusKind::Session => state.session.as_ref(),
                        BusKind::System => state.system.as_ref(),
                    };
                    let Some(bus) = bus else {
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    if bus
                        .cmd_tx
                        .send(BusCmd::EmitSignal {
                            path,
                            interface: iface,
                            member,
                            body,
                        })
                        .is_err()
                    {
                        return vm::nil_err(lua, "DbusSendFailed");
                    }
                    Ok(MultiValue::from_vec(vec![LuaValue::Boolean(true)]))
                },
            )?,
        )?;
    }

    {
        let inner_c = Rc::clone(&inner);
        tbl.set(
            "emit_properties_changed",
            lua.create_function(
                move |lua,
                      (_self, path, iface, names_tbl): (
                    LuaValue,
                    Option<String>,
                    Option<String>,
                    Option<Table>,
                )| {
                    let Some(path) = path else {
                        return vm::nil_err(lua, "expected an object path");
                    };
                    let Some(iface) = iface else {
                        return vm::nil_err(lua, "expected an interface");
                    };
                    let Some(names_tbl) = names_tbl else {
                        return vm::nil_err(lua, "expected a property name list");
                    };

                    let mut prop_names = Vec::new();
                    let len = names_tbl.raw_len();
                    for idx in 1..=len {
                        match names_tbl.raw_get::<LuaValue>(idx)? {
                            LuaValue::String(s) => prop_names.push(s.to_str()?.to_string()),
                            _ => return vm::nil_err(lua, "expected string property names"),
                        }
                    }

                    let getters: Vec<(String, Option<(String, Function)>)> = {
                        let state = inner_c.borrow();
                        let bus = match kind {
                            BusKind::Session => state.session.as_ref(),
                            BusKind::System => state.system.as_ref(),
                        };
                        let Some(bus) = bus else {
                            return vm::nil_err(lua, "DbusClosed");
                        };
                        let export = bus
                            .exports
                            .iter()
                            .find(|e| e.path == path && e.interface == iface);
                        prop_names
                            .iter()
                            .map(|name| {
                                let found = export.and_then(|e| {
                                    e.properties.iter().find(|p| p.name == *name).and_then(|p| {
                                        let f =
                                            lua.registry_value::<Function>(&p.get_callback).ok()?;
                                        Some((p.signature.clone(), f))
                                    })
                                });
                                (name.clone(), found)
                            })
                            .collect()
                    };

                    let mut changed = Dict::new(&Signature::Str, &Signature::Variant);
                    let mut invalidated = Array::new(&Signature::Str);
                    for (name, found) in getters {
                        if let Some((sig, getter)) = found {
                            if let Ok(val) = getter.call::<LuaValue>(()) {
                                let mut cursor = 0usize;
                                if let Ok(zval) = encode_type(&sig, &mut cursor, &val) {
                                    let _ = changed.append(
                                        ZValue::Str(Str::from(name)),
                                        ZValue::Value(Box::new(zval)),
                                    );
                                    continue;
                                }
                            }
                        }
                        let _ = invalidated.append(ZValue::Str(Str::from(name)));
                    }

                    let body = match BodyPayload::from_values(vec![
                        ZValue::Str(Str::from(iface)),
                        ZValue::Dict(changed),
                        ZValue::Array(invalidated),
                    ]) {
                        Ok(b) => b,
                        Err(_) => return vm::nil_err(lua, "DbusEmitFailed"),
                    };

                    let state = inner_c.borrow();
                    let bus = match kind {
                        BusKind::Session => state.session.as_ref(),
                        BusKind::System => state.system.as_ref(),
                    };
                    let Some(bus) = bus else {
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    if bus
                        .cmd_tx
                        .send(BusCmd::EmitSignal {
                            path,
                            interface: "org.freedesktop.DBus.Properties".to_string(),
                            member: "PropertiesChanged".to_string(),
                            body,
                        })
                        .is_err()
                    {
                        return vm::nil_err(lua, "DbusEmitFailed");
                    }
                    Ok(MultiValue::from_vec(vec![LuaValue::Boolean(true)]))
                },
            )?,
        )?;
    }

    Ok(tbl)
}

struct ParsedMethod {
    name: String,
    input: String,
    output: String,
    callback: RegistryKey,
}

fn parse_export_methods(lua: &Lua, root: &Table) -> Result<Vec<ParsedMethod>, String> {
    let mut methods: Vec<ParsedMethod> = Vec::new();
    let mut current = Some(root.clone());

    for _ in 0..8 {
        let Some(tbl) = current else {
            break;
        };
        for pair in tbl.pairs::<LuaValue, LuaValue>() {
            let (k, v) = pair.map_err(|_| "ExpectedMethod".to_string())?;
            let LuaValue::String(name_str) = k else {
                return Err("ExpectedMethod".to_string());
            };
            let LuaValue::Table(spec) = v else {
                return Err("ExpectedMethod".to_string());
            };
            let name = name_str
                .to_str()
                .map_err(|_| "ExpectedMethod".to_string())?
                .to_string();
            if methods.iter().any(|m| m.name == name) {
                continue;
            }
            let input = match spec.get::<LuaValue>("input") {
                Ok(LuaValue::String(s)) => s.to_str().map(|x| x.to_string()).unwrap_or_default(),
                _ => String::new(),
            };
            let output = match spec.get::<LuaValue>("output") {
                Ok(LuaValue::String(s)) => s.to_str().map(|x| x.to_string()).unwrap_or_default(),
                _ => String::new(),
            };
            let func = match spec.get::<LuaValue>("call") {
                Ok(LuaValue::Function(f)) => f,
                _ => return Err("ExpectedCallback".to_string()),
            };
            let callback = lua
                .create_registry_value(func)
                .map_err(|_| "OutOfMemory".to_string())?;
            methods.push(ParsedMethod {
                name,
                input,
                output,
                callback,
            });
        }

        current = tbl
            .metatable()
            .and_then(|mt| mt.get::<LuaValue>("__index").ok())
            .and_then(|v| match v {
                LuaValue::Table(t) => Some(t),
                _ => None,
            });
    }

    Ok(methods)
}

fn parse_export_properties(lua: &Lua, tbl: &Table) -> Result<Vec<ExportPropEntry>, String> {
    let mut props = Vec::new();
    for pair in tbl.pairs::<LuaValue, LuaValue>() {
        let (k, v) = pair.map_err(|_| "ExpectedProperty".to_string())?;
        let LuaValue::String(name_str) = k else {
            return Err("ExpectedProperty".to_string());
        };
        let LuaValue::Table(spec) = v else {
            return Err("ExpectedProperty".to_string());
        };
        let name = name_str
            .to_str()
            .map_err(|_| "ExpectedProperty".to_string())?
            .to_string();
        let signature = match spec.get::<LuaValue>("signature") {
            Ok(LuaValue::String(s)) => s
                .to_str()
                .map_err(|_| "ExpectedSignature".to_string())?
                .to_string(),
            _ => return Err("ExpectedSignature".to_string()),
        };
        let get_fn = match spec.get::<LuaValue>("get") {
            Ok(LuaValue::Function(f)) => f,
            _ => return Err("ExpectedCallback".to_string()),
        };
        let get_callback = lua
            .create_registry_value(get_fn)
            .map_err(|_| "OutOfMemory".to_string())?;
        let set_callback = match spec.get::<LuaValue>("set") {
            Ok(LuaValue::Function(f)) => Some(
                lua.create_registry_value(f)
                    .map_err(|_| "OutOfMemory".to_string())?,
            ),
            _ => None,
        };
        props.push(ExportPropEntry {
            name,
            signature,
            get_callback,
            set_callback,
        });
    }
    Ok(props)
}

fn run_bus_worker(
    kind: BusKind,
    cmd_rx: Receiver<BusCmd>,
    call_rx: Receiver<CallJob>,
    evt_tx: Sender<BusEvent>,
    waker: Waker,
    shared: Arc<SharedBusState>,
    ready_tx: Sender<Result<(), String>>,
) {
    let conn = match kind {
        BusKind::Session => Connection::session(),
        BusKind::System => Connection::system(),
    };
    let conn = match conn {
        Ok(c) => {
            let _ = ready_tx.send(Ok(()));
            c
        }
        Err(err) => {
            let _ = ready_tx.send(Err(format!("DbusOpenFailed: {err}")));
            return;
        }
    };

    let mut owned_names: Vec<String> = Vec::new();
    let mut call_workers = Vec::with_capacity(CALL_WORKERS);
    for idx in 0..CALL_WORKERS {
        let conn_c = conn.clone();
        let call_rx_c = call_rx.clone();
        let evt_tx_c = evt_tx.clone();
        let waker_c = waker.clone();
        if let Ok(h) = thread::Builder::new()
            .name(format!("hati-dbus-call-{idx}"))
            .spawn(move || {
                while let Ok(job) = call_rx_c.recv() {
                    let result = execute_call(&conn_c, job.destination, job.path, job.interface, job.member, job.body);
                    let _ = evt_tx_c.send(BusEvent::CallReply {
                        bus: kind,
                        call_id: job.call_id,
                        result,
                    });
                    waker_c.wake();
                }
            })
        {
            call_workers.push(h);
        }
    }

    let reader_conn = conn.clone();
    let reader_shared = Arc::clone(&shared);
    let reader_evt = evt_tx.clone();
    let reader_waker = waker.clone();
    let _reader = thread::Builder::new()
        .name("hati-dbus-reader".to_string())
        .spawn(move || {
            let iter = MessageIterator::from(&reader_conn);
            for item in iter {
                if reader_shared.shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(msg) = item else {
                    break;
                };
                match msg.message_type() {
                    MsgType::Signal => {
                        dispatch_signal(kind, &msg, &reader_shared, &reader_evt, &reader_waker);
                    }
                    MsgType::MethodCall => {
                        dispatch_method_call(
                            kind,
                            &reader_conn,
                            msg,
                            &reader_shared,
                            &reader_evt,
                            &reader_waker,
                        );
                    }
                    _ => {}
                }
            }
        });

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            BusCmd::AddMatch {
                id,
                sender,
                path,
                interface,
                member,
                rule,
            } => {
                let _ = conn.call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "AddMatch",
                    &(rule.as_str(),),
                );
                let resolved_owner = sender.as_deref().and_then(|s| {
                    if s.starts_with(':') || s == "org.freedesktop.DBus" {
                        None
                    } else {
                        conn.call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "GetNameOwner",
                            &(s,),
                        )
                        .ok()
                        .and_then(|reply| reply.body().deserialize::<String>().ok())
                    }
                });
                if let Ok(mut guard) = shared.filters.lock() {
                    guard.push(SignalFilter {
                        id,
                        sender,
                        resolved_owner,
                        path,
                        interface,
                        member,
                        rule,
                    });
                }
            }
            BusCmd::RemoveMatch { id } => {
                let removed_rule = shared.filters.lock().ok().and_then(|mut guard| {
                    let pos = guard.iter().position(|f| f.id == id)?;
                    Some(guard.remove(pos).rule)
                });
                if let Some(rule) = removed_rule {
                    let _ = conn.call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "RemoveMatch",
                        &(rule.as_str(),),
                    );
                }
            }
            BusCmd::OwnName { name, reply } => {
                let res = conn
                    .request_name(name.as_str())
                    .map(|_| {
                        owned_names.push(name);
                    })
                    .map_err(|_| "cannot own the bus name".to_string());
                let _ = reply.send(res);
            }
            BusCmd::EmitSignal {
                path,
                interface,
                member,
                body,
            } => {
                if let Ok(builder) = Message::signal(path.as_str(), interface.as_str(), member.as_str())
                    .map_err(|e| e.to_string())
                    .and_then(|b| body.build_message(b).map_err(|e| e.to_string()))
                {
                    let _ = conn.send(&builder);
                }
            }
            BusCmd::SendMethodReturn { call_msg, body } => {
                if let Ok(builder) = Message::method_return(&call_msg.header()) {
                    if let Ok(reply) = body.build_message(builder) {
                        let _ = conn.send(&reply);
                    }
                }
            }
            BusCmd::SendMethodError {
                call_msg,
                error_name,
                detail,
            } => {
                send_error_reply(&conn, &call_msg, &error_name, &detail);
            }
            BusCmd::Shutdown => {
                break;
            }
        }
    }

    for name in owned_names {
        let _ = conn.release_name(name.as_str());
    }
    drop(conn);
    drop(call_rx);
    for h in call_workers {
        let _ = h.join();
    }
}

fn execute_call(
    conn: &Connection,
    destination: String,
    path: String,
    interface: String,
    member: String,
    body: BodyPayload,
) -> Result<Message, String> {
    let res = match body {
        BodyPayload::Empty => conn.call_method(
            Some(destination.as_str()),
            path.as_str(),
            Some(interface.as_str()),
            member.as_str(),
            &(),
        ),
        BodyPayload::Fields(structure) => conn.call_method(
            Some(destination.as_str()),
            path.as_str(),
            Some(interface.as_str()),
            member.as_str(),
            &structure,
        ),
    };
    res.map_err(format_zbus_error)
}

fn format_zbus_error(err: zbus::Error) -> String {
    match err {
        zbus::Error::MethodError(name, detail, _) => match detail {
            Some(msg) if !msg.is_empty() => format!("{name}: {msg}"),
            _ => name.to_string(),
        },
        other => other.to_string(),
    }
}

fn send_error_reply(conn: &Connection, call_msg: &Message, error_name: &str, detail: &str) {
    if let Ok(builder) = Message::error(&call_msg.header(), error_name) {
        if let Ok(reply) = builder.build(&(detail,)) {
            let _ = conn.send(&reply);
        }
    }
}

fn dispatch_signal(
    kind: BusKind,
    msg: &Message,
    shared: &SharedBusState,
    evt_tx: &Sender<BusEvent>,
    waker: &Waker,
) {
    let hdr = msg.header();
    let msg_sender = hdr.sender().map(|s| s.as_str());
    let msg_path = hdr.path().map(|p| p.as_str());
    let msg_iface = hdr.interface().map(|i| i.as_str());
    let msg_member = hdr.member().map(|m| m.as_str());

    let matched_ids: Vec<u32> = {
        let Ok(guard) = shared.filters.lock() else {
            return;
        };
        guard
            .iter()
            .filter(|f| {
                if let Some(m) = f.member.as_deref() {
                    if msg_member != Some(m) {
                        return false;
                    }
                }
                if let Some(i) = f.interface.as_deref() {
                    if msg_iface != Some(i) {
                        return false;
                    }
                }
                if let Some(p) = f.path.as_deref() {
                    if msg_path != Some(p) {
                        return false;
                    }
                }
                if let Some(s) = f.sender.as_deref() {
                    let direct = msg_sender == Some(s);
                    let resolved = f.resolved_owner.as_deref().is_some()
                        && msg_sender == f.resolved_owner.as_deref();
                    if !direct && !resolved {
                        return false;
                    }
                }
                true
            })
            .map(|f| f.id)
            .collect()
    };

    if matched_ids.is_empty() {
        return;
    }
    for match_id in matched_ids {
        let _ = evt_tx.send(BusEvent::Signal {
            bus: kind,
            match_id,
            msg: msg.clone(),
        });
    }
    waker.wake();
}

fn dispatch_method_call(
    kind: BusKind,
    conn: &Connection,
    msg: Message,
    shared: &SharedBusState,
    evt_tx: &Sender<BusEvent>,
    waker: &Waker,
) {
    let hdr = msg.header();
    let path = hdr.path().map(|p| p.as_str()).unwrap_or("");
    let iface = hdr.interface().map(|i| i.as_str()).unwrap_or("");
    let member = hdr.member().map(|m| m.as_str()).unwrap_or("");

    if iface == "org.freedesktop.DBus.Peer" {
        match member {
            "Ping" => {
                if let Ok(builder) = Message::method_return(&hdr) {
                    if let Ok(reply) = builder.build(&()) {
                        let _ = conn.send(&reply);
                    }
                }
                return;
            }
            "GetMachineId" => {
                let id = std::fs::read_to_string("/etc/machine-id")
                    .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if let Ok(builder) = Message::method_return(&hdr) {
                    if let Ok(reply) = builder.build(&(id,)) {
                        let _ = conn.send(&reply);
                    }
                }
                return;
            }
            _ => {}
        }
    }

    if iface == "org.freedesktop.DBus.Introspectable" && member == "Introspect" {
        let xml = build_introspect_xml(path, shared);
        if let Ok(builder) = Message::method_return(&hdr) {
            if let Ok(reply) = builder.build(&(xml,)) {
                let _ = conn.send(&reply);
            }
        }
        return;
    }

    if iface == "org.freedesktop.DBus.Properties" {
        match member {
            "Get" => {
                let Ok((target_iface, prop_name)) = msg.body().deserialize::<(String, String)>()
                else {
                    send_error_reply(
                        conn,
                        &msg,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "invalid arguments",
                    );
                    return;
                };
                let found = shared.exports.lock().ok().and_then(|guard| {
                    guard
                        .iter()
                        .find(|e| e.path == path && e.interface == target_iface)
                        .and_then(|e| {
                            e.properties
                                .iter()
                                .find(|p| p.name == prop_name)
                                .map(|p| (e.id, p.signature.clone()))
                        })
                });
                match found {
                    Some((export_id, prop_sig)) => {
                        let _ = evt_tx.send(BusEvent::IncomingPropGet {
                            bus: kind,
                            export_id,
                            prop_name,
                            prop_sig,
                            msg,
                        });
                        waker.wake();
                    }
                    None => {
                        send_error_reply(
                            conn,
                            &msg,
                            "org.freedesktop.DBus.Error.UnknownProperty",
                            "unknown property",
                        );
                    }
                }
                return;
            }
            "Set" => {
                let parsed: Option<(String, String)> = msg
                    .body()
                    .deserialize::<Structure<'_>>()
                    .ok()
                    .and_then(|st| {
                        let fields = st.fields();
                        if fields.len() < 2 {
                            return None;
                        }
                        let i = match &fields[0] {
                            ZValue::Str(s) => s.to_string(),
                            _ => return None,
                        };
                        let p = match &fields[1] {
                            ZValue::Str(s) => s.to_string(),
                            _ => return None,
                        };
                        Some((i, p))
                    });
                let Some((target_iface, prop_name)) = parsed else {
                    send_error_reply(
                        conn,
                        &msg,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "invalid arguments",
                    );
                    return;
                };
                let found = shared.exports.lock().ok().and_then(|guard| {
                    guard
                        .iter()
                        .find(|e| e.path == path && e.interface == target_iface)
                        .map(|e| e.id)
                });
                match found {
                    Some(export_id) => {
                        let _ = evt_tx.send(BusEvent::IncomingPropSet {
                            bus: kind,
                            export_id,
                            prop_name,
                            msg,
                        });
                        waker.wake();
                    }
                    None => {
                        send_error_reply(
                            conn,
                            &msg,
                            "org.freedesktop.DBus.Error.UnknownProperty",
                            "unknown property",
                        );
                    }
                }
                return;
            }
            "GetAll" => {
                let Ok(target_iface) = msg.body().deserialize::<String>() else {
                    send_error_reply(
                        conn,
                        &msg,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "invalid arguments",
                    );
                    return;
                };
                let found = shared.exports.lock().ok().and_then(|guard| {
                    guard
                        .iter()
                        .find(|e| e.path == path && e.interface == target_iface)
                        .map(|e| e.id)
                });
                match found {
                    Some(export_id) => {
                        let _ = evt_tx.send(BusEvent::IncomingPropGetAll {
                            bus: kind,
                            export_id,
                            msg,
                        });
                        waker.wake();
                    }
                    None => {
                        let empty: HashMap<String, zbus::zvariant::OwnedValue> = HashMap::new();
                        if let Ok(builder) = Message::method_return(&hdr) {
                            if let Ok(reply) = builder.build(&empty) {
                                let _ = conn.send(&reply);
                            }
                        }
                    }
                }
                return;
            }
            _ => {}
        }
    }

    let found = shared.exports.lock().ok().and_then(|guard| {
        guard
            .iter()
            .find(|e| e.path == path && (iface.is_empty() || e.interface == iface))
            .and_then(|e| {
                e.methods
                    .iter()
                    .find(|m| m.name == member)
                    .map(|m| (e.id, m.name.clone(), m.output.clone()))
            })
    });

    match found {
        Some((export_id, method_name, output_sig)) => {
            let _ = evt_tx.send(BusEvent::IncomingMethod {
                bus: kind,
                export_id,
                method_name,
                output_sig,
                msg,
            });
            waker.wake();
        }
        None => {
            send_error_reply(
                conn,
                &msg,
                "org.freedesktop.DBus.Error.UnknownMethod",
                "unknown method",
            );
        }
    }
}

fn build_introspect_xml(path: &str, shared: &SharedBusState) -> String {
    let mut xml = String::from(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n\"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n",
    );
    xml.push_str("  <interface name=\"org.freedesktop.DBus.Peer\">\n");
    xml.push_str("    <method name=\"Ping\"/>\n");
    xml.push_str("    <method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\n");
    xml.push_str("  </interface>\n");
    xml.push_str("  <interface name=\"org.freedesktop.DBus.Introspectable\">\n");
    xml.push_str("    <method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\n");
    xml.push_str("  </interface>\n");
    xml.push_str("  <interface name=\"org.freedesktop.DBus.Properties\">\n");
    xml.push_str("    <method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\n");
    xml.push_str("    <method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\n");
    xml.push_str("    <method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\n");
    xml.push_str("  </interface>\n");

    let mut children: Vec<String> = Vec::new();
    let prefix = if path == "/" {
        "/".to_string()
    } else {
        format!("{path}/")
    };

    if let Ok(guard) = shared.exports.lock() {
        for export in guard.iter() {
            if export.path == path {
                xml.push_str(&format!("  <interface name=\"{}\">\n", export.interface));
                for m in &export.methods {
                    xml.push_str(&format!("    <method name=\"{}\">\n", m.name));
                    for arg_sig in split_signature(&m.input) {
                        xml.push_str(&format!(
                            "      <arg type=\"{arg_sig}\" direction=\"in\"/>\n"
                        ));
                    }
                    for arg_sig in split_signature(&m.output) {
                        xml.push_str(&format!(
                            "      <arg type=\"{arg_sig}\" direction=\"out\"/>\n"
                        ));
                    }
                    xml.push_str("    </method>\n");
                }
                for p in &export.properties {
                    let access = if p.writable { "readwrite" } else { "read" };
                    xml.push_str(&format!(
                        "    <property name=\"{}\" type=\"{}\" access=\"{access}\"/>\n",
                        p.name, p.signature
                    ));
                }
                xml.push_str("  </interface>\n");
            } else if let Some(rest) = export.path.strip_prefix(&prefix) {
                let child = rest.split('/').next().unwrap_or("");
                if !child.is_empty() && !children.iter().any(|c| c == child) {
                    children.push(child.to_string());
                }
            }
        }
    }

    for child in children {
        xml.push_str(&format!("  <node name=\"{child}\"/>\n"));
    }
    xml.push_str("</node>\n");
    xml
}

fn build_match_rule(
    sender: Option<&str>,
    path: Option<&str>,
    iface: Option<&str>,
    member: Option<&str>,
) -> String {
    let mut parts = vec!["type='signal'".to_string()];
    if let Some(s) = sender {
        parts.push(format!("sender='{s}'"));
    }
    if let Some(p) = path {
        parts.push(format!("path='{p}'"));
    }
    if let Some(i) = iface {
        parts.push(format!("interface='{i}'"));
    }
    if let Some(m) = member {
        parts.push(format!("member='{m}'"));
    }
    parts.join(",")
}

fn decode_message_body(lua: &Lua, msg: &Message) -> LuaResult<Table> {
    let out = lua.create_table()?;
    let body = msg.body();
    if body.is_empty() {
        return Ok(out);
    }

    let fields: Vec<ZValue<'_>> = match body.deserialize::<Structure<'_>>() {
        Ok(st) => st.into_fields(),
        Err(_) => {
            let single = body
                .deserialize::<ZValue<'_>>()
                .map_err(|err| mlua::Error::external(err.to_string()))?;
            vec![single]
        }
    };

    for (idx, val) in fields.iter().enumerate() {
        out.raw_set(idx + 1, zvalue_to_lua(lua, val)?)?;
    }
    Ok(out)
}

fn zvalue_to_lua(lua: &Lua, value: &ZValue<'_>) -> LuaResult<LuaValue> {
    match value {
        ZValue::Value(inner) => zvalue_to_lua(lua, inner),
        ZValue::Str(s) => Ok(LuaValue::String(lua.create_string(s.as_str())?)),
        ZValue::ObjectPath(p) => Ok(LuaValue::String(lua.create_string(p.as_str())?)),
        ZValue::Signature(sig) => Ok(LuaValue::String(lua.create_string(sig.to_string())?)),
        ZValue::Bool(b) => Ok(LuaValue::Boolean(*b)),
        ZValue::U8(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::I16(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::U16(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::I32(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::U32(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::I64(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::U64(n) => Ok(LuaValue::Number(*n as f64)),
        ZValue::F64(n) => Ok(LuaValue::Number(*n)),
        ZValue::Fd(fd) => Ok(LuaValue::Number(fd.as_raw_fd() as f64)),
        ZValue::Array(arr) => {
            if *arr.element_signature() == Signature::U8 {
                let mut bytes = Vec::with_capacity(arr.len());
                for elem in arr.iter() {
                    if let ZValue::U8(b) = elem {
                        bytes.push(*b);
                    }
                }
                Ok(LuaValue::String(lua.create_string(&bytes)?))
            } else {
                let tbl = lua.create_table_with_capacity(arr.len(), 0)?;
                for (idx, elem) in arr.iter().enumerate() {
                    tbl.raw_set(idx + 1, zvalue_to_lua(lua, elem)?)?;
                }
                Ok(LuaValue::Table(tbl))
            }
        }
        ZValue::Dict(dict) => {
            let tbl = lua.create_table()?;
            for (k, v) in dict.iter() {
                tbl.raw_set(zvalue_to_lua(lua, k)?, zvalue_to_lua(lua, v)?)?;
            }
            Ok(LuaValue::Table(tbl))
        }
        ZValue::Structure(st) => {
            let fields = st.fields();
            let tbl = lua.create_table_with_capacity(fields.len(), 0)?;
            for (idx, f) in fields.iter().enumerate() {
                tbl.raw_set(idx + 1, zvalue_to_lua(lua, f)?)?;
            }
            Ok(LuaValue::Table(tbl))
        }
    }
}

fn encode_untyped_args(args: &LuaValue) -> Result<BodyPayload, String> {
    match args {
        LuaValue::Nil => Ok(BodyPayload::Empty),
        LuaValue::Table(tbl) => {
            let count = tbl.raw_len();
            let mut values = Vec::with_capacity(count);
            for idx in 1..=count {
                let val: LuaValue = tbl
                    .raw_get(idx)
                    .map_err(|_| "UnsupportedArgument".to_string())?;
                values.push(encode_untyped_value(&val)?);
            }
            BodyPayload::from_values(values)
        }
        _ => Err("UnsupportedArgument".to_string()),
    }
}

fn encode_untyped_value(val: &LuaValue) -> Result<ZValue<'static>, String> {
    match val {
        LuaValue::String(s) => {
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?
                .to_string();
            Ok(ZValue::Str(Str::from(text)))
        }
        LuaValue::Boolean(b) => Ok(ZValue::Bool(*b)),
        LuaValue::Integer(i) => Ok(ZValue::I32(*i)),
        LuaValue::Number(n) => {
            if n.is_finite()
                && *n == n.trunc()
                && *n >= i32::MIN as f64
                && *n <= i32::MAX as f64
            {
                Ok(ZValue::I32(*n as i32))
            } else {
                Ok(ZValue::F64(*n))
            }
        }
        _ => Err("UnsupportedArgument".to_string()),
    }
}

fn encode_typed_args(signature: &str, args: Option<&Table>) -> Result<BodyPayload, String> {
    if signature.is_empty() {
        return Ok(BodyPayload::Empty);
    }
    let Some(tbl) = args else {
        return Err("UnsupportedArgument".to_string());
    };
    let mut cursor = 0usize;
    let mut pos = 1usize;
    let mut values = Vec::new();
    while cursor < signature.len() {
        let val: LuaValue = tbl
            .raw_get(pos)
            .map_err(|_| "UnsupportedArgument".to_string())?;
        values.push(encode_type(signature, &mut cursor, &val)?);
        pos += 1;
    }
    BodyPayload::from_values(values)
}

fn encode_type(
    signature: &str,
    cursor: &mut usize,
    val: &LuaValue,
) -> Result<ZValue<'static>, String> {
    let bytes = signature.as_bytes();
    if *cursor >= bytes.len() {
        return Err("ShortSignature".to_string());
    }
    match bytes[*cursor] {
        b'a' => {
            *cursor += 1;
            let start = *cursor;
            let end = type_end(signature, start);
            let inner = &signature[start..end];
            *cursor = end;

            if inner == "y" {
                let mut arr = Array::new(&Signature::U8);
                match val {
                    LuaValue::String(s) => {
                        for b in s.as_bytes().iter() {
                            arr.append(ZValue::U8(*b))
                                .map_err(|_| "DbusWriteFailed".to_string())?;
                        }
                        return Ok(ZValue::Array(arr));
                    }
                    LuaValue::Table(tbl) => {
                        let count = tbl.raw_len();
                        for idx in 1..=count {
                            let elem: LuaValue = tbl
                                .raw_get(idx)
                                .map_err(|_| "UnsupportedArgument".to_string())?;
                            let n = lua_to_f64(&elem)?;
                            let b = n.clamp(0.0, 255.0) as u8;
                            arr.append(ZValue::U8(b))
                                .map_err(|_| "DbusWriteFailed".to_string())?;
                        }
                        return Ok(ZValue::Array(arr));
                    }
                    _ => return Err("UnsupportedArgument".to_string()),
                }
            }

            let LuaValue::Table(tbl) = val else {
                return Err("UnsupportedArgument".to_string());
            };

            if inner.starts_with('{') && inner.ends_with('}') && inner.len() >= 4 {
                let entry_sig = &inner[1..inner.len() - 1];
                let key_sig_str = &entry_sig[0..1];
                let val_sig_str = &entry_sig[1..];
                let key_sig = Signature::from_str(key_sig_str)
                    .map_err(|_| "BadSignature".to_string())?;
                let val_sig = Signature::from_str(val_sig_str)
                    .map_err(|_| "BadSignature".to_string())?;
                let mut dict = Dict::new(&key_sig, &val_sig);
                for pair in tbl.pairs::<LuaValue, LuaValue>() {
                    let (k, v) = pair.map_err(|_| "UnsupportedArgument".to_string())?;
                    let mut kc = 0usize;
                    let mut vc = 0usize;
                    let zk = encode_type(key_sig_str, &mut kc, &k)?;
                    let zv = encode_type(val_sig_str, &mut vc, &v)?;
                    dict.append(zk, zv)
                        .map_err(|_| "DbusWriteFailed".to_string())?;
                }
                Ok(ZValue::Dict(dict))
            } else {
                let elem_sig =
                    Signature::from_str(inner).map_err(|_| "BadSignature".to_string())?;
                let mut arr = Array::new(&elem_sig);
                let count = tbl.raw_len();
                for idx in 1..=count {
                    let elem: LuaValue = tbl
                        .raw_get(idx)
                        .map_err(|_| "UnsupportedArgument".to_string())?;
                    let mut sub = 0usize;
                    let zv = encode_type(inner, &mut sub, &elem)?;
                    arr.append(zv).map_err(|_| "DbusWriteFailed".to_string())?;
                }
                Ok(ZValue::Array(arr))
            }
        }
        b'(' => {
            let open_pos = *cursor;
            let close_pos = find_matching_close(signature, open_pos, b'(', b')')
                .ok_or_else(|| "BadSignature".to_string())?;
            let inner = &signature[open_pos + 1..close_pos];
            *cursor = close_pos + 1;
            let LuaValue::Table(tbl) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let mut sb = StructureBuilder::new();
            let mut sub = 0usize;
            let mut pos = 1usize;
            while sub < inner.len() {
                let elem: LuaValue = tbl
                    .raw_get(pos)
                    .map_err(|_| "UnsupportedArgument".to_string())?;
                let zv = encode_type(inner, &mut sub, &elem)?;
                sb.push_value(zv);
                pos += 1;
            }
            let st = sb.build().map_err(|_| "DbusWriteFailed".to_string())?;
            Ok(ZValue::Structure(st))
        }
        b'v' => {
            *cursor += 1;
            let LuaValue::Table(tbl) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let inner_sig = match tbl.get::<LuaValue>("signature") {
                Ok(LuaValue::String(s)) => s
                    .to_str()
                    .map_err(|_| "UnsupportedArgument".to_string())?
                    .to_string(),
                _ => return Err("UnsupportedArgument".to_string()),
            };
            let inner_val: LuaValue = tbl
                .get("value")
                .map_err(|_| "UnsupportedArgument".to_string())?;
            let mut sub = 0usize;
            let zv = encode_type(&inner_sig, &mut sub, &inner_val)?;
            Ok(ZValue::Value(Box::new(zv)))
        }
        kind => {
            *cursor += 1;
            encode_basic(kind, val)
        }
    }
}

fn encode_basic(kind: u8, val: &LuaValue) -> Result<ZValue<'static>, String> {
    match kind {
        b's' => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?
                .to_string();
            Ok(ZValue::Str(Str::from(text)))
        }
        b'o' => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?
                .to_string();
            let path =
                ObjectPath::try_from(text).map_err(|_| "UnsupportedArgument".to_string())?;
            Ok(ZValue::ObjectPath(path))
        }
        b'g' => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?;
            let sig = Signature::from_str(&text).map_err(|_| "UnsupportedArgument".to_string())?;
            Ok(ZValue::Signature(sig))
        }
        b'b' => {
            let truthy = match val {
                LuaValue::Nil => false,
                LuaValue::Boolean(b) => *b,
                _ => true,
            };
            Ok(ZValue::Bool(truthy))
        }
        b'y' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' => {
            let num = lua_to_f64(val)?;
            if kind != b'd' && !num.is_finite() {
                return Err("UnsupportedArgument".to_string());
            }
            Ok(match kind {
                b'y' => ZValue::U8(num.clamp(0.0, 255.0) as u8),
                b'n' => ZValue::I16(num.clamp(-32768.0, 32767.0) as i16),
                b'q' => ZValue::U16(num.clamp(0.0, 65535.0) as u16),
                b'i' => ZValue::I32(num.clamp(-2147483648.0, 2147483647.0) as i32),
                b'u' => ZValue::U32(num.clamp(0.0, 4294967295.0) as u32),
                b'x' => ZValue::I64(num.clamp(-9007199254740992.0, 9007199254740992.0) as i64),
                b't' => ZValue::U64(num.clamp(0.0, 9007199254740992.0) as u64),
                b'd' => ZValue::F64(num),
                _ => unreachable!(),
            })
        }
        _ => Err("UnsupportedArgument".to_string()),
    }
}

fn lua_to_f64(val: &LuaValue) -> Result<f64, String> {
    match val {
        LuaValue::Number(n) => Ok(*n),
        LuaValue::Integer(i) => Ok(*i as f64),
        _ => Err("UnsupportedArgument".to_string()),
    }
}

fn find_matching_close(signature: &str, start: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = signature.as_bytes();
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if b == open {
            depth += 1;
        } else if b == close {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn type_end(signature: &str, start: usize) -> usize {
    let bytes = signature.as_bytes();
    if start >= bytes.len() {
        return start;
    }
    match bytes[start] {
        b'a' => type_end(signature, start + 1),
        b'(' => find_matching_close(signature, start, b'(', b')').unwrap_or(bytes.len() - 1) + 1,
        b'{' => find_matching_close(signature, start, b'{', b'}').unwrap_or(bytes.len() - 1) + 1,
        _ => start + 1,
    }
}

fn split_signature(signature: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < signature.len() {
        let end = type_end(signature, pos);
        if end <= pos {
            break;
        }
        out.push(&signature[pos..end]);
        pos = end;
    }
    out
}

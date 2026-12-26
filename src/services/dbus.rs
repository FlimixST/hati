use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value as LuaValue};
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::{Message, Type as MsgType};
use zbus::zvariant::{
    Array, Dict, ObjectPath, Signature, Str, Structure, StructureBuilder, Value as ZValue,
};

use crate::runtime::{Waker, args, vm};
use crate::services::{lua_to_f64, next_id, next_id_u64};

const OWN_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_BACKOFF: Duration = Duration::from_secs(5);
const CALL_WORKERS: usize = 2;
const CMD_CHANNEL_CAP: usize = 256;
const CALL_CHANNEL_CAP: usize = 256;
const EVT_CHANNEL_CAP: usize = 512;
const MAX_IN_FLIGHT_CALLS: usize = 64;
const MAX_VARIANT_DEPTH: u32 = 64;
const NAME_OWNER_CHANGED_RULE: &str = "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";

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
        cancelled: Arc<AtomicBool>,
    },
    RestoreNames {
        names: Vec<String>,
        reply: Sender<()>,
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
    cmd_tx: Option<Sender<BusCmd>>,
    call_tx: Option<Sender<CallJob>>,
    shared: Arc<SharedBusState>,
    next_match_id: u32,
    next_call_id: u64,
    next_export_id: u32,
    matches: HashMap<u32, RegistryKey>,
    calls: HashMap<u64, RegistryKey>,
    exports: Vec<ExportEntry>,
    owned_names: Vec<String>,
    thread: Option<JoinHandle<()>>,
}

impl BusHandle {
    fn open(kind: BusKind, evt_tx: Sender<BusEvent>, waker: Waker) -> Result<Self, String> {
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let (cmd_tx, cmd_rx) = bounded::<BusCmd>(CMD_CHANNEL_CAP);
        let (call_tx, call_rx) = bounded::<CallJob>(CALL_CHANNEL_CAP);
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
                cmd_tx: Some(cmd_tx_c),
                call_tx: Some(call_tx),
                shared,
                next_match_id: 1,
                next_call_id: 1,
                next_export_id: 1,
                matches: HashMap::new(),
                calls: HashMap::new(),
                exports: Vec::new(),
                owned_names: Vec::new(),
                thread: Some(worker),
            }),
            Ok(Err(err)) => {
                shared.shutdown.store(true, Ordering::SeqCst);
                let _ = worker.join();
                Err(err)
            }
            Err(RecvTimeoutError::Timeout) => {
                shared.shutdown.store(true, Ordering::SeqCst);
                let _ = cmd_tx_c.try_send(BusCmd::Shutdown);
                Err("dbus connect timeout".to_string())
            }
            Err(RecvTimeoutError::Disconnected) => {
                shared.shutdown.store(true, Ordering::SeqCst);
                let _ = worker.join();
                Err("dbus exited during startup".to_string())
            }
        }
    }

    fn send_cmd(&self, cmd: BusCmd) -> Result<(), &'static str> {
        let Some(tx) = &self.cmd_tx else {
            return Err("DbusClosed");
        };
        match tx.try_send(cmd) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("DbusBusy"),
            Err(TrySendError::Disconnected(_)) => Err("DbusClosed"),
        }
    }

    fn shutdown(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.call_tx.take();
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.try_send(BusCmd::Shutdown);
        }
        self.matches.clear();
        self.calls.clear();
        self.exports.clear();
        self.owned_names.clear();
        if let Some(handle) = self.thread.take() {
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
    session_backoff: Option<Instant>,
    system_backoff: Option<Instant>,
}

impl DbusInner {
    fn bus(&self, kind: BusKind) -> Option<&BusHandle> {
        match kind {
            BusKind::Session => self.session.as_ref(),
            BusKind::System => self.system.as_ref(),
        }
    }

    fn export(&self, kind: BusKind, id: u32) -> Option<&ExportEntry> {
        self.bus(kind)?.exports.iter().find(|e| e.id == id)
    }

    fn bus_mut(&mut self, kind: BusKind) -> Option<&mut BusHandle> {
        match kind {
            BusKind::Session => self.session.as_mut(),
            BusKind::System => self.system.as_mut(),
        }
    }

    fn ensure_bus(&mut self, kind: BusKind) -> Result<(), String> {
        let (slot, backoff) = match kind {
            BusKind::Session => (&mut self.session, &mut self.session_backoff),
            BusKind::System => (&mut self.system, &mut self.system_backoff),
        };
        if slot.is_some() {
            return Ok(());
        }
        if backoff.is_some_and(|t| t.elapsed() < CONNECT_BACKOFF) {
            return Err("dbus connect backoff".to_string());
        }
        match BusHandle::open(kind, self.evt_tx.clone(), self.waker.clone()) {
            Ok(handle) => {
                *backoff = None;
                *slot = Some(handle);
                Ok(())
            }
            Err(err) => {
                *backoff = Some(Instant::now());
                Err(err)
            }
        }
    }
    fn take_buses(&mut self) -> (Option<BusHandle>, Option<BusHandle>) {
        (self.session.take(), self.system.take())
    }
}

impl Drop for DbusInner {
    fn drop(&mut self) {
        let (session, system) = self.take_buses();
        if let Some(mut bus) = session {
            bus.shutdown();
        }
        if let Some(mut bus) = system {
            bus.shutdown();
        }
    }
}

/// Snapshot of D-Bus well-known names owned by a runtime, used to restore on reload failure.
pub struct DbusOwnedNamesBackup {
    entries: Vec<(BusKind, String)>,
}

/// D-Bus client and object server service backed by zbus worker threads.
#[derive(Clone)]
pub struct DbusService {
    inner: Rc<RefCell<DbusInner>>,
}

struct MethodError(&'static str, &'static str);

impl MethodError {
    const UNKNOWN_PROPERTY: Self = Self("UnknownProperty", "unknown property");

    fn failed(detail: &'static str) -> Self {
        Self("Failed", detail)
    }
}

type Reply = Result<BodyPayload, MethodError>;
type OnSignalArgs = (
    LuaValue,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Function>,
);
type EmitSignalArgs = (
    LuaValue,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Table>,
);

impl DbusService {
    pub fn new(waker: Waker) -> Self {
        let (evt_tx, evt_rx) = bounded(EVT_CHANNEL_CAP);
        Self {
            inner: Rc::new(RefCell::new(DbusInner {
                waker,
                evt_tx,
                evt_rx,
                session: None,
                system: None,
                session_backoff: None,
                system_backoff: None,
            })),
        }
    }

    pub fn create_module(&self, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&self.inner);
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

    pub fn pump(&self, lua: &Lua) {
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
                        state
                            .bus(bus)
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
                    let reply = self.handle_incoming_method(
                        lua,
                        bus,
                        export_id,
                        &method_name,
                        &output_sig,
                        &msg,
                    );
                    self.reply(bus, msg, reply);
                }
                BusEvent::IncomingPropGet {
                    bus,
                    export_id,
                    prop_name,
                    prop_sig,
                    msg,
                } => {
                    let reply =
                        self.handle_incoming_prop_get(lua, bus, export_id, &prop_name, &prop_sig);
                    self.reply(bus, msg, reply);
                }
                BusEvent::IncomingPropSet {
                    bus,
                    export_id,
                    prop_name,
                    msg,
                } => {
                    let reply =
                        self.handle_incoming_prop_set(lua, bus, export_id, &prop_name, &msg);
                    self.reply(bus, msg, reply);
                }
                BusEvent::IncomingPropGetAll {
                    bus,
                    export_id,
                    msg,
                } => {
                    let reply = self.handle_incoming_prop_get_all(lua, bus, export_id);
                    self.reply(bus, msg, reply);
                }
            }
        }
    }

    pub fn shutdown(&self) {
        let (session, system) = self.inner.borrow_mut().take_buses();
        if let Some(mut bus) = session {
            bus.shutdown();
        }
        if let Some(mut bus) = system {
            bus.shutdown();
        }
    }

    pub fn owned_names_snapshot(&self) -> DbusOwnedNamesBackup {
        let state = self.inner.borrow();
        let mut entries = Vec::new();
        for (kind, bus) in [
            (BusKind::Session, state.session.as_ref()),
            (BusKind::System, state.system.as_ref()),
        ] {
            if let Some(bus) = bus {
                for name in &bus.owned_names {
                    entries.push((kind, name.clone()));
                }
            }
        }
        DbusOwnedNamesBackup { entries }
    }

    pub fn restore_owned_names(&self, backup: DbusOwnedNamesBackup) {
        if backup.entries.is_empty() {
            return;
        }
        let mut by_kind: [(BusKind, Vec<String>); 2] = [
            (BusKind::Session, Vec::new()),
            (BusKind::System, Vec::new()),
        ];
        for (kind, name) in backup.entries {
            match kind {
                BusKind::Session => by_kind[0].1.push(name),
                BusKind::System => by_kind[1].1.push(name),
            }
        }
        for (kind, names) in by_kind {
            if names.is_empty() {
                continue;
            }
            let (reply_tx, reply_rx) = bounded(1);
            let sent = {
                let state = self.inner.borrow();
                state.bus(kind).is_some_and(|bus| {
                    bus.send_cmd(BusCmd::RestoreNames {
                        names,
                        reply: reply_tx,
                    })
                    .is_ok()
                })
            };
            if sent {
                let _ = reply_rx.recv_timeout(OWN_TIMEOUT);
            }
        }
    }

    fn reply(&self, bus: BusKind, call_msg: Message, reply: Reply) {
        let cmd = match reply {
            Ok(body) => BusCmd::SendMethodReturn { call_msg, body },
            Err(MethodError(name, detail)) => BusCmd::SendMethodError {
                call_msg,
                error_name: format!("org.freedesktop.DBus.Error.{name}"),
                detail: detail.into(),
            },
        };
        if let Some(bus) = self.inner.borrow().bus(bus)
            && let Err(err) = bus.send_cmd(cmd)
        {
            log::warn!("dbus reply send failed: {err}");
        }
    }

    fn handle_incoming_method(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        name: &str,
        output_sig: &str,
        msg: &Message,
    ) -> Reply {
        // Release the RefCell borrow before calling back into Luau.
        let func = self
            .inner
            .borrow()
            .export(bus, export_id)
            .and_then(|e| e.methods.iter().find(|m| m.name == name))
            .and_then(|m| lua.registry_value::<Function>(&m.callback).ok())
            .ok_or(MethodError("UnknownMethod", "unknown method"))?;
        let args = decode_message_body(lua, msg)
            .map_err(|_| MethodError::failed("cannot decode arguments"))?;
        let sender = msg.header().sender().map(|s| s.to_string());
        let ret = func.call::<LuaValue>((args, sender)).map_err(|err| {
            log::error!("dbus method {name}: {err}");
            MethodError::failed("callback failed")
        })?;
        if output_sig.is_empty() {
            return Ok(BodyPayload::Empty);
        }
        encode_typed_args(output_sig, ret.as_table()).map_err(|err| {
            log::error!("dbus method {name} reply encode: {err}");
            MethodError::failed("cannot encode reply")
        })
    }

    fn handle_incoming_prop_get(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        name: &str,
        sig: &str,
    ) -> Reply {
        let getter = self
            .inner
            .borrow()
            .export(bus, export_id)
            .and_then(|e| e.properties.iter().find(|p| p.name == name))
            .and_then(|p| lua.registry_value::<Function>(&p.get_callback).ok())
            .ok_or(MethodError::UNKNOWN_PROPERTY)?;
        let val = getter.call::<LuaValue>(()).map_err(|err| {
            log::error!("dbus property get {name}: {err}");
            MethodError::failed("property getter failed")
        })?;
        encode_single(sig, &val)
            .and_then(|v| BodyPayload::from_values(vec![ZValue::Value(Box::new(v))]))
            .map_err(|_| MethodError::failed("cannot encode property"))
    }

    fn handle_incoming_prop_set(
        &self,
        lua: &Lua,
        bus: BusKind,
        export_id: u32,
        name: &str,
        msg: &Message,
    ) -> Reply {
        let setter = self
            .inner
            .borrow()
            .export(bus, export_id)
            .and_then(|e| e.properties.iter().find(|p| p.name == name))
            .ok_or(MethodError::UNKNOWN_PROPERTY)?
            .set_callback
            .as_ref()
            .and_then(|k| lua.registry_value::<Function>(k).ok())
            .ok_or(MethodError("PropertyReadOnly", "read-only property"))?;
        let args = decode_message_body(lua, msg)
            .map_err(|_| MethodError::failed("cannot decode property"))?;
        let val: LuaValue = args.raw_get(3).unwrap_or(LuaValue::Nil);
        setter.call::<()>(val).map_err(|err| {
            log::error!("dbus property set {name}: {err}");
            MethodError::failed("property setter failed")
        })?;
        Ok(BodyPayload::Empty)
    }

    fn handle_incoming_prop_get_all(&self, lua: &Lua, bus: BusKind, export_id: u32) -> Reply {
        let props: Vec<_> = self
            .inner
            .borrow()
            .export(bus, export_id)
            .into_iter()
            .flat_map(|e| &e.properties)
            .filter_map(|p| {
                let getter = lua.registry_value::<Function>(&p.get_callback).ok()?;
                Some((p.name.clone(), p.signature.clone(), getter))
            })
            .collect();

        let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (name, sig, getter) in props {
            let val = match getter.call::<LuaValue>(()) {
                Ok(v) => v,
                Err(err) => {
                    log::error!("dbus property get {name}: {err}");
                    continue;
                }
            };
            if let Ok(zval) = encode_single(&sig, &val) {
                let _ = dict.append(ZValue::Str(Str::from(name)), ZValue::Value(Box::new(zval)));
            }
        }
        BodyPayload::from_values(vec![ZValue::Dict(dict)])
            .map_err(|_| MethodError::failed("cannot encode properties"))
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

    for (name, typed) in [("call", false), ("call_typed", true)] {
        let inner = Rc::clone(&inner);
        tbl.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                type Address = Option<String>;
                let (_, dest, path, iface, member, rest): (
                    LuaValue,
                    Address,
                    Address,
                    Address,
                    Address,
                    MultiValue,
                ) = lua.unpack_multi(args)?;
                let Some(destination) = dest else {
                    return vm::nil_err(lua, "expected a destination");
                };
                let Some(path) = path else {
                    return vm::nil_err(lua, "expected an object path");
                };
                let Some(interface) = iface else {
                    return vm::nil_err(lua, "expected an interface");
                };
                let Some(member) = member else {
                    return vm::nil_err(lua, "expected a member");
                };
                let (body, cb) = if typed {
                    let (sig, args, cb): (Option<String>, Option<Table>, Option<Function>) =
                        lua.unpack_multi(rest)?;
                    let Some(sig) = sig else {
                        return vm::nil_err(lua, "expected a signature");
                    };
                    (encode_typed_args(&sig, args.as_ref()), cb)
                } else {
                    let (args, cb): (LuaValue, Option<Function>) = lua.unpack_multi(rest)?;
                    (encode_untyped_args(&args), cb)
                };
                let Some(cb) = cb else {
                    return vm::nil_err(lua, "expected a callback");
                };
                let body = match body {
                    Ok(body) => body,
                    Err(err) => return vm::nil_err(lua, err),
                };
                let mut state = inner.borrow_mut();
                let Some(bus) = state.bus_mut(kind) else {
                    return vm::nil_err(lua, "DbusClosed");
                };
                if bus.calls.len() >= MAX_IN_FLIGHT_CALLS {
                    return vm::nil_err(lua, "TooManyCalls");
                }
                let call_id = next_id_u64(&mut bus.next_call_id);
                let job = CallJob {
                    call_id,
                    destination,
                    path,
                    interface,
                    member,
                    body,
                };
                let key = lua.create_registry_value(cb)?;
                let send_res = match &bus.call_tx {
                    Some(tx) => match tx.try_send(job) {
                        Ok(()) => Ok(()),
                        Err(TrySendError::Full(_)) => Err("DbusBusy"),
                        Err(TrySendError::Disconnected(_)) => Err("DbusClosed"),
                    },
                    None => Err("DbusClosed"),
                };
                if let Err(err) = send_res {
                    lua.remove_registry_value(key)?;
                    return vm::nil_err(lua, err);
                }
                bus.calls.insert(call_id, key);
                args::ok_bool(true)
            })?,
        )?;
    }

    let on_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(
            move |lua, (_self, sender, path, iface, member, cb): OnSignalArgs| {
                let Some(cb) = cb else {
                    return vm::nil_err(lua, "expected a callback");
                };
                let rule = match build_match_rule(
                    sender.as_deref(),
                    path.as_deref(),
                    iface.as_deref(),
                    member.as_deref(),
                ) {
                    Ok(rule) => rule,
                    Err(err) => return vm::nil_err(lua, err),
                };
                let key = lua.create_registry_value(cb)?;
                let match_id = {
                    let mut state = inner_c.borrow_mut();
                    let Some(bus) = state.bus_mut(kind) else {
                        let _ = lua.remove_registry_value(key);
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    let id = next_id(&mut bus.next_match_id);
                    if let Err(err) = bus.send_cmd(BusCmd::AddMatch {
                        id,
                        sender,
                        path,
                        interface: iface,
                        member,
                        rule,
                    }) {
                        let _ = lua.remove_registry_value(key);
                        return vm::nil_err(lua, err);
                    }
                    bus.matches.insert(id, key);
                    id
                };

                let inner_unsub = Rc::clone(&inner_c);
                let unsub = lua.create_function(move |lua, ()| {
                    let mut state = inner_unsub.borrow_mut();
                    if let Some(bus) = state.bus_mut(kind) {
                        if let Some(k) = bus.matches.remove(&match_id) {
                            let _ = lua.remove_registry_value(k);
                        }
                        let _ = bus.send_cmd(BusCmd::RemoveMatch { id: match_id });
                    }
                    Ok(())
                })?;
                Ok(MultiValue::from_vec(vec![LuaValue::Function(unsub)]))
            },
        )?
    };
    tbl.set("on", on_fn)?;

    let own_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(move |lua, (_self, name): (LuaValue, Option<String>)| {
            let Some(name) = name else {
                return vm::nil_err(lua, "expected a bus name");
            };
            let (reply_tx, reply_rx) = bounded(1);
            let cancelled = Arc::new(AtomicBool::new(false));
            {
                let mut state = inner_c.borrow_mut();
                let Some(bus) = state.bus_mut(kind) else {
                    return vm::nil_err(lua, "DbusClosed");
                };
                if let Err(err) = bus.send_cmd(BusCmd::OwnName {
                    name: name.clone(),
                    reply: reply_tx,
                    cancelled: Arc::clone(&cancelled),
                }) {
                    return vm::nil_err(lua, err);
                }
            }
            match reply_rx.recv_timeout(OWN_TIMEOUT) {
                Ok(Ok(())) => {
                    if let Some(bus) = inner_c.borrow_mut().bus_mut(kind)
                        && !bus.owned_names.iter().any(|existing| existing == &name)
                    {
                        bus.owned_names.push(name);
                    }
                    args::ok_bool(true)
                }
                Ok(Err(err)) => vm::nil_err(lua, err),
                Err(_) => {
                    cancelled.store(true, Ordering::SeqCst);
                    vm::nil_err(lua, "cannot own the bus name")
                }
            }
        })?
    };
    tbl.set("own", own_fn)?;

    let export_fn = {
        let inner_c = Rc::clone(&inner);
        lua.create_function(
            move |lua,
                  (_self, path, iface, methods, props): (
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

                let export_id = next_id(&mut bus.next_export_id);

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

                if let Some(pos) = bus
                    .exports
                    .iter()
                    .position(|e| e.path == path && e.interface == iface)
                {
                    let old = bus.exports.remove(pos);
                    for m in old.methods {
                        let _ = lua.remove_registry_value(m.callback);
                    }
                    for p in old.properties {
                        let _ = lua.remove_registry_value(p.get_callback);
                        if let Some(s) = p.set_callback {
                            let _ = lua.remove_registry_value(s);
                        }
                    }
                }

                if let Ok(mut guard) = bus.shared.exports.lock() {
                    guard.retain(|e| !(e.path == path && e.interface == iface));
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

                args::ok_bool(true)
            },
        )?
    };
    tbl.set("export", export_fn)?;

    {
        let inner_c = Rc::clone(&inner);
        tbl.set(
            "emit",
            lua.create_function(
                move |lua, (_self, path, iface, member, sig, args): EmitSignalArgs| {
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
                    let Some(bus) = state.bus(kind) else {
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    if let Err(err) = bus.send_cmd(BusCmd::EmitSignal {
                        path,
                        interface: iface,
                        member,
                        body,
                    }) {
                        return vm::nil_err(lua, err);
                    }
                    args::ok_bool(true)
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
                            LuaValue::String(s) => match s.to_str() {
                                Ok(name) => prop_names.push(name.to_string()),
                                Err(_) => return vm::nil_err(lua, "invalid utf-8 property name"),
                            },
                            _ => return vm::nil_err(lua, "expected string property names"),
                        }
                    }

                    let getters: Vec<(String, Option<(String, Function)>)> = {
                        let state = inner_c.borrow();
                        let Some(bus) = state.bus(kind) else {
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
                        if let Some((sig, getter)) = found
                            && let Ok(val) = getter.call::<LuaValue>(())
                            && let Ok(zval) = encode_single(&sig, &val)
                        {
                            let _ = changed.append(
                                ZValue::Str(Str::from(name)),
                                ZValue::Value(Box::new(zval)),
                            );
                            continue;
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
                    let Some(bus) = state.bus(kind) else {
                        return vm::nil_err(lua, "DbusClosed");
                    };
                    if let Err(err) = bus.send_cmd(BusCmd::EmitSignal {
                        path,
                        interface: "org.freedesktop.DBus.Properties".to_string(),
                        member: "PropertiesChanged".to_string(),
                        body,
                    }) {
                        return vm::nil_err(lua, err);
                    }
                    args::ok_bool(true)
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
    let result = (|| -> Result<(), String> {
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
                    Ok(LuaValue::String(s)) => {
                        s.to_str().map(|x| x.to_string()).unwrap_or_default()
                    }
                    _ => String::new(),
                };
                let output = match spec.get::<LuaValue>("output") {
                    Ok(LuaValue::String(s)) => {
                        s.to_str().map(|x| x.to_string()).unwrap_or_default()
                    }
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
        Ok(())
    })();

    if let Err(err) = result {
        for m in methods {
            let _ = lua.remove_registry_value(m.callback);
        }
        return Err(err);
    }
    Ok(methods)
}

fn parse_export_properties(lua: &Lua, tbl: &Table) -> Result<Vec<ExportPropEntry>, String> {
    let mut props: Vec<ExportPropEntry> = Vec::new();
    let result = (|| -> Result<(), String> {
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
                Ok(LuaValue::Function(f)) => match lua.create_registry_value(f) {
                    Ok(k) => Some(k),
                    Err(_) => {
                        let _ = lua.remove_registry_value(get_callback);
                        return Err("OutOfMemory".to_string());
                    }
                },
                _ => None,
            };
            props.push(ExportPropEntry {
                name,
                signature,
                get_callback,
                set_callback,
            });
        }
        Ok(())
    })();

    if let Err(err) = result {
        for p in props {
            let _ = lua.remove_registry_value(p.get_callback);
            if let Some(s) = p.set_callback {
                let _ = lua.remove_registry_value(s);
            }
        }
        return Err(err);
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
            if shared.shutdown.load(Ordering::SeqCst) {
                let _ = c.close();
                return;
            }
            let _ = ready_tx.send(Ok(()));
            c
        }
        Err(err) => {
            let _ = ready_tx.send(Err(format!("DbusOpenFailed: {err}")));
            return;
        }
    };

    if let Err(err) = conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "AddMatch",
        &(NAME_OWNER_CHANGED_RULE,),
    ) {
        log::warn!("dbus AddMatch NameOwnerChanged: {err}");
    }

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
                    let result = execute_call(
                        &conn_c,
                        job.destination,
                        job.path,
                        job.interface,
                        job.member,
                        job.body,
                    );
                    if let Err(err) = evt_tx_c.try_send(BusEvent::CallReply {
                        bus: kind,
                        call_id: job.call_id,
                        result,
                    }) {
                        log::warn!("dbus call reply channel full or closed: {err}");
                    }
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
    let reader = thread::Builder::new()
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
                        update_name_owner(&msg, &reader_shared);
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
        })
        .ok();

    while let Ok(cmd) = cmd_rx.recv() {
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        match cmd {
            BusCmd::AddMatch {
                id,
                sender,
                path,
                interface,
                member,
                rule,
            } => {
                if let Err(err) = conn.call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "AddMatch",
                    &(rule.as_str(),),
                ) {
                    log::warn!("dbus AddMatch {rule}: {err}");
                }
                let lookup_sender = sender.as_deref().and_then(|s| {
                    if s.starts_with(':') || s == "org.freedesktop.DBus" {
                        None
                    } else {
                        Some(s.to_string())
                    }
                });
                // Register filter before GetNameOwner so NameOwnerChanged updates are not missed.
                if let Ok(mut guard) = shared.filters.lock() {
                    guard.push(SignalFilter {
                        id,
                        sender,
                        resolved_owner: None,
                        path,
                        interface,
                        member,
                        rule,
                    });
                }
                if let Some(name) = lookup_sender
                    && let Some(owner) = conn
                        .call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "GetNameOwner",
                            &(name.as_str(),),
                        )
                        .ok()
                        .and_then(|reply| reply.body().deserialize::<String>().ok())
                    && let Ok(mut guard) = shared.filters.lock()
                    && let Some(filter) = guard.iter_mut().find(|f| f.id == id)
                    && filter.resolved_owner.is_none()
                {
                    filter.resolved_owner = Some(owner);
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
            BusCmd::OwnName {
                name,
                reply,
                cancelled,
            } => {
                if cancelled.load(Ordering::SeqCst) {
                    continue;
                }
                let res = request_bus_name(&conn, &name).map(|()| {
                    if cancelled.load(Ordering::SeqCst) {
                        let _ = conn.release_name(name.as_str());
                    } else if !owned_names.iter().any(|existing| existing == &name) {
                        owned_names.push(name);
                    }
                });
                let _ = reply.try_send(res);
            }
            BusCmd::RestoreNames { names, reply } => {
                let unique = conn.unique_name().map(|u| u.as_str().to_string());
                for name in names {
                    let already_owner = unique
                        .as_deref()
                        .is_some_and(|u| get_name_owner(&conn, &name).as_deref() == Some(u));
                    if already_owner {
                        continue;
                    }
                    // Clear any stale local zbus name state before re-requesting on the bus.
                    let _ = conn.release_name(name.as_str());
                    if let Err(err) = request_bus_name(&conn, &name) {
                        log::warn!("dbus restore name {name}: {err}");
                    } else if !owned_names.iter().any(|existing| existing == &name) {
                        owned_names.push(name);
                    }
                }
                let _ = reply.try_send(());
            }
            BusCmd::EmitSignal {
                path,
                interface,
                member,
                body,
            } => {
                if let Ok(builder) =
                    Message::signal(path.as_str(), interface.as_str(), member.as_str())
                        .map_err(|e| e.to_string())
                        .and_then(|b| body.build_message(b).map_err(|e| e.to_string()))
                {
                    let _ = conn.send(&builder);
                }
            }
            BusCmd::SendMethodReturn { call_msg, body } => {
                if let Ok(builder) = Message::method_return(&call_msg.header())
                    && let Ok(reply) = body.build_message(builder)
                {
                    let _ = conn.send(&reply);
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
    let _ = conn.close();
    drop(call_rx);
    for h in call_workers {
        let _ = h.join();
    }
    if let Some(h) = reader {
        let _ = h.join();
    }
}

fn request_bus_name(conn: &Connection, name: &str) -> Result<(), String> {
    let flags = RequestNameFlags::AllowReplacement
        | RequestNameFlags::ReplaceExisting
        | RequestNameFlags::DoNotQueue;
    match conn.request_name_with_flags(name, flags) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(()),
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            Err("bus name already owned".to_string())
        }
        Err(_) => Err("cannot own the bus name".to_string()),
    }
}

fn get_name_owner(conn: &Connection, name: &str) -> Option<String> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &(name,),
    )
    .ok()
    .and_then(|reply| reply.body().deserialize::<String>().ok())
}

fn update_name_owner(msg: &Message, shared: &SharedBusState) {
    let hdr = msg.header();
    if hdr.sender().map(|s| s.as_str()) != Some("org.freedesktop.DBus")
        || hdr.interface().map(|i| i.as_str()) != Some("org.freedesktop.DBus")
        || hdr.member().map(|m| m.as_str()) != Some("NameOwnerChanged")
    {
        return;
    }
    let Ok((name, _old_owner, new_owner)) = msg.body().deserialize::<(String, String, String)>()
    else {
        return;
    };
    let next = if new_owner.is_empty() {
        None
    } else {
        Some(new_owner)
    };
    if let Ok(mut guard) = shared.filters.lock() {
        for filter in guard.iter_mut() {
            if filter.sender.as_deref() == Some(name.as_str()) {
                filter.resolved_owner = next.clone();
            }
        }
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
    if let Ok(builder) = Message::error(&call_msg.header(), error_name)
        && let Ok(reply) = builder.build(&(detail,))
    {
        let _ = conn.send(&reply);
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
                if let Some(m) = f.member.as_deref()
                    && msg_member != Some(m)
                {
                    return false;
                }
                if let Some(i) = f.interface.as_deref()
                    && msg_iface != Some(i)
                {
                    return false;
                }
                if let Some(p) = f.path.as_deref()
                    && msg_path != Some(p)
                {
                    return false;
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
        if let Err(err) = evt_tx.try_send(BusEvent::Signal {
            bus: kind,
            match_id,
            msg: msg.clone(),
        }) {
            log::warn!("dbus signal event channel full or closed: {err}");
            break;
        }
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
                if let Ok(builder) = Message::method_return(&hdr)
                    && let Ok(reply) = builder.build(&())
                {
                    let _ = conn.send(&reply);
                }
                return;
            }
            "GetMachineId" => {
                let id = std::fs::read_to_string("/etc/machine-id")
                    .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if let Ok(builder) = Message::method_return(&hdr)
                    && let Ok(reply) = builder.build(&(id,))
                {
                    let _ = conn.send(&reply);
                }
                return;
            }
            _ => {}
        }
    }

    if iface == "org.freedesktop.DBus.Introspectable" && member == "Introspect" {
        let xml = build_introspect_xml(path, shared);
        if let Ok(builder) = Message::method_return(&hdr)
            && let Ok(reply) = builder.build(&(xml,))
        {
            let _ = conn.send(&reply);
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
                        if let Err(err) = evt_tx.try_send(BusEvent::IncomingPropGet {
                            bus: kind,
                            export_id,
                            prop_name,
                            prop_sig,
                            msg: msg.clone(),
                        }) {
                            log::warn!("dbus prop get event dropped: {err}");
                            send_error_reply(
                                conn,
                                &msg,
                                "org.freedesktop.DBus.Error.LimitsExceeded",
                                "service busy",
                            );
                        } else {
                            waker.wake();
                        }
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
                        if let Err(err) = evt_tx.try_send(BusEvent::IncomingPropSet {
                            bus: kind,
                            export_id,
                            prop_name,
                            msg: msg.clone(),
                        }) {
                            log::warn!("dbus prop set event dropped: {err}");
                            send_error_reply(
                                conn,
                                &msg,
                                "org.freedesktop.DBus.Error.LimitsExceeded",
                                "service busy",
                            );
                        } else {
                            waker.wake();
                        }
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
                        if let Err(err) = evt_tx.try_send(BusEvent::IncomingPropGetAll {
                            bus: kind,
                            export_id,
                            msg: msg.clone(),
                        }) {
                            log::warn!("dbus prop get_all event dropped: {err}");
                            send_error_reply(
                                conn,
                                &msg,
                                "org.freedesktop.DBus.Error.LimitsExceeded",
                                "service busy",
                            );
                        } else {
                            waker.wake();
                        }
                    }
                    None => {
                        let empty: HashMap<String, zbus::zvariant::OwnedValue> = HashMap::new();
                        if let Ok(builder) = Message::method_return(&hdr)
                            && let Ok(reply) = builder.build(&empty)
                        {
                            let _ = conn.send(&reply);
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
            .filter(|e| e.path == path && (iface.is_empty() || e.interface == iface))
            .find_map(|e| {
                e.methods
                    .iter()
                    .find(|m| m.name == member)
                    .map(|m| (e.id, m.name.clone(), m.output.clone()))
            })
    });

    match found {
        Some((export_id, method_name, output_sig)) => {
            if let Err(err) = evt_tx.try_send(BusEvent::IncomingMethod {
                bus: kind,
                export_id,
                method_name,
                output_sig,
                msg: msg.clone(),
            }) {
                log::warn!("dbus method event dropped: {err}");
                send_error_reply(
                    conn,
                    &msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                );
            } else {
                waker.wake();
            }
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
    xml.push_str(
        "    <method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\n",
    );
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
                xml.push_str("  <interface name=\"");
                push_xml_escaped(&mut xml, &export.interface);
                xml.push_str("\">\n");
                for m in &export.methods {
                    xml.push_str("    <method name=\"");
                    push_xml_escaped(&mut xml, &m.name);
                    xml.push_str("\">\n");
                    for (direction, signature) in [("in", &m.input), ("out", &m.output)] {
                        if let Ok(Signature::Structure(fields)) = argument_signature(signature) {
                            for arg in fields.iter() {
                                let arg_str = arg.to_string();
                                xml.push_str("      <arg type=\"");
                                push_xml_escaped(&mut xml, &arg_str);
                                xml.push_str("\" direction=\"");
                                xml.push_str(direction);
                                xml.push_str("\"/>\n");
                            }
                        }
                    }
                    xml.push_str("    </method>\n");
                }
                for p in &export.properties {
                    let access = if p.writable { "readwrite" } else { "read" };
                    xml.push_str("    <property name=\"");
                    push_xml_escaped(&mut xml, &p.name);
                    xml.push_str("\" type=\"");
                    push_xml_escaped(&mut xml, &p.signature);
                    xml.push_str("\" access=\"");
                    xml.push_str(access);
                    xml.push_str("\"/>\n");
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
        xml.push_str("  <node name=\"");
        push_xml_escaped(&mut xml, &child);
        xml.push_str("\"/>\n");
    }
    xml.push_str("</node>\n");
    xml
}

fn push_xml_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

fn build_match_rule(
    sender: Option<&str>,
    path: Option<&str>,
    iface: Option<&str>,
    member: Option<&str>,
) -> Result<String, String> {
    let mut builder = MatchRule::builder().msg_type(MsgType::Signal);
    if let Some(s) = sender {
        builder = builder
            .sender(s)
            .map_err(|_| "InvalidMatchRule".to_string())?;
    }
    if let Some(p) = path {
        builder = builder
            .path(p)
            .map_err(|_| "InvalidMatchRule".to_string())?;
    }
    if let Some(i) = iface {
        builder = builder
            .interface(i)
            .map_err(|_| "InvalidMatchRule".to_string())?;
    }
    if let Some(m) = member {
        builder = builder
            .member(m)
            .map_err(|_| "InvalidMatchRule".to_string())?;
    }
    Ok(builder.build().to_string())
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
        out.raw_set(idx + 1, zvalue_to_lua(lua, val, 0)?)?;
    }
    Ok(out)
}

fn zvalue_to_lua(lua: &Lua, value: &ZValue<'_>, depth: u32) -> LuaResult<LuaValue> {
    if depth > MAX_VARIANT_DEPTH {
        return Err(mlua::Error::external("DbusTooDeep"));
    }
    match value {
        ZValue::Value(inner) => zvalue_to_lua(lua, inner, depth + 1),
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
        ZValue::Fd(_) => Ok(LuaValue::Nil),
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
                    tbl.raw_set(idx + 1, zvalue_to_lua(lua, elem, depth + 1)?)?;
                }
                Ok(LuaValue::Table(tbl))
            }
        }
        ZValue::Dict(dict) => {
            let tbl = lua.create_table()?;
            for (k, v) in dict.iter() {
                tbl.raw_set(
                    zvalue_to_lua(lua, k, depth + 1)?,
                    zvalue_to_lua(lua, v, depth + 1)?,
                )?;
            }
            Ok(LuaValue::Table(tbl))
        }
        ZValue::Structure(st) => {
            let fields = st.fields();
            let tbl = lua.create_table_with_capacity(fields.len(), 0)?;
            for (idx, f) in fields.iter().enumerate() {
                tbl.raw_set(idx + 1, zvalue_to_lua(lua, f, depth + 1)?)?;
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
            if n.is_finite() && *n == n.trunc() && *n >= i32::MIN as f64 && *n <= i32::MAX as f64 {
                Ok(ZValue::I32(*n as i32))
            } else {
                Ok(ZValue::F64(*n))
            }
        }
        _ => Err("UnsupportedArgument".to_string()),
    }
}

// Wrap the argument list so a single struct argument stays distinct from its fields.
fn argument_signature(signature: &str) -> Result<Signature, String> {
    if signature.is_empty() {
        return Ok(Signature::Unit);
    }
    Signature::from_str(&format!("({signature})")).map_err(|_| "BadSignature".into())
}

fn encode_typed_args(signature: &str, args: Option<&Table>) -> Result<BodyPayload, String> {
    let Signature::Structure(fields) = argument_signature(signature)? else {
        return Ok(BodyPayload::Empty);
    };
    let tbl = args.ok_or("UnsupportedArgument")?;
    let mut values = Vec::new();
    for (i, sig) in fields.iter().enumerate() {
        let val = tbl.raw_get(i + 1).map_err(|_| "UnsupportedArgument")?;
        values.push(encode_type(sig, &val, 0)?);
    }
    BodyPayload::from_values(values)
}

fn encode_single(signature: &str, val: &LuaValue) -> Result<ZValue<'static>, String> {
    encode_single_depth(signature, val, 0)
}

fn encode_single_depth(
    signature: &str,
    val: &LuaValue,
    depth: u32,
) -> Result<ZValue<'static>, String> {
    let Signature::Structure(fields) = argument_signature(signature)? else {
        return Err("ShortSignature".into());
    };
    let mut iter = fields.iter();
    let sig = iter.next().ok_or("ShortSignature")?;
    if iter.next().is_some() {
        return Err("BadSignature".into());
    }
    encode_type(sig, val, depth)
}

fn encode_type(sig: &Signature, val: &LuaValue, depth: u32) -> Result<ZValue<'static>, String> {
    if depth > MAX_VARIANT_DEPTH {
        return Err("DbusTooDeep".to_string());
    }
    match sig {
        Signature::Array(inner) => {
            let mut arr = Array::new(inner);
            if matches!(&**inner, Signature::U8)
                && let LuaValue::String(s) = val
            {
                for &byte in s.as_bytes().iter() {
                    arr.append(ZValue::U8(byte))
                        .map_err(|_| "DbusWriteFailed")?;
                }
            } else {
                let tbl = val.as_table().ok_or("UnsupportedArgument")?;
                for i in 1..=tbl.raw_len() {
                    let item = tbl.raw_get(i).map_err(|_| "UnsupportedArgument")?;
                    arr.append(encode_type(inner, &item, depth + 1)?)
                        .map_err(|_| "DbusWriteFailed")?;
                }
            }
            Ok(ZValue::Array(arr))
        }
        Signature::Dict { key, value } => {
            let tbl = val.as_table().ok_or("UnsupportedArgument")?;
            let mut dict = Dict::new(key, value);
            for pair in tbl.pairs::<LuaValue, LuaValue>() {
                let (k, v) = pair.map_err(|_| "UnsupportedArgument")?;
                dict.append(
                    encode_type(key, &k, depth + 1)?,
                    encode_type(value, &v, depth + 1)?,
                )
                .map_err(|_| "DbusWriteFailed")?;
            }
            Ok(ZValue::Dict(dict))
        }
        Signature::Structure(fields) => {
            let tbl = val.as_table().ok_or("UnsupportedArgument")?;
            let mut builder = StructureBuilder::new();
            for (i, field) in fields.iter().enumerate() {
                let item = tbl.raw_get(i + 1).map_err(|_| "UnsupportedArgument")?;
                builder.push_value(encode_type(field, &item, depth + 1)?);
            }
            builder
                .build()
                .map(ZValue::Structure)
                .map_err(|_| "DbusWriteFailed".into())
        }
        Signature::Variant => {
            let tbl = val.as_table().ok_or("UnsupportedArgument")?;
            let LuaValue::String(inner) =
                tbl.get("signature").map_err(|_| "UnsupportedArgument")?
            else {
                return Err("UnsupportedArgument".into());
            };
            let value = tbl.get("value").map_err(|_| "UnsupportedArgument")?;
            let sig = inner.to_str().map_err(|_| "UnsupportedArgument")?;
            Ok(ZValue::Value(Box::new(encode_single_depth(
                &sig,
                &value,
                depth + 1,
            )?)))
        }
        _ => encode_basic(sig, val),
    }
}

fn encode_basic(kind: &Signature, val: &LuaValue) -> Result<ZValue<'static>, String> {
    match kind {
        Signature::Str => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?
                .to_string();
            Ok(ZValue::Str(Str::from(text)))
        }
        Signature::ObjectPath => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s
                .to_str()
                .map_err(|_| "UnsupportedArgument".to_string())?
                .to_string();
            let path = ObjectPath::try_from(text).map_err(|_| "UnsupportedArgument".to_string())?;
            Ok(ZValue::ObjectPath(path))
        }
        Signature::Signature => {
            let LuaValue::String(s) = val else {
                return Err("UnsupportedArgument".to_string());
            };
            let text = s.to_str().map_err(|_| "UnsupportedArgument".to_string())?;
            let sig = Signature::from_str(&text).map_err(|_| "UnsupportedArgument".to_string())?;
            Ok(ZValue::Signature(sig))
        }
        Signature::Bool => {
            let truthy = match val {
                LuaValue::Nil => false,
                LuaValue::Boolean(b) => *b,
                _ => true,
            };
            Ok(ZValue::Bool(truthy))
        }
        Signature::U8
        | Signature::I16
        | Signature::U16
        | Signature::I32
        | Signature::U32
        | Signature::I64
        | Signature::U64
        | Signature::F64 => {
            let num = lua_to_f64(val).ok_or_else(|| "UnsupportedArgument".to_string())?;
            if !matches!(kind, Signature::F64) && !num.is_finite() {
                return Err("UnsupportedArgument".to_string());
            }
            Ok(match kind {
                Signature::U8 => ZValue::U8(num.clamp(0.0, 255.0) as u8),
                Signature::I16 => ZValue::I16(num.clamp(-32768.0, 32767.0) as i16),
                Signature::U16 => ZValue::U16(num.clamp(0.0, 65535.0) as u16),
                Signature::I32 => ZValue::I32(num.clamp(-2147483648.0, 2147483647.0) as i32),
                Signature::U32 => ZValue::U32(num.clamp(0.0, 4294967295.0) as u32),
                Signature::I64 => {
                    ZValue::I64(num.clamp(-9007199254740992.0, 9007199254740992.0) as i64)
                }
                Signature::U64 => ZValue::U64(num.clamp(0.0, 9007199254740992.0) as u64),
                Signature::F64 => ZValue::F64(num),
                _ => unreachable!(),
            })
        }
        _ => Err("UnsupportedArgument".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_arguments_preserve_nested_structs_and_variants() -> LuaResult<()> {
        let lua = Lua::new();
        let args = lua
            .load(r#"return {{"x", 42}, {item={signature="ay", value="hi"}}, {1, 2}}"#)
            .eval::<Table>()?;
        let BodyPayload::Fields(fields) =
            encode_typed_args("(su)a{sv}ai", Some(&args)).map_err(mlua::Error::external)?
        else {
            panic!("empty body")
        };
        assert_eq!(fields.signature().to_string(), "((su)a{sv}ai)");
        let BodyPayload::Fields(single) =
            encode_typed_args("(su)", Some(&args)).map_err(mlua::Error::external)?
        else {
            panic!("empty body")
        };
        assert_eq!(single.signature().to_string(), "((su))");
        Ok(())
    }

    #[test]
    fn encode_rejects_cyclic_and_deep_variants() -> LuaResult<()> {
        let lua = Lua::new();
        let cyclic = lua
            .load(
                r#"
                local v = { signature = "v" }
                v.value = v
                return { v }
                "#,
            )
            .eval::<Table>()?;
        assert_eq!(
            encode_typed_args("v", Some(&cyclic)).err().as_deref(),
            Some("DbusTooDeep")
        );

        let mut deep = ZValue::U8(1);
        for _ in 0..=MAX_VARIANT_DEPTH {
            deep = ZValue::Value(Box::new(deep));
        }
        assert!(zvalue_to_lua(&lua, &deep, 0).is_err());
        Ok(())
    }
}

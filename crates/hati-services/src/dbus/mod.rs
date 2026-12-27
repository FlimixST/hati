pub mod value;
mod worker;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use hati_core::Waker;
use thiserror::Error;
use zbus::zvariant::{Array, Dict, Signature, Str, Value as ZValue};

pub use value::{DbusValue, MAX_VARIANT_DEPTH, argument_signature};

use value::{BodyPayload, encode_single, encode_typed_args, encode_untyped_args};
use worker::{
    AsyncSender, BusCmd, CMD_CHANNEL_CAP, CONNECT_BACKOFF, CONNECT_TIMEOUT, EVT_CHANNEL_CAP,
    MAX_IN_FLIGHT_CALLS, OWN_TIMEOUT, SharedBusState, async_channel, build_match_rule,
    encode_properties_dict, run_bus_worker,
};

#[derive(Debug, Error)]
pub enum DbusError {
    #[error("dbus connect backoff active")]
    ConnectBackoff,
    #[error("dbus connect timed out")]
    ConnectTimeout,
    #[error("dbus connection failed: {0}")]
    Connect(String),
    #[error("dbus connection is closed")]
    Closed,
    #[error("dbus command queue is full")]
    Busy,
    #[error("too many in-flight dbus calls")]
    TooManyCalls,
    #[error("invalid dbus signature")]
    BadSignature,
    #[error("invalid dbus match rule")]
    InvalidMatchRule,
    #[error("dbus value exceeds maximum nesting depth")]
    TooDeep,
    #[error("invalid dbus argument: {0}")]
    InvalidArgument(String),
    #[error("dbus codec error: {0}")]
    Codec(String),
    #[error("dbus name already owned")]
    NameTaken,
    #[error("dbus own_name timed out")]
    OwnTimeout,
    #[error("dbus method error: {0}")]
    MethodCall(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BusKind {
    Session,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReplyId(pub u64);

#[derive(Clone, Debug)]
pub struct SignalFilterSpec {
    pub sender: Option<String>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExportMethodMeta {
    pub name: String,
    pub input: String,
    pub output: String,
}

#[derive(Clone, Debug)]
pub struct ExportPropMeta {
    pub name: String,
    pub signature: String,
    pub writable: bool,
}

#[derive(Clone, Debug)]
pub struct ExportMeta {
    pub id: u32,
    pub path: String,
    pub interface: String,
    pub methods: Vec<ExportMethodMeta>,
    pub properties: Vec<ExportPropMeta>,
}

#[derive(Debug)]
pub enum DbusEvent {
    CallReply {
        bus: BusKind,
        call_id: u64,
        result: Result<Vec<DbusValue>, DbusError>,
    },
    Signal {
        bus: BusKind,
        match_id: u32,
        sender: Option<String>,
        path: Option<String>,
        interface: Option<String>,
        member: Option<String>,
        args: Vec<DbusValue>,
    },
    NameOwnerChanged {
        bus: BusKind,
        name: String,
        old_owner: Option<String>,
        new_owner: Option<String>,
    },
    IncomingMethod {
        bus: BusKind,
        export_id: u32,
        reply_id: ReplyId,
        method_name: String,
        output_sig: String,
        sender: Option<String>,
        args: Vec<DbusValue>,
    },
    IncomingPropertyGet {
        bus: BusKind,
        export_id: u32,
        reply_id: ReplyId,
        property_name: String,
        signature: String,
    },
    IncomingPropertySet {
        bus: BusKind,
        export_id: u32,
        reply_id: ReplyId,
        property_name: String,
        value: DbusValue,
    },
    IncomingPropertyGetAll {
        bus: BusKind,
        export_id: u32,
        reply_id: ReplyId,
    },
}

/// Snapshot of owned well-known D-Bus names used to restore ownership after a failed hot-reload.
#[derive(Debug, Default)]
pub struct DbusOwnedNamesBackup {
    entries: Vec<(BusKind, String)>,
}

struct BusHandle {
    cmd_tx: Option<AsyncSender<BusCmd>>,
    shared: Arc<SharedBusState>,
    next_match_id: u32,
    next_call_id: u64,
    next_export_id: u32,
    in_flight_calls: usize,
    owned_names: Vec<String>,
    thread: Option<JoinHandle<()>>,
}

impl BusHandle {
    fn open(kind: BusKind, evt_tx: Sender<DbusEvent>, waker: Waker) -> Result<Self, DbusError> {
        let (ready_tx, ready_rx) = bounded::<Result<(), DbusError>>(1);
        let (cmd_tx, cmd_rx) = async_channel::<BusCmd>(CMD_CHANNEL_CAP);
        let shared = Arc::new(SharedBusState::new());
        let shared_c = Arc::clone(&shared);
        let name = match kind {
            BusKind::Session => "hati-dbus-session",
            BusKind::System => "hati-dbus-system",
        };

        let worker = thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                run_bus_worker(kind, cmd_rx, evt_tx, waker, shared_c, ready_tx);
            })
            .map_err(|err| DbusError::Connect(format!("spawn worker: {err}")))?;

        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx: Some(cmd_tx),
                shared,
                next_match_id: 1,
                next_call_id: 1,
                next_export_id: 1,
                in_flight_calls: 0,
                owned_names: Vec::new(),
                thread: Some(worker),
            }),
            Ok(Err(err)) => {
                shared.shutdown.store(true, Ordering::Release);
                cmd_tx.close();
                let _ = worker.join();
                Err(err)
            }
            Err(RecvTimeoutError::Timeout) => {
                // Detach without join so a hung bus daemon never stalls the caller.
                shared.shutdown.store(true, Ordering::Release);
                let _ = cmd_tx.try_send(BusCmd::Shutdown);
                cmd_tx.close();
                Err(DbusError::ConnectTimeout)
            }
            Err(RecvTimeoutError::Disconnected) => {
                shared.shutdown.store(true, Ordering::Release);
                cmd_tx.close();
                let _ = worker.join();
                Err(DbusError::Connect(
                    "worker exited during startup".to_string(),
                ))
            }
        }
    }

    fn send_cmd(&self, cmd: BusCmd) -> Result<(), DbusError> {
        let Some(tx) = &self.cmd_tx else {
            return Err(DbusError::Closed);
        };
        tx.try_send(cmd)
    }

    fn shutdown(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.try_send(BusCmd::Shutdown);
            tx.close();
        }
        self.owned_names.clear();
        self.in_flight_calls = 0;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// D-Bus client and object server backed by one async zbus worker thread per bus.
pub struct DbusService {
    waker: Waker,
    evt_tx: Sender<DbusEvent>,
    evt_rx: Receiver<DbusEvent>,
    session: Option<BusHandle>,
    system: Option<BusHandle>,
    session_backoff: Option<Instant>,
    system_backoff: Option<Instant>,
}

impl DbusService {
    pub fn new(waker: Waker) -> Self {
        let (evt_tx, evt_rx) = bounded(EVT_CHANNEL_CAP);
        Self {
            waker,
            evt_tx,
            evt_rx,
            session: None,
            system: None,
            session_backoff: None,
            system_backoff: None,
        }
    }

    pub fn ensure_bus(&mut self, kind: BusKind) -> Result<(), DbusError> {
        let (slot, backoff) = match kind {
            BusKind::Session => (&mut self.session, &mut self.session_backoff),
            BusKind::System => (&mut self.system, &mut self.system_backoff),
        };
        if slot.is_some() {
            return Ok(());
        }
        if backoff.is_some_and(|t| t.elapsed() < CONNECT_BACKOFF) {
            return Err(DbusError::ConnectBackoff);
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

    pub fn call_untyped(
        &mut self,
        kind: BusKind,
        destination: String,
        path: String,
        interface: String,
        member: String,
        args: &[DbusValue],
    ) -> Result<u64, DbusError> {
        let body = encode_untyped_args(args)?;
        self.submit_call(kind, destination, path, interface, member, body)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn call_typed(
        &mut self,
        kind: BusKind,
        destination: String,
        path: String,
        interface: String,
        member: String,
        signature: &str,
        args: &[DbusValue],
    ) -> Result<u64, DbusError> {
        let body = encode_typed_args(signature, args)?;
        self.submit_call(kind, destination, path, interface, member, body)
    }

    pub fn add_signal_match(
        &mut self,
        kind: BusKind,
        spec: SignalFilterSpec,
    ) -> Result<u32, DbusError> {
        let rule = build_match_rule(
            spec.sender.as_deref(),
            spec.path.as_deref(),
            spec.interface.as_deref(),
            spec.member.as_deref(),
        )?;
        let bus = self.bus_mut(kind).ok_or(DbusError::Closed)?;
        let id = next_id_u32(&mut bus.next_match_id);
        bus.send_cmd(BusCmd::AddMatch {
            id,
            sender: spec.sender,
            path: spec.path,
            interface: spec.interface,
            member: spec.member,
            rule,
        })?;
        Ok(id)
    }

    pub fn remove_signal_match(&mut self, kind: BusKind, match_id: u32) {
        if let Some(bus) = self.bus(kind) {
            let _ = bus.send_cmd(BusCmd::RemoveMatch { id: match_id });
        }
    }

    pub fn own_name(&mut self, kind: BusKind, name: &str) -> Result<(), DbusError> {
        let (reply_tx, reply_rx) = bounded(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        {
            let bus = self.bus(kind).ok_or(DbusError::Closed)?;
            bus.send_cmd(BusCmd::OwnName {
                name: name.to_string(),
                reply: reply_tx,
                cancelled: Arc::clone(&cancelled),
            })?;
        }
        match reply_rx.recv_timeout(OWN_TIMEOUT) {
            Ok(Ok(())) => {
                if let Some(bus) = self.bus_mut(kind)
                    && !bus.owned_names.iter().any(|existing| existing == name)
                {
                    bus.owned_names.push(name.to_string());
                }
                Ok(())
            }
            Ok(Err(err)) => Err(err),
            Err(_) => {
                cancelled.store(true, Ordering::Release);
                Err(DbusError::OwnTimeout)
            }
        }
    }

    pub fn export_object(
        &mut self,
        kind: BusKind,
        path: String,
        interface: String,
        methods: Vec<ExportMethodMeta>,
        properties: Vec<ExportPropMeta>,
    ) -> Result<u32, DbusError> {
        let bus = self.bus_mut(kind).ok_or(DbusError::Closed)?;
        let id = next_id_u32(&mut bus.next_export_id);
        let meta = ExportMeta {
            id,
            path: path.clone(),
            interface: interface.clone(),
            methods,
            properties,
        };
        if let Ok(mut guard) = bus.shared.exports.lock() {
            guard.retain(|e| !(e.path == path && e.interface == interface));
            guard.push(meta);
        }
        Ok(id)
    }

    pub fn emit_signal(
        &self,
        kind: BusKind,
        path: String,
        interface: String,
        member: String,
        signature: &str,
        args: &[DbusValue],
    ) -> Result<(), DbusError> {
        let body = encode_typed_args(signature, args)?;
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::EmitSignal {
            path,
            interface,
            member,
            body,
        })
    }

    pub fn emit_properties_changed(
        &self,
        kind: BusKind,
        path: String,
        interface: String,
        changed: &[(String, String, DbusValue)],
        invalidated: &[String],
    ) -> Result<(), DbusError> {
        let mut changed_dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (name, sig, val) in changed {
            let zval = encode_single(sig, val)?;
            changed_dict
                .append(
                    ZValue::Str(Str::from(name.clone())),
                    ZValue::Value(Box::new(zval)),
                )
                .map_err(|e| DbusError::Codec(e.to_string()))?;
        }
        let mut invalidated_arr = Array::new(&Signature::Str);
        for name in invalidated {
            invalidated_arr
                .append(ZValue::Str(Str::from(name.clone())))
                .map_err(|e| DbusError::Codec(e.to_string()))?;
        }
        let body = BodyPayload::from_values(vec![
            ZValue::Str(Str::from(interface)),
            ZValue::Dict(changed_dict),
            ZValue::Array(invalidated_arr),
        ])?;
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::EmitSignal {
            path,
            interface: "org.freedesktop.DBus.Properties".to_string(),
            member: "PropertiesChanged".to_string(),
            body,
        })
    }

    pub fn reply_method(
        &self,
        kind: BusKind,
        reply_id: ReplyId,
        output_sig: &str,
        values: &[DbusValue],
    ) -> Result<(), DbusError> {
        let body = encode_typed_args(output_sig, values)?;
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::SendMethodReturn { reply_id, body })
    }

    pub fn reply_property_get(
        &self,
        kind: BusKind,
        reply_id: ReplyId,
        signature: &str,
        value: &DbusValue,
    ) -> Result<(), DbusError> {
        let zval = encode_single(signature, value)?;
        let body = BodyPayload::from_values(vec![ZValue::Value(Box::new(zval))])?;
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::SendMethodReturn { reply_id, body })
    }

    pub fn reply_property_get_all(
        &self,
        kind: BusKind,
        reply_id: ReplyId,
        entries: &[(String, String, DbusValue)],
    ) -> Result<(), DbusError> {
        let body = encode_properties_dict(entries)?;
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::SendMethodReturn { reply_id, body })
    }

    pub fn reply_empty(&self, kind: BusKind, reply_id: ReplyId) -> Result<(), DbusError> {
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::SendMethodReturn {
            reply_id,
            body: BodyPayload::Empty,
        })
    }

    pub fn reply_error(
        &self,
        kind: BusKind,
        reply_id: ReplyId,
        error_name: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<(), DbusError> {
        let bus = self.bus(kind).ok_or(DbusError::Closed)?;
        bus.send_cmd(BusCmd::SendMethodError {
            reply_id,
            error_name: error_name.into(),
            detail: detail.into(),
        })
    }

    pub fn drain_events(&mut self, out: &mut Vec<DbusEvent>) {
        while let Ok(ev) = self.evt_rx.try_recv() {
            if let DbusEvent::CallReply { bus, .. } = &ev
                && let Some(handle) = self.bus_mut(*bus)
            {
                handle.in_flight_calls = handle.in_flight_calls.saturating_sub(1);
            }
            out.push(ev);
        }
    }

    pub fn owned_names_snapshot(&self) -> DbusOwnedNamesBackup {
        let mut entries = Vec::new();
        for (kind, bus) in [
            (BusKind::Session, self.session.as_ref()),
            (BusKind::System, self.system.as_ref()),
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
            let sent = self.bus(kind).is_some_and(|bus| {
                bus.send_cmd(BusCmd::RestoreNames {
                    names,
                    reply: reply_tx,
                })
                .is_ok()
            });
            if sent {
                let _ = reply_rx.recv_timeout(OWN_TIMEOUT);
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(mut bus) = self.session.take() {
            bus.shutdown();
        }
        if let Some(mut bus) = self.system.take() {
            bus.shutdown();
        }
    }

    fn submit_call(
        &mut self,
        kind: BusKind,
        destination: String,
        path: String,
        interface: String,
        member: String,
        body: BodyPayload,
    ) -> Result<u64, DbusError> {
        let bus = self.bus_mut(kind).ok_or(DbusError::Closed)?;
        if bus.in_flight_calls >= MAX_IN_FLIGHT_CALLS {
            return Err(DbusError::TooManyCalls);
        }
        let call_id = bus.next_call_id;
        bus.next_call_id = bus.next_call_id.wrapping_add(1).max(1);
        bus.send_cmd(BusCmd::CallMethod {
            call_id,
            destination,
            path,
            interface,
            member,
            body,
        })?;
        bus.in_flight_calls += 1;
        Ok(call_id)
    }

    fn bus(&self, kind: BusKind) -> Option<&BusHandle> {
        match kind {
            BusKind::Session => self.session.as_ref(),
            BusKind::System => self.system.as_ref(),
        }
    }

    fn bus_mut(&mut self, kind: BusKind) -> Option<&mut BusHandle> {
        match kind {
            BusKind::Session => self.session.as_mut(),
            BusKind::System => self.system.as_mut(),
        }
    }
}

impl Drop for DbusService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn next_id_u32(counter: &mut u32) -> u32 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

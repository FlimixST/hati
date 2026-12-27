use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker as TaskWaker};
use std::time::Duration;

use crossbeam_channel::Sender;
use hati_core::Waker;
use zbus::export::futures_core::Stream;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::{Message, Type as MsgType};
use zbus::zvariant::{Dict, OwnedValue, Signature, Str, Structure, Value as ZValue};
use zbus::{Connection, MatchRule, MessageStream};

use super::value::{BodyPayload, DbusValue, argument_signature, decode_message_body};
use super::{BusKind, DbusError, DbusEvent, ExportMeta, ReplyId};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const CONNECT_BACKOFF: Duration = Duration::from_secs(5);
pub(crate) const OWN_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const CMD_CHANNEL_CAP: usize = 256;
pub(crate) const EVT_CHANNEL_CAP: usize = 512;
pub(crate) const MAX_IN_FLIGHT_CALLS: usize = 64;
const MAX_PENDING_REPLIES: usize = 256;

const NAME_OWNER_CHANGED_RULE: &str = "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";

struct AsyncQueueInner<T> {
    items: VecDeque<T>,
    capacity: usize,
    closed: bool,
    waker: Option<TaskWaker>,
}

/// Bounded sync-to-async MPSC queue so the main thread wakes the async worker without extra deps.
pub(crate) struct AsyncSender<T> {
    inner: Arc<Mutex<AsyncQueueInner<T>>>,
}

impl<T> Clone for AsyncSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

pub(crate) struct AsyncReceiver<T> {
    inner: Arc<Mutex<AsyncQueueInner<T>>>,
}

pub(crate) fn async_channel<T>(capacity: usize) -> (AsyncSender<T>, AsyncReceiver<T>) {
    let inner = Arc::new(Mutex::new(AsyncQueueInner {
        items: VecDeque::with_capacity(capacity.min(64)),
        capacity,
        closed: false,
        waker: None,
    }));
    (
        AsyncSender {
            inner: Arc::clone(&inner),
        },
        AsyncReceiver { inner },
    )
}

impl<T> AsyncSender<T> {
    pub(crate) fn try_send(&self, item: T) -> Result<(), DbusError> {
        let mut guard = self.inner.lock().map_err(|_| DbusError::Closed)?;
        if guard.closed {
            return Err(DbusError::Closed);
        }
        if guard.items.len() >= guard.capacity {
            return Err(DbusError::Busy);
        }
        guard.items.push_back(item);
        if let Some(waker) = guard.waker.take() {
            drop(guard);
            waker.wake();
        }
        Ok(())
    }

    pub(crate) fn close(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.closed = true;
            if let Some(waker) = guard.waker.take() {
                drop(guard);
                waker.wake();
            }
        }
    }
}

impl<T> AsyncReceiver<T> {
    async fn recv(&self) -> Option<T> {
        poll_fn(|cx: &mut Context<'_>| {
            let Ok(mut guard) = self.inner.lock() else {
                return Poll::Ready(None);
            };
            if let Some(item) = guard.items.pop_front() {
                return Poll::Ready(Some(item));
            }
            if guard.closed {
                return Poll::Ready(None);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

pub(crate) struct SignalFilter {
    pub id: u32,
    pub sender: Option<String>,
    pub resolved_owner: Option<String>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub rule: String,
}

pub(crate) struct SharedBusState {
    pub filters: Mutex<Vec<SignalFilter>>,
    pub exports: Mutex<Vec<ExportMeta>>,
    pub pending_replies: Mutex<HashMap<ReplyId, Message>>,
    pub next_reply_id: Mutex<u64>,
    pub shutdown: AtomicBool,
}

impl SharedBusState {
    pub(crate) fn new() -> Self {
        Self {
            filters: Mutex::new(Vec::new()),
            exports: Mutex::new(Vec::new()),
            pending_replies: Mutex::new(HashMap::new()),
            next_reply_id: Mutex::new(1),
            shutdown: AtomicBool::new(false),
        }
    }

    fn insert_pending_reply(&self, msg: Message) -> Option<ReplyId> {
        let mut map = self.pending_replies.lock().ok()?;
        if map.len() >= MAX_PENDING_REPLIES {
            return None;
        }
        let mut counter = self.next_reply_id.lock().ok()?;
        let id = ReplyId(*counter);
        *counter = counter.wrapping_add(1).max(1);
        map.insert(id, msg);
        Some(id)
    }

    fn take_pending_reply(&self, id: ReplyId) -> Option<Message> {
        self.pending_replies.lock().ok()?.remove(&id)
    }
}

pub(crate) enum BusCmd {
    CallMethod {
        call_id: u64,
        destination: String,
        path: String,
        interface: String,
        member: String,
        body: BodyPayload,
    },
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
        reply: Sender<Result<(), DbusError>>,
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
        reply_id: ReplyId,
        body: BodyPayload,
    },
    SendMethodError {
        reply_id: ReplyId,
        error_name: String,
        detail: String,
    },
    Shutdown,
}

pub(crate) fn run_bus_worker(
    kind: BusKind,
    cmd_rx: AsyncReceiver<BusCmd>,
    evt_tx: Sender<DbusEvent>,
    waker: Waker,
    shared: Arc<SharedBusState>,
    ready_tx: Sender<Result<(), DbusError>>,
) {
    zbus::block_on(run_bus_async(kind, cmd_rx, evt_tx, waker, shared, ready_tx));
}

async fn run_bus_async(
    kind: BusKind,
    cmd_rx: AsyncReceiver<BusCmd>,
    evt_tx: Sender<DbusEvent>,
    waker: Waker,
    shared: Arc<SharedBusState>,
    ready_tx: Sender<Result<(), DbusError>>,
) {
    let conn_res = match kind {
        BusKind::Session => Connection::session().await,
        BusKind::System => Connection::system().await,
    };
    let conn = match conn_res {
        Ok(c) => {
            if shared.shutdown.load(Ordering::Acquire) {
                let _ = c.close().await;
                return;
            }
            let _ = ready_tx.send(Ok(()));
            c
        }
        Err(err) => {
            let _ = ready_tx.send(Err(DbusError::Connect(err.to_string())));
            return;
        }
    };

    if let Err(err) = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "AddMatch",
            &(NAME_OWNER_CHANGED_RULE,),
        )
        .await
    {
        log::warn!("dbus AddMatch NameOwnerChanged: {err}");
    }

    let reader_conn = conn.clone();
    let reader_shared = Arc::clone(&shared);
    let reader_evt = evt_tx.clone();
    let reader_waker = waker.clone();
    let reader_task = conn.executor().spawn(
        async move {
            let mut stream = MessageStream::from(&reader_conn);
            while let Some(item) = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
                if reader_shared.shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(msg) = item else {
                    break;
                };
                match msg.message_type() {
                    MsgType::Signal => {
                        handle_name_owner_changed(
                            kind,
                            &msg,
                            &reader_shared,
                            &reader_evt,
                            &reader_waker,
                        );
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
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        },
        "hati-dbus-reader",
    );

    let mut owned_names: Vec<String> = Vec::new();
    while let Some(cmd) = cmd_rx.recv().await {
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        match cmd {
            BusCmd::CallMethod {
                call_id,
                destination,
                path,
                interface,
                member,
                body,
            } => {
                let conn_c = conn.clone();
                let evt_tx_c = evt_tx.clone();
                let waker_c = waker.clone();
                conn.executor()
                    .spawn(
                        async move {
                            let result = execute_call(
                                &conn_c,
                                &destination,
                                &path,
                                &interface,
                                &member,
                                body,
                            )
                            .await;
                            if let Err(err) = evt_tx_c.try_send(DbusEvent::CallReply {
                                bus: kind,
                                call_id,
                                result,
                            }) {
                                log::warn!("dbus call reply channel full or closed: {err}");
                            }
                            waker_c.wake();
                        },
                        "hati-dbus-call",
                    )
                    .detach();
            }
            BusCmd::AddMatch {
                id,
                sender,
                path,
                interface,
                member,
                rule,
            } => {
                if let Err(err) = conn
                    .call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "AddMatch",
                        &(rule.as_str(),),
                    )
                    .await
                {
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
                    && let Some(owner) = get_name_owner(&conn, &name).await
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
                    let _ = conn
                        .call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "RemoveMatch",
                            &(rule.as_str(),),
                        )
                        .await;
                }
            }
            BusCmd::OwnName {
                name,
                reply,
                cancelled,
            } => {
                if cancelled.load(Ordering::Acquire) {
                    continue;
                }
                let res = request_bus_name(&conn, &name).await.map(|()| {
                    if cancelled.load(Ordering::Acquire) {
                        return false;
                    }
                    if !owned_names.iter().any(|existing| existing == &name) {
                        owned_names.push(name.clone());
                    }
                    true
                });
                match res {
                    Ok(false) => {
                        let _ = conn.release_name(name.as_str()).await;
                    }
                    Ok(true) => {
                        let _ = reply.try_send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply.try_send(Err(err));
                    }
                }
            }
            BusCmd::RestoreNames { names, reply } => {
                let unique = conn.unique_name().map(|u| u.as_str().to_string());
                for name in names {
                    let already_owner = match unique.as_deref() {
                        Some(u) => get_name_owner(&conn, &name).await.as_deref() == Some(u),
                        None => false,
                    };
                    if already_owner {
                        continue;
                    }
                    if let Err(err) = request_bus_name(&conn, &name).await {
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
                if let Ok(msg) = Message::signal(path.as_str(), interface.as_str(), member.as_str())
                    .and_then(|b| body.build_message(b))
                {
                    let _ = conn.send(&msg).await;
                }
            }
            BusCmd::SendMethodReturn { reply_id, body } => {
                if let Some(call_msg) = shared.take_pending_reply(reply_id)
                    && let Ok(builder) = Message::method_return(&call_msg.header())
                    && let Ok(reply) = body.build_message(builder)
                {
                    let _ = conn.send(&reply).await;
                }
            }
            BusCmd::SendMethodError {
                reply_id,
                error_name,
                detail,
            } => {
                if let Some(call_msg) = shared.take_pending_reply(reply_id) {
                    send_error_reply(&conn, &call_msg, &error_name, &detail).await;
                }
            }
            BusCmd::Shutdown => break,
        }
    }

    for name in owned_names {
        let _ = conn.release_name(name.as_str()).await;
    }
    let _ = conn.close().await;
    drop(reader_task);
}

async fn request_bus_name(conn: &Connection, name: &str) -> Result<(), DbusError> {
    // Clear stale local zbus name state before requesting, required for hot-reload.
    let _ = conn.release_name(name).await;
    let flags = RequestNameFlags::AllowReplacement
        | RequestNameFlags::ReplaceExisting
        | RequestNameFlags::DoNotQueue;
    match conn.request_name_with_flags(name, flags).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(()),
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            Err(DbusError::NameTaken)
        }
        Err(err) => Err(DbusError::MethodCall(err.to_string())),
    }
}

async fn get_name_owner(conn: &Connection, name: &str) -> Option<String> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &(name,),
    )
    .await
    .ok()
    .and_then(|reply| reply.body().deserialize::<String>().ok())
}

async fn execute_call(
    conn: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: BodyPayload,
) -> Result<Vec<DbusValue>, DbusError> {
    let reply = match body {
        BodyPayload::Empty => {
            conn.call_method(Some(destination), path, Some(interface), member, &())
                .await
        }
        BodyPayload::Fields(structure) => {
            conn.call_method(Some(destination), path, Some(interface), member, &structure)
                .await
        }
    };
    let msg = reply.map_err(format_zbus_error)?;
    decode_message_body(&msg)
}

fn format_zbus_error(err: zbus::Error) -> DbusError {
    match err {
        zbus::Error::MethodError(name, detail, _) => match detail {
            Some(msg) if !msg.is_empty() => DbusError::MethodCall(format!("{name}: {msg}")),
            _ => DbusError::MethodCall(name.to_string()),
        },
        other => DbusError::MethodCall(other.to_string()),
    }
}

async fn send_error_reply(conn: &Connection, call_msg: &Message, error_name: &str, detail: &str) {
    if let Ok(builder) = Message::error(&call_msg.header(), error_name)
        && let Ok(reply) = builder.build(&(detail,))
    {
        let _ = conn.send(&reply).await;
    }
}

fn handle_name_owner_changed(
    kind: BusKind,
    msg: &Message,
    shared: &SharedBusState,
    evt_tx: &Sender<DbusEvent>,
    waker: &Waker,
) {
    let hdr = msg.header();
    if hdr.sender().map(|s| s.as_str()) != Some("org.freedesktop.DBus")
        || hdr.interface().map(|i| i.as_str()) != Some("org.freedesktop.DBus")
        || hdr.member().map(|m| m.as_str()) != Some("NameOwnerChanged")
    {
        return;
    }
    let Ok((name, old_owner, new_owner)) = msg.body().deserialize::<(String, String, String)>()
    else {
        return;
    };
    let next = if new_owner.is_empty() {
        None
    } else {
        Some(new_owner.clone())
    };
    if let Ok(mut guard) = shared.filters.lock() {
        for filter in guard.iter_mut() {
            if filter.sender.as_deref() == Some(name.as_str()) {
                filter.resolved_owner = next.clone();
            }
        }
    }
    let _ = evt_tx.try_send(DbusEvent::NameOwnerChanged {
        bus: kind,
        name,
        old_owner: (!old_owner.is_empty()).then_some(old_owner),
        new_owner: next,
    });
    waker.wake();
}

fn dispatch_signal(
    kind: BusKind,
    msg: &Message,
    shared: &SharedBusState,
    evt_tx: &Sender<DbusEvent>,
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
    let args = match decode_message_body(msg) {
        Ok(args) => args,
        Err(err) => {
            log::warn!("dbus signal decode: {err}");
            return;
        }
    };
    for match_id in matched_ids {
        if let Err(err) = evt_tx.try_send(DbusEvent::Signal {
            bus: kind,
            match_id,
            sender: msg_sender.map(str::to_string),
            path: msg_path.map(str::to_string),
            interface: msg_iface.map(str::to_string),
            member: msg_member.map(str::to_string),
            args: args.clone(),
        }) {
            log::warn!("dbus signal event channel full or closed: {err}");
            break;
        }
    }
    waker.wake();
}

async fn dispatch_method_call(
    kind: BusKind,
    conn: &Connection,
    msg: Message,
    shared: &SharedBusState,
    evt_tx: &Sender<DbusEvent>,
    waker: &Waker,
) {
    let hdr = msg.header();
    let path = hdr.path().map(|p| p.as_str()).unwrap_or("");
    let iface = hdr.interface().map(|i| i.as_str()).unwrap_or("");
    let member = hdr.member().map(|m| m.as_str()).unwrap_or("");
    let sender = hdr.sender().map(|s| s.to_string());

    if iface == "org.freedesktop.DBus.Peer" {
        match member {
            "Ping" => {
                if let Ok(builder) = Message::method_return(&hdr)
                    && let Ok(reply) = builder.build(&())
                {
                    let _ = conn.send(&reply).await;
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
                    let _ = conn.send(&reply).await;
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
            let _ = conn.send(&reply).await;
        }
        return;
    }

    if iface == "org.freedesktop.DBus.Properties" {
        dispatch_properties_call(kind, conn, &msg, path, member, shared, evt_tx, waker).await;
        return;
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

    let Some((export_id, method_name, output_sig)) = found else {
        send_error_reply(
            conn,
            &msg,
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unknown method",
        )
        .await;
        return;
    };

    let args = match decode_message_body(&msg) {
        Ok(args) => args,
        Err(_) => {
            send_error_reply(
                conn,
                &msg,
                "org.freedesktop.DBus.Error.InvalidArgs",
                "cannot decode arguments",
            )
            .await;
            return;
        }
    };

    let Some(reply_id) = shared.insert_pending_reply(msg.clone()) else {
        send_error_reply(
            conn,
            &msg,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "service busy",
        )
        .await;
        return;
    };

    if evt_tx
        .try_send(DbusEvent::IncomingMethod {
            bus: kind,
            export_id,
            reply_id,
            method_name,
            output_sig,
            sender,
            args,
        })
        .is_err()
    {
        let _ = shared.take_pending_reply(reply_id);
        send_error_reply(
            conn,
            &msg,
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "service busy",
        )
        .await;
        return;
    }
    waker.wake();
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_properties_call(
    kind: BusKind,
    conn: &Connection,
    msg: &Message,
    path: &str,
    member: &str,
    shared: &SharedBusState,
    evt_tx: &Sender<DbusEvent>,
    waker: &Waker,
) {
    match member {
        "Get" => {
            let Ok((target_iface, prop_name)) = msg.body().deserialize::<(String, String)>() else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "invalid arguments",
                )
                .await;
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
            let Some((export_id, prop_sig)) = found else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.UnknownProperty",
                    "unknown property",
                )
                .await;
                return;
            };
            let Some(reply_id) = shared.insert_pending_reply(msg.clone()) else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            };
            if evt_tx
                .try_send(DbusEvent::IncomingPropertyGet {
                    bus: kind,
                    export_id,
                    reply_id,
                    property_name: prop_name,
                    signature: prop_sig,
                })
                .is_err()
            {
                let _ = shared.take_pending_reply(reply_id);
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            }
            waker.wake();
        }
        "Set" => {
            let parsed: Option<(String, String, DbusValue)> = msg
                .body()
                .deserialize::<Structure<'_>>()
                .ok()
                .and_then(|st| {
                    let fields = st.fields();
                    if fields.len() < 3 {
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
                    let v = DbusValue::from_zvalue(&fields[2]).ok()?;
                    Some((i, p, v))
                });
            let Some((target_iface, prop_name, value)) = parsed else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "invalid arguments",
                )
                .await;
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
                            .map(|p| (e.id, p.writable))
                    })
            });
            let Some((export_id, writable)) = found else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.UnknownProperty",
                    "unknown property",
                )
                .await;
                return;
            };
            if !writable {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.PropertyReadOnly",
                    "read-only property",
                )
                .await;
                return;
            }
            let Some(reply_id) = shared.insert_pending_reply(msg.clone()) else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            };
            if evt_tx
                .try_send(DbusEvent::IncomingPropertySet {
                    bus: kind,
                    export_id,
                    reply_id,
                    property_name: prop_name,
                    value,
                })
                .is_err()
            {
                let _ = shared.take_pending_reply(reply_id);
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            }
            waker.wake();
        }
        "GetAll" => {
            let Ok(target_iface) = msg.body().deserialize::<String>() else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "invalid arguments",
                )
                .await;
                return;
            };
            let found = shared.exports.lock().ok().and_then(|guard| {
                guard
                    .iter()
                    .find(|e| e.path == path && e.interface == target_iface)
                    .map(|e| e.id)
            });
            let Some(export_id) = found else {
                let empty: HashMap<String, OwnedValue> = HashMap::new();
                if let Ok(builder) = Message::method_return(&msg.header())
                    && let Ok(reply) = builder.build(&empty)
                {
                    let _ = conn.send(&reply).await;
                }
                return;
            };
            let Some(reply_id) = shared.insert_pending_reply(msg.clone()) else {
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            };
            if evt_tx
                .try_send(DbusEvent::IncomingPropertyGetAll {
                    bus: kind,
                    export_id,
                    reply_id,
                })
                .is_err()
            {
                let _ = shared.take_pending_reply(reply_id);
                send_error_reply(
                    conn,
                    msg,
                    "org.freedesktop.DBus.Error.LimitsExceeded",
                    "service busy",
                )
                .await;
                return;
            }
            waker.wake();
        }
        _ => {
            send_error_reply(
                conn,
                msg,
                "org.freedesktop.DBus.Error.UnknownMethod",
                "unknown method",
            )
            .await;
        }
    }
}

pub(crate) fn build_match_rule(
    sender: Option<&str>,
    path: Option<&str>,
    iface: Option<&str>,
    member: Option<&str>,
) -> Result<String, DbusError> {
    let mut builder = MatchRule::builder().msg_type(MsgType::Signal);
    if let Some(s) = sender {
        builder = builder.sender(s).map_err(|_| DbusError::InvalidMatchRule)?;
    }
    if let Some(p) = path {
        builder = builder.path(p).map_err(|_| DbusError::InvalidMatchRule)?;
    }
    if let Some(i) = iface {
        builder = builder
            .interface(i)
            .map_err(|_| DbusError::InvalidMatchRule)?;
    }
    if let Some(m) = member {
        builder = builder.member(m).map_err(|_| DbusError::InvalidMatchRule)?;
    }
    Ok(builder.build().to_string())
}

pub(crate) fn encode_properties_dict(
    entries: &[(String, String, DbusValue)],
) -> Result<BodyPayload, DbusError> {
    let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
    for (name, sig, val) in entries {
        let zval = super::value::encode_single(sig, val)?;
        dict.append(
            ZValue::Str(Str::from(name.clone())),
            ZValue::Value(Box::new(zval)),
        )
        .map_err(|e| DbusError::Codec(e.to_string()))?;
    }
    BodyPayload::from_values(vec![ZValue::Dict(dict)])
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

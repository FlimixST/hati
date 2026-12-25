use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value as LuaValue};
use pipewire as pw;
use pipewire::spa;
use pw::channel as pw_channel;
use pw::context::ContextRc;
use pw::core::PW_ID_CORE;
use pw::device::{Device, DeviceListener};
use pw::main_loop::MainLoopRc;
use pw::metadata::{Metadata, MetadataListener};
use pw::node::{Node, NodeChangeMask, NodeListener, NodeState};
use pw::types::ObjectType;
use spa::param::ParamType;
use spa::pod::deserialize::PodDeserializer;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Property, PropertyFlags, Value as SpaValue, ValueArray};
use spa::sys;
use spa::utils::dict::DictRef;

use crate::runtime::{Waker, args, vm};
use crate::services::audio_monitor::{AudioMonitor, MonitorConfig, MonitorSource, init_pipewire};
use crate::services::{lua_to_f64, lua_to_i64, next_id_u64, remove_rc_key};

pub const VOLUME_MAX: u16 = 500;
const CHANNELS_MAX: usize = 64;
const EVT_CHANNEL_CAP: usize = 512;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const CONNECT_BACKOFF: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub available: bool,
    pub volume: u16,
    pub muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeKind {
    Sink,
    Source,
    App,
}

impl NodeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sink => "sink",
            Self::Source => "source",
            Self::App => "app",
        }
    }
}

#[derive(Clone, Debug)]
struct AudioNode {
    id: u32,
    kind: NodeKind,
    name: String,
    nick: String,
    description: String,
    app_name: String,
    app_icon: String,
    media_name: String,
    form_factor: String,
    bus: String,
    volume: Option<u16>,
    muted: bool,
    corked: bool,
}

#[derive(Clone, Debug)]
struct NodeInfoUpdate {
    id: u32,
    kind: NodeKind,
    corked: bool,
    name: Option<String>,
    nick: Option<String>,
    description: Option<String>,
    app_name: Option<String>,
    app_icon: Option<String>,
    media_name: Option<String>,
    form_factor: Option<String>,
    bus: Option<String>,
}

enum PwCmd {
    SetNodeVolume { id: u32, linear: f32 },
    SetNodeMute { id: u32, muted: bool },
    SetDefault { is_sink: bool, name: String },
    Shutdown,
}

enum PwEvent {
    Disconnected,
    NodeInfo(NodeInfoUpdate),
    NodeProps {
        id: u32,
        has_mute: bool,
        muted: bool,
        has_vol: bool,
        linear_volume: f32,
    },
    DefaultNode {
        is_sink: bool,
        name: Option<String>,
    },
    GlobalRemove(u32),
}

struct WatcherEntry {
    id: u64,
    key: Rc<RegistryKey>,
}

struct AudioInner {
    waker: Waker,
    requested: bool,
    connected: bool,
    last_connect_attempt: Option<Instant>,
    cmd_tx: Option<pw_channel::Sender<PwCmd>>,
    evt_rx: Option<Receiver<PwEvent>>,
    thread: Option<JoinHandle<()>>,
    nodes: Vec<AudioNode>,
    default_sink: String,
    default_source: String,
    mixer_version: u64,
    last_snapshot: Snapshot,
    last_mixer_version: u64,
    next_watcher_id: u64,
    watchers: Vec<WatcherEntry>,
    mixer_watchers: Vec<WatcherEntry>,
    monitor: AudioMonitor,
}

impl AudioInner {
    fn ensure_connected(&mut self) {
        if self.connected || self.thread.is_some() {
            return;
        }
        if self
            .last_connect_attempt
            .is_some_and(|t| t.elapsed() < CONNECT_BACKOFF)
        {
            return;
        }
        self.last_connect_attempt = Some(Instant::now());

        let (cmd_tx, cmd_rx) = pw_channel::channel::<PwCmd>();
        let (evt_tx, evt_rx) = bounded::<PwEvent>(EVT_CHANNEL_CAP);
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_c = Arc::clone(&cancelled);
        let waker = self.waker.clone();

        let handle = match thread::Builder::new()
            .name("hati-pw".to_string())
            .spawn(move || {
                run_pw_thread(cmd_rx, evt_tx, waker, ready_tx, cancelled_c);
            }) {
            Ok(h) => h,
            Err(err) => {
                log::info!("audio: {err}");
                self.requested = false;
                return;
            }
        };

        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => {
                self.last_connect_attempt = None;
                self.requested = true;
                self.connected = true;
                self.cmd_tx = Some(cmd_tx);
                self.evt_rx = Some(evt_rx);
                self.thread = Some(handle);
                self.mixer_version += 1;
                self.last_snapshot = self.snapshot();
                self.last_mixer_version = self.mixer_version;
            }
            Ok(Err(err)) => {
                self.requested = false;
                log::info!("audio: {err}");
                let _ = handle.join();
            }
            Err(RecvTimeoutError::Timeout) => {
                self.requested = false;
                cancelled.store(true, Ordering::Release);
                log::info!("audio: PipeWire connect timeout");
                let _ = cmd_tx.send(PwCmd::Shutdown);
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.requested = false;
                log::info!("audio: PipeWire exited during startup");
                let _ = handle.join();
            }
        }
    }

    fn disconnect(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(PwCmd::Shutdown);
        }
        self.evt_rx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.connected = false;
        self.nodes.clear();
        self.default_sink.clear();
        self.default_source.clear();
        self.mixer_version += 1;
    }

    fn drain_events(&mut self) {
        let Some(rx) = &self.evt_rx else {
            return;
        };
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        for ev in events {
            match ev {
                PwEvent::Disconnected => {
                    self.disconnect();
                    break;
                }
                PwEvent::NodeInfo(info) => {
                    self.apply_node_info(info);
                }
                PwEvent::NodeProps {
                    id,
                    has_mute,
                    muted,
                    has_vol,
                    linear_volume,
                } => {
                    if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
                        if has_mute {
                            node.muted = muted;
                        }
                        if has_vol && linear_volume.is_finite() {
                            let pct = (linear_volume.max(0.0) as f64).cbrt() * 100.0;
                            node.volume = Some(pct.min(VOLUME_MAX as f64).round() as u16);
                        }
                        self.mixer_version += 1;
                    }
                }
                PwEvent::DefaultNode { is_sink, name } => {
                    let slot = if is_sink {
                        &mut self.default_sink
                    } else {
                        &mut self.default_source
                    };
                    let next = name.unwrap_or_default();
                    if *slot != next {
                        *slot = next;
                        self.mixer_version += 1;
                    }
                }
                PwEvent::GlobalRemove(id) => {
                    if let Some(idx) = self.nodes.iter().position(|n| n.id == id) {
                        self.nodes.remove(idx);
                        self.mixer_version += 1;
                    }
                }
            }
        }
    }

    fn apply_node_info(&mut self, info: NodeInfoUpdate) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == info.id) {
            node.kind = info.kind;
            node.corked = info.corked;
            if let Some(v) = info.name {
                node.name = v;
            }
            if let Some(v) = info.nick {
                node.nick = v;
            }
            if let Some(v) = info.description {
                node.description = v;
            }
            if let Some(v) = info.app_name {
                node.app_name = v;
            }
            if let Some(v) = info.app_icon {
                node.app_icon = v;
            }
            if let Some(v) = info.media_name {
                node.media_name = v;
            }
            if let Some(v) = info.form_factor {
                node.form_factor = v;
            }
            if let Some(v) = info.bus {
                node.bus = v;
            }
            self.mixer_version += 1;
            return;
        }

        self.nodes.push(AudioNode {
            id: info.id,
            kind: info.kind,
            name: info.name.unwrap_or_default(),
            nick: info.nick.unwrap_or_default(),
            description: info.description.unwrap_or_default(),
            app_name: info.app_name.unwrap_or_default(),
            app_icon: info.app_icon.unwrap_or_default(),
            media_name: info.media_name.unwrap_or_default(),
            form_factor: info.form_factor.unwrap_or_default(),
            bus: info.bus.unwrap_or_default(),
            volume: None,
            muted: false,
            corked: info.corked,
        });
        self.mixer_version += 1;
    }

    fn selected_sink(&self) -> Option<&AudioNode> {
        if !self.default_sink.is_empty()
            && let Some(node) = self
                .nodes
                .iter()
                .find(|n| n.kind == NodeKind::Sink && n.name == self.default_sink)
        {
            return Some(node);
        }
        self.nodes.iter().find(|n| n.kind == NodeKind::Sink)
    }

    fn snapshot(&self) -> Snapshot {
        if !self.connected {
            return Snapshot::default();
        }
        let Some(sink) = self.selected_sink() else {
            return Snapshot::default();
        };
        let Some(volume) = sink.volume else {
            return Snapshot::default();
        };
        Snapshot {
            available: true,
            volume,
            muted: sink.muted,
        }
    }

    fn set_node_volume(&mut self, id: u32, pct: u16) -> bool {
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        let fraction = (pct as f32) / 100.0;
        let linear = fraction * fraction * fraction;
        if tx.send(PwCmd::SetNodeVolume { id, linear }).is_err() {
            return false;
        }
        node.volume = Some(pct);
        self.mixer_version += 1;
        self.waker.wake();
        true
    }

    fn set_node_mute(&mut self, id: u32, muted: bool) -> bool {
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        if tx.send(PwCmd::SetNodeMute { id, muted }).is_err() {
            return false;
        }
        node.muted = muted;
        self.mixer_version += 1;
        self.waker.wake();
        true
    }

    fn toggle_mute(&mut self) -> bool {
        let Some((id, muted)) = self
            .selected_sink()
            .and_then(|s| s.volume.map(|_| (s.id, s.muted)))
        else {
            return false;
        };
        self.set_node_mute(id, !muted)
    }

    fn adjust_volume(&mut self, delta: i32, limit: i32) -> bool {
        let Some((id, current)) = self
            .selected_sink()
            .and_then(|s| s.volume.map(|v| (s.id, v)))
        else {
            return false;
        };
        let target = volume_target(current, delta, limit);
        if target == current {
            return true;
        }
        self.set_node_volume(id, target)
    }

    fn set_default(&mut self, is_sink: bool, name: &str) -> bool {
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        if name.is_empty() || name.contains('\0') {
            return false;
        }
        if tx
            .send(PwCmd::SetDefault {
                is_sink,
                name: name.to_string(),
            })
            .is_err()
        {
            return false;
        }
        if is_sink {
            self.default_sink = name.to_string();
        } else {
            self.default_source = name.to_string();
        }
        self.mixer_version += 1;
        self.waker.wake();
        true
    }
    fn shutdown(&mut self) {
        self.monitor.stop();
        self.watchers.clear();
        self.mixer_watchers.clear();
        self.disconnect();
    }
}

impl Drop for AudioInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// PipeWire audio mixer and volume service running on a dedicated PipeWire loop thread.
#[derive(Clone)]
pub struct AudioService {
    inner: Rc<RefCell<AudioInner>>,
}

impl AudioService {
    pub fn new(waker: Waker) -> Self {
        Self {
            inner: Rc::new(RefCell::new(AudioInner {
                waker,
                requested: false,
                connected: false,
                last_connect_attempt: None,
                cmd_tx: None,
                evt_rx: None,
                thread: None,
                nodes: Vec::new(),
                default_sink: String::new(),
                default_source: String::new(),
                mixer_version: 0,
                last_snapshot: Snapshot::default(),
                last_mixer_version: 0,
                next_watcher_id: 1,
                watchers: Vec::new(),
                mixer_watchers: Vec::new(),
                monitor: AudioMonitor::new(),
            })),
        }
    }

    pub fn create_module(&self, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&self.inner);
        let tbl = lua.create_table()?;

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "state",
                lua.create_function(move |lua, ()| {
                    let snap = {
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        st.snapshot()
                    };
                    snapshot_to_lua(lua, snap)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "toggle_mute",
                lua.create_function(move |_, ()| {
                    let mut st = inner_c.borrow_mut();
                    st.ensure_connected();
                    st.drain_events();
                    Ok(st.toggle_mute())
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "adjust_volume",
                lua.create_function(
                    move |lua,
                          (delta, limit): (Option<f64>, Option<f64>)|
                          -> LuaResult<MultiValue> {
                        let Some(delta) =
                            parse_int_arg(delta, -(VOLUME_MAX as i32), VOLUME_MAX as i32)
                        else {
                            return vm::nil_err(lua, "expected volume delta");
                        };
                        let limit = parse_int_arg(limit, 1, VOLUME_MAX as i32).unwrap_or(100);
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        args::ok_bool(st.adjust_volume(delta, limit))
                    },
                )?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "watch",
                lua.create_function(move |lua, cb: Option<Function>| -> LuaResult<MultiValue> {
                    let Some(cb) = cb else {
                        return vm::nil_err(lua, "expected callback");
                    };
                    let key = Rc::new(lua.create_registry_value(cb.clone())?);
                    let (watcher_id, snap) = {
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        let id = next_id_u64(&mut st.next_watcher_id);
                        st.watchers.push(WatcherEntry { id, key });
                        (id, st.snapshot())
                    };

                    if let Ok(tbl) = snapshot_to_lua(lua, snap)
                        && let Err(err) = cb.call::<()>(tbl)
                    {
                        log::error!("audio.watch: {err}");
                    }

                    let inner_unsub = Rc::clone(&inner_c);
                    let unsub = lua.create_function(move |lua, ()| {
                        let mut st = inner_unsub.borrow_mut();
                        if let Some(pos) = st.watchers.iter().position(|w| w.id == watcher_id) {
                            let entry = st.watchers.remove(pos);
                            remove_rc_key(lua, entry.key);
                        }
                        Ok(())
                    })?;
                    Ok(MultiValue::from_vec(vec![LuaValue::Function(unsub)]))
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "mixer_state",
                lua.create_function(move |lua, ()| {
                    let (loaded, ds, dsrc, nodes) = {
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        (
                            st.connected,
                            st.default_sink.clone(),
                            st.default_source.clone(),
                            st.nodes.clone(),
                        )
                    };
                    mixer_state_to_lua(lua, loaded, &ds, &dsrc, &nodes)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "watch_mixer",
                lua.create_function(move |lua, cb: Option<Function>| -> LuaResult<MultiValue> {
                    let Some(cb) = cb else {
                        return vm::nil_err(lua, "expected callback");
                    };
                    let key = Rc::new(lua.create_registry_value(cb.clone())?);
                    let (watcher_id, loaded, ds, dsrc, nodes) = {
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        let id = next_id_u64(&mut st.next_watcher_id);
                        st.mixer_watchers.push(WatcherEntry { id, key });
                        (
                            id,
                            st.connected,
                            st.default_sink.clone(),
                            st.default_source.clone(),
                            st.nodes.clone(),
                        )
                    };

                    if let Ok(tbl) = mixer_state_to_lua(lua, loaded, &ds, &dsrc, &nodes)
                        && let Err(err) = cb.call::<()>(tbl)
                    {
                        log::error!("audio.watch_mixer: {err}");
                    }

                    let inner_unsub = Rc::clone(&inner_c);
                    let unsub = lua.create_function(move |lua, ()| {
                        let mut st = inner_unsub.borrow_mut();
                        if let Some(pos) = st.mixer_watchers.iter().position(|w| w.id == watcher_id)
                        {
                            let entry = st.mixer_watchers.remove(pos);
                            remove_rc_key(lua, entry.key);
                        }
                        Ok(())
                    })?;
                    Ok(MultiValue::from_vec(vec![LuaValue::Function(unsub)]))
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "set_node_volume",
                lua.create_function(
                    move |lua, (id, pct): (Option<f64>, Option<f64>)| -> LuaResult<MultiValue> {
                        let Some(id) = parse_int_arg(id, 0, i32::MAX) else {
                            return vm::nil_err(lua, "expected node id");
                        };
                        let Some(pct) = parse_int_arg(pct, 0, VOLUME_MAX as i32) else {
                            return vm::nil_err(lua, "expected volume percent");
                        };
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        args::ok_bool(st.set_node_volume(id as u32, pct as u16))
                    },
                )?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "set_node_mute",
                lua.create_function(
                    move |lua, (id, muted): (Option<f64>, LuaValue)| -> LuaResult<MultiValue> {
                        let Some(id) = parse_int_arg(id, 0, i32::MAX) else {
                            return vm::nil_err(lua, "expected node id");
                        };
                        let muted = match muted {
                            LuaValue::Nil => false,
                            LuaValue::Boolean(b) => b,
                            _ => true,
                        };
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        args::ok_bool(st.set_node_mute(id as u32, muted))
                    },
                )?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "set_default",
                lua.create_function(
                    move |lua,
                          (is_sink, name): (LuaValue, Option<String>)|
                          -> LuaResult<MultiValue> {
                        let Some(name) = name else {
                            return vm::nil_err(lua, "expected node name");
                        };
                        let is_sink = match is_sink {
                            LuaValue::Nil => false,
                            LuaValue::Boolean(b) => b,
                            _ => true,
                        };
                        let mut st = inner_c.borrow_mut();
                        st.ensure_connected();
                        st.drain_events();
                        args::ok_bool(st.set_default(is_sink, &name))
                    },
                )?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "monitor_start",
                lua.create_function(move |lua, opts: Option<Table>| -> LuaResult<MultiValue> {
                    let mut cfg = MonitorConfig::default();
                    let mut st = inner_c.borrow_mut();
                    if let Some(t) = opts {
                        if let Ok(val) = t.raw_get::<LuaValue>("bands")
                            && let Some(n) = lua_to_f64(&val)
                            && n.is_finite()
                            && n >= 1.0
                        {
                            cfg.bands = n as usize;
                        }
                        if let Ok(val) = t.raw_get::<LuaValue>("smoothing")
                            && let Some(s) = lua_to_f64(&val)
                            && s.is_finite()
                        {
                            cfg.smoothing = s as f32;
                        }
                        if let Ok(val) = t.raw_get::<LuaValue>("waveform")
                            && let Some(w) = lua_to_f64(&val)
                            && w.is_finite()
                            && w >= 1.0
                        {
                            cfg.waveform_len = w as usize;
                        }
                        if let Ok(src) = t.raw_get::<LuaValue>("source") {
                            match src {
                                LuaValue::String(s) => {
                                    if let Ok(s) = s.to_str() {
                                        cfg.source = match &*s {
                                            "default" => MonitorSource::DefaultSink,
                                            "mic" => MonitorSource::DefaultMic,
                                            other => {
                                                let is_source = st.nodes.iter().any(|n| {
                                                    n.kind == NodeKind::Source && n.name == other
                                                });
                                                MonitorSource::Target {
                                                    object: other.to_string(),
                                                    capture_sink: !is_source,
                                                }
                                            }
                                        };
                                    }
                                }
                                other => {
                                    if let Some(id) = lua_to_i64(&other)
                                        && id > 0
                                        && id <= u32::MAX as i64
                                    {
                                        let node_id = id as u32;
                                        let is_source = st
                                            .nodes
                                            .iter()
                                            .any(|n| n.kind == NodeKind::Source && n.id == node_id);
                                        cfg.source = MonitorSource::Target {
                                            object: node_id.to_string(),
                                            capture_sink: !is_source,
                                        };
                                    }
                                }
                            }
                        }
                    }
                    match st.monitor.start(cfg) {
                        Ok(()) => args::ok_bool(true),
                        Err(err) => vm::nil_err(lua, err),
                    }
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "monitor_stop",
                lua.create_function(move |_, ()| {
                    inner_c.borrow_mut().monitor.stop();
                    Ok(true)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            tbl.set(
                "monitor_read",
                lua.create_function(move |lua, ()| {
                    let frame = inner_c.borrow().monitor.read();
                    let out = lua.create_table_with_capacity(0, 9)?;
                    out.set("active", frame.active)?;
                    out.set("bass", frame.bass)?;
                    out.set("mid", frame.mid)?;
                    out.set("treble", frame.treble)?;
                    out.set("rms", frame.rms)?;
                    out.set("peak", frame.peak)?;
                    out.set("beat", frame.beat)?;
                    let bands = lua.create_table_with_capacity(frame.bands.len(), 0)?;
                    for (i, &v) in frame.bands.iter().enumerate() {
                        bands.raw_set(i + 1, v)?;
                    }
                    out.set("bands", bands)?;
                    let wf = lua.create_table_with_capacity(frame.waveform.len(), 0)?;
                    for (i, &v) in frame.waveform.iter().enumerate() {
                        wf.raw_set(i + 1, v)?;
                    }
                    out.set("waveform", wf)?;
                    Ok(out)
                })?,
            )?;
        }

        Ok(tbl)
    }

    pub fn pump(&self, lua: &Lua) {
        let (snap_notify, mixer_notify) = {
            let mut st = self.inner.borrow_mut();
            if !st.requested {
                return;
            }
            st.drain_events();

            let snap_notify = if !st.watchers.is_empty() {
                let snap = st.snapshot();
                if snap != st.last_snapshot {
                    st.last_snapshot = snap;
                    let ids: Vec<u64> = st.watchers.iter().map(|w| w.id).collect();
                    Some((snap, ids))
                } else {
                    None
                }
            } else {
                None
            };

            let mixer_notify =
                if !st.mixer_watchers.is_empty() && st.mixer_version != st.last_mixer_version {
                    st.last_mixer_version = st.mixer_version;
                    let ids: Vec<u64> = st.mixer_watchers.iter().map(|w| w.id).collect();
                    Some((
                        st.connected,
                        st.default_sink.clone(),
                        st.default_source.clone(),
                        st.nodes.clone(),
                        ids,
                    ))
                } else {
                    None
                };

            (snap_notify, mixer_notify)
        };

        if let Some((snap, ids)) = snap_notify {
            for id in ids {
                let key = {
                    let st = self.inner.borrow();
                    st.watchers
                        .iter()
                        .find(|w| w.id == id)
                        .map(|w| Rc::clone(&w.key))
                };
                if let Some(key) = key {
                    if let Ok(tbl) = snapshot_to_lua(lua, snap) {
                        vm::call_registry(lua, &key, tbl, "audio.watch");
                    }
                    remove_rc_key(lua, key);
                }
            }
        }

        if let Some((loaded, ds, dsrc, nodes, ids)) = mixer_notify {
            for id in ids {
                let key = {
                    let st = self.inner.borrow();
                    st.mixer_watchers
                        .iter()
                        .find(|w| w.id == id)
                        .map(|w| Rc::clone(&w.key))
                };
                if let Some(key) = key {
                    if let Ok(tbl) = mixer_state_to_lua(lua, loaded, &ds, &dsrc, &nodes) {
                        vm::call_registry(lua, &key, tbl, "audio.watch_mixer");
                    }
                    remove_rc_key(lua, key);
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.inner.borrow_mut().shutdown();
    }
}

fn snapshot_to_lua(lua: &Lua, snap: Snapshot) -> LuaResult<Table> {
    let tbl = lua.create_table_with_capacity(0, 3)?;
    tbl.set("available", snap.available)?;
    tbl.set("volume", snap.volume)?;
    tbl.set("muted", snap.muted)?;
    Ok(tbl)
}

fn mixer_state_to_lua(
    lua: &Lua,
    loaded: bool,
    default_sink: &str,
    default_source: &str,
    nodes: &[AudioNode],
) -> LuaResult<Table> {
    let tbl = lua.create_table_with_capacity(0, 4)?;
    tbl.set("loaded", loaded)?;
    tbl.set("default_sink", default_sink)?;
    tbl.set("default_source", default_source)?;

    let list = lua.create_table_with_capacity(nodes.len(), 0)?;
    for (idx, node) in nodes.iter().enumerate() {
        let entry = lua.create_table_with_capacity(0, 13)?;
        entry.set("id", node.id)?;
        entry.set("kind", node.kind.as_str())?;
        entry.set("name", node.name.as_str())?;
        entry.set("nick", node.nick.as_str())?;
        entry.set("description", node.description.as_str())?;
        entry.set("app_name", node.app_name.as_str())?;
        entry.set("icon", node.app_icon.as_str())?;
        entry.set("media_name", node.media_name.as_str())?;
        entry.set("form_factor", node.form_factor.as_str())?;
        entry.set("bus", node.bus.as_str())?;
        entry.set("volume", node.volume.unwrap_or(100))?;
        entry.set("muted", node.muted)?;
        entry.set("corked", node.corked)?;
        list.raw_set(idx + 1, entry)?;
    }
    tbl.set("nodes", list)?;
    Ok(tbl)
}

fn parse_int_arg(raw: Option<f64>, min: i32, max: i32) -> Option<i32> {
    let n = raw?;
    if !n.is_finite() || n < (min as f64) || n > (max as f64) {
        return None;
    }
    Some(n.trunc() as i32)
}

fn volume_target(current: u16, delta: i32, limit: i32) -> u16 {
    let upper = (current as i32).max(limit);
    ((current as i32) + delta).clamp(0, upper) as u16
}

struct PwRoute {
    index: i32,
    device: i32,
    has_mute: bool,
    muted: bool,
    has_vol: bool,
    max_vol: f32,
    channel_gains: Vec<f32>,
}

struct PwNodeEntry {
    // Drop listener before proxy so PipeWire unlinks hooks while proxy is still valid.
    _listener: NodeListener,
    proxy: Node,
    kind: NodeKind,
    corked: bool,
    channel_gains: Vec<f32>,
    device_id: u32,
    card_profile_device: i32,
    has_route: bool,
}

struct PwDeviceEntry {
    // Drop listener before proxy so PipeWire unlinks hooks while proxy is still valid.
    _listener: DeviceListener,
    proxy: Device,
    routes: HashMap<i32, PwRoute>,
}

struct PwMetadataEntry {
    id: u32,
    // Drop listener before proxy so PipeWire unlinks hooks while proxy is still valid.
    _listener: MetadataListener,
    proxy: Metadata,
}

struct PwState {
    nodes: HashMap<u32, PwNodeEntry>,
    devices: HashMap<u32, PwDeviceEntry>,
    metadata: Option<PwMetadataEntry>,
}

fn send_pw_event(evt_tx: &Sender<PwEvent>, waker: &Waker, event: PwEvent) {
    if let Err(err) = evt_tx.try_send(event) {
        log::warn!("audio event channel full or closed: {err}");
    }
    waker.wake();
}

fn run_pw_thread(
    cmd_rx: pw_channel::Receiver<PwCmd>,
    evt_tx: Sender<PwEvent>,
    waker: Waker,
    ready_tx: Sender<Result<(), String>>,
    cancelled: Arc<AtomicBool>,
) {
    init_pipewire();

    let mainloop = match MainLoopRc::new(None) {
        Ok(m) => m,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("PipeWire loop: {err}")));
            return;
        }
    };
    let context = match ContextRc::new(&mainloop, None) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("PipeWire context: {err}")));
            return;
        }
    };
    let core = match context.connect_rc(None) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("PipeWireUnavailable: {err}")));
            return;
        }
    };
    if cancelled.load(Ordering::Acquire) {
        return;
    }
    let registry = match core.get_registry_rc() {
        Ok(r) => r,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("PipeWire registry: {err}")));
            return;
        }
    };
    if cancelled.load(Ordering::Acquire) {
        return;
    }

    let _ = ready_tx.send(Ok(()));

    let state = Rc::new(RefCell::new(PwState {
        nodes: HashMap::new(),
        devices: HashMap::new(),
        metadata: None,
    }));

    let _core_listener = core
        .add_listener_local()
        .error({
            let mainloop = mainloop.clone();
            let evt_tx = evt_tx.clone();
            let waker = waker.clone();
            move |id, _seq, res, _msg| {
                if id == PW_ID_CORE
                    && (res == -libc::EPIPE || res == -libc::ECONNRESET || res == -libc::ESHUTDOWN)
                {
                    send_pw_event(&evt_tx, &waker, PwEvent::Disconnected);
                    mainloop.quit();
                }
            }
        })
        .register();

    let _registry_listener = registry
        .add_listener_local()
        .global({
            let registry = registry.clone();
            let state = Rc::clone(&state);
            let evt_tx = evt_tx.clone();
            let waker = waker.clone();
            move |global| {
                let Some(props) = global.props else {
                    return;
                };
                match global.type_ {
                    ObjectType::Node => {
                        let Some(kind) = classify_node(props) else {
                            return;
                        };
                        let Ok(node) = registry.bind::<Node, _>(global) else {
                            return;
                        };
                        let node_id = global.id;
                        let device_id = dict_u32(props, *pw::keys::DEVICE_ID, 0);
                        let card_profile_device = dict_i32(props, "card.profile.device", -1);

                        let listener = node
                            .add_listener_local()
                            .info({
                                let state = Rc::clone(&state);
                                let evt_tx = evt_tx.clone();
                                let waker = waker.clone();
                                move |info| {
                                    let mut st = state.borrow_mut();
                                    let Some(entry) = st.nodes.get_mut(&node_id) else {
                                        return;
                                    };
                                    let mut state_changed = false;
                                    if info.change_mask().contains(NodeChangeMask::STATE) {
                                        let next_corked =
                                            !matches!(info.state(), NodeState::Running);
                                        if next_corked != entry.corked {
                                            entry.corked = next_corked;
                                            state_changed = true;
                                        }
                                    }
                                    if (info.change_mask().contains(NodeChangeMask::PROPS)
                                        || state_changed)
                                        && let Some(p) = info.props()
                                    {
                                        let d = dict_u32(p, *pw::keys::DEVICE_ID, 0);
                                        if d != 0 {
                                            entry.device_id = d;
                                        }
                                        let cpd = dict_i32(p, "card.profile.device", -1);
                                        if cpd >= 0 {
                                            entry.card_profile_device = cpd;
                                        }
                                        let update =
                                            build_node_info(node_id, entry.kind, entry.corked, p);
                                        send_pw_event(&evt_tx, &waker, PwEvent::NodeInfo(update));

                                        let dev_id = entry.device_id;
                                        let card_dev = entry.card_profile_device;
                                        if dev_id != 0 && card_dev >= 0 {
                                            let route_props = st
                                                .devices
                                                .get(&dev_id)
                                                .and_then(|dev| dev.routes.get(&card_dev))
                                                .map(|r| {
                                                    (r.has_mute, r.muted, r.has_vol, r.max_vol)
                                                });
                                            if let Some((has_mute, muted, has_vol, max_vol)) =
                                                route_props
                                            {
                                                if let Some(n) = st.nodes.get_mut(&node_id) {
                                                    n.has_route = true;
                                                }
                                                if has_mute || has_vol {
                                                    send_pw_event(
                                                        &evt_tx,
                                                        &waker,
                                                        PwEvent::NodeProps {
                                                            id: node_id,
                                                            has_mute,
                                                            muted,
                                                            has_vol,
                                                            linear_volume: max_vol,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            })
                            .param({
                                let state = Rc::clone(&state);
                                let evt_tx = evt_tx.clone();
                                let waker = waker.clone();
                                move |_seq, param_id, _index, _next, param| {
                                    if param_id != ParamType::Props {
                                        return;
                                    }
                                    let Some(pod) = param else {
                                        return;
                                    };
                                    let mut st = state.borrow_mut();
                                    let Some(entry) = st.nodes.get_mut(&node_id) else {
                                        return;
                                    };
                                    // Hardware ALSA nodes report authoritative volume and mute on the device Route param.
                                    if entry.has_route {
                                        return;
                                    }
                                    let Ok((_, SpaValue::Object(obj))) =
                                        PodDeserializer::deserialize_from::<SpaValue>(
                                            pod.as_bytes(),
                                        )
                                    else {
                                        return;
                                    };
                                    let parsed = parse_props_object(&obj, &mut entry.channel_gains);
                                    if parsed.has_mute || parsed.has_vol {
                                        send_pw_event(
                                            &evt_tx,
                                            &waker,
                                            PwEvent::NodeProps {
                                                id: node_id,
                                                has_mute: parsed.has_mute,
                                                muted: parsed.muted,
                                                has_vol: parsed.has_vol,
                                                linear_volume: parsed.max_vol,
                                            },
                                        );
                                    }
                                }
                            })
                            .register();

                        let initial_info = build_node_info(node_id, kind, false, props);
                        send_pw_event(&evt_tx, &waker, PwEvent::NodeInfo(initial_info));

                        let mut has_route = false;
                        if device_id != 0 && card_profile_device >= 0 {
                            let st = state.borrow();
                            if let Some(route) = st
                                .devices
                                .get(&device_id)
                                .and_then(|d| d.routes.get(&card_profile_device))
                            {
                                has_route = true;
                                if route.has_mute || route.has_vol {
                                    send_pw_event(
                                        &evt_tx,
                                        &waker,
                                        PwEvent::NodeProps {
                                            id: node_id,
                                            has_mute: route.has_mute,
                                            muted: route.muted,
                                            has_vol: route.has_vol,
                                            linear_volume: route.max_vol,
                                        },
                                    );
                                }
                            }
                        }

                        node.subscribe_params(&[ParamType::Props]);
                        node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);

                        state.borrow_mut().nodes.insert(
                            node_id,
                            PwNodeEntry {
                                proxy: node,
                                _listener: listener,
                                kind,
                                corked: false,
                                channel_gains: Vec::new(),
                                device_id,
                                card_profile_device,
                                has_route,
                            },
                        );
                    }
                    ObjectType::Device => {
                        if props.get(*pw::keys::MEDIA_CLASS) != Some("Audio/Device") {
                            return;
                        }
                        let Ok(device) = registry.bind::<Device, _>(global) else {
                            return;
                        };
                        let dev_id = global.id;
                        let listener = device
                            .add_listener_local()
                            .param({
                                let state = Rc::clone(&state);
                                let evt_tx = evt_tx.clone();
                                let waker = waker.clone();
                                move |_seq, param_id, _index, _next, param| {
                                    if param_id != ParamType::Route {
                                        return;
                                    }
                                    let Some(pod) = param else {
                                        return;
                                    };
                                    let Ok((_, SpaValue::Object(obj))) =
                                        PodDeserializer::deserialize_from::<SpaValue>(
                                            pod.as_bytes(),
                                        )
                                    else {
                                        return;
                                    };
                                    let mut route_index = -1i32;
                                    let mut route_device = -1i32;
                                    let mut props_obj: Option<&Object> = None;

                                    for prop in &obj.properties {
                                        match prop.key {
                                            sys::SPA_PARAM_ROUTE_index => {
                                                if let SpaValue::Int(v) = prop.value {
                                                    route_index = v;
                                                }
                                            }
                                            sys::SPA_PARAM_ROUTE_device => {
                                                if let SpaValue::Int(v) = prop.value {
                                                    route_device = v;
                                                }
                                            }
                                            sys::SPA_PARAM_ROUTE_props => {
                                                if let SpaValue::Object(ref inner) = prop.value {
                                                    props_obj = Some(inner);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }

                                    let Some(props_obj) = props_obj else {
                                        return;
                                    };
                                    if route_index < 0 || route_device < 0 {
                                        return;
                                    }

                                    let mut st = state.borrow_mut();
                                    let route_state = {
                                        let Some(dev) = st.devices.get_mut(&dev_id) else {
                                            return;
                                        };
                                        let route =
                                            dev.routes.entry(route_device).or_insert_with(|| {
                                                PwRoute {
                                                    index: route_index,
                                                    device: route_device,
                                                    has_mute: false,
                                                    muted: false,
                                                    has_vol: false,
                                                    max_vol: 0.0,
                                                    channel_gains: Vec::new(),
                                                }
                                            });
                                        route.index = route_index;
                                        route.device = route_device;
                                        let parsed =
                                            parse_props_object(props_obj, &mut route.channel_gains);
                                        if parsed.has_mute {
                                            route.has_mute = true;
                                            route.muted = parsed.muted;
                                        }
                                        if parsed.has_vol {
                                            route.has_vol = true;
                                            route.max_vol = parsed.max_vol;
                                        }
                                        (route.has_mute, route.muted, route.has_vol, route.max_vol)
                                    };

                                    let (has_mute, muted, has_vol, max_vol) = route_state;
                                    let mut notified = false;
                                    for (&nid, node) in st.nodes.iter_mut() {
                                        if node.device_id == dev_id
                                            && node.card_profile_device == route_device
                                        {
                                            node.has_route = true;
                                            if has_mute || has_vol {
                                                if let Err(err) =
                                                    evt_tx.try_send(PwEvent::NodeProps {
                                                        id: nid,
                                                        has_mute,
                                                        muted,
                                                        has_vol,
                                                        linear_volume: max_vol,
                                                    })
                                                {
                                                    log::warn!(
                                                        "audio event channel full or closed: {err}"
                                                    );
                                                }
                                                notified = true;
                                            }
                                        }
                                    }
                                    if notified {
                                        waker.wake();
                                    }
                                }
                            })
                            .register();

                        device.subscribe_params(&[ParamType::Route]);
                        device.enum_params(0, Some(ParamType::Route), 0, u32::MAX);

                        state.borrow_mut().devices.insert(
                            dev_id,
                            PwDeviceEntry {
                                proxy: device,
                                _listener: listener,
                                routes: HashMap::new(),
                            },
                        );
                    }
                    ObjectType::Metadata => {
                        if props.get("metadata.name") != Some("default") {
                            return;
                        }
                        let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                            return;
                        };
                        let meta_id = global.id;
                        let listener = metadata
                            .add_listener_local()
                            .property({
                                let evt_tx = evt_tx.clone();
                                let waker = waker.clone();
                                move |subject, key, _type, value| {
                                    if subject != PW_ID_CORE {
                                        return 0;
                                    }
                                    let Some(key) = key else {
                                        return 0;
                                    };
                                    let is_sink = match key {
                                        "default.audio.sink" => true,
                                        "default.audio.source" => false,
                                        _ => return 0,
                                    };
                                    let name = match value {
                                        None => None,
                                        Some(raw) => {
                                            match serde_json::from_str::<serde_json::Value>(raw) {
                                                Ok(v) => v
                                                    .get("name")
                                                    .and_then(|n| n.as_str())
                                                    .map(|s| s.to_string()),
                                                Err(err) => {
                                                    log::warn!("default audio metadata: {err}");
                                                    return 0;
                                                }
                                            }
                                        }
                                    };
                                    send_pw_event(
                                        &evt_tx,
                                        &waker,
                                        PwEvent::DefaultNode { is_sink, name },
                                    );
                                    0
                                }
                            })
                            .register();

                        state.borrow_mut().metadata = Some(PwMetadataEntry {
                            id: meta_id,
                            _listener: listener,
                            proxy: metadata,
                        });
                    }
                    _ => {}
                }
            }
        })
        .global_remove({
            let state = Rc::clone(&state);
            let evt_tx = evt_tx.clone();
            let waker = waker.clone();
            move |id| {
                // Drop removed proxies outside the RefCell borrow to avoid re-entrant borrow panics.
                let (removed_node, removed_dev, removed_meta) = {
                    let mut st = state.borrow_mut();
                    let removed_node = st.nodes.remove(&id);
                    let removed_dev = st.devices.remove(&id);
                    if removed_dev.is_some() {
                        for node in st.nodes.values_mut() {
                            if node.device_id == id {
                                node.has_route = false;
                            }
                        }
                    }
                    let removed_meta = if st.metadata.as_ref().is_some_and(|m| m.id == id) {
                        st.metadata.take()
                    } else {
                        None
                    };
                    (removed_node, removed_dev, removed_meta)
                };
                drop(removed_node);
                drop(removed_dev);
                drop(removed_meta);
                send_pw_event(&evt_tx, &waker, PwEvent::GlobalRemove(id));
            }
        })
        .register();

    let _cmd_handle = cmd_rx.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        let state = Rc::clone(&state);
        move |cmd| match cmd {
            PwCmd::SetNodeMute { id, muted } => {
                let st = state.borrow();
                apply_set_mute(&st, id, muted);
            }
            PwCmd::SetNodeVolume { id, linear } => {
                let st = state.borrow();
                apply_set_volume(&st, id, linear);
            }
            PwCmd::SetDefault { is_sink, name } => {
                let st = state.borrow();
                if let Some(meta) = &st.metadata {
                    let json = serde_json::json!({ "name": name }).to_string();
                    let key = if is_sink {
                        "default.configured.audio.sink"
                    } else {
                        "default.configured.audio.source"
                    };
                    meta.proxy
                        .set_property(PW_ID_CORE, key, Some("Spa:String:JSON"), Some(&json));
                }
            }
            PwCmd::Shutdown => {
                mainloop.quit();
            }
        }
    });

    mainloop.run();
}

fn classify_node(props: &DictRef) -> Option<NodeKind> {
    let media_class = props.get(*pw::keys::MEDIA_CLASS)?;
    if props.get(*pw::keys::DEVICE_CLASS) == Some("monitor") {
        return None;
    }
    match media_class {
        "Audio/Sink" | "Audio/Duplex" => Some(NodeKind::Sink),
        "Audio/Source" | "Audio/Source/Virtual" => {
            if props
                .get(*pw::keys::NODE_NAME)
                .is_some_and(|name| name.ends_with(".monitor"))
            {
                return None;
            }
            Some(NodeKind::Source)
        }
        "Stream/Output/Audio" => Some(NodeKind::App),
        _ => None,
    }
}

fn build_node_info(id: u32, kind: NodeKind, corked: bool, props: &DictRef) -> NodeInfoUpdate {
    let app_icon = props
        .get(*pw::keys::APP_ICON_NAME)
        .or_else(|| props.get(*pw::keys::APP_PROCESS_BINARY))
        .map(str::to_string);
    NodeInfoUpdate {
        id,
        kind,
        corked,
        name: props.get(*pw::keys::NODE_NAME).map(str::to_string),
        nick: props.get(*pw::keys::NODE_NICK).map(str::to_string),
        description: props.get(*pw::keys::NODE_DESCRIPTION).map(str::to_string),
        app_name: props.get(*pw::keys::APP_NAME).map(str::to_string),
        app_icon,
        media_name: props.get(*pw::keys::MEDIA_NAME).map(str::to_string),
        form_factor: props.get(*pw::keys::DEVICE_FORM_FACTOR).map(str::to_string),
        bus: props.get(*pw::keys::DEVICE_BUS).map(str::to_string),
    }
}

fn dict_u32(props: &DictRef, key: &str, fallback: u32) -> u32 {
    props
        .get(key)
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(fallback)
}

fn dict_i32(props: &DictRef, key: &str, fallback: i32) -> i32 {
    props
        .get(key)
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(fallback)
}

struct ParsedProps {
    has_mute: bool,
    muted: bool,
    has_vol: bool,
    max_vol: f32,
}

fn parse_props_object(obj: &Object, channel_gains: &mut Vec<f32>) -> ParsedProps {
    let mut out = ParsedProps {
        has_mute: false,
        muted: false,
        has_vol: false,
        max_vol: 0.0,
    };

    for prop in &obj.properties {
        match prop.key {
            sys::SPA_PROP_mute => {
                if let SpaValue::Bool(m) = prop.value {
                    out.has_mute = true;
                    out.muted = m;
                }
            }
            sys::SPA_PROP_channelVolumes => {
                if let SpaValue::ValueArray(ValueArray::Float(ref vols)) = prop.value
                    && !vols.is_empty()
                    && vols.len() <= CHANNELS_MAX
                {
                    let mut peak = 0.0f32;
                    let mut valid = true;
                    for &v in vols {
                        if !v.is_finite() || v < 0.0 {
                            valid = false;
                            break;
                        }
                        if v > peak {
                            peak = v;
                        }
                    }
                    if valid {
                        // Keep the last nonzero balance so lowering to zero does not reset it.
                        if peak > 0.0 || vols.len() != channel_gains.len() {
                            channel_gains.clear();
                            for &v in vols {
                                channel_gains.push(if peak > 0.0 { v / peak } else { 1.0 });
                            }
                        }
                        out.has_vol = true;
                        out.max_vol = peak;
                    }
                }
            }
            sys::SPA_PROP_volume if !out.has_vol => {
                if let SpaValue::Float(v) = prop.value {
                    out.has_vol = true;
                    out.max_vol = v;
                }
            }
            _ => {}
        }
    }

    out
}

fn apply_set_mute(state: &PwState, node_id: u32, muted: bool) {
    apply_property(state, node_id, |_| Property {
        key: sys::SPA_PROP_mute,
        flags: PropertyFlags::empty(),
        value: SpaValue::Bool(muted),
    });
}

fn apply_set_volume(state: &PwState, node_id: u32, linear: f32) {
    if linear.is_finite() && linear >= 0.0 {
        apply_property(state, node_id, |gains| volume_property(gains, linear));
    }
}

fn apply_property(state: &PwState, node_id: u32, property: impl Fn(&[f32]) -> Property) {
    let Some(node) = state.nodes.get(&node_id) else {
        return;
    };
    let props = |gains: &[f32]| Object {
        type_: sys::SPA_TYPE_OBJECT_Props,
        id: sys::SPA_PARAM_Props,
        properties: vec![property(gains)],
    };

    if node.device_id != 0
        && node.card_profile_device >= 0
        && let Some(dev) = state.devices.get(&node.device_id)
        && let Some(route) = dev.routes.get(&node.card_profile_device)
        && let Some(bytes) = serialize_pod(&build_route_pod_value(
            route.index,
            route.device,
            props(&route.channel_gains),
        ))
        && let Some(pod) = Pod::from_bytes(&bytes)
    {
        dev.proxy.set_param(ParamType::Route, 0, pod);
        return;
    }

    if let Some(bytes) = serialize_pod(&SpaValue::Object(props(&node.channel_gains)))
        && let Some(pod) = Pod::from_bytes(&bytes)
    {
        node.proxy.set_param(ParamType::Props, 0, pod);
    }
}

fn volume_property(channel_gains: &[f32], linear: f32) -> Property {
    if channel_gains.is_empty() {
        Property {
            key: sys::SPA_PROP_volume,
            flags: PropertyFlags::empty(),
            value: SpaValue::Float(linear),
        }
    } else {
        let volumes: Vec<f32> = channel_gains.iter().map(|g| g * linear).collect();
        Property {
            key: sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: SpaValue::ValueArray(ValueArray::Float(volumes)),
        }
    }
}

fn build_route_pod_value(index: i32, device: i32, props_obj: Object) -> SpaValue {
    SpaValue::Object(Object {
        type_: sys::SPA_TYPE_OBJECT_ParamRoute,
        id: sys::SPA_PARAM_Route,
        properties: vec![
            Property {
                key: sys::SPA_PARAM_ROUTE_index,
                flags: PropertyFlags::empty(),
                value: SpaValue::Int(index),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_device,
                flags: PropertyFlags::empty(),
                value: SpaValue::Int(device),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_props,
                flags: PropertyFlags::empty(),
                value: SpaValue::Object(props_obj),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_save,
                flags: PropertyFlags::empty(),
                value: SpaValue::Bool(true),
            },
        ],
    })
}

fn serialize_pod(value: &SpaValue) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(256);
    PodSerializer::serialize(Cursor::new(&mut buf), value).ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_steps_respect_limit_without_snapping_amplified_sink() {
        assert_eq!(100, volume_target(98, 5, 100));
        assert_eq!(125, volume_target(125, 5, 100));
        assert_eq!(120, volume_target(125, -5, 100));
        assert_eq!(0, volume_target(3, -5, 100));
    }
}

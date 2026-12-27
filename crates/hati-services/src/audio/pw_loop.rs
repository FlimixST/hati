use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use crossbeam_channel::Sender;
use hati_core::Waker;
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
use spa::pod::{Pod, Property, Value as SpaValue};
use spa::utils::dict::DictRef;

use super::pod::{
    build_mute_property, build_props_object, build_route_pod_value, build_volume_property,
    default_metadata_json, default_metadata_key, deserialize_object, parse_default_metadata_name,
    parse_props_object, parse_route_object, serialize_pod,
};
use super::{AudioDevice, AudioNodeKind};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
pub(crate) const CONNECT_BACKOFF: Duration = Duration::from_secs(5);
pub(crate) const EVT_CHANNEL_CAP: usize = 512;

static PW_INIT: Once = Once::new();

pub(crate) fn init_pipewire() {
    PW_INIT.call_once(|| {
        pw::init();
    });
}

#[derive(Clone, Debug)]
pub(crate) struct NodeInfoUpdate {
    pub id: u32,
    pub kind: AudioNodeKind,
    pub corked: bool,
    pub name: Option<String>,
    pub nick: Option<String>,
    pub description: Option<String>,
    pub app_name: Option<String>,
    pub icon: Option<String>,
    pub media_name: Option<String>,
    pub form_factor: Option<String>,
    pub bus: Option<String>,
}

pub(crate) enum PwCmd {
    SetNodeVolume { id: u32, linear: f32 },
    SetNodeMute { id: u32, muted: bool },
    SetDefault { is_sink: bool, name: String },
    Shutdown,
}

pub(crate) enum PwEvent {
    Disconnected,
    NodeInfo(NodeInfoUpdate),
    DeviceInfo(AudioDevice),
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
    kind: AudioNodeKind,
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

pub(crate) fn run_pw_thread(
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
            let _ = ready_tx.send(Err(format!("PipeWire unavailable: {err}")));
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
                        bind_node(&registry, global, props, &state, &evt_tx, &waker);
                    }
                    ObjectType::Device => {
                        bind_device(&registry, global, props, &state, &evt_tx, &waker);
                    }
                    ObjectType::Metadata => {
                        bind_metadata(&registry, global, props, &state, &evt_tx, &waker);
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
                // Drop removed proxies outside the RefCell borrow to avoid re-entrant panics.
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
                    let json = default_metadata_json(&name);
                    let key = default_metadata_key(is_sink);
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

fn bind_node(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    props: &DictRef,
    state: &Rc<RefCell<PwState>>,
    evt_tx: &Sender<PwEvent>,
    waker: &Waker,
) {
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
            let state = Rc::clone(state);
            let evt_tx = evt_tx.clone();
            let waker = waker.clone();
            move |info| {
                let mut st = state.borrow_mut();
                let Some(entry) = st.nodes.get_mut(&node_id) else {
                    return;
                };
                let mut state_changed = false;
                if info.change_mask().contains(NodeChangeMask::STATE) {
                    let next_corked = !matches!(info.state(), NodeState::Running);
                    if next_corked != entry.corked {
                        entry.corked = next_corked;
                        state_changed = true;
                    }
                }
                if (info.change_mask().contains(NodeChangeMask::PROPS) || state_changed)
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
                    let update = build_node_info(node_id, entry.kind, entry.corked, p);
                    send_pw_event(&evt_tx, &waker, PwEvent::NodeInfo(update));

                    let dev_id = entry.device_id;
                    let card_dev = entry.card_profile_device;
                    if dev_id != 0 && card_dev >= 0 {
                        let route_props = st
                            .devices
                            .get(&dev_id)
                            .and_then(|dev| dev.routes.get(&card_dev))
                            .map(|r| (r.has_mute, r.muted, r.has_vol, r.max_vol));
                        if let Some((has_mute, muted, has_vol, max_vol)) = route_props {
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
            let state = Rc::clone(state);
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
                let Some(obj) = deserialize_object(pod) else {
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
    send_pw_event(evt_tx, waker, PwEvent::NodeInfo(initial_info));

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
                    evt_tx,
                    waker,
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
            _listener: listener,
            proxy: node,
            kind,
            corked: false,
            channel_gains: Vec::new(),
            device_id,
            card_profile_device,
            has_route,
        },
    );
}

fn bind_device(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    props: &DictRef,
    state: &Rc<RefCell<PwState>>,
    evt_tx: &Sender<PwEvent>,
    waker: &Waker,
) {
    if props.get(*pw::keys::MEDIA_CLASS) != Some("Audio/Device") {
        return;
    }
    let Ok(device) = registry.bind::<Device, _>(global) else {
        return;
    };
    let dev_id = global.id;
    send_pw_event(
        evt_tx,
        waker,
        PwEvent::DeviceInfo(AudioDevice {
            id: dev_id,
            name: props
                .get(*pw::keys::DEVICE_NAME)
                .unwrap_or_default()
                .to_string(),
            nick: props
                .get(*pw::keys::DEVICE_NICK)
                .unwrap_or_default()
                .to_string(),
            description: props
                .get(*pw::keys::DEVICE_DESCRIPTION)
                .unwrap_or_default()
                .to_string(),
            form_factor: props
                .get(*pw::keys::DEVICE_FORM_FACTOR)
                .unwrap_or_default()
                .to_string(),
            bus: props
                .get(*pw::keys::DEVICE_BUS)
                .unwrap_or_default()
                .to_string(),
        }),
    );

    let listener = device
        .add_listener_local()
        .param({
            let state = Rc::clone(state);
            let evt_tx = evt_tx.clone();
            let waker = waker.clone();
            move |_seq, param_id, _index, _next, param| {
                if param_id != ParamType::Route {
                    return;
                }
                let Some(pod) = param else {
                    return;
                };
                let Some(obj) = deserialize_object(pod) else {
                    return;
                };
                let Some(parsed_route) = parse_route_object(&obj) else {
                    return;
                };

                let mut st = state.borrow_mut();
                let route_state = {
                    let Some(dev) = st.devices.get_mut(&dev_id) else {
                        return;
                    };
                    let route = dev
                        .routes
                        .entry(parsed_route.device)
                        .or_insert_with(|| PwRoute {
                            index: parsed_route.index,
                            device: parsed_route.device,
                            has_mute: false,
                            muted: false,
                            has_vol: false,
                            max_vol: 0.0,
                            channel_gains: Vec::new(),
                        });
                    route.index = parsed_route.index;
                    route.device = parsed_route.device;
                    let parsed = parse_props_object(&parsed_route.props, &mut route.channel_gains);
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
                    if node.device_id == dev_id && node.card_profile_device == parsed_route.device {
                        node.has_route = true;
                        if has_mute || has_vol {
                            if let Err(err) = evt_tx.try_send(PwEvent::NodeProps {
                                id: nid,
                                has_mute,
                                muted,
                                has_vol,
                                linear_volume: max_vol,
                            }) {
                                log::warn!("audio event channel full or closed: {err}");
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
            _listener: listener,
            proxy: device,
            routes: HashMap::new(),
        },
    );
}

fn bind_metadata(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&DictRef>,
    props: &DictRef,
    state: &Rc<RefCell<PwState>>,
    evt_tx: &Sender<PwEvent>,
    waker: &Waker,
) {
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
                let Some(name) = parse_default_metadata_name(value) else {
                    log::warn!("default audio metadata invalid json");
                    return 0;
                };
                send_pw_event(&evt_tx, &waker, PwEvent::DefaultNode { is_sink, name });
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

fn classify_node(props: &DictRef) -> Option<AudioNodeKind> {
    let media_class = props.get(*pw::keys::MEDIA_CLASS)?;
    if props.get(*pw::keys::DEVICE_CLASS) == Some("monitor") {
        return None;
    }
    match media_class {
        "Audio/Sink" | "Audio/Duplex" => Some(AudioNodeKind::Sink),
        "Audio/Source" | "Audio/Source/Virtual" => {
            if props
                .get(*pw::keys::NODE_NAME)
                .is_some_and(|name| name.ends_with(".monitor"))
            {
                return None;
            }
            Some(AudioNodeKind::Source)
        }
        "Stream/Output/Audio" => Some(AudioNodeKind::App),
        _ => None,
    }
}

fn build_node_info(id: u32, kind: AudioNodeKind, corked: bool, props: &DictRef) -> NodeInfoUpdate {
    let icon = props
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
        icon,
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

fn apply_set_mute(state: &PwState, node_id: u32, muted: bool) {
    apply_property(state, node_id, |_| build_mute_property(muted));
}

fn apply_set_volume(state: &PwState, node_id: u32, linear: f32) {
    if linear.is_finite() && linear >= 0.0 {
        apply_property(state, node_id, |gains| build_volume_property(gains, linear));
    }
}

fn apply_property(state: &PwState, node_id: u32, property: impl Fn(&[f32]) -> Property) {
    let Some(node) = state.nodes.get(&node_id) else {
        return;
    };

    if node.device_id != 0
        && node.card_profile_device >= 0
        && let Some(dev) = state.devices.get(&node.device_id)
        && let Some(route) = dev.routes.get(&node.card_profile_device)
        && let Some(bytes) = serialize_pod(&build_route_pod_value(
            route.index,
            route.device,
            build_props_object(property(&route.channel_gains)),
        ))
        && let Some(pod) = Pod::from_bytes(&bytes)
    {
        dev.proxy.set_param(ParamType::Route, 0, pod);
        return;
    }

    if let Some(bytes) = serialize_pod(&SpaValue::Object(build_props_object(property(
        &node.channel_gains,
    )))) && let Some(pod) = Pod::from_bytes(&bytes)
    {
        node.proxy.set_param(ParamType::Props, 0, pod);
    }
}

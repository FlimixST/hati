pub mod monitor;
pub mod pod;
mod pw_loop;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};
use hati_core::Waker;
use pipewire::channel as pw_channel;
use thiserror::Error;

pub use monitor::{AudioMonitor, MonitorConfig, MonitorSource, SpectrumFrame};
pub use pod::VOLUME_MAX;

use pod::{linear_to_percent, percent_to_linear};
use pw_loop::{
    CONNECT_BACKOFF, CONNECT_TIMEOUT, EVT_CHANNEL_CAP, NodeInfoUpdate, PwCmd, PwEvent,
    run_pw_thread,
};

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("PipeWire connect backoff active")]
    ConnectBackoff,
    #[error("PipeWire connect timed out")]
    ConnectTimeout,
    #[error("PipeWire not connected")]
    NotConnected,
    #[error("audio node not found: {0}")]
    NodeNotFound(u32),
    #[error("invalid node name")]
    InvalidName,
    #[error("PipeWire error: {0}")]
    PipeWire(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioNodeKind {
    Sink,
    Source,
    App,
}

impl AudioNodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sink => "sink",
            Self::Source => "source",
            Self::App => "app",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioNode {
    pub id: u32,
    pub kind: AudioNodeKind,
    pub name: String,
    pub nick: String,
    pub description: String,
    pub app_name: String,
    pub icon: String,
    pub media_name: String,
    pub form_factor: String,
    pub bus: String,
    pub volume: Option<u16>,
    pub muted: bool,
    pub corked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: u32,
    pub name: String,
    pub nick: String,
    pub description: String,
    pub form_factor: String,
    pub bus: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MixerSnapshot {
    pub loaded: bool,
    pub default_sink: String,
    pub default_source: String,
    pub nodes: Vec<AudioNode>,
    pub devices: Vec<AudioDevice>,
}

#[derive(Clone, Debug)]
pub enum AudioEvent {
    MixerChanged(MixerSnapshot),
    Disconnected,
}

/// PipeWire audio mixer managing sinks, sources, app streams, devices, and defaults.
pub struct AudioMixer {
    waker: Waker,
    connected: bool,
    last_connect_attempt: Option<Instant>,
    cmd_tx: Option<pw_channel::Sender<PwCmd>>,
    evt_rx: Option<Receiver<PwEvent>>,
    thread: Option<JoinHandle<()>>,
    nodes: Vec<AudioNode>,
    devices: Vec<AudioDevice>,
    default_sink: String,
    default_source: String,
    dirty: bool,
}

impl AudioMixer {
    pub fn new(waker: Waker) -> Self {
        Self {
            waker,
            connected: false,
            last_connect_attempt: None,
            cmd_tx: None,
            evt_rx: None,
            thread: None,
            nodes: Vec::new(),
            devices: Vec::new(),
            default_sink: String::new(),
            default_source: String::new(),
            dirty: false,
        }
    }

    pub fn connect(&mut self) -> Result<(), AudioError> {
        if self.connected || self.thread.is_some() {
            return Ok(());
        }
        if self
            .last_connect_attempt
            .is_some_and(|t| t.elapsed() < CONNECT_BACKOFF)
        {
            return Err(AudioError::ConnectBackoff);
        }
        self.last_connect_attempt = Some(Instant::now());

        let (cmd_tx, cmd_rx) = pw_channel::channel::<PwCmd>();
        let (evt_tx, evt_rx) = bounded::<PwEvent>(EVT_CHANNEL_CAP);
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_c = Arc::clone(&cancelled);
        let waker = self.waker.clone();

        let handle = thread::Builder::new()
            .name("hati-pw".to_string())
            .spawn(move || {
                run_pw_thread(cmd_rx, evt_tx, waker, ready_tx, cancelled_c);
            })
            .map_err(|e| AudioError::PipeWire(e.to_string()))?;

        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => {
                self.last_connect_attempt = None;
                self.connected = true;
                self.cmd_tx = Some(cmd_tx);
                self.evt_rx = Some(evt_rx);
                self.thread = Some(handle);
                self.dirty = true;
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(AudioError::PipeWire(err))
            }
            Err(RecvTimeoutError::Timeout) => {
                cancelled.store(true, Ordering::Release);
                let _ = cmd_tx.send(PwCmd::Shutdown);
                Err(AudioError::ConnectTimeout)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err(AudioError::PipeWire(
                    "PipeWire exited during startup".to_string(),
                ))
            }
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(PwCmd::Shutdown);
        }
        self.evt_rx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.connected = false;
        self.nodes.clear();
        self.devices.clear();
        self.default_sink.clear();
        self.default_source.clear();
        self.dirty = true;
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn snapshot(&self) -> MixerSnapshot {
        MixerSnapshot {
            loaded: self.connected,
            default_sink: self.default_sink.clone(),
            default_source: self.default_source.clone(),
            nodes: self.nodes.clone(),
            devices: self.devices.clone(),
        }
    }

    pub fn drain_events(&mut self, out: &mut Vec<AudioEvent>) {
        let mut raw = Vec::new();
        if let Some(rx) = &self.evt_rx {
            while let Ok(ev) = rx.try_recv() {
                raw.push(ev);
            }
        }

        let mut disconnected = false;
        for ev in raw {
            match ev {
                PwEvent::Disconnected => {
                    self.disconnect();
                    disconnected = true;
                    break;
                }
                PwEvent::NodeInfo(info) => self.apply_node_info(info),
                PwEvent::DeviceInfo(dev) => self.apply_device_info(dev),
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
                        if has_vol && let Some(pct) = linear_to_percent(linear_volume) {
                            node.volume = Some(pct);
                        }
                        self.dirty = true;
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
                        self.dirty = true;
                    }
                }
                PwEvent::GlobalRemove(id) => {
                    if let Some(idx) = self.nodes.iter().position(|n| n.id == id) {
                        self.nodes.remove(idx);
                        self.dirty = true;
                    }
                    if let Some(idx) = self.devices.iter().position(|d| d.id == id) {
                        self.devices.remove(idx);
                        self.dirty = true;
                    }
                }
            }
        }

        if disconnected {
            self.dirty = false;
            out.push(AudioEvent::Disconnected);
        } else if self.dirty {
            self.dirty = false;
            out.push(AudioEvent::MixerChanged(self.snapshot()));
        }
    }

    pub fn set_node_volume(&mut self, id: u32, percent: u16) -> Result<(), AudioError> {
        let Some(tx) = &self.cmd_tx else {
            return Err(AudioError::NotConnected);
        };
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return Err(AudioError::NodeNotFound(id));
        };
        let clamped = percent.min(VOLUME_MAX);
        let linear = percent_to_linear(clamped);
        tx.send(PwCmd::SetNodeVolume { id, linear })
            .map_err(|_| AudioError::NotConnected)?;
        node.volume = Some(clamped);
        self.dirty = true;
        self.waker.wake();
        Ok(())
    }

    pub fn set_node_mute(&mut self, id: u32, muted: bool) -> Result<(), AudioError> {
        let Some(tx) = &self.cmd_tx else {
            return Err(AudioError::NotConnected);
        };
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return Err(AudioError::NodeNotFound(id));
        };
        tx.send(PwCmd::SetNodeMute { id, muted })
            .map_err(|_| AudioError::NotConnected)?;
        node.muted = muted;
        self.dirty = true;
        self.waker.wake();
        Ok(())
    }

    pub fn set_default(&mut self, is_sink: bool, name: &str) -> Result<(), AudioError> {
        let Some(tx) = &self.cmd_tx else {
            return Err(AudioError::NotConnected);
        };
        if name.is_empty() || name.contains('\0') {
            return Err(AudioError::InvalidName);
        }
        tx.send(PwCmd::SetDefault {
            is_sink,
            name: name.to_string(),
        })
        .map_err(|_| AudioError::NotConnected)?;
        if is_sink {
            self.default_sink = name.to_string();
        } else {
            self.default_source = name.to_string();
        }
        self.dirty = true;
        self.waker.wake();
        Ok(())
    }

    pub fn shutdown(&mut self) {
        self.disconnect();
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
            if let Some(v) = info.icon {
                node.icon = v;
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
            self.dirty = true;
            return;
        }

        self.nodes.push(AudioNode {
            id: info.id,
            kind: info.kind,
            name: info.name.unwrap_or_default(),
            nick: info.nick.unwrap_or_default(),
            description: info.description.unwrap_or_default(),
            app_name: info.app_name.unwrap_or_default(),
            icon: info.icon.unwrap_or_default(),
            media_name: info.media_name.unwrap_or_default(),
            form_factor: info.form_factor.unwrap_or_default(),
            bus: info.bus.unwrap_or_default(),
            volume: None,
            muted: false,
            corked: info.corked,
        });
        self.dirty = true;
    }

    fn apply_device_info(&mut self, dev: AudioDevice) {
        if let Some(existing) = self.devices.iter_mut().find(|d| d.id == dev.id) {
            *existing = dev;
        } else {
            self.devices.push(dev);
        }
        self.dirty = true;
    }
}

impl Drop for AudioMixer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

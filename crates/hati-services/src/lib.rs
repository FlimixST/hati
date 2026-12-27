//! Linux desktop services: D-Bus, PipeWire audio mixer and monitor,
//! child processes, Unix IPC, filesystem, and HTTP networking.

pub mod audio;
pub mod dbus;
pub mod fs;
pub mod ipc;
pub mod net;
pub mod process;

pub use audio::{
    AudioDevice, AudioError, AudioEvent, AudioMixer, AudioMonitor, AudioNode, AudioNodeKind,
    MixerSnapshot, MonitorConfig, MonitorSource, SpectrumFrame, VOLUME_MAX,
};
pub use dbus::{
    BusKind, DbusError, DbusEvent, DbusOwnedNamesBackup, DbusService, DbusValue, ExportMeta,
    ExportMethodMeta, ExportPropMeta, MAX_VARIANT_DEPTH, ReplyId, SignalFilterSpec,
};
pub use fs::{FsError, FsKind, FsSpace, FsStat, FsWatchEvent, FsWatcher, WatchId};
pub use ipc::{IpcConnId, IpcError, IpcEvent, IpcManager, IpcServerId};
pub use net::{
    HttpClient, HttpError, HttpEvent, HttpMethod, HttpRequest, HttpRequestId, HttpResponse,
};
pub use process::{
    ExitStatus, ProcessError, ProcessEvent, ProcessId, ProcessManager, SpawnOptions,
};

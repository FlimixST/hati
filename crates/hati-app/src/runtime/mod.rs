//! Luau VM host, module resolver, timer registry, and shared runtime state.

pub mod builtins;
pub mod platform;
pub mod scene;
pub mod services;
pub mod ui_bridge;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hati_core::{Reactor, ReactorOptions, TimerToken, WindowId};
use hati_gfx::{Compositor, SceneId, SceneManager, UiAssets};
use hati_services::{
    AudioMixer, AudioMonitor, BusKind, DbusService, FsWatcher, HttpClient, HttpRequestId,
    IpcConnId, IpcManager, IpcServerId, ProcessId, ProcessManager, WatchId,
};
use hati_ui::{LayoutEngine, UiTree, UiWindowState};
use hati_wayland::{WaylandConnection, WindowOptions};
use mani::shader::ShaderId;
use mlua::{Lua, RegistryKey, Value};
use thiserror::Error;

const REQUIRE_DEPTH_MAX: usize = 64;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("luau error: {0}")]
    Lua(#[from] mlua::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid script path: {0}")]
    InvalidPath(String),
}

/// Per-node Luau event callback handles stored in the active VM's registry.
#[derive(Default)]
pub struct NodeCallbacks {
    pub on_click: Option<RegistryKey>,
    pub on_right_click: Option<RegistryKey>,
    pub on_middle_click: Option<RegistryKey>,
    pub on_press: Option<RegistryKey>,
    pub on_release: Option<RegistryKey>,
    pub on_hover: Option<RegistryKey>,
    pub on_drag: Option<RegistryKey>,
    pub on_scroll: Option<RegistryKey>,
    pub on_key: Option<RegistryKey>,
    pub on_change: Option<RegistryKey>,
    pub on_submit: Option<RegistryKey>,
    pub on_escape: Option<RegistryKey>,
}

/// Process stream and exit callbacks owned by a VM.
#[derive(Default)]
pub struct ProcessCallbacks {
    pub on_stdout: Option<RegistryKey>,
    pub on_stderr: Option<RegistryKey>,
    pub on_exit: Option<RegistryKey>,
    pub on_exec_done: Option<RegistryKey>,
}

/// Exported D-Bus object handler callbacks owned by a VM.
#[derive(Default)]
pub struct DbusExportCallbacks {
    pub methods: HashMap<String, RegistryKey>,
    pub prop_getters: HashMap<String, (String, RegistryKey)>,
    pub prop_setters: HashMap<String, RegistryKey>,
}

/// Registered script timer backed by the reactor's timerfd heap.
pub struct TimerEntry {
    pub token: TimerToken,
    pub callback: RegistryKey,
    pub repeating: bool,
}

/// Retained per-window UI and rendering state owned by [`HostState`].
pub struct AppWindow {
    pub id: WindowId,
    pub parent_id: Option<WindowId>,
    pub options: WindowOptions,
    pub scene: Option<SceneId>,
    pub tree: UiTree,
    pub ui_state: UiWindowState,
    pub dirty: bool,
    pub animating: bool,
    pub render_retry: u32,
    pub next_retry_at: Option<Instant>,
    pub is_error_banner: bool,
}

impl AppWindow {
    pub fn new(id: WindowId, parent_id: Option<WindowId>, options: WindowOptions) -> Self {
        Self {
            id,
            parent_id,
            options,
            scene: None,
            tree: UiTree::new(),
            ui_state: UiWindowState::new(),
            dirty: true,
            animating: false,
            render_retry: 0,
            next_retry_at: None,
            is_error_banner: false,
        }
    }
}

/// Long-lived platform, GPU, and system service state preserved across hot reloads.
pub struct HostState {
    pub reactor: Reactor,
    pub wayland: Option<WaylandConnection>,
    pub compositor: Compositor,
    pub assets: UiAssets,
    pub scenes: Option<SceneManager>,
    pub layout: LayoutEngine,
    pub dbus: DbusService,
    pub audio_mixer: AudioMixer,
    pub audio_monitor: AudioMonitor,
    pub processes: ProcessManager,
    pub ipc: IpcManager,
    pub fs_watcher: FsWatcher,
    pub http: HttpClient,
    pub ui_shaders: HashMap<String, ShaderId>,
    pub windows: HashMap<WindowId, AppWindow>,
    pub start_instant: Instant,
    pub frame_requested: bool,
    pub needs_redraw: bool,
}

impl HostState {
    /// Creates a headless host without connecting to Wayland (used by `hati check` and tests).
    pub fn new_headless() -> std::io::Result<Self> {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })?;
        Ok(Self::from_parts(reactor, None))
    }

    /// Creates a Wayland-backed host with signal handling enabled on the reactor.
    pub fn new_wayland() -> Result<Self, hati_wayland::WaylandError> {
        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: true,
        })?;
        let wayland = WaylandConnection::connect(&mut reactor)?;
        Ok(Self::from_parts(reactor, Some(wayland)))
    }

    fn from_parts(reactor: Reactor, wayland: Option<WaylandConnection>) -> Self {
        let waker = reactor.waker();
        Self {
            reactor,
            wayland,
            compositor: Compositor::new(),
            assets: UiAssets::new(waker.clone()),
            scenes: None,
            layout: LayoutEngine::new(),
            dbus: DbusService::new(waker.clone()),
            audio_mixer: AudioMixer::new(waker.clone()),
            audio_monitor: AudioMonitor::new(),
            processes: ProcessManager::new(),
            ipc: IpcManager::new(),
            fs_watcher: FsWatcher::new(),
            http: HttpClient::new(waker),
            ui_shaders: HashMap::new(),
            windows: HashMap::new(),
            start_instant: Instant::now(),
            frame_requested: false,
            needs_redraw: false,
        }
    }

    /// Lazily initializes `SceneManager` on first 3D scene usage.
    pub fn ensure_scenes(&mut self) -> Result<&mut SceneManager, String> {
        if self.scenes.is_none() {
            let waker = self.reactor.waker();
            let (ctx, shaders) = self
                .compositor
                .ensure_context_and_shaders()
                .map_err(|e| e.to_string())?;
            let mgr = SceneManager::new(ctx, shaders, waker).map_err(|e| e.to_string())?;
            self.scenes = Some(mgr);
        }
        self.scenes
            .as_mut()
            .ok_or_else(|| "scene manager unavailable".to_string())
    }

    pub fn elapsed_sec(&self) -> f64 {
        self.start_instant.elapsed().as_secs_f64()
    }

    pub fn elapsed_ms(&self) -> f64 {
        self.start_instant.elapsed().as_secs_f64() * 1000.0
    }
}

pub type SharedHost = Rc<RefCell<HostState>>;

/// Per-VM callback tables and owned resource IDs dropped cleanly on hot-reload rollback or swap.
pub struct VmState {
    pub base_dir: PathBuf,
    pub owned_windows: Vec<WindowId>,
    pub owned_scenes: Vec<SceneId>,
    pub window_renders: HashMap<WindowId, RegistryKey>,
    pub window_resizes: HashMap<WindowId, RegistryKey>,
    pub window_callbacks: HashMap<WindowId, HashMap<u32, NodeCallbacks>>,
    pub window_canvases: HashMap<WindowId, HashMap<u32, RegistryKey>>,
    pub timers: HashMap<u32, TimerEntry>,
    pub timer_by_token: HashMap<TimerToken, u32>,
    pub next_timer_id: u32,
    pub fs_watches: HashMap<WatchId, RegistryKey>,
    pub http_callbacks: HashMap<HttpRequestId, RegistryKey>,
    pub process_callbacks: HashMap<ProcessId, ProcessCallbacks>,
    pub ipc_servers: HashMap<IpcServerId, RegistryKey>,
    pub ipc_conns: HashMap<IpcConnId, RegistryKey>,
    pub dbus_calls: HashMap<(BusKind, u64), RegistryKey>,
    pub dbus_signals: HashMap<(BusKind, u32), RegistryKey>,
    pub dbus_exports: HashMap<(BusKind, u32), DbusExportCallbacks>,
    pub audio_mixer_watchers: Vec<RegistryKey>,
    pub audio_monitor_cb: Option<RegistryKey>,
    pub wm_watchers: Vec<RegistryKey>,
    pub hotkey_callbacks: HashMap<u32, RegistryKey>,
    pub scene_model_callbacks: HashMap<u64, (SceneId, RegistryKey)>,
    pub module_cache: HashMap<String, RegistryKey>,
    pub require_stack: HashSet<String>,
    pub require_parent_stack: Vec<String>,
}

impl VmState {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            owned_windows: Vec::new(),
            owned_scenes: Vec::new(),
            window_renders: HashMap::new(),
            window_resizes: HashMap::new(),
            window_callbacks: HashMap::new(),
            window_canvases: HashMap::new(),
            timers: HashMap::new(),
            timer_by_token: HashMap::new(),
            next_timer_id: 1,
            fs_watches: HashMap::new(),
            http_callbacks: HashMap::new(),
            process_callbacks: HashMap::new(),
            ipc_servers: HashMap::new(),
            ipc_conns: HashMap::new(),
            dbus_calls: HashMap::new(),
            dbus_signals: HashMap::new(),
            dbus_exports: HashMap::new(),
            audio_mixer_watchers: Vec::new(),
            audio_monitor_cb: None,
            wm_watchers: Vec::new(),
            hotkey_callbacks: HashMap::new(),
            scene_model_callbacks: HashMap::new(),
            module_cache: HashMap::new(),
            require_stack: HashSet::new(),
            require_parent_stack: Vec::new(),
        }
    }

    pub fn alloc_timer_id(&mut self) -> u32 {
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.wrapping_add(1).max(1);
        id
    }
}

pub type SharedVm = Rc<RefCell<VmState>>;

/// Isolated Luau script runtime bound to a [`SharedHost`].
pub struct Runtime {
    pub lua: Lua,
    pub host: SharedHost,
    pub vm: SharedVm,
}

impl Runtime {
    /// Creates a new Luau runtime bound to `host` with `base_dir` for relative `require` calls.
    pub fn new(host: SharedHost, base_dir: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        let base_dir = base_dir.into();
        let lua = Lua::new();
        let vm = Rc::new(RefCell::new(VmState::new(base_dir)));

        install_require(&lua, Rc::clone(&host), Rc::clone(&vm))?;
        Ok(Self { lua, host, vm })
    }

    /// Creates a standalone headless runtime with its own [`HostState`].
    pub fn new_headless(base_dir: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        let host = Rc::new(RefCell::new(HostState::new_headless()?));
        Self::new(host, base_dir)
    }

    /// Pre-compiles a Luau file without executing it or mutating live Wayland state.
    pub fn compile_file(&self, path: impl AsRef<Path>) -> Result<Vec<u8>, RuntimeError> {
        let path_ref = path.as_ref();
        let source = fs::read_to_string(path_ref)?;
        let chunk_name = format!("@{}", path_ref.display());
        let func = self
            .lua
            .load(&source)
            .set_name(&chunk_name)
            .into_function()?;
        let _ = func;
        Ok(source.into_bytes())
    }

    /// Compiles and executes a Luau file in this VM.
    pub fn exec_file(&self, path: impl AsRef<Path>) -> Result<(), RuntimeError> {
        let path_ref = path.as_ref();
        let source = fs::read_to_string(path_ref)?;
        let chunk_name = format!("@{}", path_ref.display());
        self.lua.load(&source).set_name(&chunk_name).exec()?;
        Ok(())
    }

    /// Compiles and executes an in-memory Luau buffer.
    pub fn load_and_run_buffer(
        &self,
        source: &str,
        chunk_name: &str,
    ) -> Result<Value, RuntimeError> {
        let val = self.lua.load(source).set_name(chunk_name).eval()?;
        Ok(val)
    }

    /// Fires Luau callbacks for all expired reactor timer tokens belonging to this VM.
    pub fn drain_timers(&self, fired_tokens: &[TimerToken]) {
        for &token in fired_tokens {
            let callback_opt = {
                let mut vm = self.vm.borrow_mut();
                let Some(&timer_id) = vm.timer_by_token.get(&token) else {
                    continue;
                };
                let repeating = vm.timers.get(&timer_id).is_some_and(|e| e.repeating);
                if repeating {
                    vm.timers
                        .get(&timer_id)
                        .and_then(|e| self.lua.registry_value::<mlua::Function>(&e.callback).ok())
                } else {
                    vm.timer_by_token.remove(&token);
                    vm.timers
                        .remove(&timer_id)
                        .and_then(|e| self.lua.registry_value::<mlua::Function>(&e.callback).ok())
                }
            };

            if let Some(func) = callback_opt
                && let Err(err) = func.call::<()>(())
            {
                log::error!("timer callback error: {err}");
            }
        }
    }

    /// Cancels all reactor timers, watches, child processes, windows, and scenes owned by this VM.
    pub fn release_host_resources(&self) {
        let (timer_tokens, watch_ids, process_ids, window_ids, scene_ids) = {
            let mut vm = self.vm.borrow_mut();
            let timer_tokens: Vec<TimerToken> = vm.timer_by_token.keys().copied().collect();
            vm.timer_by_token.clear();
            vm.timers.clear();
            let watch_ids: Vec<WatchId> = vm.fs_watches.keys().copied().collect();
            vm.fs_watches.clear();
            let process_ids: Vec<ProcessId> = vm.process_callbacks.keys().copied().collect();
            vm.process_callbacks.clear();
            let window_ids = std::mem::take(&mut vm.owned_windows);
            let scene_ids = std::mem::take(&mut vm.owned_scenes);
            (timer_tokens, watch_ids, process_ids, window_ids, scene_ids)
        };

        let mut host = self.host.borrow_mut();
        for token in timer_tokens {
            host.reactor.cancel_timer(token);
        }
        for wid in watch_ids {
            host.fs_watcher.remove_watch(wid);
        }
        for pid in process_ids {
            let _ = host.processes.kill(pid, 15);
        }
        destroy_window_batch(&mut host, &window_ids);
        if let Some(scenes) = host.scenes.as_mut() {
            for sid in scene_ids {
                scenes.destroy_scene(sid);
            }
        }
    }

    /// Reclaims dropped `RegistryKey` slots in the Luau VM.
    pub fn expire_registry_values(&self) {
        self.lua.expire_registry_values();
    }
}

/// Destroys a set of windows in Wayland/GPU-safe order: popups first, GPU surfaces before wl_surface.
pub fn destroy_window_batch(host: &mut HostState, window_ids: &[WindowId]) {
    if window_ids.is_empty() {
        return;
    }
    let mut popups = Vec::new();
    let mut parents = Vec::new();
    for &id in window_ids {
        let is_popup = host.windows.get(&id).is_some_and(|w| {
            w.parent_id.is_some() || w.options.kind == hati_wayland::WindowKind::Popup
        });
        if is_popup {
            popups.push(id);
        } else {
            parents.push(id);
        }
    }

    for id in popups.into_iter().chain(parents) {
        host.compositor.destroy_surface(id);
        if let Some(wl) = host.wayland.as_mut() {
            wl.destroy_window(id);
        }
        host.windows.remove(&id);
    }
}

fn install_require(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<(), mlua::Error> {
    let require_fn =
        lua.create_function(move |lua, spec: String| resolve_require(lua, &host, &vm, &spec))?;
    lua.globals().set("require", require_fn)?;
    Ok(())
}

fn resolve_require(
    lua: &Lua,
    host: &SharedHost,
    vm: &SharedVm,
    spec: &str,
) -> Result<Value, mlua::Error> {
    let canonical = canonicalize_module_spec(vm, spec)?;

    if let Some(cached) = {
        let vm_ref = vm.borrow();
        vm_ref
            .module_cache
            .get(&canonical)
            .and_then(|k| lua.registry_value::<Value>(k).ok())
    } {
        return Ok(cached);
    }

    {
        let mut vm_mut = vm.borrow_mut();
        if vm_mut.require_stack.len() >= REQUIRE_DEPTH_MAX {
            return Err(mlua::Error::RuntimeError(format!(
                "require depth limit ({REQUIRE_DEPTH_MAX}) exceeded for '{spec}'"
            )));
        }
        if !vm_mut.require_stack.insert(canonical.clone()) {
            return Err(mlua::Error::RuntimeError(format!(
                "circular require detected: '{spec}'"
            )));
        }
        vm_mut.require_parent_stack.push(canonical.clone());
    }

    let load_res = load_module_uncached(lua, host, vm, &canonical);

    {
        let mut vm_mut = vm.borrow_mut();
        vm_mut.require_parent_stack.pop();
        vm_mut.require_stack.remove(&canonical);
    }

    let val = load_res?;
    let key = lua.create_registry_value(val.clone())?;
    vm.borrow_mut().module_cache.insert(canonical, key);
    Ok(val)
}

fn canonicalize_module_spec(vm: &SharedVm, spec: &str) -> Result<String, mlua::Error> {
    if spec.starts_with("@hati/") || spec == "@_hati_ui" {
        return Ok(spec.to_string());
    }

    let parent = vm.borrow().require_parent_stack.last().cloned();

    // Resolve `@self/*` relative to an embedded init module or a filesystem init.luau.
    if let Some(child) = spec.strip_prefix("@self/") {
        if let Some(ref p) = parent {
            if p.starts_with("@hati/") {
                let prefix = if builtins::is_sdk_init_module(p) {
                    p.as_str()
                } else {
                    p.rsplit_once('/').map_or(p.as_str(), |(dir, _)| dir)
                };
                return Ok(format!("{prefix}/{child}"));
            }
            if let Some(file_path) = p.strip_prefix("file:") {
                let dir = Path::new(file_path)
                    .parent()
                    .unwrap_or_else(|| Path::new("."));
                return resolve_fs_module(dir, child, spec);
            }
        }
        return Err(mlua::Error::RuntimeError(format!(
            "cannot resolve '@self' require '{spec}' outside a module"
        )));
    }

    // Resolve `./*` and `../*` relative to an embedded `@hati/*` module when inside one.
    if (spec.starts_with("./") || spec.starts_with("../"))
        && let Some(ref p) = parent
        && p.starts_with("@hati/")
    {
        let base_prefix = if builtins::is_sdk_init_module(p) {
            p.as_str()
        } else {
            p.rsplit_once('/').map_or(p.as_str(), |(dir, _)| dir)
        };
        let mut parts: Vec<&str> = base_prefix.split('/').collect();
        for seg in spec.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    if parts.len() > 1 {
                        parts.pop();
                    }
                }
                other => parts.push(other),
            }
        }
        return Ok(parts.join("/"));
    }

    let search_dir = match parent.as_deref().and_then(|p| p.strip_prefix("file:")) {
        Some(file_path) => {
            let p = Path::new(file_path);
            let dir = p
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| vm.borrow().base_dir.clone());
            if p.file_name().and_then(|n| n.to_str()) == Some("init.luau") {
                dir.parent().map(Path::to_path_buf).unwrap_or(dir)
            } else {
                dir
            }
        }
        None => vm.borrow().base_dir.clone(),
    };
    resolve_fs_module(&search_dir, spec, spec)
}

fn resolve_fs_module(base_dir: &Path, rel: &str, orig_spec: &str) -> Result<String, mlua::Error> {
    let mut candidate = if Path::new(rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        base_dir.join(rel)
    };
    if candidate.extension().is_none() {
        let with_luau = candidate.with_extension("luau");
        if with_luau.is_file() {
            candidate = with_luau;
        } else {
            let init_luau = candidate.join("init.luau");
            if init_luau.is_file() {
                candidate = init_luau;
            }
        }
    }
    let canon = fs::canonicalize(&candidate).map_err(|err| {
        mlua::Error::RuntimeError(format!("module '{orig_spec}' not found: {err}"))
    })?;
    Ok(format!("file:{}", canon.display()))
}

fn load_module_uncached(
    lua: &Lua,
    host: &SharedHost,
    vm: &SharedVm,
    canonical: &str,
) -> Result<Value, mlua::Error> {
    if let Some(src) = builtins::lookup_sdk_module(canonical) {
        return lua.load(src).set_name(canonical).eval();
    }
    match canonical {
        "@_hati_ui" => Ok(Value::Table(ui_bridge::create_native_ui_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/time" => Ok(Value::Table(services::create_time_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/json" => Ok(Value::Table(services::create_json_module(lua)?)),
        "@hati/fs" => Ok(Value::Table(services::create_fs_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/net" => Ok(Value::Table(services::create_net_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/process" => Ok(Value::Table(services::create_process_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/ipc" => Ok(Value::Table(services::create_ipc_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/dbus" => Ok(Value::Table(services::create_dbus_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/audio" => Ok(Value::Table(services::create_audio_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/wm" => Ok(Value::Table(platform::create_wm_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/capture" => Ok(Value::Table(platform::create_capture_module(
            lua,
            Rc::clone(host),
        )?)),
        "@hati/hotkeys" => Ok(Value::Table(platform::create_hotkeys_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        "@hati/clipboard" => Ok(Value::Table(platform::create_clipboard_module(
            lua,
            Rc::clone(host),
        )?)),
        "@hati/scene" => Ok(Value::Table(scene::create_scene_module(
            lua,
            Rc::clone(host),
            Rc::clone(vm),
        )?)),
        other => {
            if let Some(path_str) = other.strip_prefix("file:") {
                let source = fs::read_to_string(path_str).map_err(|err| {
                    mlua::Error::RuntimeError(format!("failed to read '{path_str}': {err}"))
                })?;
                let chunk_name = format!("@{path_str}");
                return lua.load(&source).set_name(&chunk_name).eval();
            }
            Err(mlua::Error::RuntimeError(format!(
                "unknown module '{canonical}'"
            )))
        }
    }
}

pub fn duration_from_ms_clamped(ms: f64) -> Duration {
    if !ms.is_finite() || ms <= 0.0 {
        return Duration::from_millis(1);
    }
    let clamped = ms.min(86_400_000.0 * 365.0);
    Duration::from_secs_f64(clamped / 1000.0)
}

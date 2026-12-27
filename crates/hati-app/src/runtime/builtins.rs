//! Embedded Luau SDK modules and standalone type stubs exported by `hati types` / `hati init`.

pub const SDK_STATE_LUAU: &str = include_str!("../../../../sdk/state.luau");
pub const SDK_UI_LUAU: &str = include_str!("../../../../sdk/ui.luau");

/// Embedded Luau SDK modules: `(canonical_require_spec, rel_type_path, source)`.
pub const SDK_MODULES: &[(&str, &str, &str)] = &[
    ("@hati/state", "state.luau", SDK_STATE_LUAU),
    ("@hati/ui", "ui.luau", SDK_UI_LUAU),
    (
        "@hati/m3e",
        "m3e/init.luau",
        include_str!("../../../../sdk/m3e/init.luau"),
    ),
    (
        "@hati/m3e/color",
        "m3e/color.luau",
        include_str!("../../../../sdk/m3e/color.luau"),
    ),
    (
        "@hati/m3e/common",
        "m3e/common.luau",
        include_str!("../../../../sdk/m3e/common.luau"),
    ),
    (
        "@hati/m3e/extras",
        "m3e/extras.luau",
        include_str!("../../../../sdk/m3e/extras.luau"),
    ),
    (
        "@hati/m3e/indicators",
        "m3e/indicators.luau",
        include_str!("../../../../sdk/m3e/indicators.luau"),
    ),
    (
        "@hati/m3e/inputs",
        "m3e/inputs.luau",
        include_str!("../../../../sdk/m3e/inputs.luau"),
    ),
    (
        "@hati/m3e/motion",
        "m3e/motion.luau",
        include_str!("../../../../sdk/m3e/motion.luau"),
    ),
    (
        "@hati/m3e/navigation",
        "m3e/navigation.luau",
        include_str!("../../../../sdk/m3e/navigation.luau"),
    ),
    (
        "@hati/m3e/overlays",
        "m3e/overlays.luau",
        include_str!("../../../../sdk/m3e/overlays.luau"),
    ),
    (
        "@hati/m3e/search",
        "m3e/search.luau",
        include_str!("../../../../sdk/m3e/search.luau"),
    ),
    (
        "@hati/m3e/shapes",
        "m3e/shapes.luau",
        include_str!("../../../../sdk/m3e/shapes.luau"),
    ),
    (
        "@hati/m3e/tokens",
        "m3e/tokens.luau",
        include_str!("../../../../sdk/m3e/tokens.luau"),
    ),
    (
        "@hati/modules/apps",
        "modules/apps.luau",
        include_str!("../../../../sdk/modules/apps.luau"),
    ),
    (
        "@hati/modules/audio",
        "modules/audio.luau",
        include_str!("../../../../sdk/modules/audio.luau"),
    ),
    (
        "@hati/modules/battery",
        "modules/battery.luau",
        include_str!("../../../../sdk/modules/battery.luau"),
    ),
    (
        "@hati/modules/bluetooth",
        "modules/bluetooth.luau",
        include_str!("../../../../sdk/modules/bluetooth.luau"),
    ),
    (
        "@hati/modules/brightness",
        "modules/brightness.luau",
        include_str!("../../../../sdk/modules/brightness.luau"),
    ),
    (
        "@hati/modules/dbus_util",
        "modules/dbus_util.luau",
        include_str!("../../../../sdk/modules/dbus_util.luau"),
    ),
    (
        "@hati/modules/hotkeys",
        "modules/hotkeys.luau",
        include_str!("../../../../sdk/modules/hotkeys.luau"),
    ),
    (
        "@hati/modules/mpris",
        "modules/mpris.luau",
        include_str!("../../../../sdk/modules/mpris.luau"),
    ),
    (
        "@hati/modules/network",
        "modules/network.luau",
        include_str!("../../../../sdk/modules/network.luau"),
    ),
    (
        "@hati/modules/notifications",
        "modules/notifications.luau",
        include_str!("../../../../sdk/modules/notifications.luau"),
    ),
    (
        "@hati/modules/power",
        "modules/power.luau",
        include_str!("../../../../sdk/modules/power.luau"),
    ),
    (
        "@hati/modules/sysinfo",
        "modules/sysinfo.luau",
        include_str!("../../../../sdk/modules/sysinfo.luau"),
    ),
    (
        "@hati/modules/tray",
        "modules/tray.luau",
        include_str!("../../../../sdk/modules/tray.luau"),
    ),
    (
        "@hati/modules/wm",
        "modules/wm/init.luau",
        include_str!("../../../../sdk/modules/wm/init.luau"),
    ),
    (
        "@hati/modules/wm/hyprland",
        "modules/wm/hyprland.luau",
        include_str!("../../../../sdk/modules/wm/hyprland.luau"),
    ),
    (
        "@hati/modules/wm/skoll",
        "modules/wm/skoll.luau",
        include_str!("../../../../sdk/modules/wm/skoll.luau"),
    ),
    (
        "@hati/modules/wm/types",
        "modules/wm/types.luau",
        include_str!("../../../../sdk/modules/wm/types.luau"),
    ),
    (
        "@hati/modules/wm/wayland",
        "modules/wm/wayland.luau",
        include_str!("../../../../sdk/modules/wm/wayland.luau"),
    ),
];

pub fn lookup_sdk_module(spec: &str) -> Option<&'static str> {
    SDK_MODULES
        .iter()
        .find_map(|(name, _, src)| (*name == spec).then_some(*src))
}

/// Returns true if `spec` is an embedded directory (`init.luau`) module.
pub fn is_sdk_init_module(spec: &str) -> bool {
    SDK_MODULES
        .iter()
        .any(|(name, rel, _)| *name == spec && rel.ends_with("/init.luau"))
}

const TYPE_TIME_LUAU: &str = r#"--!strict

export type TimeModule = {
    now: () -> number,
    after: (delay_ms: number, cb: () -> ()) -> number,
    every: (interval_ms: number, cb: () -> ()) -> number,
    cancel: (id: number) -> boolean,
}

local time: TimeModule = nil :: any
return time
"#;

const TYPE_JSON_LUAU: &str = r#"--!strict

export type JsonModule = {
    encode: (value: any) -> string,
    decode: (text: string) -> any,
}

local json: JsonModule = nil :: any
return json
"#;

const TYPE_FS_LUAU: &str = r#"--!strict

export type FsStat = {
    kind: string,
    size: number,
    mtime: number,
}

export type FsSpace = {
    total: number,
    used: number,
    avail: number,
    free: number,
}

export type FsModule = {
    read: (path: string) -> (string?, string?),
    write: (path: string, data: string) -> (boolean, string?),
    append: (path: string, data: string) -> (boolean, string?),
    exists: (path: string) -> boolean,
    env: (name: string) -> string?,
    cwd: () -> (string?, string?),
    stat: (path: string) -> (FsStat?, string?),
    statvfs: (path: string) -> (FsSpace?, string?),
    list: (path: string) -> ({ string }?, string?),
    mkdir: (path: string) -> (boolean, string?),
    remove: (path: string) -> (boolean, string?),
    watch: (path: string, cb: (name: string) -> ()) -> (() -> ())?,
}

local fs: FsModule = nil :: any
return fs
"#;

const TYPE_NET_LUAU: &str = r#"--!strict

export type RequestOptions = {
    url: string,
    method: string?,
    headers: { [string]: string }?,
    body: string?,
    timeout_ms: number?,
}

export type Response = {
    status: number,
    body: string,
}

export type NetModule = {
    request: (opts: RequestOptions, cb: (res: Response?, err: string?) -> ()) -> (number?, string?),
}

local net: NetModule = nil :: any
return net
"#;

const TYPE_PROCESS_LUAU: &str = r#"--!strict

export type ProcessHandle = {
    write: (self: ProcessHandle, data: string) -> boolean,
    kill: (self: ProcessHandle, signal: number?) -> boolean,
    close_stdin: (self: ProcessHandle) -> (),
}

export type SpawnOptions = {
    cmd: string,
    args: { string }?,
    cwd: string?,
    on_stdout: ((data: string) -> ())?,
    on_stderr: ((data: string) -> ())?,
    on_exit: ((code: number?, signal: number?) -> ())?,
}

export type ExecResult = {
    ok: boolean,
    code: number?,
    signal: number?,
    stdout: string,
    stderr: string,
}

export type ProcessModule = {
    spawn: (opts: SpawnOptions) -> (ProcessHandle?, string?),
    exec: (cmd: string, args: { string }?, cb: (res: ExecResult) -> ()) -> (boolean, string?),
    spawn_detached: (cmd: string, args: { string }?) -> (boolean, string?),
}

local process: ProcessModule = nil :: any
return process
"#;

const TYPE_IPC_LUAU: &str = r#"--!strict

export type IpcConnHandle = {
    send: (self: IpcConnHandle, data: string) -> boolean,
    close: (self: IpcConnHandle) -> (),
}

export type IpcServerHandle = {
    close: (self: IpcServerHandle) -> (),
}

export type IpcModule = {
    listen: (path: string, cb: (conn: IpcConnHandle) -> ()) -> (IpcServerHandle?, string?),
    connect: (path: string, cb: (event: string, data: string?) -> ()) -> (IpcConnHandle?, string?),
}

local ipc: IpcModule = nil :: any
return ipc
"#;

const TYPE_DBUS_LUAU: &str = r#"--!strict

export type DbusHandle = {
    call: (
        self: DbusHandle,
        dest: string,
        path: string,
        iface: string,
        member: string,
        opts_or_cb: any,
        cb: ((values: { any }?, err: string?) -> ())?
    ) -> (number?, string?),
    subscribe: (
        self: DbusHandle,
        filter: { sender: string?, path: string?, interface: string?, member: string? },
        cb: (ev: { sender: string?, path: string?, interface: string?, member: string?, args: { any } }) -> ()
    ) -> (() -> ())?,
    request_name: (self: DbusHandle, name: string) -> (boolean, string?),
    emit_signal: (
        self: DbusHandle,
        path: string,
        iface: string,
        member: string,
        opts: { signature: string?, args: { any }? }?
    ) -> (boolean, string?),
    export: (self: DbusHandle, path: string, iface: string, spec: { [string]: any }) -> (number?, string?),
}

export type DbusModule = {
    session: () -> (DbusHandle?, string?),
    system: () -> (DbusHandle?, string?),
}

local dbus: DbusModule = nil :: any
return dbus
"#;

const TYPE_AUDIO_LUAU: &str = r#"--!strict

export type AudioNode = {
    id: number,
    kind: string,
    name: string,
    nick: string,
    description: string,
    app_name: string,
    icon: string,
    media_name: string,
    form_factor: string,
    bus: string,
    volume: number?,
    muted: boolean,
    corked: boolean,
}

export type MixerSnapshot = {
    loaded: boolean,
    default_sink: string,
    default_source: string,
    nodes: { AudioNode },
}

export type SpectrumFrame = {
    active: boolean,
    bands: { number },
    waveform: { number },
    bass: number,
    mid: number,
    treble: number,
    rms: number,
    peak: number,
    beat: boolean,
}

export type MonitorHandle = {
    stop: (self: MonitorHandle) -> (),
}

export type AudioModule = {
    mixer_snapshot: () -> MixerSnapshot,
    watch_mixer: (cb: (snap: MixerSnapshot) -> ()) -> () -> (),
    set_volume: (id: number, pct: number) -> (boolean, string?),
    set_mute: (id: number, muted: boolean) -> (boolean, string?),
    set_default: (kind: string, name: string) -> (boolean, string?),
    start_monitor: (opts: { [string]: any }?, cb: (frame: SpectrumFrame) -> ()) -> (MonitorHandle?, string?),
}

local audio: AudioModule = nil :: any
return audio
"#;

const TYPE_WM_LUAU: &str = r#"--!strict

export type WmWorkspace = {
    id: string,
    name: string,
    output: string,
    active: boolean,
    urgent: boolean,
    hidden: boolean,
}

export type WmWindow = {
    id: string,
    app_id: string,
    title: string,
    output: string,
    activated: boolean,
    fullscreen: boolean,
}

export type WmOutput = {
    name: string,
    model: string,
    x: number,
    y: number,
    width: number,
    height: number,
    scale: number,
}

export type WmSnapshot = {
    workspaces: { WmWorkspace },
    windows: { WmWindow },
    outputs: { WmOutput },
}

export type WmModule = {
    snapshot: () -> WmSnapshot,
    watch: (cb: (snap: WmSnapshot) -> ()) -> () -> (),
    activate_workspace: (id: string) -> boolean,
    activate_window: (id: string) -> boolean,
    close_window: (id: string) -> boolean,
}

local wm: WmModule = nil :: any
return wm
"#;

const TYPE_CAPTURE_LUAU: &str = r#"--!strict

export type CaptureModule = {
    start: (toplevel_id: string?, opts: { [string]: any }?) -> number,
    stop: (toplevel_id: string?) -> (),
    capture_output: (name: string?) -> ({ width: number, height: number, pixels: string }?, string?),
}

local capture: CaptureModule = nil :: any
return capture
"#;

const TYPE_HOTKEYS_LUAU: &str = r#"--!strict

export type HotkeysModule = {
    bind: (combo: string, opts_or_cb: any, cb: ((ev: { id: number, kind: string }) -> ())?) -> (number?, string?),
    unbind: (id: number) -> boolean,
}

local hotkeys: HotkeysModule = nil :: any
return hotkeys
"#;

const TYPE_CLIPBOARD_LUAU: &str = r#"--!strict

export type ClipboardModule = {
    get: () -> string?,
    set: (text: string) -> boolean,
}

local clipboard: ClipboardModule = nil :: any
return clipboard
"#;

const TYPE_SCENE_LUAU: &str = r#"--!strict

export type ShaderHandle = {}

export type NodeHandle = {
    id: (self: NodeHandle) -> number,
    pos: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    rot: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    look_at: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    scale: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    material: (self: NodeHandle, opts: { [string]: any }, slot: number?) -> NodeHandle,
    materials: (self: NodeHandle) -> { string },
    tint: (self: NodeHandle, color: string | { number }) -> NodeHandle,
    visible: (self: NodeHandle, visible: boolean) -> NodeHandle,
    cast_shadows: (self: NodeHandle, cast: boolean) -> NodeHandle,
    parent: (self: NodeHandle, parent: (NodeHandle | false)?) -> NodeHandle,
    shader: (self: NodeHandle, shader: (ShaderHandle | false)?, slot: number?) -> NodeHandle,
    body: (self: NodeHandle, opts: { [string]: any }) -> NodeHandle,
    velocity: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    get_pos: (self: NodeHandle) -> (number, number, number),
    get_rot: (self: NodeHandle) -> (number, number, number),
    get_scale: (self: NodeHandle) -> (number, number, number),
    get_velocity: (self: NodeHandle) -> (number?, number?, number?),
    play_anim: (self: NodeHandle, index_or_path: number | string, opts: { [string]: any }?) -> NodeHandle,
    stop: (self: NodeHandle) -> NodeHandle,
    clips: (self: NodeHandle) -> { string },
    morphs: (self: NodeHandle) -> { string },
    set_morph: (self: NodeHandle, name: string, weight: number) -> NodeHandle,
    apply_impulse: (self: NodeHandle, x: number, y: number, z: number) -> NodeHandle,
    destroy: (self: NodeHandle) -> (),
}

export type SceneHandle = {
    background: (self: SceneHandle, color: string | { number }) -> SceneHandle,
    sun: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    sky: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    env: (self: SceneHandle, hdr_path: string) -> SceneHandle,
    fog: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    post: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    physics: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    camera: (self: SceneHandle, opts: { [string]: any }) -> SceneHandle,
    camera_play: (self: SceneHandle, track_or_path: { [string]: any } | string, opts: { [string]: any }?) -> SceneHandle,
    music: (self: SceneHandle, path: string, opts: { [string]: any }?) -> SceneHandle,
    add_light: (self: SceneHandle, opts: { [string]: any }) -> number,
    update_light: (self: SceneHandle, id: number, opts: { [string]: any }) -> SceneHandle,
    remove_light: (self: SceneHandle, id: number) -> boolean,
    fps: (self: SceneHandle) -> number,
    pause: (self: SceneHandle, paused: boolean) -> SceneHandle,
    fps_limit: (self: SceneHandle, fps: (number | false)?) -> SceneHandle,
    shadows: (self: SceneHandle, enabled: boolean) -> SceneHandle,
    msaa: (self: SceneHandle, samples: number) -> SceneHandle,
    shader: (self: SceneHandle, source_or_path: string) -> ShaderHandle,
    particles: (self: SceneHandle, opts: { [string]: any }) -> number,
    burst_particles: (self: SceneHandle, id: number, count: number, opts: { [string]: any }?) -> SceneHandle,
    set_particles_origin: (self: SceneHandle, id: number, x: number, y: number, z: number) -> SceneHandle,
    set_particles_emitting: (self: SceneHandle, id: number, emitting: boolean) -> SceneHandle,
    clear_particles: (self: SceneHandle, id: number) -> SceneHandle,
    particles_count: (self: SceneHandle, id: number) -> number,
    remove_particles: (self: SceneHandle, id: number) -> boolean,
    primitive: (self: SceneHandle, kind: string, opts: { [string]: any }?) -> NodeHandle,
    group: (self: SceneHandle, name: string?) -> NodeHandle,
    instances: (self: SceneHandle, proto: NodeHandle, xforms: { { [string]: any } }) -> { NodeHandle },
    model: (self: SceneHandle, path: string, opts: { [string]: any }?) -> { NodeHandle },
    model_async: (self: SceneHandle, path: string, cb: (nodes: { NodeHandle }?, err: string?) -> (), opts: { [string]: any }?) -> number,
    raycast: (self: SceneHandle, origin: { number }, dir: { number }, max_dist: number?, mask: number?) -> { [string]: any }?,
    pick: (self: SceneHandle, x: number, y: number, width: number, height: number) -> NodeHandle?,
    destroy: (self: SceneHandle) -> (),
}

export type SceneModule = {
    new: (opts: { [string]: any }?) -> SceneHandle,
}

local scene: SceneModule = nil :: any
return scene
"#;

pub const NATIVE_TYPE_FILES: &[(&str, &str)] = &[
    ("time.luau", TYPE_TIME_LUAU),
    ("json.luau", TYPE_JSON_LUAU),
    ("fs.luau", TYPE_FS_LUAU),
    ("net.luau", TYPE_NET_LUAU),
    ("process.luau", TYPE_PROCESS_LUAU),
    ("ipc.luau", TYPE_IPC_LUAU),
    ("dbus.luau", TYPE_DBUS_LUAU),
    ("audio.luau", TYPE_AUDIO_LUAU),
    ("wm.luau", TYPE_WM_LUAU),
    ("capture.luau", TYPE_CAPTURE_LUAU),
    ("hotkeys.luau", TYPE_HOTKEYS_LUAU),
    ("clipboard.luau", TYPE_CLIPBOARD_LUAU),
    ("scene.luau", TYPE_SCENE_LUAU),
];

/// Iterates all standalone Luau type files exported by `hati types` and `hati init`.
pub fn all_type_files() -> impl Iterator<Item = (&'static str, &'static str)> {
    NATIVE_TYPE_FILES
        .iter()
        .copied()
        .chain(SDK_MODULES.iter().map(|(_, rel, src)| (*rel, *src)))
}

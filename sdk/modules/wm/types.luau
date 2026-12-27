--!strict

local fs = require("@hati/fs")
local json = require("@hati/json")

export type Rect = {
    x: number,
    y: number,
    width: number,
    height: number,
}

export type LayerInfo = {
    id: string?,
    namespace: string?,
    output: string?,
    layer: string?,
    x: number?,
    y: number?,
    width: number?,
    height: number?,
    alpha: number?,
    pid: number?,
}

export type Workspace = {
    id: number,
    name: string,
    active: boolean,
    focused: boolean,
    occupied: boolean,
    urgent: boolean,
    output: string,
}

export type WindowInfo = {
    id: string,
    app_id: string,
    title: string,
    icon: string?,
    tag: string?,
    workspace: number?,
    output: string,
    floating: boolean,
    fullscreen: boolean,
    pinned: boolean,
    focused: boolean,
    urgent: boolean,
    pid: number?,
    x: number,
    y: number,
    width: number,
    height: number,
}

export type ActiveWindow = {
    id: string?,
    title: string,
    app_id: string,
    icon: string?,
    tag: string?,
    workspace: number?,
    floating: boolean,
    fullscreen: boolean,
}

export type OutputInfo = {
    name: string,
    enabled: boolean,
    active_workspace: number,
    focused: boolean,
    x: number,
    y: number,
    width: number,
    height: number,
    scale: number,
    mode: string,
    modes: { string },
    transform: number,
    usable: Rect?,
}

export type KeyboardInfo = {
    layouts: { string },
    variants: { string },
    current: number,
    name: string,
}

export type BellEvent = {
    app_id: string?,
    title: string?,
    workspace: number?,
}

export type OutputConfig = {
    enabled: boolean?,
    scale: number?,
    mode: string?,
    position: string?,
    transform: number?,
}

export type BackendName = "skoll" | "hyprland" | "wayland" | "none"

export type WmState = {
    backend: BackendName,
    available: boolean,
    workspaces: { Workspace },
    windows: { WindowInfo },
    active_window: ActiveWindow?,
    outputs: { OutputInfo },
    keyboard: KeyboardInfo,
    cursor: { x: number, y: number },
    layers: { LayerInfo },
}

export type Emit = {
    workspaces: (list: { Workspace }) -> (),
    windows: (list: { WindowInfo }) -> (),
    active_window: (win: ActiveWindow?) -> (),
    outputs: (list: { OutputInfo }) -> (),
    keyboard: (kb: KeyboardInfo) -> (),
    cursor: (pos: { x: number, y: number }) -> (),
    layers: (list: { LayerInfo }) -> (),
    snapshot: (snap: { [string]: unknown }?) -> (),
    bell: (ev: BellEvent) -> (),
}

export type WmDriver = {
    focus_workspace: ((target: number | string) -> ())?,
    focus_window: ((id: string | number) -> ())?,
    close_window: ((id: string | number) -> ())?,
    move_window: ((id: string | number, workspace: number | string) -> ())?,
    set_layout: ((index: number) -> ())?,
    next_layout: (() -> ())?,
    configure_output: ((name: string, opts: OutputConfig) -> ())?,
    reload: (() -> ())?,
    dispatch: ((cmd: string, ...unknown) -> ())?,
    refresh: (() -> ())?,
    close: (() -> ())?,
}

export type WmBackend = {
    available: () -> boolean,
    connect: (emit: Emit) -> WmDriver,
}

local env_cache: { [string]: string }? = nil

-- Luau has no os.getenv; parse the process environment once from procfs.
local function get_env(name: string): string?
    if env_cache == nil then
        local map: { [string]: string } = {}
        local raw = fs.read("/proc/self/environ")
        if raw then
            for _, entry in ipairs(string.split(raw, "\0")) do
                local eq = string.find(entry, "=", 1, true)
                if eq then
                    map[string.sub(entry, 1, eq - 1)] = string.sub(entry, eq + 1)
                end
            end
        end
        env_cache = map
    end
    local val = (env_cache :: { [string]: string })[name]
    if val == nil or val == "" then
        return nil
    end
    return val
end

local function read_lines(buf: string, chunk: string, on_line: (line: string) -> ()): string
    buf ..= chunk
    while true do
        local nl = buf:find("\n", 1, true)
        if not nl then break end
        local line = buf:sub(1, nl - 1)
        buf = buf:sub(nl + 1)
        if line:sub(-1) == "\r" then
            line = line:sub(1, -2)
        end
        if #line > 0 then
            on_line(line)
        end
    end
    return buf
end

local function decode_json(raw: string?): (unknown, string?)
    if not raw or raw == "" then
        return nil, "empty json"
    end
    local ok, val = pcall(json.decode, raw)
    if not ok then
        return nil, tostring(val)
    end
    return val, nil
end

local function encode_json(val: unknown): (string?, string?)
    local ok, encoded = pcall(json.encode, val)
    if not ok then
        return nil, tostring(encoded)
    end
    return encoded :: string, nil
end

return {
    get_env = get_env,
    read_lines = read_lines,
    decode_json = decode_json,
    encode_json = encode_json,
}

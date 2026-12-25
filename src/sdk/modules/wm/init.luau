--!strict

type CaptureNative = {
    wl_capture_on_change: (cb: (revision: number) -> ()) -> (),
    wl_capture_available: () -> boolean,
    wl_capture_start: () -> number,
    wl_capture_stop: () -> (),
    wl_capture_refresh: () -> number,
}

local native_raw, req = ...
local native = native_raw :: CaptureNative
local state = require("@hati/state")
local wm_types = require("@hati/wm/types")

export type Rect = wm_types.Rect
export type LayerInfo = wm_types.LayerInfo
export type Workspace = wm_types.Workspace
export type WindowInfo = wm_types.WindowInfo
export type ActiveWindow = wm_types.ActiveWindow
export type OutputInfo = wm_types.OutputInfo
export type KeyboardInfo = wm_types.KeyboardInfo
export type BellEvent = wm_types.BellEvent
export type OutputConfig = wm_types.OutputConfig
export type Emit = wm_types.Emit
export type WmDriver = wm_types.WmDriver
export type BackendName = wm_types.BackendName

type WmBackend = wm_types.WmBackend

local skoll_wm: WmBackend = req("@hati/wm/skoll")
local hyprland_wm: WmBackend = req("@hati/wm/hyprland")
local wayland_wm: WmBackend = req("@hati/wm/wayland")

local wm = {}

local workspaces_sig = state.signal({} :: { Workspace })
local windows_sig = state.signal({} :: { WindowInfo })
local active_window_sig = state.signal(nil :: ActiveWindow?)
local outputs_sig = state.signal({} :: { OutputInfo })
local keyboard_sig = state.signal({ layouts = {}, variants = {}, current = 0, name = "" } :: KeyboardInfo)
local cursor_sig = state.signal({ x = 0, y = 0 })
local layers_sig = state.signal({} :: { LayerInfo })
local snapshot_sig = state.signal(nil :: { [string]: unknown }?)

local bell_watchers: { (BellEvent) -> () } = {}
local backend_name: BackendName = "none"
local driver: WmDriver? = nil
local initialized = false

local function detect_backend(): (BackendName, WmBackend?)
    if skoll_wm.available() then
        return "skoll", skoll_wm
    end
    if hyprland_wm.available() then
        return "hyprland", hyprland_wm
    end
    if wayland_wm.available() then
        return "wayland", wayland_wm
    end
    return "none", nil
end

local function ensure_connected()
    if initialized then return end
    initialized = true
    local name, mod = detect_backend()
    backend_name = name
    if mod ~= nil then
        driver = mod.connect({
            workspaces = function(list: { Workspace }) workspaces_sig:set(list) end,
            windows = function(list: { WindowInfo }) windows_sig:set(list) end,
            active_window = function(win: ActiveWindow?) active_window_sig:set(win) end,
            outputs = function(list: { OutputInfo }) outputs_sig:set(list) end,
            keyboard = function(kb: KeyboardInfo) keyboard_sig:set(kb) end,
            cursor = function(pos: { x: number, y: number }) cursor_sig:set(pos) end,
            layers = function(list: { LayerInfo }) layers_sig:set(list) end,
            snapshot = function(snap: { [string]: unknown }?) snapshot_sig:set(snap) end,
            bell = function(ev: BellEvent)
                local copy = table.clone(bell_watchers)
                for _, cb in ipairs(copy) do
                    pcall(cb, ev)
                end
            end,
        })
    end
end

local function call_driver(method: string, ...: any)
    ensure_connected()
    if not driver then return end
    local fn: ((...any) -> ())? = (driver :: { [string]: ((...any) -> ())? })[method]
    if fn then
        fn(...)
    end
end

wm.workspaces = state.lazy(workspaces_sig, ensure_connected)
wm.windows = state.lazy(windows_sig, ensure_connected)
wm.active_window = state.lazy(active_window_sig, ensure_connected)
wm.outputs = state.lazy(outputs_sig, ensure_connected)
wm.keyboard = state.lazy(keyboard_sig, ensure_connected)
wm.cursor = state.lazy(cursor_sig, ensure_connected)
wm.layers = state.lazy(layers_sig, ensure_connected)
wm.snapshot = state.lazy(snapshot_sig, ensure_connected)

local previews_rev_sig = state.signal(0)
local previews_bound = false

local function ensure_previews()
    if previews_bound then return end
    previews_bound = true
    native.wl_capture_on_change(function(revision: number)
        previews_rev_sig:set(revision)
    end)
end

wm.previews_revision = state.lazy(previews_rev_sig, ensure_previews)
wm.previews_available = native.wl_capture_available
wm.start_previews = native.wl_capture_start
wm.stop_previews = native.wl_capture_stop
wm.refresh_previews = native.wl_capture_refresh

function wm.backend(): BackendName
    if not initialized then
        local name = detect_backend()
        return name
    end
    return backend_name
end

function wm.on_bell(cb: (BellEvent) -> ()): () -> ()
    ensure_connected()
    bell_watchers[#bell_watchers + 1] = cb
    return function()
        for i, item in ipairs(bell_watchers) do
            if item == cb then
                table.remove(bell_watchers, i)
                break
            end
        end
    end
end

function wm.focus_workspace(target: number | string)
    call_driver("focus_workspace", target)
end

function wm.focus_window(id: string | number)
    call_driver("focus_window", id)
end

function wm.close_window(id: string | number)
    call_driver("close_window", id)
end

function wm.move_window(id: string | number, workspace: number | string)
    call_driver("move_window", id, workspace)
end

function wm.set_layout(index: number)
    call_driver("set_layout", index)
end

function wm.next_layout()
    call_driver("next_layout")
end

function wm.configure_output(name: string, opts: OutputConfig)
    call_driver("configure_output", name, opts)
end

function wm.reload()
    call_driver("reload")
end

function wm.dispatch(cmd: string, ...: unknown)
    call_driver("dispatch", cmd, ...)
end

function wm.refresh()
    call_driver("refresh")
end

function wm.close()
    if driver and driver.close then
        driver.close()
    end
    driver = nil
    initialized = false
    backend_name = "none"
end

return wm

--!strict

local capture = require("@hati/capture")
local state = require("@hati/state")
local hyprland_wm = require("@self/hyprland")
local skoll_wm = require("@self/skoll")
local wayland_wm = require("@self/wayland")
local wm_types = require("@self/types")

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
export type WmState = wm_types.WmState

type WmBackend = wm_types.WmBackend

local EMPTY_KEYBOARD: KeyboardInfo = { layouts = {}, variants = {}, current = 0, name = "" }

local wm = {}

local available_sig = state.signal(false)
local workspaces_sig = state.signal({} :: { Workspace })
local windows_sig = state.signal({} :: { WindowInfo })
local active_window_sig = state.signal(nil :: ActiveWindow?)
local outputs_sig = state.signal({} :: { OutputInfo })
local keyboard_sig = state.signal(EMPTY_KEYBOARD)
local cursor_sig = state.signal({ x = 0, y = 0 })
local layers_sig = state.signal({} :: { LayerInfo })
local snapshot_sig = state.signal(nil :: { [string]: unknown }?)

local bell_watchers: { (BellEvent) -> () } = {}
local backend_name: BackendName = "none"
local driver: WmDriver? = nil
local initialized = false

local state_sig = state.signal({
    backend = "none",
    available = false,
    workspaces = {},
    windows = {},
    active_window = nil,
    outputs = {},
    keyboard = EMPTY_KEYBOARD,
    cursor = { x = 0, y = 0 },
    layers = {},
} :: WmState)

local function sync_state()
    state_sig:set({
        backend = backend_name,
        available = available_sig:peek(),
        workspaces = workspaces_sig:peek(),
        windows = windows_sig:peek(),
        active_window = active_window_sig:peek(),
        outputs = outputs_sig:peek(),
        keyboard = keyboard_sig:peek(),
        cursor = cursor_sig:peek(),
        layers = layers_sig:peek(),
    })
end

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

function wm.start(): (boolean, string?)
    if initialized then
        if driver ~= nil then
            return true, nil
        end
        return false, "no window manager backend available"
    end

    initialized = true
    local name, mod = detect_backend()
    backend_name = name
    if mod == nil then
        available_sig:set(false)
        sync_state()
        return false, "no window manager backend available"
    end

    available_sig:set(true)
    driver = mod.connect({
        workspaces = function(list: { Workspace })
            workspaces_sig:set(list)
            sync_state()
        end,
        windows = function(list: { WindowInfo })
            windows_sig:set(list)
            sync_state()
        end,
        active_window = function(win: ActiveWindow?)
            active_window_sig:set(win)
            sync_state()
        end,
        outputs = function(list: { OutputInfo })
            outputs_sig:set(list)
            sync_state()
        end,
        keyboard = function(kb: KeyboardInfo)
            keyboard_sig:set(kb)
            sync_state()
        end,
        cursor = function(pos: { x: number, y: number })
            cursor_sig:set(pos)
            sync_state()
        end,
        layers = function(list: { LayerInfo })
            layers_sig:set(list)
            sync_state()
        end,
        snapshot = function(snap: { [string]: unknown }?)
            snapshot_sig:set(snap)
        end,
        bell = function(ev: BellEvent)
            local copy = table.clone(bell_watchers)
            for _, cb in ipairs(copy) do
                pcall(cb, ev)
            end
        end,
    })
    sync_state()
    return true, nil
end

function wm.stop()
    if driver and driver.close then
        driver.close()
    end
    driver = nil
    initialized = false
    backend_name = "none"
    available_sig:set(false)
    sync_state()
end

local function ensure_connected()
    if initialized then return end
    wm.start()
end

local function call_driver(method: string, ...: any)
    ensure_connected()
    if not driver then return end
    local fn: ((...any) -> ())? = (driver :: { [string]: ((...any) -> ())? })[method]
    if fn then
        fn(...)
    end
end

wm.state = state.lazy(state_sig, ensure_connected)
wm.available = state.lazy(available_sig, ensure_connected)
wm.workspaces = state.lazy(workspaces_sig, ensure_connected)
wm.windows = state.lazy(windows_sig, ensure_connected)
wm.active_window = state.lazy(active_window_sig, ensure_connected)
wm.outputs = state.lazy(outputs_sig, ensure_connected)
wm.keyboard = state.lazy(keyboard_sig, ensure_connected)
wm.cursor = state.lazy(cursor_sig, ensure_connected)
wm.layers = state.lazy(layers_sig, ensure_connected)
wm.snapshot = state.lazy(snapshot_sig, ensure_connected)

function wm.start_previews(toplevel_id: string?, opts: { [string]: any }?): number
    return capture.start(toplevel_id, opts)
end

function wm.stop_previews(toplevel_id: string?)
    capture.stop(toplevel_id)
end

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

return wm

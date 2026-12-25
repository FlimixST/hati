--!strict

local native, req = ...
local state = req("@hati/state")
local skoll_wm = req("@hati/wm/skoll")
local hyprland_wm = req("@hati/wm/hyprland")
local wayland_wm = req("@hati/wm/wayland")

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
    usable: any?,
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

local wm = {}

local workspaces_sig = state.signal({} :: { Workspace })
local windows_sig = state.signal({} :: { WindowInfo })
local active_window_sig = state.signal(nil :: ActiveWindow?)
local outputs_sig = state.signal({} :: { OutputInfo })
local keyboard_sig = state.signal({ layouts = {}, variants = {}, current = 0, name = "" } :: KeyboardInfo)
local cursor_sig = state.signal({ x = 0, y = 0 })
local layers_sig = state.signal({} :: { any })
local snapshot_sig = state.signal(nil :: any)

local bell_watchers: { (BellEvent) -> () } = {}
local backend_name: string = "none"
local driver: any = nil
local initialized = false

local function detect_backend(): (string, any?)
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
            layers = function(list: { any }) layers_sig:set(list) end,
            snapshot = function(snap: any) snapshot_sig:set(snap) end,
            bell = function(ev: BellEvent)
                local copy = table.clone(bell_watchers)
                for _, cb in ipairs(copy) do
                    pcall(cb, ev)
                end
            end,
        })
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

local preview_rev_sig = state.signal(0)
native.wl_capture_on_change(function(revision: number)
    preview_rev_sig:set(revision)
end)

wm.preview_revision = preview_rev_sig
wm.previews_available = native.wl_capture_available
wm.start_previews = native.wl_capture_start
wm.stop_previews = native.wl_capture_stop
wm.refresh_previews = native.wl_capture_refresh

function wm.backend(): string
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

local function invoke(method: string, ...: any)
    ensure_connected()
    local action = if driver then driver[method] else nil
    if type(action) == "function" then action(...) end
end

function wm.focus_workspace(target: number | string)
    invoke("focus_workspace", target)
end

function wm.focus_window(id: string | number)
    invoke("focus_window", id)
end

function wm.close_window(id: string | number)
    invoke("close_window", id)
end

function wm.move_window(id: string | number, workspace: number | string)
    invoke("move_window", id, workspace)
end

function wm.set_layout(index: number)
    invoke("set_layout", index)
end

function wm.next_layout()
    invoke("next_layout")
end

function wm.configure_output(name: string, opts: {
    enabled: boolean?,
    scale: number?,
    mode: string?,
    position: string?,
    transform: number?,
})
    invoke("configure_output", name, opts)
end

function wm.reload()
    invoke("reload")
end

function wm.dispatch(cmd: string, ...: any)
    invoke("dispatch", cmd, ...)
end

function wm.refresh()
    invoke("refresh")
end

return wm

--!strict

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

type WaylandSnapshot = {
    workspaces: { Workspace }?,
    windows: { WindowInfo }?,
    active_window: ActiveWindow?,
}

type WaylandNative = {
    wl_wm_available: (() -> boolean)?,
    wl_wm_state: (() -> WaylandSnapshot?)?,
    wl_wm_on_change: ((cb: (() -> ())?) -> ())?,
    wl_wm_focus_workspace: ((target: string) -> ())?,
    wl_wm_focus_window: ((id: number) -> ())?,
    wl_wm_close_window: ((id: number) -> ())?,
}

local native_raw = ...
local native: WaylandNative? = if type(native_raw) == "table" then native_raw :: WaylandNative else nil

local wayland = {}

function wayland.available(): boolean
    if not native or not native.wl_wm_available then
        return false
    end
    return native.wl_wm_available() == true
end

function wayland.connect(emit: Emit): WmDriver
    local function sync()
        if not native or not native.wl_wm_state then
            return
        end
        local snap = native.wl_wm_state()
        if type(snap) ~= "table" then
            return
        end
        emit.workspaces(if type(snap.workspaces) == "table" then snap.workspaces else {})
        emit.windows(if type(snap.windows) == "table" then snap.windows else {})
        emit.active_window(if type(snap.active_window) == "table" then snap.active_window else nil)
        emit.snapshot(snap :: { [string]: unknown })
    end

    if native and native.wl_wm_on_change then
        native.wl_wm_on_change(sync)
    end
    sync()

    return {
        focus_workspace = function(target: number | string)
            if native and native.wl_wm_focus_workspace then
                native.wl_wm_focus_workspace(tostring(target))
            end
        end,
        focus_window = function(id: string | number)
            local num = tonumber(id)
            if num and native and native.wl_wm_focus_window then
                native.wl_wm_focus_window(math.floor(num))
            end
        end,
        close_window = function(id: string | number)
            local num = tonumber(id)
            if num and native and native.wl_wm_close_window then
                native.wl_wm_close_window(math.floor(num))
            end
        end,
        refresh = sync,
        close = function()
            if native and native.wl_wm_on_change then
                native.wl_wm_on_change(nil)
            end
        end,
    }
end

return wayland

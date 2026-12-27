--!strict

local native_wm = require("@hati/wm")
local wm_types = require("./types")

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

type RawOutput = {
    name: string,
    model: string,
    x: number,
    y: number,
    width: number,
    height: number,
    scale: number,
}

type RawSnapshot = {
    workspaces: { native_wm.WmWorkspace },
    windows: { native_wm.WmWindow },
    outputs: { RawOutput }?,
}

local wayland = {}

function wayland.available(): boolean
    local snap = native_wm.snapshot() :: RawSnapshot
    if #snap.workspaces > 0 or #snap.windows > 0 then
        return true
    end
    if snap.outputs and #snap.outputs > 0 then
        return true
    end
    return wm_types.get_env("WAYLAND_DISPLAY") ~= nil
end

function wayland.connect(emit: Emit): WmDriver
    local ws_target_by_id: { [number]: string } = {}
    local ws_target_by_name: { [string]: string } = {}

    local function apply_snapshot(raw: native_wm.WmSnapshot)
        local snap = raw :: RawSnapshot
        table.clear(ws_target_by_id)
        table.clear(ws_target_by_name)

        local active_ws_by_output: { [string]: number } = {}
        local workspaces: { Workspace } = {}
        for idx, ws in ipairs(snap.workspaces) do
            local num_id = tonumber(ws.id) or tonumber(ws.name) or idx
            local target_id = if ws.id ~= "" then ws.id else ws.name
            ws_target_by_id[num_id] = target_id
            if ws.name ~= "" then
                ws_target_by_name[ws.name] = target_id
            end
            if ws.active and ws.output ~= "" then
                active_ws_by_output[ws.output] = num_id
            end

            workspaces[#workspaces + 1] = {
                id = num_id,
                name = if ws.name ~= "" then ws.name else tostring(num_id),
                active = ws.active == true,
                focused = ws.active == true,
                occupied = ws.active == true or ws.urgent == true,
                urgent = ws.urgent == true,
                output = ws.output or "",
            }
        end

        local windows: { WindowInfo } = {}
        local active_win: ActiveWindow? = nil
        for _, win in ipairs(snap.windows) do
            local focused = win.activated == true
            local fullscreen = win.fullscreen == true
            windows[#windows + 1] = {
                id = win.id,
                app_id = win.app_id,
                title = win.title,
                icon = nil,
                tag = nil,
                workspace = nil,
                output = win.output or "",
                floating = false,
                fullscreen = fullscreen,
                pinned = false,
                focused = focused,
                urgent = false,
                pid = nil,
                x = 0,
                y = 0,
                width = 0,
                height = 0,
            }
            if focused then
                local item: ActiveWindow = {
                    id = if win.id ~= "" then win.id else nil,
                    title = win.title,
                    app_id = win.app_id,
                    icon = nil,
                    tag = nil,
                    workspace = nil,
                    floating = false,
                    fullscreen = fullscreen,
                }
                active_win = item
            end
        end

        local outputs: { OutputInfo } = {}
        if type(snap.outputs) == "table" then
            for _, o in ipairs(snap.outputs) do
                local w = o.width or 0
                local h = o.height or 0
                outputs[#outputs + 1] = {
                    name = o.name or "",
                    enabled = true,
                    active_workspace = active_ws_by_output[o.name or ""] or 0,
                    focused = false,
                    x = o.x or 0,
                    y = o.y or 0,
                    width = w,
                    height = h,
                    scale = o.scale or 1.0,
                    mode = if w > 0 and h > 0 then string.format("%dx%d", w, h) else "",
                    modes = {},
                    transform = 0,
                    usable = nil,
                }
            end
        end

        emit.workspaces(workspaces)
        emit.windows(windows)
        emit.active_window(active_win)
        if #outputs > 0 then
            emit.outputs(outputs)
        end
        emit.snapshot(raw :: { [string]: unknown })
    end

    local unsub: (() -> ())? = native_wm.watch(apply_snapshot)
    apply_snapshot(native_wm.snapshot())

    return {
        focus_workspace = function(target: number | string)
            local resolved: string? = nil
            if type(target) == "number" then
                resolved = ws_target_by_id[math.floor(target)]
            else
                resolved = ws_target_by_name[target]
                if not resolved then
                    local num = tonumber(target)
                    if num then
                        resolved = ws_target_by_id[math.floor(num)]
                    end
                end
            end
            native_wm.activate_workspace(resolved or tostring(target))
        end,
        focus_window = function(id: string | number)
            native_wm.activate_window(tostring(id))
        end,
        close_window = function(id: string | number)
            native_wm.close_window(tostring(id))
        end,
        refresh = function()
            apply_snapshot(native_wm.snapshot())
        end,
        close = function()
            if unsub then
                unsub()
                unsub = nil
            end
        end,
    }
end

return wayland

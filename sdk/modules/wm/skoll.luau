--!strict

local fs = require("@hati/fs")
local ipc = require("@hati/ipc")
local state = require("@hati/state")
local wm_types = require("./types")

local function deep_eq(a: any, b: any, depth: number?): boolean
    if a == b then
        return true
    end
    local d = depth or 0
    if d >= 8 or type(a) ~= "table" or type(b) ~= "table" then
        return false
    end
    for k, v in pairs(a) do
        if not deep_eq(v, b[k], d + 1) then
            return false
        end
    end
    for k in pairs(b) do
        if a[k] == nil then
            return false
        end
    end
    return true
end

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

type Geometry = { x: number?, y: number?, width: number?, height: number? }
type Output = Geometry & {
    name: string?,
    active: number?,
    enabled: boolean?,
    focused: boolean?,
    scale: number?,
    mode: string?,
    modes: { string }?,
    transform: number?,
    usable: Rect?,
}
type WindowTitle = { title: string?, appId: string?, icon: string?, tag: string? }
type Window = Geometry & WindowTitle & {
    id: (string | number)?,
    workspace: number?,
    output: string?,
    pid: number?,
    floating: boolean?,
    fullscreen: boolean?,
    pinned: boolean?,
    focused: boolean?,
    urgent: boolean?,
}
type Workspaces = { active: number?, occupied: { number }?, urgent: { number }? }
type RawKeyboard = { layouts: { string }?, variants: { string }?, current: number? }
type Snapshot = {
    workspaces: Workspaces?,
    outputs: { Output }?,
    windows: { Window }?,
    activeWindow: WindowTitle?,
    keyboard: RawKeyboard?,
    cursor: { x: number?, y: number? }?,
    layers: { LayerInfo }?,
}

local skoll = {}

local function opt_str(v: unknown): string?
    if v == nil then return nil end
    local s = tostring(v)
    return if s ~= "" then s else nil
end

local function socket_paths(): (string?, string?)
    local sock = wm_types.get_env("SKOLL_SOCKET")
    if not sock then return nil, nil end
    local ev = wm_types.get_env("SKOLL_EVENT_SOCKET")
    if not ev then
        ev = sock:gsub("%.sock$", ".events")
    end
    return sock, ev
end

function skoll.available(): boolean
    local sock = socket_paths()
    return sock ~= nil and fs.exists(sock)
end

local function build_workspaces(snap: Snapshot): { Workspace }
    local ws_obj: Workspaces = if type(snap.workspaces) == "table" then snap.workspaces else {}
    local active_id = tonumber(ws_obj.active) or 0

    local occupied_set: { [number]: boolean } = {}
    if type(ws_obj.occupied) == "table" then
        for _, n in ipairs(ws_obj.occupied) do
            local id = tonumber(n)
            if id and id > 0 then occupied_set[id] = true end
        end
    end

    local urgent_set: { [number]: boolean } = {}
    if type(ws_obj.urgent) == "table" then
        for _, n in ipairs(ws_obj.urgent) do
            local id = tonumber(n)
            if id and id > 0 then urgent_set[id] = true end
        end
    end

    local output_for_ws: { [number]: string } = {}
    local visible_set: { [number]: boolean } = {}
    if type(snap.outputs) == "table" then
        for _, out in ipairs(snap.outputs) do
            local act = tonumber(out.active) or 0
            if act > 0 then
                visible_set[act] = true
                output_for_ws[act] = tostring(out.name or "")
            end
        end
    end

    local all_ids: { [number]: boolean } = {}
    if active_id > 0 then all_ids[active_id] = true end
    for id in pairs(occupied_set) do all_ids[id] = true end
    for id in pairs(urgent_set) do all_ids[id] = true end
    for id in pairs(visible_set) do all_ids[id] = true end

    local out: { Workspace } = {}
    for id in pairs(all_ids) do
        out[#out + 1] = {
            id = id,
            name = tostring(id),
            active = visible_set[id] == true or id == active_id,
            focused = id == active_id,
            occupied = occupied_set[id] == true,
            urgent = urgent_set[id] == true,
            output = output_for_ws[id] or "",
        }
    end
    table.sort(out, function(a: Workspace, b: Workspace) return a.id < b.id end)
    return out
end

local function build_windows(snap: Snapshot): ({ WindowInfo }, ActiveWindow?)
    local out: { WindowInfo } = {}
    local focused_win: WindowInfo? = nil
    if type(snap.windows) == "table" then
        for _, w in ipairs(snap.windows) do
            local item: WindowInfo = {
                id = tostring(w.id or ""),
                app_id = tostring(w.appId or ""),
                title = tostring(w.title or ""),
                icon = opt_str(w.icon),
                tag = opt_str(w.tag),
                workspace = tonumber(w.workspace),
                output = tostring(w.output or ""),
                floating = w.floating == true,
                fullscreen = w.fullscreen == true,
                pinned = w.pinned == true,
                focused = w.focused == true,
                urgent = w.urgent == true,
                pid = tonumber(w.pid),
                x = tonumber(w.x) or 0,
                y = tonumber(w.y) or 0,
                width = tonumber(w.width) or 0,
                height = tonumber(w.height) or 0,
            }
            out[#out + 1] = item
            if item.focused then focused_win = item end
        end
    end

    local aw = snap.activeWindow
    local active: ActiveWindow? = nil
    if type(aw) == "table" then
        local item: ActiveWindow = {
            id = if focused_win and focused_win.id ~= "" then focused_win.id else nil,
            title = tostring(aw.title or ""),
            app_id = tostring(aw.appId or ""),
            icon = opt_str(aw.icon),
            tag = opt_str(aw.tag),
            workspace = if focused_win then focused_win.workspace else nil,
            floating = if focused_win then focused_win.floating else false,
            fullscreen = if focused_win then focused_win.fullscreen else false,
        }
        active = item
    end
    return out, active
end

local function build_outputs(snap: Snapshot): { OutputInfo }
    local out: { OutputInfo } = {}
    if type(snap.outputs) ~= "table" then return out end
    for _, o in ipairs(snap.outputs) do
        local modes: { string } = if type(o.modes) == "table" then o.modes else {}
        out[#out + 1] = {
            name = tostring(o.name or ""),
            enabled = o.enabled ~= false,
            active_workspace = tonumber(o.active) or 0,
            focused = o.focused == true,
            x = tonumber(o.x) or 0,
            y = tonumber(o.y) or 0,
            width = tonumber(o.width) or 0,
            height = tonumber(o.height) or 0,
            scale = tonumber(o.scale) or 1.0,
            mode = tostring(o.mode or ""),
            modes = modes,
            transform = tonumber(o.transform) or 0,
            usable = o.usable,
        }
    end
    return out
end

local function build_keyboard(snap: Snapshot): KeyboardInfo
    local kb = snap.keyboard
    if type(kb) ~= "table" then
        return { layouts = {}, variants = {}, current = 0, name = "" }
    end
    local layouts: { string } = if type(kb.layouts) == "table" then kb.layouts else {}
    local variants: { string } = if type(kb.variants) == "table" then kb.variants else {}
    local cur = tonumber(kb.current) or 0
    return {
        layouts = layouts,
        variants = variants,
        current = cur,
        name = tostring(layouts[cur + 1] or ""),
    }
end

function skoll.connect(emit: Emit): WmDriver
    local sock, ev_sock = socket_paths()
    local conn: ipc.IpcConnHandle? = nil
    local ev_conn: ipc.IpcConnHandle? = nil
    local last_kb: KeyboardInfo = { layouts = {}, variants = {}, current = 0, name = "" }

    local function send_cmd(payload: { [string]: unknown })
        local encoded = wm_types.encode_json(payload)
        if not encoded then return end
        local line = encoded .. "\n"
        if conn then
            conn:send(line)
            return
        end
        if not sock or not fs.exists(sock) then return end
        local tmp = ipc.connect(sock, function(_event: string, _data: string?) end)
        if tmp then
            tmp:send(line)
            tmp:close()
        end
    end

    if sock and fs.exists(sock) then
        local buf = ""
        local prev_ws: { Workspace }? = nil
        local prev_wins: { WindowInfo }? = nil
        local prev_active: ActiveWindow? = nil
        local has_prev_active = false
        local prev_outs: { OutputInfo }? = nil
        local prev_kb: KeyboardInfo? = nil
        local prev_cursor: { x: number, y: number }? = nil
        local prev_layers: { LayerInfo }? = nil
        conn = ipc.connect(sock, function(event: string, data: string?)
            if event == "data" and data then
                buf = wm_types.read_lines(buf, data, function(line: string)
                    local raw_snap, err = wm_types.decode_json(line)
                    if err == nil and type(raw_snap) == "table" then
                        local snap = raw_snap :: Snapshot
                        local ws = build_workspaces(snap)
                        local wins, active = build_windows(snap)
                        local outs = build_outputs(snap)
                        local kb = build_keyboard(snap)
                        last_kb = kb
                        local next_cursor: { x: number, y: number }? = if type(snap.cursor) == "table"
                            then {
                                x = tonumber(snap.cursor.x) or 0,
                                y = tonumber(snap.cursor.y) or 0,
                            }
                            else nil
                        state.batch(function()
                            if prev_ws == nil or not deep_eq(ws, prev_ws) then
                                prev_ws = ws
                                emit.workspaces(ws)
                            end
                            if prev_wins == nil or not deep_eq(wins, prev_wins) then
                                prev_wins = wins
                                emit.windows(wins)
                            end
                            if not has_prev_active or not deep_eq(active, prev_active) then
                                has_prev_active = true
                                prev_active = active
                                emit.active_window(active)
                            end
                            if prev_outs == nil or not deep_eq(outs, prev_outs) then
                                prev_outs = outs
                                emit.outputs(outs)
                            end
                            if prev_kb == nil or not deep_eq(kb, prev_kb) then
                                prev_kb = kb
                                emit.keyboard(kb)
                            end
                            if next_cursor ~= nil and (prev_cursor == nil or not deep_eq(next_cursor, prev_cursor)) then
                                prev_cursor = next_cursor
                                emit.cursor(next_cursor)
                            end
                            if type(snap.layers) == "table" and (prev_layers == nil or not deep_eq(snap.layers, prev_layers)) then
                                prev_layers = snap.layers
                                emit.layers(snap.layers)
                            end
                            emit.snapshot(raw_snap :: { [string]: unknown })
                        end)
                    end
                end)
            elseif event == "closed" then
                conn = nil
            end
        end)
    end

    if ev_sock and fs.exists(ev_sock) then
        local ev_buf = ""
        ev_conn = ipc.connect(ev_sock, function(event: string, data: string?)
            if event == "data" and data then
                ev_buf = wm_types.read_lines(ev_buf, data, function(line: string)
                    local raw_ev, err = wm_types.decode_json(line)
                    if err == nil and type(raw_ev) == "table" then
                        local ev = raw_ev :: { [string]: unknown }
                        if ev.event == "bell" then
                            emit.bell({
                                app_id = opt_str(ev.appId),
                                title = opt_str(ev.title),
                                workspace = tonumber(ev.workspace),
                            })
                        end
                    end
                end)
            elseif event == "closed" then
                ev_conn = nil
            end
        end)
    end

    return {
        focus_workspace = function(target: number | string)
            local n = tonumber(target)
            if not n then return end
            send_cmd({ cmd = "workspace", n = math.floor(n) })
        end,
        focus_window = function(id: string | number)
            send_cmd({ cmd = "focus-window", id = tostring(id) })
        end,
        close_window = function(id: string | number)
            send_cmd({ cmd = "close-window", id = tostring(id) })
        end,
        move_window = function(id: string | number, workspace: number | string)
            local n = tonumber(workspace)
            if not n then return end
            send_cmd({ cmd = "move-window", id = tostring(id), workspace = math.floor(n) })
        end,
        set_layout = function(index: number)
            send_cmd({ cmd = "keyboard", layout = math.max(0, math.floor(index)) })
        end,
        next_layout = function()
            local count = #last_kb.layouts
            if count <= 1 then return end
            send_cmd({ cmd = "keyboard", layout = (last_kb.current + 1) % count })
        end,
        configure_output = function(name: string, opts: OutputConfig)
            local payload: { [string]: unknown } = { cmd = "output", name = name }
            if opts.enabled ~= nil then payload.enabled = opts.enabled == true end
            if opts.scale ~= nil then payload.scale = opts.scale end
            if opts.mode ~= nil then payload.mode = tostring(opts.mode) end
            if opts.position ~= nil then payload.position = tostring(opts.position) end
            if opts.transform ~= nil then payload.transform = math.floor(opts.transform) end
            send_cmd(payload)
        end,
        reload = function()
            send_cmd({ cmd = "reload" })
        end,
        dispatch = function(cmd: string, arg: unknown)
            if cmd == "reload" or cmd == "exit" then
                send_cmd({ cmd = cmd })
            elseif cmd == "focus-window" or cmd == "close-window" then
                send_cmd({ cmd = cmd, id = tostring(arg or "") })
            elseif cmd == "keyboard" then
                send_cmd({ cmd = "keyboard", layout = tonumber(arg) or 0 })
            elseif type(arg) == "table" and cmd == "raw" then
                send_cmd(arg :: { [string]: unknown })
            else
                local payload: { [string]: unknown } = { cmd = "dispatch", action = cmd }
                if arg ~= nil then payload.arg = arg end
                send_cmd(payload)
            end
        end,
        close = function()
            if conn then conn:close(); conn = nil end
            if ev_conn then ev_conn:close(); ev_conn = nil end
        end,
    }
end

return skoll

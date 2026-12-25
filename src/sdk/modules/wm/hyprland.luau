--!strict

local ipc = require("@hati/ipc")
local json = require("@hati/json")
local fs = require("@hati/fs")
local state = require("@hati/state")
local time = require("@hati/time")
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

type JsonObj = { [string]: unknown }

local hyprland = {}

local LAYER_NAMES: { [string]: string } = {
    ["0"] = "background",
    ["1"] = "bottom",
    ["2"] = "top",
    ["3"] = "overlay",
}

local function socket_paths(): (string?, string?)
    local sig = fs.env("HYPRLAND_INSTANCE_SIGNATURE")
    if not sig or sig == "" then return nil, nil end

    local xdg = fs.env("XDG_RUNTIME_DIR")
    if not xdg or xdg == "" then return nil, nil end

    local dir = xdg .. "/hypr/" .. sig
    local s1 = dir .. "/.socket.sock"
    if fs.exists(s1) then
        return s1, dir .. "/.socket2.sock"
    end

    return nil, nil
end

local function norm_addr(addr: unknown): string
    local s = tostring(addr or "")
    if s == "" then return "" end
    if s:sub(1, 2) == "0x" or s:sub(1, 2) == "0X" then
        return "0x" .. s:sub(3):lower()
    end
    return "0x" .. s:lower()
end

local function split_csv(s: string?): { string }
    if not s or s == "" then return {} end
    return string.split(s, ",")
end

local function escape_batch_cmd(cmd: string): string
    return (cmd:gsub("\\", "\\\\"):gsub(";", "\\;"))
end

local function first_tag(raw: unknown): string?
    if type(raw) ~= "table" then return nil end
    local tags = raw :: { unknown }
    if #tags == 0 then return nil end
    local tag = tostring(tags[1])
    return if tag ~= "" then tag else nil
end

local function is_fullscreen(val: unknown): boolean
    if val == true then return true end
    local n = tonumber(val)
    return n ~= nil and n > 0
end

local function is_special_workspace(ws: unknown): boolean
    if type(ws) ~= "table" then return false end
    local tbl = ws :: JsonObj
    if tbl.type == "special" then return true end
    local id = tonumber(tbl.id)
    if id and id < 0 then return true end
    local name = tostring(tbl.name or "")
    return name:sub(1, 8) == "special:"
end

local function decode_json_safe(raw: string?): unknown
    if not raw or raw == "" then return nil end
    local val, err = json.decode(raw)
    if err ~= nil then return nil end
    return val
end

local function lua_quote(s: string): string
    return string.format("%q", s)
end

local function lua_ws_value(ws: number | string): string
    if type(ws) == "number" then
        return tostring(math.floor(ws))
    end
    return lua_quote(tostring(ws))
end

local function lua_literal(v: unknown): string
    if type(v) == "boolean" or type(v) == "number" then
        return tostring(v)
    end
    return lua_quote(tostring(v))
end

function hyprland.available(): boolean
    local s1 = socket_paths()
    return s1 ~= nil
end

function hyprland.request(cmd: string, cb: ((string?, string?) -> ())?)
    local s1 = socket_paths()
    if not s1 then
        if cb then cb(nil, "not available") end
        return
    end

    local chunks: { string } = {}
    local done = false
    local conn, err = ipc.connect(s1, {
        data = function(chunk: string)
            chunks[#chunks + 1] = chunk
        end,
        close = function()
            if done then return end
            done = true
            if cb then cb(table.concat(chunks), nil) end
        end,
    })

    if not conn then
        if cb then cb(nil, err or "connect failed") end
        return
    end

    if not conn:write(cmd) then
        if not done then
            done = true
            if cb then cb(nil, "write failed") end
        end
    end
end

function hyprland.request_json(cmd: string, cb: (unknown, string?) -> ())
    local wire = if cmd:sub(1, 2) == "j/" then cmd else ("j/" .. cmd)
    hyprland.request(wire, function(body: string?, err: string?)
        if err or not body then
            cb(nil, err or "empty response")
            return
        end
        local val, decode_err = json.decode(body)
        if decode_err ~= nil then
            cb(nil, decode_err)
            return
        end
        cb(val, nil)
    end)
end

function hyprland.batch(cmds: { string }, cb: (({ string }?, string?) -> ())?)
    if #cmds == 0 then
        if cb then cb({}, nil) end
        return
    end
    local escaped: { string } = {}
    for i, c in ipairs(cmds) do
        escaped[i] = escape_batch_cmd(c)
    end
    local wire = "[[BATCH]]" .. table.concat(escaped, " ; ")
    hyprland.request(wire, function(body: string?, err: string?)
        if not cb then return end
        if err or not body then
            cb(nil, err or "empty response")
            return
        end
        cb(string.split(body, "\n\n\n"), nil)
    end)
end

function hyprland.eval(code: string, cb: ((string?, string?) -> ())?)
    hyprland.request("eval " .. code, cb)
end

function hyprland.dispatch(expr: string, cb: ((string?, string?) -> ())?)
    hyprland.request("dispatch " .. expr, cb)
end

function hyprland.config(key: string, value: string | number | boolean, cb: ((string?, string?) -> ())?)
    local parts: { string } = {}
    for part in key:gmatch("[^:%.]+") do
        parts[#parts + 1] = part
    end
    if #parts == 0 then return end
    local expr = lua_literal(value)
    for i = #parts, 1, -1 do
        expr = "{ " .. parts[i] .. " = " .. expr .. " }"
    end
    hyprland.eval("hl.config(" .. expr .. ")", cb)
end

function hyprland.get_option(name: string, cb: (unknown, string?) -> ())
    hyprland.request_json("getoption " .. name, cb)
end

function hyprland.toggle_special(name: string?, cb: ((string?, string?) -> ())?)
    hyprland.dispatch("hl.dsp.workspace.toggle_special(" .. lua_quote(name or "") .. ")", cb)
end

function hyprland.move_to_special(id: string | number, name: string?, cb: ((string?, string?) -> ())?)
    local target = if name and name ~= "" then ("special:" .. name) else "special"
    local addr = norm_addr(id)
    if addr == "" then return end
    hyprland.dispatch(
        "hl.dsp.window.move({ workspace = "
            .. lua_quote(target)
            .. ", follow = false, window = "
            .. lua_quote("address:" .. addr)
            .. " })",
        cb
    )
end

function hyprland.set_submap(name: string, cb: ((string?, string?) -> ())?)
    local target = if name == "" then "reset" else name
    hyprland.dispatch("hl.dsp.submap(" .. lua_quote(target) .. ")", cb)
end

function hyprland.notify(icon: number, time_ms: number, color: string, msg: string, cb: ((string?, string?) -> ())?)
    local cmd = string.format("notify %d %d %s %s", math.floor(icon), math.floor(time_ms), color, msg)
    hyprland.request(cmd, cb)
end

function hyprland.reload(cb: ((string?, string?) -> ())?)
    hyprland.request("reload", cb)
end

-- Shared runtime state so @hati/wm and @hati/wm/hyprland reuse one socket2 stream.
local submap_sig = state.signal("")
local special_sig = state.signal({} :: { [string]: string })
local focused_mon_sig = state.signal("")
local monitors_raw_sig = state.signal({} :: { JsonObj })
local clients_raw_sig = state.signal({} :: { JsonObj })
local workspaces_raw_sig = state.signal({} :: { JsonObj })
local devices_raw_sig = state.signal(nil :: JsonObj?)

local ev_watchers: { [string]: { (string, string) -> () } } = {}
local active_emit: Emit? = nil
local ev_conn: ipc.IpcConn? = nil
local started = false
local reconnect_timer: number? = nil
local refresh_timer: number? = nil
local pending_dirty: { [string]: boolean } = {}
local urgent_addrs: { [string]: boolean } = {}

local raw_active_workspace: JsonObj? = nil
local raw_active_window: JsonObj? = nil
local raw_layers: JsonObj? = nil
local raw_cursor: { x: number, y: number } = { x = 0, y = 0 }
local main_kb_name = ""

local function build_monitor_name_map(): { [number]: string }
    local map: { [number]: string } = {}
    for _, m in ipairs(monitors_raw_sig:peek()) do
        local id = tonumber(m.id)
        if id ~= nil then
            map[id] = tostring(m.name or "")
        end
    end
    return map
end

local function build_outputs(): { OutputInfo }
    local out: { OutputInfo } = {}
    local specials: { [string]: string } = {}
    local focused_mon = ""

    for _, m in ipairs(monitors_raw_sig:peek()) do
        local name = tostring(m.name or "")
        local w = tonumber(m.width) or 0
        local h = tonumber(m.height) or 0
        local rr = tonumber(m.refreshRate) or 0
        local active_ws = 0
        if type(m.activeWorkspace) == "table" then
            active_ws = tonumber((m.activeWorkspace :: JsonObj).id) or 0
        end
        local is_focused = m.focused == true
        if is_focused then
            focused_mon = name
        end
        if type(m.specialWorkspace) == "table" then
            local sname = tostring((m.specialWorkspace :: JsonObj).name or "")
            if sname ~= "" then
                specials[name] = sname
            end
        end

        local usable: Rect? = nil
        if type(m.reserved) == "table" then
            local res = m.reserved :: { unknown }
            local left = tonumber(res[1]) or 0
            local top = tonumber(res[2]) or 0
            local right = tonumber(res[3]) or 0
            local bottom = tonumber(res[4]) or 0
            usable = {
                x = left,
                y = top,
                width = math.max(0, w - left - right),
                height = math.max(0, h - top - bottom),
            }
        end

        local modes: { string } = {}
        if type(m.availableModes) == "table" then
            for _, mode in ipairs(m.availableModes :: { unknown }) do
                if type(mode) == "string" then
                    modes[#modes + 1] = mode
                end
            end
        end

        out[#out + 1] = {
            name = name,
            enabled = m.disabled ~= true,
            active_workspace = active_ws,
            focused = is_focused,
            x = tonumber(m.x) or 0,
            y = tonumber(m.y) or 0,
            width = w,
            height = h,
            scale = tonumber(m.scale) or 1.0,
            mode = if w > 0 and h > 0 then string.format("%dx%d@%.2f", w, h, rr) else "",
            modes = modes,
            transform = tonumber(m.transform) or 0,
            usable = usable,
        }
    end

    focused_mon_sig:set(focused_mon)
    special_sig:set(specials)
    return out
end

local function build_workspaces(): { Workspace }
    local visible_ids: { [number]: boolean } = {}
    local visible_names: { [string]: boolean } = {}
    for _, m in ipairs(monitors_raw_sig:peek()) do
        if type(m.activeWorkspace) == "table" then
            local aw = m.activeWorkspace :: JsonObj
            local aid = tonumber(aw.id)
            if aid then visible_ids[aid] = true end
            local aname = tostring(aw.name or "")
            if aname ~= "" then visible_names[aname] = true end
        end
    end

    local focused_id: number? = nil
    local focused_name = ""
    if type(raw_active_workspace) == "table" then
        focused_id = tonumber(raw_active_workspace.id)
        focused_name = tostring(raw_active_workspace.name or "")
    end

    local urgent_ws_ids: { [number]: boolean } = {}
    for _, c in ipairs(clients_raw_sig:peek()) do
        local addr = norm_addr(c.address)
        if urgent_addrs[addr] and type(c.workspace) == "table" then
            local wid = tonumber((c.workspace :: JsonObj).id)
            if wid then urgent_ws_ids[wid] = true end
        end
    end

    local out: { Workspace } = {}
    for _, w in ipairs(workspaces_raw_sig:peek()) do
        if not is_special_workspace(w) then
            local id = tonumber(w.id) or 0
            local name = tostring(w.name or tostring(id))
            local is_focused = (focused_id ~= nil and id == focused_id)
                or (focused_id == nil and focused_name ~= "" and name == focused_name)
            local is_active = is_focused
                or (id ~= 0 and visible_ids[id] == true)
                or visible_names[name] == true

            out[#out + 1] = {
                id = id,
                name = name,
                active = is_active,
                focused = is_focused,
                occupied = (tonumber(w.windows) or 0) > 0,
                urgent = urgent_ws_ids[id] == true,
                output = tostring(w.monitor or ""),
            }
        end
    end

    table.sort(out, function(a: Workspace, b: Workspace)
        if a.id ~= b.id then return a.id < b.id end
        return a.name < b.name
    end)
    return out
end

local function build_windows(): ({ WindowInfo }, ActiveWindow?)
    local mon_names = build_monitor_name_map()
    local active_addr = ""
    if type(raw_active_window) == "table" and raw_active_window.address then
        active_addr = norm_addr(raw_active_window.address)
    end

    local out: { WindowInfo } = {}
    for _, c in ipairs(clients_raw_sig:peek()) do
        local addr = norm_addr(c.address)
        local ws_id: number? = nil
        if type(c.workspace) == "table" then
            ws_id = tonumber((c.workspace :: JsonObj).id)
        end
        local at: { unknown }? = if type(c.at) == "table" then c.at :: { unknown } else nil
        local sz: { unknown }? = if type(c.size) == "table" then c.size :: { unknown } else nil
        local mon_id = tonumber(c.monitor)

        out[#out + 1] = {
            id = addr,
            app_id = tostring(c.class or c.initialClass or ""),
            title = tostring(c.title or c.initialTitle or ""),
            icon = nil,
            tag = first_tag(c.tags),
            workspace = ws_id,
            output = if mon_id ~= nil then (mon_names[mon_id] or "") else "",
            floating = c.floating == true,
            fullscreen = is_fullscreen(c.fullscreen),
            pinned = c.pinned == true,
            focused = (active_addr ~= "" and addr == active_addr)
                or (active_addr == "" and tonumber(c.focusHistoryID) == 0),
            urgent = urgent_addrs[addr] == true,
            pid = tonumber(c.pid),
            x = if at then (tonumber(at[1]) or 0) else 0,
            y = if at then (tonumber(at[2]) or 0) else 0,
            width = if sz then (tonumber(sz[1]) or 0) else 0,
            height = if sz then (tonumber(sz[2]) or 0) else 0,
        }
    end

    local active: ActiveWindow? = nil
    if type(raw_active_window) == "table" and active_addr ~= "" then
        local item: ActiveWindow = {
            id = active_addr,
            title = tostring(raw_active_window.title or raw_active_window.initialTitle or ""),
            app_id = tostring(raw_active_window.class or raw_active_window.initialClass or ""),
            icon = nil,
            tag = first_tag(raw_active_window.tags),
            workspace = if type(raw_active_window.workspace) == "table"
                then tonumber((raw_active_window.workspace :: JsonObj).id)
                else nil,
            floating = raw_active_window.floating == true,
            fullscreen = is_fullscreen(raw_active_window.fullscreen),
        }
        active = item
    end

    return out, active
end

local function build_keyboard(): KeyboardInfo
    local raw_devices = devices_raw_sig:peek()
    if type(raw_devices) ~= "table" or type(raw_devices.keyboards) ~= "table" then
        return { layouts = {}, variants = {}, current = 0, name = "" }
    end

    local keyboards = raw_devices.keyboards :: { JsonObj }
    local picked: JsonObj? = nil
    for _, k in ipairs(keyboards) do
        if k.main == true then
            picked = k
            break
        end
    end
    if not picked then
        picked = keyboards[1]
    end
    if not picked then
        return { layouts = {}, variants = {}, current = 0, name = "" }
    end

    main_kb_name = tostring(picked.name or "")
    local layouts = split_csv(if type(picked.layout) == "string" then picked.layout else nil)
    local variants = split_csv(if type(picked.variant) == "string" then picked.variant else nil)
    local cur = tonumber(picked.active_layout_index) or 0
    local keymap = tostring(picked.active_keymap or "")
    return {
        layouts = layouts,
        variants = variants,
        current = cur,
        name = if keymap ~= "" then keymap else tostring(layouts[cur + 1] or ""),
    }
end

local function build_layers(): { LayerInfo }
    local out: { LayerInfo } = {}
    if type(raw_layers) ~= "table" then return out end
    for mon_name, mon_data_raw in pairs(raw_layers) do
        if type(mon_data_raw) == "table" then
            local levels_raw = (mon_data_raw :: JsonObj).levels
            if type(levels_raw) == "table" then
                for level_key, list_raw in pairs(levels_raw :: JsonObj) do
                    if type(list_raw) == "table" then
                        local layer_name = LAYER_NAMES[tostring(level_key)] or tostring(level_key)
                        for _, item in ipairs(list_raw :: { JsonObj }) do
                            local addr = norm_addr(item.address)
                            out[#out + 1] = {
                                id = if addr ~= "" then addr else nil,
                                namespace = tostring(item.namespace or ""),
                                output = tostring(mon_name),
                                layer = layer_name,
                                x = tonumber(item.x) or 0,
                                y = tonumber(item.y) or 0,
                                width = tonumber(item.w) or 0,
                                height = tonumber(item.h) or 0,
                                alpha = tonumber(item.alpha) or 1.0,
                                pid = tonumber(item.pid),
                            }
                        end
                    end
                end
            end
        end
    end
    return out
end

local function emit_snapshot()
    if not active_emit then return end
    active_emit.snapshot({
        monitors = monitors_raw_sig:peek(),
        workspaces = workspaces_raw_sig:peek(),
        active_workspace = raw_active_workspace,
        clients = clients_raw_sig:peek(),
        active_window = raw_active_window,
        devices = devices_raw_sig:peek(),
        layers = raw_layers,
        cursor = raw_cursor,
        submap = submap_sig:peek(),
    })
end

local ALL_FIELDS = {
    monitors = true,
    workspaces = true,
    clients = true,
    devices = true,
    layers = true,
    cursor = true,
    submap = true,
}

local function emit_changes(changed: { [string]: boolean })
    local emit = active_emit
    if changed.monitors then
        -- build_outputs also updates the Hyprland-specific monitor signals.
        local outs = build_outputs()
        if emit then emit.outputs(outs) end
    end
    if not emit then return end
    if changed.workspaces or changed.monitors or changed.clients then
        emit.workspaces(build_workspaces())
    end
    if changed.clients or changed.monitors then
        local wins, active = build_windows()
        emit.windows(wins)
        emit.active_window(active)
    end
    if changed.devices then emit.keyboard(build_keyboard()) end
    if changed.layers then emit.layers(build_layers()) end
    if changed.cursor then emit.cursor(raw_cursor) end
    emit_snapshot()
end

local function flush_refresh()
    refresh_timer = nil
    local dirty = pending_dirty
    pending_dirty = {}

    local cmds: { string } = {}
    local slots: { string } = {}
    local function add(slot: string, cmd: string?)
        slots[#slots + 1] = slot
        cmds[#cmds + 1] = "j/" .. (cmd or slot)
    end

    if dirty.monitors then add("monitors", "monitors all") end
    if dirty.workspaces then
        add("workspaces")
        add("activeworkspace")
    end
    if dirty.clients then
        add("clients")
        add("activewindow")
    end
    if dirty.devices then add("devices") end
    if dirty.layers then add("layers") end
    if dirty.cursor then add("cursor", "cursorpos") end
    if dirty.submap then add("submap") end

    if #cmds == 0 then return end

    local stream = ev_conn
    hyprland.batch(cmds, function(replies: { string }?, err: string?)
        if not started or stream ~= ev_conn or err or not replies then return end

        state.batch(function()
            local changed: { [string]: boolean } = {}
            for i, slot in ipairs(slots) do
                local v = decode_json_safe(replies[i])
                if slot == "submap" then
                    if type(v) == "string" then
                        submap_sig:set(if v == "default" then "" else v)
                    end
                    continue
                end
                if type(v) ~= "table" then continue end

                if slot == "monitors" then
                    monitors_raw_sig:set(v :: { JsonObj })
                elseif slot == "workspaces" then
                    workspaces_raw_sig:set(v :: { JsonObj })
                elseif slot == "activeworkspace" then
                    raw_active_workspace = v :: JsonObj
                    changed.workspaces = true
                elseif slot == "clients" then
                    clients_raw_sig:set(v :: { JsonObj })
                elseif slot == "activewindow" then
                    raw_active_window = v :: JsonObj
                    changed.clients = true
                elseif slot == "devices" then
                    devices_raw_sig:set(v :: JsonObj)
                elseif slot == "layers" then
                    raw_layers = v :: JsonObj
                elseif slot == "cursor" then
                    local cur = v :: JsonObj
                    raw_cursor = { x = tonumber(cur.x) or 0, y = tonumber(cur.y) or 0 }
                end
                changed[slot] = true
            end
            emit_changes(changed)
        end)
    end)
end

local function schedule_refresh(flags: { [string]: boolean }, immediate: boolean?)
    for k, v in pairs(flags) do
        if v then pending_dirty[k] = true end
    end
    if immediate then
        if refresh_timer then
            time.cancel(refresh_timer)
            refresh_timer = nil
        end
        flush_refresh()
        return
    end
    if not refresh_timer then
        -- Coalesce rapid bursts of socket2 events into one batch query.
        refresh_timer = time.after(15, flush_refresh)
    end
end

local function fire_watchers(name: string, data: string)
    local specific = ev_watchers[name]
    if specific then
        for _, cb in ipairs(table.clone(specific)) do
            pcall(cb, name, data)
        end
    end
    local wildcard = ev_watchers["*"]
    if wildcard then
        for _, cb in ipairs(table.clone(wildcard)) do
            pcall(cb, name, data)
        end
    end
end

local function handle_s2_event(name: string, data: string)
    fire_watchers(name, data)

    if name == "submap" then
        submap_sig:set(if data == "default" then "" else data)
    elseif name == "activespecial" or name == "activespecialv2" then
        schedule_refresh({ monitors = true })
    elseif name == "focusedmon" or name == "focusedmonv2"
        or name == "workspace" or name == "workspacev2"
        or name == "createworkspace" or name == "createworkspacev2"
        or name == "destroyworkspace" or name == "destroyworkspacev2"
        or name == "moveworkspace" or name == "moveworkspacev2"
        or name == "renameworkspace"
    then
        schedule_refresh({ monitors = true, workspaces = true, clients = true })
    elseif name == "activewindowv2" or name == "closewindow" then
        local addr = norm_addr(data)
        if addr ~= "" then urgent_addrs[addr] = nil end
        schedule_refresh({ clients = true, workspaces = true })
    elseif name == "urgent" then
        local addr = norm_addr(data)
        if addr ~= "" then urgent_addrs[addr] = true end
        schedule_refresh({ clients = true, workspaces = true })
    elseif name == "bell" then
        local addr = norm_addr(data)
        local app_id: string? = nil
        local title: string? = nil
        local ws_id: number? = nil
        for _, c in ipairs(clients_raw_sig:peek()) do
            if norm_addr(c.address) == addr then
                app_id = tostring(c.class or c.initialClass or "")
                title = tostring(c.title or c.initialTitle or "")
                if type(c.workspace) == "table" then
                    ws_id = tonumber((c.workspace :: JsonObj).id)
                end
                break
            end
        end
        if active_emit then
            active_emit.bell({ app_id = app_id, title = title, workspace = ws_id })
        end
    elseif name == "activewindow"
        or name == "openwindow"
        or name == "movewindow" or name == "movewindowv2"
        or name == "windowtitle" or name == "windowtitlev2"
        or name == "changefloatingmode"
        or name == "pin"
        or name == "fullscreen"
    then
        schedule_refresh({ clients = true, workspaces = true })
    elseif name == "monitoradded" or name == "monitoraddedv2" or name == "monitorremoved" then
        schedule_refresh({ monitors = true, workspaces = true })
    elseif name == "openlayer" or name == "closelayer" then
        schedule_refresh({ layers = true })
    elseif name == "activelayout" then
        schedule_refresh({ devices = true })
    elseif name == "configreloaded" then
        schedule_refresh(ALL_FIELDS)
    end
end

local function connect_events()
    reconnect_timer = nil
    if not started or ev_conn then return end

    local function retry()
        if started and not reconnect_timer then
            reconnect_timer = time.after(250, connect_events)
        end
    end

    local _, s2 = socket_paths()
    if s2 and fs.exists(s2) then
        local buf = ""
        ev_conn = ipc.connect(s2, {
            data = function(chunk: string)
                buf = wm_types.read_lines(buf, chunk, function(line: string)
                    local sep = line:find(">>", 1, true)
                    if sep then
                        handle_s2_event(line:sub(1, sep - 1), line:sub(sep + 2))
                    end
                end)
            end,
            close = function()
                ev_conn = nil
                retry()
            end,
        })
    end

    if ev_conn then
        -- Events may have been missed while the stream was down.
        schedule_refresh(ALL_FIELDS, true)
    else
        retry()
    end
end

local function ensure_started()
    if started or not hyprland.available() then return end
    started = true
    connect_events()
end

hyprland.submap = state.lazy(submap_sig, ensure_started)
hyprland.special_workspaces = state.lazy(special_sig, ensure_started)
hyprland.focused_monitor = state.lazy(focused_mon_sig, ensure_started)
hyprland.monitors = state.lazy(monitors_raw_sig, ensure_started)
hyprland.clients = state.lazy(clients_raw_sig, ensure_started)
hyprland.workspaces_raw = state.lazy(workspaces_raw_sig, ensure_started)
hyprland.devices = state.lazy(devices_raw_sig, ensure_started)

function hyprland.on_event(event: string, cb: (string, string) -> ()): () -> ()
    ensure_started()
    local list = ev_watchers[event]
    if not list then
        list = {}
        ev_watchers[event] = list
    end
    list[#list + 1] = cb
    return function()
        local cur = ev_watchers[event]
        if not cur then return end
        for i, item in ipairs(cur) do
            if item == cb then
                table.remove(cur, i)
                break
            end
        end
    end
end

function hyprland.connect(emit: Emit): WmDriver
    active_emit = emit
    if started then
        state.batch(function() emit_changes(ALL_FIELDS) end)
    else
        ensure_started()
    end

    return {
        focus_workspace = function(target: number | string)
            hyprland.dispatch("hl.dsp.focus({ workspace = " .. lua_ws_value(target) .. " })")
        end,
        focus_window = function(id: string | number)
            local addr = norm_addr(id)
            if addr == "" then return end
            hyprland.dispatch("hl.dsp.focus({ window = " .. lua_quote("address:" .. addr) .. " })")
        end,
        close_window = function(id: string | number)
            local addr = norm_addr(id)
            if addr == "" then return end
            hyprland.dispatch("hl.dsp.window.close({ window = " .. lua_quote("address:" .. addr) .. " })")
        end,
        move_window = function(id: string | number, workspace: number | string)
            local addr = norm_addr(id)
            if addr == "" then return end
            hyprland.dispatch(
                "hl.dsp.window.move({ workspace = "
                    .. lua_ws_value(workspace)
                    .. ", follow = false, window = "
                    .. lua_quote("address:" .. addr)
                    .. " })"
            )
        end,
        set_layout = function(index: number)
            local target = if main_kb_name ~= "" then main_kb_name else "all"
            hyprland.request("switchxkblayout " .. target .. " " .. tostring(math.max(0, math.floor(index))))
        end,
        next_layout = function()
            local target = if main_kb_name ~= "" then main_kb_name else "all"
            hyprland.request("switchxkblayout " .. target .. " next")
        end,
        configure_output = function(name: string, opts: OutputConfig)
            local fields: { string } = { "output = " .. lua_quote(name) }
            if opts.enabled == false then
                fields[#fields + 1] = "disabled = true"
            else
                if opts.enabled == true then
                    fields[#fields + 1] = "disabled = false"
                end
                if opts.mode and opts.mode ~= "" then
                    fields[#fields + 1] = "mode = " .. lua_quote(tostring(opts.mode))
                end
                if opts.position and opts.position ~= "" then
                    fields[#fields + 1] = "position = " .. lua_quote(tostring(opts.position))
                end
                if opts.scale ~= nil then
                    fields[#fields + 1] = "scale = " .. lua_literal(opts.scale)
                end
                if opts.transform ~= nil then
                    fields[#fields + 1] = "transform = " .. tostring(math.floor(opts.transform))
                end
            end
            hyprland.eval("hl.monitor({ " .. table.concat(fields, ", ") .. " })")
        end,
        reload = function()
            hyprland.reload()
        end,
        dispatch = function(cmd: string, ...: unknown)
            local argc = select("#", ...)
            if argc == 0 then
                hyprland.dispatch(cmd)
                return
            end
            local parts: { string } = { cmd }
            for i = 1, argc do
                local v = select(i, ...)
                if v ~= nil then
                    parts[#parts + 1] = tostring(v)
                end
            end
            hyprland.dispatch(table.concat(parts, " "))
        end,
        refresh = function()
            schedule_refresh(ALL_FIELDS, true)
        end,
        close = function()
            started = false
            active_emit = nil
            pending_dirty = {}
            if reconnect_timer then
                time.cancel(reconnect_timer)
                reconnect_timer = nil
            end
            if refresh_timer then
                time.cancel(refresh_timer)
                refresh_timer = nil
            end
            if ev_conn then
                ev_conn:close()
                ev_conn = nil
            end
        end,
    }
end

return hyprland

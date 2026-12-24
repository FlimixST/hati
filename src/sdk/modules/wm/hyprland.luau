--!strict

local _, req = ...
local ipc = req("@hati/ipc")
local json = req("@hati/json")
local fs = req("@hati/fs")
local state = req("@hati/state")
local time = req("@hati/time")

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

local function norm_addr(addr: any): string
    local s = tostring(addr or "")
    if s == "" then return "" end
    if s:sub(1, 2) == "0x" or s:sub(1, 2) == "0X" then
        return "0x" .. s:sub(3):lower()
    end
    return "0x" .. s:lower()
end

local function split_csv(s: string?): { string }
    local out: { string } = {}
    if not s or s == "" then return out end
    local start = 1
    while true do
        local comma = s:find(",", start, true)
        if not comma then
            out[#out + 1] = s:sub(start)
            break
        end
        out[#out + 1] = s:sub(start, comma - 1)
        start = comma + 1
    end
    return out
end

local function escape_batch_cmd(cmd: string): string
    return (cmd:gsub("\\", "\\\\"):gsub(";", "\\;"))
end

local function split_batch_replies(body: string): { string }
    local out: { string } = {}
    local start = 1
    while true do
        local sep = body:find("\n\n\n", start, true)
        if not sep then
            out[#out + 1] = body:sub(start)
            break
        end
        out[#out + 1] = body:sub(start, sep - 1)
        start = sep + 3
    end
    return out
end

local function is_fullscreen(val: any): boolean
    if val == true then return true end
    local n = tonumber(val)
    return n ~= nil and n > 0
end

local function is_special_workspace(ws: any): boolean
    if type(ws) ~= "table" then return false end
    if ws.type == "special" then return true end
    local id = tonumber(ws.id)
    if id and id < 0 then return true end
    local name = tostring(ws.name or "")
    return name:sub(1, 8) == "special:"
end

local function decode_json_safe(raw: string?): any
    if not raw or raw == "" then return nil end
    local ok, val = pcall(json.decode, raw)
    if ok then return val end
    return nil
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

local function lua_literal(v: any): string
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

function hyprland.request_json(cmd: string, cb: (any, string?) -> ())
    local wire = if cmd:sub(1, 2) == "j/" then cmd else ("j/" .. cmd)
    hyprland.request(wire, function(body: string?, err: string?)
        if err or not body then
            cb(nil, err or "empty response")
            return
        end
        local ok, val = pcall(json.decode, body)
        if not ok then
            cb(nil, "invalid json")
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
        cb(split_batch_replies(body), nil)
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

function hyprland.get_option(name: string, cb: (any, string?) -> ())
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
local monitors_raw_sig = state.signal({} :: { any })
local clients_raw_sig = state.signal({} :: { any })
local workspaces_raw_sig = state.signal({} :: { any })
local devices_raw_sig = state.signal(nil :: any)

local ev_watchers: { [string]: { (string, string) -> () } } = {}
local active_emit: any = nil
local ev_conn: any = nil
local started = false
local refresh_timer: number? = nil
local pending_dirty: { [string]: boolean } = {}
local urgent_addrs: { [string]: boolean } = {}

local raw_monitors: { any } = {}
local raw_workspaces: { any } = {}
local raw_active_workspace: any = nil
local raw_clients: { any } = {}
local raw_active_window: any = nil
local raw_devices: any = nil
local raw_layers: any = nil
local raw_cursor: { x: number, y: number } = { x = 0, y = 0 }
local main_kb_name = ""

local function build_monitor_name_map(): { [number]: string }
    local map: { [number]: string } = {}
    for _, m in ipairs(raw_monitors) do
        local id = tonumber(m.id)
        if id ~= nil then
            map[id] = tostring(m.name or "")
        end
    end
    return map
end

local function build_outputs(): { any }
    local out: { any } = {}
    local specials: { [string]: string } = {}
    local focused_mon = ""

    for _, m in ipairs(raw_monitors) do
        local name = tostring(m.name or "")
        local w = tonumber(m.width) or 0
        local h = tonumber(m.height) or 0
        local rr = tonumber(m.refreshRate) or 0
        local active_ws = 0
        if type(m.activeWorkspace) == "table" then
            active_ws = tonumber(m.activeWorkspace.id) or 0
        end
        local is_focused = m.focused == true
        if is_focused then
            focused_mon = name
        end
        if type(m.specialWorkspace) == "table" then
            local sname = tostring(m.specialWorkspace.name or "")
            if sname ~= "" then
                specials[name] = sname
            end
        end

        local usable: any = nil
        if type(m.reserved) == "table" then
            local left = tonumber(m.reserved[1]) or 0
            local top = tonumber(m.reserved[2]) or 0
            local right = tonumber(m.reserved[3]) or 0
            local bottom = tonumber(m.reserved[4]) or 0
            usable = {
                x = left,
                y = top,
                width = math.max(0, w - left - right),
                height = math.max(0, h - top - bottom),
            }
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
            modes = if type(m.availableModes) == "table" then m.availableModes else {},
            transform = tonumber(m.transform) or 0,
            usable = usable,
        }
    end

    focused_mon_sig:set(focused_mon)
    special_sig:set(specials)
    return out
end

local function build_workspaces(): { any }
    local visible_ids: { [number]: boolean } = {}
    local visible_names: { [string]: boolean } = {}
    for _, m in ipairs(raw_monitors) do
        if type(m.activeWorkspace) == "table" then
            local aid = tonumber(m.activeWorkspace.id)
            if aid then visible_ids[aid] = true end
            local aname = tostring(m.activeWorkspace.name or "")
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
    for _, c in ipairs(raw_clients) do
        local addr = norm_addr(c.address)
        if urgent_addrs[addr] and type(c.workspace) == "table" then
            local wid = tonumber(c.workspace.id)
            if wid then urgent_ws_ids[wid] = true end
        end
    end

    local out: { any } = {}
    for _, w in ipairs(raw_workspaces) do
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

    table.sort(out, function(a, b)
        if a.id ~= b.id then return a.id < b.id end
        return a.name < b.name
    end)
    return out
end

local function build_windows(): ({ any }, any)
    local mon_names = build_monitor_name_map()
    local active_addr = ""
    if type(raw_active_window) == "table" and raw_active_window.address then
        active_addr = norm_addr(raw_active_window.address)
    end

    local out: { any } = {}
    for _, c in ipairs(raw_clients) do
        local addr = norm_addr(c.address)
        local ws_id: number? = nil
        if type(c.workspace) == "table" then
            ws_id = tonumber(c.workspace.id)
        end
        local tag: string? = nil
        if type(c.tags) == "table" and #c.tags > 0 then
            tag = tostring(c.tags[1])
        end
        local at = if type(c.at) == "table" then c.at else nil
        local sz = if type(c.size) == "table" then c.size else nil
        local mon_id = tonumber(c.monitor)

        out[#out + 1] = {
            id = addr,
            app_id = tostring(c.class or c.initialClass or ""),
            title = tostring(c.title or c.initialTitle or ""),
            icon = "",
            tag = tag,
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

    local active: any = nil
    if type(raw_active_window) == "table" and active_addr ~= "" then
        local tag: string? = nil
        if type(raw_active_window.tags) == "table" and #raw_active_window.tags > 0 then
            tag = tostring(raw_active_window.tags[1])
        end
        active = {
            id = active_addr,
            title = tostring(raw_active_window.title or raw_active_window.initialTitle or ""),
            app_id = tostring(raw_active_window.class or raw_active_window.initialClass or ""),
            icon = "",
            tag = tag,
            workspace = if type(raw_active_window.workspace) == "table"
                then tonumber(raw_active_window.workspace.id)
                else nil,
            floating = raw_active_window.floating == true,
            fullscreen = is_fullscreen(raw_active_window.fullscreen),
        }
    end

    return out, active
end

local function build_keyboard(): any
    if type(raw_devices) ~= "table" or type(raw_devices.keyboards) ~= "table" then
        return { layouts = {}, variants = {}, current = 0, name = "" }
    end

    local picked: any = nil
    for _, k in ipairs(raw_devices.keyboards) do
        if k.main == true then
            picked = k
            break
        end
    end
    if not picked then
        picked = raw_devices.keyboards[1]
    end
    if not picked then
        return { layouts = {}, variants = {}, current = 0, name = "" }
    end

    main_kb_name = tostring(picked.name or "")
    local layouts = split_csv(picked.layout)
    local variants = split_csv(picked.variant)
    local cur = tonumber(picked.active_layout_index) or 0
    local keymap = tostring(picked.active_keymap or "")
    return {
        layouts = layouts,
        variants = variants,
        current = cur,
        name = if keymap ~= "" then keymap else tostring(layouts[cur + 1] or ""),
    }
end

local function build_layers(): { any }
    local out: { any } = {}
    if type(raw_layers) ~= "table" then return out end
    for mon_name, mon_data in pairs(raw_layers) do
        if type(mon_data) == "table" and type(mon_data.levels) == "table" then
            for level_key, list in pairs(mon_data.levels) do
                if type(list) == "table" then
                    local layer_name = LAYER_NAMES[tostring(level_key)] or tostring(level_key)
                    for _, item in ipairs(list) do
                        out[#out + 1] = {
                            address = norm_addr(item.address),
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
    return out
end

local function emit_snapshot()
    if not active_emit or not active_emit.snapshot then return end
    active_emit.snapshot({
        monitors = raw_monitors,
        workspaces = raw_workspaces,
        active_workspace = raw_active_workspace,
        clients = raw_clients,
        active_window = raw_active_window,
        devices = raw_devices,
        layers = raw_layers,
        cursor = raw_cursor,
        submap = submap_sig:peek(),
    })
end

local function flush_refresh()
    refresh_timer = nil
    local dirty = pending_dirty
    pending_dirty = {}

    local cmds: { string } = {}
    local slots: { string } = {}
    local function add(slot: string, cmd: string)
        slots[#slots + 1] = slot
        cmds[#cmds + 1] = cmd
    end

    if dirty.monitors then add("monitors", "j/monitors all") end
    if dirty.workspaces then
        add("workspaces", "j/workspaces")
        add("activeworkspace", "j/activeworkspace")
    end
    if dirty.clients then
        add("clients", "j/clients")
        add("activewindow", "j/activewindow")
    end
    if dirty.devices then add("devices", "j/devices") end
    if dirty.layers then add("layers", "j/layers") end
    if dirty.cursor then add("cursor", "j/cursorpos") end
    if dirty.submap then add("submap", "j/submap") end

    if #cmds == 0 then return end

    hyprland.batch(cmds, function(replies: { string }?, err: string?)
        if err or not replies then return end

        local changed_monitors = false
        local changed_workspaces = false
        local changed_clients = false
        local changed_devices = false
        local changed_layers = false
        local changed_cursor = false

        for i, slot in ipairs(slots) do
            local body = replies[i]
            if slot == "monitors" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_monitors = v
                    monitors_raw_sig:set(v)
                    changed_monitors = true
                end
            elseif slot == "workspaces" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_workspaces = v
                    workspaces_raw_sig:set(v)
                    changed_workspaces = true
                end
            elseif slot == "activeworkspace" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_active_workspace = v
                    changed_workspaces = true
                end
            elseif slot == "clients" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_clients = v
                    clients_raw_sig:set(v)
                    changed_clients = true
                end
            elseif slot == "activewindow" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_active_window = v
                    changed_clients = true
                end
            elseif slot == "devices" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_devices = v
                    devices_raw_sig:set(v)
                    changed_devices = true
                end
            elseif slot == "layers" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_layers = v
                    changed_layers = true
                end
            elseif slot == "cursor" then
                local v = decode_json_safe(body)
                if type(v) == "table" then
                    raw_cursor = {
                        x = tonumber(v.x) or 0,
                        y = tonumber(v.y) or 0,
                    }
                    changed_cursor = true
                end
            elseif slot == "submap" then
                local v = decode_json_safe(body)
                if type(v) == "string" then
                    submap_sig:set(if v == "default" then "" else v)
                end
            end
        end

        state.batch(function()
            if changed_monitors then
                local outs = build_outputs()
                if active_emit and active_emit.outputs then active_emit.outputs(outs) end
            end
            if changed_workspaces or changed_monitors or changed_clients then
                if active_emit and active_emit.workspaces then active_emit.workspaces(build_workspaces()) end
            end
            if changed_clients or changed_monitors then
                local wins, active = build_windows()
                if active_emit and active_emit.windows then active_emit.windows(wins) end
                if active_emit and active_emit.active_window then active_emit.active_window(active) end
            end
            if changed_devices then
                if active_emit and active_emit.keyboard then active_emit.keyboard(build_keyboard()) end
            end
            if changed_layers then
                if active_emit and active_emit.layers then active_emit.layers(build_layers()) end
            end
            if changed_cursor then
                if active_emit and active_emit.cursor then active_emit.cursor(raw_cursor) end
            end
            emit_snapshot()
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
        local id = time.after(15, flush_refresh)
        refresh_timer = id
    end
end

local function refresh_all(immediate: boolean?)
    schedule_refresh({
        monitors = true,
        workspaces = true,
        clients = true,
        devices = true,
        layers = true,
        cursor = true,
        submap = true,
    }, immediate)
end

local function fire_watchers(name: string, data: string)
    local specific = ev_watchers[name]
    if specific then
        for _, cb in ipairs(table.clone(specific)) do
            pcall(cb, data, name)
        end
    end
    local wildcard = ev_watchers["*"]
    if wildcard then
        for _, cb in ipairs(table.clone(wildcard)) do
            pcall(cb, data, name)
        end
    end
end

local function handle_s2_event(name: string, data: string)
    fire_watchers(name, data)

    if name == "submap" then
        submap_sig:set(if data == "default" then "" else data)
    elseif name == "activespecial" then
        local comma = data:find(",", 1, true)
        if comma then
            local ws_name = data:sub(1, comma - 1)
            local mon_name = data:sub(comma + 1)
            local next_map = table.clone(special_sig:peek())
            next_map[mon_name] = if ws_name ~= "" then ws_name else nil
            special_sig:set(next_map)
        end
        schedule_refresh({ monitors = true })
    elseif name == "activespecialv2" then
        local first = data:find(",", 1, true)
        local second = if first then data:find(",", first + 1, true) else nil
        if first and second then
            local ws_name = data:sub(first + 1, second - 1)
            local mon_name = data:sub(second + 1)
            local next_map = table.clone(special_sig:peek())
            next_map[mon_name] = if ws_name ~= "" then ws_name else nil
            special_sig:set(next_map)
        end
        schedule_refresh({ monitors = true })
    elseif name == "focusedmon" or name == "focusedmonv2" then
        local comma = data:find(",", 1, true)
        if comma then
            focused_mon_sig:set(data:sub(1, comma - 1))
        end
        schedule_refresh({ monitors = true, workspaces = true, clients = true })
    elseif name == "workspace" or name == "workspacev2"
        or name == "createworkspace" or name == "createworkspacev2"
        or name == "destroyworkspace" or name == "destroyworkspacev2"
        or name == "moveworkspace" or name == "moveworkspacev2"
        or name == "renameworkspace"
    then
        schedule_refresh({ monitors = true, workspaces = true, clients = true })
    elseif name == "activewindowv2" then
        local addr = norm_addr(data)
        if addr ~= "" then urgent_addrs[addr] = nil end
        schedule_refresh({ clients = true, workspaces = true })
    elseif name == "closewindow" then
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
        for _, c in ipairs(raw_clients) do
            if norm_addr(c.address) == addr then
                app_id = tostring(c.class or c.initialClass or "")
                title = tostring(c.title or c.initialTitle or "")
                if type(c.workspace) == "table" then
                    ws_id = tonumber(c.workspace.id)
                end
                break
            end
        end
        if active_emit and active_emit.bell then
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
        refresh_all(false)
    end
end

local function ensure_started()
    if started then return end
    local _, s2 = socket_paths()
    if not s2 then return end
    started = true

    if fs.exists(s2) then
        local buf = ""
        ev_conn = ipc.connect(s2, {
            data = function(chunk: string)
                buf ..= chunk
                while true do
                    local nl = buf:find("\n", 1, true)
                    if not nl then break end
                    local line = buf:sub(1, nl - 1)
                    buf = buf:sub(nl + 1)
                    if line:sub(-1) == "\r" then
                        line = line:sub(1, -2)
                    end
                    local sep = line:find(">>", 1, true)
                    if sep then
                        handle_s2_event(line:sub(1, sep - 1), line:sub(sep + 2))
                    end
                end
            end,
            close = function()
                ev_conn = nil
            end,
        })
    end

    refresh_all(true)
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

function hyprland.connect(emit: any): any
    active_emit = emit
    if started then
        state.batch(function()
            if emit.outputs then emit.outputs(build_outputs()) end
            if emit.workspaces then emit.workspaces(build_workspaces()) end
            local wins, active = build_windows()
            if emit.windows then emit.windows(wins) end
            if emit.active_window then emit.active_window(active) end
            if emit.keyboard then emit.keyboard(build_keyboard()) end
            if emit.layers then emit.layers(build_layers()) end
            if emit.cursor then emit.cursor(raw_cursor) end
            emit_snapshot()
        end)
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
        configure_output = function(name: string, opts: { [string]: any })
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
        dispatch = function(cmd: string, ...: any)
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
            refresh_all(true)
        end,
        close = function()
            if refresh_timer then
                time.cancel(refresh_timer)
                refresh_timer = nil
            end
            if ev_conn then
                ev_conn:close()
                ev_conn = nil
            end
            started = false
            active_emit = nil
        end,
    }
end

return hyprland

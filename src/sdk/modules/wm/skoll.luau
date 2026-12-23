--!strict

local _, req = ...
local ipc = req("@hati/ipc")
local json = req("@hati/json")
local fs = req("@hati/fs")

local skoll = {}

local function socket_paths(): (string?, string?)
    local sock = fs.env("SKOLL_SOCKET")
    if not sock or sock == "" then return nil, nil end
    local ev = fs.env("SKOLL_EVENT_SOCKET")
    if not ev or ev == "" then
        ev = sock:gsub("%.sock$", ".events")
    end
    return sock, ev
end

function skoll.available(): boolean
    local sock = socket_paths()
    return sock ~= nil and fs.exists(sock)
end

local function build_workspaces(snap: any): { any }
    local ws_obj = if type(snap.workspaces) == "table" then snap.workspaces else {}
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

    local out: { any } = {}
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
    table.sort(out, function(a, b) return a.id < b.id end)
    return out
end

local function build_windows(snap: any): ({ any }, any)
    local out: { any } = {}
    local focused_win: any = nil
    if type(snap.windows) == "table" then
        for _, w in ipairs(snap.windows) do
            local item = {
                id = tostring(w.id or ""),
                app_id = tostring(w.appId or ""),
                title = tostring(w.title or ""),
                icon = tostring(w.icon or ""),
                tag = tostring(w.tag or ""),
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
    local active: any = nil
    if type(aw) == "table" then
        active = {
            id = if focused_win then focused_win.id else "",
            title = tostring(aw.title or ""),
            app_id = tostring(aw.appId or ""),
            icon = tostring(aw.icon or ""),
            tag = tostring(aw.tag or ""),
            workspace = if focused_win then focused_win.workspace else nil,
            floating = if focused_win then focused_win.floating else false,
            fullscreen = if focused_win then focused_win.fullscreen else false,
        }
    end
    return out, active
end

local function build_outputs(snap: any): { any }
    local out: { any } = {}
    if type(snap.outputs) ~= "table" then return out end
    for _, o in ipairs(snap.outputs) do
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
            modes = if type(o.modes) == "table" then o.modes else {},
            transform = tonumber(o.transform) or 0,
            usable = o.usable,
        }
    end
    return out
end

local function build_keyboard(snap: any): any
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

function skoll.connect(emit: any): any
    local sock, ev_sock = socket_paths()
    local conn: any = nil
    local ev_conn: any = nil
    local last_kb = { layouts = {}, variants = {}, current = 0, name = "" }

    local function send_cmd(payload: { [string]: any })
        local line = json.encode(payload) .. "\n"
        if conn then
            conn:write(line)
            return
        end
        if not sock or not fs.exists(sock) then return end
        local tmp = ipc.connect(sock, {})
        if tmp then
            tmp:write(line)
            tmp:close()
        end
    end

    if sock and fs.exists(sock) then
        local buf = ""
        conn = ipc.connect(sock, {
            data = function(chunk: string)
                buf ..= chunk
                while true do
                    local nl = buf:find("\n", 1, true)
                    if not nl then break end
                    local line = buf:sub(1, nl - 1)
                    buf = buf:sub(nl + 1)
                    if #line > 0 then
                        local ok, snap = pcall(json.decode, line)
                        if ok and type(snap) == "table" then
                            local wins, active = build_windows(snap)
                            last_kb = build_keyboard(snap)
                            emit.workspaces(build_workspaces(snap))
                            emit.windows(wins)
                            emit.active_window(active)
                            emit.outputs(build_outputs(snap))
                            emit.keyboard(last_kb)
                            if type(snap.cursor) == "table" then
                                emit.cursor({
                                    x = tonumber(snap.cursor.x) or 0,
                                    y = tonumber(snap.cursor.y) or 0,
                                })
                            end
                            if type(snap.layers) == "table" then
                                emit.layers(snap.layers)
                            end
                            emit.snapshot(snap)
                        end
                    end
                end
            end,
            close = function()
                conn = nil
            end,
        })
    end

    if ev_sock and fs.exists(ev_sock) then
        local ev_buf = ""
        ev_conn = ipc.connect(ev_sock, {
            data = function(chunk: string)
                ev_buf ..= chunk
                while true do
                    local nl = ev_buf:find("\n", 1, true)
                    if not nl then break end
                    local line = ev_buf:sub(1, nl - 1)
                    ev_buf = ev_buf:sub(nl + 1)
                    if #line > 0 then
                        local ok, ev = pcall(json.decode, line)
                        if ok and type(ev) == "table" and ev.event == "bell" then
                            emit.bell({
                                app_id = if ev.appId then tostring(ev.appId) else nil,
                                title = if ev.title then tostring(ev.title) else nil,
                                workspace = tonumber(ev.workspace),
                            })
                        end
                    end
                end
            end,
            close = function()
                ev_conn = nil
            end,
        })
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
        configure_output = function(name: string, opts: { [string]: any })
            local payload: { [string]: any } = { cmd = "output", name = name }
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
        dispatch = function(cmd: string, arg: any?)
            if cmd == "reload" or cmd == "exit" then
                send_cmd({ cmd = cmd })
            elseif cmd == "focus-window" or cmd == "close-window" then
                send_cmd({ cmd = cmd, id = tostring(arg or "") })
            elseif cmd == "keyboard" then
                send_cmd({ cmd = "keyboard", layout = tonumber(arg) or 0 })
            elseif type(arg) == "table" and cmd == "raw" then
                send_cmd(arg)
            else
                local payload: { [string]: any } = { cmd = "dispatch", action = cmd }
                if arg ~= nil then payload.arg = arg end
                send_cmd(payload)
            end
        end,
        refresh = function()
            -- Skoll pushes snapshots automatically on state changes.
        end,
        close = function()
            if conn then conn:close(); conn = nil end
            if ev_conn then ev_conn:close(); ev_conn = nil end
        end,
    }
end

return skoll

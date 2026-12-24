--!strict

local _, req = ...
local dbus = req("@hati/dbus")
local fs = req("@hati/fs")
local net = req("@hati/net")
local state = req("@hati/state")
local time = req("@hati/time")

export type Player = {
    active: boolean,
    name: string,
    status: string,
    playing: boolean,
    title: string,
    clean_title: string,
    artist: string,
    art_url: string,
    art_path: string,
    position_s: number,
    position_ts: number,
    length_s: number,
    volume: number,
    track_id: string,
}

local PREFIX = "org.mpris.MediaPlayer2."
local PLAYER_PATH = "/org/mpris/MediaPlayer2"
local PLAYER_IFACE = "org.mpris.MediaPlayer2.Player"
local PROPS_IFACE = "org.freedesktop.DBus.Properties"
local MAX_CACHED_COVERS = 48

local function clean_music_title(raw: string): string
    if raw == "" then
        return ""
    end
    local s = raw:gsub("%s*%b()", ""):gsub("%s*%b[]", "")
    s = s:gsub("^%s+", ""):gsub("%s+$", "")
    return if s ~= "" then s else raw
end

local function hash_url(url: string): string
    local h1 = 5381
    local h2 = 2166136261
    for i = 1, #url do
        local b = string.byte(url, i)
        h1 = (h1 * 33 + b) % 4294967296
        h2 = (bit32.bxor(h2, b) * 16777619) % 4294967296
    end
    return string.format("%08x%08x", h1, h2)
end

local function empty_state(): Player
    return {
        active = false,
        name = "",
        status = "Stopped",
        playing = false,
        title = "",
        clean_title = "",
        artist = "",
        art_url = "",
        art_path = "",
        position_s = 0,
        position_ts = 0,
        length_s = 0,
        volume = 1,
        track_id = "",
    }
end

local function ensure_dir(path: string)
    if fs.exists(path) then
        return
    end
    local acc = ""
    for part in path:gmatch("[^/]+") do
        acc = acc .. "/" .. part
        if not fs.exists(acc) then
            fs.mkdir(acc)
        end
    end
end

local function format_time(seconds: number): string
    local total = math.max(0, math.floor(seconds))
    local hours = math.floor(total / 3600)
    local mins = math.floor((total % 3600) / 60)
    local secs = total % 60
    if hours > 0 then
        return string.format("%d:%02d:%02d", hours, mins, secs)
    end
    return string.format("%d:%02d", mins, secs)
end

local player_sig = state.signal(nil :: Player?)
local data_sig = state.signal(empty_state())
local players_sig = state.signal({} :: { Player })

local ok_bus, bus_obj = pcall(dbus.session)
if not ok_bus or not bus_obj then
    local noop = function() end
    return {
        player = state.lazy(player_sig, noop),
        data = state.lazy(data_sig, noop),
        players = state.lazy(players_sig, noop),
        watch = function(callback: (any) -> ())
            callback(nil)
            return noop
        end,
        play_pause = function() return false end,
        next = function() return false end,
        previous = function() return false end,
        current = function() return nil end,
        set_volume = noop,
        seek_ratio = noop,
        format_time = format_time,
        start = noop,
        stop = noop,
    }
end

local bus: any = bus_obj
local running = false
local poll_timer: number? = nil
local refresh_timer: number? = nil
local stop_props_watch: (() -> ())? = nil
local stop_owner_watch: (() -> ())? = nil
local downloading: { [string]: boolean } = {}
local art_cache: { [string]: string } = {}
local seek_guard_until: { [string]: number } = {}
local vol_guard_until: { [string]: number } = {}

local function sync_primary(primary: Player?)
    if primary ~= nil and primary.active then
        data_sig:set(primary)
        player_sig:set(table.clone(primary))
    else
        if data_sig:peek().active then
            data_sig:set(empty_state())
        end
        if player_sig:peek() ~= nil then
            player_sig:set(nil)
        end
    end
end

local function update_player_state(name: string, fn: (Player) -> ())
    local list = players_sig:peek()
    local next_list: { Player } = {}
    local changed = false
    for _, p in ipairs(list) do
        if p.name == name then
            local copy = table.clone(p)
            fn(copy)
            next_list[#next_list + 1] = copy
            changed = true
        else
            next_list[#next_list + 1] = p
        end
    end
    if changed then
        players_sig:set(next_list)
    end
    local cur = data_sig:peek()
    if cur.active and cur.name == name then
        local copy = table.clone(cur)
        fn(copy)
        sync_primary(copy)
    end
end

local function art_cache_dir(): string
    local runtime_dir = fs.env("XDG_RUNTIME_DIR")
    if runtime_dir ~= nil and runtime_dir ~= "" then
        return runtime_dir .. "/hati/coverart"
    end
    return "/tmp/hati-coverart"
end

local function prune_art_cache(cache_dir: string, keep_path: string)
    local files = fs.list(cache_dir)
    if type(files) ~= "table" or #files <= MAX_CACHED_COVERS then
        return
    end
    local entries: { { path: string, mtime: number } } = {}
    for _, name in ipairs(files) do
        local full = cache_dir .. "/" .. name
        if full ~= keep_path then
            local st = fs.stat(full)
            entries[#entries + 1] = {
                path = full,
                mtime = if st ~= nil then st.mtime else 0,
            }
        end
    end
    table.sort(entries, function(a, b)
        return a.mtime < b.mtime
    end)
    local to_remove = #files - MAX_CACHED_COVERS
    for i = 1, math.min(to_remove, #entries) do
        fs.remove(entries[i].path)
    end
end

local function resolve_art_path(url: string): string
    if url == "" then
        return ""
    end
    if url:sub(1, 7) == "file://" then
        local local_path = url:sub(8)
        return (local_path:gsub("%%(%x%x)", function(hex: string)
            return string.char(tonumber(hex, 16) or 32)
        end))
    end
    if url:sub(1, 1) == "/" then
        return url
    end
    if art_cache[url] ~= nil and fs.exists(art_cache[url]) then
        return art_cache[url]
    end
    if url:sub(1, 7) == "http://" or url:sub(1, 8) == "https://" then
        local cache_dir = art_cache_dir()
        ensure_dir(cache_dir)
        local target = cache_dir .. "/" .. hash_url(url)
        if fs.exists(target) then
            art_cache[url] = target
            return target
        end
        if not downloading[url] then
            downloading[url] = true
            net.get(url, function(ok: boolean, res: any)
                downloading[url] = nil
                if
                    ok
                    and type(res) == "table"
                    and res.status >= 200
                    and res.status < 300
                    and type(res.body) == "string"
                    and #res.body > 0
                    and fs.write(target, res.body)
                then
                    art_cache[url] = target
                    prune_art_cache(cache_dir, target)
                    local list = players_sig:peek()
                    local next_list: { Player } = {}
                    local changed = false
                    for _, p in ipairs(list) do
                        if p.art_url == url and p.art_path ~= target then
                            local copy = table.clone(p)
                            copy.art_path = target
                            next_list[#next_list + 1] = copy
                            changed = true
                        else
                            next_list[#next_list + 1] = p
                        end
                    end
                    if changed then
                        players_sig:set(next_list)
                    end
                    local cur = data_sig:peek()
                    if cur.art_url == url and cur.art_path ~= target then
                        local updated = table.clone(cur)
                        updated.art_path = target
                        sync_primary(updated)
                    end
                end
            end)
        end
    end
    return ""
end

local function poll_positions()
    local list = players_sig:peek()
    for _, p in ipairs(list) do
        if p.active and p.playing and p.name ~= "" then
            local target_name = p.name
            bus:call(target_name, PLAYER_PATH, PROPS_IFACE, "Get", { PLAYER_IFACE, "Position" }, function(ok: boolean, res: any)
                if not ok or type(res) ~= "table" then
                    return
                end
                local pos_us = tonumber(res[1])
                if pos_us == nil then
                    return
                end
                if os.clock() < (seek_guard_until[target_name] or 0) then
                    return
                end
                local next_pos = math.max(0, pos_us / 1000000)
                update_player_state(target_name, function(st)
                    if math.abs(next_pos - st.position_s) > 0.05 or st.position_ts == 0 then
                        st.position_s = next_pos
                        st.position_ts = os.clock()
                    end
                end)
            end)
        end
    end
end

local function filter_duplicates(list: { Player }): { Player }
    local out: { Player } = {}
    local used: { [number]: boolean } = {}
    for i = 1, #list do
        if not used[i] then
            local p1 = list[i]
            local group = { i }
            for j = i + 1, #list do
                if not used[j] then
                    local p2 = list[j]
                    local same_title = p1.title ~= "" and p2.title ~= ""
                        and (p1.title:find(p2.title, 1, true) ~= nil or p2.title:find(p1.title, 1, true) ~= nil)
                    if same_title then
                        group[#group + 1] = j
                    end
                end
            end
            local chosen = group[1]
            for _, idx in ipairs(group) do
                used[idx] = true
                if list[idx].art_url ~= "" and list[chosen].art_url == "" then
                    chosen = idx
                end
            end
            out[#out + 1] = list[chosen]
        end
    end
    return out
end

local function refresh_players_from_dbus()
    bus:call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", {}, function(ok: boolean, res: any)
        if not ok or type(res) ~= "table" or type(res[1]) ~= "table" then
            return
        end
        local found: { string } = {}
        for _, name in ipairs(res[1]) do
            if type(name) == "string" and name:sub(1, #PREFIX) == PREFIX and name ~= "org.mpris.MediaPlayer2.playerctld" then
                found[#found + 1] = name
            end
        end
        if #found == 0 then
            if #players_sig:peek() > 0 then
                players_sig:set({})
            end
            sync_primary(nil)
            return
        end

        table.sort(found)
        local prev_by_name: { [string]: Player } = {}
        for _, p in ipairs(players_sig:peek()) do
            prev_by_name[p.name] = p
        end

        local pending = #found
        local by_name: { [string]: Player } = {}
        for _, name in ipairs(found) do
            bus:call(name, PLAYER_PATH, PROPS_IFACE, "GetAll", { PLAYER_IFACE }, function(gok: boolean, gres: any)
                if gok and type(gres) == "table" and type(gres[1]) == "table" then
                    local props = gres[1]
                    local meta = if type(props.Metadata) == "table" then props.Metadata else {}
                    local artist_raw = meta["xesam:artist"]
                    local artist = if type(artist_raw) == "string"
                        then artist_raw
                        elseif type(artist_raw) == "table" then table.concat(artist_raw, ", ")
                        else ""
                    local title = if type(meta["xesam:title"]) == "string" then meta["xesam:title"] else ""
                    local status = if type(props.PlaybackStatus) == "string" then props.PlaybackStatus else "Stopped"
                    local art_url = if type(meta["mpris:artUrl"]) == "string" then meta["mpris:artUrl"] else ""
                    local tid = if type(meta["mpris:trackid"]) == "string" and meta["mpris:trackid"]:sub(1, 1) == "/"
                        then meta["mpris:trackid"]
                        else ""
                    local pos_us = tonumber(props.Position)
                    local len_us = tonumber(meta["mpris:length"])
                    local vol_raw = tonumber(props.Volume)

                    local prev = prev_by_name[name]
                    local now = os.clock()
                    local keep_pos = (seek_guard_until[name] or 0) > now and prev ~= nil
                    local keep_vol = (vol_guard_until[name] or 0) > now and prev ~= nil

                    local pos_s = if keep_pos and prev ~= nil
                        then prev.position_s
                        elseif pos_us ~= nil then math.max(0, pos_us / 1000000)
                        elseif prev ~= nil then prev.position_s
                        else 0
                    local pos_ts = if keep_pos and prev ~= nil
                        then prev.position_ts
                        elseif pos_us ~= nil then now
                        elseif prev ~= nil then prev.position_ts
                        else 0
                    local len_s = if len_us ~= nil and len_us > 0
                        then math.floor(len_us / 1000000)
                        elseif prev ~= nil and prev.title == title then prev.length_s
                        else 0
                    local vol = if keep_vol and prev ~= nil
                        then prev.volume
                        elseif vol_raw ~= nil then math.clamp(vol_raw, 0, 1)
                        elseif prev ~= nil then prev.volume
                        else 1

                    by_name[name] = {
                        active = true,
                        name = name,
                        status = status,
                        playing = status == "Playing",
                        title = title,
                        clean_title = clean_music_title(title),
                        artist = artist,
                        art_url = art_url,
                        art_path = resolve_art_path(art_url),
                        position_s = pos_s,
                        position_ts = pos_ts,
                        length_s = len_s,
                        volume = vol,
                        track_id = if tid ~= "" then tid elseif prev ~= nil then prev.track_id else "",
                    }
                end

                pending -= 1
                if pending == 0 then
                    local ordered: { Player } = {}
                    for _, n in ipairs(found) do
                        local item = by_name[n]
                        if item ~= nil then
                            ordered[#ordered + 1] = item
                        end
                    end

                    local meaningful = filter_duplicates(ordered)
                    if #meaningful == 0 then
                        if #players_sig:peek() > 0 then
                            players_sig:set({})
                        end
                        sync_primary(nil)
                        return
                    end

                    players_sig:set(meaningful)

                    local cur_name = data_sig:peek().name
                    local primary: Player? = nil
                    for _, p in ipairs(meaningful) do
                        if p.name == cur_name and p.playing then
                            primary = p
                            break
                        end
                    end
                    if primary == nil then
                        for _, p in ipairs(meaningful) do
                            if p.playing then
                                primary = p
                                break
                            end
                        end
                    end
                    if primary == nil then
                        for _, p in ipairs(meaningful) do
                            if p.name == cur_name then
                                primary = p
                                break
                            end
                        end
                    end
                    if primary == nil then
                        primary = meaningful[1]
                    end
                    sync_primary(primary)
                end
            end)
        end
    end)
end

local function schedule_refresh(delay_ms: number?)
    if refresh_timer ~= nil then
        time.cancel(refresh_timer)
    end
    refresh_timer = time.after(delay_ms or 60, function()
        refresh_timer = nil
        refresh_players_from_dbus()
    end)
end

local function start_watcher()
    if running then
        return
    end
    running = true
    stop_props_watch = bus:on(nil, PLAYER_PATH, PROPS_IFACE, "PropertiesChanged", function(args: any)
        if type(args) == "table" and args[1] == PLAYER_IFACE then
            schedule_refresh(60)
        end
    end)
    stop_owner_watch = bus:on("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged", function(args: any)
        if type(args) == "table" and type(args[1]) == "string" and args[1]:sub(1, #PREFIX) == PREFIX then
            schedule_refresh(80)
        end
    end)
    refresh_players_from_dbus()
    poll_timer = time.every(1000, function()
        local list = players_sig:peek()
        local any_playing = false
        for _, p in ipairs(list) do
            if p.playing then
                any_playing = true
                break
            end
        end
        if any_playing then
            poll_positions()
        end
    end)
end

local function find_player(player_name: string?): Player?
    local target = player_name
    if target == nil or target == "" then
        local cur = data_sig:peek()
        return if cur.active then cur else nil
    end
    for _, p in ipairs(players_sig:peek()) do
        if p.name == target then
            return p
        end
    end
    return nil
end

local function send_cmd(member: string, player_name: string?): boolean
    start_watcher()
    local target = find_player(player_name)
    if target == nil or target.name == "" then
        return false
    end
    bus:call(target.name, PLAYER_PATH, PLAYER_IFACE, member, {}, function()
        schedule_refresh(120)
    end)
    return true
end

local mpris = {}

mpris.player = state.lazy(player_sig, start_watcher)
mpris.data = state.lazy(data_sig, start_watcher)
mpris.players = state.lazy(players_sig, start_watcher)
mpris.format_time = format_time

function mpris.play_pause(player_name: string?): boolean
    return send_cmd("PlayPause", player_name)
end

function mpris.next(player_name: string?): boolean
    return send_cmd("Next", player_name)
end

function mpris.previous(player_name: string?): boolean
    return send_cmd("Previous", player_name)
end

function mpris.set_volume(vol: number, player_name: string?)
    start_watcher()
    local target = find_player(player_name)
    if target == nil or target.name == "" then
        return
    end
    local clamped = math.clamp(vol, 0, 1)
    if math.abs(clamped - target.volume) < 0.005 then
        return
    end
    local tname = target.name
    vol_guard_until[tname] = os.clock() + 0.35
    update_player_state(tname, function(st)
        st.volume = clamped
    end)
    bus:call_typed(
        tname,
        PLAYER_PATH,
        PROPS_IFACE,
        "Set",
        "ssv",
        { PLAYER_IFACE, "Volume", { signature = "d", value = clamped } },
        function() end
    )
end

function mpris.seek_ratio(ratio: number, player_name: string?)
    start_watcher()
    local target = find_player(player_name)
    if target == nil or target.name == "" or target.length_s <= 0 then
        return
    end
    local clamped = math.clamp(ratio, 0, 1)
    local target_s = clamped * target.length_s
    local target_us = math.floor(target_s * 1000000)
    local delta_us = math.floor((target_s - target.position_s) * 1000000)
    local tname = target.name
    seek_guard_until[tname] = os.clock() + 0.35

    local function send_relative_seek()
        bus:call_typed(tname, PLAYER_PATH, PLAYER_IFACE, "Seek", "x", { delta_us }, function()
            time.after(150, poll_positions)
        end)
    end

    if target.track_id ~= "" then
        bus:call_typed(
            tname,
            PLAYER_PATH,
            PLAYER_IFACE,
            "SetPosition",
            "ox",
            { target.track_id, target_us },
            function(ok: boolean)
                if ok then
                    time.after(150, poll_positions)
                else
                    send_relative_seek()
                end
            end
        )
    else
        send_relative_seek()
    end

    update_player_state(tname, function(st)
        st.position_s = target_s
        st.position_ts = os.clock()
    end)
end

function mpris.start()
    start_watcher()
end

function mpris.stop()
    running = false
    if stop_props_watch ~= nil then
        stop_props_watch()
        stop_props_watch = nil
    end
    if stop_owner_watch ~= nil then
        stop_owner_watch()
        stop_owner_watch = nil
    end
    if poll_timer ~= nil then
        time.cancel(poll_timer)
        poll_timer = nil
    end
    if refresh_timer ~= nil then
        time.cancel(refresh_timer)
        refresh_timer = nil
    end
end

return mpris

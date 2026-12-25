--!strict

local _, req = ...
local dbus = require("@hati/dbus")
local dbus_util = req("@hati/modules/dbus_util")
local fs = require("@hati/fs")
local net = require("@hati/net")
local state = require("@hati/state")
local time = require("@hati/time")

export type Player = {
    active: boolean,
    name: string,
    status: string,
    playing: boolean,
    title: string?,
    clean_title: string?,
    artist: string?,
    art_url: string?,
    art_path: string?,
    position_s: number,
    position_ts: number,
    length_s: number,
    volume: number,
    track_id: string?,
}

local PREFIX = "org.mpris.MediaPlayer2."
local PLAYER_PATH = "/org/mpris/MediaPlayer2"
local PLAYER_IFACE = "org.mpris.MediaPlayer2.Player"
local PROPS_IFACE = dbus_util.PROPS_IFACE
local MAX_CACHED_COVERS = 48

local function clean_music_title(raw: string?): string?
    if raw == nil or raw == "" then
        return nil
    end
    local s = raw:gsub("%s*%b()", ""):gsub("%s*%b[]", "")
    s = s:gsub("^%s+", ""):gsub("%s+$", "")
    return if s ~= "" then s else raw
end

local function norm_title(raw: string?): string
    if raw == nil or raw == "" then
        return ""
    end
    local s = raw:lower():gsub("^%s+", ""):gsub("%s+$", ""):gsub("%s+", " ")
    return s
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
local players_sig = state.signal({} :: { Player })
local available_sig = state.signal(false)

local get_bus = dbus_util.lazy_bus("session")
local bus_ref: dbus.DbusBus? = nil
local running = false
local poll_timer: number? = nil
local refresh_timer: number? = nil
local stop_props_watch: (() -> ())? = nil
local stop_owner_watch: (() -> ())? = nil
local downloading: { [string]: boolean } = {}
local seek_guard_until: { [string]: number } = {}
local vol_guard_until: { [string]: number } = {}

local function sync_primary(primary: Player?)
    if primary ~= nil and primary.active then
        player_sig:set(table.clone(primary))
    elseif player_sig:peek() ~= nil then
        player_sig:set(nil)
    end
end

local function update_players(match: (Player) -> boolean, fn: (Player) -> ())
    local list: { Player } = players_sig:peek()
    local next_list: { Player } = {}
    local changed = false
    for _, p in ipairs(list) do
        if match(p) then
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
    local cur = player_sig:peek()
    if cur ~= nil and match(cur) then
        local copy = table.clone(cur)
        fn(copy)
        sync_primary(copy)
    end
end

local function update_player_state(name: string, fn: (Player) -> ())
    update_players(function(p: Player): boolean
        return p.name == name
    end, fn)
end

local function art_cache_dir(): string
    local runtime_dir = fs.env("XDG_RUNTIME_DIR")
    if runtime_dir ~= nil and runtime_dir ~= "" then
        return runtime_dir .. "/hati/coverart"
    end
    return "/tmp/hati-coverart"
end

local function prune_art_cache(cache_dir: string, keep_path: string)
    local files: { string }? = fs.list(cache_dir)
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
    table.sort(entries, function(a: { mtime: number }, b: { mtime: number })
        return a.mtime < b.mtime
    end)
    local to_remove = #files - MAX_CACHED_COVERS
    for i = 1, math.min(to_remove, #entries) do
        fs.remove(entries[i].path)
    end
end

local function resolve_art_path(url: string?): string?
    if url == nil or url == "" then
        return nil
    end
    if url:sub(1, 7) == "file://" then
        local local_path = url:sub(8)
        local decoded = (local_path:gsub("%%(%x%x)", function(hex: string)
            return string.char(tonumber(hex, 16) or 32)
        end))
        return if #decoded > 0 then decoded else nil
    end
    if url:sub(1, 1) == "/" then
        return url
    end
    if url:sub(1, 7) == "http://" or url:sub(1, 8) == "https://" then
        local cache_dir = art_cache_dir()
        local target = cache_dir .. "/" .. hash_url(url)
        if fs.exists(target) then
            return target
        end
        if not downloading[url] then
            ensure_dir(cache_dir)
            downloading[url] = true
            local queued = net.get(url, function(ok: boolean, res: net.HttpResponse | string)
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
                    prune_art_cache(cache_dir, target)
                    update_players(function(p: Player): boolean
                        return p.art_url == url and p.art_path ~= target
                    end, function(st: Player)
                        st.art_path = target
                    end)
                end
            end)
            if not queued then
                downloading[url] = nil
            end
        end
    end
    return nil
end

local function poll_positions()
    local bus = bus_ref
    if not bus then
        return
    end
    local list: { Player } = players_sig:peek()
    for _, p in ipairs(list) do
        if p.active and p.playing and p.name ~= "" then
            local target_name = p.name
            bus:call(target_name, PLAYER_PATH, PROPS_IFACE, "Get", { PLAYER_IFACE, "Position" }, function(ok: boolean, res: unknown)
                local pos_us = tonumber(dbus_util.first_reply(ok, res))
                if pos_us == nil then
                    return
                end
                if os.clock() < (seek_guard_until[target_name] or 0) then
                    return
                end
                local next_pos = math.max(0, pos_us / 1000000)
                update_player_state(target_name, function(st: Player)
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
            local n1 = norm_title(list[i].title)
            local group = { i }
            if n1 ~= "" then
                for j = i + 1, #list do
                    if not used[j] and norm_title(list[j].title) == n1 then
                        group[#group + 1] = j
                    end
                end
            end
            local chosen = group[1]
            for _, idx in ipairs(group) do
                used[idx] = true
                if list[idx].art_url ~= nil and list[chosen].art_url == nil then
                    chosen = idx
                end
            end
            out[#out + 1] = list[chosen]
        end
    end
    return out
end

local function refresh_players_from_dbus()
    local bus = bus_ref
    if not bus then
        return
    end
    bus:call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", {}, function(ok: boolean, res: unknown)
        local names_raw = dbus_util.first_reply(ok, res)
        if type(names_raw) ~= "table" then
            return
        end
        local found: { string } = {}
        for _, name in ipairs(names_raw :: { unknown }) do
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
        for _, p in ipairs(players_sig:peek() :: { Player }) do
            prev_by_name[p.name] = p
        end

        local pending = #found
        local by_name: { [string]: Player } = {}
        for _, name in ipairs(found) do
            bus:call(name, PLAYER_PATH, PROPS_IFACE, "GetAll", { PLAYER_IFACE }, function(gok: boolean, gres: unknown)
                local props_raw = dbus_util.first_reply(gok, gres)
                if type(props_raw) == "table" then
                    local props = props_raw :: { [string]: unknown }
                    local meta: { [string]: unknown } = if type(props.Metadata) == "table" then props.Metadata :: { [string]: unknown } else {}
                    local artist_raw = meta["xesam:artist"]
                    local artist: string? = nil
                    if type(artist_raw) == "string" and #artist_raw > 0 then
                        artist = artist_raw
                    elseif type(artist_raw) == "table" then
                        local parts: { string } = {}
                        for _, entry in ipairs(artist_raw :: { unknown }) do
                            if type(entry) == "string" and #entry > 0 then
                                parts[#parts + 1] = entry
                            end
                        end
                        if #parts > 0 then
                            artist = table.concat(parts, ", ")
                        end
                    end
                    local title_raw = meta["xesam:title"]
                    local title: string? = if type(title_raw) == "string" and #title_raw > 0 then title_raw else nil
                    local status_raw = props.PlaybackStatus
                    local status = if type(status_raw) == "string" and #status_raw > 0 then status_raw else "Stopped"
                    local art_url_raw = meta["mpris:artUrl"]
                    local art_url: string? = if type(art_url_raw) == "string" and #art_url_raw > 0 then art_url_raw else nil
                    local track_id = meta["mpris:trackid"]
                    local tid: string? = if type(track_id) == "string" and track_id:sub(1, 1) == "/" then track_id else nil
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
                        elseif vol_raw ~= nil then math.clamp(math.floor(vol_raw * 100 + 0.5), 0, 100)
                        elseif prev ~= nil then prev.volume
                        else 100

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
                        track_id = if tid ~= nil then tid elseif prev ~= nil then prev.track_id else nil,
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

                    local cur = player_sig:peek()
                    local cur_name = if cur ~= nil then cur.name else ""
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

local function start_watcher(): (boolean, string?)
    if running then
        return true, nil
    end
    local bus, err = get_bus()
    if not bus then
        return false, err or "dbus session unavailable"
    end
    bus_ref = bus
    running = true
    available_sig:set(true)
    stop_props_watch = bus:on(nil, PLAYER_PATH, PROPS_IFACE, "PropertiesChanged", function(args: { unknown })
        if args[1] == PLAYER_IFACE then
            schedule_refresh(60)
        end
    end)
    stop_owner_watch = bus:on("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged", function(args: { unknown })
        local name = args[1]
        if type(name) == "string" and name:sub(1, #PREFIX) == PREFIX then
            schedule_refresh(80)
        end
    end)
    refresh_players_from_dbus()
    poll_timer = time.every(1000, function()
        local list: { Player } = players_sig:peek()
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
    return true, nil
end

local function on_lazy()
    start_watcher()
end

local function find_player(player_name: string?): Player?
    local target = player_name
    if target == nil or target == "" then
        return player_sig:peek()
    end
    for _, p in ipairs(players_sig:peek() :: { Player }) do
        if p.name == target then
            return p
        end
    end
    return nil
end

local function send_cmd(member: string, player_name: string?): boolean
    start_watcher()
    local bus = bus_ref
    local target = find_player(player_name)
    if not bus or target == nil or target.name == "" then
        return false
    end
    bus:call(target.name, PLAYER_PATH, PLAYER_IFACE, member, {}, function()
        schedule_refresh(120)
    end)
    return true
end

local mpris = {}

mpris.player = state.lazy(player_sig, on_lazy)
mpris.players = state.lazy(players_sig, on_lazy)
mpris.available = state.lazy(available_sig, on_lazy)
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
    local bus = bus_ref
    local target = find_player(player_name)
    if not bus or target == nil or target.name == "" then
        return
    end
    local clamped = math.clamp(math.floor(vol + 0.5), 0, 100)
    if clamped == target.volume then
        return
    end
    local tname = target.name
    vol_guard_until[tname] = os.clock() + 0.35
    update_player_state(tname, function(st: Player)
        st.volume = clamped
    end)
    dbus_util.set_property(
        bus,
        tname,
        PLAYER_PATH,
        PLAYER_IFACE,
        "Volume",
        { signature = "d", value = clamped / 100 }
    )
end

function mpris.seek_ratio(ratio: number, player_name: string?)
    start_watcher()
    local bus = bus_ref
    local target = find_player(player_name)
    if not bus or target == nil or target.name == "" or target.length_s <= 0 then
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

    if target.track_id ~= nil then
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

    update_player_state(tname, function(st: Player)
        st.position_s = target_s
        st.position_ts = os.clock()
    end)
end

function mpris.start(): (boolean, string?)
    return start_watcher()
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

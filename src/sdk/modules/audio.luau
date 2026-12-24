--!strict

local _, req = ...
local raw = req("@hati/_audio")
local state = req("@hati/state")

export type AudioDevice = {
    id: number,
    name: string,
    title: string,
    sub: string,
    icon: string,
    vol: number,
    muted: boolean,
    is_default: boolean,
    sink: boolean,
}

export type AudioApp = {
    id: number,
    name: string,
    icon_name: string,
    media: string,
    vol: number,
    muted: boolean,
    corked: boolean,
}

export type AudioMixerState = {
    loaded: boolean,
    sinks: { AudioDevice },
    sources: { AudioDevice },
    apps: { AudioApp },
}

local audio = {}

local snapshot_sig = state.signal({
    available = false,
    volume = 0,
    muted = false,
})
local started = false

local function ensure_started()
    if started then return end
    started = true
    snapshot_sig:set(raw.state())
    raw.watch(function(snap: any)
        snapshot_sig:set(snap)
    end)
end

audio.snapshot = state.lazy(snapshot_sig, ensure_started)

function audio.toggle_mute(): boolean
    return raw.toggle_mute()
end

function audio.adjust_volume(delta: number, limit: number?): boolean
    return raw.adjust_volume(delta, limit)
end

local function empty_mixer(): AudioMixerState
    return {
        loaded = false,
        sinks = {},
        sources = {},
        apps = {},
    }
end

local mixer_sig = state.signal(empty_mixer())
local mixer_unwatch: (() -> ())? = nil

local function device_tags_and_icon(node: any, is_sink: boolean): (string, string)
    local name = tostring(node.name or ""):lower()
    local desc = tostring(node.description or ""):lower()
    local form = tostring(node.form_factor or ""):lower()
    local bus = tostring(node.bus or ""):lower()

    local tags: { string } = {}
    if bus == "bluetooth" or name:find("bluez", 1, true) ~= nil then
        tags[#tags + 1] = "Bluetooth"
    elseif bus == "usb" or name:find("usb", 1, true) ~= nil then
        tags[#tags + 1] = "USB"
    elseif name:find("hdmi", 1, true) ~= nil or desc:find("hdmi", 1, true) ~= nil then
        tags[#tags + 1] = "HDMI"
    end

    local icon = "speaker"
    if not is_sink then
        icon = "mic"
    elseif form == "headset" or form == "headphone" or desc:find("headset", 1, true) ~= nil or desc:find("headphone", 1, true) ~= nil then
        icon = "headphones"
    end

    return table.concat(tags, " - "), icon
end

local function clean_device_title(node: any): string
    local nick = if type(node.nick) == "string" and #node.nick > 0
        then node.nick
        elseif type(node.description) == "string" and #node.description > 0 then node.description
        elseif type(node.name) == "string" and #node.name > 0 then node.name
        else "Audio Device"
    local s = nick:gsub("%s+Analog Stereo$", ""):gsub("%s+Digital Stereo.*$", ""):gsub("%s+Mono$", "")
    return s
end

local function build_mixer_state(snap: any): AudioMixerState
    if type(snap) ~= "table" then
        return empty_mixer()
    end
    local ds = tostring(snap.default_sink or "")
    local dsrc = tostring(snap.default_source or "")
    local sinks: { AudioDevice } = {}
    local sources: { AudioDevice } = {}
    local apps: { AudioApp } = {}

    if type(snap.nodes) == "table" then
        for _, node in ipairs(snap.nodes) do
            if type(node) == "table" then
                local kind = node.kind
                if kind == "sink" or kind == "source" then
                    local is_sink = (kind == "sink")
                    local sub, icon = device_tags_and_icon(node, is_sink)
                    local name = tostring(node.name or "")
                    local dev: AudioDevice = {
                        id = tonumber(node.id) or 0,
                        name = name,
                        title = clean_device_title(node),
                        sub = sub,
                        icon = icon,
                        vol = math.clamp(math.floor((tonumber(node.volume) or 0) + 0.5), 0, 150),
                        muted = node.muted == true,
                        is_default = if is_sink then (name == ds) else (name == dsrc),
                        sink = is_sink,
                    }
                    if is_sink then
                        sinks[#sinks + 1] = dev
                    else
                        sources[#sources + 1] = dev
                    end
                elseif kind == "app" then
                    local app_name = if type(node.app_name) == "string" and #node.app_name > 0
                        then node.app_name
                        elseif type(node.name) == "string" and #node.name > 0 then node.name
                        else "App"
                    local media_name = tostring(node.media_name or "")
                    if media_name == app_name then
                        media_name = ""
                    end
                    apps[#apps + 1] = {
                        id = tonumber(node.id) or 0,
                        name = app_name,
                        icon_name = tostring(node.app_icon or ""),
                        media = media_name,
                        vol = math.clamp(math.floor((tonumber(node.volume) or 0) + 0.5), 0, 150),
                        muted = node.muted == true,
                        corked = node.corked == true,
                    }
                end
            end
        end
    end

    local function sort_devs(a: AudioDevice, b: AudioDevice): boolean
        if a.title ~= b.title then
            return a.title < b.title
        end
        return a.id < b.id
    end
    table.sort(sinks, sort_devs)
    table.sort(sources, sort_devs)

    return {
        loaded = snap.loaded == true,
        sinks = sinks,
        sources = sources,
        apps = apps,
    }
end

local function find_device(is_sink: boolean, name: string): AudioDevice?
    local cur = mixer_sig:peek()
    local list = if is_sink then cur.sinks else cur.sources
    for _, d in ipairs(list) do
        if d.name == name then
            return d
        end
    end
    return nil
end

local function ensure_mixer_started()
    if mixer_unwatch ~= nil then
        return
    end
    mixer_unwatch = raw.watch_mixer(function(snap: any)
        mixer_sig:set(build_mixer_state(snap))
    end)
end

local mixer = {
    data = state.lazy(mixer_sig, ensure_mixer_started),
}

function mixer.refresh()
    mixer_sig:set(build_mixer_state(raw.mixer_state()))
end

function mixer.set_default_sink(name: string)
    raw.set_default(true, name)
end

function mixer.set_default_source(name: string)
    raw.set_default(false, name)
end

function mixer.set_sink_volume(name: string, pct: number)
    local dev = find_device(true, name)
    if dev == nil then
        return
    end
    local v = math.clamp(math.floor(pct + 0.5), 0, 100)
    if dev.vol == v then
        return
    end
    raw.set_node_volume(dev.id, v)
end

function mixer.toggle_sink_mute(name: string)
    local dev = find_device(true, name)
    if dev == nil then
        return
    end
    raw.set_node_mute(dev.id, not dev.muted)
end

function mixer.set_source_volume(name: string, pct: number)
    local dev = find_device(false, name)
    if dev == nil then
        return
    end
    local v = math.clamp(math.floor(pct + 0.5), 0, 100)
    if dev.vol == v then
        return
    end
    raw.set_node_volume(dev.id, v)
end

function mixer.toggle_source_mute(name: string)
    local dev = find_device(false, name)
    if dev == nil then
        return
    end
    raw.set_node_mute(dev.id, not dev.muted)
end

function mixer.set_app_volume(id: number, pct: number)
    local v = math.clamp(math.floor(pct + 0.5), 0, 100)
    for _, a in ipairs(mixer_sig:peek().apps) do
        if a.id == id and a.vol == v then
            return
        end
    end
    raw.set_node_volume(id, v)
end

function mixer.toggle_app_mute(id: number)
    for _, a in ipairs(mixer_sig:peek().apps) do
        if a.id == id then
            raw.set_node_mute(id, not a.muted)
            return
        end
    end
end

function mixer.start()
    ensure_mixer_started()
end

function mixer.stop()
    if mixer_unwatch ~= nil then
        mixer_unwatch()
        mixer_unwatch = nil
    end
end

audio.mixer = mixer

local monitor = {}

function monitor.start(opts: { [string]: any }?): (boolean, string?)
    local ok, err = raw.monitor_start(opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function monitor.stop()
    raw.monitor_stop()
end

function monitor.read(): any
    return raw.monitor_read()
end

audio.monitor = monitor

return audio

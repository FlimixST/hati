--!strict

local _, req = ...
local raw = req("@hati/_audio")
local state = require("@hati/state")

export type AudioState = {
    available: boolean,
    volume: number,
    muted: boolean,
}

export type AudioDevice = {
    id: number,
    name: string,
    title: string,
    sub: string?,
    icon: string,
    vol: number,
    muted: boolean,
    is_default: boolean,
    sink: boolean,
}

export type AudioApp = {
    id: number,
    name: string,
    icon: string?,
    media: string?,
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

type MixerNode = {
    id: number, kind: string, name: string, nick: string, description: string,
    app_name: string, icon: string, media_name: string, form_factor: string,
    bus: string, volume: number, muted: boolean, corked: boolean,
}

type MixerSnapshot = {
    loaded: boolean,
    default_sink: string,
    default_source: string,
    nodes: { MixerNode },
}

local audio = {}

local state_sig = state.signal({
    available = false,
    volume = 0,
    muted = false,
} :: AudioState)
local available_sig = state.signal(false)
local started = false

local function apply_state(snap: AudioState)
    state_sig:set(snap)
    if available_sig:peek() ~= snap.available then
        available_sig:set(snap.available)
    end
end

local function ensure_started()
    if started then return end
    started = true
    raw.watch(apply_state)
end

audio.state = state.lazy(state_sig, ensure_started)
audio.available = state.lazy(available_sig, ensure_started)

function audio.toggle_mute(): boolean
    return raw.toggle_mute()
end

function audio.adjust_volume(delta: number, limit: number?): (boolean?, string?)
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

local function device_tags_and_icon(node: MixerNode, is_sink: boolean): (string?, string)
    local name = node.name:lower()
    local desc = node.description:lower()
    local form = node.form_factor:lower()
    local bus = node.bus:lower()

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

    return if #tags > 0 then table.concat(tags, " - ") else nil, icon
end

local function clean_device_title(node: MixerNode): string
    local nick = if #node.nick > 0
        then node.nick
        elseif #node.description > 0 then node.description
        elseif #node.name > 0 then node.name
        else "Audio Device"
    local s = nick:gsub("%s+Analog Stereo$", ""):gsub("%s+Digital Stereo.*$", ""):gsub("%s+Mono$", "")
    return s
end

local function build_mixer_state(snap: MixerSnapshot): AudioMixerState
    local ds = snap.default_sink
    local dsrc = snap.default_source
    local sinks: { AudioDevice } = {}
    local sources: { AudioDevice } = {}
    local apps: { AudioApp } = {}

    for _, node in ipairs(snap.nodes) do
        local kind = node.kind
        if kind == "sink" or kind == "source" then
            local is_sink = (kind == "sink")
            local sub, icon = device_tags_and_icon(node, is_sink)
            local name = node.name
            local dev: AudioDevice = {
                id = node.id,
                name = name,
                title = clean_device_title(node),
                sub = sub,
                icon = icon,
                vol = math.clamp(math.floor(node.volume + 0.5), 0, 150),
                muted = node.muted,
                is_default = if is_sink then (name == ds) else (name == dsrc),
                sink = is_sink,
            }
            if is_sink then
                sinks[#sinks + 1] = dev
            else
                sources[#sources + 1] = dev
            end
        elseif kind == "app" then
            local app_name = if #node.app_name > 0
                then node.app_name
                elseif #node.name > 0 then node.name
                else "App"
            local media_name: string? = if #node.media_name > 0 and node.media_name ~= app_name
                then node.media_name
                else nil
            apps[#apps + 1] = {
                id = node.id,
                name = app_name,
                icon = if #node.icon > 0 then node.icon else nil,
                media = media_name,
                vol = math.clamp(math.floor(node.volume + 0.5), 0, 150),
                muted = node.muted,
                corked = node.corked,
            }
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
        loaded = snap.loaded,
        sinks = sinks,
        sources = sources,
        apps = apps,
    }
end

local function find_device(is_sink: boolean, name: string): AudioDevice?
    local cur = mixer_sig:peek()
    local list: { AudioDevice } = if is_sink then cur.sinks else cur.sources
    for _, d in ipairs(list) do
        if d.name == name then
            return d
        end
    end
    return nil
end

local function set_device_volume(is_sink: boolean, name: string, pct: number)
    local dev = find_device(is_sink, name)
    if dev == nil then
        return
    end
    local v = math.clamp(math.floor(pct + 0.5), 0, 150)
    if dev.vol == v then
        return
    end
    raw.set_node_volume(dev.id, v)
end

local function toggle_device_mute(is_sink: boolean, name: string)
    local dev = find_device(is_sink, name)
    if dev == nil then
        return
    end
    raw.set_node_mute(dev.id, not dev.muted)
end

local function ensure_mixer_started()
    if mixer_unwatch ~= nil then
        return
    end
    mixer_unwatch = raw.watch_mixer(function(snap: MixerSnapshot)
        mixer_sig:set(build_mixer_state(snap))
    end)
end

local mixer = {
    state = state.lazy(mixer_sig, ensure_mixer_started),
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
    set_device_volume(true, name, pct)
end

function mixer.toggle_sink_mute(name: string)
    toggle_device_mute(true, name)
end

function mixer.set_source_volume(name: string, pct: number)
    set_device_volume(false, name, pct)
end

function mixer.toggle_source_mute(name: string)
    toggle_device_mute(false, name)
end

function mixer.set_app_volume(id: number, pct: number)
    local v = math.clamp(math.floor(pct + 0.5), 0, 150)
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

function mixer.start(): (boolean, string?)
    ensure_mixer_started()
    return true, nil
end

function mixer.stop()
    if mixer_unwatch ~= nil then
        mixer_unwatch()
        mixer_unwatch = nil
    end
end

audio.mixer = mixer

export type AudioMonitorOptions = {
    bands: number?,
    smoothing: number?,
    waveform: number?,
    source: (string | number)?,
}

export type AudioMonitorFrame = {
    active: boolean,
    bands: { number },
    waveform: { number },
    bass: number,
    mid: number,
    treble: number,
    rms: number,
    peak: number,
    beat: boolean,
}

local monitor = {}

function monitor.start(opts: AudioMonitorOptions?): (boolean, string?)
    local ok, err = raw.monitor_start(opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function monitor.stop()
    raw.monitor_stop()
end

function monitor.read(): AudioMonitorFrame
    return raw.monitor_read()
end

audio.monitor = monitor

return audio

--!strict

local raw = require("@hati/audio")
local state = require("@hati/state")

export type AudioDevice = {
    id: number,
    name: string,
    title: string,
    sub: string?,
    icon: string,
    volume: number,
    muted: boolean,
    is_default: boolean,
    kind: "sink" | "source",
}

export type AudioStream = {
    id: number,
    name: string,
    icon: string?,
    media: string?,
    volume: number,
    muted: boolean,
    corked: boolean,
}

export type AudioState = {
    loaded: boolean,
    volume: number,
    muted: boolean,
    default_sink: AudioDevice?,
    default_source: AudioDevice?,
}

export type MonitorOptions = {
    bands: number?,
    smoothing: number?,
    waveform_len: number?,
    source: string?,
}

export type SpectrumFrame = {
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

export type MonitorHandle = {
    stop: (self: MonitorHandle) -> (),
}

type RawNode = {
    id: number,
    kind: string,
    name: string,
    nick: string,
    description: string,
    app_name: string,
    icon: string,
    media_name: string,
    form_factor: string,
    bus: string,
    volume: number?,
    muted: boolean,
    corked: boolean,
}

type RawSnapshot = {
    loaded: boolean,
    default_sink: string,
    default_source: string,
    nodes: { RawNode },
}

local audio = {}

local state_sig = state.signal({
    loaded = false,
    volume = 0,
    muted = false,
    default_sink = nil,
    default_source = nil,
} :: AudioState)
local sinks_sig = state.signal({} :: { AudioDevice })
local sources_sig = state.signal({} :: { AudioDevice })
local streams_sig = state.signal({} :: { AudioStream })
local available_sig = state.signal(false)

local unwatch: (() -> ())? = nil

local function device_tags_and_icon(node: RawNode, is_sink: boolean): (string?, string)
    local name = node.name:lower()
    local desc = node.description:lower()
    local form = node.form_factor:lower()
    local bus = node.bus:lower()

    local tag: string? = nil
    if bus == "bluetooth" or name:find("bluez", 1, true) ~= nil then
        tag = "Bluetooth"
    elseif bus == "usb" or name:find("usb", 1, true) ~= nil then
        tag = "USB"
    elseif name:find("hdmi", 1, true) ~= nil or desc:find("hdmi", 1, true) ~= nil then
        tag = "HDMI"
    end

    local icon = "speaker"
    if not is_sink then
        icon = "mic"
    elseif
        form == "headset"
        or form == "headphone"
        or desc:find("headset", 1, true) ~= nil
        or desc:find("headphone", 1, true) ~= nil
    then
        icon = "headphones"
    end

    return tag, icon
end

local function clean_device_title(node: RawNode): string
    local label = if #node.nick > 0
        then node.nick
        elseif #node.description > 0 then node.description
        elseif #node.name > 0 then node.name
        else "Audio Device"
    local cleaned = label
        :gsub("%s+Analog Stereo$", "")
        :gsub("%s+Digital Stereo.*$", "")
        :gsub("%s+Mono$", "")
    return cleaned
end

local function clamp_volume(v: number?): number
    if v == nil then
        return 0
    end
    return math.clamp(math.floor(v + 0.5), 0, 150)
end

local function sort_devices(a: AudioDevice, b: AudioDevice): boolean
    if a.title ~= b.title then
        return a.title < b.title
    end
    return a.id < b.id
end

local function apply_snapshot(snap: RawSnapshot)
    local sinks: { AudioDevice } = {}
    local sources: { AudioDevice } = {}
    local streams: { AudioStream } = {}
    local default_sink: AudioDevice? = nil
    local default_source: AudioDevice? = nil

    for _, node in ipairs(snap.nodes) do
        if node.kind == "sink" or node.kind == "source" then
            local is_sink = node.kind == "sink"
            local sub, icon = device_tags_and_icon(node, is_sink)
            local is_default = if is_sink
                then (node.name == snap.default_sink)
                else (node.name == snap.default_source)
            local dev: AudioDevice = {
                id = node.id,
                name = node.name,
                title = clean_device_title(node),
                sub = sub,
                icon = icon,
                volume = clamp_volume(node.volume),
                muted = node.muted,
                is_default = is_default,
                kind = if is_sink then "sink" else "source",
            }
            if is_sink then
                sinks[#sinks + 1] = dev
                if is_default then
                    default_sink = dev
                end
            else
                sources[#sources + 1] = dev
                if is_default then
                    default_source = dev
                end
            end
        elseif node.kind == "app" then
            local app_name = if #node.app_name > 0
                then node.app_name
                elseif #node.name > 0 then node.name
                else "App"
            local media: string? = if #node.media_name > 0 and node.media_name ~= app_name
                then node.media_name
                else nil
            streams[#streams + 1] = {
                id = node.id,
                name = app_name,
                icon = if #node.icon > 0 then node.icon else nil,
                media = media,
                volume = clamp_volume(node.volume),
                muted = node.muted,
                corked = node.corked,
            }
        end
    end

    table.sort(sinks, sort_devices)
    table.sort(sources, sort_devices)

    state.batch(function()
        sinks_sig:set(sinks)
        sources_sig:set(sources)
        streams_sig:set(streams)
        state_sig:set({
            loaded = snap.loaded,
            volume = if default_sink ~= nil then default_sink.volume else 0,
            muted = if default_sink ~= nil then default_sink.muted else false,
            default_sink = default_sink,
            default_source = default_source,
        })
        if available_sig:peek() ~= snap.loaded then
            available_sig:set(snap.loaded)
        end
    end)
end

local function ensure_started()
    if unwatch ~= nil then
        return
    end
    unwatch = raw.watch_mixer(apply_snapshot)
    apply_snapshot(raw.mixer_snapshot())
end

local function find_node(id: number?): (number?, number, boolean)
    ensure_started()
    if id == nil then
        local sink = state_sig:peek().default_sink
        if sink == nil then
            return nil, 0, false
        end
        return sink.id, sink.volume, sink.muted
    end
    for _, dev in ipairs(sinks_sig:peek()) do
        if dev.id == id then
            return dev.id, dev.volume, dev.muted
        end
    end
    for _, dev in ipairs(sources_sig:peek()) do
        if dev.id == id then
            return dev.id, dev.volume, dev.muted
        end
    end
    for _, stream in ipairs(streams_sig:peek()) do
        if stream.id == id then
            return stream.id, stream.volume, stream.muted
        end
    end
    return id, 0, false
end

audio.state = state.lazy(state_sig, ensure_started)
audio.sinks = state.lazy(sinks_sig, ensure_started)
audio.sources = state.lazy(sources_sig, ensure_started)
audio.streams = state.lazy(streams_sig, ensure_started)
audio.available = state.lazy(available_sig, ensure_started)

function audio.start(): (boolean, string?)
    ensure_started()
    return true, nil
end

function audio.stop()
    if unwatch ~= nil then
        unwatch()
        unwatch = nil
    end
end

function audio.refresh()
    apply_snapshot(raw.mixer_snapshot())
end

function audio.set_volume(pct: number, id: number?): (boolean, string?)
    local target_id = find_node(id)
    if target_id == nil then
        return false, "no default sink"
    end
    return raw.set_volume(target_id, clamp_volume(pct))
end

function audio.adjust_volume(delta: number, limit: number?, id: number?): (boolean, string?)
    local target_id, cur_vol = find_node(id)
    if target_id == nil then
        return false, "no default sink"
    end
    local cap = math.clamp(math.floor((limit or 100) + 0.5), 0, 150)
    local next_vol = math.clamp(math.floor(cur_vol + delta + 0.5), 0, cap)
    return raw.set_volume(target_id, next_vol)
end

function audio.set_mute(muted: boolean, id: number?): (boolean, string?)
    local target_id = find_node(id)
    if target_id == nil then
        return false, "no default sink"
    end
    return raw.set_mute(target_id, muted)
end

function audio.toggle_mute(id: number?): (boolean, string?)
    local target_id, _, muted = find_node(id)
    if target_id == nil then
        return false, "no default sink"
    end
    return raw.set_mute(target_id, not muted)
end

function audio.set_default(kind: "sink" | "source", name: string): (boolean, string?)
    ensure_started()
    return raw.set_default(kind, name)
end

function audio.start_monitor(opts: MonitorOptions?, cb: (frame: SpectrumFrame) -> ()): (MonitorHandle?, string?)
    return raw.start_monitor(opts :: { [string]: any }?, cb)
end

return audio

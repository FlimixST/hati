--!strict

local state = require("./state")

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

export type AudioMixer = {
    state: state.ReadonlySignal<AudioMixerState>,
    refresh: () -> (),
    set_default_sink: (name: string) -> (),
    set_default_source: (name: string) -> (),
    set_sink_volume: (name: string, pct: number) -> (),
    toggle_sink_mute: (name: string) -> (),
    set_source_volume: (name: string, pct: number) -> (),
    toggle_source_mute: (name: string) -> (),
    set_app_volume: (id: number, pct: number) -> (),
    toggle_app_mute: (id: number) -> (),
    start: () -> (boolean, string?),
    stop: () -> (),
}

export type AudioMonitorOptions = {
    bands: number?,
    smoothing: number?,
    waveform: number?,
    source: ("default" | "mic" | string | number)?,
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

export type AudioMonitor = {
    start: (opts: AudioMonitorOptions?) -> (boolean, string?),
    stop: () -> (),
    read: () -> AudioMonitorFrame,
}

export type Audio = {
    state: state.ReadonlySignal<AudioState>,
    available: state.ReadonlySignal<boolean>,
    toggle_mute: () -> boolean,
    adjust_volume: (delta: number, limit: number?) -> (boolean?, string?),
    mixer: AudioMixer,
    monitor: AudioMonitor,
}

return {} :: Audio

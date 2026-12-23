--!strict

local state = require("./state")

export type AudioSnapshot = {
    available: boolean,
    volume: number,
    muted: boolean,
}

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

export type AudioMixer = {
    data: state.ReadonlySignal<AudioMixerState>,
    refresh: () -> (),
    set_default_sink: (name: string) -> (),
    set_default_source: (name: string) -> (),
    set_sink_volume: (name: string, pct: number) -> (),
    toggle_sink_mute: (name: string) -> (),
    set_source_volume: (name: string, pct: number) -> (),
    toggle_source_mute: (name: string) -> (),
    set_app_volume: (id: number, pct: number) -> (),
    toggle_app_mute: (id: number) -> (),
    start: () -> (),
    stop: () -> (),
}

export type Audio = {
    snapshot: state.ReadonlySignal<AudioSnapshot>,
    toggle_mute: () -> boolean,
    adjust_volume: (delta: number, limit: number?) -> boolean,
    mixer: AudioMixer,
}

return (nil :: any) :: Audio

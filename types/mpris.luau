--!strict

local state = require("./state")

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

export type Mpris = {
    player: state.ReadonlySignal<Player?>,
    players: state.ReadonlySignal<{ Player }>,
    available: state.ReadonlySignal<boolean>,
    play_pause: (player_name: string?) -> boolean,
    next: (player_name: string?) -> boolean,
    previous: (player_name: string?) -> boolean,
    set_volume: (vol: number, player_name: string?) -> (),
    seek_ratio: (ratio: number, player_name: string?) -> (),
    format_time: (seconds: number) -> string,
    start: () -> (boolean, string?),
    stop: () -> (),
}

return {} :: Mpris

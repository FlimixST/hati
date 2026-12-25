--!strict

local state = require("./state")

export type Brightness = {
    percent: state.ReadonlySignal<number>,
    available: state.ReadonlySignal<boolean>,
    device: () -> string?,
    set: (pct: number) -> boolean,
    adjust: (delta: number) -> boolean,
    refresh: () -> (),
}

return {} :: Brightness

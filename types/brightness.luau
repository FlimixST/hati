--!strict

local state = require("./state")

export type Brightness = {
    percent: state.ReadonlySignal<number>,
    available: () -> boolean,
    device: () -> string?,
    set: (pct: number) -> boolean,
    adjust: (delta: number) -> boolean,
}

return (nil :: any) :: Brightness

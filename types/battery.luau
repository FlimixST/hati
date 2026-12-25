--!strict

local state = require("./state")

export type Info = {
    name: string,
    percent: number,
    state: string,
    charging: boolean,
}

export type Battery = {
    state: state.ReadonlySignal<Info?>,
    available: state.ReadonlySignal<boolean>,
    refresh: () -> (),
    stop: () -> (),
}

return {} :: Battery

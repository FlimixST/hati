--!strict

local state = require("./state")

export type Info = {
    name: string,
    percent: number,
    state: string,
    charging: boolean,
}

export type Battery = {
    info: state.ReadonlySignal<Info?>,
}

return (nil :: any) :: Battery

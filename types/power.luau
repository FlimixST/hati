--!strict

local state = require("./state")

export type Power = {
    profile: state.ReadonlySignal<string>,
    profiles: state.ReadonlySignal<{ string }>,
    set_profile: (name: string) -> boolean,
    suspend: () -> boolean,
    reboot: () -> boolean,
    shutdown: () -> boolean,
    lock: (cmd: { string }?) -> boolean,
}

return (nil :: any) :: Power

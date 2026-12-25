--!strict

local state = require("./state")

export type RamInfo = {
    total_mb: number,
    used_mb: number,
    percent: number,
}

export type SysSnapshot = {
    cpu: number,
    cores: { number },
    temp_c: number?,
    ram: number,
    ram_used_gb: number,
    ram_free_gb: number,
    ram_total_gb: number,
    swap: number,
    swap_used_gb: number,
    swap_total_gb: number,
    disk: number,
    disk_used_gb: number,
    disk_free_gb: number,
    disk_total_gb: number,
    net_down: number,
    net_up: number,
    net_peak: number,
    procs: number,
    uptime_s: number,
}

export type SysState = SysSnapshot

export type SysInfo = {
    cpu: state.ReadonlySignal<number>,
    ram: state.ReadonlySignal<RamInfo>,
    temp: state.ReadonlySignal<number?>,
    uptime: state.ReadonlySignal<number>,
    state: state.ReadonlySignal<SysSnapshot>,
    set_interval: (ms: number) -> (),
    refresh: () -> (),
    start: () -> (boolean, string?),
    stop: () -> (),
}

return {} :: SysInfo

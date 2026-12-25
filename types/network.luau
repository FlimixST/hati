--!strict

local state = require("./state")

export type NetworkState = {
    available: boolean,
    connected: boolean,
    kind: "wifi" | "ethernet" | "none",
    ssid: string?,
    strength: number,
    wifi_enabled: boolean,
}

export type WifiNetwork = {
    ssid: string,
    strength: number,
    secured: boolean,
    active: boolean,
    ap_path: string,
}

export type Network = {
    state: state.ReadonlySignal<NetworkState>,
    available: state.ReadonlySignal<boolean>,
    networks: state.ReadonlySignal<{ WifiNetwork }>,
    refresh: () -> (),
    scan: () -> (),
    set_wifi: (enabled: boolean) -> (),
    connect: (ssid: string, password: string?, cb: ((boolean) -> ())?) -> (),
    disconnect: (cb: ((boolean) -> ())?) -> (),
}

return {} :: Network

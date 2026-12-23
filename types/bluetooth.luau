--!strict

local state = require("./state")

export type BluetoothDevice = {
    path: string,
    address: string,
    name: string,
    alias: string,
    icon: string,
    paired: boolean,
    connected: boolean,
    trusted: boolean,
    battery: number?,
}

export type Bluetooth = {
    available: state.ReadonlySignal<boolean>,
    powered: state.ReadonlySignal<boolean>,
    scanning: state.ReadonlySignal<boolean>,
    devices: state.ReadonlySignal<{ BluetoothDevice }>,
    set_power: (enabled: boolean) -> (),
    scan: (enabled: boolean) -> (),
    connect: (addr_or_path: string, cb: ((boolean) -> ())?) -> (),
    disconnect: (addr_or_path: string, cb: ((boolean) -> ())?) -> (),
    refresh: () -> (),
}

return (nil :: any) :: Bluetooth

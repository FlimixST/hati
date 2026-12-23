--!strict

local _, req = ...
local dbus = req("@hati/dbus")
local state = req("@hati/state")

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

local BLUEZ = "org.bluez"
local OBJ_MGR = "org.freedesktop.DBus.ObjectManager"
local PROPS = "org.freedesktop.DBus.Properties"
local ADAPTER_IFACE = "org.bluez.Adapter1"
local DEVICE_IFACE = "org.bluez.Device1"
local BATTERY_IFACE = "org.bluez.Battery1"

local bluetooth = {}

local available_sig = state.signal(false)
local powered_sig = state.signal(false)
local scanning_sig = state.signal(false)
local devices_sig = state.signal({} :: { BluetoothDevice })

local sys_bus: any = nil
local adapter_path: string? = nil
local device_map: { [string]: BluetoothDevice } = {}
local initialized = false

local function publish_devices()
    local out: { BluetoothDevice } = {}
    for _, dev in pairs(device_map) do
        out[#out + 1] = dev
    end
    table.sort(out, function(a, b)
        if a.connected ~= b.connected then return a.connected end
        if a.paired ~= b.paired then return a.paired end
        return a.alias:lower() < b.alias:lower()
    end)
    devices_sig:set(out)
end

local function apply_object(path: string, ifaces: any)
    if type(ifaces) ~= "table" then return end
    local adapter = ifaces[ADAPTER_IFACE]
    if type(adapter) == "table" then
        adapter_path = path
        available_sig:set(true)
        if adapter.Powered ~= nil then powered_sig:set(adapter.Powered == true) end
        if adapter.Discovering ~= nil then scanning_sig:set(adapter.Discovering == true) end
    end

    local dev = ifaces[DEVICE_IFACE]
    if type(dev) == "table" then
        local existing = device_map[path]
        local addr = tostring(dev.Address or (if existing then existing.address else ""))
        local name = tostring(dev.Name or (if existing then existing.name else addr))
        local alias = tostring(dev.Alias or name)
        local bat_iface = ifaces[BATTERY_IFACE]
        local battery = if type(bat_iface) == "table" and bat_iface.Percentage ~= nil
            then tonumber(bat_iface.Percentage)
            elseif existing then existing.battery
            else nil
        device_map[path] = {
            path = path,
            address = addr,
            name = name,
            alias = alias,
            icon = tostring(dev.Icon or (if existing then existing.icon else "bluetooth")),
            paired = if dev.Paired ~= nil then dev.Paired == true elseif existing then existing.paired else false,
            connected = if dev.Connected ~= nil then dev.Connected == true elseif existing then existing.connected else false,
            trusted = if dev.Trusted ~= nil then dev.Trusted == true elseif existing then existing.trusted else false,
            battery = battery,
        }
    elseif type(ifaces[BATTERY_IFACE]) == "table" and device_map[path] then
        local bat = ifaces[BATTERY_IFACE]
        if bat.Percentage ~= nil then
            device_map[path].battery = tonumber(bat.Percentage)
        end
    end
end

local function refresh_all()
    if not sys_bus then return end
    sys_bus:call(BLUEZ, "/", OBJ_MGR, "GetManagedObjects", {}, function(ok: boolean, res: any)
        if not ok or type(res) ~= "table" or type(res[1]) ~= "table" then return end
        table.clear(device_map)
        for path, ifaces in pairs(res[1]) do
            apply_object(path, ifaces)
        end
        publish_devices()
    end)
end

local function ensure_init()
    if initialized then return end
    initialized = true
    local ok, bus = pcall(dbus.system)
    if not ok or not bus then return end
    sys_bus = bus

    bus:on(BLUEZ, "/", OBJ_MGR, "InterfacesAdded", function(args: any)
        if type(args[1]) == "string" and type(args[2]) == "table" then
            apply_object(args[1], args[2])
            publish_devices()
        end
    end)

    bus:on(BLUEZ, "/", OBJ_MGR, "InterfacesRemoved", function(args: any)
        local path = args[1]
        if type(path) == "string" and device_map[path] then
            device_map[path] = nil
            publish_devices()
        end
    end)

    bus:on(BLUEZ, nil, PROPS, "PropertiesChanged", function()
        refresh_all()
    end)

    refresh_all()
end

bluetooth.available = state.lazy(available_sig, ensure_init)
bluetooth.powered = state.lazy(powered_sig, ensure_init)
bluetooth.scanning = state.lazy(scanning_sig, ensure_init)
bluetooth.devices = state.lazy(devices_sig, ensure_init)

local function resolve_device_path(addr_or_path: string): string?
    if device_map[addr_or_path] then return addr_or_path end
    local upper = addr_or_path:upper()
    for path, dev in pairs(device_map) do
        if dev.address:upper() == upper then return path end
    end
    return nil
end

function bluetooth.set_power(enabled: boolean)
    ensure_init()
    if not sys_bus or not adapter_path then return end
    sys_bus:call_typed(
        BLUEZ,
        adapter_path,
        PROPS,
        "Set",
        "ssv",
        { ADAPTER_IFACE, "Powered", { signature = "b", value = enabled == true } },
        function()
            refresh_all()
        end
    )
end

function bluetooth.scan(enabled: boolean)
    ensure_init()
    if not sys_bus or not adapter_path then return end
    local method = if enabled then "StartDiscovery" else "StopDiscovery"
    sys_bus:call(BLUEZ, adapter_path, ADAPTER_IFACE, method, {}, function(ok: boolean)
        if ok then
            scanning_sig:set(enabled == true)
        end
    end)
end

function bluetooth.connect(addr_or_path: string, cb: ((boolean) -> ())?)
    ensure_init()
    local path = resolve_device_path(addr_or_path)
    if not sys_bus or not path then
        if cb then cb(false) end
        return
    end
    sys_bus:call(BLUEZ, path, DEVICE_IFACE, "Connect", {}, function(ok: boolean)
        refresh_all()
        if cb then cb(ok) end
    end)
end

function bluetooth.disconnect(addr_or_path: string, cb: ((boolean) -> ())?)
    ensure_init()
    local path = resolve_device_path(addr_or_path)
    if not sys_bus or not path then
        if cb then cb(false) end
        return
    end
    sys_bus:call(BLUEZ, path, DEVICE_IFACE, "Disconnect", {}, function(ok: boolean)
        refresh_all()
        if cb then cb(ok) end
    end)
end

function bluetooth.refresh()
    ensure_init()
    refresh_all()
end

return bluetooth

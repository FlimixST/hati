--!strict

local _, req = ...
local dbus = require("@hati/dbus")
local dbus_util = req("@hati/modules/dbus_util")
local state = require("@hati/state")
local time = require("@hati/time")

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
local PROPS = dbus_util.PROPS_IFACE
local ADAPTER_IFACE = "org.bluez.Adapter1"
local DEVICE_IFACE = "org.bluez.Device1"
local BATTERY_IFACE = "org.bluez.Battery1"
local REFRESH_COALESCE_MS = 150

local bluetooth = {}

local available_sig = state.signal(false)
local powered_sig = state.signal(false)
local scanning_sig = state.signal(false)
local devices_sig = state.signal({} :: { BluetoothDevice })

local get_bus = dbus_util.lazy_bus("system")
local sys_bus: dbus.DbusBus? = nil
local adapter_path: string? = nil
local device_map: { [string]: BluetoothDevice } = {}
local refresh_timer: number? = nil
local initialized = false

local function publish_devices()
    local out: { BluetoothDevice } = {}
    for _, dev in pairs(device_map) do
        out[#out + 1] = dev
    end
    table.sort(out, function(a: BluetoothDevice, b: BluetoothDevice)
        if a.connected ~= b.connected then return a.connected end
        if a.paired ~= b.paired then return a.paired end
        return a.alias:lower() < b.alias:lower()
    end)
    devices_sig:set(out)
end

local function apply_object(path: string, ifaces_raw: unknown)
    if type(ifaces_raw) ~= "table" then return end
    local ifaces = ifaces_raw :: { [string]: unknown }
    local adapter_raw = ifaces[ADAPTER_IFACE]
    if type(adapter_raw) == "table" then
        local adapter = adapter_raw :: { [string]: unknown }
        adapter_path = path
        available_sig:set(true)
        if adapter.Powered ~= nil then powered_sig:set(adapter.Powered == true) end
        if adapter.Discovering ~= nil then scanning_sig:set(adapter.Discovering == true) end
    end

    local dev_raw = ifaces[DEVICE_IFACE]
    local bat_raw = ifaces[BATTERY_IFACE]
    if type(dev_raw) == "table" then
        local dev = dev_raw :: { [string]: unknown }
        local existing = device_map[path]
        local addr = tostring(dev.Address or (if existing then existing.address else ""))
        local name = tostring(dev.Name or (if existing then existing.name else addr))
        local alias = tostring(dev.Alias or name)
        local battery: number? = if type(bat_raw) == "table" and (bat_raw :: { [string]: unknown }).Percentage ~= nil
            then tonumber((bat_raw :: { [string]: unknown }).Percentage)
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
    elseif type(bat_raw) == "table" and device_map[path] then
        local bat = bat_raw :: { [string]: unknown }
        if bat.Percentage ~= nil then
            device_map[path].battery = tonumber(bat.Percentage)
        end
    end
end

local function refresh_all()
    if not sys_bus then return end
    sys_bus:call(BLUEZ, "/", OBJ_MGR, "GetManagedObjects", {}, function(ok: boolean, res: unknown)
        local objects = dbus_util.first_reply(ok, res)
        if type(objects) ~= "table" then return end
        table.clear(device_map)
        for path, ifaces in pairs(objects :: { [unknown]: unknown }) do
            if type(path) == "string" then apply_object(path, ifaces) end
        end
        publish_devices()
    end)
end

local function schedule_refresh()
    if refresh_timer ~= nil then return end
    refresh_timer = time.after(REFRESH_COALESCE_MS, function()
        refresh_timer = nil
        refresh_all()
    end)
end

local function ensure_init()
    if initialized then return end
    initialized = true
    local bus = get_bus()
    if not bus then return end
    sys_bus = bus

    bus:on(BLUEZ, "/", OBJ_MGR, "InterfacesAdded", function(args: { unknown })
        local path = args[1]
        if type(path) == "string" and type(args[2]) == "table" then
            apply_object(path, args[2])
            publish_devices()
        end
    end)

    bus:on(BLUEZ, "/", OBJ_MGR, "InterfacesRemoved", function(args: { unknown })
        local path = args[1]
        if type(path) == "string" and device_map[path] then
            device_map[path] = nil
            publish_devices()
        end
    end)

    bus:on(BLUEZ, nil, PROPS, "PropertiesChanged", function()
        schedule_refresh()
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

local function device_action(member: string, addr_or_path: string, cb: ((boolean) -> ())?)
    ensure_init()
    local path = resolve_device_path(addr_or_path)
    if not sys_bus or not path then
        if cb then cb(false) end
        return
    end
    sys_bus:call(BLUEZ, path, DEVICE_IFACE, member, {}, function(ok: boolean)
        refresh_all()
        if cb then cb(ok) end
    end)
end

function bluetooth.set_power(enabled: boolean)
    ensure_init()
    local path = adapter_path
    if not sys_bus or not path then return end
    dbus_util.set_property(
        sys_bus,
        BLUEZ,
        path,
        ADAPTER_IFACE,
        "Powered",
        { signature = "b", value = enabled == true },
        function()
            refresh_all()
        end
    )
end

function bluetooth.scan(enabled: boolean)
    ensure_init()
    local path = adapter_path
    if not sys_bus or not path then return end
    local method = if enabled then "StartDiscovery" else "StopDiscovery"
    sys_bus:call(BLUEZ, path, ADAPTER_IFACE, method, {}, function(ok: boolean)
        if ok then
            scanning_sig:set(enabled == true)
        end
    end)
end

function bluetooth.connect(addr_or_path: string, cb: ((boolean) -> ())?)
    device_action("Connect", addr_or_path, cb)
end

function bluetooth.disconnect(addr_or_path: string, cb: ((boolean) -> ())?)
    device_action("Disconnect", addr_or_path, cb)
end

function bluetooth.refresh()
    ensure_init()
    refresh_all()
end

return bluetooth

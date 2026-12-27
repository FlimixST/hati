--!strict

local dbus = require("@hati/dbus")
local state = require("@hati/state")
local time = require("@hati/time")
local dbus_util = require("./dbus_util")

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

export type BluetoothState = {
    available: boolean,
    powered: boolean,
    scanning: boolean,
    devices: { BluetoothDevice },
}

local BLUEZ = "org.bluez"
local OBJ_MGR = dbus_util.OBJ_MGR_IFACE
local PROPS_IFACE = dbus_util.PROPS_IFACE
local ADAPTER_IFACE = "org.bluez.Adapter1"
local DEVICE_IFACE = "org.bluez.Device1"
local BATTERY_IFACE = "org.bluez.Battery1"
local REFRESH_COALESCE_MS = 150

local bluetooth = {}

local available_sig = state.signal(false)
local powered_sig = state.signal(false)
local scanning_sig = state.signal(false)
local devices_sig = state.signal({} :: { BluetoothDevice })
local state_sig = state.signal({
    available = false,
    powered = false,
    scanning = false,
    devices = {},
} :: BluetoothState)

local get_bus = dbus_util.lazy_bus("system")
local sys_bus: dbus.DbusHandle? = nil
local adapter_path: string? = nil
local device_map: { [string]: BluetoothDevice } = {}
local refresh_timer: number? = nil
local unsubs: { () -> () } = {}
local running = false

local function publish_state()
    state_sig:set({
        available = available_sig:peek(),
        powered = powered_sig:peek(),
        scanning = scanning_sig:peek(),
        devices = devices_sig:peek(),
    })
end

local function publish_devices()
    local out: { BluetoothDevice } = {}
    for _, dev in pairs(device_map) do
        out[#out + 1] = dev
    end
    table.sort(out, function(a: BluetoothDevice, b: BluetoothDevice)
        if a.connected ~= b.connected then
            return a.connected
        end
        if a.paired ~= b.paired then
            return a.paired
        end
        return a.alias:lower() < b.alias:lower()
    end)
    devices_sig:set(out)
    publish_state()
end

local function apply_object(path: string, ifaces_raw: unknown)
    if type(ifaces_raw) ~= "table" then
        return
    end
    local ifaces = ifaces_raw :: { [string]: unknown }
    local adapter_raw = ifaces[ADAPTER_IFACE]
    if type(adapter_raw) == "table" then
        local adapter = adapter_raw :: { [string]: unknown }
        adapter_path = path
        available_sig:set(true)
        if adapter.Powered ~= nil then
            powered_sig:set(adapter.Powered == true)
        end
        if adapter.Discovering ~= nil then
            scanning_sig:set(adapter.Discovering == true)
        end
    end

    local dev_raw = ifaces[DEVICE_IFACE]
    local bat_raw = ifaces[BATTERY_IFACE]
    if type(dev_raw) == "table" then
        local dev = dev_raw :: { [string]: unknown }
        local existing = device_map[path]
        local addr = tostring(dev.Address or (if existing ~= nil then existing.address else ""))
        local name = tostring(dev.Name or (if existing ~= nil then existing.name else addr))
        local alias = tostring(dev.Alias or name)
        local battery: number? = if type(bat_raw) == "table"
                and (bat_raw :: { [string]: unknown }).Percentage ~= nil
            then tonumber((bat_raw :: { [string]: unknown }).Percentage)
            elseif existing ~= nil then existing.battery
            else nil
        local icon_raw = dev.Icon
        local icon = if type(icon_raw) == "string" and #icon_raw > 0
            then icon_raw
            elseif existing ~= nil then existing.icon
            else "bluetooth"
        device_map[path] = {
            path = path,
            address = addr,
            name = name,
            alias = alias,
            icon = icon,
            paired = if dev.Paired ~= nil
                then dev.Paired == true
                elseif existing ~= nil then existing.paired
                else false,
            connected = if dev.Connected ~= nil
                then dev.Connected == true
                elseif existing ~= nil then existing.connected
                else false,
            trusted = if dev.Trusted ~= nil
                then dev.Trusted == true
                elseif existing ~= nil then existing.trusted
                else false,
            battery = battery,
        }
    elseif type(bat_raw) == "table" and device_map[path] ~= nil then
        local bat = bat_raw :: { [string]: unknown }
        if bat.Percentage ~= nil then
            device_map[path].battery = tonumber(bat.Percentage)
        end
    end
end

local function refresh_all()
    local bus = sys_bus
    if not running or bus == nil then
        return
    end
    bus:call(BLUEZ, "/", OBJ_MGR, "GetManagedObjects", function(values: { any }?, err: string?)
        if not running then
            return
        end
        local objects = dbus_util.first_reply(values, err)
        if type(objects) ~= "table" then
            return
        end
        table.clear(device_map)
        for path, ifaces in pairs(objects :: { [unknown]: unknown }) do
            if type(path) == "string" then
                apply_object(path, ifaces)
            end
        end
        publish_devices()
    end)
end

local function schedule_refresh()
    if refresh_timer ~= nil then
        return
    end
    refresh_timer = time.after(REFRESH_COALESCE_MS, function()
        refresh_timer = nil
        refresh_all()
    end)
end

local function start_service(): (boolean, string?)
    if running then
        return true, nil
    end
    local bus, err = get_bus()
    if bus == nil then
        return false, err or "dbus system bus unavailable"
    end
    sys_bus = bus
    running = true

    local u1 = bus:subscribe(
        {
            sender = BLUEZ,
            path = "/",
            interface = OBJ_MGR,
            member = "InterfacesAdded",
        },
        function(ev)
            local path = ev.args[1]
            if type(path) == "string" and type(ev.args[2]) == "table" then
                apply_object(path, ev.args[2])
                publish_devices()
            end
        end
    )
    if u1 ~= nil then
        unsubs[#unsubs + 1] = u1
    end

    local u2 = bus:subscribe(
        {
            sender = BLUEZ,
            path = "/",
            interface = OBJ_MGR,
            member = "InterfacesRemoved",
        },
        function(ev)
            local path = ev.args[1]
            if type(path) == "string" and device_map[path] ~= nil then
                device_map[path] = nil
                publish_devices()
            end
        end
    )
    if u2 ~= nil then
        unsubs[#unsubs + 1] = u2
    end

    local u3 = bus:subscribe(
        {
            sender = BLUEZ,
            interface = PROPS_IFACE,
            member = "PropertiesChanged",
        },
        function()
            schedule_refresh()
        end
    )
    if u3 ~= nil then
        unsubs[#unsubs + 1] = u3
    end

    refresh_all()
    return true, nil
end

local function on_lazy()
    start_service()
end

bluetooth.state = state.lazy(state_sig, on_lazy)
bluetooth.available = state.lazy(available_sig, on_lazy)
bluetooth.powered = state.lazy(powered_sig, on_lazy)
bluetooth.scanning = state.lazy(scanning_sig, on_lazy)
bluetooth.devices = state.lazy(devices_sig, on_lazy)

function bluetooth.start(): (boolean, string?)
    return start_service()
end

function bluetooth.stop()
    running = false
    if refresh_timer ~= nil then
        time.cancel(refresh_timer)
        refresh_timer = nil
    end
    for _, unsub in ipairs(unsubs) do
        unsub()
    end
    table.clear(unsubs)
    sys_bus = nil
end

function bluetooth.refresh()
    start_service()
    refresh_all()
end

local function resolve_device_path(addr_or_path: string): string?
    if device_map[addr_or_path] ~= nil then
        return addr_or_path
    end
    local upper = addr_or_path:upper()
    for path, dev in pairs(device_map) do
        if dev.address:upper() == upper then
            return path
        end
    end
    return nil
end

local function device_action(member: string, addr_or_path: string, cb: ((boolean) -> ())?)
    start_service()
    local bus = sys_bus
    local path = resolve_device_path(addr_or_path)
    if bus == nil or path == nil then
        if cb ~= nil then
            cb(false)
        end
        return
    end
    bus:call(BLUEZ, path, DEVICE_IFACE, member, function(_values: { any }?, err: string?)
        refresh_all()
        if cb ~= nil then
            cb(err == nil)
        end
    end)
end

function bluetooth.set_power(enabled: boolean)
    start_service()
    local bus = sys_bus
    local path = adapter_path
    if bus == nil or path == nil then
        return
    end
    dbus_util.set_property(
        bus,
        BLUEZ,
        path,
        ADAPTER_IFACE,
        "Powered",
        enabled == true,
        function()
            refresh_all()
        end
    )
end

function bluetooth.scan(enabled: boolean)
    start_service()
    local bus = sys_bus
    local path = adapter_path
    if bus == nil or path == nil then
        return
    end
    local method = if enabled then "StartDiscovery" else "StopDiscovery"
    bus:call(BLUEZ, path, ADAPTER_IFACE, method, function(_values: { any }?, err: string?)
        if err == nil then
            scanning_sig:set(enabled == true)
            publish_state()
        end
    end)
end

function bluetooth.connect(addr_or_path: string, cb: ((boolean) -> ())?)
    device_action("Connect", addr_or_path, cb)
end

function bluetooth.disconnect(addr_or_path: string, cb: ((boolean) -> ())?)
    device_action("Disconnect", addr_or_path, cb)
end

return bluetooth

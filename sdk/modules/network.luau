--!strict

local dbus = require("@hati/dbus")
local process = require("@hati/process")
local state = require("@hati/state")
local dbus_util = require("./dbus_util")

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

local NM_DEST = "org.freedesktop.NetworkManager"
local NM_PATH = "/org/freedesktop/NetworkManager"
local NM_IFACE = "org.freedesktop.NetworkManager"
local DEV_IFACE = "org.freedesktop.NetworkManager.Device"
local WIFI_IFACE = "org.freedesktop.NetworkManager.Device.Wireless"
local AP_IFACE = "org.freedesktop.NetworkManager.AccessPoint"
local PROPS_IFACE = dbus_util.PROPS_IFACE

local network = {}

local initial: NetworkState = {
    available = false,
    connected = false,
    kind = "none",
    ssid = nil,
    strength = 0,
    wifi_enabled = false,
}
local state_sig = state.signal(initial)
local available_sig = state.signal(false)
local networks_sig = state.signal({} :: { WifiNetwork })

local get_bus = dbus_util.lazy_bus("system")
local sys_bus: dbus.DbusHandle? = nil
local wifi_dev_path: string? = nil
local active_ap_path: string? = nil
local unsubs: { () -> () } = {}
local running = false

local function decode_ssid(raw: unknown): string?
    if type(raw) == "string" then
        return if #raw > 0 then raw else nil
    end
    if type(raw) == "table" then
        local bytes = raw :: { unknown }
        if #bytes == 0 then
            return nil
        end
        local chars = table.create(#bytes)
        for i = 1, #bytes do
            chars[i] = string.char(bit32.band(tonumber(bytes[i]) or 0, 0xff))
        end
        local s = table.concat(chars)
        return if #s > 0 then s else nil
    end
    return nil
end

local function fetch_active_ap(ap_path: string)
    local bus = sys_bus
    if not running or bus == nil or ap_path == "/" or #ap_path == 0 then
        local cur = table.clone(state_sig:peek())
        cur.ssid = nil
        cur.strength = 0
        state_sig:set(cur)
        return
    end
    bus:call(
        NM_DEST,
        ap_path,
        PROPS_IFACE,
        "GetAll",
        { args = { AP_IFACE } },
        function(values: { any }?, err: string?)
            if not running then
                return
            end
            local raw = dbus_util.first_reply(values, err)
            if type(raw) ~= "table" then
                return
            end
            local props = raw :: { [string]: unknown }
            local cur = table.clone(state_sig:peek())
            cur.ssid = decode_ssid(props.Ssid)
            cur.strength = tonumber(props.Strength) or 0
            state_sig:set(cur)
        end
    )
end

local function refresh_access_points()
    local bus = sys_bus
    local path = wifi_dev_path
    if not running or bus == nil or path == nil then
        return
    end
    bus:call(NM_DEST, path, WIFI_IFACE, "GetAccessPoints", function(values: { any }?, err: string?)
        if not running then
            return
        end
        local raw_paths = dbus_util.first_reply(values, err)
        if type(raw_paths) ~= "table" then
            return
        end
        local paths: { string } = {}
        for _, p in ipairs(raw_paths :: { unknown }) do
            if type(p) == "string" then
                paths[#paths + 1] = p
            end
        end
        local remaining = #paths
        if remaining == 0 then
            networks_sig:set({})
            return
        end

        local by_ssid: { [string]: WifiNetwork } = {}
        local function done_one()
            remaining -= 1
            if remaining > 0 then
                return
            end
            local out: { WifiNetwork } = {}
            for _, item in pairs(by_ssid) do
                out[#out + 1] = item
            end
            table.sort(out, function(a: WifiNetwork, b: WifiNetwork)
                if a.active ~= b.active then
                    return a.active
                end
                if a.strength ~= b.strength then
                    return a.strength > b.strength
                end
                return a.ssid < b.ssid
            end)
            networks_sig:set(out)
        end

        for _, ap_path in ipairs(paths) do
            bus:call(
                NM_DEST,
                ap_path,
                PROPS_IFACE,
                "GetAll",
                { args = { AP_IFACE } },
                function(avalues: { any }?, aerr: string?)
                    local raw_ap = dbus_util.first_reply(avalues, aerr)
                    if type(raw_ap) == "table" then
                        local p = raw_ap :: { [string]: unknown }
                        local ssid = decode_ssid(p.Ssid)
                        if ssid ~= nil then
                            local strength = tonumber(p.Strength) or 0
                            local secured = (tonumber(p.Flags) or 0) > 0
                                or (tonumber(p.WpaFlags) or 0) > 0
                                or (tonumber(p.RsnFlags) or 0) > 0
                            local is_active = ap_path == active_ap_path
                            local prev = by_ssid[ssid]
                            if prev == nil or is_active or (not prev.active and strength > prev.strength) then
                                by_ssid[ssid] = {
                                    ssid = ssid,
                                    strength = strength,
                                    secured = secured,
                                    active = is_active,
                                    ap_path = ap_path,
                                }
                            end
                        end
                    end
                    done_one()
                end
            )
        end
    end)
end

local function probe_devices()
    local bus = sys_bus
    if not running or bus == nil then
        return
    end
    bus:call(NM_DEST, NM_PATH, NM_IFACE, "GetDevices", function(values: { any }?, err: string?)
        if not running then
            return
        end
        local raw_devices = dbus_util.first_reply(values, err)
        if type(raw_devices) ~= "table" then
            return
        end
        local devices: { string } = {}
        for _, d in ipairs(raw_devices :: { unknown }) do
            if type(d) == "string" then
                devices[#devices + 1] = d
            end
        end
        local eth_connected = false
        local wifi_connected = false
        local remaining = #devices
        if remaining == 0 then
            return
        end

        local function finish()
            remaining -= 1
            if remaining > 0 then
                return
            end
            local cur = table.clone(state_sig:peek())
            if wifi_connected then
                cur.kind = "wifi"
                cur.connected = true
            elseif eth_connected then
                cur.kind = "ethernet"
                cur.connected = true
                cur.ssid = nil
                cur.strength = 100
            else
                cur.kind = "none"
                cur.connected = false
                cur.ssid = nil
                cur.strength = 0
            end
            state_sig:set(cur)
            if wifi_dev_path ~= nil then
                refresh_access_points()
            end
        end

        for _, dev_path in ipairs(devices) do
            bus:call(
                NM_DEST,
                dev_path,
                PROPS_IFACE,
                "GetAll",
                { args = { DEV_IFACE } },
                function(dvalues: { any }?, derr: string?)
                    local raw_dev = dbus_util.first_reply(dvalues, derr)
                    if type(raw_dev) == "table" then
                        local p = raw_dev :: { [string]: unknown }
                        local dtype = tonumber(p.DeviceType) or 0
                        local dstate = tonumber(p.State) or 0
                        if dtype == 1 and dstate == 100 then
                            eth_connected = true
                        elseif dtype == 2 then
                            wifi_dev_path = dev_path
                            if dstate == 100 then
                                wifi_connected = true
                                bus:call(
                                    NM_DEST,
                                    dev_path,
                                    PROPS_IFACE,
                                    "Get",
                                    { args = { WIFI_IFACE, "ActiveAccessPoint" } },
                                    function(apvalues: { any }?, aperr: string?)
                                        local ap = dbus_util.first_reply(apvalues, aperr)
                                        if type(ap) == "string" then
                                            active_ap_path = ap
                                            fetch_active_ap(ap)
                                        end
                                    end
                                )
                            else
                                active_ap_path = nil
                            end
                        end
                    end
                    finish()
                end
            )
        end
    end)
end

local function refresh_nm()
    local bus = sys_bus
    if not running or bus == nil then
        return
    end
    bus:call(
        NM_DEST,
        NM_PATH,
        PROPS_IFACE,
        "GetAll",
        { args = { NM_IFACE } },
        function(values: { any }?, err: string?)
            if not running then
                return
            end
            local raw = dbus_util.first_reply(values, err)
            if type(raw) ~= "table" then
                return
            end
            local props = raw :: { [string]: unknown }
            local nm_state = tonumber(props.State) or 0
            local cur = table.clone(state_sig:peek())
            cur.available = true
            cur.wifi_enabled = props.WirelessEnabled == true
            cur.connected = nm_state >= 50
            state_sig:set(cur)
            if not available_sig:peek() then
                available_sig:set(true)
            end
            probe_devices()
        end
    )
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
            sender = NM_DEST,
            path = NM_PATH,
            interface = PROPS_IFACE,
            member = "PropertiesChanged",
        },
        function()
            refresh_nm()
        end
    )
    if u1 ~= nil then
        unsubs[#unsubs + 1] = u1
    end

    local u2 = bus:subscribe(
        {
            sender = NM_DEST,
            interface = DEV_IFACE,
            member = "StateChanged",
        },
        function()
            refresh_nm()
        end
    )
    if u2 ~= nil then
        unsubs[#unsubs + 1] = u2
    end

    refresh_nm()
    return true, nil
end

local function on_lazy()
    start_service()
end

network.state = state.lazy(state_sig, on_lazy)
network.available = state.lazy(available_sig, on_lazy)
network.networks = state.lazy(networks_sig, on_lazy)

function network.start(): (boolean, string?)
    return start_service()
end

function network.stop()
    running = false
    for _, unsub in ipairs(unsubs) do
        unsub()
    end
    table.clear(unsubs)
    sys_bus = nil
end

function network.refresh()
    start_service()
    refresh_nm()
end

function network.scan()
    start_service()
    local bus = sys_bus
    local path = wifi_dev_path
    if bus == nil or path == nil then
        return
    end
    bus:call(
        NM_DEST,
        path,
        WIFI_IFACE,
        "RequestScan",
        { signature = "a{sv}", args = { {} } },
        function()
            refresh_access_points()
        end
    )
end

function network.set_wifi(enabled: boolean)
    start_service()
    local bus = sys_bus
    if bus == nil then
        return
    end
    dbus_util.set_property(
        bus,
        NM_DEST,
        NM_PATH,
        NM_IFACE,
        "WirelessEnabled",
        enabled == true,
        function()
            refresh_nm()
        end
    )
end

function network.connect(ssid: string, password: string?, cb: ((boolean) -> ())?)
    start_service()
    local args: { string } = { "device", "wifi", "connect", ssid }
    if password ~= nil and #password > 0 then
        args[#args + 1] = "password"
        args[#args + 1] = password
    end
    local ok = process.exec("nmcli", args, function(res: process.ExecResult)
        local success = res.ok and res.code == 0
        refresh_nm()
        if cb ~= nil then
            cb(success)
        end
    end)
    if not ok and cb ~= nil then
        cb(false)
    end
end

function network.disconnect(cb: ((boolean) -> ())?)
    start_service()
    local bus = sys_bus
    local path = wifi_dev_path
    if bus == nil or path == nil then
        if cb ~= nil then
            cb(false)
        end
        return
    end
    bus:call(NM_DEST, path, DEV_IFACE, "Disconnect", function(_values: { any }?, err: string?)
        refresh_nm()
        if cb ~= nil then
            cb(err == nil)
        end
    end)
end

return network

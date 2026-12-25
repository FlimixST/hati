--!strict

local _, req = ...
local dbus = require("@hati/dbus")
local dbus_util = req("@hati/modules/dbus_util")
local state = require("@hati/state")
local process = require("@hati/process")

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
local sys_bus: dbus.DbusBus? = nil
local wifi_dev_path: string? = nil
local active_ap_path: string? = nil
local initialized = false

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
    if not sys_bus or ap_path == "/" or #ap_path == 0 then
        local cur = table.clone(state_sig:peek())
        cur.ssid = nil
        cur.strength = 0
        state_sig:set(cur)
        return
    end
    sys_bus:call(NM_DEST, ap_path, PROPS_IFACE, "GetAll", { AP_IFACE }, function(ok: boolean, res: unknown)
        local raw = dbus_util.first_reply(ok, res)
        if type(raw) ~= "table" then return end
        local props = raw :: { [string]: unknown }
        local cur = table.clone(state_sig:peek())
        cur.ssid = decode_ssid(props.Ssid)
        cur.strength = tonumber(props.Strength) or 0
        state_sig:set(cur)
    end)
end

local function refresh_access_points()
    local bus = sys_bus
    local path = wifi_dev_path
    if not bus or not path then return end
    bus:call(NM_DEST, path, WIFI_IFACE, "GetAccessPoints", {}, function(ok: boolean, res: unknown)
        local raw_paths = dbus_util.first_reply(ok, res)
        if type(raw_paths) ~= "table" then return end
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
            if remaining > 0 then return end
            local out: { WifiNetwork } = {}
            for _, item in pairs(by_ssid) do
                out[#out + 1] = item
            end
            table.sort(out, function(a: WifiNetwork, b: WifiNetwork)
                if a.active ~= b.active then return a.active end
                if a.strength ~= b.strength then return a.strength > b.strength end
                return a.ssid < b.ssid
            end)
            networks_sig:set(out)
        end

        for _, ap_path in ipairs(paths) do
            bus:call(NM_DEST, ap_path, PROPS_IFACE, "GetAll", { AP_IFACE }, function(aok: boolean, ares: unknown)
                local raw_ap = dbus_util.first_reply(aok, ares)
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
                        if not prev or is_active or (not prev.active and strength > prev.strength) then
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
            end)
        end
    end)
end

local function probe_devices()
    local bus = sys_bus
    if not bus then return end
    bus:call(NM_DEST, NM_PATH, NM_IFACE, "GetDevices", {}, function(ok: boolean, res: unknown)
        local raw_devices = dbus_util.first_reply(ok, res)
        if type(raw_devices) ~= "table" then return end
        local devices: { string } = {}
        for _, d in ipairs(raw_devices :: { unknown }) do
            if type(d) == "string" then
                devices[#devices + 1] = d
            end
        end
        local eth_connected = false
        local wifi_connected = false
        local remaining = #devices
        if remaining == 0 then return end

        local function finish()
            remaining -= 1
            if remaining > 0 then return end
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
            bus:call(NM_DEST, dev_path, PROPS_IFACE, "GetAll", { DEV_IFACE }, function(dok: boolean, dres: unknown)
                local raw_dev = dbus_util.first_reply(dok, dres)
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
                            bus:call(NM_DEST, dev_path, PROPS_IFACE, "Get", { WIFI_IFACE, "ActiveAccessPoint" }, function(apok: boolean, apres: unknown)
                                local ap = dbus_util.first_reply(apok, apres)
                                if type(ap) == "string" then
                                    active_ap_path = ap
                                    fetch_active_ap(ap)
                                end
                            end)
                        else
                            active_ap_path = nil
                        end
                    end
                end
                finish()
            end)
        end
    end)
end

local function refresh_nm()
    if not sys_bus then return end
    sys_bus:call(NM_DEST, NM_PATH, PROPS_IFACE, "GetAll", { NM_IFACE }, function(ok: boolean, res: unknown)
        local raw = dbus_util.first_reply(ok, res)
        if type(raw) ~= "table" then return end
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
    end)
end

local function ensure_init()
    if initialized then return end
    initialized = true
    local bus = get_bus()
    if not bus then return end
    sys_bus = bus

    bus:on(NM_DEST, NM_PATH, PROPS_IFACE, "PropertiesChanged", function()
        refresh_nm()
    end)
    bus:on(NM_DEST, nil, DEV_IFACE, "StateChanged", function()
        refresh_nm()
    end)
    refresh_nm()
end

network.state = state.lazy(state_sig, ensure_init)
network.available = state.lazy(available_sig, ensure_init)
network.networks = state.lazy(networks_sig, ensure_init)

function network.refresh()
    ensure_init()
    refresh_nm()
end

function network.scan()
    ensure_init()
    local path = wifi_dev_path
    if not sys_bus or not path then return end
    sys_bus:call_typed(NM_DEST, path, WIFI_IFACE, "RequestScan", "a{sv}", { {} }, function()
        refresh_access_points()
    end)
end

function network.set_wifi(enabled: boolean)
    ensure_init()
    if not sys_bus then return end
    dbus_util.set_property(
        sys_bus,
        NM_DEST,
        NM_PATH,
        NM_IFACE,
        "WirelessEnabled",
        { signature = "b", value = enabled == true },
        function()
            refresh_nm()
        end
    )
end

function network.connect(ssid: string, password: string?, cb: ((boolean) -> ())?)
    ensure_init()
    local argv = { "nmcli", "device", "wifi", "connect", ssid }
    if password and #password > 0 then
        argv[#argv + 1] = "password"
        argv[#argv + 1] = password
    end
    process.exec(argv, function(ok: boolean, res: process.ExecResult)
        local success = ok and res.code == 0
        refresh_nm()
        if cb then cb(success) end
    end)
end

function network.disconnect(cb: ((boolean) -> ())?)
    ensure_init()
    local path = wifi_dev_path
    if not sys_bus or not path then
        if cb then cb(false) end
        return
    end
    sys_bus:call(NM_DEST, path, DEV_IFACE, "Disconnect", {}, function(ok: boolean)
        refresh_nm()
        if cb then cb(ok) end
    end)
end

return network

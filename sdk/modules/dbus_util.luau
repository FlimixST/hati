--!strict

local dbus = require("@hati/dbus")

local DBUS_DEST = "org.freedesktop.DBus"
local DBUS_PATH = "/org/freedesktop/DBus"
local DBUS_IFACE = "org.freedesktop.DBus"
local PROPS_IFACE = "org.freedesktop.DBus.Properties"
local OBJ_MGR_IFACE = "org.freedesktop.DBus.ObjectManager"
local LOGIN1_DEST = "org.freedesktop.login1"

local dbus_util = {
    DBUS_DEST = DBUS_DEST,
    DBUS_PATH = DBUS_PATH,
    DBUS_IFACE = DBUS_IFACE,
    PROPS_IFACE = PROPS_IFACE,
    OBJ_MGR_IFACE = OBJ_MGR_IFACE,
    LOGIN1_DEST = LOGIN1_DEST,
}

function dbus_util.first_reply(values: { any }?, err: string?): unknown
    if err ~= nil or type(values) ~= "table" then
        return nil
    end
    return values[1]
end

function dbus_util.set_property(
    bus: dbus.DbusHandle,
    dest: string,
    path: string,
    iface: string,
    prop: string,
    value: any,
    cb: ((ok: boolean, err: string?) -> ())?
)
    -- v0.3 call_typed wraps the third argument as a D-Bus variant automatically for "v".
    bus:call(
        dest,
        path,
        PROPS_IFACE,
        "Set",
        {
            signature = "ssv",
            args = { iface, prop, value },
        },
        function(_values: { any }?, err: string?)
            if cb ~= nil then
                cb(err == nil, err)
            end
        end
    )
end

function dbus_util.lazy_bus(kind: "session" | "system"): () -> (dbus.DbusHandle?, string?)
    local tried = false
    local cached: dbus.DbusHandle? = nil
    local cached_err: string? = nil

    return function(): (dbus.DbusHandle?, string?)
        if not tried then
            tried = true
            local fn = if kind == "session" then dbus.session else dbus.system
            local ok, bus_or_err, err = pcall(fn)
            if ok and bus_or_err ~= nil then
                cached = bus_or_err :: dbus.DbusHandle
            else
                cached_err = if not ok then tostring(bus_or_err) else tostring(err or "dbus unavailable")
            end
        end
        return cached, cached_err
    end
end

return dbus_util

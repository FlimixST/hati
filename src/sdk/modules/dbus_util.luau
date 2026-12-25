--!strict

local dbus = require("@hati/dbus")

local PROPS_IFACE = "org.freedesktop.DBus.Properties"
local LOGIN1_DEST = "org.freedesktop.login1"

local dbus_util = {
    PROPS_IFACE = PROPS_IFACE,
    LOGIN1_DEST = LOGIN1_DEST,
}

function dbus_util.first_reply(ok: boolean, res: unknown): unknown
    if not ok or type(res) ~= "table" then
        return nil
    end
    return (res :: { unknown })[1]
end

function dbus_util.set_property(
    bus: dbus.DbusBus,
    dest: string,
    path: string,
    iface: string,
    prop: string,
    val: dbus.DbusVariant,
    cb: ((ok: boolean, res: unknown) -> ())?
)
    bus:call_typed(
        dest,
        path,
        PROPS_IFACE,
        "Set",
        "ssv",
        { iface, prop, val },
        cb or function() end
    )
end

function dbus_util.lazy_bus(kind: "session" | "system"): () -> (dbus.DbusBus?, string?)
    local tried = false
    local cached: dbus.DbusBus? = nil
    local cached_err: string? = nil

    return function(): (dbus.DbusBus?, string?)
        if not tried then
            tried = true
            local fn = if kind == "session" then dbus.session else dbus.system
            local ok, bus_or_err, err = pcall(fn)
            if ok and bus_or_err ~= nil then
                cached = bus_or_err :: dbus.DbusBus
            else
                cached_err = if not ok then tostring(bus_or_err) else tostring(err or "dbus unavailable")
            end
        end
        return cached, cached_err
    end
end

return dbus_util

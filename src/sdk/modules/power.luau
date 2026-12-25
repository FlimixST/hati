--!strict

local _, req = ...
local dbus = require("@hati/dbus")
local dbus_util = req("@hati/modules/dbus_util")
local state = require("@hati/state")
local process = require("@hati/process")

local LOGIN1_DEST = dbus_util.LOGIN1_DEST
local LOGIN1_PATH = "/org/freedesktop/login1"
local LOGIN1_IFACE = "org.freedesktop.login1.Manager"
local PROPS = dbus_util.PROPS_IFACE

local PPD_CANDIDATES = {
    { dest = "org.freedesktop.UPower.PowerProfiles", path = "/org/freedesktop/UPower/PowerProfiles", iface = "org.freedesktop.UPower.PowerProfiles" },
    { dest = "net.hadess.PowerProfiles", path = "/net/hadess/PowerProfiles", iface = "net.hadess.PowerProfiles" },
}

local power = {}

local available_sig = state.signal(false)
local profile_sig = state.signal(nil :: string?)
local profiles_sig = state.signal({} :: { string })

local get_bus = dbus_util.lazy_bus("system")
local sys_bus: dbus.DbusBus? = nil
local ppd: { dest: string, path: string, iface: string }? = nil
local initialized = false

local function apply_ppd_props(props_raw: unknown)
    if type(props_raw) ~= "table" then return end
    local props = props_raw :: { [string]: unknown }
    if type(props.ActiveProfile) == "string" then
        profile_sig:set(props.ActiveProfile)
    end
    if type(props.Profiles) == "table" then
        local names: { string } = {}
        for _, entry in ipairs(props.Profiles :: { unknown }) do
            if type(entry) == "table" then
                local prof = (entry :: { [string]: unknown }).Profile
                if type(prof) == "string" then
                    names[#names + 1] = prof
                end
            end
        end
        if #names > 0 then
            profiles_sig:set(names)
        end
    end
end

local function probe_ppd(index: number)
    local bus = sys_bus
    if not bus or index > #PPD_CANDIDATES then return end
    local cand = PPD_CANDIDATES[index]
    bus:call(cand.dest, cand.path, PROPS, "GetAll", { cand.iface }, function(ok: boolean, res: unknown)
        local first = dbus_util.first_reply(ok, res)
        if type(first) == "table" then
            ppd = cand
            apply_ppd_props(first)
            bus:on(cand.dest, cand.path, PROPS, "PropertiesChanged", function(args: { unknown })
                if args[1] == cand.iface then
                    apply_ppd_props(args[2])
                end
            end)
        else
            probe_ppd(index + 1)
        end
    end)
end

local function ensure_init()
    if initialized then return end
    initialized = true
    local bus = get_bus()
    if not bus then return end
    sys_bus = bus
    available_sig:set(true)
    probe_ppd(1)
end

power.available = state.lazy(available_sig, ensure_init)
power.profile = state.lazy(profile_sig, ensure_init)
power.profiles = state.lazy(profiles_sig, ensure_init)

function power.set_profile(name: string): boolean
    ensure_init()
    local target = ppd
    if not sys_bus or not target then return false end
    dbus_util.set_property(
        sys_bus,
        target.dest,
        target.path,
        target.iface,
        "ActiveProfile",
        { signature = "s", value = name },
        function(ok: boolean)
            if ok then profile_sig:set(name) end
        end
    )
    return true
end

local function login1_action(member: string): boolean
    ensure_init()
    if not sys_bus then return false end
    sys_bus:call_typed(LOGIN1_DEST, LOGIN1_PATH, LOGIN1_IFACE, member, "b", { true }, function() end)
    return true
end

function power.suspend(): boolean
    return login1_action("Suspend")
end

function power.reboot(): boolean
    return login1_action("Reboot")
end

function power.shutdown(): boolean
    return login1_action("PowerOff")
end

function power.lock(cmd: { string }?): boolean
    if cmd and #cmd > 0 then
        return process.spawn(cmd, { detached = true }) ~= nil
    end
    ensure_init()
    if sys_bus then
        sys_bus:call(LOGIN1_DEST, "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session", "Lock", {}, function() end)
        return true
    end
    return false
end

return power

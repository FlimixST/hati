--!strict

local dbus = require("@hati/dbus")
local process = require("@hati/process")
local state = require("@hati/state")
local dbus_util = require("./dbus_util")

export type PowerState = {
    available: boolean,
    profile: string?,
    profiles: { string },
}

type PpdTarget = {
    dest: string,
    path: string,
    iface: string,
}

local LOGIN1_DEST = dbus_util.LOGIN1_DEST
local LOGIN1_PATH = "/org/freedesktop/login1"
local LOGIN1_IFACE = "org.freedesktop.login1.Manager"
local SESSION_PATH = "/org/freedesktop/login1/session/auto"
local SESSION_IFACE = "org.freedesktop.login1.Session"
local PROPS_IFACE = dbus_util.PROPS_IFACE

local PPD_CANDIDATES: { PpdTarget } = {
    {
        dest = "org.freedesktop.UPower.PowerProfiles",
        path = "/org/freedesktop/UPower/PowerProfiles",
        iface = "org.freedesktop.UPower.PowerProfiles",
    },
    {
        dest = "net.hadess.PowerProfiles",
        path = "/net/hadess/PowerProfiles",
        iface = "net.hadess.PowerProfiles",
    },
}

local power = {}

local available_sig = state.signal(false)
local profile_sig = state.signal(nil :: string?)
local profiles_sig = state.signal({} :: { string })
local state_sig = state.signal({
    available = false,
    profile = nil,
    profiles = {},
} :: PowerState)

local get_bus = dbus_util.lazy_bus("system")
local sys_bus: dbus.DbusHandle? = nil
local ppd: PpdTarget? = nil
local stop_ppd_watch: (() -> ())? = nil
local running = false

local function publish_state()
    state_sig:set({
        available = available_sig:peek(),
        profile = profile_sig:peek(),
        profiles = profiles_sig:peek(),
    })
end

local function apply_ppd_props(props_raw: unknown)
    if type(props_raw) ~= "table" then
        return
    end
    local props = props_raw :: { [string]: unknown }
    local changed = false
    if type(props.ActiveProfile) == "string" and #props.ActiveProfile > 0 then
        profile_sig:set(props.ActiveProfile)
        changed = true
    end
    if type(props.Profiles) == "table" then
        local names: { string } = {}
        for _, entry in ipairs(props.Profiles :: { unknown }) do
            if type(entry) == "table" then
                local prof = (entry :: { [string]: unknown }).Profile
                if type(prof) == "string" and #prof > 0 then
                    names[#names + 1] = prof
                end
            end
        end
        if #names > 0 then
            profiles_sig:set(names)
            changed = true
        end
    end
    if changed then
        publish_state()
    end
end

local function watch_ppd(bus: dbus.DbusHandle, target: PpdTarget)
    if stop_ppd_watch ~= nil then
        stop_ppd_watch()
        stop_ppd_watch = nil
    end
    local unsub = bus:subscribe(
        {
            sender = target.dest,
            path = target.path,
            interface = PROPS_IFACE,
            member = "PropertiesChanged",
        },
        function(ev)
            if ev.args[1] == target.iface then
                apply_ppd_props(ev.args[2])
            end
        end
    )
    stop_ppd_watch = unsub
end

local function probe_ppd(index: number)
    local bus = sys_bus
    if not running or bus == nil or index > #PPD_CANDIDATES then
        return
    end
    local cand = PPD_CANDIDATES[index]
    bus:call(
        cand.dest,
        cand.path,
        PROPS_IFACE,
        "GetAll",
        { args = { cand.iface } },
        function(values: { any }?, err: string?)
            if not running then
                return
            end
            local first = dbus_util.first_reply(values, err)
            if type(first) == "table" then
                ppd = cand
                apply_ppd_props(first)
                watch_ppd(bus, cand)
            else
                probe_ppd(index + 1)
            end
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
    available_sig:set(true)
    publish_state()
    probe_ppd(1)
    return true, nil
end

local function on_lazy()
    start_service()
end

power.state = state.lazy(state_sig, on_lazy)
power.available = state.lazy(available_sig, on_lazy)
power.profile = state.lazy(profile_sig, on_lazy)
power.profiles = state.lazy(profiles_sig, on_lazy)

function power.start(): (boolean, string?)
    return start_service()
end

function power.stop()
    running = false
    if stop_ppd_watch ~= nil then
        stop_ppd_watch()
        stop_ppd_watch = nil
    end
    ppd = nil
    sys_bus = nil
end

function power.refresh()
    local ok = start_service()
    local bus = sys_bus
    if not ok or bus == nil then
        return
    end
    local target = ppd
    if target ~= nil then
        bus:call(
            target.dest,
            target.path,
            PROPS_IFACE,
            "GetAll",
            { args = { target.iface } },
            function(values: { any }?, err: string?)
                local first = dbus_util.first_reply(values, err)
                if type(first) == "table" then
                    apply_ppd_props(first)
                end
            end
        )
    else
        probe_ppd(1)
    end
end

function power.set_profile(name: string): boolean
    start_service()
    local bus = sys_bus
    local target = ppd
    if bus == nil or target == nil then
        return false
    end
    dbus_util.set_property(
        bus,
        target.dest,
        target.path,
        target.iface,
        "ActiveProfile",
        name,
        function(ok: boolean)
            if ok then
                profile_sig:set(name)
                publish_state()
            end
        end
    )
    return true
end

local function login1_action(member: string): boolean
    start_service()
    local bus = sys_bus
    if bus == nil then
        return false
    end
    bus:call(
        LOGIN1_DEST,
        LOGIN1_PATH,
        LOGIN1_IFACE,
        member,
        { signature = "b", args = { true } },
        function() end
    )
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
    if cmd ~= nil and #cmd > 0 then
        local args: { string } = {}
        for i = 2, #cmd do
            args[#args + 1] = cmd[i]
        end
        local ok = process.spawn_detached(cmd[1], args)
        return ok
    end
    start_service()
    local bus = sys_bus
    if bus ~= nil then
        bus:call(LOGIN1_DEST, SESSION_PATH, SESSION_IFACE, "Lock", function() end)
        return true
    end
    return false
end

return power

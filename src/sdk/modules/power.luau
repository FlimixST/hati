--!strict

local _, req = ...
local dbus = req("@hati/dbus")
local state = req("@hati/state")
local process = req("@hati/process")

local LOGIN1_DEST = "org.freedesktop.login1"
local LOGIN1_PATH = "/org/freedesktop/login1"
local LOGIN1_IFACE = "org.freedesktop.login1.Manager"
local PROPS = "org.freedesktop.DBus.Properties"

local PPD_CANDIDATES = {
    { dest = "org.freedesktop.UPower.PowerProfiles", path = "/org/freedesktop/UPower/PowerProfiles", iface = "org.freedesktop.UPower.PowerProfiles" },
    { dest = "net.hadess.PowerProfiles", path = "/net/hadess/PowerProfiles", iface = "net.hadess.PowerProfiles" },
}

local power = {}

local profile_sig = state.signal("unknown")
local profiles_sig = state.signal({} :: { string })

local sys_bus: any = nil
local ppd: { dest: string, path: string, iface: string }? = nil
local initialized = false

local function apply_ppd_props(props: any)
    if type(props) ~= "table" then return end
    if type(props.ActiveProfile) == "string" then
        profile_sig:set(props.ActiveProfile)
    end
    if type(props.Profiles) == "table" then
        local names: { string } = {}
        for _, entry in ipairs(props.Profiles) do
            if type(entry) == "table" and type(entry.Profile) == "string" then
                names[#names + 1] = entry.Profile
            end
        end
        if #names > 0 then
            profiles_sig:set(names)
        end
    end
end

local function probe_ppd(index: number)
    if not sys_bus or index > #PPD_CANDIDATES then return end
    local cand = PPD_CANDIDATES[index]
    sys_bus:call(cand.dest, cand.path, PROPS, "GetAll", { cand.iface }, function(ok: boolean, res: any)
        if ok and type(res) == "table" and type(res[1]) == "table" then
            ppd = cand
            apply_ppd_props(res[1])
            sys_bus:on(cand.dest, cand.path, PROPS, "PropertiesChanged", function(args: any)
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
    local ok, bus = pcall(dbus.system)
    if not ok or not bus then return end
    sys_bus = bus
    probe_ppd(1)
end

power.profile = state.lazy(profile_sig, ensure_init)
power.profiles = state.lazy(profiles_sig, ensure_init)

function power.set_profile(name: string): boolean
    ensure_init()
    if not sys_bus or not ppd then return false end
    local target = ppd
    sys_bus:call_typed(
        target.dest,
        target.path,
        PROPS,
        "Set",
        "ssv",
        { target.iface, "ActiveProfile", { signature = "s", value = name } },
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

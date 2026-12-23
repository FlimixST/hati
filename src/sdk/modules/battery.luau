--!strict

local _, req = ...
local fs = req("@hati/fs")
local state = req("@hati/state")
local time = req("@hati/time")

local root = "/sys/class/power_supply"

local battery = {}
local info_sig = state.signal(nil :: any)
local started = false

local function refresh()
    local entries = fs.list(root)
    if type(entries) ~= "table" then return end
    local found: any = nil
    for _, name in ipairs(entries) do
        local path = root .. "/" .. name
        local kind = fs.read(path .. "/type")
        if not kind or kind:gsub("%s", "") ~= "Battery" then continue end
        local scope = (fs.read(path .. "/scope") or ""):gsub("%s", "")
        if scope == "Device" then continue end
        local cap = tonumber(fs.read(path .. "/capacity") or "")
        if cap == nil then continue end
        local status = (fs.read(path .. "/status") or "Unknown"):gsub("%s", "")
        found = {
            name = name,
            percent = math.clamp(cap, 0, 100),
            state = status,
            charging = status == "Charging" or status == "Full",
        }
        break
    end

    local current = info_sig:peek()
    local changed = (found == nil) ~= (current == nil)
    if not changed and found and current then
        changed = found.percent ~= current.percent or found.state ~= current.state
    end
    if changed then
        info_sig:set(found)
    end
end

local function start()
    if started then return end
    started = true
    refresh()
    time.every(2000, refresh)
end

battery.info = state.lazy(info_sig, start)

return battery

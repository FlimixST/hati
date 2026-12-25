--!strict

local fs = require("@hati/fs")
local state = require("@hati/state")
local time = require("@hati/time")

export type Info = {
    name: string,
    percent: number,
    state: string,
    charging: boolean,
}

local root = "/sys/class/power_supply"

local battery = {}
local state_sig = state.signal(nil :: Info?)
local available_sig = state.signal(false)
local timer_id: number? = nil

local function poll()
    local entries = fs.list(root)
    local found: Info? = nil
    if type(entries) == "table" then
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
    end

    local has = found ~= nil
    if available_sig:peek() ~= has then
        available_sig:set(has)
    end

    local current = state_sig:peek()
    local changed = (found == nil) ~= (current == nil)
    if not changed and found and current then
        changed = found.percent ~= current.percent or found.state ~= current.state
    end
    if changed then
        state_sig:set(found)
    end
end

local function ensure_started()
    if timer_id ~= nil then return end
    poll()
    timer_id = time.every(2000, poll)
end

battery.state = state.lazy(state_sig, ensure_started)
battery.available = state.lazy(available_sig, ensure_started)

function battery.refresh()
    poll()
end

function battery.stop()
    if timer_id ~= nil then
        time.cancel(timer_id)
        timer_id = nil
    end
end

return battery

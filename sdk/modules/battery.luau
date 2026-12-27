--!strict

local fs = require("@hati/fs")
local state = require("@hati/state")
local time = require("@hati/time")

export type BatteryInfo = {
    name: string,
    percent: number,
    status: string,
    charging: boolean,
}

local POWER_SUPPLY_ROOT = "/sys/class/power_supply"

local battery = {}

local state_sig = state.signal(nil :: BatteryInfo?)
local available_sig = state.signal(false)
local interval_ms = 2000
local timer_id: number? = nil

local function read_trimmed(path: string): string?
    local raw = fs.read(path)
    if raw == nil then
        return nil
    end
    return (raw:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function poll()
    local entries = fs.list(POWER_SUPPLY_ROOT)
    local found: BatteryInfo? = nil
    if entries ~= nil then
        table.sort(entries)
        for _, name in ipairs(entries) do
            local base = POWER_SUPPLY_ROOT .. "/" .. name
            if read_trimmed(base .. "/type") ~= "Battery" then
                continue
            end
            -- Skip peripheral batteries such as mice, keyboards, and headsets.
            if read_trimmed(base .. "/scope") == "Device" then
                continue
            end
            local cap_raw = read_trimmed(base .. "/capacity")
            local cap = if cap_raw ~= nil then tonumber(cap_raw) else nil
            if cap == nil then
                continue
            end
            local status = read_trimmed(base .. "/status") or "Unknown"
            found = {
                name = name,
                percent = math.clamp(math.floor(cap + 0.5), 0, 100),
                status = status,
                charging = status == "Charging" or status == "Full",
            }
            break
        end
    end

    local has_battery = found ~= nil
    if available_sig:peek() ~= has_battery then
        available_sig:set(has_battery)
    end

    local current = state_sig:peek()
    local changed = (found == nil) ~= (current == nil)
    if not changed and found ~= nil and current ~= nil then
        changed = found.name ~= current.name
            or found.percent ~= current.percent
            or found.status ~= current.status
    end
    if changed then
        state_sig:set(found)
    end
end

local function ensure_started()
    if timer_id ~= nil then
        return
    end
    poll()
    timer_id = time.every(interval_ms, poll)
end

battery.state = state.lazy(state_sig, ensure_started)
battery.available = state.lazy(available_sig, ensure_started)

function battery.start(): (boolean, string?)
    ensure_started()
    return true, nil
end

function battery.stop()
    if timer_id ~= nil then
        time.cancel(timer_id)
        timer_id = nil
    end
end

function battery.refresh()
    poll()
end

function battery.set_interval(ms: number)
    interval_ms = math.max(500, math.floor(ms))
    if timer_id ~= nil then
        time.cancel(timer_id)
        timer_id = time.every(interval_ms, poll)
    end
end

return battery

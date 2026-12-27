--!strict

local dbus = require("@hati/dbus")
local fs = require("@hati/fs")
local state = require("@hati/state")

export type BrightnessState = {
    device: string?,
    percent: number,
    raw: number,
    max: number,
}

local BACKLIGHT_ROOT = "/sys/class/backlight"
local LOGIN1_DEST = "org.freedesktop.login1"
local LOGIN1_PATH = "/org/freedesktop/login1/session/auto"
local LOGIN1_IFACE = "org.freedesktop.login1.Session"

local brightness = {}

local state_sig = state.signal({
    device = nil,
    percent = 100,
    raw = 100,
    max = 100,
} :: BrightnessState)
local percent_sig = state.signal(100)
local available_sig = state.signal(false)

local device_name: string? = nil
local device_dir: string? = nil
local max_raw = 100
local started = false
local unwatch: (() -> ())? = nil
local system_bus: dbus.DbusHandle? = nil
local bus_attempted = false

local function read_num(path: string): number?
    local raw = fs.read(path)
    if raw == nil then
        return nil
    end
    return tonumber(raw:match("%d+"))
end

local function get_system_bus(): dbus.DbusHandle?
    if not bus_attempted then
        bus_attempted = true
        local handle = dbus.system()
        system_bus = handle
    end
    return system_bus
end

local function update_from_sysfs()
    local dir = device_dir
    if dir == nil or max_raw <= 0 then
        return
    end
    local cur = read_num(dir .. "/brightness")
    if cur == nil then
        return
    end
    local pct = math.clamp(math.floor((cur / max_raw) * 100 + 0.5), 0, 100)
    state.batch(function()
        percent_sig:set(pct)
        state_sig:set({
            device = device_name,
            percent = pct,
            raw = cur,
            max = max_raw,
        })
    end)
end

local function ensure_started()
    if started then
        return
    end
    started = true

    local entries = fs.list(BACKLIGHT_ROOT)
    if entries == nil then
        available_sig:set(false)
        return
    end

    -- Prefer the device with the highest resolution when both firmware and GPU backlights exist.
    local best_name: string? = nil
    local best_max = 0
    table.sort(entries)
    for _, name in ipairs(entries) do
        local m = read_num(BACKLIGHT_ROOT .. "/" .. name .. "/max_brightness")
        if m ~= nil and m > best_max then
            best_max = m
            best_name = name
        end
    end

    if best_name == nil then
        available_sig:set(false)
        return
    end

    local dir = BACKLIGHT_ROOT .. "/" .. best_name
    device_name = best_name
    device_dir = dir
    max_raw = best_max
    available_sig:set(true)
    update_from_sysfs()

    local stop_watch = fs.watch(dir, function(changed: string)
        if changed == "brightness" or changed == "actual_brightness" or changed == "" then
            update_from_sysfs()
        end
    end)
    unwatch = stop_watch
end

brightness.state = state.lazy(state_sig, ensure_started)
brightness.percent = state.lazy(percent_sig, ensure_started)
brightness.available = state.lazy(available_sig, ensure_started)

function brightness.start(): (boolean, string?)
    ensure_started()
    if not available_sig:peek() then
        return false, "no backlight device found"
    end
    return true, nil
end

function brightness.stop()
    if unwatch ~= nil then
        unwatch()
        unwatch = nil
    end
    started = false
end

function brightness.refresh()
    ensure_started()
    update_from_sysfs()
end

function brightness.device(): string?
    ensure_started()
    return device_name
end

function brightness.set(pct: number): boolean
    ensure_started()
    local name = device_name
    local dir = device_dir
    if name == nil or dir == nil or max_raw <= 0 then
        return false
    end

    local clamped = math.clamp(pct, 0, 100)
    local target_raw = math.floor((clamped / 100) * max_raw + 0.5)
    local rounded_pct = math.floor(clamped + 0.5)

    state.batch(function()
        percent_sig:set(rounded_pct)
        state_sig:set({
            device = name,
            percent = rounded_pct,
            raw = target_raw,
            max = max_raw,
        })
    end)

    -- Prefer logind so unprivileged sessions can change brightness without udev rules.
    local bus = get_system_bus()
    if bus ~= nil then
        local call_id = bus:call(
            LOGIN1_DEST,
            LOGIN1_PATH,
            LOGIN1_IFACE,
            "SetBrightness",
            {
                signature = "ssu",
                args = { "backlight", name, target_raw },
            },
            function(_values: { any }?, err: string?)
                if err ~= nil then
                    fs.write(dir .. "/brightness", tostring(target_raw))
                end
            end
        )
        if call_id ~= nil then
            return true
        end
    end

    local ok = fs.write(dir .. "/brightness", tostring(target_raw))
    return ok
end

function brightness.adjust(delta: number): boolean
    ensure_started()
    return brightness.set(percent_sig:peek() + delta)
end

return brightness

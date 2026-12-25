--!strict

local _, req = ...
local dbus_util = req("@hati/modules/dbus_util")
local fs = require("@hati/fs")
local state = require("@hati/state")

local BACKLIGHT_ROOT = "/sys/class/backlight"

local brightness = {}

local percent_sig = state.signal(100)
local available_sig = state.signal(false)
local device_name: string? = nil
local device_dir: string? = nil
local max_raw: number = 100
local initialized = false
local get_bus = dbus_util.lazy_bus("system")

local function read_num(path: string): number?
    local raw = fs.read(path)
    if not raw then return nil end
    return tonumber(raw:match("%d+"))
end

local function update_percent()
    if not device_dir or max_raw <= 0 then return end
    local cur = read_num(device_dir .. "/brightness")
    if cur == nil then return end
    local pct = math.clamp(math.floor((cur / max_raw) * 100 + 0.5), 0, 100)
    percent_sig:set(pct)
end

local function ensure_init()
    if initialized then return end
    initialized = true
    local entries = fs.list(BACKLIGHT_ROOT)
    if not entries then return end

    local best_name: string? = nil
    local best_max = 0
    for _, name in ipairs(entries) do
        local m = read_num(BACKLIGHT_ROOT .. "/" .. name .. "/max_brightness")
        if m and m > best_max then
            best_max = m
            best_name = name
        end
    end
    if not best_name then return end

    device_name = best_name
    local dir = BACKLIGHT_ROOT .. "/" .. best_name
    device_dir = dir
    max_raw = best_max
    available_sig:set(true)
    update_percent()

    fs.watch(dir, function(changed: string)
        if changed == "brightness" or changed == "actual_brightness" or changed == "" then
            update_percent()
        end
    end)
end

brightness.percent = state.lazy(percent_sig, ensure_init)
brightness.available = state.lazy(available_sig, ensure_init)

function brightness.device(): string?
    ensure_init()
    return device_name
end

function brightness.refresh()
    ensure_init()
    update_percent()
end

function brightness.set(pct: number): boolean
    ensure_init()
    local dir = device_dir
    if not device_name or not dir or max_raw <= 0 then return false end
    local clamped = math.clamp(pct, 0, 100)
    local target_raw = math.floor((clamped / 100) * max_raw + 0.5)
    percent_sig:set(math.floor(clamped + 0.5))

    local sys_bus = get_bus()
    if sys_bus then
        sys_bus:call_typed(
            dbus_util.LOGIN1_DEST,
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            { "backlight", device_name, target_raw },
            function(ok: boolean)
                if not ok then
                    fs.write(dir .. "/brightness", tostring(target_raw))
                end
            end
        )
        return true
    end

    local ok = fs.write(dir .. "/brightness", tostring(target_raw))
    return ok == true
end

function brightness.adjust(delta: number): boolean
    ensure_init()
    return brightness.set(percent_sig:peek() + delta)
end

return brightness

--!strict

local _, req = ...
local fs = req("@hati/fs")
local dbus = req("@hati/dbus")
local state = req("@hati/state")

local BACKLIGHT_ROOT = "/sys/class/backlight"

local brightness = {}

local percent_sig = state.signal(100)
local device_name: string? = nil
local device_dir: string? = nil
local max_raw: number = 100
local initialized = false
local sys_bus: any = nil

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
    device_dir = BACKLIGHT_ROOT .. "/" .. best_name
    max_raw = best_max
    update_percent()

    fs.watch(device_dir :: string, function(changed: string)
        if changed == "brightness" or changed == "actual_brightness" or changed == "" then
            update_percent()
        end
    end)
end

brightness.percent = state.lazy(percent_sig, ensure_init)

function brightness.available(): boolean
    ensure_init()
    return device_dir ~= nil
end

function brightness.device(): string?
    ensure_init()
    return device_name
end

function brightness.set(pct: number): boolean
    ensure_init()
    if not device_name or not device_dir or max_raw <= 0 then return false end
    local clamped = math.clamp(pct, 1, 100)
    local target_raw = math.max(1, math.floor((clamped / 100) * max_raw + 0.5))
    percent_sig:set(math.floor(clamped + 0.5))

    if sys_bus == nil then
        local ok, bus = pcall(dbus.system)
        if ok and bus then sys_bus = bus end
    end
    if sys_bus then
        sys_bus:call_typed(
            "org.freedesktop.login1",
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            "ssu",
            { "backlight", device_name, target_raw },
            function(ok: boolean)
                if not ok and device_dir then
                    fs.write(device_dir .. "/brightness", tostring(target_raw))
                end
            end
        )
        return true
    end

    local ok = fs.write(device_dir .. "/brightness", tostring(target_raw))
    return ok == true
end

function brightness.adjust(delta: number): boolean
    ensure_init()
    return brightness.set(percent_sig:peek() + delta)
end

return brightness

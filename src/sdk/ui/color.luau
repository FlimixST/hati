--!strict

export type Color = { number }

local color = {}

local TRANSPARENT: Color = { 0, 0, 0, 0 }
local hex_cache: { [string]: Color } = {}
local hex_cache_count = 0
local HEX_CACHE_MAX = 512

function color.parse(value: (Color | string)?, fallback: Color?): Color
    if value == nil then
        return fallback or TRANSPARENT
    end
    if type(value) == "table" then
        return { value[1] or 0, value[2] or 0, value[3] or 0, value[4] or 255 }
    end
    assert(type(value) == "string", "expected a color string or rgba table")
    local cached = hex_cache[value]
    if cached ~= nil then
        return cached
    end
    local hex = if value:byte(1) == 35 then value:sub(2) else value
    assert(#hex == 6 or #hex == 8, "expected #rrggbb or #rrggbbaa")
    local r = tonumber(hex:sub(1, 2), 16)
    local g = tonumber(hex:sub(3, 4), 16)
    local b = tonumber(hex:sub(5, 6), 16)
    local a = if #hex == 8 then tonumber(hex:sub(7, 8), 16) else 255
    assert(r and g and b and a, "expected hexadecimal color components")
    local parsed: Color = { r, g, b, a }
    if hex_cache_count >= HEX_CACHE_MAX then
        table.clear(hex_cache)
        hex_cache_count = 0
    end
    hex_cache[value] = parsed
    hex_cache_count += 1
    return parsed
end

function color.with_alpha(value: (Color | string)?, alpha: number): Color
    local c = color.parse(value)
    local clamped = math.clamp(alpha, 0, 1)
    return { c[1], c[2], c[3], math.floor(clamped * 255 + 0.5) }
end

function color.blend(base: Color | string, overlay: Color | string, alpha: number): Color
    local b = color.parse(base)
    local o = color.parse(overlay)
    local t = math.clamp(alpha, 0, 1)
    local inv = 1 - t
    return {
        math.floor(b[1] * inv + o[1] * t + 0.5),
        math.floor(b[2] * inv + o[2] * t + 0.5),
        math.floor(b[3] * inv + o[3] * t + 0.5),
        b[4],
    }
end

return color

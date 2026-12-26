--!strict

export type LineCap = "butt" | "round" | "square"
export type LineJoin = "miter" | "round" | "bevel"

local paths = {}
local TWO_PI = math.pi * 2

local function stroke(w: number, h: number, thickness: number, parts: {string}, precise: boolean): string
    local view = if precise then "%.1f %.1f" else "%d %d"
    local width = if precise then "%.2f" else "%.1f"
    return string.format(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ' .. view
            .. '"><path d="%s" fill="none" stroke="#ffffff" stroke-width="' .. width
            .. '" stroke-linecap="round" stroke-linejoin="round"/></svg>',
        w, h, table.concat(parts, if precise then "" else " "), thickness
    )
end

function paths.wave(w: number, h: number, amplitude: number, wavelength: number,
    phase: number, thickness: number, precise: boolean): string
    local pad = thickness * 0.5
    local span = math.max(1, w - thickness)
    local steps = if precise then math.clamp(math.floor(w / 3), 8, 96)
        else math.clamp(math.floor(span / 3), 12, 96)
    local format = if precise then "%s%.2f %.2f" else "%s%.1f %.1f"
    local parts = table.create(steps + 1, "")
    for i = 0, steps do
        local x = pad + (span * i) / steps
        local y = h * 0.5 + math.sin((x / wavelength) * TWO_PI + phase) * amplitude
        parts[i + 1] = string.format(format, if i == 0 then "M" else "L", x, y)
    end
    return stroke(w, h, thickness, parts, precise)
end

function paths.arc(size: number, thickness: number, start: number, sweep: number,
    amplitude: number, cycles: number, phase: number, steps: number, precise: boolean): string
    local center = size * 0.5
    local base = center - thickness * 0.5 - amplitude
    if not precise then base = math.max(1, base - 0.5) end
    local format = if precise then "%s%.2f %.2f" else "%s%.1f %.1f"
    local parts = table.create(steps + 1, "")
    for i = 0, steps do
        local angle = start + sweep * (i / steps)
        local r = base
        if amplitude > 0 and (precise or cycles > 0) then
            r += math.sin(angle * cycles + phase) * amplitude
        end
        local x = center + math.cos(angle) * r
        local y = center + math.sin(angle) * r
        parts[i + 1] = string.format(format, if i == 0 then "M" else "L", x, y)
    end
    return stroke(size, size, thickness, parts, precise)
end

function paths.path(
    d: string,
    vx: number,
    vy: number,
    vw: number,
    vh: number,
    fill: boolean,
    stroke_width: number,
    line_cap: LineCap,
    line_join: LineJoin
): string
    local safe_d = string.gsub(d, '["<>]', "")
    local fill_attr = if fill then "#ffffff" else "none"
    if stroke_width > 0 then
        return string.format(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="%.2f %.2f %.2f %.2f"><path d="%s" fill="%s" stroke="#ffffff" stroke-width="%.2f" stroke-linecap="%s" stroke-linejoin="%s"/></svg>',
            vx, vy, vw, vh, safe_d, fill_attr, stroke_width, line_cap, line_join
        )
    end
    return string.format(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="%.2f %.2f %.2f %.2f"><path d="%s" fill="%s" stroke="none"/></svg>',
        vx, vy, vw, vh, safe_d, fill_attr
    )
end

return paths

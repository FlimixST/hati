--!strict

local _, req = ...
local ui = req("@hati/ui")
local shapes = req("@hati/m3e/shapes")
local tokens = req("@hati/m3e/tokens")

local indicators = {}

local function resolve_color(theme: any, value: any, fallback: string)
    if value == nil then
        return theme.colors[fallback] or { 255, 255, 255, 255 }
    end
    if type(value) == "string" and theme.colors[value] ~= nil then
        return theme.colors[value]
    end
    return ui.color(value)
end

function indicators.shape(theme: any, name: string, props: any?): any
    local p = props or {}
    local size = p.size or 48
    local tint = resolve_color(theme, p.color or p.tint, "primary")
    local svg = if p.to ~= nil
        then shapes.morph_svg(name, p.to, p.progress or 0, p.rotation)
        else shapes.svg(name, p.rotation)
    return ui.icon(svg, {
        key = p.key,
        width = p.width or size,
        height = p.height or size,
        tint = tint,
    })
end

function indicators.loading_indicator(theme: any, props: any?): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_load")
    local t = ui.clock()
    local seq = p.shapes or shapes.loading_sequence
    local period = p.period or tokens.loading_indicator.morph_period_s
    local step_index = math.floor(t / period)
    local spring_step = ui.spring(key .. ":step", step_index, theme.motion.default_spatial)
    local base_idx = math.floor(spring_step)
    local frac = math.clamp(spring_step - base_idx, 0, 1)
    local idx = (base_idx % #seq)
    local next_idx = ((base_idx + 1) % #seq)
    local rot = (t * 90) % 360

    local container_size = p.size or tokens.loading_indicator.container_size
    local inner_size = if p.contained
        then math.floor(container_size * (tokens.loading_indicator.indicator_size / tokens.loading_indicator.container_size))
        else container_size

    local fg = resolve_color(
        theme,
        p.color,
        if p.contained then "on_primary_container" else "primary"
    )
    local svg = shapes.morph_svg(seq[idx + 1], seq[next_idx + 1], frac, rot)
    local glyph = ui.icon(svg, { width = inner_size, height = inner_size, tint = fg })

    if p.contained then
        return ui.box({
            key = p.key,
            width = container_size,
            height = container_size,
            align = "center",
            justify = "center",
            bg = resolve_color(theme, p.container_color, "primary_container"),
            radius = container_size * 0.5,
        }, glyph)
    end
    return glyph
end

function indicators.progress(theme: any, props: any?): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_prog")
    local indeterminate = p.value == nil
    local wavy = p.wavy == true
    local active_c = resolve_color(theme, p.color, "primary")
    local track_c = resolve_color(theme, p.track_color, "secondary_container")
    local thick = if p.large then tokens.progress.large_height else (p.height or tokens.progress.height)
    local amp = if wavy then (p.amplitude or tokens.progress.wave_amplitude) else 0
    local box_h = thick + amp * 2

    local val = 0
    local phase = 0
    if indeterminate or wavy then
        local t = ui.clock()
        phase = t * 5.0
        if indeterminate then
            val = (t * 0.7) % 1.0
        end
    end
    if not indeterminate then
        val = ui.spring(key .. ":v", math.clamp(p.value, 0, 1), theme.motion.default_spatial)
    end

    return ui.canvas({
        key = key,
        width = p.width or "100%",
        height = box_h,
        flex_grow = p.flex_grow,
    }, function(draw, box)
        local cy = box.y + (box.h - thick) * 0.5
        local r = thick * 0.5

        if indeterminate then
            local seg_w = box.w * 0.35
            local start_x = box.x + (box.w + seg_w) * val - seg_w
            local clamped_x = math.max(box.x, start_x)
            local clamped_end = math.min(box.x + box.w, start_x + seg_w)
            draw:rect(box.x, cy, box.w, thick, track_c, { radius = r })
            if clamped_end > clamped_x + 1 then
                local w = clamped_end - clamped_x
                if wavy then
                    draw:wave(clamped_x, box.y, w, box.h, active_c, {
                        amplitude = amp,
                        wavelength = tokens.progress.indeterminate_wavelength,
                        phase = phase,
                        thickness = thick,
                    })
                else
                    draw:rect(clamped_x, cy, w, thick, active_c, { radius = r })
                end
            end
            return
        end

        local active_w = math.clamp(box.w * val, 0, box.w)
        if active_w > 1 then
            if wavy then
                draw:wave(box.x, box.y, active_w, box.h, active_c, {
                    amplitude = amp,
                    wavelength = tokens.progress.wave_wavelength,
                    phase = phase,
                    thickness = thick,
                })
            else
                draw:rect(box.x, cy, active_w, thick, active_c, { radius = r })
            end
        end

        local gap = if active_w > 1 then tokens.progress.gap else 0
        local rest_x = box.x + active_w + gap
        local rest_w = math.max(0, (box.x + box.w) - rest_x)
        if rest_w > 1 then
            draw:rect(rest_x, cy, rest_w, thick, track_c, { radius = r })
            local dot = math.min(tokens.progress.stop_size, thick)
            if rest_w > dot + 2 then
                draw:rect(box.x + box.w - dot, cy + (thick - dot) * 0.5, dot, dot, active_c, {
                    radius = dot * 0.5,
                })
            end
        end
    end)
end

function indicators.circular_progress(theme: any, props: any?): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_cprog")
    local indeterminate = p.value == nil
    local wavy = p.wavy == true
    local size = if p.large then tokens.circular_progress.large_size else (p.size or tokens.circular_progress.size)
    local thick = p.thickness or tokens.circular_progress.thickness
    local amp = if wavy then tokens.circular_progress.wave_amplitude else 0
    local active_c = resolve_color(theme, p.color, "primary")
    local track_c = resolve_color(theme, p.track_color, "secondary_container")

    local start_deg = -90
    local sweep_deg = 0
    local phase = 0

    if indeterminate or wavy then
        local t = ui.clock()
        phase = t * 6.0
        if indeterminate then
            start_deg = (t * 220) % 360
            sweep_deg = 70 + (math.sin(t * 3.0) * 0.5 + 0.5) * 190
        end
    end
    if not indeterminate then
        local val = ui.spring(key .. ":v", math.clamp(p.value, 0, 1), theme.motion.default_spatial)
        sweep_deg = val * 359.0
    end

    return ui.canvas({
        key = key,
        width = size,
        height = size,
    }, function(draw, box)
        local deg2rad = math.pi / 180
        if not indeterminate and sweep_deg < 345 then
            local track_start = (start_deg + sweep_deg + 10) * deg2rad
            local track_sweep = math.max(1, 350 - sweep_deg - 10) * deg2rad
            draw:arc(box.x, box.y, box.w, box.h, track_c, {
                start_angle = track_start,
                sweep_angle = track_sweep,
                thickness = thick,
            })
        end
        if sweep_deg >= 1 then
            draw:arc(box.x, box.y, box.w, box.h, active_c, {
                start_angle = start_deg * deg2rad,
                sweep_angle = sweep_deg * deg2rad,
                thickness = thick,
                wave_amplitude = amp,
                wave_cycles = 9,
                wave_phase = phase,
            })
        end
    end)
end

return indicators

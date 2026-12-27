--!strict

local ui = require("@hati/ui")
local shapes = require("./shapes")
local tokens = require("./tokens")
local common = require("./common")

export type ShapeProps = {
    theme: tokens.Theme?,
    key: string?,
    size: number?,
    width: ui.Dimension?,
    height: ui.Dimension?,
    color: ui.Color?,
    to: string?,
    progress: number?,
    rotation: number?,
}

export type LoadingIndicatorProps = {
    theme: tokens.Theme?,
    key: string?,
    size: number?,
    shapes: { string }?,
    period: number?,
    contained: boolean?,
    color: ui.Color?,
    background: ui.Color?,
}

export type ProgressProps = {
    theme: tokens.Theme?,
    key: string?,
    value: number?,
    wavy: boolean?,
    color: ui.Color?,
    track_color: ui.Color?,
    width: ui.Dimension?,
    height: number?,
    flex_grow: number?,
    amplitude: number?,
}

export type CircularProgressProps = {
    theme: tokens.Theme?,
    key: string?,
    value: number?,
    wavy: boolean?,
    animate: boolean?,
    size: number?,
    thickness: number?,
    color: ui.Color?,
    track_color: ui.Color?,
}

local indicators = {}

local arc_svg_cache: { [string]: string } = {}
local arc_svg_cache_count = 0
local ARC_SVG_CACHE_MAX = 512

local function cached_arc_svg(size: number, thick: number, start_deg: number, sweep_deg: number): string
    local key = string.format("%d:%d:%d:%d", math.floor(size + 0.5), math.floor(thick * 10 + 0.5), math.floor(start_deg + 0.5), math.floor(sweep_deg + 0.5))
    local cached = arc_svg_cache[key]
    if cached ~= nil then
        return cached
    end
    if arc_svg_cache_count >= ARC_SVG_CACHE_MAX then
        table.clear(arc_svg_cache)
        arc_svg_cache_count = 0
    end
    local svg = shapes.arc_svg(size, thick, start_deg, sweep_deg)
    arc_svg_cache[key] = svg
    arc_svg_cache_count += 1
    return svg
end

function indicators.shape(theme: tokens.Theme, name: string, props: ShapeProps?): ui.Node
    local p: ShapeProps = props or {}
    local size = p.size or 48
    local col = common.resolve_color(theme, p.color) or theme.colors.primary
    local svg = if p.to ~= nil
        then shapes.morph_svg(name, p.to, p.progress or 0, p.rotation)
        else shapes.svg(name, p.rotation)
    return ui.svg(svg, {
        key = p.key,
        width = p.width or size,
        height = p.height or size,
        tint = col,
        is_inline = true,
    })
end

function indicators.loading_indicator(theme: tokens.Theme, props: LoadingIndicatorProps?): ui.Node
    local p: LoadingIndicatorProps = props or {}
    local key = p.key or "m3_load"
    local t = ui.clock()
    local seq = p.shapes or shapes.loading_sequence
    local period = p.period or tokens.loading_indicator.morph_period_s
    local step_index = math.floor(t / period)
    local spring_step = ui.spring(key .. ":step", step_index, theme.motion.default_spatial)
    local base_idx = math.floor(spring_step)
    local frac = math.clamp(spring_step - base_idx, 0, 1)
    local idx = base_idx % #seq
    local next_idx = (base_idx + 1) % #seq
    local rot = (t * 90) % 360

    local container_size = p.size or tokens.loading_indicator.container_size
    local inner_size = if p.contained
        then math.floor(
            container_size * (tokens.loading_indicator.indicator_size / tokens.loading_indicator.container_size)
        )
        else container_size

    local default_fg = if p.contained then theme.colors.on_primary_container else theme.colors.primary
    local fg = common.resolve_color(theme, p.color) or default_fg
    local svg = shapes.morph_svg(seq[idx + 1], seq[next_idx + 1], frac, rot)
    local glyph = ui.svg(svg, {
        key = if p.contained then nil else p.key,
        width = inner_size,
        height = inner_size,
        tint = fg,
        is_inline = true,
    })

    if p.contained then
        return ui.box({
            key = p.key,
            width = container_size,
            height = container_size,
            align = "center",
            justify = "center",
            background = common.resolve_color(theme, p.background) or theme.colors.primary_container,
            radius = container_size * 0.5,
        }, { glyph })
    end
    return glyph
end

function indicators.progress(theme: tokens.Theme, props: ProgressProps?): ui.Node
    local p: ProgressProps = props or {}
    local key = p.key or "m3_prog"
    local indeterminate = p.value == nil
    local wavy = p.wavy == true
    local active_c = common.resolve_color(theme, p.color) or theme.colors.primary
    local track_c = common.resolve_color(theme, p.track_color) or theme.colors.secondary_container
    local thick = p.height or tokens.progress.height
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
    if p.value ~= nil then
        val = ui.spring(key .. ":v", math.clamp(p.value, 0, 1), theme.motion.default_spatial)
    end

    return ui.canvas(function(ctx: ui.CanvasCtx)
        local w, h = ctx:size()
        local cy = (h - thick) * 0.5
        local r = thick * 0.5

        if indeterminate then
            local seg_w = w * 0.35
            local start_x = (w + seg_w) * val - seg_w
            local clamped_x = math.max(0, start_x)
            local clamped_end = math.min(w, start_x + seg_w)
            ctx:rect({
                x = 0,
                y = cy,
                width = w,
                height = thick,
                color = track_c,
                radius = r,
            })
            if clamped_end > clamped_x + 1 then
                local draw_w = clamped_end - clamped_x
                if wavy then
                    local wave_svg = shapes.wavy_line_svg(
                        draw_w,
                        h,
                        amp,
                        tokens.progress.indeterminate_wavelength,
                        phase,
                        thick
                    )
                    ctx:svg(wave_svg, {
                        x = clamped_x,
                        y = 0,
                        width = draw_w,
                        height = h,
                        tint = active_c,
                        is_inline = true,
                    })
                else
                    ctx:rect({
                        x = clamped_x,
                        y = cy,
                        width = draw_w,
                        height = thick,
                        color = active_c,
                        radius = r,
                    })
                end
            end
            return
        end

        local active_w = math.clamp(w * val, 0, w)
        if active_w > 1 then
            if wavy then
                local wave_svg = shapes.wavy_line_svg(
                    active_w,
                    h,
                    amp,
                    tokens.progress.wave_wavelength,
                    phase,
                    thick
                )
                ctx:svg(wave_svg, {
                    x = 0,
                    y = 0,
                    width = active_w,
                    height = h,
                    tint = active_c,
                    is_inline = true,
                })
            else
                ctx:rect({
                    x = 0,
                    y = cy,
                    width = active_w,
                    height = thick,
                    color = active_c,
                    radius = r,
                })
            end
        end

        local gap = if active_w > 1 then tokens.progress.gap else 0
        local rest_x = active_w + gap
        local rest_w = math.max(0, w - rest_x)
        if rest_w > 1 then
            ctx:rect({
                x = rest_x,
                y = cy,
                width = rest_w,
                height = thick,
                color = track_c,
                radius = r,
            })
            local dot = math.min(tokens.progress.stop_size, thick)
            if rest_w > dot + 2 then
                ctx:rect({
                    x = w - dot,
                    y = cy + (thick - dot) * 0.5,
                    width = dot,
                    height = dot,
                    color = active_c,
                    radius = dot * 0.5,
                })
            end
        end
    end, {
        key = key,
        width = p.width or "100%",
        height = box_h,
        flex_grow = p.flex_grow,
    })
end

function indicators.circular_progress(theme: tokens.Theme, props: CircularProgressProps?): ui.Node
    local p: CircularProgressProps = props or {}
    local key = p.key or "m3_cprog"
    local indeterminate = p.value == nil
    local wavy = p.wavy == true
    local size = p.size or tokens.circular_progress.size
    local thick = p.thickness or tokens.circular_progress.thickness
    local amp = if wavy then tokens.circular_progress.wave_amplitude else 0
    local active_c = common.resolve_color(theme, p.color) or theme.colors.primary
    local track_c = common.resolve_color(theme, p.track_color) or theme.colors.secondary_container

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
    if p.value ~= nil then
        local clamped = math.clamp(p.value, 0, 1)
        local val = if p.animate == false
            then clamped
            else ui.spring(key .. ":v", clamped, theme.motion.default_spatial)
        sweep_deg = math.floor(val * 359.0 + 0.5)
    end

    return ui.canvas(function(ctx: ui.CanvasCtx)
        local w, h = ctx:size()
        local s = math.min(w, h)
        if not indeterminate and sweep_deg < 345 then
            local track_start = start_deg + sweep_deg + 10
            local track_sweep = math.max(1, 350 - sweep_deg - 10)
            local track_svg = cached_arc_svg(s, thick, track_start, track_sweep)
            ctx:svg(track_svg, {
                x = 0,
                y = 0,
                width = s,
                height = s,
                tint = track_c,
                is_inline = true,
            })
        end
        if sweep_deg >= 1 then
            local active_svg = if amp > 0
                then shapes.arc_svg(s, thick, start_deg, sweep_deg, amp, 9, phase)
                else cached_arc_svg(s, thick, start_deg, sweep_deg)
            ctx:svg(active_svg, {
                x = 0,
                y = 0,
                width = s,
                height = s,
                tint = active_c,
                is_inline = true,
            })
        end
    end, {
        key = key,
        width = size,
        height = size,
    })
end

return indicators

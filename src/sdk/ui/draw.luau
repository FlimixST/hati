--!strict

local native, req = ...
local color = req("@hati/ui/color")

export type DrawCtx = {
    rect: (self: DrawCtx, x: number, y: number, w: number, h: number, col: any, opts: any?) -> (),
    shadow: (self: DrawCtx, x: number, y: number, w: number, h: number, opts: any?) -> (),
    gradient: (
        self: DrawCtx,
        x: number,
        y: number,
        w: number,
        h: number,
        start_color: any,
        end_color: any,
        opts: any?
    ) -> (),
    arc: (self: DrawCtx, x: number, y: number, w: number, h: number, col: any, opts: any?) -> (),
    wave: (self: DrawCtx, x: number, y: number, w: number, h: number, col: any, opts: any?) -> (),
    text: (self: DrawCtx, x: number, y: number, value: string, size: number?, col: any, font: string?) -> (),
    svg: (self: DrawCtx, x: number, y: number, w: number, h: number, src: string, tint: any?, radii: any?) -> (),
    image: (self: DrawCtx, x: number, y: number, w: number, h: number, path: string, opts: any?) -> (),
    push_clip: (self: DrawCtx, x: number, y: number, w: number, h: number, radii: any?) -> (),
    pop_clip: (self: DrawCtx) -> (),
    push_opacity: (self: DrawCtx, alpha: number) -> (),
    pop_opacity: (self: DrawCtx) -> (),
    get_opacity: (self: DrawCtx) -> number,
}

local draw = {}

local TWO_PI = math.pi * 2
local svg_cache: { [string]: string } = {}
local svg_cache_count = 0
local SVG_CACHE_MAX = 256

local function cache_svg(key: string, value: string): string
    if svg_cache_count >= SVG_CACHE_MAX then
        table.clear(svg_cache)
        svg_cache_count = 0
    end
    svg_cache[key] = value
    svg_cache_count += 1
    return value
end

-- Quantize dimensions and phase so animated SVGs reuse rasterized atlas entries.
local function build_wave_svg(
    w: number,
    h: number,
    amplitude: number,
    wavelength: number,
    phase: number,
    thickness: number
): string
    local qw = math.max(4, math.floor(w + 0.5))
    local qh = math.max(4, math.floor(h + 0.5))
    local qa = math.floor(amplitude * 2 + 0.5) * 0.5
    local qwl = math.max(4, math.floor(wavelength + 0.5))
    local qt = math.max(1, math.floor(thickness * 2 + 0.5) * 0.5)
    local qphase = math.floor((phase % TWO_PI) * 10 + 0.5) * 0.1
    local key = string.format("w:%d:%d:%.1f:%d:%.1f:%.1f", qw, qh, qa, qwl, qt, qphase)
    local cached = svg_cache[key]
    if cached ~= nil then
        return cached
    end

    local cy = qh * 0.5
    local pad = qt * 0.5
    local span = math.max(1, qw - pad * 2)
    local steps = math.clamp(math.floor(span / 3), 12, 96)
    local parts = table.create(steps + 1)
    for i = 0, steps do
        local px = pad + (span * i) / steps
        local py = cy + math.sin((px / qwl) * TWO_PI + qphase) * qa
        parts[i + 1] = string.format("%s%.1f %.1f", if i == 0 then "M" else "L", px, py)
    end
    local svg = string.format(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %d %d">'
            .. '<path d="%s" fill="none" stroke="#ffffff" stroke-width="%.1f" stroke-linecap="round" stroke-linejoin="round"/>'
            .. "</svg>",
        qw,
        qh,
        table.concat(parts, " "),
        qt
    )
    return cache_svg(key, svg)
end

local function build_arc_svg(
    w: number,
    h: number,
    start_rad: number,
    sweep_rad: number,
    thickness: number,
    wave_amp: number,
    wave_cycles: number,
    wave_phase: number
): string
    local size = math.max(8, math.floor(math.min(w, h) + 0.5))
    local qt = math.max(1, math.floor(thickness * 2 + 0.5) * 0.5)
    local qstart = math.floor(start_rad * 28 + 0.5) / 28
    local qsweep = math.clamp(math.floor(sweep_rad * 28 + 0.5) / 28, 0.02, TWO_PI - 0.01)
    local qamp = math.floor(wave_amp * 2 + 0.5) * 0.5
    local qcyc = math.floor(wave_cycles + 0.5)
    local qphase = if qamp > 0 then math.floor((wave_phase % TWO_PI) * 10 + 0.5) * 0.1 else 0
    local key = string.format(
        "a:%d:%.1f:%.2f:%.2f:%.1f:%d:%.1f",
        size, qt, qstart, qsweep, qamp, qcyc, qphase
    )
    local cached = svg_cache[key]
    if cached ~= nil then
        return cached
    end

    local cx = size * 0.5
    local cy = size * 0.5
    local base_r = math.max(1, size * 0.5 - qt * 0.5 - qamp - 0.5)
    local steps = math.clamp(math.floor(qsweep * 14), 8, 72)
    local parts = table.create(steps + 1)
    for i = 0, steps do
        local frac = i / steps
        local a = qstart + qsweep * frac
        local r = base_r
        if qamp > 0 and qcyc > 0 then
            r += math.sin(a * qcyc + qphase) * qamp
        end
        local px = cx + math.cos(a) * r
        local py = cy + math.sin(a) * r
        parts[i + 1] = string.format("%s%.1f %.1f", if i == 0 then "M" else "L", px, py)
    end
    local svg = string.format(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %d %d">'
            .. '<path d="%s" fill="none" stroke="#ffffff" stroke-width="%.1f" stroke-linecap="round" stroke-linejoin="round"/>'
            .. "</svg>",
        size,
        size,
        table.concat(parts, " "),
        qt
    )
    return cache_svg(key, svg)
end

function draw.create(handle: number): DrawCtx
    local ctx: any = {}
    local opacity = 1.0
    local opacity_stack: { number } = {}

    function ctx:push_opacity(alpha: number)
        opacity_stack[#opacity_stack + 1] = opacity
        opacity = opacity * math.clamp(alpha, 0, 1)
    end

    function ctx:pop_opacity()
        local n = #opacity_stack
        if n > 0 then
            opacity = opacity_stack[n]
            opacity_stack[n] = nil
        else
            opacity = 1.0
        end
    end

    function ctx:get_opacity(): number
        return opacity
    end

    function ctx:rect(x: number, y: number, w: number, h: number, col: any, opts: any?)
        local rgba = color.parse(col)
        local radius = if opts then (opts.radii or opts.radius or 0) else 0
        local border_w = if opts and opts.border_width then opts.border_width else 0
        local border = if opts and opts.border_color then color.parse(opts.border_color) else { 0, 0, 0, 0 }
        local ok, err = native.window_rect(
            handle, x, y, w, h,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            radius, border_w,
            border[1], border[2], border[3], border[4] * opacity
        )
        if not ok then error(err, 2) end
    end

    function ctx:shadow(x: number, y: number, w: number, h: number, opts: any?)
        local o = opts or {}
        local rgba = color.parse(o.color, { 0, 0, 0, 90 })
        local ok, err = native.window_shadow(
            handle, x, y, w, h,
            o.radii or o.radius or 0, o.blur or 12, o.spread or 0,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity
        )
        if not ok then error(err, 2) end
    end

    function ctx:gradient(
        x: number,
        y: number,
        w: number,
        h: number,
        start_color: any,
        end_color: any,
        opts: any?
    )
        local o = opts or {}
        local c0 = color.parse(start_color, { 255, 255, 255, 255 })
        local c1 = color.parse(end_color, { 0, 0, 0, 255 })
        local ok, err = native.window_gradient(
            handle, x, y, w, h,
            c0[1], c0[2], c0[3], c0[4] * opacity,
            c1[1], c1[2], c1[3], c1[4] * opacity,
            o.angle or 0, o.radial == true, o.radii or o.radius or 0
        )
        if not ok then error(err, 2) end
    end

    function ctx:arc(x: number, y: number, w: number, h: number, col: any, opts: any?)
        local o = opts or {}
        local svg = build_arc_svg(
            w, h,
            o.start_angle or 0,
            o.sweep_angle or TWO_PI,
            o.thickness or 4,
            o.wave_amplitude or 0,
            o.wave_cycles or 0,
            o.wave_phase or 0
        )
        self:svg(x, y, w, h, svg, col, 0)
    end

    function ctx:wave(x: number, y: number, w: number, h: number, col: any, opts: any?)
        local o = opts or {}
        local svg = build_wave_svg(
            w, h,
            o.amplitude or 3,
            o.wavelength or 24,
            o.phase or 0,
            o.thickness or 4
        )
        self:svg(x, y, w, h, svg, col, 0)
    end

    function ctx:text(x: number, y: number, value: string, size: number?, col: any, font: string?)
        local rgba = color.parse(col, { 255, 255, 255, 255 })
        local ok, err = native.window_text(
            handle, x, y, value, size or 14,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity, font
        )
        if not ok then error(err, 2) end
    end

    function ctx:svg(x: number, y: number, w: number, h: number, src: string, tint: any?, radii: any?)
        local rgba = color.parse(tint, { 255, 255, 255, 255 })
        local ok, err = native.window_svg(
            handle, x, y, w, h, src,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity, radii or 0
        )
        if not ok then error(err, 2) end
    end

    function ctx:image(x: number, y: number, w: number, h: number, path: string, opts: any?): (boolean, boolean)
        local o = opts or {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local ok, status = native.window_image(
            handle, x, y, w, h, path,
            o.radii or o.radius or 0,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            o.fit
        )
        if ok then
            return true, false
        end
        return false, status == "loading"
    end

    function ctx:window_preview(x: number, y: number, w: number, h: number, target: any, opts: any?): boolean
        local o = opts or {}
        local t = if type(target) == "table" then target else {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local ok, res = pcall(
            native.window_preview,
            handle,
            x,
            y,
            w,
            h,
            tostring(t.id or ""),
            tostring(t.app_id or ""),
            tostring(t.title or ""),
            o.radii or o.radius or 0,
            rgba[1],
            rgba[2],
            rgba[3],
            rgba[4] * opacity,
            o.fit
        )
        return ok and res == true
    end

    function ctx:viewport(x: number, y: number, w: number, h: number, scene: any, opts: any?): boolean
        if type(scene) ~= "table" or scene._id == nil then
            return false
        end
        local o = opts or {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local ok, res = pcall(
            native.window_viewport,
            handle,
            x,
            y,
            w,
            h,
            scene._id,
            o.radii or o.radius or 0,
            rgba[1],
            rgba[2],
            rgba[3],
            rgba[4] * opacity
        )
        return ok and res == true
    end

    function ctx:push_clip(x: number, y: number, w: number, h: number, radii: any?)
        local ok, err = native.window_push_clip(handle, x, y, w, h, radii or 0)
        if not ok then error(err, 2) end
    end

    function ctx:pop_clip()
        local ok, err = native.window_pop_clip(handle)
        if not ok then error(err, 2) end
    end

    return ctx
end

return draw

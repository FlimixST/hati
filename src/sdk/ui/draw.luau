--!strict

local native, req = ...
local paths = req("@hati/ui/paths")
local color = require("@hati/ui/color")

export type Color = { number } | string
export type Radii = number | { number }
export type RectOpts = {
    radius: Radii?,
    border_width: number?,
    border_color: Color?,
}
export type ShadowOpts = {
    offset_x: number?,
    offset_y: number?,
    blur: number?,
    spread: number?,
    radius: Radii?,
    color: Color?,
}
export type GradientOpts = {
    angle: number?,
    radial: boolean?,
    radius: Radii?,
}
export type ArcOpts = {
    start_angle: number?,
    sweep_angle: number?,
    thickness: number?,
    wave_amplitude: number?,
    wave_cycles: number?,
    wave_phase: number?,
}
export type WaveOpts = {
    amplitude: number?,
    wavelength: number?,
    phase: number?,
    thickness: number?,
}
export type ImageOpts = {
    radius: Radii?,
    tint: Color?,
    fit: string?,
}
export type ViewportOpts = {
    radius: Radii?,
    tint: Color?,
}
export type WindowPreviewTarget = {
    id: (string | number)?,
    app_id: string?,
    title: string?,
}
export type SceneRef = {
    _id: number,
}

export type DrawCtx = {
    rect: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: RectOpts?) -> (),
    shadow: (self: DrawCtx, x: number, y: number, w: number, h: number, opts: ShadowOpts?) -> (),
    gradient: (
        self: DrawCtx,
        x: number,
        y: number,
        w: number,
        h: number,
        start_color: Color?,
        end_color: Color?,
        opts: GradientOpts?
    ) -> (),
    arc: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: ArcOpts?) -> (),
    wave: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: WaveOpts?) -> (),
    text: (self: DrawCtx, x: number, y: number, value: string, size: number?, col: Color?, font: string?) -> (),
    svg: (self: DrawCtx, x: number, y: number, w: number, h: number, src: string, tint: Color?, radius: Radii?) -> (),
    image: (self: DrawCtx, x: number, y: number, w: number, h: number, path: string, opts: ImageOpts?) -> (boolean, boolean),
    window_preview: (self: DrawCtx, x: number, y: number, w: number, h: number, target: WindowPreviewTarget, opts: ImageOpts?) -> boolean,
    viewport: (self: DrawCtx, x: number, y: number, w: number, h: number, scene: SceneRef, opts: ViewportOpts?) -> boolean,
    push_clip: (self: DrawCtx, x: number, y: number, w: number, h: number, radius: Radii?) -> (),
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

    return cache_svg(key, paths.wave(qw, qh, qa, qwl, qphase, qt, false))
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

    local steps = math.clamp(math.floor(qsweep * 14), 8, 72)
    return cache_svg(key, paths.arc(size, qt, qstart, qsweep, qamp, qcyc, qphase, steps, false))
end

function draw.create(handle: number): DrawCtx
    local opacity = 1.0
    local opacity_stack: { number } = {}

    local function push_opacity(_self: DrawCtx, alpha: number)
        opacity_stack[#opacity_stack + 1] = opacity
        opacity = opacity * math.clamp(alpha, 0, 1)
    end

    local function pop_opacity(_self: DrawCtx)
        local n = #opacity_stack
        if n > 0 then
            opacity = opacity_stack[n]
            opacity_stack[n] = nil
        else
            opacity = 1.0
        end
    end

    local function get_opacity(_self: DrawCtx): number
        return opacity
    end

    local function rect(_self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: RectOpts?)
        local rgba = color.parse(col)
        local radius: Radii = if opts and opts.radius then opts.radius else 0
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

    local function shadow(_self: DrawCtx, x: number, y: number, w: number, h: number, opts: ShadowOpts?)
        local o: ShadowOpts = opts or {}
        local rgba = color.parse(o.color, { 0, 0, 0, 90 })
        local radius: Radii = o.radius or 0
        local ok, err = native.window_shadow(
            handle, x + (o.offset_x or 0), y + (o.offset_y or 0), w, h,
            radius, o.blur or 12, o.spread or 0,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity
        )
        if not ok then error(err, 2) end
    end

    local function gradient(
        _self: DrawCtx,
        x: number,
        y: number,
        w: number,
        h: number,
        start_color: Color?,
        end_color: Color?,
        opts: GradientOpts?
    )
        local o: GradientOpts = opts or {}
        local c0 = color.parse(start_color, { 255, 255, 255, 255 })
        local c1 = color.parse(end_color, { 0, 0, 0, 255 })
        local radius: Radii = o.radius or 0
        local ok, err = native.window_gradient(
            handle, x, y, w, h,
            c0[1], c0[2], c0[3], c0[4] * opacity,
            c1[1], c1[2], c1[3], c1[4] * opacity,
            o.angle or 0, o.radial == true, radius
        )
        if not ok then error(err, 2) end
    end

    local function svg(_self: DrawCtx, x: number, y: number, w: number, h: number, src: string, tint: Color?, radius: Radii?)
        local rgba = color.parse(tint, { 255, 255, 255, 255 })
        local ok, err = native.window_svg(
            handle, x, y, w, h, src,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity, radius or 0
        )
        if not ok then error(err, 2) end
    end

    local function arc(self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: ArcOpts?)
        local o: ArcOpts = opts or {}
        local svg_str = build_arc_svg(
            w, h,
            o.start_angle or 0,
            o.sweep_angle or TWO_PI,
            o.thickness or 4,
            o.wave_amplitude or 0,
            o.wave_cycles or 0,
            o.wave_phase or 0
        )
        self:svg(x, y, w, h, svg_str, col, 0)
    end

    local function wave(self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: WaveOpts?)
        local o: WaveOpts = opts or {}
        local svg_str = build_wave_svg(
            w, h,
            o.amplitude or 3,
            o.wavelength or 24,
            o.phase or 0,
            o.thickness or 4
        )
        self:svg(x, y, w, h, svg_str, col, 0)
    end

    local function text(_self: DrawCtx, x: number, y: number, value: string, size: number?, col: Color?, font: string?)
        local rgba = color.parse(col, { 255, 255, 255, 255 })
        local ok, err = native.window_text(
            handle, x, y, value, size or 14,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity, font
        )
        if not ok then error(err, 2) end
    end

    local function image(_self: DrawCtx, x: number, y: number, w: number, h: number, path: string, opts: ImageOpts?): (boolean, boolean)
        local o: ImageOpts = opts or {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local radius: Radii = o.radius or 0
        local ok, status = native.window_image(
            handle, x, y, w, h, path,
            radius,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            o.fit
        )
        if ok then
            return true, false
        end
        return false, status == "loading"
    end

    local function window_preview(_self: DrawCtx, x: number, y: number, w: number, h: number, target: WindowPreviewTarget, opts: ImageOpts?): boolean
        local o: ImageOpts = opts or {}
        local t: WindowPreviewTarget = if type(target) == "table" then target else {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local radius: Radii = o.radius or 0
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
            radius,
            rgba[1],
            rgba[2],
            rgba[3],
            rgba[4] * opacity,
            o.fit
        )
        return ok and res == true
    end

    local function viewport(_self: DrawCtx, x: number, y: number, w: number, h: number, scene: SceneRef, opts: ViewportOpts?): boolean
        if type(scene) ~= "table" or scene._id == nil then
            return false
        end
        local o: ViewportOpts = opts or {}
        local rgba = color.parse(o.tint, { 255, 255, 255, 255 })
        local radius: Radii = o.radius or 0
        local ok, res = pcall(
            native.window_viewport,
            handle,
            x,
            y,
            w,
            h,
            scene._id,
            radius,
            rgba[1],
            rgba[2],
            rgba[3],
            rgba[4] * opacity
        )
        return ok and res == true
    end

    local function push_clip(_self: DrawCtx, x: number, y: number, w: number, h: number, radius: Radii?)
        local ok, err = native.window_push_clip(handle, x, y, w, h, radius or 0)
        if not ok then error(err, 2) end
    end

    local function pop_clip(_self: DrawCtx)
        local ok, err = native.window_pop_clip(handle)
        if not ok then error(err, 2) end
    end

    local ctx: DrawCtx = {
        rect = rect,
        shadow = shadow,
        gradient = gradient,
        arc = arc,
        wave = wave,
        text = text,
        svg = svg,
        image = image,
        window_preview = window_preview,
        viewport = viewport,
        push_clip = push_clip,
        pop_clip = pop_clip,
        push_opacity = push_opacity,
        pop_opacity = pop_opacity,
        get_opacity = get_opacity,
    }
    return ctx
end

return draw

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
export type FilletCorner = "top_left" | "top_right" | "bottom_left" | "bottom_right"
export type FilletOpts = {
    corner: FilletCorner?,
}
export type LineCap = "butt" | "round" | "square"
export type LineJoin = "miter" | "round" | "bevel"
export type PathOpts = {
    stroke_width: number?,
    fill: boolean?,
    line_cap: LineCap?,
    line_join: LineJoin?,
    view_box: { number }?,
    radius: Radii?,
}
export type UiShader = {
    _id: number,
    destroy: (self: UiShader) -> boolean,
}
export type ShaderOpts = {
    color: Color?,
    radius: Radii?,
    params: { number }?,
    extra: { number }?,
    image: string?,
    fit: string?,
}
export type ImageOpts = {
    radius: Radii?,
    tint: Color?,
    fit: string?,
    blur: number?,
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
    fillet: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: FilletOpts?) -> (),
    path: (self: DrawCtx, x: number, y: number, w: number, h: number, d: string, col: Color?, opts: PathOpts?) -> (),
    shader: (self: DrawCtx, x: number, y: number, w: number, h: number, shader: UiShader, opts: ShaderOpts?) -> (),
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

local FILLET_WGSL = [[
fn ui_shader(in: UiShaderInput) -> vec4<f32> {
    let corner = i32(in.params.x + 0.5);
    var center_uv = vec2<f32>(1.0, 1.0);
    if (corner == 1) {
        center_uv = vec2<f32>(0.0, 1.0);
    } else if (corner == 2) {
        center_uv = vec2<f32>(1.0, 0.0);
    } else if (corner == 3) {
        center_uv = vec2<f32>(0.0, 0.0);
    }
    let size = max(in.half_size * 2.0, vec2<f32>(1.0));
    let d_uv = in.uv - center_uv;
    let k = length(d_uv);
    let grad = length(d_uv / size) / max(k, 1e-5);
    let dist_px = (k - 1.0) / max(grad, 1e-5);
    let alpha = smoothstep(-0.5, 0.5, dist_px);
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
]]

local WAVE_WGSL = [[
fn ui_shader(in: UiShaderInput) -> vec4<f32> {
    let size = max(in.half_size * 2.0, vec2<f32>(1.0));
    let amp = in.params.x * size.y;
    let wl = max(in.params.y * size.x, 1.0);
    let phase = in.params.z;
    let half_thick = max(in.params.w * size.y * 0.5, 0.5);
    let freq = 6.28318530718 / wl;
    let p = in.local_pos + in.half_size;
    let x_min = half_thick;
    let x_max = max(half_thick, size.x - half_thick);
    let mid_y = size.y * 0.5;
    var d: f32;
    if (p.x < x_min) {
        let y0 = mid_y + sin(x_min * freq + phase) * amp;
        d = length(p - vec2<f32>(x_min, y0));
    } else if (p.x > x_max) {
        let y1 = mid_y + sin(x_max * freq + phase) * amp;
        d = length(p - vec2<f32>(x_max, y1));
    } else {
        let wave_y = mid_y + sin(p.x * freq + phase) * amp;
        let slope = cos(p.x * freq + phase) * amp * freq;
        d = abs(p.y - wave_y) * inverseSqrt(1.0 + slope * slope);
    }
    let alpha = smoothstep(0.5, -0.5, d - half_thick);
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
]]

local ARC_WGSL = [[
fn ui_shader(in: UiShaderInput) -> vec4<f32> {
    let two_pi = 6.28318530718;
    let s = max(min(in.half_size.x, in.half_size.y) * 2.0, 1.0);
    let start_ang = in.params.x;
    let sweep = clamp(in.params.y, 0.001, two_pi);
    let half_thick = max(in.params.z * s * 0.5, 0.5);
    let wave_amp = in.params.w * s;
    let cycles = in.extra.x;
    let wave_phase = in.extra.y;
    let base_r = max(s * 0.5 - half_thick - wave_amp - 0.5, 1.0);
    let has_wave = wave_amp > 0.0001 && cycles > 0.0001;

    let p = in.local_pos;
    let r = length(p);
    let ang = atan2(p.y, p.x);
    let rel = ang - start_ang;
    let rel_mod = rel - floor(rel / two_pi) * two_pi;

    var d: f32;
    if (sweep >= two_pi - 0.001 || rel_mod <= sweep) {
        let a = start_ang + rel_mod;
        var target_r = base_r;
        var dr = 0.0;
        if (has_wave) {
            target_r = base_r + sin(a * cycles + wave_phase) * wave_amp;
            dr = cos(a * cycles + wave_phase) * wave_amp * cycles / max(target_r, 1.0);
        }
        d = abs(r - target_r) * inverseSqrt(1.0 + dr * dr);
    } else {
        let a0 = start_ang;
        let a1 = start_ang + sweep;
        var r0 = base_r;
        var r1 = base_r;
        if (has_wave) {
            r0 = base_r + sin(a0 * cycles + wave_phase) * wave_amp;
            r1 = base_r + sin(a1 * cycles + wave_phase) * wave_amp;
        }
        let p0 = vec2<f32>(cos(a0), sin(a0)) * r0;
        let p1 = vec2<f32>(cos(a1), sin(a1)) * r1;
        d = min(length(p - p0), length(p - p1));
    }

    let alpha = smoothstep(0.5, -0.5, d - half_thick);
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
]]

local fillet_shader_id: number? = nil
local wave_shader_id: number? = nil
local arc_shader_id: number? = nil

local function ensure_builtin_shader(cached: number?, src: string): number
    if cached ~= nil then
        return cached
    end
    local id, err = native.ui_register_shader(src)
    if not id then
        error(err or "failed to compile built-in UI shader", 3)
    end
    return id
end

local function cache_svg(key: string, value: string): string
    if svg_cache_count >= SVG_CACHE_MAX then
        table.clear(svg_cache)
        svg_cache_count = 0
    end
    svg_cache[key] = value
    svg_cache_count += 1
    return value
end

local function corner_index(corner: FilletCorner?): number
    if corner == "top_right" then
        return 1
    elseif corner == "bottom_left" then
        return 2
    elseif corner == "bottom_right" then
        return 3
    end
    return 0
end

local function normalize_line_cap(cap: LineCap?): LineCap
    if cap == "butt" or cap == "square" then
        return cap
    end
    return "round"
end

local function normalize_line_join(join: LineJoin?): LineJoin
    if join == "miter" or join == "bevel" then
        return join
    end
    return "round"
end

local function build_path_svg(w: number, h: number, d: string, opts: PathOpts): string
    local vx, vy, vw, vh = 0, 0, math.max(1, w), math.max(1, h)
    local vb = opts.view_box
    if type(vb) == "table" then
        if #vb >= 4 and vb[3] > 0 and vb[4] > 0 then
            vx, vy, vw, vh = vb[1], vb[2], vb[3], vb[4]
        elseif #vb >= 2 and vb[1] > 0 and vb[2] > 0 then
            vw, vh = vb[1], vb[2]
        end
    end
    local stroke_w = if opts.stroke_width ~= nil and opts.stroke_width > 0 then opts.stroke_width else 0
    local fill = if stroke_w > 0 then opts.fill == true else opts.fill ~= false
    local cap = normalize_line_cap(opts.line_cap)
    local join = normalize_line_join(opts.line_join)
    local key = string.format(
        "p:%.2f:%.2f:%.2f:%.2f:%s:%.2f:%s:%s:%s",
        vx, vy, vw, vh, if fill then "1" else "0", stroke_w, cap, join, d
    )
    local cached = svg_cache[key]
    if cached ~= nil then
        return cached
    end
    return cache_svg(key, paths.path(d, vx, vy, vw, vh, fill, stroke_w, cap, join))
end

function draw.shader(source_or_path: string): (UiShader?, string?)
    local id, err = native.ui_register_shader(source_or_path)
    if not id then
        return nil, err
    end
    local obj: UiShader = {
        _id = id,
        destroy = function(self: UiShader): boolean
            if self._id == 0 then
                return false
            end
            local ok = native.ui_unregister_shader(self._id) == true
            self._id = 0
            return ok
        end,
    }
    return obj, nil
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

    local function shader(_self: DrawCtx, x: number, y: number, w: number, h: number, sh: UiShader, opts: ShaderOpts?)
        if w <= 0 or h <= 0 then
            return
        end
        if type(sh) ~= "table" or sh._id == nil or sh._id == 0 then
            error("invalid UI shader", 2)
        end
        local o: ShaderOpts = opts or {}
        local rgba = color.parse(o.color, { 255, 255, 255, 255 })
        local ok, err = native.window_shader(
            handle, x, y, w, h, sh._id,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            o.radius or 0, o.params, o.extra, o.image, o.fit
        )
        if not ok then error(err, 2) end
    end

    local function arc(_self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: ArcOpts?)
        if w <= 0 or h <= 0 then
            return
        end
        local o: ArcOpts = opts or {}
        local size = math.max(1, math.min(w, h))
        local id = ensure_builtin_shader(arc_shader_id, ARC_WGSL)
        arc_shader_id = id
        local rgba = color.parse(col, { 255, 255, 255, 255 })
        local ok, err = native.window_shader(
            handle, x, y, w, h, id,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            0,
            {
                o.start_angle or 0,
                o.sweep_angle or TWO_PI,
                (o.thickness or 4) / size,
                (o.wave_amplitude or 0) / size,
            },
            {
                o.wave_cycles or 0,
                o.wave_phase or 0,
                0,
                0,
            }
        )
        if not ok then error(err, 2) end
    end

    local function wave(_self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: WaveOpts?)
        if w <= 0 or h <= 0 then
            return
        end
        local o: WaveOpts = opts or {}
        local id = ensure_builtin_shader(wave_shader_id, WAVE_WGSL)
        wave_shader_id = id
        local rgba = color.parse(col, { 255, 255, 255, 255 })
        local ok, err = native.window_shader(
            handle, x, y, w, h, id,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            0,
            {
                (o.amplitude or 3) / h,
                math.max(4, o.wavelength or 24) / w,
                o.phase or 0,
                (o.thickness or 4) / h,
            },
            nil
        )
        if not ok then error(err, 2) end
    end

    local function fillet(_self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: FilletOpts?)
        if w <= 0 or h <= 0 then
            return
        end
        local o: FilletOpts = opts or {}
        local id = ensure_builtin_shader(fillet_shader_id, FILLET_WGSL)
        fillet_shader_id = id
        local rgba = color.parse(col, { 255, 255, 255, 255 })
        local ok, err = native.window_shader(
            handle, x, y, w, h, id,
            rgba[1], rgba[2], rgba[3], rgba[4] * opacity,
            0,
            { corner_index(o.corner), 0, 0, 0 },
            nil
        )
        if not ok then error(err, 2) end
    end

    local function path(self: DrawCtx, x: number, y: number, w: number, h: number, d: string, col: Color?, opts: PathOpts?)
        if w <= 0 or h <= 0 or d == "" then
            return
        end
        local o: PathOpts = opts or {}
        local svg_str = build_path_svg(w, h, d, o)
        self:svg(x, y, w, h, svg_str, col, o.radius or 0)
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
            o.fit,
            o.blur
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
            o.fit,
            o.blur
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
        fillet = fillet,
        path = path,
        shader = shader,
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

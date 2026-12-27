--!strict

-- Material Color Utilities port: CAM16, HCT solver, WCAG contrast,
-- dislike analyzer, tone delta pairs, and ColorSpec 2021 / 2025 schemes.

local color = {}

export type RGBA = { number }
export type Hct = { hue: number, chroma: number, tone: number }
export type Palette = {
    hue: number,
    chroma: number,
    tone: (self: Palette, lstar: number) -> RGBA,
}

export type SchemeOptions = {
    mode: ("dark" | "light")?,
    variant: ("tonal_spot" | "expressive" | "vibrant" | "neutral" | "monochrome" | "content" | "fidelity")?,
    contrast: number?,
    spec: ("2021" | "2025")?,
}

local PI = math.pi
local TWO_PI = math.pi * 2.0

local SRGB_TO_XYZ = {
    { 0.41233895, 0.35762064, 0.18051042 },
    { 0.2126, 0.7152, 0.0722 },
    { 0.01932141, 0.11916382, 0.95034478 },
}

local SCALED_DISCOUNT_FROM_LINRGB = {
    { 0.001200833568784504, 0.002389694492170889, 0.0002795742885861124 },
    { 0.0005891086651375999, 0.0029785502573438758, 0.0003270666104008398 },
    { 0.00010146692491640572, 0.0005364214359186694, 0.0032979401770712076 },
}

local LINRGB_FROM_SCALED_DISCOUNT = {
    { 1373.2198709594231, -1100.4251190754821, -7.278681089101213 },
    { -271.815969077903, 559.6580465940733, -32.46047482791194 },
    { 1.9622899599665666, -57.173814538844006, 308.7233197812385 },
}

local Y_FROM_LINRGB = { 0.2126, 0.7152, 0.0722 }
local WHITE_POINT_D65 = { 95.047, 100.0, 108.883 }

local hex_cache: { [string]: RGBA } = {}
local hex_cache_count = 0
local HEX_CACHE_MAX = 512

local function signum(x: number): number
    if x < 0 then
        return -1.0
    elseif x > 0 then
        return 1.0
    end
    return 0.0
end

local function cbrt(x: number): number
    if x < 0 then
        return -((-x) ^ (1.0 / 3.0))
    end
    return x ^ (1.0 / 3.0)
end

local function lerp(a: number, b: number, t: number): number
    return (1.0 - t) * a + t * b
end

local function sanitize_degrees(degrees: number): number
    local d = degrees % 360.0
    if d < 0 then
        d += 360.0
    end
    return d
end

local function sanitize_radians(angle: number): number
    return (angle + PI * 8.0) % TWO_PI
end

local function mat_mul(v: { number }, m: { { number } }): { number }
    return {
        v[1] * m[1][1] + v[2] * m[1][2] + v[3] * m[1][3],
        v[1] * m[2][1] + v[2] * m[2][2] + v[3] * m[2][3],
        v[1] * m[3][1] + v[2] * m[3][2] + v[3] * m[3][3],
    }
end

local function lab_f(t: number): number
    local e = 216.0 / 24389.0
    local kappa = 24389.0 / 27.0
    if t > e then
        return cbrt(t)
    end
    return (kappa * t + 16.0) / 116.0
end

local function lab_invf(ft: number): number
    local e = 216.0 / 24389.0
    local kappa = 24389.0 / 27.0
    local ft3 = ft * ft * ft
    if ft3 > e then
        return ft3
    end
    return (116.0 * ft - 16.0) / kappa
end

local function y_from_lstar(lstar: number): number
    return 100.0 * lab_invf((lstar + 16.0) / 116.0)
end

local function lstar_from_y(y: number): number
    return lab_f(y / 100.0) * 116.0 - 16.0
end

local function linearized(channel: number): number
    local norm = channel / 255.0
    if norm <= 0.040449936 then
        return (norm / 12.92) * 100.0
    end
    return (((norm + 0.055) / 1.055) ^ 2.4) * 100.0
end

local CRITICAL_PLANES: { number } = {}
for i = 0, 254 do
    CRITICAL_PLANES[i] = linearized(i + 0.5)
end

local function chromatic_adaptation(component: number): number
    local af = math.abs(component) ^ 0.42
    return signum(component) * 400.0 * af / (af + 27.13)
end

local function true_delinearized(component: number): number
    local norm = component / 100.0
    local delin = if norm <= 0.0031308
        then norm * 12.92
        else 1.055 * (norm ^ (1.0 / 2.4)) - 0.055
    return delin * 255.0
end

local function delinearized(component: number): number
    return math.clamp(math.floor(true_delinearized(component) + 0.5), 0, 255)
end

local function rgb_from_linrgb(lin: { number }): RGBA
    return {
        delinearized(lin[1]) / 255.0,
        delinearized(lin[2]) / 255.0,
        delinearized(lin[3]) / 255.0,
        1.0,
    }
end

local function rgb_from_lstar(lstar: number): RGBA
    local c = delinearized(y_from_lstar(lstar)) / 255.0
    return { c, c, c, 1.0 }
end

local function make_default_viewing_conditions()
    local xyz = WHITE_POINT_D65
    local adapting_lum = (200.0 / PI) * y_from_lstar(50.0) / 100.0
    local r_w = xyz[1] * 0.401288 + xyz[2] * 0.650173 + xyz[3] * -0.051461
    local g_w = xyz[1] * -0.250268 + xyz[2] * 1.204414 + xyz[3] * 0.045854
    local b_w = xyz[1] * -0.002079 + xyz[2] * 0.048952 + xyz[3] * 0.953127
    local f = 1.0
    local c_val = 0.69
    local d = math.clamp(f * (1.0 - (1.0 / 3.6) * math.exp((-adapting_lum - 42.0) / 92.0)), 0.0, 1.0)
    local rgb_d = {
        d * (100.0 / r_w) + 1.0 - d,
        d * (100.0 / g_w) + 1.0 - d,
        d * (100.0 / b_w) + 1.0 - d,
    }
    local k = 1.0 / (5.0 * adapting_lum + 1.0)
    local k4 = k * k * k * k
    local k4_f = 1.0 - k4
    local fl = k4 * adapting_lum + 0.1 * k4_f * k4_f * cbrt(5.0 * adapting_lum)
    local n = y_from_lstar(50.0) / xyz[2]
    local z = 1.48 + math.sqrt(n)
    local nbb = 0.725 / (n ^ 0.2)
    local ra = {
        chromatic_adaptation((fl * rgb_d[1] * r_w) / 100.0),
        chromatic_adaptation((fl * rgb_d[2] * g_w) / 100.0),
        chromatic_adaptation((fl * rgb_d[3] * b_w) / 100.0),
    }
    local aw = (2.0 * ra[1] + ra[2] + 0.05 * ra[3]) * nbb
    return {
        n = n,
        aw = aw,
        nbb = nbb,
        ncb = nbb,
        c = c_val,
        nc = f,
        rgb_d = rgb_d,
        fl = fl,
        z = z,
    }
end

local VC = make_default_viewing_conditions()
local T_INNER_COEFF = 1.0 / ((1.64 - (0.29 ^ VC.n)) ^ 0.73)

-- Parses a hex string or RGBA table into normalized 0..1 sRGB channels.
-- Tables with any component > 1.0 are treated as 0..255 (e.g. ui.extract_palette).
function color.parse(value: string | RGBA): RGBA
    if type(value) == "table" then
        local r = value[1] or 0.0
        local g = value[2] or 0.0
        local b = value[3] or 0.0
        local a = value[4]
        if r > 1.0 or g > 1.0 or b > 1.0 or (a ~= nil and a > 1.0) then
            return {
                math.clamp(r / 255.0, 0.0, 1.0),
                math.clamp(g / 255.0, 0.0, 1.0),
                math.clamp(b / 255.0, 0.0, 1.0),
                if a ~= nil then math.clamp(a / 255.0, 0.0, 1.0) else 1.0,
            }
        end
        return {
            math.clamp(r, 0.0, 1.0),
            math.clamp(g, 0.0, 1.0),
            math.clamp(b, 0.0, 1.0),
            if a ~= nil then math.clamp(a, 0.0, 1.0) else 1.0,
        }
    end

    assert(type(value) == "string", "expected a hex string or RGBA table")
    local cached = hex_cache[value]
    if cached ~= nil then
        return table.clone(cached)
    end

    local hex = if string.byte(value, 1) == 35 then string.sub(value, 2) else value
    local len = #hex
    local r: number?
    local g: number?
    local b: number?
    local a: number?
    if len == 3 or len == 4 then
        local rn = tonumber(string.sub(hex, 1, 1), 16)
        local gn = tonumber(string.sub(hex, 2, 2), 16)
        local bn = tonumber(string.sub(hex, 3, 3), 16)
        local an = if len == 4 then tonumber(string.sub(hex, 4, 4), 16) else 15
        if rn and gn and bn and an then
            r, g, b, a = rn * 17, gn * 17, bn * 17, an * 17
        end
    elseif len == 6 or len == 8 then
        r = tonumber(string.sub(hex, 1, 2), 16)
        g = tonumber(string.sub(hex, 3, 4), 16)
        b = tonumber(string.sub(hex, 5, 6), 16)
        a = if len == 8 then tonumber(string.sub(hex, 7, 8), 16) else 255
    end
    assert(r and g and b and a, "expected #rgb, #rgba, #rrggbb, or #rrggbbaa")

    local parsed: RGBA = { r / 255.0, g / 255.0, b / 255.0, a / 255.0 }
    if hex_cache_count >= HEX_CACHE_MAX then
        table.clear(hex_cache)
        hex_cache_count = 0
    end
    hex_cache[value] = parsed
    hex_cache_count += 1
    return table.clone(parsed)
end

function color.with_alpha(value: string | RGBA, alpha: number): RGBA
    local c = color.parse(value)
    return { c[1], c[2], c[3], math.clamp(alpha, 0.0, 1.0) }
end

function color.blend(base: string | RGBA, overlay: string | RGBA, alpha: number): RGBA
    local b = color.parse(base)
    local o = color.parse(overlay)
    local t = math.clamp(alpha, 0.0, 1.0)
    local inv = 1.0 - t
    return {
        b[1] * inv + o[1] * t,
        b[2] * inv + o[2] * t,
        b[3] * inv + o[3] * t,
        b[4],
    }
end

function color.to_hex(value: string | RGBA): string
    local c = color.parse(value)
    local r = math.clamp(math.floor(c[1] * 255.0 + 0.5), 0, 255)
    local g = math.clamp(math.floor(c[2] * 255.0 + 0.5), 0, 255)
    local b = math.clamp(math.floor(c[3] * 255.0 + 0.5), 0, 255)
    local a = math.clamp(math.floor(c[4] * 255.0 + 0.5), 0, 255)
    if a < 255 then
        return string.format("#%02x%02x%02x%02x", r, g, b, a)
    end
    return string.format("#%02x%02x%02x", r, g, b)
end

function color.hct_from_rgb(rgb: string | RGBA): Hct
    local c = color.parse(rgb)
    local lin = {
        linearized(c[1] * 255.0),
        linearized(c[2] * 255.0),
        linearized(c[3] * 255.0),
    }
    local xyz = mat_mul(lin, SRGB_TO_XYZ)
    local tone = 116.0 * lab_f(xyz[2] / 100.0) - 16.0

    local r_c = 0.401288 * xyz[1] + 0.650173 * xyz[2] - 0.051461 * xyz[3]
    local g_c = -0.250268 * xyz[1] + 1.204414 * xyz[2] + 0.045854 * xyz[3]
    local b_c = -0.002079 * xyz[1] + 0.048952 * xyz[2] + 0.953127 * xyz[3]

    local r_d = VC.rgb_d[1] * r_c
    local g_d = VC.rgb_d[2] * g_c
    local b_d = VC.rgb_d[3] * b_c

    local r_a = chromatic_adaptation((VC.fl * r_d) / 100.0)
    local g_a = chromatic_adaptation((VC.fl * g_d) / 100.0)
    local b_a = chromatic_adaptation((VC.fl * b_d) / 100.0)

    local a_val = (11.0 * r_a - 12.0 * g_a + b_a) / 11.0
    local b_val = (r_a + g_a - 2.0 * b_a) / 9.0
    local u_val = (20.0 * r_a + 20.0 * g_a + 21.0 * b_a) / 20.0
    local p2 = (40.0 * r_a + 20.0 * g_a + b_a) / 20.0

    local hue = sanitize_degrees(math.atan2(b_val, a_val) * 180.0 / PI)
    local ac = p2 * VC.nbb
    local j = 100.0 * ((ac / VC.aw) ^ (VC.c * VC.z))
    local hue_prime = if hue < 20.14 then hue + 360.0 else hue
    local e_hue = 0.25 * (math.cos((hue_prime * PI) / 180.0 + 2.0) + 3.8)
    local p1 = (50000.0 / 13.0) * e_hue * VC.nc * VC.ncb
    local t = (p1 * math.sqrt(a_val * a_val + b_val * b_val)) / (u_val + 0.305)
    local alpha = (t ^ 0.9) * ((1.64 - (0.29 ^ VC.n)) ^ 0.73)
    local chroma = alpha * math.sqrt(j / 100.0)

    return { hue = hue, chroma = chroma, tone = tone }
end

local function inverse_chromatic_adaptation(adapted: number): number
    local adapted_abs = math.abs(adapted)
    local base = math.max(0.0, 27.13 * adapted_abs / (400.0 - adapted_abs))
    return signum(adapted) * (base ^ (1.0 / 0.42))
end

local function hue_of(linrgb: { number }): number
    local sd = mat_mul(linrgb, SCALED_DISCOUNT_FROM_LINRGB)
    local r_a = chromatic_adaptation(sd[1])
    local g_a = chromatic_adaptation(sd[2])
    local b_a = chromatic_adaptation(sd[3])
    local a_val = (11.0 * r_a - 12.0 * g_a + b_a) / 11.0
    local b_val = (r_a + g_a - 2.0 * b_a) / 9.0
    return math.atan2(b_val, a_val)
end

local function are_in_cyclic_order(a_rad: number, b_rad: number, c_rad: number): boolean
    return sanitize_radians(b_rad - a_rad) < sanitize_radians(c_rad - a_rad)
end

local function set_coordinate(source: { number }, coord: number, target: { number }, axis: number): { number }
    local t = (coord - source[axis]) / (target[axis] - source[axis])
    return {
        source[1] + (target[1] - source[1]) * t,
        source[2] + (target[2] - source[2]) * t,
        source[3] + (target[3] - source[3]) * t,
    }
end

local function nth_vertex(y: number, n: number): { number }
    local k_r = Y_FROM_LINRGB[1]
    local k_g = Y_FROM_LINRGB[2]
    local k_b = Y_FROM_LINRGB[3]
    local coord_a = if (n % 4) <= 1 then 0.0 else 100.0
    local coord_b = if (n % 2) == 0 then 0.0 else 100.0
    if n < 4 then
        local r = (y - coord_a * k_g - coord_b * k_b) / k_r
        if r >= 0.0 and r <= 100.0 then
            return { r, coord_a, coord_b }
        end
        return { -1.0, -1.0, -1.0 }
    elseif n < 8 then
        local g = (y - coord_b * k_r - coord_a * k_b) / k_g
        if g >= 0.0 and g <= 100.0 then
            return { coord_b, g, coord_a }
        end
        return { -1.0, -1.0, -1.0 }
    else
        local b = (y - coord_a * k_r - coord_b * k_g) / k_b
        if b >= 0.0 and b <= 100.0 then
            return { coord_a, coord_b, b }
        end
        return { -1.0, -1.0, -1.0 }
    end
end

local function bisect_to_segment(y: number, target_hue: number): ({ number }, { number })
    local left = { -1.0, -1.0, -1.0 }
    local right = left
    local left_hue = 0.0
    local right_hue = 0.0
    local initialized = false
    local uncut = true
    for n = 0, 11 do
        local mid = nth_vertex(y, n)
        if mid[1] >= 0.0 then
            local mid_hue = hue_of(mid)
            if not initialized then
                left = mid
                right = mid
                left_hue = mid_hue
                right_hue = mid_hue
                initialized = true
            elseif uncut or are_in_cyclic_order(left_hue, mid_hue, right_hue) then
                uncut = false
                if are_in_cyclic_order(left_hue, target_hue, mid_hue) then
                    right = mid
                    right_hue = mid_hue
                else
                    left = mid
                    left_hue = mid_hue
                end
            end
        end
    end
    return left, right
end

local function bisect_to_limit(y: number, target_hue: number): { number }
    local left, right = bisect_to_segment(y, target_hue)
    local left_hue = hue_of(left)
    for axis = 1, 3 do
        if left[axis] ~= right[axis] then
            local l_plane: number
            local r_plane: number
            if left[axis] < right[axis] then
                l_plane = math.floor(true_delinearized(left[axis]) - 0.5)
                r_plane = math.ceil(true_delinearized(right[axis]) - 0.5)
            else
                l_plane = math.ceil(true_delinearized(left[axis]) - 0.5)
                r_plane = math.floor(true_delinearized(right[axis]) - 0.5)
            end
            for _ = 1, 8 do
                if math.abs(r_plane - l_plane) <= 1 then
                    break
                end
                local m_plane = math.floor((l_plane + r_plane) / 2.0)
                local idx = math.clamp(m_plane, 0, 254)
                local mid = set_coordinate(left, CRITICAL_PLANES[idx], right, axis)
                local mid_hue = hue_of(mid)
                if are_in_cyclic_order(left_hue, target_hue, mid_hue) then
                    right = mid
                    r_plane = m_plane
                else
                    left = mid
                    left_hue = mid_hue
                    l_plane = m_plane
                end
            end
        end
    end
    return {
        (left[1] + right[1]) * 0.5,
        (left[2] + right[2]) * 0.5,
        (left[3] + right[3]) * 0.5,
    }
end

local function find_result_by_j(hue_rad: number, chroma: number, y: number): RGBA?
    local j = math.sqrt(y) * 11.0
    local e_hue = 0.25 * (math.cos(hue_rad + 2.0) + 3.8)
    local p1 = e_hue * (50000.0 / 13.0) * VC.nc * VC.ncb
    local h_sin = math.sin(hue_rad)
    local h_cos = math.cos(hue_rad)
    for iter = 0, 4 do
        local j_norm = j / 100.0
        local alpha = if chroma == 0.0 or j == 0.0 then 0.0 else chroma / math.sqrt(j_norm)
        local t = (alpha * T_INNER_COEFF) ^ (1.0 / 0.9)
        local ac = VC.aw * (j_norm ^ (1.0 / VC.c / VC.z))
        local p2 = ac / VC.nbb
        local gamma = 23.0 * (p2 + 0.305) * t / (23.0 * p1 + 11.0 * t * h_cos + 108.0 * t * h_sin)
        local a_val = gamma * h_cos
        local b_val = gamma * h_sin
        local r_a = (460.0 * p2 + 451.0 * a_val + 288.0 * b_val) / 1403.0
        local g_a = (460.0 * p2 - 891.0 * a_val - 261.0 * b_val) / 1403.0
        local b_a = (460.0 * p2 - 220.0 * a_val - 6300.0 * b_val) / 1403.0
        local linrgb = mat_mul({
            inverse_chromatic_adaptation(r_a),
            inverse_chromatic_adaptation(g_a),
            inverse_chromatic_adaptation(b_a),
        }, LINRGB_FROM_SCALED_DISCOUNT)
        if linrgb[1] < 0.0 or linrgb[2] < 0.0 or linrgb[3] < 0.0 then
            return nil
        end
        local fnj = Y_FROM_LINRGB[1] * linrgb[1] + Y_FROM_LINRGB[2] * linrgb[2] + Y_FROM_LINRGB[3] * linrgb[3]
        if fnj <= 0.0 then
            return nil
        end
        if iter == 4 or math.abs(fnj - y) < 0.002 then
            if linrgb[1] > 100.01 or linrgb[2] > 100.01 or linrgb[3] > 100.01 then
                return nil
            end
            return rgb_from_linrgb(linrgb)
        end
        j = j - (fnj - y) * j / (2.0 * fnj)
    end
    return nil
end

function color.solve_to_rgb(hue_degrees: number, chroma: number, tone: number): RGBA
    if chroma < 0.0001 or tone < 0.0001 or tone > 99.9999 then
        return rgb_from_lstar(tone)
    end
    local hue = sanitize_degrees(hue_degrees)
    local hue_rad = hue / 180.0 * PI
    local y = y_from_lstar(tone)
    local exact = find_result_by_j(hue_rad, chroma, y)
    if exact ~= nil then
        return exact
    end
    return rgb_from_linrgb(bisect_to_limit(y, hue_rad))
end

local function ratio_of_ys(y1: number, y2: number): number
    local lighter_y = if y1 > y2 then y1 else y2
    local darker_y = if lighter_y == y2 then y1 else y2
    return (lighter_y + 5.0) / (darker_y + 5.0)
end

function color.contrast_ratio(tone_a: number, tone_b: number): number
    local a = math.clamp(tone_a, 0.0, 100.0)
    local b = math.clamp(tone_b, 0.0, 100.0)
    return ratio_of_ys(y_from_lstar(a), y_from_lstar(b))
end

function color.lighter(tone: number, ratio: number): number
    if tone < 0.0 or tone > 100.0 then
        return -1.0
    end
    local dark_y = y_from_lstar(tone)
    local light_y = ratio * (dark_y + 5.0) - 5.0
    local real_contrast = ratio_of_ys(light_y, dark_y)
    if real_contrast < ratio and math.abs(real_contrast - ratio) > 0.04 then
        return -1.0
    end
    local out = lstar_from_y(light_y) + 0.4
    if out < 0.0 or out > 100.0 then
        return -1.0
    end
    return out
end

function color.darker(tone: number, ratio: number): number
    if tone < 0.0 or tone > 100.0 then
        return -1.0
    end
    local light_y = y_from_lstar(tone)
    local dark_y = ((light_y + 5.0) / ratio) - 5.0
    local real_contrast = ratio_of_ys(light_y, dark_y)
    if real_contrast < ratio and math.abs(real_contrast - ratio) > 0.04 then
        return -1.0
    end
    local out = lstar_from_y(dark_y) - 0.4
    if out < 0.0 or out > 100.0 then
        return -1.0
    end
    return out
end

function color.lighter_unsafe(tone: number, ratio: number): number
    local l = color.lighter(tone, ratio)
    return if l < 0.0 then 100.0 else l
end

function color.darker_unsafe(tone: number, ratio: number): number
    local d = color.darker(tone, ratio)
    return if d < 0.0 then 0.0 else d
end

function color.contrast_curve(low: number, normal: number, medium: number, high: number, level: number): number
    if level <= -1.0 then
        return low
    elseif level < 0.0 then
        return lerp(low, normal, level + 1.0)
    elseif level < 0.5 then
        return lerp(normal, medium, level * 2.0)
    elseif level < 1.0 then
        return lerp(medium, high, (level - 0.5) * 2.0)
    end
    return high
end

function color.foreground_tone(bg_tone: number, ratio: number): number
    local l = color.lighter_unsafe(bg_tone, ratio)
    local d = color.darker_unsafe(bg_tone, ratio)
    local l_ratio = color.contrast_ratio(l, bg_tone)
    local d_ratio = color.contrast_ratio(d, bg_tone)
    local prefer_light = math.floor(bg_tone + 0.5) < 60
    if prefer_light then
        local negligible = math.abs(l_ratio - d_ratio) < 0.1 and l_ratio < ratio and d_ratio < ratio
        if l_ratio >= ratio or l_ratio >= d_ratio or negligible then
            return l
        end
        return d
    else
        return if d_ratio >= ratio or d_ratio >= l_ratio then d else l
    end
end

function color.is_disliked(hct: Hct): boolean
    local hue_passes = math.floor(hct.hue + 0.5) >= 90 and math.floor(hct.hue + 0.5) <= 111
    local chroma_passes = math.floor(hct.chroma + 0.5) > 16
    local tone_passes = math.floor(hct.tone + 0.5) < 65
    return hue_passes and chroma_passes and tone_passes
end

function color.fix_if_disliked(hct: Hct): Hct
    if color.is_disliked(hct) then
        return { hue = hct.hue, chroma = hct.chroma, tone = 70.0 }
    end
    return hct
end

function color.tone_delta_pair(
    tone_a: number,
    tone_b: number,
    delta: number,
    polarity: string,
    is_dark: boolean
): (number, number)
    local a_lighter = polarity == "lighter"
        or (polarity == "relative_lighter" and not is_dark)
        or (polarity == "relative_darker" and is_dark)
        or (polarity == "nearer" and not is_dark)
        or (polarity == "farther" and is_dark)

    if a_lighter then
        if tone_a - tone_b < delta then
            tone_a = math.clamp(tone_b + delta, 0, 100)
            if tone_a - tone_b < delta then
                tone_b = math.clamp(tone_a - delta, 0, 100)
            end
        end
    else
        if tone_b - tone_a < delta then
            tone_b = math.clamp(tone_a + delta, 0, 100)
            if tone_b - tone_a < delta then
                tone_a = math.clamp(tone_b - delta, 0, 100)
            end
        end
    end
    return tone_a, tone_b
end

local function meet_contrast(tone: number, bg_tone: number, min_ratio: number): number
    if color.contrast_ratio(tone, bg_tone) >= min_ratio then
        return tone
    end
    if tone >= bg_tone then
        return color.lighter_unsafe(bg_tone, min_ratio)
    end
    return color.darker_unsafe(bg_tone, min_ratio)
end

local function find_best_tone_for_chroma(hue: number, chroma: number, start_tone: number, decreasing: boolean): number
    local answer = start_tone
    local tone = start_tone
    local best = color.hct_from_rgb(color.solve_to_rgb(hue, chroma, answer))
    while best.chroma < chroma do
        if tone < 0 or tone > 100 then
            break
        end
        tone += if decreasing then -1.0 else 1.0
        local cand = color.hct_from_rgb(color.solve_to_rgb(hue, chroma, tone))
        if best.chroma < cand.chroma then
            best = cand
            answer = tone
        end
    end
    return answer
end

local function t_max_c(palette: Palette, lower: number?, upper: number?): number
    local ans = find_best_tone_for_chroma(palette.hue, palette.chroma, 100, true)
    return math.clamp(ans, lower or 0, upper or 100)
end

local function t_min_c(palette: Palette, lower: number?, upper: number?): number
    local ans = find_best_tone_for_chroma(palette.hue, palette.chroma, 0, false)
    return math.clamp(ans, lower or 0, upper or 100)
end

function color.tonal_palette(hue: number, chroma: number): Palette
    local cache: { [number]: RGBA } = {}
    return {
        hue = sanitize_degrees(hue),
        chroma = chroma,
        tone = function(self: Palette, lstar: number): RGBA
            local key = math.floor(lstar * 100 + 0.5)
            local cached = cache[key]
            if cached then
                return cached
            end
            local solved = color.solve_to_rgb(self.hue, self.chroma, lstar)
            cache[key] = solved
            return solved
        end,
    }
end

local function rotated_hue(source_hue: number, hues: { number }, rotations: { number }): number
    for i = 1, #hues - 1 do
        if source_hue >= hues[i] and source_hue < hues[i + 1] then
            return sanitize_degrees(source_hue + rotations[i])
        end
    end
    return sanitize_degrees(source_hue)
end

local EXPR_HUES = { 0, 21, 51, 121, 151, 191, 271, 321, 360 }
local EXPR_SEC_ROT = { 45, 95, 45, 20, 45, 90, 45, 45, 45 }
local EXPR_TER_ROT = { 120, 120, 20, 45, 20, 15, 20, 120, 120 }
local VIB_HUES = { 0, 41, 61, 101, 131, 181, 251, 301, 360 }
local VIB_SEC_ROT = { 18, 15, 10, 12, 15, 18, 15, 12, 12 }
local VIB_TER_ROT = { 35, 30, 20, 25, 30, 35, 30, 25, 25 }

function color.scheme(seed: string | RGBA, opts: SchemeOptions?): { [string]: RGBA }
    local o: SchemeOptions = opts or {}
    local is_dark = (o.mode or "dark") == "dark"
    local variant = o.variant or "tonal_spot"
    local contrast_level = math.clamp(o.contrast or 0.0, -1.0, 1.0)
    local spec = o.spec or "2025"
    local src = color.hct_from_rgb(seed)

    local p: Palette
    local s: Palette
    local t: Palette
    local n: Palette
    local nv: Palette

    if variant == "expressive" then
        p = color.tonal_palette(src.hue + 240.0, 40.0)
        s = color.tonal_palette(rotated_hue(src.hue, EXPR_HUES, EXPR_SEC_ROT), 24.0)
        t = color.tonal_palette(rotated_hue(src.hue, EXPR_HUES, EXPR_TER_ROT), 32.0)
        n = color.tonal_palette(src.hue + 15.0, 8.0)
        nv = color.tonal_palette(src.hue + 15.0, 12.0)
    elseif variant == "vibrant" then
        p = color.tonal_palette(src.hue, 200.0)
        s = color.tonal_palette(rotated_hue(src.hue, VIB_HUES, VIB_SEC_ROT), 24.0)
        t = color.tonal_palette(rotated_hue(src.hue, VIB_HUES, VIB_TER_ROT), 32.0)
        n = color.tonal_palette(src.hue, 10.0)
        nv = color.tonal_palette(src.hue, 12.0)
    elseif variant == "neutral" then
        p = color.tonal_palette(src.hue, 12.0)
        s = color.tonal_palette(src.hue, 8.0)
        t = color.tonal_palette(src.hue, 16.0)
        n = color.tonal_palette(src.hue, 2.0)
        nv = color.tonal_palette(src.hue, 2.0)
    elseif variant == "monochrome" then
        p = color.tonal_palette(src.hue, 0.0)
        s = color.tonal_palette(src.hue, 0.0)
        t = color.tonal_palette(src.hue, 0.0)
        n = color.tonal_palette(src.hue, 0.0)
        nv = color.tonal_palette(src.hue, 0.0)
    elseif variant == "content" or variant == "fidelity" then
        local fixed_ter = color.fix_if_disliked({
            hue = sanitize_degrees(src.hue + (if variant == "fidelity" then 180.0 else 60.0)),
            chroma = math.max(src.chroma, 32.0),
            tone = src.tone,
        })
        p = color.tonal_palette(src.hue, src.chroma)
        s = color.tonal_palette(src.hue, math.max(src.chroma - 32.0, src.chroma * 0.5))
        t = color.tonal_palette(fixed_ter.hue, fixed_ter.chroma)
        n = color.tonal_palette(src.hue, src.chroma / 8.0)
        nv = color.tonal_palette(src.hue, (src.chroma / 8.0) + 4.0)
    else
        p = color.tonal_palette(src.hue, 36.0)
        s = color.tonal_palette(src.hue, 16.0)
        t = color.tonal_palette(src.hue + 60.0, 24.0)
        n = color.tonal_palette(src.hue, 6.0)
        nv = color.tonal_palette(src.hue, 8.0)
    end
    local e = color.tonal_palette(25.0, 84.0)

    local surf_t: number
    local surf_dim_t: number
    local surf_bright_t: number
    local sc_lowest_t: number
    local sc_low_t: number
    local sc_t: number
    local sc_high_t: number
    local sc_highest_t: number

    if is_dark then
        if spec == "2025" then
            surf_t = 4
            surf_dim_t = 4
            surf_bright_t = 18
            sc_lowest_t = 0
            sc_low_t = 6
            sc_t = 10
            sc_high_t = 15
            sc_highest_t = 20
        else
            surf_t = 6
            surf_dim_t = 6
            surf_bright_t = 24
            sc_lowest_t = 4
            sc_low_t = 10
            sc_t = 12
            sc_high_t = 17
            sc_highest_t = 22
        end
    else
        surf_t = 98
        surf_dim_t = 87
        surf_bright_t = 98
        sc_lowest_t = 100
        sc_low_t = 96
        sc_t = 94
        sc_high_t = 92
        sc_highest_t = 90
    end

    local highest_surf = if is_dark then surf_bright_t else surf_dim_t

    local accent_ratio = color.contrast_curve(3.0, 4.5, 7.0, 11.0, contrast_level)
    local text_ratio = color.contrast_curve(4.5, 7.0, 11.0, 21.0, contrast_level)
    local subtext_ratio = color.contrast_curve(3.0, 4.5, 7.0, 11.0, contrast_level)
    local outline_ratio = color.contrast_curve(1.5, 3.0, 4.5, 7.0, contrast_level)

    local primary_t = if spec == "2025" and (variant == "expressive" or variant == "vibrant")
        then (if is_dark then t_max_c(p, 70, 96) else t_max_c(p, 25, 50))
        else (if is_dark then 80 else 40)
    primary_t = meet_contrast(primary_t, highest_surf, accent_ratio)

    local secondary_t = if is_dark then 80 else 40
    secondary_t = meet_contrast(secondary_t, highest_surf, accent_ratio)

    local tertiary_t = if spec == "2025" and (variant == "expressive" or variant == "vibrant")
        then (if is_dark then t_max_c(t, 70, 98) else t_max_c(t, 25, 55))
        else (if is_dark then 80 else 40)
    tertiary_t = meet_contrast(tertiary_t, highest_surf, accent_ratio)

    local error_t = if spec == "2025"
        then (if is_dark then t_min_c(e, 70, 98) else t_max_c(e, 25, 50))
        else (if is_dark then 80 else 40)
    error_t = meet_contrast(error_t, highest_surf, accent_ratio)

    local pc_t = if is_dark then 30 else 90
    local sc_c_t = if is_dark then 30 else 90
    local tc_t = if is_dark then 30 else 90
    local ec_t = if is_dark then 30 else 90

    local pair_delta = if spec == "2025" then 5 else 10
    pc_t, primary_t = color.tone_delta_pair(pc_t, primary_t, pair_delta, "relative_lighter", is_dark)
    sc_c_t, secondary_t = color.tone_delta_pair(sc_c_t, secondary_t, pair_delta, "relative_lighter", is_dark)
    tc_t, tertiary_t = color.tone_delta_pair(tc_t, tertiary_t, pair_delta, "relative_lighter", is_dark)
    ec_t, error_t = color.tone_delta_pair(ec_t, error_t, pair_delta, "relative_lighter", is_dark)

    local on_accent_ratio = color.contrast_curve(4.5, 6.0, 7.0, 11.0, contrast_level)
    local on_primary_t = color.foreground_tone(primary_t, on_accent_ratio)
    local on_secondary_t = color.foreground_tone(secondary_t, on_accent_ratio)
    local on_tertiary_t = color.foreground_tone(tertiary_t, on_accent_ratio)
    local on_error_t = color.foreground_tone(error_t, on_accent_ratio)

    local on_pc_t = color.foreground_tone(pc_t, subtext_ratio)
    local on_sc_t = color.foreground_tone(sc_c_t, subtext_ratio)
    local on_tc_t = color.foreground_tone(tc_t, subtext_ratio)
    local on_ec_t = color.foreground_tone(ec_t, subtext_ratio)

    local on_surface_t = meet_contrast(if is_dark then 90 else 10, highest_surf, text_ratio)
    local on_surface_var_t = meet_contrast(if is_dark then 80 else 30, highest_surf, subtext_ratio)
    local outline_t = meet_contrast(if is_dark then 60 else 50, highest_surf, outline_ratio)
    local outline_var_t = if is_dark then 30 else 80
    local inv_surf_t = if is_dark then 90 else 20
    local inv_on_surf_t = color.foreground_tone(inv_surf_t, text_ratio)
    local inv_primary_t = meet_contrast(if is_dark then 40 else 80, inv_surf_t, accent_ratio)

    return {
        primary = p:tone(primary_t),
        on_primary = p:tone(on_primary_t),
        primary_container = p:tone(pc_t),
        on_primary_container = p:tone(on_pc_t),
        inverse_primary = p:tone(inv_primary_t),
        secondary = s:tone(secondary_t),
        on_secondary = s:tone(on_secondary_t),
        secondary_container = s:tone(sc_c_t),
        on_secondary_container = s:tone(on_sc_t),
        tertiary = t:tone(tertiary_t),
        on_tertiary = t:tone(on_tertiary_t),
        tertiary_container = t:tone(tc_t),
        on_tertiary_container = t:tone(on_tc_t),
        error = e:tone(error_t),
        on_error = e:tone(on_error_t),
        error_container = e:tone(ec_t),
        on_error_container = e:tone(on_ec_t),
        background = n:tone(surf_t),
        on_background = n:tone(on_surface_t),
        surface = n:tone(surf_t),
        on_surface = n:tone(on_surface_t),
        surface_variant = nv:tone(if is_dark then 30 else 90),
        on_surface_variant = nv:tone(on_surface_var_t),
        surface_dim = n:tone(surf_dim_t),
        surface_bright = n:tone(surf_bright_t),
        surface_container_lowest = n:tone(sc_lowest_t),
        surface_container_low = n:tone(sc_low_t),
        surface_container = n:tone(sc_t),
        surface_container_high = n:tone(sc_high_t),
        surface_container_highest = n:tone(sc_highest_t),
        inverse_surface = n:tone(inv_surf_t),
        inverse_on_surface = n:tone(inv_on_surf_t),
        outline = nv:tone(outline_t),
        outline_variant = nv:tone(outline_var_t),
        scrim = n:tone(0),
        shadow = n:tone(0),
        primary_fixed = p:tone(90),
        primary_fixed_dim = p:tone(80),
        on_primary_fixed = p:tone(10),
        on_primary_fixed_variant = p:tone(30),
        secondary_fixed = s:tone(90),
        secondary_fixed_dim = s:tone(80),
        on_secondary_fixed = s:tone(10),
        on_secondary_fixed_variant = s:tone(30),
        tertiary_fixed = t:tone(90),
        tertiary_fixed_dim = t:tone(80),
        on_tertiary_fixed = t:tone(10),
        on_tertiary_fixed_variant = t:tone(30),
    }
end

return color

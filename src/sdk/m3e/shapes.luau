--!strict

-- Pure Luau port of androidx.graphics.shapes (RoundedPolygon + Cubic + Morph)
-- and all 35 official Material 3 Expressive shapes from MaterialShapes.kt.

local shapes = {}

export type Point = { x: number, y: number }
export type Rounding = { radius: number, smoothing: number }
export type Vertex = { x: number, y: number, r: number, s: number }
export type Cubic = { number } -- { ax, ay, c1x, c1y, c2x, c2y, bx, by }
export type Polygon = { cubics: { Cubic } }

local PI = math.pi
local TWO_PI = math.pi * 2.0

local function dist(ax: number, ay: number, bx: number, by: number): number
    local dx = bx - ax
    local dy = by - ay
    return math.sqrt(dx * dx + dy * dy)
end

local function dot(ax: number, ay: number, bx: number, by: number): number
    return ax * bx + ay * by
end

local function normalize_vec(x: number, y: number): (number, number, number)
    local d = math.sqrt(x * x + y * y)
    if d < 1e-6 then
        return 0, 0, 0
    end
    return x / d, y / d, d
end

local function cubic_line(ax: number, ay: number, bx: number, by: number): Cubic
    return {
        ax, ay,
        ax + (bx - ax) / 3.0, ay + (by - ay) / 3.0,
        ax + (bx - ax) * (2.0 / 3.0), ay + (by - ay) * (2.0 / 3.0),
        bx, by,
    }
end

local function cubic_eval(c: Cubic, t: number): (number, number)
    local u = 1.0 - t
    local uu = u * u
    local uuu = uu * u
    local tt = t * t
    local ttt = tt * t
    local x = uuu * c[1] + 3 * uu * t * c[3] + 3 * u * tt * c[5] + ttt * c[7]
    local y = uuu * c[2] + 3 * uu * t * c[4] + 3 * u * tt * c[6] + ttt * c[8]
    return x, y
end

local function cubic_split(c: Cubic, t: number): (Cubic, Cubic)
    local u = 1.0 - t
    local x01 = u * c[1] + t * c[3]
    local y01 = u * c[2] + t * c[4]
    local x12 = u * c[3] + t * c[5]
    local y12 = u * c[4] + t * c[6]
    local x23 = u * c[5] + t * c[7]
    local y23 = u * c[6] + t * c[8]
    local x012 = u * x01 + t * x12
    local y012 = u * y01 + t * y12
    local x123 = u * x12 + t * x23
    local y123 = u * y12 + t * y23
    local mx = u * x012 + t * x123
    local my = u * y012 + t * y123
    return { c[1], c[2], x01, y01, x012, y012, mx, my },
        { mx, my, x123, y123, x23, y23, c[7], c[8] }
end

local function cubic_length(c: Cubic): number
    local len = 0.0
    local px, py = c[1], c[2]
    for i = 1, 6 do
        local x, y = cubic_eval(c, i / 6.0)
        len += dist(px, py, x, y)
        px, py = x, y
    end
    return len
end

local function cubic_reverse(c: Cubic): Cubic
    return { c[7], c[8], c[5], c[6], c[3], c[4], c[1], c[2] }
end

-- Exact Cubic.circularArc from androidx.graphics.shapes.Cubic.
local function cubic_circular_arc(cx: number, cy: number, x0: number, y0: number, x1: number, y1: number): Cubic
    local p0x, p0y = x0 - cx, y0 - cy
    local p1x, p1y = x1 - cx, y1 - cy
    local d0x, d0y = normalize_vec(p0x, p0y)
    local d1x, d1y = normalize_vec(p1x, p1y)
    local r = dist(cx, cy, x0, y0)
    local cos_v = math.clamp(dot(d0x, d0y, d1x, d1y), -1.0, 1.0)
    if cos_v > 0.9999 then
        return cubic_line(x0, y0, x1, y1)
    end
    local cross = d0x * d1y - d0y * d1x
    local rot_dir = if cross >= 0 then 1.0 else -1.0
    local t0x, t0y = -d0y * rot_dir, d0x * rot_dir
    local t1x, t1y = d1y * rot_dir, -d1x * rot_dir
    local half_angle = math.acos(cos_v) * 0.5
    local k = (4.0 / 3.0) * math.tan(half_angle * 0.5) * r
    return {
        x0, y0,
        x0 + t0x * k, y0 + t0y * k,
        x1 + t1x * k, y1 + t1y * k,
        x1, y1,
    }
end

local function line_intersection(
    p0x: number, p0y: number, d0x: number, d0y: number,
    p1x: number, p1y: number, d1x: number, d1y: number
): (number?, number?)
    local rd1x, rd1y = -d1y, d1x
    local den = dot(d0x, d0y, rd1x, rd1y)
    if math.abs(den) < 1e-5 then
        return nil, nil
    end
    local num = dot(p1x - p0x, p1y - p0y, rd1x, rd1y)
    if math.abs(den) < 1e-5 * math.abs(num) then
        return nil, nil
    end
    local k = num / den
    return p0x + d0x * k, p0y + d0y * k
end

-- Exact computeFlankingCurve from androidx.graphics.shapes.RoundedCorner.
local function compute_flanking_curve(
    actual_round_cut: number,
    actual_smoothing: number,
    corner_x: number, corner_y: number,
    side_start_x: number, side_start_y: number,
    ci0_x: number, ci0_y: number,
    ci2_x: number, ci2_y: number,
    center_x: number, center_y: number,
    actual_r: number
): Cubic
    local sdx, sdy = normalize_vec(side_start_x - corner_x, side_start_y - corner_y)
    local cs_x = corner_x + sdx * actual_round_cut * (1.0 + actual_smoothing)
    local cs_y = corner_y + sdy * actual_round_cut * (1.0 + actual_smoothing)
    local mid_x = (ci0_x + ci2_x) * 0.5
    local mid_y = (ci0_y + ci2_y) * 0.5
    local px = ci0_x + (mid_x - ci0_x) * actual_smoothing
    local py = ci0_y + (mid_y - ci0_y) * actual_smoothing
    local dir_x, dir_y = normalize_vec(px - center_x, py - center_y)
    local ce_x = center_x + dir_x * actual_r
    local ce_y = center_y + dir_y * actual_r
    local tan_x, tan_y = -(ce_y - center_y), (ce_x - center_x)
    local ae_x, ae_y = line_intersection(side_start_x, side_start_y, sdx, sdy, ce_x, ce_y, tan_x, tan_y)
    if ae_x == nil or ae_y == nil then
        ae_x, ae_y = ci0_x, ci0_y
    end
    local as_x = (cs_x + ae_x * 2.0) / 3.0
    local as_y = (cs_y + ae_y * 2.0) / 3.0
    return { cs_x, cs_y, as_x, as_y, ae_x, ae_y, ce_x, ce_y }
end

-- Exact 3-cubic RoundedCorner polygon builder ported from androidx.graphics.shapes.RoundedPolygon.kt.
local function build_polygon(verts: { Vertex }): Polygon
    local n = #verts
    assert(n >= 3, "polygon requires at least 3 vertices")

    type CornerInfo = {
        p0x: number, p0y: number, p1x: number, p1y: number, p2x: number, p2y: number,
        d1x: number, d1y: number, d2x: number, d2y: number,
        r: number, s: number, expected_round_cut: number, expected_cut: number,
    }
    local corners: { CornerInfo } = table.create(n)
    local allowed_prev: { number } = table.create(n, 0)
    local allowed_next: { number } = table.create(n, 0)

    for i = 1, n do
        local prev = verts[if i == 1 then n else i - 1]
        local curr = verts[i]
        local next = verts[if i == n then 1 else i + 1]
        local d1x, d1y, len1 = normalize_vec(prev.x - curr.x, prev.y - curr.y)
        local d2x, d2y, len2 = normalize_vec(next.x - curr.x, next.y - curr.y)
        local cos_a = math.clamp(dot(d1x, d1y, d2x, d2y), -0.9999, 0.9999)
        local sin_a = math.sqrt(math.max(0.0, 1.0 - cos_a * cos_a))
        local exp_round_cut = if sin_a > 1e-3 and len1 > 0 and len2 > 0
            then curr.r * (cos_a + 1.0) / sin_a
            else 0.0
        local exp_cut = (1.0 + curr.s) * exp_round_cut
        corners[i] = {
            p0x = prev.x, p0y = prev.y, p1x = curr.x, p1y = curr.y, p2x = next.x, p2y = next.y,
            d1x = d1x, d1y = d1y, d2x = d2x, d2y = d2y,
            r = curr.r, s = curr.s, expected_round_cut = exp_round_cut, expected_cut = exp_cut,
        }
        allowed_prev[i] = math.min(exp_cut, len1)
        allowed_next[i] = math.min(exp_cut, len2)
    end

    -- Edge cut budgeting matching RoundedPolygon.kt two-stage round-then-smooth ratio.
    for i = 1, n do
        local j = if i == n then 1 else i + 1
        local edge_len = dist(verts[i].x, verts[i].y, verts[j].x, verts[j].y)
        local round_sum = corners[i].expected_round_cut + corners[j].expected_round_cut
        local cut_sum = corners[i].expected_cut + corners[j].expected_cut
        if round_sum > edge_len and round_sum > 1e-5 then
            local ratio = edge_len / round_sum
            allowed_next[i] = corners[i].expected_round_cut * ratio
            allowed_prev[j] = corners[j].expected_round_cut * ratio
        elseif cut_sum > edge_len and cut_sum > round_sum then
            local smooth_ratio = (edge_len - round_sum) / (cut_sum - round_sum)
            allowed_next[i] = corners[i].expected_round_cut + (corners[i].expected_cut - corners[i].expected_round_cut) * smooth_ratio
            allowed_prev[j] = corners[j].expected_round_cut + (corners[j].expected_cut - corners[j].expected_round_cut) * smooth_ratio
        end
    end

    local corner_cubics: { { Cubic } } = table.create(n)
    for i = 1, n do
        local c = corners[i]
        local cut0 = allowed_prev[i]
        local cut1 = allowed_next[i]
        local allowed = math.min(cut0, cut1)
        if c.expected_round_cut < 1e-4 or allowed < 1e-4 or c.r < 1e-4 then
            corner_cubics[i] = { cubic_line(c.p1x, c.p1y, c.p1x, c.p1y) }
        else
            local actual_round_cut = math.min(allowed, c.expected_round_cut)
            local function calc_smooth(ac: number): number
                if ac > c.expected_cut then
                    return c.s
                elseif ac > c.expected_round_cut and c.expected_cut > c.expected_round_cut then
                    return c.s * (ac - c.expected_round_cut) / (c.expected_cut - c.expected_round_cut)
                end
                return 0.0
            end
            local s0 = calc_smooth(cut0)
            local s1 = calc_smooth(cut1)
            local actual_r = c.r * actual_round_cut / c.expected_round_cut
            local center_dist = math.sqrt(actual_r * actual_r + actual_round_cut * actual_round_cut)
            local bix, biy = normalize_vec((c.d1x + c.d2x) * 0.5, (c.d1y + c.d2y) * 0.5)
            local cx = c.p1x + bix * center_dist
            local cy = c.p1y + biy * center_dist
            local ci0x, ci0y = c.p1x + c.d1x * actual_round_cut, c.p1y + c.d1y * actual_round_cut
            local ci2x, ci2y = c.p1x + c.d2x * actual_round_cut, c.p1y + c.d2y * actual_round_cut

            if s0 > 1e-4 or s1 > 1e-4 then
                local f0 = compute_flanking_curve(actual_round_cut, s0, c.p1x, c.p1y, c.p0x, c.p0y, ci0x, ci0y, ci2x, ci2y, cx, cy, actual_r)
                local f2 = cubic_reverse(compute_flanking_curve(actual_round_cut, s1, c.p1x, c.p1y, c.p2x, c.p2y, ci2x, ci2y, ci0x, ci0y, cx, cy, actual_r))
                local arc = cubic_circular_arc(cx, cy, f0[7], f0[8], f2[1], f2[2])
                corner_cubics[i] = { f0, arc, f2 }
            else
                corner_cubics[i] = { cubic_circular_arc(cx, cy, ci0x, ci0y, ci2x, ci2y) }
            end
        end
    end

    local cubics: { Cubic } = {}
    for i = 1, n do
        local list = corner_cubics[i]
        for _, seg in ipairs(list) do
            if dist(seg[1], seg[2], seg[7], seg[8]) > 1e-5 then
                cubics[#cubics + 1] = seg
            end
        end
        local last = list[#list]
        local next_first = corner_cubics[if i == n then 1 else i + 1][1]
        if dist(last[7], last[8], next_first[1], next_first[2]) > 1e-5 then
            cubics[#cubics + 1] = cubic_line(last[7], last[8], next_first[1], next_first[2])
        end
    end
    if #cubics == 0 then
        cubics[1] = cubic_line(verts[1].x, verts[1].y, verts[2].x, verts[2].y)
    end
    return { cubics = cubics }
end

local function transform_polygon(poly: Polygon, fn: (number, number) -> (number, number)): Polygon
    local out: { Cubic } = table.create(#poly.cubics)
    for i, c in ipairs(poly.cubics) do
        local x1, y1 = fn(c[1], c[2])
        local x2, y2 = fn(c[3], c[4])
        local x3, y3 = fn(c[5], c[6])
        local x4, y4 = fn(c[7], c[8])
        out[i] = { x1, y1, x2, y2, x3, y3, x4, y4 }
    end
    return { cubics = out }
end

local function normalize_polygon(poly: Polygon): Polygon
    local min_x, min_y = math.huge, math.huge
    local max_x, max_y = -math.huge, -math.huge
    for _, c in ipairs(poly.cubics) do
        for k = 0, 4 do
            local x, y = cubic_eval(c, k / 4.0)
            if x < min_x then min_x = x end
            if y < min_y then min_y = y end
            if x > max_x then max_x = x end
            if y > max_y then max_y = y end
        end
    end
    local w = math.max(1e-5, max_x - min_x)
    local h = math.max(1e-5, max_y - min_y)
    local side = math.max(w, h)
    local ox = (side - w) * 0.5 - min_x
    local oy = (side - h) * 0.5 - min_y
    return transform_polygon(poly, function(x, y)
        return (x + ox) / side, (y + oy) / side
    end)
end

local function rotate_polygon(poly: Polygon, degrees: number): Polygon
    local rad = degrees * PI / 180.0
    local cs, sn = math.cos(rad), math.sin(rad)
    return transform_polygon(poly, function(x, y)
        return x * cs - y * sn, x * sn + y * cs
    end)
end

local function scale_polygon(poly: Polygon, sx: number, sy: number): Polygon
    return transform_polygon(poly, function(x, y)
        return x * sx, y * sy
    end)
end

local function regular_polygon(num_vertices: number, radius: number, rounding: number, per_vertex: { number }?): Polygon
    local verts: { Vertex } = {}
    for i = 0, num_vertices - 1 do
        local a = (i / num_vertices) * TWO_PI
        local r = if per_vertex then per_vertex[i + 1] else rounding
        verts[#verts + 1] = { x = math.cos(a) * radius, y = math.sin(a) * radius, r = r, s = 0 }
    end
    return build_polygon(verts)
end

local function rect_polygon(w: number, h: number, rounding: number, per_vertex: { number }?): Polygon
    local hw, hh = w * 0.5, h * 0.5
    local rv = per_vertex or { rounding, rounding, rounding, rounding }
    return build_polygon({
        { x = hw, y = hh, r = rv[1], s = 0 },
        { x = -hw, y = hh, r = rv[2], s = 0 },
        { x = -hw, y = -hh, r = rv[3], s = 0 },
        { x = hw, y = -hh, r = rv[4], s = 0 },
    })
end

local function star_polygon(num_vertices: number, inner_radius: number, rounding: number): Polygon
    local verts: { Vertex } = {}
    local total = num_vertices * 2
    for i = 0, total - 1 do
        local a = (i / total) * TWO_PI
        local rad = if (i % 2) == 0 then 1.0 else inner_radius
        verts[#verts + 1] = { x = math.cos(a) * rad, y = math.sin(a) * rad, r = rounding, s = 0 }
    end
    return build_polygon(verts)
end

-- Exact doRepeat() from MaterialShapes.kt.
local function custom_polygon(points: { { number } }, reps: number, mirroring: boolean?): Polygon
    local cx, cy = 0.5, 0.5
    local verts: { Vertex } = {}
    if mirroring then
        local angles: { number } = {}
        local dists: { number } = {}
        for i, pt in ipairs(points) do
            local dx, dy = pt[1] - cx, pt[2] - cy
            angles[i] = math.atan2(dy, dx) * 180.0 / PI
            dists[i] = math.sqrt(dx * dx + dy * dy)
        end
        local actual_reps = reps * 2
        local section_angle = 360.0 / actual_reps
        local count = #points
        for rep = 0, actual_reps - 1 do
            for idx = 1, count do
                local i = if (rep % 2) == 0 then idx else (count - idx + 1)
                if i > 1 or (rep % 2) == 0 then
                    local deg = section_angle * rep + (if (rep % 2) == 0 then angles[i] else (section_angle - angles[i] + 2.0 * angles[1]))
                    local rad = deg * PI / 180.0
                    local pt = points[i]
                    verts[#verts + 1] = {
                        x = math.cos(rad) * dists[i] + cx,
                        y = math.sin(rad) * dists[i] + cy,
                        r = pt[3] or 0,
                        s = pt[4] or 0,
                    }
                end
            end
        end
    else
        local np = #points
        for it = 0, np * reps - 1 do
            local pt = points[(it % np) + 1]
            local deg = math.floor(it / np) * (360.0 / reps)
            local rad = deg * PI / 180.0
            local dx, dy = pt[1] - cx, pt[2] - cy
            local cs, sn = math.cos(rad), math.sin(rad)
            verts[#verts + 1] = {
                x = dx * cs - dy * sn + cx,
                y = dx * sn + dy * cs + cy,
                r = pt[3] or 0,
                s = pt[4] or 0,
            }
        end
    end
    return build_polygon(verts)
end

local function resample_polygon(poly: Polygon, target_count: number): { Cubic }
    local lengths: { number } = {}
    local total = 0.0
    for i, c in ipairs(poly.cubics) do
        local l = cubic_length(c)
        lengths[i] = l
        total += l
    end
    if total < 1e-6 then
        return poly.cubics
    end
    local out: { Cubic } = table.create(target_count)
    local step = total / target_count

    local function point_at(s: number): (number, number)
        local target = s % total
        local acc = 0.0
        for i, c in ipairs(poly.cubics) do
            local l = lengths[i]
            if acc + l >= target or i == #poly.cubics then
                local local_t = if l > 1e-6 then math.clamp((target - acc) / l, 0, 1) else 0
                return cubic_eval(c, local_t)
            end
            acc += l
        end
        return poly.cubics[1][1], poly.cubics[1][2]
    end

    for i = 0, target_count - 1 do
        local s0 = i * step
        local s1 = s0 + step / 3.0
        local s2 = s0 + step * (2.0 / 3.0)
        local s3 = (i + 1) * step
        local ax, ay = point_at(s0)
        local p1x, p1y = point_at(s1)
        local p2x, p2y = point_at(s2)
        local bx, by = point_at(s3)
        -- Fit cubic through (0, 1/3, 2/3, 1) chord samples.
        local c1x = (-5 * ax + 18 * p1x - 9 * p2x + 2 * bx) / 6.0
        local c1y = (-5 * ay + 18 * p1y - 9 * p2y + 2 * by) / 6.0
        local c2x = (2 * ax - 9 * p1x + 18 * p2x - 5 * bx) / 6.0
        local c2y = (2 * ay - 9 * p1y + 18 * p2y - 5 * by) / 6.0
        out[i + 1] = { ax, ay, c1x, c1y, c2x, c2y, bx, by }
    end
    return out
end

-- All 35 official Material 3 Expressive shapes (MaterialShapes.kt)
local builders: { [string]: () -> Polygon } = {
    circle = function() return regular_polygon(10, 1.0, 1.0) end,
    square = function() return rect_polygon(1.0, 1.0, 0.3) end,
    slanted = function() return custom_polygon({ { 0.926, 0.970, 0.189, 0.811 }, { -0.021, 0.967, 0.187, 0.057 } }, 2) end,
    arch = function() return rotate_polygon(regular_polygon(4, 1.0, 0, { 1.0, 1.0, 0.2, 0.2 }), -135) end,
    fan = function() return custom_polygon({ { 1.004, 1.000, 0.148, 0.417 }, { 0.000, 1.000, 0.151 }, { 0.000, -0.003, 0.148 }, { 0.978, 0.020, 0.803 } }, 1) end,
    arrow = function() return custom_polygon({ { 0.500, 0.892, 0.313 }, { -0.216, 1.050, 0.207 }, { 0.499, -0.160, 0.215, 1.000 }, { 1.225, 1.060, 0.211 } }, 1) end,
    semi_circle = function() return rect_polygon(1.6, 1.0, 0, { 0.2, 0.2, 1.0, 1.0 }) end,
    oval = function() return rotate_polygon(scale_polygon(regular_polygon(10, 1.0, 1.0), 1.0, 0.64), -45) end,
    pill = function() return custom_polygon({ { 0.961, 0.039, 0.426 }, { 1.001, 0.428 }, { 1.000, 0.609, 1.000 } }, 2, true) end,
    triangle = function() return rotate_polygon(regular_polygon(3, 1.0, 0.2), -90) end,
    diamond = function() return custom_polygon({ { 0.500, 1.096, 0.151, 0.524 }, { 0.040, 0.500, 0.159 } }, 2) end,
    clam_shell = function() return custom_polygon({ { 0.171, 0.841, 0.159 }, { -0.020, 0.500, 0.140 }, { 0.170, 0.159, 0.159 } }, 2) end,
    pentagon = function() return custom_polygon({ { 0.500, -0.009, 0.172 }, { 1.030, 0.365, 0.164 }, { 0.828, 0.970, 0.169 } }, 1, true) end,
    gem = function() return custom_polygon({ { 0.499, 1.023, 0.241, 0.778 }, { -0.005, 0.792, 0.208 }, { 0.073, 0.258, 0.228 }, { 0.433, 0.000, 0.491 } }, 1, true) end,
    sunny = function() return star_polygon(8, 0.8, 0.15) end,
    very_sunny = function() return custom_polygon({ { 0.500, 1.080, 0.085 }, { 0.358, 0.843, 0.085 } }, 8) end,
    cookie_4 = function() return custom_polygon({ { 1.237, 1.236, 0.258 }, { 0.500, 0.918, 0.233 } }, 4) end,
    cookie_6 = function() return custom_polygon({ { 0.723, 0.884, 0.394 }, { 0.500, 1.099, 0.398 } }, 6) end,
    cookie_7 = function() return rotate_polygon(star_polygon(7, 0.75, 0.5), -90) end,
    cookie_9 = function() return rotate_polygon(star_polygon(9, 0.8, 0.5), -90) end,
    cookie_12 = function() return rotate_polygon(star_polygon(12, 0.8, 0.5), -90) end,
    ghostish = function() return custom_polygon({ { 0.500, 0.0, 1.0 }, { 1.0, 0.0, 1.0 }, { 1.0, 1.140, 0.254, 0.106 }, { 0.575, 0.906, 0.253 } }, 1, true) end,
    clover_4 = function() return custom_polygon({ { 0.500, 0.074 }, { 0.725, -0.099, 0.476 } }, 4, true) end,
    clover_8 = function() return custom_polygon({ { 0.500, 0.036 }, { 0.758, -0.101, 0.209 } }, 8) end,
    burst = function() return custom_polygon({ { 0.500, -0.006, 0.006 }, { 0.592, 0.158, 0.006 } }, 12) end,
    soft_burst = function() return custom_polygon({ { 0.193, 0.277, 0.053 }, { 0.176, 0.055, 0.053 } }, 10) end,
    boom = function() return custom_polygon({ { 0.457, 0.296, 0.007 }, { 0.500, -0.051, 0.007 } }, 15) end,
    soft_boom = function() return custom_polygon({ { 0.733, 0.454 }, { 0.839, 0.437, 0.532 }, { 0.949, 0.449, 0.439, 1.0 }, { 0.998, 0.478, 0.174 } }, 16, true) end,
    flower = function() return custom_polygon({ { 0.370, 0.187 }, { 0.416, 0.049, 0.381 }, { 0.479, 0.001, 0.095 } }, 8, true) end,
    puffy = function()
        return scale_polygon(custom_polygon({
            { 0.500, 0.053 }, { 0.545, -0.040, 0.405 }, { 0.670, -0.035, 0.426 },
            { 0.717, 0.066, 0.574 }, { 0.722, 0.128 }, { 0.777, 0.002, 0.360 },
            { 0.914, 0.149, 0.660 }, { 0.926, 0.289, 0.660 }, { 0.881, 0.346 },
            { 0.940, 0.344, 0.126 }, { 1.003, 0.437, 0.255 },
        }, 2, true), 1.0, 0.742)
    end,
    puffy_diamond = function() return custom_polygon({ { 0.870, 0.130, 0.146 }, { 0.818, 0.357 }, { 1.000, 0.332, 0.853 } }, 4, true) end,
    pixel_circle = function()
        return custom_polygon({
            { 0.500, 0.000 }, { 0.704, 0.000 }, { 0.704, 0.065 }, { 0.843, 0.065 },
            { 0.843, 0.148 }, { 0.926, 0.148 }, { 0.926, 0.296 }, { 1.000, 0.296 },
        }, 2, true)
    end,
    pixel_triangle = function()
        return custom_polygon({
            { 0.110, 0.500 }, { 0.113, 0.000 }, { 0.287, 0.000 }, { 0.287, 0.087 },
            { 0.421, 0.087 }, { 0.421, 0.170 }, { 0.560, 0.170 }, { 0.560, 0.265 },
            { 0.674, 0.265 }, { 0.675, 0.344 }, { 0.789, 0.344 }, { 0.789, 0.439 },
            { 0.888, 0.439 },
        }, 1, true)
    end,
    bun = function() return custom_polygon({ { 0.796, 0.500 }, { 0.853, 0.518, 1.0 }, { 0.992, 0.631, 1.0 }, { 0.968, 1.000, 1.0 } }, 2, true) end,
    heart = function() return custom_polygon({ { 0.500, 0.268, 0.016 }, { 0.792, -0.066, 0.958 }, { 1.064, 0.276, 1.0 }, { 0.501, 0.946, 0.129 } }, 1, true) end,
}

local poly_cache: { [string]: Polygon } = {}
local resampled_cache: { [string]: { Cubic } } = {}
local svg_cache: { [string]: string } = {}

shapes.names = {}
for name in pairs(builders) do
    shapes.names[#shapes.names + 1] = name
end
table.sort(shapes.names)

function shapes.get(name: string): Polygon
    local cached = poly_cache[name]
    if cached then
        return cached
    end
    local fn = builders[name] or builders.circle
    local poly = normalize_polygon(fn())
    poly_cache[name] = poly
    return poly
end

local function cubics_to_svg(cubics: { Cubic }, rotation_deg: number?): string
    local parts = table.create(#cubics + 3)
    local rot = rotation_deg or 0
    local cs = if rot ~= 0 then math.cos(rot * PI / 180.0) else 1
    local sn = if rot ~= 0 then math.sin(rot * PI / 180.0) else 0
    local function tx(x: number, y: number): (number, number)
        if rot == 0 then
            return x * 100.0, y * 100.0
        end
        local dx, dy = x - 0.5, y - 0.5
        return (dx * cs - dy * sn + 0.5) * 100.0, (dx * sn + dy * cs + 0.5) * 100.0
    end
    local sx, sy = tx(cubics[1][1], cubics[1][2])
    parts[1] = string.format('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M%.2f %.2f', sx, sy)
    for i, c in ipairs(cubics) do
        local x1, y1 = tx(c[3], c[4])
        local x2, y2 = tx(c[5], c[6])
        local x3, y3 = tx(c[7], c[8])
        parts[i + 1] = string.format("C%.2f %.2f %.2f %.2f %.2f %.2f", x1, y1, x2, y2, x3, y3)
    end
    parts[#cubics + 2] = 'Z" fill="#ffffff"/></svg>'
    return table.concat(parts)
end

local svg_cache_count = 0
local SVG_CACHE_MAX = 512

function shapes.svg(name: string, rotation_deg: number?): string
    local rot = if rotation_deg then math.floor(rotation_deg + 0.5) % 360 else 0
    local key = name .. ":" .. tostring(rot)
    local cached = svg_cache[key]
    if cached then
        return cached
    end
    local out = cubics_to_svg(shapes.get(name).cubics, rot)
    if svg_cache_count >= SVG_CACHE_MAX then
        table.clear(svg_cache)
        svg_cache_count = 0
    end
    svg_cache[key] = out
    svg_cache_count += 1
    return out
end

local align_cache: { [string]: number } = {}
local morph_cache: { [string]: string } = {}
local morph_cache_count = 0
local MORPH_CACHE_MAX = 256

local function best_shift(a: { Cubic }, b: { Cubic }): number
    local n = #a
    local best_s = 0
    local best_cost = math.huge
    for s = 0, n - 1 do
        local cost = 0.0
        for i = 1, n do
            local j = ((i - 1 + s) % n) + 1
            local dx = a[i][1] - b[j][1]
            local dy = a[i][2] - b[j][2]
            cost += dx * dx + dy * dy
        end
        if cost < best_cost then
            best_cost = cost
            best_s = s
        end
    end
    return best_s
end

function shapes.morph_svg(from_name: string, to_name: string, progress: number, rotation_deg: number?): string
    local t_step = math.floor(math.clamp(progress, 0.0, 1.0) * 25 + 0.5)
    local t = t_step / 25
    local rot = if rotation_deg then (math.floor(rotation_deg * 0.5 + 0.5) * 2) % 360 else 0
    local mkey = from_name .. ">" .. to_name .. ":" .. tostring(t_step) .. ":" .. tostring(rot)
    local cached = morph_cache[mkey]
    if cached then
        return cached
    end

    local a = resampled_cache[from_name]
    if not a then
        a = resample_polygon(shapes.get(from_name), 24)
        resampled_cache[from_name] = a
    end
    local b = resampled_cache[to_name]
    if not b then
        b = resample_polygon(shapes.get(to_name), 24)
        resampled_cache[to_name] = b
    end
    local pair_key = from_name .. ">" .. to_name
    local shift = align_cache[pair_key]
    if shift == nil then
        shift = best_shift(a, b)
        align_cache[pair_key] = shift
    end
    local inv = 1.0 - t
    local blended: { Cubic } = table.create(24)
    for i = 1, 24 do
        local ca = a[i]
        local cb = b[((i - 1 + shift) % 24) + 1]
        blended[i] = {
            ca[1] * inv + cb[1] * t, ca[2] * inv + cb[2] * t,
            ca[3] * inv + cb[3] * t, ca[4] * inv + cb[4] * t,
            ca[5] * inv + cb[5] * t, ca[6] * inv + cb[6] * t,
            ca[7] * inv + cb[7] * t, ca[8] * inv + cb[8] * t,
        }
    end
    local out = cubics_to_svg(blended, rot)
    if morph_cache_count >= MORPH_CACHE_MAX then
        table.clear(morph_cache)
        morph_cache_count = 0
    end
    morph_cache[mkey] = out
    morph_cache_count += 1
    return out
end

-- Wavy linear progress SVG path (M3 Expressive LinearWavyProgressIndicator).
function shapes.wavy_line_svg(
    width: number,
    height: number,
    amplitude: number,
    wavelength: number,
    phase: number,
    thickness: number
): string
    local w = math.max(1, width)
    local h = math.max(1, height)
    local cy = h * 0.5
    local steps = math.clamp(math.floor(w / 3), 8, 96)
    local parts = table.create(steps + 3)
    local x0 = thickness * 0.5
    local x1 = math.max(x0 + 1, w - thickness * 0.5)
    for i = 0, steps do
        local frac = i / steps
        local x = x0 + (x1 - x0) * frac
        local y = cy + math.sin((x / math.max(4, wavelength)) * TWO_PI + phase) * amplitude
        parts[i + 2] = string.format("%s%.2f %.2f", if i == 0 then "M" else "L", x, y)
    end
    parts[1] = string.format('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %.1f %.1f"><path d="', w, h)
    parts[steps + 3] = string.format('" fill="none" stroke="#ffffff" stroke-width="%.2f" stroke-linecap="round" stroke-linejoin="round"/></svg>', thickness)
    return table.concat(parts)
end

-- Circular / Wavy Circular progress SVG path (M3 Expressive CircularProgressIndicator).
function shapes.arc_svg(
    size: number,
    thickness: number,
    start_deg: number,
    sweep_deg: number,
    wave_amp: number?,
    wave_count: number?,
    phase: number?
): string
    local s = math.max(8, size)
    local cx, cy = s * 0.5, s * 0.5
    local amp = wave_amp or 0
    local r_base = s * 0.5 - thickness * 0.5 - amp
    local sweep = math.clamp(sweep_deg, 1, 359.5)
    local steps = math.clamp(math.floor(sweep / 5), 8, 96)
    local wc = wave_count or 8
    local ph = phase or 0
    local parts = table.create(steps + 3)
    for i = 0, steps do
        local frac = i / steps
        local deg = start_deg + sweep * frac
        local rad = deg * PI / 180.0
        local r = r_base + (if amp > 0 then math.sin(rad * wc + ph) * amp else 0)
        local x = cx + math.cos(rad) * r
        local y = cy + math.sin(rad) * r
        parts[i + 2] = string.format("%s%.2f %.2f", if i == 0 then "M" else "L", x, y)
    end
    parts[1] = string.format('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %.1f %.1f"><path d="', s, s)
    parts[steps + 3] = string.format('" fill="none" stroke="#ffffff" stroke-width="%.2f" stroke-linecap="round" stroke-linejoin="round"/></svg>', thickness)
    return table.concat(parts)
end

-- Official M3E LoadingIndicator default morph sequence (7 expressive shapes).
shapes.loading_sequence = {
    "soft_burst",
    "cookie_9",
    "pentagon",
    "pill",
    "sunny",
    "cookie_4",
    "oval",
}

return shapes

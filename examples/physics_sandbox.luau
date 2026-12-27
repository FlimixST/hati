--!strict

local scene = require("@hati/scene")
local state = require("@hati/state")
local time = require("@hati/time")
local ui = require("@hati/ui")

type Vec3 = { number }

type PropKind = "box" | "sphere" | "cylinder"

type Prop = {
    node: scene.NodeHandle,
    id: number,
    kind: PropKind,
    half_y: number,
    radius: number,
    base_color: string,
    roughness: number,
    metallic: number,
}

type GravityMode = {
    label: string,
    gravity: number,
    accent: string,
}

local BTN_LEFT = 272
local GROUP_WORLD = 1
local GROUP_PROP = 2
local MASK_ALL = 3

-- Keep the arena within view-space z < 10 so every prop stays in CSM cascade 0.
local CAM_POS: Vec3 = { 0, 3.5, 6.8 }
local CAM_TARGET: Vec3 = { 0, 0.9, -0.1 }
local CAM_FOV = 56
local BACK_Z = 2.2
local FRONT_Z = 2.0
local WALL_THICKNESS = 2.0
local MIN_GRAB_DEPTH = 4.2
local MAX_GRAB_DEPTH = 10.0
local MAX_PROPS = 48

local win_w = 1280
local win_h = 720
local bound_x = 6.6
local top_y = 4.9

local CUBE_COLORS = {
    "#e06c75",
    "#e5c07b",
    "#61afef",
    "#98c379",
    "#c678dd",
    "#56b6c2",
    "#d19a66",
}

local SPHERE_COLORS = {
    "#ff7b54",
    "#38bdf8",
    "#facc15",
    "#c084fc",
    "#34d399",
    "#f472b6",
}

local CYLINDER_COLORS = {
    "#2dd4bf",
    "#fb923c",
    "#a78bfa",
    "#60a5fa",
    "#f472b6",
    "#4ade80",
}

local GRAVITY_MODES: { GravityMode } = {
    { label = "Earth", gravity = -18.0, accent = "#34d399" },
    { label = "Moon", gravity = -3.5, accent = "#38bdf8" },
    { label = "Zero-G", gravity = 0.0, accent = "#f472b6" },
}

local function vec_sub(a: Vec3, b: Vec3): Vec3
    return { a[1] - b[1], a[2] - b[2], a[3] - b[3] }
end

local function vec_dot(a: Vec3, b: Vec3): number
    return a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
end

local function vec_cross(a: Vec3, b: Vec3): Vec3
    return {
        a[2] * b[3] - a[3] * b[2],
        a[3] * b[1] - a[1] * b[3],
        a[1] * b[2] - a[2] * b[1],
    }
end

local function vec_norm(v: Vec3): Vec3
    local len = math.sqrt(v[1] * v[1] + v[2] * v[2] + v[3] * v[3])
    if len <= 1e-6 then
        return { 0, 0, -1 }
    end
    return { v[1] / len, v[2] / len, v[3] / len }
end

local cam_fwd = vec_norm(vec_sub(CAM_TARGET, CAM_POS))
local cam_right = vec_norm(vec_cross(cam_fwd, { 0, 1, 0 }))
local cam_up = vec_cross(cam_right, cam_fwd)
local half_fov_tan = math.tan(math.rad(CAM_FOV) * 0.5)

local function screen_ray(mx: number, my: number): Vec3
    local w = math.max(1, win_w)
    local h = math.max(1, win_h)
    local ndc_x = (mx / w) * 2.0 - 1.0
    local ndc_y = 1.0 - (my / h) * 2.0
    local half_w = half_fov_tan * (w / h)
    return vec_norm({
        cam_fwd[1] + cam_right[1] * (ndc_x * half_w) + cam_up[1] * (ndc_y * half_fov_tan),
        cam_fwd[2] + cam_right[2] * (ndc_x * half_w) + cam_up[2] * (ndc_y * half_fov_tan),
        cam_fwd[3] + cam_right[3] * (ndc_x * half_w) + cam_up[3] * (ndc_y * half_fov_tan),
    })
end

local s = scene.new()
s:background("#0f131d")
    :physics({ gravity = { 0, -18.0, 0 } })
    :camera({
        pos = CAM_POS,
        target = CAM_TARGET,
        fov = CAM_FOV,
    })
    :sky({
        enabled = true,
        zenith_color = "#172136",
        horizon_color = "#27344d",
        ground_color = "#1f283b",
        ibl = 0.55,
    })
    :fog({
        enabled = true,
        color = "#1d2638",
        near = 12,
        far = 32,
        mode = "linear",
    })
    :sun({
        direction = { 0.32, 0.88, 0.35 },
        color = "#fff3e2",
        intensity = 1.75,
    })
    :post({
        exposure = 1.05,
        tonemap = true,
        bloom = { enabled = true, threshold = 0.88, intensity = 0.12 },
        ssao = { enabled = true, radius = 0.32 },
        vignette = { enabled = true },
    })

s:add_light({
    pos = { -8.0, 6.2, 6.5 },
    color = "#7cb8ff",
    intensity = 0.55,
    range = 24,
})
s:add_light({
    pos = { 8.0, 5.6, 5.5 },
    color = "#ffb37c",
    intensity = 0.45,
    range = 24,
})

local floor = s:primitive("box", {
    size = { 96, 1.0, 96 },
    color = "#242e42",
    roughness = 0.84,
    metallic = 0.04,
}):pos(0, -0.5, 0):cast_shadows(false)
floor:body({
    shape = "box",
    size = { 96, 1.0, 96 },
    motion = "static",
    friction = 0.75,
    restitution = 0.42,
    group = GROUP_WORLD,
    mask = MASK_ALL,
})

-- Grid lines sit 1 mm above y = 0 to avoid floor z-fighting;
-- Z lines sit 0.2 mm higher to prevent flicker at line crossings.
local GRID_MIN_X = -18
local GRID_MAX_X = 18
local GRID_MIN_Z = -18
local GRID_MAX_Z = 8
local GRID_SPAN_X = GRID_MAX_X - GRID_MIN_X
local GRID_SPAN_Z = GRID_MAX_Z - GRID_MIN_Z
local GRID_CENTER_Z = (GRID_MIN_Z + GRID_MAX_Z) * 0.5

for gx = GRID_MIN_X, GRID_MAX_X do
    s:primitive("box", {
        size = { 0.02, 0.002, GRID_SPAN_Z },
        color = "#32405a",
        roughness = 0.85,
        metallic = 0.0,
    }):pos(gx, 0.001, GRID_CENTER_Z):cast_shadows(false)
end

for gz = GRID_MIN_Z, GRID_MAX_Z do
    s:primitive("box", {
        size = { GRID_SPAN_X, 0.002, 0.02 },
        color = "#32405a",
        roughness = 0.85,
        metallic = 0.0,
    }):pos(0, 0.0012, gz):cast_shadows(false)
end

local RAIL_HEIGHT = 0.16
local RAIL_WIDTH = 0.14
local RAIL_Z_SPAN = BACK_Z + FRONT_Z
local RAIL_Z_CENTER = (FRONT_Z - BACK_Z) * 0.5

local arena_back_rail = s:primitive("box", {
    size = { 1.0, RAIL_HEIGHT, RAIL_WIDTH },
    color = "#364561",
    roughness = 0.65,
    metallic = 0.12,
}):pos(0, RAIL_HEIGHT * 0.5, -(BACK_Z + RAIL_WIDTH * 0.5))

local arena_front_line = s:primitive("box", {
    size = { 1.0, 0.004, 0.06 },
    color = "#4b6085",
    roughness = 0.75,
    metallic = 0.05,
}):pos(0, 0.002, FRONT_Z):cast_shadows(false)

local arena_left_rail = s:primitive("box", {
    size = { RAIL_WIDTH, RAIL_HEIGHT, RAIL_Z_SPAN },
    color = "#364561",
    roughness = 0.65,
    metallic = 0.12,
}):pos(-(bound_x + RAIL_WIDTH * 0.5), RAIL_HEIGHT * 0.5, RAIL_Z_CENTER)

local arena_right_rail = s:primitive("box", {
    size = { RAIL_WIDTH, RAIL_HEIGHT, RAIL_Z_SPAN },
    color = "#364561",
    roughness = 0.65,
    metallic = 0.12,
}):pos(bound_x + RAIL_WIDTH * 0.5, RAIL_HEIGHT * 0.5, RAIL_Z_CENTER)

local function make_wall(size: Vec3, pos: Vec3): scene.NodeHandle
    local wall = s:primitive("box", { size = size })
        :pos(pos[1], pos[2], pos[3])
        :visible(false)
        :cast_shadows(false)
    wall:body({
        shape = "box",
        size = size,
        motion = "static",
        friction = 0.22,
        restitution = 0.82,
        group = GROUP_WORLD,
        mask = MASK_ALL,
    })
    return wall
end

local wall_left = make_wall({ WALL_THICKNESS, 24, 24 }, { -(bound_x + WALL_THICKNESS * 0.5), 10, 0 })
local wall_right = make_wall({ WALL_THICKNESS, 24, 24 }, { bound_x + WALL_THICKNESS * 0.5, 10, 0 })
local wall_top = make_wall({ 40, WALL_THICKNESS, 24 }, { 0, top_y + WALL_THICKNESS * 0.5, 0 })
make_wall({ 40, 24, WALL_THICKNESS }, { 0, 10, -(BACK_Z + WALL_THICKNESS * 0.5) })
make_wall({ 40, 24, WALL_THICKNESS }, { 0, 10, FRONT_Z + WALL_THICKNESS * 0.5 })

-- Aligns invisible side and ceiling colliders with the visible frustum at z = 0.
local function update_screen_walls(w: number, h: number)
    win_w = math.max(1, w)
    win_h = math.max(1, h)

    local right_ray = screen_ray(win_w * 0.985, win_h * 0.5)
    if math.abs(right_ray[3]) > 1e-4 then
        local t = -CAM_POS[3] / right_ray[3]
        if t > 0 then
            bound_x = math.clamp(math.abs(CAM_POS[1] + right_ray[1] * t), 4.0, 16.0)
        end
    end

    local top_ray = screen_ray(win_w * 0.5, win_h * 0.02)
    if math.abs(top_ray[3]) > 1e-4 then
        local t = -CAM_POS[3] / top_ray[3]
        if t > 0 then
            top_y = math.clamp(CAM_POS[2] + top_ray[2] * t, 4.5, 14.0)
        end
    end

    wall_left:pos(-(bound_x + WALL_THICKNESS * 0.5), 10, 0)
    wall_right:pos(bound_x + WALL_THICKNESS * 0.5, 10, 0)
    wall_top:pos(0, top_y + WALL_THICKNESS * 0.5, 0)

    local span_x = bound_x * 2.0 + RAIL_WIDTH * 2.0
    arena_back_rail:scale(span_x, 1, 1)
    arena_front_line:scale(bound_x * 2.0, 1, 1)
    arena_left_rail:pos(-(bound_x + RAIL_WIDTH * 0.5), RAIL_HEIGHT * 0.5, RAIL_Z_CENTER)
    arena_right_rail:pos(bound_x + RAIL_WIDTH * 0.5, RAIL_HEIGHT * 0.5, RAIL_Z_CENTER)
end

update_screen_walls(win_w, win_h)

local drop_marker = s:primitive("cylinder", {
    radius = 0.45,
    height = 0.012,
    segments = 24,
    color = "#7dd3fc",
    emissive = "#38bdf8",
    emissive_strength = 1.4,
    opacity = 0.65,
    transparent = true,
}):pos(0, 0.009, 0):cast_shadows(false):visible(false)

local fx_particles = s:particles({
    capacity = 256,
    blend = "additive",
    rate = 0,
    emitting = false,
    shape = "circle",
    gravity = { 0, -4.5, 0 },
    drag = 1.6,
    size_start = 0.14,
    size_end = 0.01,
    life_min = 0.35,
    life_max = 0.75,
    speed_min = 0.8,
    speed_max = 3.2,
})

local props_by_id: { [number]: Prop } = {}
local prop_order: { Prop } = {}
local prop_count = state.signal(0)
local gravity_idx = state.signal(1)
local hovered_btn = state.signal(nil :: string?)
local grab_active = state.signal(false)
local color_idx = 0

local grabbed: Prop? = nil
local grab_depth = 7.0
local grab_offset: Vec3 = { 0, 0, 0 }
local mouse_x = win_w * 0.5
local mouse_y = win_h * 0.5
local throw_vx, throw_vy, throw_vz = 0, 0, 0
local ui_handled_press = false

local function set_prop_highlight(prop: Prop?, active: boolean)
    if not prop then
        return
    end
    prop.node:material({
        color = prop.base_color,
        roughness = prop.roughness,
        metallic = prop.metallic,
        emissive = if active then prop.base_color else "#000000",
        emissive_strength = if active then 0.35 else 0.0,
    })
end

local function remove_prop(prop: Prop)
    if grabbed == prop then
        grabbed = nil
        grab_active:set(false)
        drop_marker:visible(false)
    end
    props_by_id[prop.id] = nil
    for i = 1, #prop_order do
        if prop_order[i] == prop then
            table.remove(prop_order, i)
            break
        end
    end
    prop.node:destroy()
    prop_count:set(#prop_order)
end

local function enforce_prop_cap()
    while #prop_order >= MAX_PROPS do
        remove_prop(prop_order[1])
    end
end

local function next_color(palette: { string }): string
    color_idx += 1
    return palette[((color_idx - 1) % #palette) + 1]
end

local function spawn_box(pos: Vec3, size: Vec3, col: string?, rot_deg: Vec3?): Prop
    enforce_prop_cap()
    local c = col or next_color(CUBE_COLORS)
    local node = s:primitive("box", {
        size = size,
        color = c,
        roughness = 0.42,
        metallic = 0.08,
    }):pos(pos[1], pos[2], pos[3])
    if rot_deg then
        node:rot(math.rad(rot_deg[1]), math.rad(rot_deg[2]), math.rad(rot_deg[3]))
    end
    local vol = size[1] * size[2] * size[3]
    node:body({
        shape = "box",
        size = size,
        motion = "dynamic",
        mass = math.max(0.4, vol * 1.4),
        friction = 0.85,
        restitution = 0.16,
        linear_damping = 0.18,
        angular_damping = 0.32,
        group = GROUP_PROP,
        mask = MASK_ALL,
    })
    local id = node:id()
    local prop: Prop = {
        node = node,
        id = id,
        kind = "box",
        half_y = size[2] * 0.5,
        radius = math.max(size[1], size[2], size[3]) * 0.5,
        base_color = c,
        roughness = 0.42,
        metallic = 0.08,
    }
    props_by_id[id] = prop
    table.insert(prop_order, prop)
    prop_count:set(#prop_order)
    return prop
end

local function spawn_sphere(pos: Vec3, radius: number, col: string?, metallic: number?): Prop
    enforce_prop_cap()
    local c = col or next_color(SPHERE_COLORS)
    local met = metallic or 0.18
    local node = s:primitive("sphere", {
        radius = radius,
        segments = 28,
        color = c,
        roughness = 0.28,
        metallic = met,
    }):pos(pos[1], pos[2], pos[3])
    node:body({
        shape = "sphere",
        radius = radius,
        motion = "dynamic",
        mass = math.max(0.35, radius * radius * radius * 5.0),
        friction = 0.32,
        restitution = 0.78,
        linear_damping = 0.06,
        angular_damping = 0.10,
        group = GROUP_PROP,
        mask = MASK_ALL,
    })
    local id = node:id()
    local prop: Prop = {
        node = node,
        id = id,
        kind = "sphere",
        half_y = radius,
        radius = radius,
        base_color = c,
        roughness = 0.28,
        metallic = met,
    }
    props_by_id[id] = prop
    table.insert(prop_order, prop)
    prop_count:set(#prop_order)
    return prop
end

local function burst_fx(pos: Vec3, col: string, count: number, up_vel: number)
    s:burst_particles(fx_particles, count, {
        origin = pos,
        color_start = col,
        color_end = col .. "00",
        speed_min = up_vel * 0.35,
        speed_max = up_vel,
    })
end

local function spawn_cylinder(pos: Vec3, radius: number, height: number, col: string?, rot_deg: Vec3?): Prop
    enforce_prop_cap()
    local c = col or next_color(CYLINDER_COLORS)
    local node = s:primitive("cylinder", {
        radius = radius,
        height = height,
        segments = 24,
        color = c,
        roughness = 0.34,
        metallic = 0.24,
    }):pos(pos[1], pos[2], pos[3])
    if rot_deg then
        node:rot(math.rad(rot_deg[1]), math.rad(rot_deg[2]), math.rad(rot_deg[3]))
    end
    local vol = math.pi * radius * radius * height
    node:body({
        shape = "cylinder",
        radius = radius,
        height = height,
        motion = "dynamic",
        mass = math.max(0.45, vol * 1.6),
        friction = 0.68,
        restitution = 0.24,
        linear_damping = 0.14,
        angular_damping = 0.24,
        group = GROUP_PROP,
        mask = MASK_ALL,
    })
    local id = node:id()
    local prop: Prop = {
        node = node,
        id = id,
        kind = "cylinder",
        half_y = height * 0.5,
        radius = math.max(radius, height * 0.5),
        base_color = c,
        roughness = 0.34,
        metallic = 0.24,
    }
    props_by_id[id] = prop
    table.insert(prop_order, prop)
    prop_count:set(#prop_order)
    return prop
end

local function clear_props()
    grabbed = nil
    grab_active:set(false)
    drop_marker:visible(false)
    for i = #prop_order, 1, -1 do
        prop_order[i].node:destroy()
    end
    table.clear(prop_order)
    table.clear(props_by_id)
    prop_count:set(0)
end

local function place_box(x: number, base_y: number, z: number, size: Vec3, col: string, rot_deg: Vec3?): Prop
    return spawn_box({ x, base_y + size[2] * 0.5, z }, size, col, rot_deg)
end

local function place_sphere(x: number, base_y: number, z: number, radius: number, col: string, metallic: number): Prop
    return spawn_sphere({ x, base_y + radius, z }, radius, col, metallic)
end

local function place_cylinder(x: number, base_y: number, z: number, radius: number, height: number, col: string): Prop
    return spawn_cylinder({ x, base_y + height * 0.5, z }, radius, height, col)
end

local function set_gravity_mode(idx: number)
    local mode = GRAVITY_MODES[idx]
    gravity_idx:set(idx)
    s:physics({ gravity = { 0, mode.gravity, 0 } })
    if mode.gravity == 0 then
        -- Wake resting bodies so Zero-G drift starts immediately.
        for i = 1, #prop_order do
            prop_order[i].node:apply_impulse(
                (math.random() - 0.5) * 0.6,
                0.35 + math.random() * 0.45,
                (math.random() - 0.5) * 0.4
            )
        end
        burst_fx({ 0, 1.0, 0 }, mode.accent, 28, 2.4)
    end
end

local function cycle_gravity()
    local next_idx = (gravity_idx:peek() % #GRAVITY_MODES) + 1
    set_gravity_mode(next_idx)
end

local function reset_scene(with_fx: boolean?)
    clear_props()
    color_idx = 0
    if gravity_idx:peek() ~= 1 then
        set_gravity_mode(1)
    end

    local bx = -2.2
    local cube = { 0.68, 0.68, 0.68 }
    local top_cube = { 0.64, 0.64, 0.64 }
    place_box(bx - 0.78, 0, -0.2, cube, "#e06c75")
    place_box(bx, 0, -0.2, cube, "#e5c07b")
    place_box(bx + 0.78, 0, -0.2, cube, "#61afef")
    place_box(bx - 0.39, 0.68, -0.2, cube, "#98c379")
    place_box(bx + 0.39, 0.68, -0.2, cube, "#c678dd")
    place_box(bx, 1.36, -0.2, top_cube, "#56b6c2")

    local plank = { 1.85, 0.34, 0.68 }
    place_box(1.8, 0, -0.35, cube, "#d19a66")
    place_box(2.9, 0, -0.35, cube, "#61afef")
    place_box(2.35, 0.68, -0.35, plank, "#e5c07b")
    place_box(2.35, 1.02, -0.35, top_cube, "#e06c75")

    local small = { 0.54, 0.54, 0.54 }
    place_box(-0.35, 0, 0.85, small, "#98c379", { 0, 22, 0 })
    place_box(0.55, 0, 0.72, small, "#c678dd", { 0, -15, 0 })

    place_cylinder(-4.15, 0, -0.35, 0.28, 0.86, "#2dd4bf")
    place_cylinder(4.15, 0, -0.35, 0.30, 0.74, "#fb923c")

    place_sphere(-1.0, 0, 1.1, 0.36, "#ff7b54", 0.15)
    place_sphere(0.15, 0, -0.6, 0.40, "#38bdf8", 0.22)
    place_sphere(1.3, 0, 1.05, 0.32, "#facc15", 0.28)
    place_sphere(-3.5, 0, 0.6, 0.38, "#c084fc", 0.18)
    place_sphere(3.6, 0, 0.85, 0.30, "#34d399", 0.22)

    if with_fx then
        burst_fx({ 0, 0.8, 0 }, "#7dd3fc", 32, 3.2)
    end
end

local function spawn_at_top(kind: PropKind)
    local x = (math.random() - 0.5) * math.min(6.4, bound_x * 1.2)
    local z = (math.random() - 0.5) * 2.4
    local y = math.min(top_y - 0.6, 3.8)
    local prop: Prop
    if kind == "box" then
        local sz = 0.50 + math.random() * 0.28
        prop = spawn_box({ x, y, z }, { sz, sz, sz }, nil, { 0, math.random() * 60, 0 })
    elseif kind == "cylinder" then
        local r = 0.24 + math.random() * 0.12
        local h = 0.58 + math.random() * 0.34
        prop = spawn_cylinder(
            { x, y, z },
            r,
            h,
            nil,
            { (math.random() - 0.5) * 24, math.random() * 60, (math.random() - 0.5) * 24 }
        )
    else
        local r = 0.28 + math.random() * 0.16
        prop = spawn_sphere({ x, y, z }, r, nil, 0.22)
        prop.node:apply_impulse((math.random() - 0.5) * 3.5, 0, (math.random() - 0.5) * 2.5)
    end
    burst_fx({ x, y, z }, prop.base_color, 18, 2.6)
end

local function pop_all_props()
    for i = 1, #prop_order do
        local p = prop_order[i]
        p.node:apply_impulse(
            (math.random() - 0.5) * 6.0,
            5.5 + math.random() * 4.0,
            (math.random() - 0.5) * 4.0
        )
    end
    burst_fx({ 0, 0.6, 0 }, "#c678dd", 42, 4.8)
end

local function release_grab()
    local prop = grabbed
    if not prop then
        return
    end
    grabbed = nil
    grab_active:set(false)
    drop_marker:visible(false)
    set_prop_highlight(prop, false)

    local speed = math.sqrt(throw_vx * throw_vx + throw_vy * throw_vy + throw_vz * throw_vz)
    local max_throw = 22.0
    if speed > max_throw then
        local scale = max_throw / speed
        throw_vx *= scale
        throw_vy *= scale
        throw_vz *= scale
    end
    prop.node:velocity(throw_vx, throw_vy, throw_vz)
end

local function update_grab(dt: number)
    local prop = grabbed
    if not prop then
        return
    end
    local px, py, pz = prop.node:get_pos()

    local dir = screen_ray(mouse_x, mouse_y)
    local denom = vec_dot(dir, cam_fwd)
    if denom <= 0.05 then
        return
    end
    local t = grab_depth / denom
    local pad = prop.radius + 0.04
    local tx = math.clamp(CAM_POS[1] + dir[1] * t + grab_offset[1], -(bound_x - pad), bound_x - pad)
    local ty = math.clamp(CAM_POS[2] + dir[2] * t + grab_offset[2], prop.half_y + 0.02, top_y - pad)
    local tz = math.clamp(CAM_POS[3] + dir[3] * t + grab_offset[3], -(BACK_Z - pad), FRONT_Z - pad)

    local gain = 16.0
    local vx = (tx - px) * gain
    local vy = (ty - py) * gain
    local vz = (tz - pz) * gain

    local speed = math.sqrt(vx * vx + vy * vy + vz * vz)
    local max_speed = 26.0
    if speed > max_speed then
        local k = max_speed / speed
        vx *= k
        vy *= k
        vz *= k
    end

    prop.node:velocity(vx, vy, vz)

    local blend = math.min(1.0, dt * 18.0)
    throw_vx += (vx - throw_vx) * blend
    throw_vy += (vy - throw_vy) * blend
    throw_vz += (vz - throw_vz) * blend

    local down_hit = s:raycast({ px, py - prop.half_y - 0.005, pz }, { 0, -1, 0 }, 30, MASK_ALL)
    if down_hit and down_hit.node and (down_hit.node :: scene.NodeHandle):id() == prop.id then
        local pt = down_hit.point :: Vec3
        down_hit = s:raycast({ px, pt[2] - 0.01, pz }, { 0, -1, 0 }, 30, MASK_ALL)
    end
    if down_hit then
        local pt = down_hit.point :: Vec3
        local r = math.max(0.28, prop.radius * 0.85)
        drop_marker:pos(px, pt[2] + 0.009, pz):scale(r / 0.45, 1, r / 0.45):visible(true)
    else
        drop_marker:visible(false)
    end
end

reset_scene()

local function keycap(label: string): ui.Node
    return ui.box({
        padding_x = 5,
        height = 18,
        radius = 4,
        align = "center",
        justify = "center",
        background = "#0d121d",
        border_width = 1,
        border_color = "#2b3750",
    }, {
        ui.text(label, { font_size = 10, color = "#8b9bb8" }),
    })
end

local function hud_button(key: string, label: string, shortcut: string, accent: string, on_tap: () -> ()): ui.Node
    local is_hovered = hovered_btn:get() == key
    return ui.box({
        key = key,
        padding_x = 10,
        height = 30,
        radius = 8,
        align = "center",
        justify = "center",
        background = if is_hovered then "#20293d" else "#151c2b",
        border_width = 1,
        border_color = if is_hovered then accent else "#27324a",
        cursor = "pointer",
        on_hover = function(entered)
            if entered then
                hovered_btn:set(key)
            elseif hovered_btn:peek() == key then
                hovered_btn:set(nil)
            end
        end,
        on_press = function(_x, _y, btn)
            if btn == BTN_LEFT then
                ui_handled_press = true
            end
        end,
        on_click = function()
            on_tap()
        end,
    }, {
        ui.row({ gap = 7, align = "center" }, {
            ui.box({
                width = 7,
                height = 7,
                radius = 4,
                background = accent,
            }),
            ui.text(label, { font_size = 12, color = "#e6edf7" }),
            keycap(shortcut),
        }),
    })
end

local function hud_divider(): ui.Node
    return ui.box({
        width = 1,
        height = 16,
        background = "#27324a",
    })
end

local win = ui.window({
    kind = "toplevel",
    title = "Hati Physics Sandbox",
    app_id = "hati-physics-sandbox",
    width = win_w,
    height = win_h,
    min_width = 640,
    min_height = 420,
    keyboard = "on_demand",
    scene = s,
}, function()
    local count = prop_count:get()
    local grav = GRAVITY_MODES[gravity_idx:get()]
    local grabbing = grab_active:get()

    return ui.column({
        width = "100%",
        height = "100%",
        padding = 16,
        justify = "space_between",
        focusable = true,
        cursor = if grabbing then "grabbing" else "default",
        on_press = function(x, y, button)
            mouse_x = x
            mouse_y = y
            if ui_handled_press then
                ui_handled_press = false
                return
            end
            if button ~= BTN_LEFT then
                return
            end
            local dir = screen_ray(x, y)
            local hit = s:raycast(CAM_POS, dir, 80, GROUP_PROP)
            if not hit or not hit.node then
                return
            end
            local hit_node = hit.node :: scene.NodeHandle
            local prop = props_by_id[hit_node:id()]
            if not prop then
                return
            end
            local px, py, pz = prop.node:get_pos()
            local pt = hit.point :: Vec3

            grabbed = prop
            grab_active:set(true)
            grab_depth = math.clamp(vec_dot(vec_sub(pt, CAM_POS), cam_fwd), MIN_GRAB_DEPTH, MAX_GRAB_DEPTH)
            grab_offset = { px - pt[1], py - pt[2], pz - pt[3] }
            throw_vx, throw_vy, throw_vz = 0, 0, 0
            set_prop_highlight(prop, true)
        end,
        on_drag = function(x, y, _dx, _dy)
            mouse_x = x
            mouse_y = y
        end,
        on_release = function(_x, _y, button)
            if button == BTN_LEFT and grabbed then
                release_grab()
            end
        end,
        on_hover = function(entered)
            if not entered and grabbed then
                release_grab()
            end
        end,
        on_scroll = function(_dx, dy)
            if grabbed then
                grab_depth = math.clamp(grab_depth + dy * 0.55, MIN_GRAB_DEPTH, MAX_GRAB_DEPTH)
            end
        end,
        on_key = function(name, _text, _mods)
            local key = string.lower(name)
            if key == "c" then
                spawn_at_top("box")
            elseif key == "s" then
                spawn_at_top("sphere")
            elseif key == "y" then
                spawn_at_top("cylinder")
            elseif key == "g" then
                cycle_gravity()
            elseif key == "r" then
                reset_scene(true)
            elseif key == "space" then
                pop_all_props()
            end
        end,
    }, {
        ui.row({
            width = "100%",
            justify = "space_between",
            align = "center",
        }, {
            ui.row({
                padding_x = 8,
                padding_y = 6,
                gap = 6,
                align = "center",
                radius = 12,
                background = "#0f1522d9",
                border_width = 1,
                border_color = "#26324a",
                shadow = { offset_y = 6, blur = 18, color = "#0000004d" },
            }, {
                hud_button("btn-cube", "Cube", "C", "#61afef", function()
                    spawn_at_top("box")
                end),
                hud_button("btn-sphere", "Sphere", "S", "#facc15", function()
                    spawn_at_top("sphere")
                end),
                hud_button("btn-cylinder", "Cylinder", "Y", "#2dd4bf", function()
                    spawn_at_top("cylinder")
                end),
                hud_divider(),
                hud_button("btn-gravity", grav.label, "G", grav.accent, cycle_gravity),
                hud_button("btn-pop", "Pop", "Space", "#c678dd", pop_all_props),
                hud_button("btn-reset", "Reset", "R", "#e06c75", function()
                    reset_scene(true)
                end),
            }),

            ui.row({
                padding_x = 12,
                padding_y = 7,
                gap = 12,
                align = "center",
                radius = 12,
                background = "#0f1522d9",
                border_width = 1,
                border_color = "#26324a",
                shadow = { offset_y = 6, blur = 18, color = "#0000004d" },
            }, {
                ui.row({ gap = 5, align = "center" }, {
                    ui.text("OBJ", { font_size = 10, color = "#64748b" }),
                    ui.text(string.format("%d/%d", count, MAX_PROPS), { font_size = 12, color = "#cbd5e1" }),
                }),
            }),
        }),

        ui.row({
            width = "100%",
            justify = "end",
        }, {
            ui.row({
                padding_x = 10,
                padding_y = 6,
                gap = 8,
                align = "center",
                radius = 10,
                background = "#0f1522b8",
                border_width = 1,
                border_color = "#232e45",
            }, {
                keycap("LMB"),
                ui.text("Grab & throw", { font_size = 11, color = "#94a3b8" }),
                hud_divider(),
                keycap("Scroll"),
                ui.text("Depth", { font_size = 11, color = "#94a3b8" }),
            }),
        }),
    })
end)

local last_now = time.now()
time.every(16, function()
    local now = time.now()
    local dt = math.clamp((now - last_now) * 0.001, 0.001, 0.05)
    last_now = now

    local w, h = win:size()
    if w > 0 and h > 0 and (w ~= win_w or h ~= win_h) then
        update_screen_walls(w, h)
    end
    if grabbed then
        update_grab(dt)
    end
end)

return win

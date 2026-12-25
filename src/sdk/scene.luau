--!strict

local _, req = ...
local native = req("@hati/_scene")
local color = require("@hati/ui/color")

local scene_mod = {}

local Node = {}
Node.__index = Node
local Light = {}
Light.__index = Light
local Shader = {}
Shader.__index = Shader
local PostShader = {}
PostShader.__index = PostShader
local Particles = {}
Particles.__index = Particles
local Scene = {}
Scene.__index = Scene

type Handle = { _id: number, _scene: Scene }
export type Node = setmetatable<Handle, typeof(Node)>
export type Light = setmetatable<Handle, typeof(Light)>
export type Shader = setmetatable<Handle, typeof(Shader)>
export type PostShader = setmetatable<Handle, typeof(PostShader)>
export type Particles = setmetatable<Handle, typeof(Particles)>
export type Scene = setmetatable<{ _id: number, _nodes: { [number]: Node } }, typeof(Scene)>

export type Color = { number } | string
export type Vec3 = { number }

export type OrbitOptions = {
    target: Vec3?,
    distance: number?,
    yaw: number?,
    pitch: number?,
}

export type CameraOptions = {
    pos: Vec3?,
    target: Vec3?,
    up: Vec3?,
    orbit: OrbitOptions?,
    fov: number?,
    ortho: number?,
    near: number?,
    far: number?,
}

export type CameraPlayOptions = {
    loop: boolean?,
    speed: number?,
}

export type SunOptions = {
    dir: Vec3?,
    color: Color?,
    intensity: number?,
    ambient: Color?,
}

export type SkyOptions = {
    enabled: boolean?,
    zenith: Color?,
    horizon: Color?,
    ground: Color?,
    sun_disk: number?,
    ibl: number?,
}

export type FogOptions = {
    enabled: boolean?,
    color: Color?,
    near: number?,
    far: number?,
    density: number?,
    mode: ("linear" | "exp")?,
}

export type PostOptions = {
    tone: ("agx" | "aces" | "none")?,
    bloom: number?,
    bloom_threshold: number?,
    exposure: number?,
    tint: Color?,
    saturation: number?,
    contrast: number?,
    vignette: number?,
    vignette_softness: number?,
    dof: number?,
    dof_focus: number?,
    dof_range: number?,
    ssao: number?,
    ssao_radius: number?,
    chromatic: number?,
    glitch: number?,
    grain: number?,
    shader: (PostShader | boolean)?,
    params: { number }?,
}

export type PhysicsOptions = {
    enabled: boolean?,
    gravity: Vec3?,
}

export type BodyOptions = {
    shape: ("box" | "sphere" | "capsule" | "cylinder")?,
    size: (number | Vec3)?,
    half_extents: Vec3?,
    radius: number?,
    height: number?,
    axis: ("x" | "y" | "z")?,
    motion: ("dynamic" | "static" | "kinematic")?,
    mass: number?,
    friction: number?,
    restitution: number?,
    linear_damping: number?,
    angular_damping: number?,
    lock_tilt: boolean?,
    group: number?,
    mask: number?,
}

export type RaycastHit = {
    node: Node?,
    point: Vec3,
    normal: Vec3,
    distance: number,
}

export type SceneOptions = {
    background: (Color | "transparent")?,
    camera: CameraOptions?,
    sun: (boolean | SunOptions)?,
    sky: (boolean | SkyOptions)?,
    env: string?,
    fog: (boolean | FogOptions)?,
    post: PostOptions?,
    shadows: boolean?,
    msaa: number?,
    fps_limit: (number | boolean)?,
    physics: (boolean | PhysicsOptions)?,
}

export type MaterialOptions = {
    color: Color?,
    opacity: number?,
    emissive: Color?,
    emissive_strength: number?,
    roughness: number?,
    metallic: number?,
    unlit: boolean?,
    transparent: boolean?,
    double_sided: boolean?,
    cast_shadow: boolean?,
    receive_shadow: boolean?,
    params: { number }?,
}

export type TransformOptions = {
    pos: Vec3?,
    rot: Vec3?,
    scale: (number | Vec3)?,
    visible: boolean?,
    parent: Node?,
}

export type NodeOptions = TransformOptions & MaterialOptions & {
    physics: boolean?,
}

export type PrimitiveOptions = NodeOptions & {
    size: (number | { number })?,
    radius: number?,
    height: number?,
    segments: number?,
    texture: string?,
}

export type MeshOptions = NodeOptions & {
    positions: { number },
    normals: { number }?,
    uvs: { number }?,
    indices: { number }?,
    texture: string?,
}

export type ShaderOptions = {
    cull: ("back" | "front" | "none")?,
    blend: ("none" | "alpha" | "premul")?,
    depth_write: boolean?,
}

export type ParticleShape = "circle" | "star" | "petal" | "ring" | "smoke"

export type ParticleEmitterOptions = {
    pos: Vec3?,
    spread: (number | Vec3)?,
    vel_min: Vec3?,
    vel_max: Vec3?,
    gravity: Vec3?,
    drag: number?,
    size_start: number?,
    size_end: number?,
    color_start: Color?,
    color_end: Color?,
    life_min: number?,
    life_max: number?,
    shape: ParticleShape?,
    rot_min: number?,
    rot_max: number?,
    spin_min: number?,
    spin_max: number?,
}

export type ParticleOptions = ParticleEmitterOptions & {
    capacity: number?,
    seed: number?,
    additive: boolean?,
    visible: boolean?,
    rate: number?,
}

export type Bounds = {
    min: Vec3,
    max: Vec3,
}

export type PlayOptions = {
    loop: boolean?,
    speed: number?,
    fade: number?,
}

export type LightOptions = {
    kind: ("point" | "spot")?,
    pos: Vec3?,
    color: Color?,
    intensity: number?,
    range: number?,
    dir: Vec3?,
    inner: number?,
    outer: number?,
    visible: boolean?,
}

export type TintOptions = {
    color: Color?,
    opacity: number?,
    emissive: Color?,
    emissive_strength: number?,
}

export type MusicOptions = {
    loop: boolean?,
    volume: number?,
}

type NodeCallback = (Node?, string?) -> ()

local function parse_color(value: Color?, with_alpha: boolean): { number }?
    if value == nil then
        return nil
    end
    local c = color.parse(value, nil)
    if not c then
        return nil
    end
    if with_alpha then
        return { c[1], c[2], c[3], c[4] }
    end
    return { c[1], c[2], c[3] }
end

local function map_opts(opts: any, rgb_fields: { string }?, rgba_fields: { string }?): { [string]: any }
    local src: { [string]: any } = opts
    local out: { [string]: any }? = nil
    local function set_field(k: string, v: any)
        if out == nil then
            out = table.clone(src)
        end
        (out :: { [string]: any })[k] = v
    end
    if rgb_fields then
        for _, k in ipairs(rgb_fields) do
            if src[k] ~= nil then
                set_field(k, parse_color(src[k], false))
            end
        end
    end
    if rgba_fields then
        for _, k in ipairs(rgba_fields) do
            if src[k] ~= nil then
                set_field(k, parse_color(src[k], true))
            end
        end
    end
    return out or src
end

local function map_material_opts(opts: any): { [string]: any }
    local out = map_opts(opts, { "emissive" }, { "color" })
    if type(opts.parent) == "table" and opts.parent._id ~= nil then
        if out == opts then
            out = table.clone(opts)
        end
        out.parent = opts.parent._id
    end
    return out
end

local function map_particle_opts(opts: ParticleEmitterOptions): { [string]: any }
    return map_opts(opts, nil, { "color_start", "color_end" })
end

local function map_light_opts(opts: LightOptions): { [string]: any }
    return map_opts(opts, { "color" })
end

local function register_node(scene: Scene, id: number): Node
    local node: Node = setmetatable({ _id = id, _scene = scene }, Node)
    scene._nodes[id] = node
    return node
end

local function node_result(scene: Scene, id: number?, err: string?): (Node?, string?)
    if not id then
        return nil, err
    end
    return register_node(scene, id), nil
end

local function handle_result<T>(scene: Scene, mt: T, id: number?, err: string?): (setmetatable<Handle, T>?, string?)
    if not id then
        return nil, err
    end
    return setmetatable({ _id = id, _scene = scene }, mt :: any) :: any, nil
end

function Node.set(self: Node, opts: NodeOptions): Node
    if type(opts) ~= "table" then
        return self
    end
    native.node_set(self._scene._id, self._id, map_material_opts(opts))
    return self
end

function Node.pos(self: Node, x: number, y: number, z: number): Node
    native.node_pos(self._scene._id, self._id, x, y, z)
    return self
end

function Node.rot(self: Node, pitch: number, yaw: number, roll: number): Node
    native.node_rot(self._scene._id, self._id, pitch, yaw, roll)
    return self
end

function Node.scale(self: Node, sx: number, sy: number?, sz: number?): Node
    native.node_scale(self._scene._id, self._id, sx, sy, sz)
    return self
end

function Node.visible(self: Node, v: boolean): Node
    native.node_visible(self._scene._id, self._id, v)
    return self
end

function Node.look_at(self: Node, x: number, y: number, z: number): Node
    native.node_look_at(self._scene._id, self._id, x, y, z)
    return self
end

function Node.get_pos(self: Node): (number?, number?, number?)
    return native.node_get_pos(self._scene._id, self._id)
end

function Node.get_rot(self: Node): (number?, number?, number?)
    return native.node_get_rot(self._scene._id, self._id)
end

function Node.get_scale(self: Node): (number?, number?, number?)
    return native.node_get_scale(self._scene._id, self._id)
end

function Node.bounds(self: Node): Bounds?
    return native.node_bounds(self._scene._id, self._id)
end

function Node.morphs(self: Node): { string }
    return native.node_morphs(self._scene._id, self._id) or {}
end

function Node.materials(self: Node): { string }
    return native.node_materials(self._scene._id, self._id) or {}
end

function Node.material(self: Node, opts: MaterialOptions, index: number?): Node
    if type(opts) ~= "table" then
        return self
    end
    local mapped = map_material_opts(opts)
    if type(index) == "number" then
        native.node_material(self._scene._id, self._id, index, mapped)
    else
        native.node_material(self._scene._id, self._id, mapped)
    end
    return self
end

function Node.shader(self: Node, sh: Shader?, mat_index: number?): Node
    local sid: number? = if type(sh) == "table" then sh._id else nil
    assert(native.node_shader(self._scene._id, self._id, sid, mat_index))
    return self
end

function Node.parent(self: Node, parent_node: Node?): Node
    local pid: number | boolean = if type(parent_node) == "table" and parent_node._id ~= nil
        then parent_node._id
        else false
    native.node_set(self._scene._id, self._id, { parent = pid })
    return self
end

function Node.play(self: Node, clip_or_path: (string | number)?, opts: PlayOptions?): (boolean, string?)
    local ok, err = native.node_play(self._scene._id, self._id, clip_or_path, opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function Node.stop(self: Node): Node
    native.node_stop(self._scene._id, self._id)
    return self
end

function Node.clips(self: Node): { string }
    return native.node_clips(self._scene._id, self._id) or {}
end

function Node.morph(self: Node, name: string, weight: number): boolean
    return native.node_morph(self._scene._id, self._id, name, weight) == true
end

function Node.tint(self: Node, opts_or_color: Color | TintOptions): Node
    if type(opts_or_color) == "string" then
        local rgba = parse_color(opts_or_color, true)
        if rgba then
            native.node_tint(self._scene._id, self._id, { color = rgba })
        end
    elseif type(opts_or_color) == "table" then
        local first = (opts_or_color :: any)[1]
        if first == nil then
            native.node_tint(self._scene._id, self._id, map_material_opts(opts_or_color))
        else
            local rgba = parse_color(opts_or_color :: { number }, true)
            if rgba then
                native.node_tint(self._scene._id, self._id, { color = rgba })
            end
        end
    end
    return self
end

function Node.clone(self: Node, opts: NodeOptions?): (Node?, string?)
    local mapped = if type(opts) == "table" then map_material_opts(opts) else nil
    return node_result(self._scene, native.node_clone(self._scene._id, self._id, mapped))
end

function Node.body(self: Node, opts: (BodyOptions | boolean)?): Node
    native.node_body(self._scene._id, self._id, opts)
    return self
end

function Node.impulse(self: Node, x: number, y: number, z: number): Node
    native.node_impulse(self._scene._id, self._id, x, y, z)
    return self
end

function Node.velocity(self: Node, x: number, y: number, z: number): Node
    native.node_velocity(self._scene._id, self._id, x, y, z)
    return self
end

function Node.get_velocity(self: Node): (number?, number?, number?)
    return native.node_get_velocity(self._scene._id, self._id)
end

function Node.remove(self: Node): boolean
    self._scene._nodes[self._id] = nil
    return native.node_remove(self._scene._id, self._id) == true
end

function Light.set(self: Light, opts: LightOptions): Light
    if type(opts) == "table" then
        native.light_set(self._scene._id, self._id, map_light_opts(opts))
    end
    return self
end

function Light.pos(self: Light, x: number, y: number, z: number): Light
    native.light_set(self._scene._id, self._id, { pos = { x, y, z } })
    return self
end

function Light.color(self: Light, col: Color): Light
    local rgb = parse_color(col, false)
    if rgb then
        native.light_set(self._scene._id, self._id, { color = rgb })
    end
    return self
end

function Light.intensity(self: Light, v: number): Light
    native.light_set(self._scene._id, self._id, { intensity = v })
    return self
end

function Light.range(self: Light, v: number): Light
    native.light_set(self._scene._id, self._id, { range = v })
    return self
end

function Light.visible(self: Light, v: boolean): Light
    native.light_set(self._scene._id, self._id, { visible = v })
    return self
end

function Light.remove(self: Light): boolean
    return native.light_remove(self._scene._id, self._id) == true
end

function Particles.burst(self: Particles, count: number, opts: ParticleEmitterOptions?): Particles
    local mapped = if type(opts) == "table" then map_particle_opts(opts) else nil
    native.particles_burst(self._scene._id, self._id, count, mapped)
    return self
end

function Particles.set(self: Particles, opts: ParticleOptions): Particles
    if type(opts) == "table" then
        native.particles_set(self._scene._id, self._id, map_particle_opts(opts))
    end
    return self
end

function Particles.pos(self: Particles, x: number, y: number, z: number): Particles
    native.particles_set(self._scene._id, self._id, { pos = { x, y, z } })
    return self
end

function Particles.rate(self: Particles, v: number): Particles
    native.particles_set(self._scene._id, self._id, { rate = v })
    return self
end

function Particles.visible(self: Particles, v: boolean): Particles
    native.particles_set(self._scene._id, self._id, { visible = v })
    return self
end

function Particles.clear(self: Particles): Particles
    native.particles_clear(self._scene._id, self._id)
    return self
end

function Particles.count(self: Particles): number
    return native.particles_count(self._scene._id, self._id) or 0
end

function Particles.remove(self: Particles): boolean
    return native.particles_remove(self._scene._id, self._id) == true
end

function Shader.remove(self: Shader): boolean
    return native.unregister_shader(self._scene._id, self._id) == true
end

function PostShader.remove(self: PostShader): boolean
    return native.unregister_post_shader(self._scene._id, self._id) == true
end

function Scene.background(self: Scene, col: (Color | "transparent")?): Scene
    if col == nil or col == "transparent" then
        native.set_bg(self._id, 0, 0, 0, 0)
        return self
    end
    local rgba = color.parse(col, { 0, 0, 0, 255 })
    native.set_bg(self._id, rgba[1], rgba[2], rgba[3], rgba[4])
    return self
end

function Scene.camera(self: Scene, opts: CameraOptions): Scene
    if type(opts) == "table" then
        if opts.pos ~= nil or opts.target ~= nil or opts.orbit ~= nil then
            native.set_camera_vmd(self._id, nil)
        end
        native.set_camera(self._id, opts)
    end
    return self
end

function Scene.camera_play(self: Scene, vmd: string?, opts: CameraPlayOptions?): (boolean, string?)
    local ok, err = native.set_camera_vmd(self._id, vmd, opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function Scene.music(self: Scene, path: string?, opts: MusicOptions?): (boolean, string?)
    local ok, err = native.set_music(self._id, path, opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function Scene.fps(self: Scene): number
    return native.fps(self._id) or 0
end

function Scene.pause(self: Scene, paused: boolean): Scene
    native.set_paused(self._id, paused)
    return self
end

function Scene.fps_limit(self: Scene, fps: (number | boolean)?): Scene
    native.set_fps_limit(self._id, fps)
    return self
end

function Scene.sun(self: Scene, opts: boolean | SunOptions): Scene
    if opts == false then
        native.set_sun(self._id, { intensity = 0, color = { 0, 0, 0 }, ambient = { 0, 0, 0 } })
        return self
    end
    if opts == true then
        native.set_sun(self._id, { intensity = 1, color = { 255, 255, 255 }, ambient = { 51, 51, 51 } })
        return self
    end
    if type(opts) ~= "table" then
        return self
    end
    native.set_sun(self._id, map_opts(opts, { "color", "ambient" }))
    return self
end

function Scene.sky(self: Scene, opts: boolean | SkyOptions): Scene
    if type(opts) == "boolean" then
        native.set_sky(self._id, opts)
        return self
    end
    if type(opts) ~= "table" then
        return self
    end
    native.set_sky(self._id, map_opts(opts, { "zenith", "horizon", "ground" }))
    return self
end

function Scene.env(self: Scene, path: string?): Scene
    native.set_env(self._id, path)
    return self
end

function Scene.fog(self: Scene, opts: boolean | FogOptions): Scene
    if type(opts) == "boolean" then
        native.set_fog(self._id, opts)
        return self
    end
    if type(opts) ~= "table" then
        return self
    end
    local out = map_opts(opts, { "color" })
    native.set_fog(self._id, out)
    return self
end

function Scene.post(self: Scene, opts: PostOptions): Scene
    if type(opts) ~= "table" then
        return self
    end
    local out = map_opts(opts, { "tint" })
    if type(opts.shader) == "table" then
        if out == opts then
            out = table.clone(opts :: any)
        end
        out.shader = opts.shader._id
    end
    assert(native.set_post(self._id, out))
    return self
end

function Scene.shadows(self: Scene, enabled: boolean): Scene
    native.set_shadows(self._id, enabled)
    return self
end

function Scene.msaa(self: Scene, samples: number): Scene
    native.set_msaa(self._id, samples)
    return self
end

function Scene.model(self: Scene, path: string, opts: NodeOptions?): (Node?, string?)
    local mapped = if type(opts) == "table" then map_material_opts(opts) else nil
    return node_result(self, native.add_model(self._id, path, mapped))
end

function Scene.model_async(self: Scene, path: string, cb: NodeCallback, opts: NodeOptions?): (boolean, string?)
    if type(cb) ~= "function" then
        return false, "expected callback function"
    end
    local mapped = if type(opts) == "table" then map_material_opts(opts) else nil
    local wrapped = function(node_id: number?, err: string?)
        if node_id ~= nil then
            cb(register_node(self, node_id), nil)
        else
            cb(nil, err)
        end
    end
    local ok, err = native.add_model_async(self._id, path, mapped, wrapped)
    if not ok then
        return false, err
    end
    return true, nil
end

function Scene.instances(self: Scene, source: Node, transforms: { NodeOptions }): ({ Node }?, string?)
    if type(source) ~= "table" or source._id == nil then
        return nil, "invalid source node"
    end
    if type(transforms) ~= "table" then
        return nil, "expected transforms array"
    end
    local mapped = {}
    for i = 1, #transforms do
        local item = transforms[i]
        if type(item) == "table" then
            mapped[i] = map_material_opts(item)
        else
            mapped[i] = item
        end
    end
    local ids, err = native.add_instances(self._id, source._id, mapped)
    if not ids then
        return nil, err
    end
    local out = {}
    for i = 1, #ids do
        out[i] = register_node(self, ids[i])
    end
    return out, nil
end

function Scene.physics(self: Scene, opts: boolean | PhysicsOptions): Scene
    native.set_physics(self._id, opts)
    return self
end

function Scene.raycast(self: Scene, origin: { number }, dir: { number }, max_dist: number?, mask: number?): RaycastHit?
    if type(origin) ~= "table" or type(dir) ~= "table" then
        return nil
    end
    local hit = native.raycast(
        self._id,
        origin[1],
        origin[2],
        origin[3],
        dir[1],
        dir[2],
        dir[3],
        max_dist,
        mask
    )
    if hit == nil then
        return nil
    end
    if hit.node_id ~= nil then
        hit.node = self._nodes[hit.node_id]
        hit.node_id = nil
    end
    return hit
end

local function add_primitive(self: Scene, kind: string, opts: PrimitiveOptions?): (Node?, string?)
    local mapped = if type(opts) == "table" then map_material_opts(opts) else nil
    return node_result(self, native.add_primitive(self._id, kind, mapped))
end

function Scene.box(self: Scene, opts: PrimitiveOptions?): (Node?, string?)
    return add_primitive(self, "box", opts)
end

function Scene.sphere(self: Scene, opts: PrimitiveOptions?): (Node?, string?)
    return add_primitive(self, "sphere", opts)
end

function Scene.cylinder(self: Scene, opts: PrimitiveOptions?): (Node?, string?)
    return add_primitive(self, "cylinder", opts)
end

function Scene.plane(self: Scene, opts: PrimitiveOptions?): (Node?, string?)
    return add_primitive(self, "plane", opts)
end

function Scene.group(self: Scene, opts: TransformOptions?): (Node?, string?)
    local mapped = if type(opts) == "table" then map_material_opts(opts) else nil
    return node_result(self, native.add_group(self._id, mapped))
end

function Scene.mesh(self: Scene, opts: MeshOptions): (Node?, string?)
    if type(opts) ~= "table" then
        return nil, "expected mesh options"
    end
    return node_result(self, native.add_mesh(self._id, map_material_opts(opts)))
end

function Scene.shader(self: Scene, source_or_path: string, opts: ShaderOptions?): (Shader?, string?)
    return handle_result(self, Shader, native.register_shader(self._id, source_or_path, opts))
end

function Scene.post_shader(self: Scene, source_or_path: string): (PostShader?, string?)
    return handle_result(self, PostShader, native.register_post_shader(self._id, source_or_path))
end

function Scene.particles(self: Scene, opts: ParticleOptions?): (Particles?, string?)
    local mapped = if type(opts) == "table" then map_particle_opts(opts) else nil
    return handle_result(self, Particles, native.add_particles(self._id, mapped))
end

function Scene.light(self: Scene, opts: LightOptions?): (Light?, string?)
    local mapped = if type(opts) == "table" then map_light_opts(opts) else nil
    return handle_result(self, Light, native.add_light(self._id, mapped))
end

function Scene.step(self: Scene, dt: number?): Scene
    native.step(self._id, dt or (1 / 60))
    return self
end

function Scene.pick(self: Scene, x: number, y: number, w: number, h: number): Node?
    local node_id = native.pick(self._id, x, y, w, h)
    if node_id == nil then
        return nil
    end
    return self._nodes[node_id]
end

function Scene.project(self: Scene, x: number, y: number, z: number, w: number, h: number): (number?, number?, number?)
    return native.project(self._id, x, y, z, w, h)
end

function Scene.destroy(self: Scene): boolean
    table.clear(self._nodes)
    return native.destroy(self._id) == true
end

function scene_mod.new(opts: SceneOptions?): Scene
    local id = native.create()
    local nodes: { [number]: Node } = {}
    local s: Scene = setmetatable({
        _id = id,
        _nodes = nodes,
    }, Scene)
    if type(opts) == "table" then
        if opts.background ~= nil then
            s:background(opts.background)
        end
        if opts.camera ~= nil then
            s:camera(opts.camera)
        end
        if opts.sun ~= nil then
            s:sun(opts.sun)
        end
        if opts.sky ~= nil then
            s:sky(opts.sky)
        end
        if opts.env ~= nil then
            s:env(opts.env)
        end
        if opts.fog ~= nil then
            s:fog(opts.fog)
        end
        if opts.post ~= nil then
            s:post(opts.post)
        end
        if opts.shadows ~= nil then
            s:shadows(opts.shadows)
        end
        if opts.msaa ~= nil then
            s:msaa(opts.msaa)
        end
        if opts.fps_limit ~= nil then
            s:fps_limit(opts.fps_limit)
        end
        if opts.physics ~= nil then
            s:physics(opts.physics)
        end
    end
    return s
end

return scene_mod

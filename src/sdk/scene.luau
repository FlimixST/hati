--!strict

local _, req = ...
local native = req("@hati/_scene")
local color = req("@hati/ui/color")

local scene_mod = {}

local function parse_rgb(value: any): { number }?
    if value == nil then
        return nil
    end
    local c = color.parse(value, nil)
    if not c then
        return nil
    end
    return { c[1], c[2], c[3] }
end

local function parse_rgba(value: any): { number }?
    if value == nil then
        return nil
    end
    local c = color.parse(value, nil)
    if not c then
        return nil
    end
    return { c[1], c[2], c[3], c[4] }
end

local function copy_table(src: { [string]: any }): { [string]: any }
    local out: { [string]: any } = {}
    for k, v in pairs(src) do
        out[k] = v
    end
    return out
end

local function map_material_opts(opts: { [string]: any }): { [string]: any }
    local needs_copy = (type(opts.parent) == "table" and opts.parent._id ~= nil)
        or opts.color ~= nil
        or opts.emissive ~= nil
    if not needs_copy then
        return opts
    end
    local mapped = copy_table(opts)
    if type(opts.parent) == "table" and opts.parent._id ~= nil then
        mapped.parent = opts.parent._id
    end
    if opts.color ~= nil then
        mapped.color = parse_rgba(opts.color)
    end
    if opts.emissive ~= nil then
        mapped.emissive = parse_rgb(opts.emissive)
    end
    return mapped
end

local function map_particle_opts(opts: { [string]: any }): { [string]: any }
    if opts.color_start == nil and opts.color_end == nil then
        return opts
    end
    local mapped = copy_table(opts)
    if opts.color_start ~= nil then
        mapped.color_start = parse_rgba(opts.color_start)
    end
    if opts.color_end ~= nil then
        mapped.color_end = parse_rgba(opts.color_end)
    end
    return mapped
end

local Node = {}
Node.__index = Node

function Node:set(opts: { [string]: any })
    if type(opts) ~= "table" then
        return self
    end
    native.node_set(self._scene._id, self._id, map_material_opts(opts))
    return self
end

function Node:pos(x: number, y: number, z: number)
    native.node_pos(self._scene._id, self._id, x, y, z)
    return self
end

function Node:rot(pitch: number, yaw: number, roll: number)
    native.node_rot(self._scene._id, self._id, pitch, yaw, roll)
    return self
end

function Node:scale(sx: number, sy: number?, sz: number?)
    native.node_scale(self._scene._id, self._id, sx, sy, sz)
    return self
end

function Node:visible(v: boolean)
    native.node_visible(self._scene._id, self._id, v)
    return self
end

function Node:look_at(x: number, y: number, z: number)
    native.node_look_at(self._scene._id, self._id, x, y, z)
    return self
end

function Node:get_pos(): (number, number, number)
    return native.node_get_pos(self._scene._id, self._id)
end

function Node:get_rot(): (number, number, number)
    return native.node_get_rot(self._scene._id, self._id)
end

function Node:get_scale(): (number, number, number)
    return native.node_get_scale(self._scene._id, self._id)
end

function Node:bounds(): { min: { number }, max: { number } }?
    return native.node_bounds(self._scene._id, self._id)
end

function Node:morphs(): { string }
    return native.node_morphs(self._scene._id, self._id) or {}
end

function Node:materials(): { string }
    return native.node_materials(self._scene._id, self._id) or {}
end

function Node:material(index_or_opts: any, opts: { [string]: any }?)
    if type(index_or_opts) == "table" then
        native.node_material(self._scene._id, self._id, map_material_opts(index_or_opts))
    elseif type(index_or_opts) == "number" and type(opts) == "table" then
        native.node_material(self._scene._id, self._id, index_or_opts, map_material_opts(opts))
    end
    return self
end

function Node:shader(sh: any?, mat_index: number?)
    local sid: number? = if type(sh) == "table" and sh._id ~= nil
        then sh._id
        elseif type(sh) == "number" then sh
        else nil
    native.node_shader(self._scene._id, self._id, sid, mat_index)
    return self
end

function Node:parent(parent_node: any?)
    local pid: any = if type(parent_node) == "table" and parent_node._id ~= nil
        then parent_node._id
        else false
    native.node_set(self._scene._id, self._id, { parent = pid })
    return self
end

function Node:play(clip_or_path: (string | number)?, opts: { [string]: any }?): (boolean, string?)
    local ok, err = native.node_play(self._scene._id, self._id, clip_or_path, opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function Node:stop()
    native.node_stop(self._scene._id, self._id)
    return self
end

function Node:clips(): { string }
    return native.node_clips(self._scene._id, self._id) or {}
end

function Node:morph(name: string, weight: number): boolean
    return native.node_morph(self._scene._id, self._id, name, weight) == true
end

function Node:remove(): boolean
    self._scene._nodes[self._id] = nil
    return native.node_remove(self._scene._id, self._id) == true
end

local Light = {}
Light.__index = Light

local function map_light_opts(opts: { [string]: any }): { [string]: any }
    local out = copy_table(opts)
    if opts.color ~= nil then
        out.color = parse_rgb(opts.color)
    end
    return out
end

function Light:set(opts: { [string]: any })
    if type(opts) == "table" then
        native.light_set(self._scene._id, self._id, map_light_opts(opts))
    end
    return self
end

function Light:pos(x: number, y: number, z: number)
    native.light_set(self._scene._id, self._id, { pos = { x, y, z } })
    return self
end

function Light:color(col: any)
    local rgb = parse_rgb(col)
    if rgb then
        native.light_set(self._scene._id, self._id, { color = rgb })
    end
    return self
end

function Light:intensity(v: number)
    native.light_set(self._scene._id, self._id, { intensity = v })
    return self
end

function Light:range(v: number)
    native.light_set(self._scene._id, self._id, { range = v })
    return self
end

function Light:visible(v: boolean)
    native.light_set(self._scene._id, self._id, { visible = v })
    return self
end

function Light:remove(): boolean
    return native.light_remove(self._scene._id, self._id) == true
end

local Particles = {}
Particles.__index = Particles

function Particles:burst(count: number, opts: { [string]: any }?)
    local mapped = if type(opts) == "table" then map_particle_opts(opts) else nil
    native.particles_burst(self._scene._id, self._id, count, mapped)
    return self
end

function Particles:set(opts: { [string]: any })
    if type(opts) == "table" then
        native.particles_set(self._scene._id, self._id, map_particle_opts(opts))
    end
    return self
end

function Particles:pos(x: number, y: number, z: number)
    native.particles_set(self._scene._id, self._id, { pos = { x, y, z } })
    return self
end

function Particles:rate(v: number)
    native.particles_set(self._scene._id, self._id, { rate = v })
    return self
end

function Particles:visible(v: boolean)
    native.particles_set(self._scene._id, self._id, { visible = v })
    return self
end

function Particles:clear()
    native.particles_clear(self._scene._id, self._id)
    return self
end

function Particles:count(): number
    return native.particles_count(self._scene._id, self._id) or 0
end

function Particles:remove(): boolean
    return native.particles_remove(self._scene._id, self._id) == true
end

local Shader = {}
Shader.__index = Shader

function Shader:remove(): boolean
    return native.unregister_shader(self._scene._id, self._id) == true
end

local PostShader = {}
PostShader.__index = PostShader

function PostShader:remove(): boolean
    return native.unregister_post_shader(self._scene._id, self._id) == true
end

local Scene = {}
Scene.__index = Scene

function Scene:bg(col: any)
    if col == "transparent" or col == false then
        native.set_bg(self._id, 0, 0, 0, 0)
        return self
    end
    local rgba = color.parse(col, { 0, 0, 0, 255 })
    native.set_bg(self._id, rgba[1], rgba[2], rgba[3], rgba[4])
    return self
end

function Scene:camera(opts_or_vmd: any, play_opts: { [string]: any }?): (any, string?)
    if type(opts_or_vmd) == "string" then
        local ok, err = native.set_camera_vmd(self._id, opts_or_vmd, play_opts)
        if not ok then
            return nil, err
        end
        return self, nil
    end
    if type(opts_or_vmd) == "table" then
        if opts_or_vmd.vmd ~= nil then
            local path = if type(opts_or_vmd.vmd) == "string" then opts_or_vmd.vmd else nil
            local ok, err = native.set_camera_vmd(self._id, path, opts_or_vmd)
            if not ok then
                return nil, err
            end
        elseif opts_or_vmd.pos ~= nil or opts_or_vmd.target ~= nil or opts_or_vmd.orbit ~= nil then
            native.set_camera_vmd(self._id, nil)
        end
        native.set_camera(self._id, opts_or_vmd)
    end
    return self, nil
end

function Scene:music(path: string?, opts: { [string]: any }?): (boolean, string?)
    local ok, err = native.set_music(self._id, path, opts)
    if not ok then
        return false, err
    end
    return true, nil
end

function Scene:fps(): number
    return native.fps(self._id) or 0
end

function Scene:pause(paused: boolean)
    native.set_paused(self._id, paused)
    return self
end

function Scene:sun(opts: { [string]: any })
    if type(opts) ~= "table" then
        return self
    end
    local out = copy_table(opts)
    if opts.color ~= nil then
        out.color = parse_rgb(opts.color)
    end
    if opts.ambient ~= nil then
        out.ambient = parse_rgb(opts.ambient)
    end
    native.set_sun(self._id, out)
    return self
end

function Scene:sky(opts: any)
    if type(opts) == "boolean" then
        native.set_sky(self._id, opts)
        return self
    end
    if type(opts) ~= "table" then
        return self
    end
    local out = copy_table(opts)
    if opts.zenith ~= nil then
        out.zenith = parse_rgb(opts.zenith)
    end
    if opts.horizon ~= nil then
        out.horizon = parse_rgb(opts.horizon)
    end
    if opts.ground ~= nil then
        out.ground = parse_rgb(opts.ground)
    end
    native.set_sky(self._id, out)
    return self
end

function Scene:env(path: string?)
    native.set_env(self._id, path)
    return self
end

function Scene:fog(opts: any)
    if type(opts) == "boolean" then
        native.set_fog(self._id, opts)
        return self
    end
    if type(opts) ~= "table" then
        return self
    end
    local out = copy_table(opts)
    if opts.color ~= nil then
        out.color = parse_rgb(opts.color)
    end
    native.set_fog(self._id, out)
    return self
end

function Scene:post(opts: { [string]: any })
    if type(opts) ~= "table" then
        return self
    end
    local out = copy_table(opts)
    if opts.tint ~= nil then
        out.tint = parse_rgb(opts.tint)
    end
    if type(opts.shader) == "table" and opts.shader._id ~= nil then
        out.shader = opts.shader._id
    end
    native.set_post(self._id, out)
    return self
end

function Scene:shadows(enabled: boolean)
    native.set_shadows(self._id, enabled)
    return self
end

function Scene:msaa(samples: number)
    native.set_msaa(self._id, samples)
    return self
end

function Scene:add(path: string, opts: { [string]: any }?): (any?, string?)
    local mapped = opts
    if type(opts) == "table" and type(opts.parent) == "table" and opts.parent._id ~= nil then
        mapped = copy_table(opts)
        mapped.parent = opts.parent._id
    end
    local node_id, err = native.add_model(self._id, path, mapped)
    if not node_id then
        return nil, err
    end
    local node = setmetatable({
        _id = node_id,
        _scene = self,
    }, Node)
    self._nodes[node_id] = node
    return node, nil
end

local function add_primitive(self: any, kind: string, opts: { [string]: any }?): (any?, string?)
    local mapped: { [string]: any }? = if type(opts) == "table" then map_material_opts(opts) else nil
    local node_id, err = native.add_primitive(self._id, kind, mapped)
    if not node_id then
        return nil, err
    end
    local node = setmetatable({
        _id = node_id,
        _scene = self,
    }, Node)
    self._nodes[node_id] = node
    return node, nil
end

function Scene:box(opts: { [string]: any }?): (any?, string?)
    return add_primitive(self, "box", opts)
end

function Scene:sphere(opts: { [string]: any }?): (any?, string?)
    return add_primitive(self, "sphere", opts)
end

function Scene:cylinder(opts: { [string]: any }?): (any?, string?)
    return add_primitive(self, "cylinder", opts)
end

function Scene:plane(opts: { [string]: any }?): (any?, string?)
    return add_primitive(self, "plane", opts)
end

function Scene:group(opts: { [string]: any }?): (any?, string?)
    local mapped: { [string]: any }? = if type(opts) == "table" then map_material_opts(opts) else nil
    local node_id, err = native.add_group(self._id, mapped)
    if not node_id then
        return nil, err
    end
    local node = setmetatable({
        _id = node_id,
        _scene = self,
    }, Node)
    self._nodes[node_id] = node
    return node, nil
end

function Scene:mesh(opts: { [string]: any }): (any?, string?)
    if type(opts) ~= "table" then
        return nil, "expected mesh options"
    end
    local node_id, err = native.add_mesh(self._id, map_material_opts(opts))
    if not node_id then
        return nil, err
    end
    local node = setmetatable({
        _id = node_id,
        _scene = self,
    }, Node)
    self._nodes[node_id] = node
    return node, nil
end

function Scene:shader(source_or_path: string, opts: { [string]: any }?): (any?, string?)
    local shader_id, err = native.register_shader(self._id, source_or_path, opts)
    if not shader_id then
        return nil, err
    end
    return setmetatable({
        _id = shader_id,
        _scene = self,
    }, Shader), nil
end

function Scene:post_shader(source_or_path: string): (any?, string?)
    local shader_id, err = native.register_post_shader(self._id, source_or_path)
    if not shader_id then
        return nil, err
    end
    return setmetatable({
        _id = shader_id,
        _scene = self,
    }, PostShader), nil
end

function Scene:particles(opts: { [string]: any }?): (any?, string?)
    local mapped = if type(opts) == "table" then map_particle_opts(opts) else nil
    local pid, err = native.add_particles(self._id, mapped)
    if not pid then
        return nil, err
    end
    return setmetatable({
        _id = pid,
        _scene = self,
    }, Particles), nil
end

function Scene:light(opts: { [string]: any }?): (any?, string?)
    local mapped = if type(opts) == "table" then map_light_opts(opts) else nil
    local light_id, err = native.add_light(self._id, mapped)
    if not light_id then
        return nil, err
    end
    return setmetatable({
        _id = light_id,
        _scene = self,
    }, Light), nil
end

function Scene:step(dt: number?)
    native.step(self._id, dt or (1 / 60))
    return self
end

function Scene:pick(x: number, y: number, w: number, h: number): any?
    local node_id = native.pick(self._id, x, y, w, h)
    if node_id == nil then
        return nil
    end
    return self._nodes[node_id]
end

function Scene:project(x: number, y: number, z: number, w: number, h: number): (number?, number?, number?)
    return native.project(self._id, x, y, z, w, h)
end

function Scene:destroy(): boolean
    table.clear(self._nodes)
    return native.destroy(self._id) == true
end

function scene_mod.new(opts: { [string]: any }?): any
    local id = native.create()
    local s = setmetatable({
        _id = id,
        _nodes = {} :: { [number]: any },
    }, Scene)
    if type(opts) == "table" then
        if opts.bg ~= nil then
            s:bg(opts.bg)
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
    end
    return s
end

return scene_mod

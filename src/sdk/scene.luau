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

local function copy_table(src: { [string]: any }): { [string]: any }
    local out: { [string]: any } = {}
    for k, v in pairs(src) do
        out[k] = v
    end
    return out
end

local Node = {}
Node.__index = Node

function Node:set(opts: { [string]: any })
    if type(opts) ~= "table" then
        return self
    end
    local mapped = opts
    local needs_copy = (type(opts.parent) == "table" and opts.parent._id ~= nil)
        or opts.color ~= nil
        or opts.emissive ~= nil
    if needs_copy then
        mapped = copy_table(opts)
        if type(opts.parent) == "table" and opts.parent._id ~= nil then
            mapped.parent = opts.parent._id
        end
        if opts.color ~= nil then
            mapped.color = parse_rgb(opts.color)
        end
        if opts.emissive ~= nil then
            mapped.emissive = parse_rgb(opts.emissive)
        end
    end
    native.node_set(self._scene._id, self._id, mapped)
    return self
end

function Node:pos(x: number, y: number, z: number)
    native.node_set(self._scene._id, self._id, { pos = { x, y, z } })
    return self
end

function Node:rot(pitch: number, yaw: number, roll: number)
    native.node_set(self._scene._id, self._id, { rot = { pitch, yaw, roll } })
    return self
end

function Node:scale(sx: number, sy: number?, sz: number?)
    local s: any = if sy ~= nil then { sx, sy, sz or sy } else sx
    native.node_set(self._scene._id, self._id, { scale = s })
    return self
end

function Node:visible(v: boolean)
    native.node_set(self._scene._id, self._id, { visible = v })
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

function Scene:post(opts: { [string]: any })
    if type(opts) ~= "table" then
        return self
    end
    local out = copy_table(opts)
    if opts.tint ~= nil then
        out.tint = parse_rgb(opts.tint)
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
    local mapped: { [string]: any }? = nil
    if type(opts) == "table" then
        mapped = copy_table(opts)
        if type(opts.parent) == "table" and opts.parent._id ~= nil then
            mapped.parent = opts.parent._id
        end
        if opts.color ~= nil then
            mapped.color = parse_rgb(opts.color)
        end
        if opts.emissive ~= nil then
            mapped.emissive = parse_rgb(opts.emissive)
        end
    end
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

function Scene:plane(opts: { [string]: any }?): (any?, string?)
    return add_primitive(self, "plane", opts)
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

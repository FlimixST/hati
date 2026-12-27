--!strict

local audio = require("@hati/modules/audio")
local fs = require("@hati/fs")
local m3e = require("@hati/m3e")
local mpris = require("@hati/modules/mpris")
local scene = require("@hati/scene")
local time = require("@hati/time")
local ui = require("@hati/ui")
local wm = require("@hati/wm")

local BANDS = 36
local INNER_R = 3.8
local OUTER_R = 5.4

type Rgb = { number }
type Palette = { Rgb }

local function lerp_rgb(a: Rgb, b: Rgb, k: number): Rgb
    return {
        a[1] + (b[1] - a[1]) * k,
        a[2] + (b[2] - a[2]) * k,
        a[3] + (b[3] - a[3]) * k,
        1.0,
    }
end

local function palette_from_cover(art_path: string): Palette
    -- Light mode accents stay at mid-tone chroma so bloom does not wash them to white.
    local c = m3e.theme({
        wallpaper = if art_path ~= "" then art_path else nil,
        seed = if art_path == "" then "#24dcff" else nil,
        variant = "content",
        mode = "light",
    }).colors
    return { c.primary, c.tertiary, c.secondary }
end

local function orbit_pos(target: { number }, dist: number, yaw_deg: number, pitch_deg: number): { number }
    local yaw = math.rad(yaw_deg)
    local pitch = math.rad(pitch_deg)
    local horiz = dist * math.cos(pitch)
    return {
        target[1] + math.sin(yaw) * horiz,
        target[2] + math.sin(pitch) * dist,
        target[3] + math.cos(yaw) * horiz,
    }
end

local pal_from = palette_from_cover("")
local pal_cur = pal_from
local pal_dst = pal_from
local pal_t = 1.0

local latest_frame: audio.SpectrumFrame = {
    active = false,
    bands = {},
    waveform = {},
    bass = 0,
    mid = 0,
    treble = 0,
    rms = 0,
    peak = 0,
    beat = false,
}

audio.start_monitor({
    bands = BANDS,
    smoothing = 0.74,
    waveform_len = BANDS,
    source = "default",
}, function(frame)
    latest_frame = frame
end)

local s = scene.new()
s:background("#000000")
    :shadows(false)
    :fps_limit(60)
    :sky({ enabled = false, ibl = 0.0 })
    :sun({ intensity = 0.0 })
    :post({
        exposure = 1.0,
        tonemap = true,
        bloom = { enabled = true, threshold = 0.7, intensity = 0.45 },
        vignette = { enabled = true },
    })
    :camera({
        pos = orbit_pos({ 0, 1.4, 0 }, 11.2, 0, 13),
        target = { 0, 1.4, 0 },
        fov = 40,
    })

s:primitive("plane", {
    width = 300,
    depth = 300,
    color = "#080a18",
    roughness = 0.65,
    metallic = 0.05,
})

local bass_light = s:add_light({ pos = { 0, 1.8, 0 }, color = pal_cur[2], intensity = 2.5, range = 20 })
local rim_a = s:add_light({ pos = { -7, 2.6, 5 }, color = pal_cur[1], intensity = 2.2, range = 26 })
local rim_b = s:add_light({ pos = { 7, 2.6, -5 }, color = pal_cur[3], intensity = 2.0, range = 26 })

local bar_proto = s:primitive("box", { size = { 0.22, 1.0, 0.34 } }):visible(false):cast_shadows(false)
local cap_proto = s:primitive("box", { size = { 0.24, 0.07, 0.36 } }):visible(false):cast_shadows(false)
local outer_proto = s:primitive("box", { size = { 0.12, 1.0, 0.12 } }):visible(false):cast_shadows(false)

local bar_xforms: { { [string]: any } } = {}
local cap_xforms: { { [string]: any } } = {}
local outer_xforms: { { [string]: any } } = {}
local bands: {
    {
        node: scene.NodeHandle,
        cap: scene.NodeHandle,
        outer: scene.NodeHandle,
        ix: number,
        iz: number,
        ox: number,
        oz: number,
        band: number,
        mirror: number,
        peak: number,
    }
} = {}

for i = 1, BANDS do
    local frac = (i - 1) / BANDS
    local angle = frac * math.pi * 2
    local mirror = 1.0 - math.abs(frac * 2.0 - 1.0)
    local col = lerp_rgb(pal_cur[1], pal_cur[2], mirror)
    local rot = { 0, -angle, 0 }
    local ix, iz = math.cos(angle) * INNER_R, math.sin(angle) * INNER_R
    local ox, oz = math.cos(angle) * OUTER_R, math.sin(angle) * OUTER_R

    bar_xforms[i] = { pos = { ix, 0.2, iz }, rot = rot, color = "#0e1020", roughness = 0.25, metallic = 0.2, emissive = col, emissive_strength = 1.05 }
    cap_xforms[i] = { pos = { ix, 0.5, iz }, rot = rot, color = col, roughness = 0.15, emissive = col, emissive_strength = 1.75 }
    outer_xforms[i] = { pos = { ox, 0.2, oz }, rot = rot, color = col, roughness = 0.25, emissive = col, emissive_strength = 1.1 }
    bands[i] = {
        node = bar_proto,
        cap = cap_proto,
        outer = outer_proto,
        ix = ix,
        iz = iz,
        ox = ox,
        oz = oz,
        band = math.clamp(math.floor(mirror * (BANDS * 0.85)) + 1, 1, BANDS),
        mirror = mirror,
        peak = 0.3,
    }
end

local bar_nodes = s:instances(bar_proto, bar_xforms)
local cap_nodes = s:instances(cap_proto, cap_xforms)
local outer_nodes = s:instances(outer_proto, outer_xforms)
for i = 1, BANDS do
    bands[i].node = bar_nodes[i]
    bands[i].cap = cap_nodes[i]
    bands[i].outer = outer_nodes[i]
end

local function apply_palette(p: Palette)
    for i = 1, BANDS do
        local b = bands[i]
        local col = lerp_rgb(p[1], p[2], b.mirror)
        b.node:material({ color = "#0e1020", roughness = 0.25, metallic = 0.2, emissive = col, emissive_strength = 1.05 })
        b.cap:material({ color = col, roughness = 0.15, emissive = col, emissive_strength = 1.75 })
        b.outer:material({ color = col, roughness = 0.25, emissive = col, emissive_strength = 1.1 })
    end
    s:update_light(bass_light, { color = p[2] })
    s:update_light(rim_a, { color = p[1] })
    s:update_light(rim_b, { color = p[3] })
end

local cover_node: scene.NodeHandle? = nil
local current_art = ""

local function sync_cover(player: mpris.Player?)
    local art = if player and player.active and player.art_path and fs.exists(player.art_path)
        then player.art_path
        else ""
    if art == current_art then
        return
    end
    current_art = art
    if cover_node then
        cover_node:destroy()
        cover_node = nil
    end
    if art ~= "" then
        cover_node = s:primitive("box", {
            size = { 2.6, 2.6, 0.06 },
            texture = art,
            unlit = true,
        }):pos(0, 1.9, 0):cast_shadows(false)
    end
    pal_from = pal_cur
    pal_dst = palette_from_cover(art)
    pal_t = 0.0
end

mpris.start()
mpris.player:subscribe(sync_cover)
sync_cover(mpris.player:peek())

local t, yaw, pulse = 0.0, 0.0, 0.0
local last_now = time.now()

time.every(16, function()
    local now = time.now()
    local dt = math.clamp((now - last_now) * 0.001, 0.001, 0.05)
    last_now = now
    t += dt

    local m = latest_frame
    yaw += dt * (9 + m.bass * 18)
    pulse = if m.beat then 1.0 else math.max(0, pulse - dt * 4.5)
    local pitch = 10 + math.sin(t * 0.35) * 4 + m.mid * 4

    if pal_t < 1.0 then
        pal_t = math.min(1.0, pal_t + dt * 1.8)
        local k = pal_t * pal_t * (3 - 2 * pal_t)
        pal_cur = {
            lerp_rgb(pal_from[1], pal_dst[1], k),
            lerp_rgb(pal_from[2], pal_dst[2], k),
            lerp_rgb(pal_from[3], pal_dst[3], k),
        }
        apply_palette(pal_cur)
    end

    for i = 1, BANDS do
        local b = bands[i]
        local idle = 0.05 + 0.03 * math.sin(t * 2.2 + i * 0.35)
        local h = 0.18 + math.max(m.bands[b.band] or 0, idle) * 4.4
        b.node:scale(1, h, 1):pos(b.ix, h * 0.5, b.iz)

        b.peak = if h + 0.16 > b.peak then (h + 0.16) else math.max(h + 0.16, b.peak - dt * 2.4)
        b.cap:pos(b.ix, b.peak, b.iz)

        local oh = 0.12 + math.abs(m.waveform[i] or 0) * 2.4 + idle * 0.6
        b.outer:scale(1, oh, 1):pos(b.ox, oh * 0.5, b.oz)
    end

    if cover_node then
        local cs = 1.0 + m.bass * 0.08 + pulse * 0.06
        cover_node
            :pos(0, 1.9 + math.sin(t * 1.4) * 0.08 + m.bass * 0.12, 0)
            :rot(-math.rad(pitch), math.rad(yaw), 0)
            :scale(cs, cs, cs)
    end

    local la = t * 0.45
    s:update_light(bass_light, { intensity = 2.0 + m.bass * 5.0 + pulse * 2.5 })
    s:update_light(rim_a, {
        pos = { math.cos(la) * 7.5, 2.4 + m.treble * 1.6, math.sin(la) * 7.5 },
        intensity = 1.8 + m.treble * 2.4,
    })
    s:update_light(rim_b, {
        pos = { math.cos(la + math.pi) * 7.5, 2.4 + m.mid * 1.6, math.sin(la + math.pi) * 7.5 },
        intensity = 1.8 + m.mid * 2.4,
    })

    s:post({
        bloom = { enabled = true, threshold = 0.7, intensity = 0.42 + m.bass * 0.2 + pulse * 0.15 },
    })

    local target = { 0, 1.35 + m.bass * 0.25, 0 }
    s:camera({
        pos = orbit_pos(target, 11.2 - m.bass * 1.2 - pulse * 0.3, yaw, pitch),
        target = target,
        fov = 40,
    })
end)

local outputs = wm.snapshot().outputs
for i = 1, math.max(1, #outputs) do
    local out = outputs[i]
    ui.window({
        layer = "background",
        anchor = { "top", "bottom", "left", "right" },
        exclusive_zone = -1,
        width = if out and out.width > 0 then out.width else 1920,
        height = if out and out.height > 0 then out.height else 1080,
        namespace = "hati-visualizer-3d",
        output = if out then out.name else nil,
        scene = s,
    }, function()
        return ui.box({ width = "100%", height = "100%" })
    end)
end

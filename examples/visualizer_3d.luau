--!strict

local ui = require("@hati/ui")
local audio = require("@hati/audio")
local fs = require("@hati/fs")
local m3e = require("@hati/m3e")
local mpris = require("@hati/mpris")
local scene = require("@hati/scene")

local BANDS = 36
local INNER_R = 3.8
local OUTER_R = 5.4

audio.monitor.start({ bands = BANDS, smoothing = 0.74, waveform = BANDS, source = "default" })

type Rgb = { number }

local function lerp_rgb(a: Rgb, b: Rgb, k: number): Rgb
    return {
        math.floor(a[1] + (b[1] - a[1]) * k + 0.5),
        math.floor(a[2] + (b[2] - a[2]) * k + 0.5),
        math.floor(a[3] + (b[3] - a[3]) * k + 0.5),
        255,
    }
end

local function palette_from_cover(art_path: string): (Rgb, Rgb, Rgb)
    -- Light mode accents sit at max-chroma mid tones (25..55) so bloom does not wash them to white.
    local c = m3e.theme({
        wallpaper = if art_path ~= "" then art_path else nil,
        seed = if art_path == "" then "#24dcff" else nil,
        variant = "tonal_spot",
        mode = "light",
    }).colors
    return c.primary, c.tertiary, c.secondary
end

local pal_from_a, pal_from_b, pal_from_c = palette_from_cover("")
local pal_cur_a, pal_cur_b, pal_cur_c = pal_from_a, pal_from_b, pal_from_c
local pal_dst_a, pal_dst_b, pal_dst_c = pal_from_a, pal_from_b, pal_from_c
local pal_t = 1.0

local s = scene.new({
    bg = "#000000",
    msaa = 1,
    fps_limit = 60,
    shadows = false,
    sky = { enabled = false, ibl = 0.0 },
    camera = { orbit = { target = { 0, 1.4, 0 }, distance = 11.2, yaw = 0, pitch = 13 }, fov = 40 },
    sun = { dir = { -0.35, -0.7, -0.5 }, color = "#000000", intensity = 0.0, ambient = "#000000" },
    post = {
        tone = "aces",
        exposure = 1.0,
        bloom_threshold = 0.7,
        bloom = 0.45,
        saturation = 1.25,
        vignette = 0.45,
    },
})

-- Zero far-field floor radiance matches pure-black bg, leaving only the neon pool of light.
s:plane({
    size = 300,
    color = "#080a18",
    roughness = 0.65,
    metallic = 0.05,
})

local bass_light = assert(s:light({ kind = "point", pos = { 0, 1.8, 0 }, color = pal_cur_b, intensity = 2.5, range = 20 }))
local rim_a = assert(s:light({ kind = "point", pos = { -7, 2.6, 5 }, color = pal_cur_a, intensity = 2.2, range = 26 }))
local rim_b = assert(s:light({ kind = "point", pos = { 7, 2.6, -5 }, color = pal_cur_c, intensity = 2.0, range = 26 }))

local bar_proto = assert(s:box({
    size = { 0.22, 1.0, 0.34 },
    color = "#0e1020",
    roughness = 0.25,
    metallic = 0.2,
    visible = false,
}))
local cap_proto = assert(s:box({
    size = { 0.24, 0.07, 0.36 },
    color = "#ffffff",
    roughness = 0.15,
    visible = false,
}))
local outer_proto = assert(s:box({
    size = { 0.12, 1.0, 0.12 },
    color = "#ffffff",
    roughness = 0.25,
    visible = false,
}))

local bar_xforms = {}
local cap_xforms = {}
local outer_xforms = {}
local meta = {}
for i = 1, BANDS do
    local frac = (i - 1) / BANDS
    local angle = frac * math.pi * 2
    local mirror = 1.0 - math.abs(frac * 2.0 - 1.0)
    local col = lerp_rgb(pal_cur_a, pal_cur_b, mirror)
    local rot = { 0, -math.deg(angle), 0 }

    local ix, iz = math.cos(angle) * INNER_R, math.sin(angle) * INNER_R
    local ox, oz = math.cos(angle) * OUTER_R, math.sin(angle) * OUTER_R
    bar_xforms[i] = { pos = { ix, 0.2, iz }, rot = rot, emissive = col, emissive_strength = 1.05 }
    cap_xforms[i] = { pos = { ix, 0.5, iz }, rot = rot, color = col, emissive = col, emissive_strength = 1.75 }
    outer_xforms[i] = { pos = { ox, 0.2, oz }, rot = rot, color = col, emissive = col, emissive_strength = 1.1 }
    meta[i] = {
        ix = ix,
        iz = iz,
        ox = ox,
        oz = oz,
        band = math.clamp(math.floor(mirror * (BANDS * 0.85)) + 1, 1, BANDS),
        mirror = mirror,
    }
end

local bar_nodes = assert(s:instances(bar_proto, bar_xforms))
local cap_nodes = assert(s:instances(cap_proto, cap_xforms))
local outer_nodes = assert(s:instances(outer_proto, outer_xforms))

local bars = {}
local outer = {}
for i = 1, BANDS do
    local m = meta[i]
    bars[i] = {
        node = bar_nodes[i],
        cap = cap_nodes[i],
        x = m.ix,
        z = m.iz,
        band = m.band,
        mirror = m.mirror,
        peak = 0.3,
    }
    outer[i] = { node = outer_nodes[i], x = m.ox, z = m.oz }
end

local t, yaw, pulse = 0, 0, 0
local cover_node: scene.Node? = nil
local current_art = ""

local function apply_palette(a: Rgb, b: Rgb, c: Rgb)
    for i = 1, BANDS do
        local bar = bars[i]
        local col = lerp_rgb(a, b, bar.mirror)
        bar.node:set({ emissive = col, emissive_strength = 1.05 })
        bar.cap:set({ color = col, emissive = col, emissive_strength = 1.75 })
        outer[i].node:set({ color = col, emissive = col, emissive_strength = 1.1 })
    end
    bass_light:color(b)
    rim_a:color(a)
    rim_b:color(c)
end

local function sync_cover(player: mpris.Player?)
    local art = if player and player.active and player.art_path ~= "" and fs.exists(player.art_path)
        then player.art_path
        else ""
    if art == current_art then return end
    current_art = art
    if cover_node then
        cover_node:remove()
        cover_node = nil
    end
    if art ~= "" then
        cover_node = s:box({
            size = { 2.6, 2.6, 0.06 },
            pos = { 0, 1.9, 0 },
            texture = art,
            unlit = true,
            cast_shadow = false,
        })
    end
    pal_from_a, pal_from_b, pal_from_c = pal_cur_a, pal_cur_b, pal_cur_c
    pal_dst_a, pal_dst_b, pal_dst_c = palette_from_cover(art)
    pal_t = 0.0
end

mpris.start()
mpris.data:subscribe(sync_cover)
sync_cover(mpris.data:peek())

local function update(dt: number)
    t += dt
    local m = audio.monitor.read()
    yaw += dt * (9 + m.bass * 18)
    pulse = if m.beat then 1.0 else math.max(0, pulse - dt * 4.5)
    local pitch = 10 + math.sin(t * 0.35) * 4 + m.mid * 4

    if pal_t < 1.0 then
        pal_t = math.min(1.0, pal_t + dt * 1.8)
        local k = pal_t * pal_t * (3 - 2 * pal_t)
        pal_cur_a = lerp_rgb(pal_from_a, pal_dst_a, k)
        pal_cur_b = lerp_rgb(pal_from_b, pal_dst_b, k)
        pal_cur_c = lerp_rgb(pal_from_c, pal_dst_c, k)
        apply_palette(pal_cur_a, pal_cur_b, pal_cur_c)
    end

    for i = 1, BANDS do
        local b = bars[i]
        local idle = 0.05 + 0.03 * math.sin(t * 2.2 + i * 0.35)
        local h = 0.18 + math.max(m.bands[b.band] or 0, idle) * 4.4
        b.node:scale(1, h, 1):pos(b.x, h * 0.5, b.z)

        b.peak = if h + 0.16 > b.peak then (h + 0.16) else math.max(h + 0.16, b.peak - dt * 2.4)
        b.cap:pos(b.x, b.peak, b.z)

        local o = outer[i]
        local wf = math.abs(m.waveform[i] or 0)
        local oh = 0.12 + wf * 2.4 + idle * 0.6
        o.node:scale(1, oh, 1):pos(o.x, oh * 0.5, o.z)
    end

    if cover_node then
        local cs = 1.0 + m.bass * 0.08 + pulse * 0.06
        cover_node
            :pos(0, 1.9 + math.sin(t * 1.4) * 0.08 + m.bass * 0.12, 0)
            :rot(-pitch, yaw, 0)
            :scale(cs)
    end

    local la = t * 0.45
    bass_light:intensity(2.0 + m.bass * 5.0 + pulse * 2.5)
    rim_a:pos(math.cos(la) * 7.5, 2.4 + m.treble * 1.6, math.sin(la) * 7.5):intensity(1.8 + m.treble * 2.4)
    rim_b:pos(math.cos(la + math.pi) * 7.5, 2.4 + m.mid * 1.6, math.sin(la + math.pi) * 7.5):intensity(1.8 + m.mid * 2.4)

    s:post({ bloom = 0.42 + m.bass * 0.2 + pulse * 0.15 })
    s:camera({
        orbit = {
            target = { 0, 1.35 + m.bass * 0.25, 0 },
            yaw = yaw,
            pitch = pitch,
            distance = 11.2 - m.bass * 1.2 - pulse * 0.3,
        },
    })
end

local last_t = 0
local next_t = 0
local fps_last = 0
local windows = {}
local outputs = ui.outputs()
local targets: { string? } = if #outputs == 0 then { nil } else outputs :: any

for _, name in ipairs(targets) do
    table.insert(windows, ui.window({
        layer = "background",
        anchor = { "top", "bottom", "left", "right" },
        exclusive_zone = -1,
        width = 1920,
        height = 1080,
        background = "#060711",
        namespace = "hati-visualizer-3d",
        output = name,
        scene = s,
        on_frame = function(seconds, _)
            if next_t > 0 and seconds + 0.0005 < next_t then return end
            local dt = if last_t > 0 then (seconds - last_t) else (1 / 60)
            last_t = seconds
            if next_t == 0 or seconds - next_t > (1 / 60) then
                next_t = seconds + (1 / 60)
            else
                next_t += (1 / 60)
            end
            update(math.min(dt, 0.05))
            if seconds - fps_last >= 1.0 then
                fps_last = seconds
                print(string.format("fps: %.1f", s:fps()))
            end
        end,
    }))
end

return windows

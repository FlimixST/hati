--!strict

local scene = require("@hati/scene")
local time = require("@hati/time")
local ui = require("@hati/ui")

local world = scene.new()
world
    :sky({
        sun_direction = { 0.4, 0.65, 0.5 },
        ibl = 1.0,
    })
    :sun({
        direction = { 0.4, 0.65, 0.5 },
        color = { 1.0, 0.95, 0.88 },
        intensity = 3.2,
    })
    :post({
        exposure = 1.05,
        bloom = {
            enabled = true,
            threshold = 0.85,
            intensity = 0.45,
        },
        tonemap = true,
    })
    :camera({
        pos = { 0, 2.2, 6.5 },
        target = { 0, 0.6, 0 },
        fov = 55,
        far = 5000,
    })

local floor = world:primitive("plane", { width = 10000, depth = 10000 })
floor:pos(0, 0, 0):material({ color = "#3b4261", roughness = 0.75, metallic = 0.1 })

local cube = world:primitive("box", { size = { 1.4, 1.4, 1.4 } })
cube:pos(0, 1.1, 0):material({ color = "#7aa2f7", roughness = 0.25, metallic = 0.6 })

world:particles({
    origin = { 0, 1.2, 0 },
    rate = 24,
    capacity = 256,
    shape = "soft",
    blend = "additive",
})

local angle = 0
time.every(16, function()
    angle += 0.02
    cube:rot(0, angle, 0)
end)

ui.window({
    kind = "toplevel",
    title = "hati 3D scene demo",
    width = 960,
    height = 600,
    scene = world,
}, function()
    return ui.column({
        width = "100%",
        height = "100%",
        padding = 16,
        align = "start",
    }, {
        ui.box({
            padding_x = 12,
            padding_y = 6,
            radius = 8,
            background = "#0f111acc",
            border = { width = 1, color = "#ffffff20" },
        }, {
            ui.text("3D Scene: Procedural Sky + Bloom + Particles", {
                font_size = 13,
                color = "#e0e6f8",
            }),
        }),
    })
end)

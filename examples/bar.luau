--!strict

local state = require("@hati/state")
local time = require("@hati/time")
local ui = require("@hati/ui")

local clock_text = state.signal(os.date("%H:%M:%S") :: string)

time.every(1000, function()
    clock_text:set(os.date("%H:%M:%S") :: string)
end)

ui.window({
    kind = "layer",
    layer = "top",
    anchor = { "top", "left", "right" },
    height = 38,
    exclusive_zone = 38,
    namespace = "hati-bar",
}, function()
    return ui.row({
        width = "100%",
        height = "100%",
        padding_x = 16,
        align = "center",
        justify = "space_between",
        background = "#14161ef0",
        border = { width = 1, color = "#ffffff18" },
    }, {
        ui.text("hati", {
            font_size = 14,
            weight = 700,
            color = "#89b4fa",
        }),
        ui.text(clock_text:get(), {
            font_size = 13,
            color = "#cdd6f4",
        }),
    })
end)

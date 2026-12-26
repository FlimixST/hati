--!strict

local ui = require("@hati/ui")
local tokens = require("@hati/m3e/tokens")

export type ItemId = string | number
export type ButtonSize = "xs" | "s" | "m" | "l" | "xl"

local common = {}

common.CLOSE_SVG = [[<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#ffffff" d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>]]

common.EMPTY_INTERACTION = {
    hovered = false,
    hovered_within = false,
    pressed = false,
    dragging = false,
    focused = false,
    focus_visible = false,
    ripple = nil,
} :: ui.Interaction

function common.resolve_color(theme: tokens.Theme, value: ui.Color?): ui.Color?
    if value == nil then
        return nil
    end
    if type(value) == "string" then
        local c = (theme.colors :: { [string]: any })[value]
        if c ~= nil then
            return c
        end
    end
    return value
end

function common.resolve_radius(theme: tokens.Theme, value: (ui.Radii | string)?): ui.Radii?
    if value == nil then
        return nil
    end
    if type(value) == "string" then
        local r = (theme.shape :: { [string]: any })[value]
        if r ~= nil then
            return r
        end
        return nil
    end
    return value
end

function common.state_alpha(theme: tokens.Theme, inter: ui.Interaction, disabled: boolean): number
    if disabled then
        return 0
    end
    if inter.pressed then
        return theme.state.pressed
    end
    if inter.focus_visible then
        return theme.state.focus
    end
    if inter.hovered then
        return theme.state.hover
    end
    return 0
end

function common.state_layer_bg(
    theme: tokens.Theme,
    key: string,
    base: ui.Color,
    content: ui.Color,
    inter: ui.Interaction,
    disabled: boolean
): ui.Color
    local target = common.state_alpha(theme, inter, disabled)
    local alpha = ui.spring(key .. ":state", target, theme.motion.fast_effects)
    if alpha > 0.001 then
        return ui.blend(base, content, alpha)
    end
    return base
end

function common.focus_ring(theme: tokens.Theme): ui.FocusRing
    return {
        color = theme.colors.secondary,
        width = 2,
        offset = 2,
    }
end

function common.button_size(size: ButtonSize?): any
    local s = size or "s"
    if s == "xs" then return tokens.button.xs end
    if s == "m" then return tokens.button.m end
    if s == "l" then return tokens.button.l end
    if s == "xl" then return tokens.button.xl end
    return tokens.button.s
end

function common.render_icon(
    theme: tokens.Theme,
    src: ui.IconSource,
    size: number,
    col: ui.Color
): ui.Node
    if type(src) == "table" then
        return ui.icon({
            glyph = src.glyph,
            font = src.font or theme.icon_font or theme.font,
        }, {
            size = size,
            color = col,
        })
    end
    return ui.icon(src, {
        size = size,
        color = col,
    })
end

function common.normalize_children(children: any): { ui.Node }
    if children == nil then
        return {}
    end
    if type(children) == "table" and (children :: any).kind ~= nil then
        return { children :: ui.Node }
    end
    if type(children) == "table" then
        return children :: { ui.Node }
    end
    return {}
end

function common.modal_overlay(
    theme: tokens.Theme,
    key: string,
    open: boolean,
    on_dismiss: (() -> ())?,
    align: string?,
    justify: string?,
    build: (alpha: number, progress: number) -> ui.Node
): ui.Node?
    local progress = ui.spring(key .. ":open", if open then 1 else 0, theme.motion.fast_spatial)
    if not open and progress <= 0.01 then
        return nil
    end
    local alpha = math.clamp(progress, 0, 1)
    local content = build(alpha, progress)

    local scrim = ui.box({
        key = key .. ":scrim",
        position = "absolute",
        top = 0,
        left = 0,
        width = "100%",
        height = "100%",
        background = ui.with_alpha(theme.colors.scrim, 0.32 * alpha),
        interactive = on_dismiss ~= nil,
        on_click = on_dismiss,
    })

    local root = ui.stack({
        key = key .. ":root",
        position = "absolute",
        top = 0,
        left = 0,
        width = "100%",
        height = "100%",
        align = align or "center",
        justify = justify or "center",
    }, {
        scrim,
        content,
    })

    ui.overlay(root)
    return nil
end

return common

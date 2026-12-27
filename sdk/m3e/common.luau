--!strict

local ui = require("@hati/ui")
local color = require("./color")
local tokens = require("./tokens")

export type ItemId = string | number
export type ButtonSize = "xs" | "s" | "m" | "l" | "xl"
export type Align = "start" | "center" | "end" | "stretch" | "baseline"
export type Justify = "start" | "center" | "end" | "space_between" | "space_around" | "space_evenly"

export type Interaction = {
    hovered: boolean?,
    pressed: boolean?,
    focused: boolean?,
    focus_visible: boolean?,
    dragged: boolean?,
}

export type IconSource = string | { glyph: string, font: string? }

local common = {}

common.CLOSE_SVG = [[<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#ffffff" d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>]]

common.EMPTY_INTERACTION = {
    hovered = false,
    pressed = false,
    focused = false,
    focus_visible = false,
    dragged = false,
} :: Interaction

function common.resolve_color(theme: tokens.Theme, value: ui.Color?): ui.Color?
    if value == nil then
        return nil
    end
    if type(value) == "string" then
        local c = theme.colors[value]
        if c ~= nil then
            return c
        end
    end
    return value
end

function common.resolve_radius(theme: tokens.Theme, value: (ui.Radius | string)?): ui.Radius?
    if value == nil then
        return nil
    end
    if type(value) == "string" then
        return theme.shape[value]
    end
    return value
end

function common.with_alpha(value: ui.Color, alpha: number): color.RGBA
    return color.with_alpha(value, alpha)
end

function common.blend(base: ui.Color, overlay: ui.Color, alpha: number): color.RGBA
    return color.blend(base, overlay, alpha)
end

function common.state_alpha(theme: tokens.Theme, inter: Interaction?, disabled: boolean?): number
    if disabled or inter == nil then
        return 0
    end
    if inter.dragged then
        return theme.state.dragged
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
    inter: Interaction?,
    disabled: boolean?
): ui.Color
    local target = common.state_alpha(theme, inter, disabled)
    local alpha = ui.spring(key .. ":state", target, theme.motion.fast_effects)
    if alpha > 0.001 then
        return color.blend(base, content, alpha)
    end
    return base
end

function common.focus_ring(theme: tokens.Theme): ui.BorderSpec
    return {
        color = theme.colors.secondary,
        width = 2,
    }
end

function common.button_size(size: ButtonSize?): typeof(tokens.button.s)
    local s = size or "s"
    if s == "xs" then
        return tokens.button.xs
    elseif s == "m" then
        return tokens.button.m
    elseif s == "l" then
        return tokens.button.l
    elseif s == "xl" then
        return tokens.button.xl
    end
    return tokens.button.s
end

function common.render_icon(
    theme: tokens.Theme,
    src: IconSource,
    size: number,
    col: ui.Color
): ui.Node
    if type(src) == "table" then
        return ui.text(src.glyph, {
            font = src.font or theme.icon_font or theme.font,
            font_size = size,
            line_height = size,
            color = col,
        })
    end
    return ui.svg(src, {
        width = size,
        height = size,
        tint = col,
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
    align: Align?,
    justify: Justify?,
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
        background = color.with_alpha(theme.colors.scrim, 0.32 * alpha),
        on_click = if on_dismiss ~= nil
            then function(_x: number, _y: number)
                on_dismiss()
            end
            else nil,
    })

    return ui.stack({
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
end

return common

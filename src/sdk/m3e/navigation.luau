--!strict

local ui = require("@hati/ui")
local tokens = require("@hati/m3e/tokens")
local common = require("@hati/m3e/common")

export type ItemId = common.ItemId

export type NavigationItem = {
    id: ItemId?,
    key: string?,
    selected: boolean?,
    label: string?,
    icon: string?,
    glyph: string?,
    on_click: (() -> ())?,
}

export type NavigationBarProps = {
    theme: tokens.Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: number?,
    width: (number | string)?,
}

export type NavigationRailProps = {
    theme: tokens.Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: (number | string)?,
    width: (number | string)?,
    header: ui.Node?,
}

export type TabsProps = {
    theme: tokens.Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: number?,
    width: (number | string)?,
    divider: boolean?,
    background: ui.Color?,
    opacity: number?,
}

export type TopAppBarProps = {
    theme: tokens.Theme?,
    key: string?,
    title: string?,
    subtitle: string?,
    centered: boolean?,
    scrolled: boolean?,
    height: number?,
    leading: ui.Node?,
    actions: ui.Children?,
}

export type FloatingToolbarProps = {
    theme: tokens.Theme?,
    key: string?,
    variant: ("standard" | "vibrant")?,
    orientation: ("horizontal" | "vertical")?,
    gap: number?,
}

export type DockedToolbarProps = {
    theme: tokens.Theme?,
    key: string?,
    variant: ("standard" | "vibrant")?,
    width: (number | string)?,
    height: number?,
    padding_x: number?,
    gap: number?,
    justify: string?,
}

type NavSpec = {
    indicator_width: number,
    indicator_height: number,
    icon_size: number,
}

local navigation = {}

local function nav_item_content(
    theme: tokens.Theme,
    item: NavigationItem,
    ikey: string,
    selected: boolean,
    spec: NavSpec
): { ui.Node }
    local ind_w = ui.spring(ikey .. ":w", if selected then spec.indicator_width else 0, theme.motion.fast_spatial)
    local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant
    local lbl_c = if selected then theme.colors.on_surface else theme.colors.on_surface_variant
    local lspec = if selected then theme.typography.label_medium_emphasized else theme.typography.label_medium

    local pill_kids: { ui.Node } = {}
    if ind_w > 1 then
        pill_kids[#pill_kids + 1] = ui.box({
            position = "absolute",
            width = ind_w,
            height = spec.indicator_height,
            background = theme.colors.secondary_container,
            radius = spec.indicator_height * 0.5,
        })
    end
    if item.icon then
        pill_kids[#pill_kids + 1] = ui.icon(item.icon, { size = spec.icon_size, color = fg })
    elseif item.glyph then
        pill_kids[#pill_kids + 1] = ui.text(item.glyph, { font_size = 18, color = fg, font = theme.font })
    end

    local kids: { ui.Node } = {
        ui.box({
            width = spec.indicator_width,
            height = spec.indicator_height,
            align = "center",
            justify = "center",
        }, pill_kids),
    }
    if item.label then
        kids[#kids + 1] = ui.text(item.label, {
            font_size = lspec.size,
            line_height = lspec.line_height,
            color = lbl_c,
            font = theme.font,
        })
    end
    return kids
end

function navigation.top_app_bar(theme: tokens.Theme, props: TopAppBarProps?): ui.Node
    local p: TopAppBarProps = props or {}
    local title_spec = theme.typography.title_large
    local sub_spec = theme.typography.body_small
    local title_block = ui.column({
        flex_grow = 1,
        align = if p.centered then "center" else "start",
        justify = "center",
    }, {
        ui.text(p.title or "", {
            font_size = title_spec.size,
            line_height = title_spec.line_height,
            color = theme.colors.on_surface,
            font = theme.font,
        }),
        if p.subtitle then ui.text(p.subtitle, {
            font_size = sub_spec.size,
            line_height = sub_spec.line_height,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        }) else nil,
    })

    local kids: { ui.Node } = {}
    if p.leading then
        kids[#kids + 1] = p.leading
    end
    kids[#kids + 1] = title_block
    if p.actions then
        kids[#kids + 1] = ui.row({ gap = 4, align = "center" }, p.actions)
    end

    return ui.row({
        width = "100%",
        height = p.height or tokens.top_app_bar.height,
        padding_x = tokens.top_app_bar.padding_x,
        gap = tokens.top_app_bar.gap,
        align = "center",
        background = if p.scrolled then theme.colors.surface_container else theme.colors.surface,
    }, kids)
end

function navigation.navigation_bar(theme: tokens.Theme, props: NavigationBarProps?): ui.Node
    local p: NavigationBarProps = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_nb")
    local children: { ui.Node } = {}

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local kids = nav_item_content(theme, item, ikey, selected, tokens.navigation_bar)

        children[#children + 1] = ui.column({
            key = ikey,
            flex_grow = 1,
            height = "100%",
            align = "center",
            justify = "center",
            gap = 4,
            focusable = true,
            interactive = true,
            on_click = function()
                if item.on_click then
                    item.on_click()
                elseif p.on_select then
                    p.on_select(if item.id ~= nil then item.id else i)
                end
            end,
        }, kids)
    end

    return ui.row({
        width = p.width or "100%",
        height = p.height or tokens.navigation_bar.height,
        background = theme.colors.surface_container,
        align = "center",
    }, children)
end

function navigation.navigation_rail(theme: tokens.Theme, props: NavigationRailProps?): ui.Node
    local p: NavigationRailProps = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_nr")
    local children: { ui.Node } = {}

    if p.header then
        children[#children + 1] = p.header
    end

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local kids = nav_item_content(theme, item, ikey, selected, tokens.navigation_rail)

        children[#children + 1] = ui.column({
            key = ikey,
            width = "100%",
            align = "center",
            justify = "center",
            gap = 4,
            padding_y = 6,
            focusable = true,
            interactive = true,
            on_click = function()
                if item.on_click then
                    item.on_click()
                elseif p.on_select then
                    p.on_select(if item.id ~= nil then item.id else i)
                end
            end,
        }, kids)
    end

    return ui.column({
        width = p.width or tokens.navigation_rail.width,
        height = p.height or "100%",
        padding_y = 12,
        gap = 8,
        align = "center",
        background = theme.colors.surface,
    }, children)
end

function navigation.tabs(theme: tokens.Theme, props: TabsProps?): ui.Node
    local p: TabsProps = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_tabs")
    local height = p.height or tokens.tabs.height
    local show_divider = p.divider ~= false
    local children: { ui.Node } = {}

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local inter = ui.interaction(ikey)
        local hover_a = ui.spring(
            ikey .. ":ha",
            common.state_alpha(theme, inter, false),
            theme.motion.fast_effects
        )
        local ind_h = ui.spring(
            ikey .. ":h",
            if selected then tokens.tabs.indicator_height else 0,
            theme.motion.fast_spatial
        )
        local fg = if selected then theme.colors.primary else theme.colors.on_surface_variant
        local tspec = theme.typography.title_small
        local bg: ui.Color? = if hover_a > 0.002 then ui.with_alpha(fg, hover_a) else nil

        local label_node = ui.text(item.label or "", {
            font_size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = theme.font,
        })
        local content: ui.Node = if item.icon
            then ui.row({ gap = 6, align = "center", justify = "center" }, {
                ui.icon(item.icon, { size = 18, color = fg }),
                label_node,
            })
            else label_node

        local tab_layers: { ui.Node } = { content }
        if ind_h > 0.2 then
            tab_layers[#tab_layers + 1] = ui.box({
                position = "absolute",
                bottom = 0,
                width = "60%",
                height = ind_h,
                background = theme.colors.primary,
                radius = { 3, 3, 0, 0 },
            })
        end

        children[#children + 1] = ui.stack({
            key = ikey,
            flex_grow = 1,
            height = height,
            align = "center",
            justify = "center",
            background = bg,
            radius = { 8, 8, 0, 0 },
            ripple_color = fg,
            focusable = true,
            interactive = true,
            on_click = function()
                if item.on_click then
                    item.on_click()
                elseif p.on_select then
                    p.on_select(if item.id ~= nil then item.id else i)
                end
            end,
        }, tab_layers)
    end

    local rows: { ui.Node } = {
        ui.row({ width = "100%", background = p.background }, children),
    }
    if show_divider then
        rows[#rows + 1] = ui.box({ width = "100%", height = 1, background = theme.colors.outline_variant })
    end

    return ui.column({
        width = p.width or "100%",
        opacity = p.opacity,
    }, rows)
end

function navigation.floating_toolbar(theme: tokens.Theme, props: FloatingToolbarProps?, children: ui.Children?): ui.Node
    local p: FloatingToolbarProps = props or {}
    local vibrant = p.variant == "vibrant"
    local vertical = p.orientation == "vertical"
    local bg = if vibrant then theme.colors.primary_container else theme.colors.surface_container
    local bar_props: ui.BoxProps = {
        key = p.key,
        padding = tokens.floating_toolbar.padding,
        gap = p.gap or tokens.floating_toolbar.gap,
        align = "center",
        justify = "center",
        background = bg,
        radius = tokens.floating_toolbar.radius,
        shadow = { blur = 14, offset_y = 4, color = { 0, 0, 0, 72 } },
    }
    if vertical then
        return ui.column(bar_props, children)
    end
    return ui.row(bar_props, children)
end

function navigation.docked_toolbar(theme: tokens.Theme, props: DockedToolbarProps?, children: ui.Children?): ui.Node
    local p: DockedToolbarProps = props or {}
    local vibrant = p.variant == "vibrant"
    local bg = if vibrant then theme.colors.primary_container else theme.colors.surface_container
    return ui.row({
        key = p.key,
        width = p.width or "100%",
        height = p.height or tokens.docked_toolbar.height,
        padding_x = p.padding_x or tokens.docked_toolbar.padding_x,
        gap = p.gap or tokens.docked_toolbar.min_gap,
        align = "center",
        justify = p.justify or "space_between",
        background = bg,
    }, children)
end

return navigation

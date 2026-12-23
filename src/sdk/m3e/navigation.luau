--!strict

local _, req = ...
local ui = req("@hati/ui")
local tokens = req("@hati/m3e/tokens")

local navigation = {}

function navigation.top_app_bar(theme: any, props: any): any
    local p = props or {}
    local title_spec = theme.typography.title_large
    local sub_spec = theme.typography.body_small
    local title_block = ui.column({
        flex_grow = 1,
        align = if p.centered then "center" else "start",
        justify = "center",
    }, {
        ui.text(p.title or "", {
            size = title_spec.size,
            line_height = title_spec.line_height,
            color = theme.colors.on_surface,
            font = theme.font,
        }),
        if p.subtitle then ui.text(p.subtitle, {
            size = sub_spec.size,
            line_height = sub_spec.line_height,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        }) else nil,
    })

    local kids = {}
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
        bg = if p.scrolled then theme.colors.surface_container else theme.colors.surface,
    }, kids)
end

function navigation.navigation_bar(theme: any, props: any): any
    local p = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_nb")
    local children = {}

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local ind_w = ui.spring(ikey .. ":w", if selected then tokens.navigation_bar.indicator_width else 0, theme.motion.fast_spatial)
        local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant
        local lbl_c = if selected then theme.colors.on_surface else theme.colors.on_surface_variant
        local lspec = if selected then theme.typography.label_medium_emphasized else theme.typography.label_medium

        local pill_kids = {}
        if ind_w > 1 then
            pill_kids[#pill_kids + 1] = ui.box({
                position = "absolute",
                width = ind_w,
                height = tokens.navigation_bar.indicator_height,
                bg = theme.colors.secondary_container,
                radius = tokens.navigation_bar.indicator_height * 0.5,
            })
        end
        if item.icon then
            pill_kids[#pill_kids + 1] = ui.icon(item.icon, { size = tokens.navigation_bar.icon_size, tint = fg })
        elseif item.glyph then
            pill_kids[#pill_kids + 1] = ui.text(item.glyph, { size = 18, color = fg, font = theme.font })
        end
        local pill = ui.box({
            width = tokens.navigation_bar.indicator_width,
            height = tokens.navigation_bar.indicator_height,
            align = "center",
            justify = "center",
        }, pill_kids)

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
                    p.on_select(item.id or i)
                end
            end,
        }, {
            pill,
            if item.label then ui.text(item.label, {
                size = lspec.size,
                line_height = lspec.line_height,
                color = lbl_c,
                font = theme.font,
            }) else nil,
        })
    end

    return ui.row({
        width = "100%",
        height = p.height or tokens.navigation_bar.height,
        bg = theme.colors.surface_container,
        align = "center",
    }, children)
end

function navigation.navigation_rail(theme: any, props: any): any
    local p = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_nr")
    local children = {}

    if p.header then
        children[#children + 1] = p.header
    end

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local ind_w = ui.spring(ikey .. ":w", if selected then tokens.navigation_rail.indicator_width else 0, theme.motion.fast_spatial)
        local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant
        local lspec = if selected then theme.typography.label_medium_emphasized else theme.typography.label_medium

        local rail_pill_kids = {}
        if ind_w > 1 then
            rail_pill_kids[#rail_pill_kids + 1] = ui.box({
                position = "absolute",
                width = ind_w,
                height = tokens.navigation_rail.indicator_height,
                bg = theme.colors.secondary_container,
                radius = tokens.navigation_rail.indicator_height * 0.5,
            })
        end
        if item.icon then
            rail_pill_kids[#rail_pill_kids + 1] = ui.icon(item.icon, { size = tokens.navigation_rail.icon_size, tint = fg })
        elseif item.glyph then
            rail_pill_kids[#rail_pill_kids + 1] = ui.text(item.glyph, { size = 18, color = fg, font = theme.font })
        end

        local rail_kids = {
            ui.box({
                width = tokens.navigation_rail.indicator_width,
                height = tokens.navigation_rail.indicator_height,
                align = "center",
                justify = "center",
            }, rail_pill_kids),
        }
        if item.label then
            rail_kids[#rail_kids + 1] = ui.text(item.label, {
                size = lspec.size,
                line_height = lspec.line_height,
                color = if selected then theme.colors.on_surface else theme.colors.on_surface_variant,
                font = theme.font,
            })
        end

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
                    p.on_select(item.id or i)
                end
            end,
        }, rail_kids)
    end

    return ui.column({
        width = p.width or tokens.navigation_rail.width,
        height = p.height or "100%",
        padding_y = 12,
        gap = 8,
        align = "center",
        bg = theme.colors.surface,
    }, children)
end

function navigation.tabs(theme: any, props: any): any
    local p = props or {}
    local items = p.items or {}
    local base_key = p.key or ui.next_key("m3_tabs")
    local height = p.height or tokens.tabs.height
    local show_divider = p.divider ~= false
    local children = {}

    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local inter = ui.interaction(ikey)
        local hover_a = ui.spring(
            ikey .. ":ha",
            if inter.pressed then 0.12 elseif inter.hovered then 0.08 else 0,
            theme.motion.fast_effects
        )
        local ind_h = ui.spring(
            ikey .. ":h",
            if selected then tokens.tabs.indicator_height else 0,
            theme.motion.fast_spatial
        )
        local fg = if selected then theme.colors.primary else theme.colors.on_surface_variant
        local tspec = theme.typography.title_small
        local bg: any = nil
        if hover_a > 0.002 then
            bg = { fg[1], fg[2], fg[3], math.floor(hover_a * 255 + 0.5) }
        end

        local label_node = ui.text(item.label or "", {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = theme.font,
        })
        local content: any = if item.icon
            then ui.row({ gap = 6, align = "center", justify = "center" }, {
                ui.icon(item.icon, { size = 18, tint = fg }),
                label_node,
            })
            else label_node

        local tab_layers: { any } = { content }
        if ind_h > 0.2 then
            tab_layers[#tab_layers + 1] = ui.box({
                position = "absolute",
                bottom = 0,
                width = "60%",
                height = ind_h,
                bg = theme.colors.primary,
                radii = { 3, 3, 0, 0 },
            })
        end

        children[#children + 1] = ui.stack({
            key = ikey,
            flex_grow = 1,
            height = height,
            align = "center",
            justify = "center",
            bg = bg,
            radii = { 8, 8, 0, 0 },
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

    local rows: { any } = {
        ui.row({ width = "100%", bg = p.bg }, children),
    }
    if show_divider then
        rows[#rows + 1] = ui.box({ width = "100%", height = 1, bg = theme.colors.outline_variant })
    end

    return ui.column({
        width = p.width or "100%",
        opacity = p.opacity,
    }, rows)
end

function navigation.floating_toolbar(theme: any, props: any?, children: any?): any
    local p = props or {}
    local vibrant = p.variant == "vibrant"
    local vertical = p.orientation == "vertical"
    local bg = if vibrant then theme.colors.primary_container else theme.colors.surface_container
    local container = if vertical then ui.column else ui.row
    return container({
        key = p.key,
        padding = tokens.floating_toolbar.padding,
        gap = p.gap or tokens.floating_toolbar.gap,
        align = "center",
        justify = "center",
        bg = bg,
        radius = tokens.floating_toolbar.radius,
        shadow = { blur = 14, offset_y = 4, color = { 0, 0, 0, 72 } },
    }, children)
end

function navigation.docked_toolbar(theme: any, props: any?, children: any?): any
    local p = props or {}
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
        bg = bg,
    }, children)
end

return navigation

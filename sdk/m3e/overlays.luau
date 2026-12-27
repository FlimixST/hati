--!strict

local ui = require("@hati/ui")
local state = require("@hati/state")
local tokens = require("./tokens")
local common = require("./common")

export type MenuItemProps = {
    key: string?,
    label: string?,
    icon: common.IconSource?,
    trailing_text: string?,
    selected: boolean?,
    disabled: boolean?,
    divider: boolean?,
    on_click: (() -> ())?,
}

export type MenuProps = {
    key: string?,
    theme: tokens.Theme?,
    open: boolean?,
    variant: ("standard" | "vibrant")?,
    segmented: boolean?,
    x: number?,
    y: number?,
    min_width: number?,
    max_width: number?,
    items: { MenuItemProps }?,
    sections: { { MenuItemProps } }?,
    on_dismiss: (() -> ())?,
}

export type DialogProps = {
    theme: tokens.Theme?,
    key: string?,
    open: boolean?,
    icon: common.IconSource?,
    icon_color: ui.Color?,
    title: string?,
    title_font: string?,
    body: (string | ui.Node)?,
    actions: { ui.Node? }?,
    width: ui.Dimension?,
    background: ui.Color?,
    on_dismiss: (() -> ())?,
}

export type BottomSheetProps = {
    theme: tokens.Theme?,
    key: string?,
    open: boolean?,
    gap: number?,
    children: { ui.Node? }?,
    on_dismiss: (() -> ())?,
}

export type SnackbarProps = {
    theme: tokens.Theme?,
    key: string?,
    open: boolean?,
    message: string?,
    action_label: string?,
    on_action: (() -> ())?,
}

export type TooltipProps = {
    theme: tokens.Theme?,
    key: string?,
    text: string?,
    child: ui.Node?,
}

export type RichTooltipProps = {
    theme: tokens.Theme?,
    key: string?,
    open: boolean?,
    title: string?,
    body: string?,
    action_label: string?,
    max_width: number?,
    offset_x: number?,
    offset_y: number?,
    child: ui.Node?,
    on_action: (() -> ())?,
}

local overlays = {}

local hover_signals: { [string]: state.Signal<boolean> } = {}

local function get_hover(key: string): state.Signal<boolean>
    local sig = hover_signals[key]
    if sig == nil then
        sig = state.signal(false)
        hover_signals[key] = sig
    end
    return sig
end

local function hover_stack(key: string, child: ui.Node?, popup: ui.Node?): ui.Node
    local stack_kids: { ui.Node? } = {}
    if child ~= nil then
        stack_kids[#stack_kids + 1] = child
    end
    if popup ~= nil then
        stack_kids[#stack_kids + 1] = popup
    end
    return ui.stack({
        key = key,
        on_hover = function(h: boolean)
            get_hover(key):set(h)
        end,
    }, stack_kids)
end

function overlays.dialog(theme: tokens.Theme, props: DialogProps?): ui.Node?
    local p: DialogProps = props or {}
    local key = p.key or "m3_dlg"
    local open = p.open == true

    return common.modal_overlay(theme, key, open, p.on_dismiss, "center", "center", function(alpha: number, _progress: number)
        local tspec = theme.typography.headline_small
        local bspec = theme.typography.body_medium

        local content_kids: { ui.Node? } = {}
        local icon_c = common.resolve_color(theme, p.icon_color) or theme.colors.secondary
        if p.icon ~= nil and p.title ~= nil then
            content_kids[#content_kids + 1] = ui.column({
                align = "center",
                gap = 12,
            }, {
                common.render_icon(theme, p.icon, 28, icon_c),
                ui.text(p.title, {
                    font_size = tspec.size,
                    line_height = tspec.line_height,
                    weight = tspec.weight,
                    color = theme.colors.on_surface,
                    font = p.title_font or theme.font,
                }),
            })
        elseif p.icon ~= nil then
            content_kids[#content_kids + 1] = ui.box({ align = "center" }, {
                common.render_icon(theme, p.icon, 28, icon_c),
            })
        elseif p.title ~= nil then
            content_kids[#content_kids + 1] = ui.text(p.title, {
                font_size = tspec.size,
                line_height = tspec.line_height,
                weight = tspec.weight,
                color = theme.colors.on_surface,
                font = p.title_font or theme.font,
            })
        end
        if p.body ~= nil then
            content_kids[#content_kids + 1] = if type(p.body) == "string"
                then ui.text(p.body, {
                    font_size = bspec.size,
                    line_height = bspec.line_height,
                    weight = bspec.weight,
                    wrap = true,
                    color = theme.colors.on_surface_variant,
                    font = theme.font,
                })
                else p.body :: ui.Node
        end
        if p.actions ~= nil then
            content_kids[#content_kids + 1] = ui.row({
                justify = "end",
                gap = 8,
                margin_top = 8,
            }, p.actions)
        end

        local card_bg = common.resolve_color(theme, p.background) or theme.colors.surface_container_high
        return ui.column({
            key = key .. ":card",
            width = p.width,
            min_width = tokens.dialog.min_width,
            max_width = tokens.dialog.max_width,
            align = "stretch",
            padding = tokens.dialog.padding,
            gap = tokens.dialog.gap,
            margin_top = (1 - alpha) * 16,
            opacity = alpha,
            background = card_bg,
            border = {
                width = 1,
                color = common.with_alpha(theme.colors.outline_variant, 0.45),
            },
            radius = tokens.dialog.radius,
            shadow = { blur = 24, offset_y = 10, color = { 0, 0, 0, (120 / 255) * alpha } },
        }, content_kids)
    end)
end

function overlays.bottom_sheet(theme: tokens.Theme, props: BottomSheetProps?): ui.Node?
    local p: BottomSheetProps = props or {}
    local key = p.key or "m3_bs"
    local open = p.open == true

    return common.modal_overlay(theme, key, open, p.on_dismiss, "center", "end", function(alpha: number, _progress: number)
        local sheet_kids: { ui.Node? } = {
            ui.box({ width = "100%", align = "center", padding_bottom = 12 }, {
                ui.box({
                    width = tokens.bottom_sheet.handle_width,
                    height = tokens.bottom_sheet.handle_height,
                    background = common.with_alpha(theme.colors.on_surface_variant, 0.4),
                    radius = 2,
                }),
            }),
        }
        for _, ch in ipairs(common.normalize_children(p.children)) do
            sheet_kids[#sheet_kids + 1] = ch
        end

        return ui.column({
            key = key .. ":sheet",
            width = "100%",
            padding = tokens.bottom_sheet.padding,
            gap = p.gap or 12,
            margin_bottom = -(1 - alpha) * 64,
            opacity = alpha,
            background = theme.colors.surface_container_low,
            radius = { tokens.bottom_sheet.radius, tokens.bottom_sheet.radius, 0, 0 },
            shadow = { blur = 18, offset_y = -4, color = { 0, 0, 0, (80 / 255) * alpha } },
        }, sheet_kids)
    end)
end

local function split_menu_groups(items: { MenuItemProps }, sections: { { MenuItemProps } }?): { { MenuItemProps } }
    if sections ~= nil then
        return sections
    end
    local groups: { { MenuItemProps } } = {}
    local cur: { MenuItemProps } = {}
    for _, item in ipairs(items) do
        if item.divider then
            if #cur > 0 then
                groups[#groups + 1] = cur
                cur = {}
            end
        else
            cur[#cur + 1] = item
        end
    end
    if #cur > 0 then
        groups[#groups + 1] = cur
    end
    return groups
end

function overlays.menu(theme: tokens.Theme, props: MenuProps?): ui.Node?
    local p: MenuProps = props or {}
    local key = p.key or "m3_menu"
    local open = p.open == true
    local progress = ui.spring(key .. ":open", if open then 1 else 0, theme.motion.fast_spatial)
    if not open and progress <= 0.01 then
        return nil
    end
    local alpha = math.clamp(progress, 0, 1)
    local vibrant = p.variant == "vibrant"
    local segmented = p.segmented ~= false
    local tspec = theme.typography.label_large

    local group_bg = if vibrant then theme.colors.tertiary_container else theme.colors.surface_container_low
    local default_fg = if vibrant then theme.colors.on_tertiary_container else theme.colors.on_surface
    local default_icon = if vibrant then theme.colors.on_tertiary_container else theme.colors.on_surface_variant
    local active_bg = if vibrant then theme.colors.tertiary else theme.colors.secondary_container
    local active_fg = if vibrant then theme.colors.on_tertiary else theme.colors.on_secondary_container

    local groups = split_menu_groups(p.items or {}, p.sections)
    local group_count = #groups
    local panel_children: { ui.Node? } = {}
    local item_idx = 0

    for g_idx, group in ipairs(groups) do
        local rows: { ui.Node? } = {}
        for _, item in ipairs(group) do
            item_idx += 1
            local ikey = item.key or (key .. ":i:" .. tostring(item_idx))
            local disabled = item.disabled == true
            local selected = item.selected == true
            local hovered = get_hover(ikey):get()
            local fg = if disabled
                then common.with_alpha(default_fg, theme.state.disabled_content)
                elseif selected then active_fg
                else default_fg
            local ic_c = if disabled
                then common.with_alpha(default_fg, theme.state.disabled_content)
                elseif selected then active_fg
                else default_icon
            local sa = if not disabled and hovered then theme.state.hover else 0
            local bg: ui.Color = if selected
                then active_bg
                elseif sa > 0 then common.with_alpha(default_fg, sa)
                else { 0, 0, 0, 0 }

            local row_kids: { ui.Node? } = {}
            if item.icon ~= nil then
                row_kids[#row_kids + 1] = common.render_icon(theme, item.icon, 20, ic_c)
            end
            row_kids[#row_kids + 1] = ui.text(item.label or "", {
                style = { flex_grow = 1 },
                font_size = tspec.size,
                line_height = tspec.line_height,
                weight = if selected then theme.typography.label_large_emphasized.weight else tspec.weight,
                color = fg,
                font = if selected then (theme.font_emphasized or theme.font) else theme.font,
            })
            if item.trailing_text ~= nil then
                row_kids[#row_kids + 1] = ui.text(item.trailing_text, {
                    font_size = theme.typography.label_medium.size,
                    weight = theme.typography.label_medium.weight,
                    color = ic_c,
                    font = theme.font,
                })
            end

            rows[#rows + 1] = ui.row({
                key = ikey,
                width = "100%",
                height = tokens.menu.item_height,
                padding_x = tokens.menu.padding_x,
                gap = 12,
                align = "center",
                background = bg,
                radius = if selected then tokens.menu.active_radius else tokens.menu.item_radius,
                cursor = if not disabled then "pointer" else "default",
                on_hover = if not disabled then function(h: boolean)
                    get_hover(ikey):set(h)
                end else nil,
                on_click = if not disabled then function(_x: number, _y: number)
                    if item.on_click ~= nil then
                        item.on_click()
                    end
                    if p.on_dismiss ~= nil then
                        p.on_dismiss()
                    end
                end else nil,
            }, row_kids)
        end

        if segmented then
            local out_r = tokens.menu.segmented_radius
            local in_r = tokens.menu.group_radius
            local radius: ui.Radius = if group_count == 1
                then out_r
                elseif g_idx == 1 then { out_r, out_r, in_r, in_r }
                elseif g_idx == group_count then { in_r, in_r, out_r, out_r }
                else in_r
            panel_children[#panel_children + 1] = ui.column({
                width = "100%",
                padding = tokens.menu.group_padding,
                background = group_bg,
                radius = radius,
                shadow = { blur = 10, offset_y = 3, color = { 0, 0, 0, (56 / 255) * alpha } },
            }, rows)
        else
            for _, row in ipairs(rows) do
                panel_children[#panel_children + 1] = row
            end
            if g_idx < group_count then
                panel_children[#panel_children + 1] = ui.box({
                    width = "100%",
                    height = 1,
                    margin_y = 4,
                    background = theme.colors.outline_variant,
                })
            end
        end
    end

    local panel = ui.column({
        key = key .. ":panel",
        position = "absolute",
        left = p.x or 16,
        top = (p.y or 56) - (1 - alpha) * 8,
        min_width = p.min_width or tokens.menu.min_width,
        max_width = p.max_width or tokens.menu.max_width,
        padding_y = if segmented then 0 else tokens.menu.padding_y,
        gap = if segmented then tokens.menu.group_gap else 0,
        opacity = alpha,
        background = if segmented then { 0, 0, 0, 0 } else theme.colors.surface_container,
        radius = if segmented then 0 else tokens.menu.radius,
        shadow = if segmented then nil else { blur = 12, offset_y = 4, color = { 0, 0, 0, (72 / 255) * alpha } },
    }, panel_children)

    local backdrop = ui.box({
        key = key .. ":backdrop",
        position = "absolute",
        top = 0,
        left = 0,
        width = "100%",
        height = "100%",
        on_click = if open and p.on_dismiss ~= nil then function(_x: number, _y: number)
            p.on_dismiss()
        end else nil,
    })

    return ui.stack({
        key = key .. ":root",
        position = "absolute",
        top = 0,
        left = 0,
        width = "100%",
        height = "100%",
    }, { backdrop, panel })
end

function overlays.snackbar(theme: tokens.Theme, props: SnackbarProps?): ui.Node?
    local p: SnackbarProps = props or {}
    local key = p.key or "m3_sb"
    local open = p.open == true
    local progress = ui.spring(key .. ":open", if open then 1 else 0, theme.motion.fast_spatial)
    if not open and progress <= 0.01 then
        return nil
    end
    local alpha = math.clamp(progress, 0, 1)
    local bspec = theme.typography.body_medium
    local lspec = theme.typography.label_large

    local bar = ui.row({
        key = key,
        min_height = tokens.snackbar.height,
        padding_x = tokens.snackbar.padding_x,
        gap = 16,
        margin_bottom = -(1 - alpha) * 20,
        opacity = alpha,
        align = "center",
        justify = "space_between",
        background = theme.colors.inverse_surface,
        radius = tokens.snackbar.radius,
        shadow = { blur = 12, offset_y = 4, color = { 0, 0, 0, (80 / 255) * alpha } },
    }, {
        ui.text(p.message or "", {
            font_size = bspec.size,
            line_height = bspec.line_height,
            weight = bspec.weight,
            color = theme.colors.inverse_on_surface,
            font = theme.font,
        }),
        if p.action_label ~= nil then ui.box({
            key = key .. ":act",
            padding_x = 8,
            padding_y = 6,
            radius = 4,
            cursor = "pointer",
            on_click = if p.on_action ~= nil then function(_x: number, _y: number)
                p.on_action()
            end else nil,
        }, {
            ui.text(p.action_label, {
                font_size = lspec.size,
                line_height = lspec.line_height,
                weight = lspec.weight,
                color = theme.colors.inverse_primary,
                font = theme.font,
            }),
        }) else nil,
    })

    return ui.box({
        key = key .. ":root",
        position = "absolute",
        top = 0,
        left = 0,
        width = "100%",
        height = "100%",
        align = "center",
        justify = "end",
        padding = 16,
    }, { bar })
end

function overlays.tooltip(theme: tokens.Theme, props: TooltipProps?): ui.Node
    local p: TooltipProps = props or {}
    local key = p.key or "m3_tip"
    local is_hovered = get_hover(key):get()
    local tspec = theme.typography.body_small

    local popup: ui.Node? = nil
    if is_hovered and p.text ~= nil then
        popup = ui.box({
            position = "absolute",
            top = -(tokens.tooltip.min_height + 6),
            left = 0,
            min_height = tokens.tooltip.min_height,
            max_width = tokens.tooltip.max_width,
            padding_x = tokens.tooltip.padding_x,
            padding_y = tokens.tooltip.padding_y,
            align = "center",
            justify = "center",
            background = theme.colors.inverse_surface,
            radius = tokens.tooltip.radius,
        }, {
            ui.text(p.text, {
                font_size = tspec.size,
                line_height = tspec.line_height,
                weight = tspec.weight,
                color = theme.colors.inverse_on_surface,
                font = theme.font,
            }),
        })
    end

    return hover_stack(key, p.child, popup)
end

function overlays.rich_tooltip(theme: tokens.Theme, props: RichTooltipProps?): ui.Node
    local p: RichTooltipProps = props or {}
    local key = p.key or "m3_rtip"
    local open = p.open == true or get_hover(key):get()
    local sub_spec = theme.typography.title_small
    local body_spec = theme.typography.body_medium
    local act_spec = theme.typography.label_large

    local tip_kids: { ui.Node? } = {}
    if p.title ~= nil then
        tip_kids[#tip_kids + 1] = ui.text(p.title, {
            font_size = sub_spec.size,
            line_height = sub_spec.line_height,
            weight = sub_spec.weight,
            color = theme.colors.on_surface_variant,
            font = theme.font_emphasized or theme.font,
        })
    end
    if p.body ~= nil then
        tip_kids[#tip_kids + 1] = ui.text(p.body, {
            font_size = body_spec.size,
            line_height = body_spec.line_height,
            weight = body_spec.weight,
            wrap = true,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        })
    end
    if p.action_label ~= nil then
        tip_kids[#tip_kids + 1] = ui.box({
            key = key .. ":act",
            padding_x = 8,
            padding_y = 4,
            radius = 8,
            cursor = "pointer",
            on_click = if p.on_action ~= nil then function(_x: number, _y: number)
                p.on_action()
            end else nil,
        }, {
            ui.text(p.action_label, {
                font_size = act_spec.size,
                line_height = act_spec.line_height,
                weight = act_spec.weight,
                color = theme.colors.primary,
                font = theme.font_emphasized or theme.font,
            }),
        })
    end

    local popup: ui.Node? = nil
    if open and #tip_kids > 0 then
        popup = ui.column({
            position = "absolute",
            top = p.offset_y or -108,
            left = p.offset_x or 0,
            max_width = p.max_width or tokens.rich_tooltip.max_width,
            padding_x = tokens.rich_tooltip.padding_x,
            padding_y = tokens.rich_tooltip.padding_y,
            gap = tokens.rich_tooltip.gap,
            background = theme.colors.surface_container,
            radius = tokens.rich_tooltip.radius,
            shadow = { blur = 10, offset_y = 3, color = { 0, 0, 0, 56 / 255 } },
        }, tip_kids)
    end

    return hover_stack(key, p.child, popup)
end

return overlays

--!strict

local ui = require("@hati/ui")
local state = require("@hati/state")
local tokens = require("./tokens")
local common = require("./common")

export type SearchItem = {
    id: common.ItemId?,
    key: string?,
    title: string?,
    subtitle: string?,
    leading: ui.Node?,
    trailing: ui.Node?,
    icon: common.IconSource?,
    height: number?,
    on_click: (() -> ())?,
}

export type SearchBarProps = {
    key: string?,
    theme: tokens.Theme?,
    value: string?,
    placeholder: string?,
    width: ui.Dimension?,
    expanded_width: number?,
    expanded: boolean?,
    height: number?,
    flex_grow: number?,
    padding_x: number?,
    gap: number?,
    font: string?,
    font_size: number?,
    background: ui.Color?,
    opacity: number?,
    radius: number?,
    elevation: number?,
    border_width: number?,
    border_color: ui.Color?,
    input_background: ui.Color?,
    input_height: number?,
    input_radius: number?,
    input_padding_x: number?,
    input_border_width: number?,
    input_border_color: ui.Color?,
    leading: ui.Node?,
    leading_icon: common.IconSource?,
    icon_size: number?,
    trailing: { ui.Node? }?,
    show_clear: boolean?,
    disabled: boolean?,
    auto_focus: boolean?,
    on_back: (() -> ())?,
    on_change: ((value: string) -> ())?,
    on_submit: ((value: string) -> ())?,
    on_escape: (() -> ())?,
    on_key: ((name: string, text: string?, mods: any) -> ())?,
}

export type SearchViewProps<T> = {
    key: string?,
    theme: tokens.Theme?,
    style: ("contained" | "divided")?,
    layout: ("docked" | "full_screen")?,
    open: boolean?,
    show_empty_results: boolean?,
    value: string?,
    placeholder: string?,
    width: ui.Dimension?,
    collapsed_width: number?,
    expanded_width: number?,
    height: ui.Dimension?,
    max_height: number?,
    item_height: number?,
    item_gap: number?,
    elevation: number?,
    font: string?,
    font_size: number?,
    leading: ui.Node?,
    leading_icon: common.IconSource?,
    trailing: { ui.Node? }?,
    chips: { ui.Node? }?,
    footer: ui.Node?,
    empty: ui.Node?,
    empty_text: string?,
    show_clear: boolean?,
    auto_focus: boolean?,
    items: { T }?,
    selected: number?,
    on_selected_change: ((index: number) -> ())?,
    on_change: ((value: string) -> ())?,
    on_submit: ((value: string) -> ())?,
    on_select: ((item: T, index: number) -> ())?,
    on_back: (() -> ())?,
    on_escape: (() -> ())?,
    on_key: ((name: string, text: string?, mods: any) -> ())?,
    render_item: ((item: T, index: number, selected: boolean) -> ui.Node)?,
}

type NavState = {
    selected: number,
    last_query: string,
}

local search = {}

local SEARCH_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7" fill="none" stroke="#ffffff" stroke-width="2"/><path d="M16.5 16.5L21 21" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"/></svg>'
local BACK_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M19 12H5M12 19L5 12L12 5" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>'

local hover_signals: { [string]: state.Signal<boolean> } = {}
local nav_signals: { [string]: state.Signal<NavState> } = {}

local function get_hover(key: string): state.Signal<boolean>
    local sig = hover_signals[key]
    if sig == nil then
        sig = state.signal(false)
        hover_signals[key] = sig
    end
    return sig
end

local function get_nav(key: string, initial_query: string): state.Signal<NavState>
    local sig = nav_signals[key]
    if sig == nil then
        sig = state.signal({ selected = 1, last_query = initial_query })
        nav_signals[key] = sig
    end
    return sig
end

function search.search_bar(theme: tokens.Theme, props: SearchBarProps?): ui.Node
    local p: SearchBarProps = props or {}
    local key = p.key or "m3_search"
    local value = tostring(p.value or "")
    local disabled = p.disabled == true
    local h = p.height or tokens.search_bar.height
    local bspec = theme.typography.body_large
    local font_size = p.font_size or bspec.size
    local font = p.font or theme.font

    local hovered = get_hover(key):get()
    local hover_a = ui.spring(
        key .. ":ha",
        if not disabled and hovered then theme.state.hover else 0,
        theme.motion.fast_effects
    )

    local base_bg: ui.Color = common.resolve_color(theme, p.background) or theme.colors.surface_container_high
    local bg: ui.Color = if hover_a > 0.001
        then common.blend(base_bg, theme.colors.on_surface, hover_a)
        else base_bg

    local bar_w: ui.Dimension? = p.width
    if type(p.width) == "number" and type(p.expanded_width) == "number" then
        local active = hovered or #value > 0 or p.expanded == true
        bar_w = ui.spring(key .. ":w", if active then p.expanded_width else p.width, theme.motion.fast_spatial)
    elseif p.flex_grow == nil and bar_w == nil then
        bar_w = "100%"
    end

    local leading_node: ui.Node
    if p.leading ~= nil then
        leading_node = p.leading
    elseif p.on_back ~= nil then
        local on_back = p.on_back
        leading_node = ui.box({
            key = key .. ":back",
            width = 36,
            height = 36,
            align = "center",
            justify = "center",
            radius = 18,
            cursor = "pointer",
            on_click = function(_x: number, _y: number)
                on_back()
            end,
        }, { common.render_icon(theme, BACK_SVG, tokens.search_bar.icon_size, theme.colors.on_surface) })
    else
        leading_node = common.render_icon(
            theme,
            p.leading_icon or SEARCH_SVG,
            p.icon_size or tokens.search_bar.icon_size,
            if hovered then theme.colors.primary else theme.colors.on_surface
        )
    end

    local input_props: { [string]: any } = {
        key = key .. ":in",
        style = { flex_grow = 1 },
        height = bspec.line_height,
        value = value,
        placeholder = p.placeholder or "Search",
        font = font,
        font_size = font_size,
        color = if disabled
            then common.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
            else theme.colors.on_surface,
        placeholder_color = theme.colors.on_surface_variant,
        caret_color = theme.colors.primary,
        selection_color = common.with_alpha(theme.colors.primary, 0.28),
        disabled = disabled,
        auto_focus = p.auto_focus,
        on_change = p.on_change,
        on_submit = p.on_submit,
        on_escape = p.on_escape,
        on_key = p.on_key,
    }
    local raw_input = ui.input(input_props :: ui.InputProps)

    local input_node: ui.Node = raw_input
    if p.input_background ~= nil or (p.input_border_width ~= nil and p.input_border_width > 0) then
        local ih = p.input_height or math.max(32, h - 16)
        local iborder_c = common.resolve_color(theme, p.input_border_color) or theme.colors.outline_variant
        input_node = ui.row({
            flex_grow = 1,
            height = ih,
            padding_x = p.input_padding_x or 14,
            align = "center",
            background = common.resolve_color(theme, p.input_background) or { 0, 0, 0, 0 },
            radius = p.input_radius or (ih * 0.5),
            border = if p.input_border_width ~= nil and p.input_border_width > 0
                then { width = p.input_border_width, color = iborder_c }
                else nil,
            clip = true,
        }, { raw_input })
    end

    local children: { ui.Node? } = { leading_node, input_node }

    if #value > 0 and p.on_change ~= nil and p.show_clear ~= false then
        local on_change = p.on_change
        local clr_key = key .. ":clr"
        local clr_hovered = get_hover(clr_key):get()
        children[#children + 1] = ui.box({
            key = clr_key,
            width = 32,
            height = 32,
            align = "center",
            justify = "center",
            radius = 16,
            background = if clr_hovered then common.with_alpha(theme.colors.on_surface, theme.state.hover) else nil,
            cursor = "pointer",
            on_hover = function(hv: boolean)
                get_hover(clr_key):set(hv)
            end,
            on_click = function(_x: number, _y: number)
                on_change("")
            end,
        }, { common.render_icon(theme, common.CLOSE_SVG, 20, theme.colors.on_surface_variant) })
    end

    for _, node in ipairs(common.normalize_children(p.trailing)) do
        children[#children + 1] = node
    end

    local radius = if p.radius ~= nil then p.radius else math.min(h * 0.5, tokens.search_bar.radius)
    local elev = if p.elevation ~= nil then p.elevation else 0
    local border_w = if p.border_width ~= nil then p.border_width else 0
    local border_c = common.resolve_color(theme, p.border_color) or theme.colors.secondary

    return ui.row({
        key = key,
        width = bar_w,
        flex_grow = p.flex_grow,
        height = h,
        opacity = p.opacity,
        padding_x = p.padding_x or tokens.search_bar.padding_x,
        gap = p.gap or tokens.search_bar.gap,
        align = "center",
        background = bg,
        radius = radius,
        shadow = tokens.shadow(theme, elev),
        border = if border_w > 0 then { width = border_w, color = border_c } else nil,
        cursor = if not disabled then "text" else "default",
        on_hover = if not disabled then function(hv: boolean)
            get_hover(key):set(hv)
        end else nil,
    }, children)
end

local function default_result_row(
    theme: tokens.Theme,
    item: SearchItem,
    idx: number,
    selected: boolean,
    key_prefix: string,
    on_activate: () -> ()
): ui.Node
    local rkey = item.key or (key_prefix .. ":row:" .. tostring(idx))
    local hovered = get_hover(rkey):get()
    local sa = if hovered then theme.state.hover else 0
    local bg: ui.Color = if selected
        then theme.colors.secondary_container
        elseif sa > 0 then common.with_alpha(theme.colors.on_surface, sa)
        else { 0, 0, 0, 0 }
    local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface
    local sub_c = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant

    local tspec = theme.typography.body_large
    local sspec = theme.typography.body_medium
    local title = item.title or tostring(item)

    local text_kids: { ui.Node? } = {
        ui.text(title, {
            font_size = tspec.size,
            line_height = tspec.line_height,
            weight = if selected then theme.typography.body_large_emphasized.weight else tspec.weight,
            color = fg,
            font = if selected then (theme.font_emphasized or theme.font) else theme.font,
        }),
    }
    if item.subtitle ~= nil and #item.subtitle > 0 then
        text_kids[#text_kids + 1] = ui.text(item.subtitle, {
            font_size = sspec.size,
            line_height = sspec.line_height,
            weight = sspec.weight,
            color = sub_c,
            font = theme.font,
        })
    end

    local row_kids: { ui.Node? } = {}
    if item.leading ~= nil then
        row_kids[#row_kids + 1] = item.leading
    elseif item.icon ~= nil then
        row_kids[#row_kids + 1] = common.render_icon(theme, item.icon, 24, fg)
    end
    row_kids[#row_kids + 1] = ui.column({ flex_grow = 1, gap = 2, clip = true }, text_kids)
    if item.trailing ~= nil then
        row_kids[#row_kids + 1] = item.trailing
    end

    return ui.row({
        key = rkey,
        width = "100%",
        height = item.height or 56,
        padding_x = 16,
        gap = 14,
        align = "center",
        background = bg,
        radius = if selected then theme.shape.large else theme.shape.medium,
        cursor = "pointer",
        on_hover = function(hv: boolean)
            get_hover(rkey):set(hv)
        end,
        on_click = function(_x: number, _y: number)
            on_activate()
        end,
    }, row_kids)
end

function search.search_view<T>(theme: tokens.Theme, props: SearchViewProps<T>?): ui.Node
    local p: SearchViewProps<T> = props or {}
    local key = p.key or "m3_sv"
    local style_mode = p.style or "contained"
    local layout_mode = p.layout or "docked"
    local value = tostring(p.value or "")
    local items: { T } = p.items or {}
    local count = #items
    local item_h = p.item_height or tokens.list_item.min_height
    local item_gap = p.item_gap or 2
    local max_list_h = p.max_height or 420
    local is_open = if p.open ~= nil then (p.open == true) else (#value > 0 or p.show_empty_results == true)

    local nav_sig = get_nav(key .. ":nav", value)
    local nav_state = nav_sig:get()
    local sel_idx = if type(p.selected) == "number"
        then p.selected
        elseif nav_state.last_query ~= value then 1
        else nav_state.selected
    if count > 0 then
        sel_idx = math.clamp(sel_idx, 1, count)
    else
        sel_idx = 0
    end

    local function set_selected(next_idx: number)
        nav_sig:set({ selected = next_idx, last_query = value })
        if p.on_selected_change ~= nil then
            p.on_selected_change(next_idx)
        end
    end

    local function activate_item(item: T, idx: number)
        local row: any = item
        if type(row) == "table" and type(row.on_click) == "function" then
            (row.on_click :: () -> ())()
        elseif p.on_select ~= nil then
            p.on_select(item, idx)
        end
    end

    local bar_key = key .. ":bar"
    local bar_h = if layout_mode == "full_screen" and style_mode == "divided"
        then tokens.search_view.full_screen_header_height
        else tokens.search_view.docked_header_height

    local view_w: ui.Dimension = p.width or "100%"
    if type(p.collapsed_width) == "number" and type(p.expanded_width) == "number" then
        view_w = ui.spring(key .. ":w", if is_open then p.expanded_width else p.collapsed_width, theme.motion.fast_spatial)
    end

    local bar_node = search.search_bar(theme, {
        key = bar_key,
        value = value,
        placeholder = p.placeholder or "Search",
        height = bar_h,
        width = "100%",
        font = p.font,
        font_size = p.font_size,
        leading = p.leading,
        leading_icon = p.leading_icon,
        trailing = p.trailing,
        on_back = p.on_back,
        auto_focus = p.auto_focus,
        show_clear = p.show_clear,
        background = if style_mode == "contained" then theme.colors.surface_container_high else { 0, 0, 0, 0 },
        radius = if style_mode == "contained" then bar_h * 0.5 else 0,
        border_width = if style_mode == "contained" then nil else 0,
        on_change = function(next_val: string)
            nav_sig:set({ selected = 1, last_query = next_val })
            if p.on_change ~= nil then
                p.on_change(next_val)
            end
        end,
        on_escape = p.on_escape,
        on_submit = function(q: string)
            if count > 0 and sel_idx >= 1 and sel_idx <= count then
                activate_item(items[sel_idx], sel_idx)
            elseif p.on_submit ~= nil then
                p.on_submit(q)
            end
        end,
        on_key = function(name: string, text: string?, mods: any)
            if p.on_key ~= nil then
                p.on_key(name, text, mods)
            end
            if not is_open or count == 0 then
                return
            end
            local shift = type(mods) == "table" and mods.shift == true
            if name == "Down" or (name == "Tab" and not shift) then
                local nxt = if sel_idx >= count then 1 else sel_idx + 1
                set_selected(nxt)
            elseif name == "Up" or name == "ISO_Left_Tab" or (name == "Tab" and shift) then
                local prv = if sel_idx <= 1 then count else sel_idx - 1
                set_selected(prv)
            end
        end,
    })

    local list_pad = 6
    local est_list_h = if count == 0
        then 64
        else math.min(max_list_h, count * item_h + math.max(0, count - 1) * item_gap + list_pad * 2)
    local target_results_h = if is_open then est_list_h else 0
    local anim_list_h = ui.spring(key .. ":lh", target_results_h, theme.motion.fast_spatial)

    local render_item: (T, number, boolean) -> ui.Node = p.render_item or function(item: T, idx: number, selected: boolean)
        return default_result_row(theme, item :: any, idx, selected, key, function()
            activate_item(item, idx)
        end)
    end

    local empty_node = p.empty or ui.box({
        width = "100%",
        height = 56,
        align = "center",
        justify = "center",
    }, {
        ui.text(p.empty_text or "No results", {
            font_size = theme.typography.body_medium.size,
            line_height = theme.typography.body_medium.line_height,
            weight = theme.typography.body_medium.weight,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        }),
    })

    local container_children: { ui.Node? } = { bar_node }

    if is_open and p.chips ~= nil then
        container_children[#container_children + 1] = ui.row({
            width = "100%",
            padding_x = if style_mode == "contained" then 4 else 16,
            padding_y = 6,
            gap = 8,
            align = "center",
            flex_wrap = "wrap",
        }, p.chips)
    end

    if anim_list_h > 2 then
        local list_kids: { ui.Node? } = {}
        if count == 0 then
            list_kids[1] = empty_node
        else
            for idx, item in ipairs(items) do
                list_kids[idx] = render_item(item, idx, idx == sel_idx)
            end
        end

        local list_box = ui.column({
            key = key .. ":list",
            width = "100%",
            height = anim_list_h,
            padding = list_pad,
            gap = item_gap,
            scroll_y = true,
            clip = true,
        }, list_kids)

        if style_mode == "contained" then
            container_children[#container_children + 1] = ui.box({
                width = "100%",
                margin_top = tokens.search_view.contained_gap,
                background = theme.colors.surface_container_high,
                radius = tokens.search_view.contained_results_radius,
                clip = true,
            }, { list_box })
        else
            container_children[#container_children + 1] = ui.box({
                width = "100%",
                height = tokens.search_view.divider_height,
                background = theme.colors.outline_variant,
            })
            container_children[#container_children + 1] = list_box
        end
    end

    if is_open and p.footer ~= nil then
        container_children[#container_children + 1] = p.footer
    end

    local outer_bg = if style_mode == "contained"
        then (if anim_list_h > 2 or is_open then theme.colors.surface_container_low else { 0, 0, 0, 0 })
        else theme.colors.surface_container_high
    local outer_pad = if style_mode == "contained" and (anim_list_h > 2 or is_open)
        then tokens.search_view.contained_margin
        else 0
    local outer_radius = if layout_mode == "full_screen"
        then 0
        else tokens.search_view.docked_radius
    local elev = if p.elevation ~= nil
        then p.elevation
        elseif layout_mode == "full_screen" then 0
        else tokens.search_view.elevation

    return ui.column({
        key = key,
        width = view_w,
        height = if layout_mode == "full_screen" then "100%" else p.height,
        padding = outer_pad,
        background = outer_bg,
        radius = outer_radius,
        shadow = tokens.shadow(theme, elev),
        clip = true,
    }, container_children)
end

return search

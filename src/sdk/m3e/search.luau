--!strict

local _, req = ...
local ui = req("@hati/ui")
local text_input = req("@hati/ui/text_input")
local tokens = req("@hati/m3e/tokens")

local search = {}

local SEARCH_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7" fill="none" stroke="#ffffff" stroke-width="2"/><path d="M16.5 16.5L21 21" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"/></svg>'
local CLOSE_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6 6L18 18M18 6L6 18" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"/></svg>'
local BACK_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M19 12H5M12 19L5 12L12 5" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>'

local function resolve_elevation(theme: any, level: number?): any?
    if level == nil or level <= 0 then
        return nil
    end
    local e = (theme.elevation :: any)["level" .. tostring(math.clamp(math.floor(level), 1, 5))]
    if not e then
        return nil
    end
    return {
        blur = e.blur,
        offset_y = e.offset_y,
        color = { 0, 0, 0, e.alpha },
    }
end

function search.search_bar(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_search")
    local value = tostring(p.value or "")
    local disabled = p.disabled == true
    local h = p.height or tokens.search_bar.height
    local bspec = theme.typography.body_large
    local font_size = p.font_size or bspec.size
    local font = p.font or theme.font

    local input = text_input.create({
        key = key,
        value = value,
        placeholder = p.placeholder or "Search",
        font_size = font_size,
        line_height = p.line_height or bspec.line_height,
        font = font,
        text_color = theme.colors.on_surface,
        placeholder_color = theme.colors.on_surface_variant,
        caret_color = theme.colors.primary,
        selection_color = ui.with_alpha(theme.colors.primary, 0.28),
        disabled = disabled,
        auto_focus = p.auto_focus,
        on_change = p.on_change,
        on_submit = p.on_submit,
        on_escape = p.on_escape,
        on_key = p.on_key,
    })

    local inter = ui.interaction(key)
    local focused = input.focused
    local hover_a = ui.spring(
        key .. ":ha",
        if disabled then 0 elseif inter.pressed then theme.state.pressed elseif inter.hovered then theme.state.hover else 0,
        theme.motion.fast_effects
    )

    local bg = p.bg or theme.colors.surface_container_high
    if hover_a > 0.001 and (bg[4] or 255) > 0 then
        bg = ui.blend(bg, theme.colors.on_surface, hover_a)
    end

    local bar_w: any = p.width
    if type(p.width) == "number" and type(p.expanded_width) == "number" then
        local active = focused or #value > 0 or p.expanded == true
        bar_w = ui.spring(key .. ":w", if active then p.expanded_width else p.width, theme.motion.fast_spatial)
    elseif p.flex == nil and bar_w == nil then
        bar_w = "100%"
    end

    local leading_node: any
    if p.leading ~= nil then
        leading_node = p.leading
    elseif p.on_back ~= nil then
        leading_node = ui.box({
            key = key .. ":back",
            width = 36,
            height = 36,
            align = "center",
            justify = "center",
            radius = 18,
            cursor = "pointer",
            interactive = true,
            on_click = p.on_back,
        }, ui.icon(BACK_SVG, { size = tokens.search_bar.icon_size, tint = theme.colors.on_surface }))
    else
        leading_node = ui.icon(p.leading_icon or SEARCH_SVG, {
            size = p.icon_size or tokens.search_bar.icon_size,
            tint = if focused then theme.colors.primary else theme.colors.on_surface,
        })
    end

    local input_node: any = input.canvas
    if p.input_bg ~= nil or (p.input_border_width ~= nil and p.input_border_width > 0) then
        local ih = p.input_height or math.max(32, h - 16)
        local iborder_c = if focused and p.input_focus_border_color ~= nil
            then p.input_focus_border_color
            else (p.input_border_color or theme.colors.outline_variant)
        input_node = ui.row({
            flex_grow = 1,
            height = ih,
            padding_x = p.input_padding_x or 14,
            align = "center",
            bg = p.input_bg or { 0, 0, 0, 0 },
            radius = p.input_radius or (ih * 0.5),
            border_width = p.input_border_width or 0,
            border_color = iborder_c,
            clip = true,
        }, { input.canvas })
    end

    local children: { any } = { leading_node, input_node }

    if #value > 0 and p.on_change and p.show_clear ~= false then
        local clr_key = key .. ":clr"
        local clr_inter = ui.interaction(clr_key)
        children[#children + 1] = ui.box({
            key = clr_key,
            width = 32,
            height = 32,
            align = "center",
            justify = "center",
            radius = 16,
            bg = if clr_inter.hovered then ui.with_alpha(theme.colors.on_surface, theme.state.hover) else nil,
            cursor = "pointer",
            interactive = true,
            on_click = function()
                input.state.pos = 0
                input.state.anchor = 0
                input.state.scroll_x = 0
                p.on_change("")
            end,
        }, ui.icon(CLOSE_SVG, { size = 20, tint = theme.colors.on_surface_variant }))
    end

    if p.trailing ~= nil then
        if type(p.trailing) == "table" and p.trailing.kind ~= nil then
            children[#children + 1] = p.trailing
        elseif type(p.trailing) == "table" then
            for _, node in ipairs(p.trailing) do
                children[#children + 1] = node
            end
        end
    end

    local radius = if p.radius ~= nil then p.radius else math.min(h * 0.5, tokens.search_bar.radius)
    local elev = if p.elevation ~= nil then p.elevation else 0

    return ui.row({
        key = key,
        width = bar_w,
        flex = p.flex,
        height = h,
        opacity = p.opacity,
        padding_x = p.padding_x or tokens.search_bar.padding_x,
        gap = p.gap or tokens.search_bar.gap,
        align = "center",
        bg = bg,
        radius = radius,
        shadow = resolve_elevation(theme, elev),
        border_width = if p.border_width ~= nil then p.border_width elseif focused then 1.5 else 0,
        border_color = p.border_color or theme.colors.secondary,
        cursor = if not disabled then "text" else "default",
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = not disabled,
        on_press = input.on_press,
        on_drag = input.on_drag,
        on_key = input.on_key,
    }, children)
end

local function default_result_row(theme: any, item: any, idx: number, selected: boolean, key_prefix: string, on_select: (any, number) -> ()): any
    local rkey = item.key or (key_prefix .. ":row:" .. tostring(idx))
    local inter = ui.interaction(rkey)
    local bg: any = { 0, 0, 0, 0 }
    if selected then
        bg = theme.colors.secondary_container
    elseif inter.hovered or inter.pressed then
        bg = ui.with_alpha(theme.colors.on_surface, if inter.pressed then theme.state.pressed else theme.state.hover)
    end
    local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface
    local sub_c = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant

    local tspec = theme.typography.body_large
    local sspec = theme.typography.body_medium
    local title = item.title or item.headline or item.name or tostring(item)
    local subtitle = item.subtitle or item.supporting or item.comment

    local text_kids: { any } = {
        ui.text(title, {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = if selected then (theme.font_emphasized or theme.font) else theme.font,
        }),
    }
    if subtitle and #tostring(subtitle) > 0 then
        text_kids[#text_kids + 1] = ui.text(subtitle, {
            size = sspec.size,
            line_height = sspec.line_height,
            color = sub_c,
            font = theme.font,
        })
    end

    local row_kids: { any } = {}
    if item.leading ~= nil then
        row_kids[#row_kids + 1] = item.leading
    elseif type(item.icon) == "string" and #item.icon > 0 then
        row_kids[#row_kids + 1] = ui.icon(item.icon, {
            size = 24,
            radius = 6,
            tint = if item.icon:byte(1) == 60 then fg else "#ffffff",
        })
    end
    row_kids[#row_kids + 1] = ui.column({ flex_grow = 1, gap = 2, clip = true }, text_kids)
    if item.trailing ~= nil then
        row_kids[#row_kids + 1] = item.trailing
    elseif item.verb ~= nil and selected then
        local lspec = theme.typography.label_medium
        row_kids[#row_kids + 1] = ui.text(item.verb, {
            size = lspec.size,
            line_height = lspec.line_height,
            color = fg,
            font = theme.font_emphasized or theme.font,
        })
    end

    return ui.row({
        key = rkey,
        width = "100%",
        height = item.height or 56,
        padding_x = 16,
        gap = 14,
        align = "center",
        bg = bg,
        radius = if selected then theme.shape.large else theme.shape.medium,
        ripple_color = fg,
        cursor = "pointer",
        interactive = true,
        on_click = function()
            if item.on_click then
                item.on_click(item, idx)
            else
                on_select(item, idx)
            end
        end,
    }, row_kids)
end

-- Material 3 Expressive SearchView (Contained Docked, Divided Docked, or Full-Screen).
function search.search_view(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_sv")
    local style_mode = p.style or "contained"
    local layout_mode = p.layout or "docked"
    local value = tostring(p.value or "")
    local items = p.items or {}
    local count = #items
    local item_h = p.item_height or tokens.list_item.min_height
    local item_gap = p.item_gap or 2
    local max_list_h = p.max_height or 420
    local is_open = if p.open ~= nil then (p.open == true) else (#value > 0 or p.show_empty_results == true)

    local nav_state = ui.local_state(key .. ":nav", { selected = 1, last_query = value })
    if nav_state.last_query ~= value then
        nav_state.last_query = value
        nav_state.selected = 1
    end
    local sel_idx = if type(p.selected) == "number" then p.selected else nav_state.selected
    if count > 0 then
        sel_idx = math.clamp(sel_idx, 1, count)
    else
        sel_idx = 0
    end

    local function set_selected(next_idx: number)
        nav_state.selected = next_idx
        if p.on_selected_change then
            p.on_selected_change(next_idx)
        end
    end

    local function activate_item(item: any, idx: number)
        if p.on_select then
            p.on_select(item, idx)
        elseif item and item.on_click then
            item.on_click(item, idx)
        end
    end

    local bar_key = key .. ":bar"
    local bar_h = if layout_mode == "full_screen" and style_mode == "divided"
        then tokens.search_view.full_screen_header_height
        else tokens.search_view.docked_header_height

    local view_w: any = p.width or "100%"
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
        bg = if style_mode == "contained" then theme.colors.surface_container_high else { 0, 0, 0, 0 },
        radius = if style_mode == "contained" then bar_h * 0.5 else 0,
        border_width = if style_mode == "contained" then nil else 0,
        on_change = p.on_change,
        on_escape = p.on_escape,
        on_submit = function(q: string)
            if count > 0 and sel_idx >= 1 and sel_idx <= count then
                activate_item(items[sel_idx], sel_idx)
            elseif p.on_submit then
                p.on_submit(q)
            end
        end,
        on_key = function(name: string, text: string, mods: any)
            if p.on_key then
                local handled = p.on_key(name, text, mods)
                if handled == true then
                    return true
                end
            end
            if not is_open or count == 0 then
                return false
            end
            if name == "Down" or (name == "Tab" and not mods.shift) then
                local nxt = if sel_idx >= count then 1 else sel_idx + 1
                set_selected(nxt)
                return true
            elseif name == "Up" or name == "ISO_Left_Tab" or (name == "Tab" and mods.shift) then
                local prv = if sel_idx <= 1 then count else sel_idx - 1
                set_selected(prv)
                return true
            end
            return false
        end,
    })

    local list_pad = 6
    local est_list_h = if count == 0
        then 64
        else math.min(max_list_h, count * item_h + math.max(0, count - 1) * item_gap + list_pad * 2)
    local target_results_h = if is_open then est_list_h else 0
    local anim_list_h = ui.spring(key .. ":lh", target_results_h, theme.motion.fast_spatial)

    local render_item = p.render_item or function(item: any, idx: number)
        return default_result_row(theme, item, idx, idx == sel_idx, key, activate_item)
    end

    local empty_node = p.empty or ui.box({
        width = "100%",
        height = 56,
        align = "center",
        justify = "center",
    }, ui.text(p.empty_text or "No results", {
        size = theme.typography.body_medium.size,
        line_height = theme.typography.body_medium.line_height,
        color = theme.colors.on_surface_variant,
        font = theme.font,
    }))

    local container_children: { any } = { bar_node }

    if is_open and p.chips ~= nil then
        container_children[#container_children + 1] = ui.row({
            width = "100%",
            padding_x = if style_mode == "contained" then 4 else 16,
            padding_y = 6,
            gap = 8,
            align = "center",
            wrap = "wrap",
        }, p.chips)
    end

    if anim_list_h > 2 then
        local vlist = ui.virtual_list({
            key = key .. ":list",
            items = items,
            item_height = item_h,
            gap = item_gap,
            width = "100%",
            height = anim_list_h,
            padding = list_pad,
            selected_index = sel_idx,
            empty = empty_node,
            empty_height = 64,
            scrollbar = p.scrollbar,
            scrollbar_color = ui.with_alpha(theme.colors.on_surface_variant, 0.35),
            render_item = function(item: any, idx: number)
                return render_item(item, idx, idx == sel_idx)
            end,
        })

        if style_mode == "contained" then
            container_children[#container_children + 1] = ui.box({
                width = "100%",
                margin_top = tokens.search_view.contained_gap,
                bg = theme.colors.surface_container_high,
                radius = tokens.search_view.contained_results_radius,
                clip = true,
            }, vlist)
        else
            container_children[#container_children + 1] = ui.box({
                width = "100%",
                height = tokens.search_view.divider_height,
                bg = theme.colors.outline_variant,
            })
            container_children[#container_children + 1] = vlist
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
        bg = outer_bg,
        radius = outer_radius,
        shadow = resolve_elevation(theme, elev),
        clip = true,
    }, container_children)
end

return search

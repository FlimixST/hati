--!strict

local _, req = ...
local ui = req("@hati/ui")
local text_input = req("@hati/ui/text_input")
local tokens = req("@hati/m3e/tokens")

local inputs = {}

local CHECK_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18"><path d="M4 9.2L7.3 12.5L14 5.8" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>'
local DASH_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18"><path d="M4.5 9H13.5" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round"/></svg>'
local CHEVRON_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7 10L12 15L17 10" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>'

local function state_alpha(theme: any, inter: any, disabled: boolean): number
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

function inputs.checkbox(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_chk")
    local checked = p.checked == true
    local indet = p.checked == "indeterminate"
    local filled = checked or indet
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local scale = ui.spring(key .. ":s", if filled then 1 else 0, theme.motion.fast_spatial)
    local hover_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)

    local fill_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        elseif p.error then theme.colors.error
        else theme.colors.primary
    local outline_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        elseif p.error then theme.colors.error
        else theme.colors.on_surface_variant
    local check_c = if p.error then theme.colors.on_error else theme.colors.on_primary

    local control = ui.canvas({
        key = key,
        width = tokens.checkbox.state_layer,
        height = tokens.checkbox.state_layer,
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 0 },
        interactive = not disabled,
        on_click = if not disabled and p.on_change
            then function()
                p.on_change(not checked)
            end
            else nil,
    }, function(draw, box)
        local cx = box.x + box.w * 0.5
        local cy = box.y + box.h * 0.5
        if hover_a > 0.001 then
            local hc = ui.with_alpha(if filled then fill_c else theme.colors.on_surface, hover_a)
            draw:rect(box.x, box.y, box.w, box.h, hc, { radius = box.w * 0.5 })
        end
        local bs = tokens.checkbox.box_size
        local bx = cx - bs * 0.5
        local by = cy - bs * 0.5
        if filled then
            draw:rect(bx, by, bs, bs, fill_c, { radius = tokens.checkbox.radius })
            if scale > 0.05 then
                local is = bs * math.clamp(scale, 0, 1.15)
                draw:svg(cx - is * 0.5, cy - is * 0.5, is, is, if indet then DASH_SVG else CHECK_SVG, check_c)
            end
        else
            draw:rect(bx, by, bs, bs, { 0, 0, 0, 0 }, {
                radius = tokens.checkbox.radius,
                border_width = tokens.checkbox.outline_width,
                border_color = outline_c,
            })
        end
    end)

    if p.label ~= nil then
        local tspec = theme.typography.body_medium
        return ui.row({ gap = 4, align = "center" }, {
            control,
            ui.text(p.label, {
                size = tspec.size,
                line_height = tspec.line_height,
                color = if disabled then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content) else theme.colors.on_surface,
                font = theme.font,
            }),
        })
    end
    return control
end

function inputs.radio(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_rad")
    local selected = p.selected == true
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local dot_d = ui.spring(key .. ":d", if selected then tokens.radio.dot_size else 0, theme.motion.fast_spatial)
    local hover_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)

    local ring_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        elseif selected then theme.colors.primary
        else theme.colors.on_surface_variant

    local control = ui.canvas({
        key = key,
        width = tokens.radio.state_layer,
        height = tokens.radio.state_layer,
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 0 },
        interactive = not disabled,
        on_click = if not disabled and p.on_select then p.on_select else nil,
    }, function(draw, box)
        local cx = box.x + box.w * 0.5
        local cy = box.y + box.h * 0.5
        if hover_a > 0.001 then
            local hc = ui.with_alpha(if selected then theme.colors.primary else theme.colors.on_surface, hover_a)
            draw:rect(box.x, box.y, box.w, box.h, hc, { radius = box.w * 0.5 })
        end
        local s = tokens.radio.icon_size
        draw:rect(cx - s * 0.5, cy - s * 0.5, s, s, { 0, 0, 0, 0 }, {
            radius = s * 0.5,
            border_width = tokens.radio.outline_width,
            border_color = ring_c,
        })
        if dot_d > 0.5 then
            draw:rect(cx - dot_d * 0.5, cy - dot_d * 0.5, dot_d, dot_d, ring_c, { radius = dot_d * 0.5 })
        end
    end)

    if p.label ~= nil then
        local tspec = theme.typography.body_medium
        return ui.row({ gap = 4, align = "center" }, {
            control,
            ui.text(p.label, {
                size = tspec.size,
                line_height = tspec.line_height,
                color = if disabled then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content) else theme.colors.on_surface,
                font = theme.font,
            }),
        })
    end
    return control
end

function inputs.text_field(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_tf")
    local variant = p.variant or "filled"
    local value = tostring(p.value or "")
    local disabled = p.disabled == true
    local has_error = p.error == true or type(p.error) == "string"
    local bspec = theme.typography.body_large

    local input = text_input.create({
        key = key,
        value = value,
        placeholder = p.placeholder or "",
        font_size = p.font_size or bspec.size,
        line_height = bspec.line_height,
        font = p.font or theme.font,
        text_color = theme.colors.on_surface,
        placeholder_color = theme.colors.on_surface_variant,
        caret_color = if has_error then theme.colors.error else theme.colors.primary,
        selection_color = ui.with_alpha(if has_error then theme.colors.error else theme.colors.primary, 0.28),
        disabled = disabled,
        auto_focus = p.auto_focus,
        on_change = p.on_change,
        on_submit = p.on_submit,
        on_escape = p.on_escape,
        on_key = p.on_key,
    })
    local focused = input.focused

    local accent = if has_error
        then theme.colors.error
        elseif focused then theme.colors.primary
        else theme.colors.on_surface_variant

    local bg = if variant == "filled"
        then theme.colors.surface_container_highest
        else { 0, 0, 0, 0 }
    local border_w = if variant == "outlined"
        then (if focused then tokens.text_field.focused_outline_width else tokens.text_field.outline_width)
        else 0
    local border_c = if has_error
        then theme.colors.error
        elseif focused then theme.colors.primary
        else theme.colors.outline
    local radii = if variant == "filled"
        then { tokens.text_field.radius, tokens.text_field.radius, 0, 0 }
        else tokens.text_field.radius

    local col_children = {}
    if p.label then
        local lspec = theme.typography.label_small
        col_children[#col_children + 1] = ui.text(p.label, {
            size = lspec.size,
            line_height = lspec.line_height,
            color = accent,
            font = theme.font,
        })
    end
    col_children[#col_children + 1] = input.canvas

    local field_box = ui.column({
        key = key,
        width = p.width or "100%",
        min_height = tokens.text_field.min_height,
        padding_x = tokens.text_field.padding_x,
        padding_y = tokens.text_field.padding_y,
        justify = "center",
        bg = bg,
        radii = radii,
        border_width = border_w,
        border_color = border_c,
        cursor = if not disabled then "text" else "default",
        focusable = not disabled,
        interactive = not disabled,
        on_press = input.on_press,
        on_drag = input.on_drag,
        on_key = input.on_key,
    }, col_children)

    local wrapper_children = { field_box }
    if variant == "filled" then
        wrapper_children[#wrapper_children + 1] = ui.box({
            width = "100%",
            height = if focused then tokens.text_field.focused_indicator_height else tokens.text_field.active_indicator_height,
            bg = accent,
        })
    end
    local helper = if type(p.error) == "string" then p.error else p.supporting
    if helper then
        local sspec = theme.typography.body_small
        wrapper_children[#wrapper_children + 1] = ui.text(helper, {
            size = sspec.size,
            line_height = sspec.line_height,
            color = if has_error then theme.colors.error else theme.colors.on_surface_variant,
            margin_top = 4,
            margin_left = 16,
            font = theme.font,
        })
    end

    return ui.column({ width = p.width or "100%" }, wrapper_children)
end

function inputs.button_group(theme: any, props: any): any
    local p = props or {}
    local items = p.items or {}
    local connected = p.connected ~= false
    local base_key = p.key or ui.next_key("m3_bg")
    local gap = if connected then tokens.button_group.connected_gap else tokens.button_group.standard_gap
    local count = #items
    local height = p.height or tokens.button.s.height
    local pill_r = height * 0.5
    local inner_r = tokens.button_group.inner_radius

    local pressed_idx = 0
    for i = 1, count do
        local ikey = items[i].key or (base_key .. ":" .. tostring(i))
        if ui.interaction(ikey).pressed then
            pressed_idx = i
            break
        end
    end

    local children = {}
    for i, item in ipairs(items) do
        local ikey = item.key or (base_key .. ":" .. tostring(i))
        local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
        local inter = ui.interaction(ikey)

        local target_grow = 1.0
        if pressed_idx == i then
            target_grow = 1.0 + tokens.button_group.pressed_expand_ratio
        elseif pressed_idx > 0 and math.abs(pressed_idx - i) == 1 then
            target_grow = 1.0 - tokens.button_group.pressed_expand_ratio * 0.5
        end
        local grow = ui.spring(ikey .. ":g", target_grow, theme.motion.fast_spatial)
        local overlay_a = ui.spring(ikey .. ":a", state_alpha(theme, inter, item.disabled == true), theme.motion.fast_effects)

        local bg = if selected then theme.colors.primary else theme.colors.secondary_container
        local fg = if selected then theme.colors.on_primary else theme.colors.on_secondary_container
        if overlay_a > 0.001 then
            bg = ui.blend(bg, fg, overlay_a)
        end

        local radii: any
        if not connected or selected then
            radii = ui.spring(ikey .. ":r", if inter.pressed then inner_r else pill_r, theme.motion.fast_spatial)
        elseif i == 1 then
            radii = { pill_r, inner_r, inner_r, pill_r }
        elseif i == count then
            radii = { inner_r, pill_r, pill_r, inner_r }
        else
            radii = inner_r
        end

        local row_kids = {}
        if item.icon then
            row_kids[#row_kids + 1] = ui.icon(item.icon, { size = 18, tint = fg })
        end
        if item.label ~= nil then
            local tspec = theme.typography.label_large
            row_kids[#row_kids + 1] = ui.text(item.label, {
                size = tspec.size,
                line_height = tspec.line_height,
                color = fg,
                font = theme.font,
            })
        end

        children[#children + 1] = ui.row({
            key = ikey,
            height = height,
            flex_grow = grow,
            padding_x = 12,
            gap = 6,
            align = "center",
            justify = "center",
            bg = bg,
            radii = radii,
            ripple_color = fg,
            focusable = item.disabled ~= true,
            focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
            interactive = item.disabled ~= true,
            on_click = if item.disabled ~= true then function()
                if item.on_click then
                    item.on_click()
                elseif p.on_select then
                    p.on_select(item.id or i)
                end
            end else nil,
        }, row_kids)
    end

    return ui.row({
        width = p.width or "100%",
        gap = gap,
        align = "center",
    }, children)
end

function inputs.split_button(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_sb")
    local size_name = p.size or "s"
    local tok = (tokens.split_button :: any)[size_name] or tokens.split_button.s
    local h = p.height or tok.height
    local pill_r = h * 0.5
    local inner_r = tok.inner_radius
    local variant = p.variant or "filled"
    local expanded = p.expanded == true

    local bg = if variant == "tonal" then theme.colors.secondary_container else theme.colors.primary
    local fg = if variant == "tonal" then theme.colors.on_secondary_container else theme.colors.on_primary

    local lead_inter = ui.interaction(key .. ":lead")
    local trail_inter = ui.interaction(key .. ":trail")
    local lead_bg = ui.blend(bg, fg, ui.spring(key .. ":la", state_alpha(theme, lead_inter, false), theme.motion.fast_effects))
    local trail_bg = ui.blend(bg, fg, ui.spring(key .. ":ta", state_alpha(theme, trail_inter, false), theme.motion.fast_effects))
    local lead_inner = ui.spring(key .. ":lr", if lead_inter.pressed or lead_inter.hovered then tok.pressed_inner_radius else inner_r, theme.motion.fast_spatial)
    local trail_inner = ui.spring(key .. ":tr", if expanded then pill_r elseif trail_inter.pressed or trail_inter.hovered then tok.pressed_inner_radius else inner_r, theme.motion.fast_spatial)

    local lead_kids = {}
    if p.icon then
        lead_kids[#lead_kids + 1] = ui.icon(p.icon, { size = tok.icon_size, tint = fg })
    end
    if p.label then
        local tspec = (theme.typography :: any)[tok.text] or theme.typography.label_large
        lead_kids[#lead_kids + 1] = ui.text(p.label, {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = theme.font,
        })
    end

    local trail_w = tok.trailing_padding * 2 + tok.trailing_icon_size
    return ui.row({ gap = tok.gap, align = "center" }, {
        ui.row({
            key = key .. ":lead",
            height = h,
            padding_left = tok.padding_left,
            padding_right = tok.padding_right,
            gap = 8,
            align = "center",
            justify = "center",
            bg = lead_bg,
            radii = { pill_r, lead_inner, lead_inner, pill_r },
            ripple_color = fg,
            cursor = "pointer",
            focusable = true,
            interactive = true,
            on_click = p.on_click,
        }, lead_kids),
        ui.box({
            key = key .. ":trail",
            width = trail_w,
            height = h,
            align = "center",
            justify = "center",
            bg = trail_bg,
            radii = { trail_inner, pill_r, pill_r, trail_inner },
            ripple_color = fg,
            cursor = "pointer",
            focusable = true,
            interactive = true,
            on_click = p.on_toggle,
        }, ui.icon(p.trailing_icon or CHEVRON_SVG, { size = tok.trailing_icon_size, tint = fg })),
    })
end

function inputs.fab_menu(theme: any, props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("m3_fm")
    local expanded = p.expanded == true
    local items = p.items or {}

    local children = {}
    if expanded then
        for i, item in ipairs(items) do
            local ikey = item.key or (key .. ":item:" .. tostring(i))
            local inter = ui.interaction(ikey)
            local bg = ui.blend(
                theme.colors.primary_container,
                theme.colors.on_primary_container,
                ui.spring(ikey .. ":a", state_alpha(theme, inter, false), theme.motion.fast_effects)
            )
            local tspec = theme.typography.label_large
            children[#children + 1] = ui.row({
                key = ikey,
                height = 48,
                padding_x = 16,
                gap = 8,
                align = "center",
                bg = bg,
                radius = 24,
                shadow = { blur = 10, offset_y = 3, color = { 0, 0, 0, 64 } },
                ripple_color = theme.colors.on_primary_container,
                interactive = true,
                on_click = function()
                    if item.on_click then
                        item.on_click()
                    end
                    if p.on_toggle then
                        p.on_toggle(false)
                    end
                end,
            }, (function()
                local item_kids = {}
                if item.icon then
                    item_kids[#item_kids + 1] = ui.icon(item.icon, { size = 20, tint = theme.colors.on_primary_container })
                end
                item_kids[#item_kids + 1] = ui.text(item.label or "", {
                    size = tspec.size,
                    line_height = tspec.line_height,
                    color = theme.colors.on_primary_container,
                    font = theme.font,
                })
                return item_kids
            end)())
        end
    end

    local toggle_r = ui.spring(key .. ":r", if expanded then 28 else 16, theme.motion.fast_spatial)
    local toggle_bg = if expanded then theme.colors.primary else theme.colors.primary_container
    local toggle_fg = if expanded then theme.colors.on_primary else theme.colors.on_primary_container
    children[#children + 1] = ui.box({
        key = key .. ":fab",
        width = 56,
        height = 56,
        align = "center",
        justify = "center",
        bg = toggle_bg,
        radius = toggle_r,
        shadow = { blur = 14, offset_y = 4, color = { 0, 0, 0, 72 } },
        ripple_color = toggle_fg,
        interactive = true,
        on_click = function()
            if p.on_toggle then
                p.on_toggle(not expanded)
            end
        end,
    }, ui.text(if expanded then "x" else (p.label or "+"), { size = 22, color = toggle_fg, font = theme.font }))

    return ui.column({ gap = 8, align = "end" }, children)
end

return inputs

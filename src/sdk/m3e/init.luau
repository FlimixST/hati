--!strict

local _, req = ...
local ui = req("@hati/ui")
local state = req("@hati/state")
local color = req("@hati/m3e/color")
local motion = req("@hati/m3e/motion")
local tokens = req("@hati/m3e/tokens")
local shapes = req("@hati/m3e/shapes")
local indicators = req("@hati/m3e/indicators")
local inputs = req("@hati/m3e/inputs")
local navigation = req("@hati/m3e/navigation")
local overlays = req("@hati/m3e/overlays")
local search = req("@hati/m3e/search")
local extras = req("@hati/m3e/extras")

local m3e = {}
m3e.color = color
m3e.motion = motion
m3e.tokens = tokens
m3e.shapes = shapes
m3e.signal = state.signal
m3e.computed = state.computed
m3e.row = ui.row
m3e.column = ui.column
m3e.stack = ui.stack
m3e.spacer = ui.spacer
m3e.box = ui.box
m3e.popup = ui.popup
m3e.virtual_list = ui.virtual_list

export type Theme = {
    mode: string,
    variant: string,
    spec: string,
    contrast: number,
    seed: any,
    colors: { [string]: color.RGBA },
    motion: motion.MotionScheme,
    shape: typeof(tokens.shape),
    typography: typeof(tokens.typography),
    elevation: typeof(tokens.elevation),
    state: typeof(tokens.state),
    font: string?,
    font_emphasized: string?,
}

local theme_cache: { [string]: Theme } = {}
local theme_cache_count = 0
local THEME_CACHE_MAX = 32
local wallpaper_seed_cache: { [string]: string } = {}
local wallpaper_cache_count = 0
local WALLPAPER_CACHE_MAX = 32

local function is_hex_color(value: string): boolean
    return value:byte(1) == 35 and (#value == 7 or #value == 9)
end

function m3e.seed_from_image(path: string, no_cache: boolean?): string
    if not no_cache then
        local cached = wallpaper_seed_cache[path]
        if cached ~= nil then
            return cached
        end
    end
    local extracted = ui.extract_seed(path)
    local hex = extracted or "#6750A4"
    if wallpaper_cache_count >= WALLPAPER_CACHE_MAX then
        table.clear(wallpaper_seed_cache)
        wallpaper_cache_count = 0
    end
    wallpaper_seed_cache[path] = hex
    wallpaper_cache_count += 1
    return hex
end

local function seed_key(seed: any): string
    if type(seed) == "string" then
        return seed
    end
    if type(seed) == "table" then
        return string.format(
            "%d,%d,%d,%d",
            seed[1] or 0,
            seed[2] or 0,
            seed[3] or 0,
            seed[4] or 255
        )
    end
    return tostring(seed)
end

function m3e.theme(opts: any?): Theme
    local o: any
    if type(opts) == "string" then
        o = if is_hex_color(opts) then { seed = opts } else { wallpaper = opts }
    else
        o = opts or {}
    end
    local seed = o.seed
    if seed == nil and type(o.wallpaper) == "string" then
        seed = m3e.seed_from_image(o.wallpaper, o.no_cache)
    end
    if seed == nil then
        seed = "#6750A4"
    end
    local mode = o.mode or "dark"
    local variant = o.variant or "tonal_spot"
    local contrast = o.contrast or 0.0
    local spec = o.spec or "2025"
    local motion_name = if o.motion == "standard" then "standard" else "expressive"
    local font = o.font
    local font_emph = o.font_emphasized or font

    local key = string.format(
        "%s|%s|%s|%.2f|%s|%s|%s|%s",
        seed_key(seed),
        mode,
        variant,
        contrast,
        spec,
        motion_name,
        font or "",
        font_emph or ""
    )
    local cached = theme_cache[key]
    if cached ~= nil then
        return cached
    end

    local motion_scheme = if motion_name == "standard" then motion.standard else motion.expressive
    local built: Theme = {
        mode = mode,
        variant = variant,
        spec = spec,
        contrast = contrast,
        seed = seed,
        colors = color.scheme(seed, { mode = mode, variant = variant, contrast = contrast, spec = spec }),
        motion = motion_scheme,
        shape = tokens.shape,
        typography = tokens.typography,
        elevation = tokens.elevation,
        state = tokens.state,
        font = font,
        font_emphasized = font_emph,
    }
    if theme_cache_count >= THEME_CACHE_MAX then
        table.clear(theme_cache)
        theme_cache_count = 0
    end
    theme_cache[key] = built
    theme_cache_count += 1
    return built
end

local default_theme: Theme = m3e.theme({ seed = "#6750A4", mode = "dark", variant = "tonal_spot" })
local current_theme: Theme = default_theme

function m3e.setup(seed_or_opts: any?): Theme
    local built = m3e.theme(seed_or_opts)
    current_theme = built
    return built
end

function m3e.set_theme(theme: Theme)
    current_theme = theme
end

function m3e.get_theme(): Theme
    return current_theme
end

function m3e.with_theme(theme: Theme, fn: () -> any): any
    local prev = current_theme
    current_theme = theme
    local ok, result = pcall(fn)
    current_theme = prev
    if not ok then
        error(result, 0)
    end
    return result
end

local function resolve_theme(props: any?): Theme
    if props and props.theme then
        return props.theme
    end
    return current_theme
end

local function resolve_color(theme: Theme, value: any, fallback_role: string): color.RGBA
    if value == nil then
        return theme.colors[fallback_role] or { 255, 255, 255, 255 }
    end
    if type(value) == "string" and theme.colors[value] ~= nil then
        return theme.colors[value]
    end
    return ui.color(value)
end

local function resolve_shape(theme: Theme, value: any, fallback: number): number
    if value == nil then
        return fallback
    end
    if type(value) == "number" then
        return value
    end
    if type(value) == "string" and (theme.shape :: any)[value] ~= nil then
        return (theme.shape :: any)[value]
    end
    return fallback
end

local function resolve_elevation(theme: Theme, level: number?): any?
    if level == nil or level <= 0 then
        return nil
    end
    local key = "level" .. tostring(math.clamp(math.floor(level), 1, 5))
    local e = (theme.elevation :: any)[key]
    if not e then
        return nil
    end
    return {
        blur = e.blur,
        offset_y = e.offset_y,
        color = { 0, 0, 0, e.alpha },
    }
end

local function state_alpha(theme: Theme, inter: any, disabled: boolean?): number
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

function m3e.surface(props: any?, children: any?): any
    local p = props or {}
    local theme = resolve_theme(p)
    local prev = current_theme
    current_theme = theme

    local role = p.role or "surface_container"
    local bg = if p.bg ~= nil then resolve_color(theme, p.bg, role) else resolve_color(theme, role, "surface_container")
    local radius = resolve_shape(theme, p.shape or p.radius, 0)
    local shadow = if p.shadow ~= nil then p.shadow else resolve_elevation(theme, p.elevation)

    local built_children = children
    if type(children) == "function" then
        local ok, res = pcall(children, theme)
        current_theme = prev
        if not ok then
            error(res, 0)
        end
        built_children = res
    else
        current_theme = prev
    end

    local box_props: { [string]: any } = {}
    for k, v in pairs(p) do
        box_props[k] = v
    end
    box_props.bg = bg
    box_props.radius = radius
    box_props.shadow = shadow
    if p.border_color then
        box_props.border_color = resolve_color(theme, p.border_color, "outline_variant")
    end
    return ui.box(box_props, built_children)
end

function m3e.scroll(props: any?, children: any?): any
    return ui.scroll(props, children)
end

function m3e.text(value: any, props: any?): any
    local p = if type(props) == "string" then { style = props } else (props or {})
    local theme = resolve_theme(p)
    local style_name = p.style or "body_medium"
    local spec = (theme.typography :: any)[style_name] or theme.typography.body_medium
    local text_props: { [string]: any } = {
        key = p.key,
        size = p.size or spec.size,
        line_height = p.line_height or spec.line_height,
        color = resolve_color(theme, p.color, "on_surface"),
        font = p.font or (if spec.weight >= 500 then theme.font_emphasized else theme.font),
        text_align = p.text_align,
        width = p.width,
        height = p.height,
        flex_grow = p.flex_grow,
        flex_shrink = p.flex_shrink,
        margin = p.margin,
        margin_x = p.margin_x,
        margin_y = p.margin_y,
    }
    return ui.text(value, text_props)
end

function m3e.icon(src: string, props: any?): any
    local p = props or {}
    local theme = resolve_theme(p)
    return ui.icon(src, {
        key = p.key,
        size = p.size or 20,
        tint = resolve_color(theme, p.tint or p.color, "on_surface"),
        width = p.width,
        height = p.height,
        margin = p.margin,
    })
end

function m3e.button(props_or_label: any, second: any?): any
    local p: any
    if type(props_or_label) == "string" then
        if type(second) == "function" then
            p = { label = props_or_label, on_click = second }
        elseif type(second) == "table" then
            p = table.clone(second)
            p.label = props_or_label
        else
            p = { label = props_or_label }
        end
    else
        p = props_or_label or {}
    end
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_btn")
    local variant = p.variant or "filled"
    local size_name = p.size or "s"
    local size_tok = (tokens.button :: any)[size_name] or tokens.button.s
    local disabled = p.disabled == true
    local selected = p.selected == true
    local shape_mode = p.shape or "round"
    local inter = ui.interaction(key)

    local square_r = size_tok.square_radius or theme.shape.medium
    local round_r = size_tok.height * 0.5
    local rest_radius = if shape_mode == "square"
        then (if selected then round_r else square_r)
        else (if selected then square_r else round_r)
    local target_radius = if inter.pressed and not disabled then size_tok.pressed_radius else rest_radius
    local radius = ui.spring(key .. ":r", target_radius, theme.motion.fast_spatial)
    local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)
    local outline_w = size_tok.outline_width or tokens.button.outline_width

    local bg: color.RGBA
    local fg: color.RGBA
    local border_w = 0
    local border_c: color.RGBA? = nil
    local elev = 0

    if disabled then
        bg = if variant == "text" or variant == "outlined"
            then { 0, 0, 0, 0 }
            else ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        fg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        if variant == "outlined" then
            border_w = outline_w
            border_c = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        end
    elseif variant == "tonal" then
        bg = theme.colors.secondary_container
        fg = theme.colors.on_secondary_container
    elseif variant == "error" then
        bg = theme.colors.error
        fg = theme.colors.on_error
    elseif variant == "error_tonal" then
        bg = theme.colors.error_container
        fg = theme.colors.on_error_container
    elseif variant == "elevated" then
        bg = theme.colors.surface_container_low
        fg = theme.colors.primary
        elev = if inter.hovered then 2 else 1
    elseif variant == "outlined" then
        bg = { 0, 0, 0, 0 }
        fg = theme.colors.primary
        border_w = outline_w
        border_c = theme.colors.outline
    elseif variant == "text" then
        bg = { 0, 0, 0, 0 }
        fg = theme.colors.primary
    else
        bg = theme.colors.primary
        fg = theme.colors.on_primary
    end

    if overlay_a > 0.001 then
        bg = if bg[4] == 0
            then ui.with_alpha(fg, overlay_a)
            else ui.blend(bg, fg, overlay_a)
    end

    local children = {}
    if p.icon then
        children[#children + 1] = ui.icon(p.icon, { size = size_tok.icon_size, tint = fg })
    end
    if p.label ~= nil then
        local tspec = (theme.typography :: any)[size_tok.text] or theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = p.font or theme.font,
        })
    end

    return ui.row({
        key = key,
        height = p.height or size_tok.height,
        width = p.width,
        min_width = p.min_width,
        flex = p.flex,
        flex_grow = p.flex_grow,
        padding_x = p.padding_x or size_tok.padding_x,
        gap = size_tok.gap,
        align = "center",
        justify = "center",
        bg = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        shadow = resolve_elevation(theme, elev),
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, children)
end

function m3e.icon_button(props: any): any
    local p = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_ibtn")
    local variant = p.variant or "standard"
    local selected = p.selected == true
    local disabled = p.disabled == true
    local shape_mode = p.shape or "round"
    local width_mode = p.width_variant or "default"
    local inter = ui.interaction(key)

    local tok = if type(p.size) == "string"
        then ((tokens.icon_button :: any)[p.size] or tokens.icon_button.s)
        else tokens.icon_button.s
    local height = if type(p.size) == "number" then p.size else tok.height
    local icon_sz = p.icon_size or tok.icon_size
    local pad_x = if width_mode == "narrow"
        then tok.narrow_pad
        elseif width_mode == "wide" then tok.wide_pad
        else tok.default_pad
    local width = if p.width ~= nil
        then p.width
        elseif type(p.size) == "number" and width_mode == "default" then p.size
        else math.max(height, icon_sz + pad_x * 2)
    if width_mode == "narrow" and p.width == nil then
        width = icon_sz + pad_x * 2
    end

    local round_r = height * 0.5
    local square_r = tok.square_radius or tokens.icon_button.selected_radius
    local rest_radius = if shape_mode == "square"
        then (if selected then round_r else square_r)
        else (if selected then (tok.selected_radius or square_r) else round_r)
    local target_radius = if inter.pressed and not disabled then (tok.pressed_radius or tokens.icon_button.pressed_radius) else rest_radius
    local radius = ui.spring(key .. ":r", target_radius, theme.motion.fast_spatial)
    local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)
    local outline_w = tok.outline_width or tokens.icon_button.outline_width

    local bg: color.RGBA = { 0, 0, 0, 0 }
    local fg: color.RGBA = theme.colors.on_surface_variant
    local border_w = 0
    local border_c: color.RGBA? = nil

    if disabled then
        fg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        if variant == "filled" or variant == "tonal" then
            bg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        elseif variant == "outlined" then
            border_w = outline_w
            border_c = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        end
    elseif variant == "filled" then
        bg = if selected then theme.colors.primary else theme.colors.surface_container_highest
        fg = if selected then theme.colors.on_primary else theme.colors.primary
    elseif variant == "tonal" then
        bg = if selected then theme.colors.secondary_container else theme.colors.surface_container_highest
        fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant
    elseif variant == "outlined" then
        bg = if selected then theme.colors.inverse_surface else { 0, 0, 0, 0 }
        fg = if selected then theme.colors.inverse_on_surface else theme.colors.on_surface_variant
        if not selected then
            border_w = outline_w
            border_c = theme.colors.outline
        end
    else
        fg = if selected then theme.colors.primary else theme.colors.on_surface_variant
    end

    if overlay_a > 0.001 then
        bg = if bg[4] == 0 then ui.with_alpha(fg, overlay_a) else ui.blend(bg, fg, overlay_a)
    end

    local child = if p.icon
        then ui.icon(p.icon, { size = icon_sz, tint = fg })
        elseif p.glyph then ui.text(p.glyph, { size = math.floor(icon_sz * 0.78), color = fg, font = p.font or theme.font })
        else nil

    return ui.box({
        key = key,
        width = width,
        height = height,
        align = "center",
        justify = "center",
        bg = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, child)
end

function m3e.fab(props: any): any
    local p = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_fab")
    local size_name = p.size or "medium"
    local tok = (tokens.fab :: any)[size_name] or tokens.fab.medium
    local variant = p.variant or "primary"
    local inter = ui.interaction(key)

    local bg = theme.colors.primary_container
    local fg = theme.colors.on_primary_container
    if variant == "secondary" then
        bg = theme.colors.secondary_container
        fg = theme.colors.on_secondary_container
    elseif variant == "tertiary" then
        bg = theme.colors.tertiary_container
        fg = theme.colors.on_tertiary_container
    elseif variant == "surface" then
        bg = theme.colors.surface_container_high
        fg = theme.colors.primary
    end

    local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, false), theme.motion.fast_effects)
    if overlay_a > 0.001 then
        bg = ui.blend(bg, fg, overlay_a)
    end

    local radius = ui.spring(
        key .. ":r",
        if inter.pressed then tok.radius * 0.7 else tok.radius,
        theme.motion.fast_spatial
    )

    local children = {}
    if p.icon then
        children[#children + 1] = ui.icon(p.icon, { size = tok.icon_size, tint = fg })
    end
    if p.label then
        local tspec = theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = p.font or theme.font,
        })
    end

    return ui.row({
        key = key,
        height = tok.size,
        min_width = tok.size,
        padding_x = if p.label then tok.padding_x else 0,
        gap = 8,
        align = "center",
        justify = "center",
        bg = bg,
        radius = radius,
        shadow = resolve_elevation(theme, if inter.hovered then 4 else 3),
        ripple_color = fg,
        focusable = true,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = true,
        on_click = p.on_click,
    }, children)
end

function m3e.switch(props_or_checked: any, on_change: any?, opts: any?): any
    local p: any
    if type(props_or_checked) == "boolean" then
        p = if type(opts) == "table" then table.clone(opts) else {}
        p.checked = props_or_checked
        p.on_change = on_change
    else
        p = props_or_checked or {}
    end
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_sw")
    local checked = p.checked == true
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local progress = ui.spring(key .. ":p", if checked then 1 else 0, theme.motion.fast_spatial)
    local target_thumb = if inter.pressed and not disabled
        then tokens.switch.pressed_handle
        elseif checked then tokens.switch.selected_handle
        else tokens.switch.unselected_handle
    local thumb_d = ui.spring(key .. ":d", target_thumb, theme.motion.fast_spatial)
    local hover_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)

    local track_w = tokens.switch.track_width
    local track_h = tokens.switch.track_height

    local track_bg = if disabled
        then ui.with_alpha(
            if checked then theme.colors.on_surface else theme.colors.surface_container_highest,
            theme.state.disabled_container
        )
        elseif checked then theme.colors.primary
        else theme.colors.surface_container_highest

    local outline_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        else theme.colors.outline

    local thumb_c = if disabled
        then (if checked then theme.colors.surface else ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content))
        elseif checked then (if inter.hovered or inter.pressed then theme.colors.primary_container else theme.colors.on_primary)
        else (if inter.hovered or inter.pressed then theme.colors.on_surface_variant else theme.colors.outline)

    return ui.canvas({
        key = key,
        width = track_w,
        height = track_h,
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        radius = track_h * 0.5,
        interactive = not disabled,
        on_click = if not disabled and p.on_change
            then function()
                p.on_change(not checked)
            end
            else nil,
    }, function(draw, box)
        local border_w = if checked then 0 else tokens.switch.track_outline_width
        draw:rect(box.x, box.y, box.w, box.h, track_bg, {
            radius = box.h * 0.5,
            border_width = border_w,
            border_color = outline_c,
        })

        local cx_off = box.x + box.h * 0.5
        local cx_on = box.x + box.w - box.h * 0.5
        local cx = cx_off + (cx_on - cx_off) * progress
        local cy = box.y + box.h * 0.5

        if hover_a > 0.001 then
            local halo = 36
            local halo_c = ui.with_alpha(if checked then theme.colors.primary else theme.colors.on_surface, hover_a)
            draw:rect(cx - halo * 0.5, cy - halo * 0.5, halo, halo, halo_c, { radius = halo * 0.5 })
        end

        draw:rect(cx - thumb_d * 0.5, cy - thumb_d * 0.5, thumb_d, thumb_d, thumb_c, {
            radius = thumb_d * 0.5,
        })
    end)
end

function m3e.slider(props_or_value: any, on_change: any?, opts: any?): any
    local p: any
    if type(props_or_value) == "number" then
        p = if type(opts) == "table" then table.clone(opts) else {}
        p.value = props_or_value
        p.on_change = on_change
    else
        p = props_or_value or {}
    end
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_sld")
    local min_v = p.min or 0
    local max_v = p.max or 1
    local span = math.max(1e-6, max_v - min_v)
    local raw = math.clamp(p.value or min_v, min_v, max_v)
    local norm = (raw - min_v) / span
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local handle_w = ui.spring(
        key .. ":hw",
        if inter.pressed and not disabled then tokens.slider.pressed_handle_width else tokens.slider.handle_width,
        theme.motion.fast_spatial
    )

    local function update_from_x(x: number, _y: number, box: ui.Box)
        if disabled or not p.on_change or not box or box.w <= 0 then
            return
        end
        local pad = tokens.slider.handle_width * 0.5 + 2
        local usable = math.max(1, box.w - pad * 2)
        local t = math.clamp((x - (box.x + pad)) / usable, 0, 1)
        local next_v = min_v + t * span
        if p.step and p.step > 0 then
            next_v = math.floor((next_v - min_v) / p.step + 0.5) * p.step + min_v
            next_v = math.clamp(next_v, min_v, max_v)
        end
        if math.abs(next_v - raw) <= 1e-6 then
            return
        end
        p.on_change(next_v)
    end

    local active_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        else theme.colors.primary
    local inactive_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        else theme.colors.secondary_container
    local stop_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        else theme.colors.on_secondary_container

    return ui.canvas({
        key = key,
        width = p.width or "100%",
        height = tokens.slider.handle_height,
        flex_grow = p.flex_grow,
        focusable = not disabled,
        interactive = not disabled,
        on_press = update_from_x,
        on_drag = update_from_x,
    }, function(draw, box)
        local th = tokens.slider.track_height
        local ty = box.y + (box.h - th) * 0.5
        local pad = tokens.slider.handle_width * 0.5 + 2
        local usable = math.max(1, box.w - pad * 2)
        local hx = box.x + pad + usable * norm
        local gap = tokens.slider.handle_gap

        local active_w = math.max(0, (hx - gap) - box.x)
        if active_w > 1 then
            draw:rect(box.x, ty, active_w, th, active_c, {
                radii = { th * 0.5, 2, 2, th * 0.5 },
            })
        end

        local inactive_x = hx + gap
        local inactive_w = math.max(0, (box.x + box.w) - inactive_x)
        if inactive_w > 1 then
            draw:rect(inactive_x, ty, inactive_w, th, inactive_c, {
                radii = { 2, th * 0.5, th * 0.5, 2 },
            })
            local dot = tokens.slider.stop_size
            if inactive_w > dot + 8 then
                draw:rect(box.x + box.w - dot - 6, ty + (th - dot) * 0.5, dot, dot, stop_c, {
                    radius = dot * 0.5,
                })
            end
        end

        draw:rect(hx - handle_w * 0.5, box.y, handle_w, box.h, active_c, {
            radius = handle_w * 0.5,
        })
    end)
end

function m3e.chip(props_or_label: any, second: any?, third: any?): any
    local p: any
    if type(props_or_label) == "string" then
        if type(second) == "boolean" then
            p = { label = props_or_label, selected = second, on_click = third }
        elseif type(second) == "function" then
            p = { label = props_or_label, on_click = second }
        elseif type(second) == "table" then
            p = table.clone(second)
            p.label = props_or_label
        else
            p = { label = props_or_label }
        end
    else
        p = props_or_label or {}
    end
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_chip")
    local selected = p.selected == true
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local target_r = if inter.pressed and not disabled
        then theme.shape.extra_small
        elseif selected then theme.shape.medium
        else tokens.chip.radius
    local radius = ui.spring(key .. ":r", target_r, theme.motion.fast_spatial)
    local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, disabled), theme.motion.fast_effects)

    local bg = if selected then theme.colors.secondary_container else { 0, 0, 0, 0 }
    local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant
    local border_w = if selected then 0 else tokens.chip.outline_width
    local border_c = theme.colors.outline_variant

    if disabled then
        bg = if selected then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container) else { 0, 0, 0, 0 }
        fg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        border_c = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
    elseif overlay_a > 0.001 then
        bg = if bg[4] == 0 then ui.with_alpha(fg, overlay_a) else ui.blend(bg, fg, overlay_a)
    end

    local children = {}
    if p.icon then
        children[#children + 1] = ui.icon(p.icon, { size = tokens.chip.icon_size, tint = fg })
    end
    if p.label ~= nil then
        local tspec = theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            size = tspec.size,
            line_height = tspec.line_height,
            color = fg,
            font = p.font or theme.font,
        })
    end

    return ui.row({
        key = key,
        width = p.width,
        flex = p.flex,
        flex_grow = p.flex_grow,
        height = p.height or tokens.chip.height,
        padding_x = tokens.chip.padding_x,
        gap = tokens.chip.gap,
        align = "center",
        justify = "center",
        bg = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, children)
end

function m3e.card(props_or_children: any?, children: any?): any
    local p: any
    local ch = children
    if children == nil and type(props_or_children) == "table" and (props_or_children.kind ~= nil or props_or_children[1] ~= nil) then
        p = {}
        ch = props_or_children
    else
        p = props_or_children or {}
    end
    local theme = resolve_theme(p)
    local variant = p.variant or "filled"
    local key = p.key or ui.next_key("m3_card")
    local clickable = p.on_click ~= nil
    local inter = if clickable then ui.interaction(key) else { hovered = false, pressed = false, dragging = false, focused = false }

    local bg = theme.colors.surface_container_highest
    local border_w = 0
    local border_c: color.RGBA? = nil
    local elev = 0

    if variant == "elevated" then
        bg = theme.colors.surface_container_low
        elev = if inter.hovered then 2 else 1
    elseif variant == "outlined" then
        bg = theme.colors.surface
        border_w = tokens.card.outline_width
        border_c = theme.colors.outline_variant
    end

    if clickable then
        local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, false), theme.motion.fast_effects)
        if overlay_a > 0.001 then
            bg = ui.blend(bg, theme.colors.on_surface, overlay_a)
        end
    end

    local box_props: { [string]: any } = {}
    for k, v in pairs(p) do
        box_props[k] = v
    end
    box_props.key = key
    box_props.bg = if p.bg ~= nil then p.bg else bg
    box_props.radius = resolve_shape(theme, p.shape or p.radius, tokens.card.radius)
    box_props.padding = if p.padding ~= nil then p.padding else tokens.card.padding
    box_props.border_width = if p.border_width ~= nil then p.border_width else border_w
    box_props.border_color = if p.border_color ~= nil then p.border_color else border_c
    box_props.shadow = resolve_elevation(theme, elev)
    if clickable then
        box_props.ripple_color = theme.colors.on_surface
        box_props.focusable = true
        box_props.focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 }
    end
    if p.direction == "row" then
        return ui.row(box_props, ch)
    end
    return ui.column(box_props, ch)
end

function m3e.badge(props_or_label: any?): any
    local p = if type(props_or_label) == "string" or type(props_or_label) == "number"
        then { label = tostring(props_or_label) }
        else (props_or_label or {})
    local theme = resolve_theme(p)
    local bg = resolve_color(theme, p.color, "error")
    local fg = resolve_color(theme, p.on_color, "on_error")
    if p.label == nil then
        local s = tokens.badge.dot_size
        return ui.box({ width = s, height = s, bg = bg, radius = s * 0.5 })
    end
    local tspec = theme.typography.label_small
    return ui.box({
        height = tokens.badge.height,
        min_width = tokens.badge.height,
        padding_x = tokens.badge.padding_x,
        align = "center",
        justify = "center",
        bg = bg,
        radius = tokens.badge.height * 0.5,
    }, ui.text(p.label, { size = tspec.size, line_height = tspec.line_height, color = fg, font = theme.font }))
end

function m3e.divider(props: any?): any
    local p = props or {}
    local theme = resolve_theme(p)
    local vertical = p.vertical == true
    local inset = p.inset or 0
    return ui.box({
        width = if vertical then tokens.divider.thickness else "100%",
        height = if vertical then "100%" else tokens.divider.thickness,
        margin_x = if not vertical then inset else 0,
        margin_y = if vertical then inset else 0,
        bg = resolve_color(theme, p.color, "outline_variant"),
    })
end

function m3e.list_item(props: any): any
    local p = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_li")
    local clickable = p.on_click ~= nil
    local selected = p.selected == true
    local disabled = p.disabled == true
    local inter = if clickable and not disabled
        then ui.interaction(key)
        else { hovered = false, pressed = false, dragging = false, focused = false }

    local base_bg: color.RGBA = if selected
        then theme.colors.secondary_container
        elseif p.bg ~= nil then resolve_color(theme, p.bg, "surface_container_low")
        elseif p.position ~= nil then theme.colors.surface_container_low
        else { 0, 0, 0, 0 }
    local bg = base_bg
    local fg = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        elseif selected then theme.colors.on_secondary_container
        else theme.colors.on_surface
    local sub_c = if disabled
        then ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
        elseif selected then theme.colors.on_secondary_container
        else theme.colors.on_surface_variant

    if clickable and not disabled then
        local overlay_a = ui.spring(key .. ":a", state_alpha(theme, inter, false), theme.motion.fast_effects)
        if overlay_a > 0.001 then
            bg = if bg[4] == 0 then ui.with_alpha(fg, overlay_a) else ui.blend(bg, fg, overlay_a)
        end
    end

    local radii: any
    if p.radii ~= nil then
        radii = p.radii
    elseif p.shape ~= nil or p.radius ~= nil then
        radii = resolve_shape(theme, p.shape or p.radius, theme.shape.medium)
    elseif p.position ~= nil then
        local out_r = tokens.list_item.outer_radius
        local in_r = if selected or inter.pressed then tokens.list_item.selected_radius else tokens.list_item.inner_radius
        if p.position == "single" or selected then
            radii = out_r
        elseif p.position == "first" then
            radii = { out_r, out_r, in_r, in_r }
        elseif p.position == "last" then
            radii = { in_r, in_r, out_r, out_r }
        else
            radii = in_r
        end
    else
        radii = theme.shape.medium
    end

    local text_col = {}
    if p.overline ~= nil then
        text_col[#text_col + 1] = m3e.text(p.overline, { style = "label_small", color = sub_c })
    end
    if p.headline ~= nil then
        text_col[#text_col + 1] = m3e.text(p.headline, {
            style = if selected then "body_large_emphasized" else "body_large",
            color = fg,
        })
    end
    if p.supporting ~= nil then
        text_col[#text_col + 1] = m3e.text(p.supporting, { style = "body_medium", color = sub_c })
    end

    local row_children = {}
    if p.leading ~= nil then
        row_children[#row_children + 1] = p.leading
    end
    row_children[#row_children + 1] = ui.column({ flex_grow = 1, gap = 2 }, text_col)
    if p.trailing ~= nil then
        row_children[#row_children + 1] = p.trailing
    end

    local min_h = p.min_height or (if p.overline ~= nil and p.supporting ~= nil
        then tokens.list_item.three_line_height
        elseif p.supporting ~= nil then tokens.list_item.two_line_height
        else tokens.list_item.min_height)

    return ui.row({
        key = key,
        width = "100%",
        min_height = min_h,
        padding_x = tokens.list_item.padding_x,
        padding_y = tokens.list_item.padding_y,
        gap = tokens.list_item.gap,
        align = "center",
        bg = bg,
        radii = radii,
        ripple_color = if clickable and not disabled then fg else nil,
        cursor = if clickable and not disabled then "pointer" else "default",
        focusable = clickable and not disabled,
        focus_ring = { color = theme.colors.secondary, width = 2, offset = 2 },
        interactive = clickable and not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, row_children)
end

-- Expressive grouped list with capsule outer/inner corner radii (M3E ListTokens).
function m3e.list(props: any): any
    local p = props or {}
    local theme = resolve_theme(p)
    local items = p.items or {}
    local count = #items
    local base_key = p.key or ui.next_key("m3_list")
    local rows = {}

    for i, item in ipairs(items) do
        local pos = if count == 1
            then "single"
            elseif i == 1 then "first"
            elseif i == count then "last"
            else "middle"
        local item_props = table.clone(item)
        item_props.theme = theme
        item_props.key = item.key or (base_key .. ":" .. tostring(i))
        item_props.position = item.position or pos
        if item_props.selected == nil and p.selected ~= nil then
            item_props.selected = (p.selected == item.id or p.selected == i)
        end
        if item_props.on_click == nil and p.on_select ~= nil then
            item_props.on_click = function()
                p.on_select(item.id or i, item)
            end
        end
        rows[#rows + 1] = m3e.list_item(item_props)
    end

    return ui.column({
        key = base_key,
        width = p.width or "100%",
        gap = p.gap or tokens.list_item.group_gap,
    }, rows)
end

-- Indicators & 35 MaterialShapes
function m3e.shape(name: string, props: any?): any
    return indicators.shape(resolve_theme(props), name, props)
end

function m3e.loading_indicator(props: any?): any
    return indicators.loading_indicator(resolve_theme(props), props)
end

function m3e.progress(props_or_value: any?, opts: any?): any
    local p: any
    if type(props_or_value) == "number" then
        p = if type(opts) == "table" then table.clone(opts) else {}
        p.value = props_or_value
    else
        p = props_or_value
    end
    return indicators.progress(resolve_theme(p), p)
end

function m3e.circular_progress(props_or_value: any?, opts: any?): any
    local p: any
    if type(props_or_value) == "number" then
        p = if type(opts) == "table" then table.clone(opts) else {}
        p.value = props_or_value
    else
        p = props_or_value
    end
    return indicators.circular_progress(resolve_theme(p), p)
end

-- Inputs & Expressive Button Collections
function m3e.checkbox(props_or_checked: any, on_change: any?, opts: any?): any
    local p: any
    if type(props_or_checked) == "boolean" then
        p = if type(opts) == "table" then table.clone(opts) else {}
        p.checked = props_or_checked
        p.on_change = on_change
    else
        p = props_or_checked
    end
    return inputs.checkbox(resolve_theme(p), p)
end

function m3e.radio(props: any): any
    return inputs.radio(resolve_theme(props), props)
end

function m3e.text_field(props: any): any
    return inputs.text_field(resolve_theme(props), props)
end

function m3e.button_group(props: any): any
    return inputs.button_group(resolve_theme(props), props)
end

function m3e.split_button(props: any): any
    return inputs.split_button(resolve_theme(props), props)
end

function m3e.fab_menu(props: any): any
    return inputs.fab_menu(resolve_theme(props), props)
end

-- Navigation & Toolbars
function m3e.top_app_bar(props: any): any
    return navigation.top_app_bar(resolve_theme(props), props)
end

function m3e.navigation_bar(props: any): any
    return navigation.navigation_bar(resolve_theme(props), props)
end

function m3e.navigation_rail(props: any): any
    return navigation.navigation_rail(resolve_theme(props), props)
end

function m3e.tabs(props: any): any
    return navigation.tabs(resolve_theme(props), props)
end

function m3e.floating_toolbar(props: any?, children: any?): any
    return navigation.floating_toolbar(resolve_theme(props), props, children)
end

function m3e.docked_toolbar(props: any?, children: any?): any
    return navigation.docked_toolbar(resolve_theme(props), props, children)
end

-- Overlays & Feedback
function m3e.dialog(props: any): any
    return overlays.dialog(resolve_theme(props), props)
end

function m3e.bottom_sheet(props: any, children: any?): any
    return overlays.bottom_sheet(resolve_theme(props), props, children)
end

function m3e.menu(props: any): any
    return overlays.menu(resolve_theme(props), props)
end

function m3e.snackbar(props: any): any
    return overlays.snackbar(resolve_theme(props), props)
end

function m3e.tooltip(props: any, child: any): any
    return overlays.tooltip(resolve_theme(props), props, child)
end

function m3e.rich_tooltip(props: any, child: any): any
    return overlays.rich_tooltip(resolve_theme(props), props, child)
end

-- Additional M3 Components (Search, Drawers, Pickers, Carousel)
function m3e.search_bar(props: any): any
    return search.search_bar(resolve_theme(props), props)
end

function m3e.search_view(props: any): any
    return search.search_view(resolve_theme(props), props)
end

function m3e.navigation_drawer(props: any): any
    return extras.navigation_drawer(resolve_theme(props), props)
end

function m3e.side_sheet(props: any, children: any?): any
    return extras.side_sheet(resolve_theme(props), props, children)
end

function m3e.carousel(props: any): any
    return extras.carousel(resolve_theme(props), props)
end

function m3e.date_picker(props: any): any
    return extras.date_picker(resolve_theme(props), props)
end

function m3e.time_picker(props: any): any
    return extras.time_picker(resolve_theme(props), props)
end

-- Zero-boilerplate entrypoint: creates a window, theme, and root surface in one call.
function m3e.app(opts: any?, render_fn: (Theme, any) -> any): any
    local o = opts or {}
    local active_theme = o.theme or m3e.theme({
        seed = o.seed,
        wallpaper = o.wallpaper,
        mode = o.mode,
        variant = o.variant,
        contrast = o.contrast,
        spec = o.spec,
        motion = o.motion,
        font = o.font,
        font_emphasized = o.font_emphasized,
    })
    return ui.window({
        layer = o.layer or "top",
        anchor = o.anchor,
        width = o.width or 400,
        height = o.height or 500,
        margin = o.margin,
        exclusive_zone = o.exclusive_zone,
        keyboard = o.keyboard or "on_demand",
        input = o.input,
        namespace = o.namespace or "hati-app",
        output = o.output,
    }, function(win)
        return m3e.surface({
            theme = active_theme,
            role = o.role or "surface_container",
            shape = o.shape or "extra_large",
            width = "100%",
            height = "100%",
            padding = o.padding,
            gap = o.gap,
            direction = o.direction,
            align = o.align,
            justify = o.justify,
            clip = true,
        }, function(t)
            return render_fn(t, win)
        end)
    end)
end

return m3e

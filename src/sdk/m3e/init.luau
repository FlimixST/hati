--!strict

local ui = require("@hati/ui")
local state = require("@hati/state")
local color = require("@hati/m3e/color")
local motion = require("@hati/m3e/motion")
local tokens = require("@hati/m3e/tokens")
local shapes = require("@hati/m3e/shapes")
local common = require("@hati/m3e/common")
local indicators = require("@hati/m3e/indicators")
local inputs = require("@hati/m3e/inputs")
local navigation = require("@hati/m3e/navigation")
local overlays = require("@hati/m3e/overlays")
local search = require("@hati/m3e/search")
local extras = require("@hati/m3e/extras")
local tree = require("@hati/ui/tree")
local window_mod = require("@hati/ui/window")

export type ItemId = common.ItemId
export type ListItemProps = {
    key: string?,
    id: ItemId?,
    theme: tokens.Theme?,
    overline: string?,
    headline: string?,
    supporting: string?,
    leading: ui.Node?,
    trailing: ui.Node?,
    selected: boolean?,
    disabled: boolean?,
    position: ("single" | "first" | "middle" | "last")?,
    background: ui.Color?,
    radius: (tree.Radii | string)?,
    min_height: number?,
    on_click: (() -> ())?,
}

export type ListProps = {
    key: string?,
    theme: tokens.Theme?,
    items: { ListItemProps },
    selected: ItemId?,
    width: (number | string)?,
    gap: number?,
    on_select: ((id: ItemId, item: ListItemProps) -> ())?,
}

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
m3e.scroll = ui.scroll
m3e.popup = ui.popup
m3e.virtual_list = ui.virtual_list

export type Theme = tokens.Theme

local theme_cache: { [string]: Theme } = {}
local theme_cache_count = 0
local THEME_CACHE_MAX = 32
local wallpaper_seed_cache: { [string]: string } = {}
local wallpaper_cache_count = 0
local WALLPAPER_CACHE_MAX = 32

local function is_hex_color(value: string): boolean
    return value:byte(1) == 35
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
    if wallpaper_seed_cache[path] == nil then
        if wallpaper_cache_count >= WALLPAPER_CACHE_MAX then
            table.clear(wallpaper_seed_cache)
            wallpaper_cache_count = 0
        end
        wallpaper_cache_count += 1
    end
    wallpaper_seed_cache[path] = hex
    return hex
end

export type ThemeOptions = {
    seed: (string | color.RGBA)?,
    wallpaper: string?,
    no_cache: boolean?,
    mode: ("dark" | "light")?,
    variant: ("expressive" | "tonal_spot" | "vibrant" | "neutral" | "monochrome" | "content" | "fidelity")?,
    contrast: number?,
    spec: ("2025" | "2021")?,
    motion: ("expressive" | "standard")?,
    font: string?,
    font_emphasized: string?,
    icon_font: string?,
}

local function seed_key(seed: string | color.RGBA): string
    if type(seed) == "string" then
        return seed
    end
    return string.format(
        "%d,%d,%d,%d",
        seed[1] or 0,
        seed[2] or 0,
        seed[3] or 0,
        seed[4] or 255
    )
end

function m3e.theme(opts: (string | ThemeOptions)?): Theme
    local o: ThemeOptions = if type(opts) == "string"
        then (if is_hex_color(opts) then { seed = opts } else { wallpaper = opts })
        else opts or {}
    local seed = o.seed or (if o.wallpaper then m3e.seed_from_image(o.wallpaper, o.no_cache) else "#6750A4")
    local mode = o.mode or "dark"
    local variant = o.variant or "tonal_spot"
    local contrast = o.contrast or 0.0
    local spec = o.spec or "2025"
    local motion_name = if o.motion == "standard" then "standard" else "expressive"
    local font = o.font
    local font_emph = o.font_emphasized or font
    local icon_font = o.icon_font

    local key = string.format(
        "%s|%s|%s|%.2f|%s|%s|%s|%s|%s",
        seed_key(seed),
        mode,
        variant,
        contrast,
        spec,
        motion_name,
        font or "",
        font_emph or "",
        icon_font or ""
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
        icon_font = icon_font,
    }
    if theme_cache_count >= THEME_CACHE_MAX then
        table.clear(theme_cache)
        theme_cache_count = 0
    end
    theme_cache[key] = built
    theme_cache_count += 1
    return built
end

local current_theme: Theme = m3e.theme({ seed = "#6750A4", mode = "dark", variant = "tonal_spot" })

function m3e.setup(seed_or_opts: (string | ThemeOptions)?): Theme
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

function m3e.with_theme<T>(theme: Theme, fn: () -> T): T
    local prev = current_theme
    current_theme = theme
    local ok, result = pcall(fn)
    current_theme = prev
    if not ok then
        error(result, 0)
    end
    return result
end

type HasTheme = { theme: Theme? }

local function resolve_theme(props: HasTheme?): Theme
    if props and props.theme then
        return props.theme
    end
    return current_theme
end

type M3EBoxProps = ui.Layout & {
    key: string?,
    style: ui.Layout?,
    opacity: number?,
    background: ui.Color?,
    radius: (tree.Radii | string)?,
    border_width: number?,
    border_color: ui.Color?,
    shadow: (tree.Shadow | boolean)?,
    clip: boolean?,
    ripple_color: ui.Color?,
    cursor: string?,
    focusable: boolean?,
    focus_ring: tree.FocusRing?,
    interactive: boolean?,
    children: ui.Children?,
    on_click: tree.Click?,
    on_right_click: tree.Click?,
    on_middle_click: tree.Click?,
    on_press: tree.Press?,
    on_release: tree.Press?,
    on_hover: ((boolean) -> ())?,
    on_drag: tree.Click?,
    on_scroll: ((number, number, ui.Node) -> ())?,
    on_key: tree.KeyHandler?,
}

export type SurfaceProps = M3EBoxProps & {
    theme: Theme?,
    role: string?,
    elevation: number?,
}

export type TextProps = {
    theme: Theme?,
    key: string?,
    style: string?,
    font_size: number?,
    line_height: number?,
    color: ui.Color?,
    font: string?,
    text_align: string?,
    width: (number | string)?,
    height: (number | string)?,
    flex_grow: number?,
    flex_shrink: number?,
    margin: (number | string)?,
    margin_x: (number | string)?,
    margin_y: (number | string)?,
}

export type IconProps = {
    theme: Theme?,
    key: string?,
    size: number?,
    color: ui.Color?,
    width: (number | string)?,
    height: (number | string)?,
    margin: (number | string)?,
}

export type FabProps = {
    theme: Theme?,
    key: string?,
    size: ("s" | "m" | "l")?,
    variant: ("primary" | "secondary" | "tertiary" | "surface")?,
    icon: ui.IconSource?,
    label: string?,
    disabled: boolean?,
    font: string?,
    on_click: (() -> ())?,
}

export type ChipProps = {
    theme: Theme?,
    key: string?,
    label: string?,
    icon: ui.IconSource?,
    selected: boolean?,
    disabled: boolean?,
    font: string?,
    width: (number | string)?,
    height: number?,
    flex: number?,
    flex_grow: number?,
    on_click: (() -> ())?,
}

export type CardProps = M3EBoxProps & {
    theme: Theme?,
    variant: ("filled" | "elevated" | "outlined")?,
}

export type BadgeProps = {
    key: string?,
    theme: Theme?,
    label: (string | number)?,
    background: ui.Color?,
    color: ui.Color?,
}

export type DividerProps = {
    key: string?,
    theme: Theme?,
    vertical: boolean?,
    inset: number?,
    color: ui.Color?,
}

export type AppOptions = ThemeOptions & {
    theme: Theme?,
    layer: ("background" | "bottom" | "top" | "overlay")?,
    anchor: { "top" | "bottom" | "left" | "right" }?,
    width: number?,
    height: number?,
    margin: { top: number?, right: number?, bottom: number?, left: number? }?,
    exclusive_zone: number?,
    keyboard: ("none" | "exclusive" | "on_demand")?,
    input: ("normal" | "passthrough")?,
    namespace: string?,
    output: string?,
    role: string?,
    radius: (tree.Radii | string)?,
    padding: (number | string)?,
    gap: number?,
    direction: string?,
    align: string?,
    justify: string?,
}

function m3e.surface(props: SurfaceProps?, children: (ui.Children | (Theme) -> ui.Children?)?): ui.Node
    local p: SurfaceProps = props or ({} :: SurfaceProps)
    local theme = resolve_theme(p)
    local prev = current_theme
    current_theme = theme

    local role = p.role or "surface_container"
    local bg = common.resolve_color(theme, p.background) or theme.colors[role] or theme.colors.surface_container
    local radius = common.resolve_radius(theme, p.radius) or 0
    local shadow = if p.shadow ~= nil then p.shadow else tokens.shadow(theme, p.elevation)

    local built_children: ui.Children? = nil
    if type(children) == "function" then
        local ok, res = pcall(children, theme)
        current_theme = prev
        if not ok then
            error(res, 0)
        end
        built_children = res
    else
        current_theme = prev
        built_children = children
    end

    local raw: { [string]: any } = table.clone(p :: any)
    raw.theme = nil
    raw.role = nil
    raw.elevation = nil
    local box_props: ui.BoxProps = raw :: ui.BoxProps
    box_props.background = bg
    box_props.radius = radius
    box_props.shadow = shadow
    if p.border_color ~= nil then
        box_props.border_color = common.resolve_color(theme, p.border_color) or theme.colors.outline_variant
    end
    return ui.box(box_props, built_children)
end

function m3e.text(value: unknown, props: (string | TextProps)?): ui.Node
    local p: TextProps = if type(props) == "string" then { style = props } elseif props then props else {}
    local theme = resolve_theme(p)
    local style_name = p.style or "body_medium"
    local tmap: { [string]: { size: number, line_height: number, weight: number } } = theme.typography
    local spec = tmap[style_name] or theme.typography.body_medium
    return ui.text(value, {
        key = p.key,
        font_size = p.font_size or spec.size,
        line_height = p.line_height or spec.line_height,
        color = common.resolve_color(theme, p.color) or theme.colors.on_surface,
        font = p.font or (if spec.weight >= 500 then theme.font_emphasized else theme.font),
        text_align = p.text_align,
        width = p.width,
        height = p.height,
        flex_grow = p.flex_grow,
        flex_shrink = p.flex_shrink,
        margin = p.margin,
        margin_x = p.margin_x,
        margin_y = p.margin_y,
    })
end

function m3e.icon(src: ui.IconSource, props: IconProps?): ui.Node
    local p: IconProps = props or {}
    local theme = resolve_theme(p)
    local resolved: ui.IconSource = if type(src) == "table" and src.font == nil
        then { glyph = src.glyph, font = theme.icon_font or theme.font }
        else src
    return ui.icon(resolved, {
        key = p.key,
        size = p.size or 20,
        color = common.resolve_color(theme, p.color) or theme.colors.on_surface,
        width = p.width,
        height = p.height,
        margin = p.margin,
    })
end

export type SizeToken = common.ButtonSize
export type WidthVariant = "narrow" | "default" | "wide"
export type ButtonVariant = "filled" | "tonal" | "elevated" | "outlined" | "text" | "error" | "error_tonal"
export type IconButtonVariant = "standard" | "filled" | "tonal" | "outlined"
export type ShapeMode = "round" | "square"

export type ButtonProps = {
    key: string?,
    theme: Theme?,
    label: string?,
    icon: ui.IconSource?,
    variant: ButtonVariant?,
    size: SizeToken?,
    shape: ShapeMode?,
    selected: boolean?,
    disabled: boolean?,
    width: (number | string)?,
    height: number?,
    min_width: number?,
    flex: number?,
    flex_grow: number?,
    padding_x: number?,
    font: string?,
    on_click: (() -> ())?,
}

export type IconButtonProps = {
    key: string?,
    theme: Theme?,
    icon: ui.IconSource?,
    variant: IconButtonVariant?,
    size: (SizeToken | number)?,
    width_variant: WidthVariant?,
    shape: ShapeMode?,
    icon_size: number?,
    width: number?,
    selected: boolean?,
    disabled: boolean?,
    on_click: (() -> ())?,
}

local function icon_button_size(size: SizeToken)
    if size == "xs" then return tokens.icon_button.xs end
    if size == "m" then return tokens.icon_button.m end
    if size == "l" then return tokens.icon_button.l end
    if size == "xl" then return tokens.icon_button.xl end
    return tokens.icon_button.s
end

function m3e.button(props: ButtonProps): ui.Node
    local p = props
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_btn")
    local variant = p.variant or "filled"
    local size_tok = common.button_size(p.size)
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
    local overlay_a = ui.spring(key .. ":a", common.state_alpha(theme, inter, disabled), theme.motion.fast_effects)
    local outline_w = size_tok.outline_width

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
        children[#children + 1] = common.render_icon(theme, p.icon, size_tok.icon_size, fg)
    end
    if p.label ~= nil then
        local tspec = theme.typography[size_tok.text] or theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            font_size = tspec.size,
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
        background = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        shadow = tokens.shadow(theme, elev),
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = common.focus_ring(theme),
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, children)
end

function m3e.icon_button(props: IconButtonProps?): ui.Node
    local p: IconButtonProps = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_ibtn")
    local variant = p.variant or "standard"
    local selected = p.selected == true
    local disabled = p.disabled == true
    local shape_mode = p.shape or "round"
    local width_mode = p.width_variant or "default"
    local inter = ui.interaction(key)

    local tok = if type(p.size) == "string"
        then icon_button_size(p.size)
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
    local square_r = tok.square_radius
    local rest_radius = if shape_mode == "square"
        then (if selected then round_r else square_r)
        else (if selected then (tok.selected_radius or square_r) else round_r)
    local target_radius = if inter.pressed and not disabled then tok.pressed_radius else rest_radius
    local radius = ui.spring(key .. ":r", target_radius, theme.motion.fast_spatial)
    local overlay_a = ui.spring(key .. ":a", common.state_alpha(theme, inter, disabled), theme.motion.fast_effects)
    local outline_w = tok.outline_width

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
        then common.render_icon(theme, p.icon, icon_sz, fg)
        else nil

    return ui.box({
        key = key,
        width = width,
        height = height,
        align = "center",
        justify = "center",
        background = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = common.focus_ring(theme),
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, child)
end

function m3e.fab(props: FabProps?): ui.Node
    local p: FabProps = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_fab")
    local size_name = p.size or "m"
    local tok = tokens.fab[size_name] or tokens.fab.m
    local variant = p.variant or "primary"
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local bg: ui.Color
    local fg: ui.Color
    if disabled then
        bg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_container)
        fg = ui.with_alpha(theme.colors.on_surface, theme.state.disabled_content)
    elseif variant == "secondary" then
        bg = theme.colors.secondary_container
        fg = theme.colors.on_secondary_container
    elseif variant == "tertiary" then
        bg = theme.colors.tertiary_container
        fg = theme.colors.on_tertiary_container
    elseif variant == "surface" then
        bg = theme.colors.surface_container_high
        fg = theme.colors.primary
    else
        bg = theme.colors.primary_container
        fg = theme.colors.on_primary_container
    end

    if not disabled then
        bg = common.state_layer_bg(theme, key, bg, fg, inter, false)
    end

    local radius = ui.spring(
        key .. ":r",
        if inter.pressed and not disabled then tok.radius * 0.7 else tok.radius,
        theme.motion.fast_spatial
    )

    local children = {}
    if p.icon then
        children[#children + 1] = common.render_icon(theme, p.icon, tok.icon_size, fg)
    end
    if p.label then
        local tspec = theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            font_size = tspec.size,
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
        background = bg,
        radius = radius,
        shadow = if not disabled then tokens.shadow(theme, if inter.hovered then 4 else 3) else nil,
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = common.focus_ring(theme),
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, children)
end

export type SwitchProps = {
    theme: Theme?, key: string?, disabled: boolean?, checked: boolean?,
    on_change: ((boolean) -> ())?,
}

function m3e.switch(props: SwitchProps): ui.Node
    local p = props
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_sw")
    local checked = p.checked == true
    local change = p.on_change
    local disabled = p.disabled == true
    local inter = ui.interaction(key)

    local progress = ui.spring(key .. ":p", if checked then 1 else 0, theme.motion.fast_spatial)
    local target_thumb = if inter.pressed and not disabled
        then tokens.switch.pressed_handle
        elseif checked then tokens.switch.selected_handle
        else tokens.switch.unselected_handle
    local thumb_d = ui.spring(key .. ":d", target_thumb, theme.motion.fast_spatial)
    local hover_a = ui.spring(key .. ":a", common.state_alpha(theme, inter, disabled), theme.motion.fast_effects)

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
        focus_ring = common.focus_ring(theme),
        radius = track_h * 0.5,
        interactive = not disabled,
        on_click = if not disabled and change
            then function()
                change(not checked)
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

export type SliderProps = {
    theme: Theme?, key: string?, disabled: boolean?, value: number?,
    min: number?, max: number?, step: number?, width: (string | number)?, flex_grow: number?,
    on_change: ((number) -> ())?,
}

function m3e.slider(props: SliderProps): ui.Node
    local p = props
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
        local change = p.on_change
        if not change then return end
        if disabled or box.w <= 0 then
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
        change(next_v)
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
        focus_ring = common.focus_ring(theme),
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
                radius = { th * 0.5, 2, 2, th * 0.5 },
            })
        end

        local inactive_x = hx + gap
        local inactive_w = math.max(0, (box.x + box.w) - inactive_x)
        if inactive_w > 1 then
            draw:rect(inactive_x, ty, inactive_w, th, inactive_c, {
                radius = { 2, th * 0.5, th * 0.5, 2 },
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

function m3e.chip(props: ChipProps): ui.Node
    local p = props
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
    local overlay_a = ui.spring(key .. ":a", common.state_alpha(theme, inter, disabled), theme.motion.fast_effects)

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
        children[#children + 1] = common.render_icon(theme, p.icon, tokens.chip.icon_size, fg)
    end
    if p.label ~= nil then
        local tspec = theme.typography.label_large
        children[#children + 1] = ui.text(p.label, {
            font_size = tspec.size,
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
        background = bg,
        radius = radius,
        border_width = border_w,
        border_color = border_c,
        ripple_color = if not disabled then fg else nil,
        cursor = if not disabled then "pointer" else "default",
        focusable = not disabled,
        focus_ring = common.focus_ring(theme),
        interactive = not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, children)
end

function m3e.card(props_or_children: (CardProps | ui.Children)?, children: ui.Children?): ui.Node
    local p: CardProps
    local ch: ui.Children? = children
    if children == nil and type(props_or_children) == "table" and ((props_or_children :: ui.Node).kind ~= nil or (props_or_children :: { ui.Child })[1] ~= nil) then
        p = {} :: CardProps
        ch = props_or_children :: ui.Children
    else
        p = (props_or_children or {}) :: CardProps
    end
    local theme = resolve_theme(p)
    local variant = p.variant or "filled"
    local key = p.key or ui.next_key("m3_card")
    local clickable = p.on_click ~= nil
    local inter: ui.Interaction = if clickable then ui.interaction(key) else common.EMPTY_INTERACTION

    local bg: ui.Color = theme.colors.surface_container_highest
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
        bg = common.state_layer_bg(theme, key, bg, theme.colors.on_surface, inter, false)
    end

    local raw: { [string]: any } = table.clone(p :: any)
    raw.theme = nil
    raw.variant = nil
    local box_props: ui.BoxProps = raw :: ui.BoxProps
    box_props.key = key
    box_props.background = common.resolve_color(theme, p.background) or bg
    box_props.radius = common.resolve_radius(theme, p.radius) or tokens.card.radius
    box_props.padding = if p.padding ~= nil then p.padding else tokens.card.padding
    box_props.border_width = if p.border_width ~= nil then p.border_width else border_w
    box_props.border_color = common.resolve_color(theme, p.border_color) or border_c
    box_props.shadow = if p.shadow ~= nil then p.shadow else tokens.shadow(theme, elev)
    if clickable then
        box_props.ripple_color = theme.colors.on_surface
        box_props.focusable = true
        box_props.focus_ring = common.focus_ring(theme)
    end
    if p.direction == "row" then
        return ui.row(box_props, ch)
    end
    return ui.column(box_props, ch)
end

function m3e.badge(props_or_label: (string | number | BadgeProps)?): ui.Node
    local p: BadgeProps = if type(props_or_label) == "string" or type(props_or_label) == "number"
        then { label = tostring(props_or_label) }
        elseif props_or_label then props_or_label
        else {}
    local theme = resolve_theme(p)
    local bg = common.resolve_color(theme, p.background) or theme.colors.error
    local fg = common.resolve_color(theme, p.color) or theme.colors.on_error
    if p.label == nil then
        local s = tokens.badge.dot_size
        return ui.box({ key = p.key, width = s, height = s, background = bg, radius = s * 0.5 })
    end
    local tspec = theme.typography.label_small
    return ui.box({
        key = p.key,
        height = tokens.badge.height,
        min_width = tokens.badge.height,
        padding_x = tokens.badge.padding_x,
        align = "center",
        justify = "center",
        background = bg,
        radius = tokens.badge.height * 0.5,
    }, ui.text(p.label, { font_size = tspec.size, line_height = tspec.line_height, color = fg, font = theme.font }))
end

function m3e.divider(props: DividerProps?): ui.Node
    local p: DividerProps = props or {}
    local theme = resolve_theme(p)
    local vertical = p.vertical == true
    local inset = p.inset or 0
    return ui.box({
        key = p.key,
        width = if vertical then tokens.divider.thickness else "100%",
        height = if vertical then "100%" else tokens.divider.thickness,
        margin_x = if not vertical then inset else 0,
        margin_y = if vertical then inset else 0,
        background = common.resolve_color(theme, p.color) or theme.colors.outline_variant,
    })
end

function m3e.list_item(props: ListItemProps?): ui.Node
    local p: ListItemProps = props or {}
    local theme = resolve_theme(p)
    local key = p.key or ui.next_key("m3_li")
    local clickable = p.on_click ~= nil
    local selected = p.selected == true
    local disabled = p.disabled == true
    local inter: ui.Interaction = if clickable and not disabled
        then ui.interaction(key)
        else common.EMPTY_INTERACTION

    local base_bg: color.RGBA = if selected
        then theme.colors.secondary_container
        elseif p.background ~= nil then ui.color(common.resolve_color(theme, p.background))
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
        local overlay_a = ui.spring(key .. ":a", common.state_alpha(theme, inter, false), theme.motion.fast_effects)
        if overlay_a > 0.001 then
            bg = if bg[4] == 0 then ui.with_alpha(fg, overlay_a) else ui.blend(bg, fg, overlay_a)
        end
    end

    local radius: tree.Radii
    if p.radius ~= nil then
        radius = common.resolve_radius(theme, p.radius) or theme.shape.medium
    elseif p.position ~= nil then
        local out_r = tokens.list_item.outer_radius
        local in_r = if selected or inter.pressed then tokens.list_item.selected_radius else tokens.list_item.inner_radius
        if p.position == "single" or selected then
            radius = out_r
        elseif p.position == "first" then
            radius = { out_r, out_r, in_r, in_r }
        elseif p.position == "last" then
            radius = { in_r, in_r, out_r, out_r }
        else
            radius = in_r
        end
    else
        radius = theme.shape.medium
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
        background = bg,
        radius = radius,
        ripple_color = if clickable and not disabled then fg else nil,
        cursor = if clickable and not disabled then "pointer" else "default",
        focusable = clickable and not disabled,
        focus_ring = common.focus_ring(theme),
        interactive = clickable and not disabled,
        on_click = if not disabled then p.on_click else nil,
    }, row_children)
end

-- Expressive grouped list with capsule outer/inner corner radii (M3E ListTokens).
function m3e.list(props: ListProps): ui.Node
    local p: ListProps = props
    local theme = resolve_theme(p)
    local items = p.items or {}
    local count = #items
    local base_key = p.key or ui.next_key("m3_list")
    local rows = {}

    for i, item in ipairs(items) do
        local pos: "single" | "first" | "last" | "middle" = if count == 1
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
        local on_select = p.on_select
        if item_props.on_click == nil and on_select ~= nil then
            item_props.on_click = function()
                on_select(item.id or i, item)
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

function m3e.shape(name: string, props: indicators.ShapeProps?): ui.Node
    return indicators.shape(resolve_theme(props), name, props)
end

function m3e.loading_indicator(props: indicators.LoadingIndicatorProps?): ui.Node
    return indicators.loading_indicator(resolve_theme(props), props)
end

function m3e.progress(props: indicators.ProgressProps?): ui.Node
    return indicators.progress(resolve_theme(props), props)
end

function m3e.circular_progress(props: indicators.CircularProgressProps?): ui.Node
    return indicators.circular_progress(resolve_theme(props), props)
end

function m3e.checkbox(props: inputs.CheckboxProps?): ui.Node
    return inputs.checkbox(resolve_theme(props), props)
end

function m3e.radio(props: inputs.RadioProps?): ui.Node
    return inputs.radio(resolve_theme(props), props)
end

function m3e.text_field(props: inputs.TextFieldProps?): ui.Node
    return inputs.text_field(resolve_theme(props), props)
end

function m3e.button_group(props: inputs.ButtonGroupProps?): ui.Node
    return inputs.button_group(resolve_theme(props), props)
end

function m3e.split_button(props: inputs.SplitButtonProps?): ui.Node
    return inputs.split_button(resolve_theme(props), props)
end

function m3e.fab_menu(props: inputs.FabMenuProps?): ui.Node
    return inputs.fab_menu(resolve_theme(props), props)
end

function m3e.top_app_bar(props: navigation.TopAppBarProps?): ui.Node
    return navigation.top_app_bar(resolve_theme(props), props)
end

function m3e.navigation_bar(props: navigation.NavigationBarProps?): ui.Node
    return navigation.navigation_bar(resolve_theme(props), props)
end

function m3e.navigation_rail(props: navigation.NavigationRailProps?): ui.Node
    return navigation.navigation_rail(resolve_theme(props), props)
end

function m3e.tabs(props: navigation.TabsProps?): ui.Node
    return navigation.tabs(resolve_theme(props), props)
end

function m3e.floating_toolbar(props: navigation.FloatingToolbarProps?, children: ui.Children?): ui.Node
    return navigation.floating_toolbar(resolve_theme(props), props, children)
end

function m3e.docked_toolbar(props: navigation.DockedToolbarProps?, children: ui.Children?): ui.Node
    return navigation.docked_toolbar(resolve_theme(props), props, children)
end

function m3e.dialog(props: overlays.DialogProps?): ui.Node?
    return overlays.dialog(resolve_theme(props), props)
end

function m3e.bottom_sheet(props: overlays.BottomSheetProps?, children: ui.Children?): ui.Node?
    return overlays.bottom_sheet(resolve_theme(props), props, children)
end

function m3e.menu(props: overlays.MenuProps?): ui.Node?
    return overlays.menu(resolve_theme(props), props)
end

function m3e.snackbar(props: overlays.SnackbarProps?): ui.Node?
    return overlays.snackbar(resolve_theme(props), props)
end

function m3e.tooltip(props: overlays.TooltipProps?, child: ui.Node?): ui.Node
    return overlays.tooltip(resolve_theme(props), props, child)
end

function m3e.rich_tooltip(props: overlays.RichTooltipProps?, child: ui.Node?): ui.Node
    return overlays.rich_tooltip(resolve_theme(props), props, child)
end

function m3e.search_bar(props: search.SearchBarProps?): ui.Node
    return search.search_bar(resolve_theme(props), props)
end

function m3e.search_view<T>(props: search.SearchViewProps<T>?): ui.Node
    return search.search_view(resolve_theme(props), props)
end

function m3e.navigation_drawer(props: extras.DrawerProps?): ui.Node?
    return extras.navigation_drawer(resolve_theme(props), props)
end

function m3e.side_sheet(props: extras.SideSheetProps?, children: ui.Children?): ui.Node?
    return extras.side_sheet(resolve_theme(props), props, children)
end

function m3e.carousel(props: extras.CarouselProps?): ui.Node
    return extras.carousel(resolve_theme(props), props)
end

function m3e.date_picker(props: extras.DatePickerProps?): ui.Node
    return extras.date_picker(resolve_theme(props), props)
end

function m3e.time_picker(props: extras.TimePickerProps?): ui.Node
    return extras.time_picker(resolve_theme(props), props)
end

function m3e.app(opts: AppOptions?, render_fn: (Theme, window_mod.WindowInstance) -> ui.Children?): window_mod.WindowInstance
    local o: AppOptions = opts or ({} :: AppOptions)
    local active_theme = o.theme or m3e.theme(o)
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
    }, function(win: window_mod.WindowInstance)
        return m3e.surface({
            theme = active_theme,
            role = o.role or "surface_container",
            radius = o.radius or "extra_large",
            width = "100%",
            height = "100%",
            padding = o.padding,
            gap = o.gap,
            direction = o.direction,
            align = o.align,
            justify = o.justify,
            clip = true,
        }, function(t: Theme)
            return render_fn(t, win)
        end)
    end)
end

return m3e

--!strict

-- Material 3 Expressive design tokens (AndroidX compose.material3 v41.1.19).

local color = require("./color")
local motion = require("./motion")

local tokens = {}

local shape: { [string]: number } = {
    none = 0,
    extra_small = 4,
    small = 8,
    medium = 12,
    large = 16,
    large_increased = 20,
    extra_large = 28,
    extra_large_increased = 32,
    extra_extra_large = 48,
    full = 9999,
}
tokens.shape = shape

export type Elevation = { blur: number, offset_y: number, alpha: number }

local elevation: { [string]: Elevation } = {
    level0 = { blur = 0, offset_y = 0, alpha = 0.0 },
    level1 = { blur = 4, offset_y = 1, alpha = 42 / 255 },
    level2 = { blur = 8, offset_y = 2, alpha = 56 / 255 },
    level3 = { blur = 14, offset_y = 4, alpha = 68 / 255 },
    level4 = { blur = 18, offset_y = 6, alpha = 76 / 255 },
    level5 = { blur = 24, offset_y = 8, alpha = 88 / 255 },
}
tokens.elevation = elevation

tokens.state = {
    hover = 0.08,
    focus = 0.10,
    pressed = 0.10,
    dragged = 0.16,
    disabled_container = 0.12,
    disabled_content = 0.38,
}

export type TypographyRole = { size: number, line_height: number, weight: number }

local typography: { [string]: TypographyRole } = {
    display_large = { size = 57, line_height = 64, weight = 400 },
    display_medium = { size = 45, line_height = 52, weight = 400 },
    display_small = { size = 36, line_height = 44, weight = 400 },
    headline_large = { size = 32, line_height = 40, weight = 400 },
    headline_medium = { size = 28, line_height = 36, weight = 400 },
    headline_small = { size = 24, line_height = 32, weight = 400 },
    title_large = { size = 22, line_height = 28, weight = 400 },
    title_medium = { size = 16, line_height = 24, weight = 500 },
    title_small = { size = 14, line_height = 20, weight = 500 },
    body_large = { size = 16, line_height = 24, weight = 400 },
    body_medium = { size = 14, line_height = 20, weight = 400 },
    body_small = { size = 12, line_height = 16, weight = 400 },
    label_large = { size = 14, line_height = 20, weight = 500 },
    label_medium = { size = 12, line_height = 16, weight = 500 },
    label_small = { size = 11, line_height = 16, weight = 500 },

    display_large_emphasized = { size = 57, line_height = 64, weight = 500 },
    display_medium_emphasized = { size = 45, line_height = 52, weight = 500 },
    display_small_emphasized = { size = 36, line_height = 44, weight = 500 },
    headline_large_emphasized = { size = 32, line_height = 40, weight = 500 },
    headline_medium_emphasized = { size = 28, line_height = 36, weight = 500 },
    headline_small_emphasized = { size = 24, line_height = 32, weight = 500 },
    title_large_emphasized = { size = 22, line_height = 28, weight = 500 },
    title_medium_emphasized = { size = 16, line_height = 24, weight = 600 },
    title_small_emphasized = { size = 14, line_height = 20, weight = 600 },
    body_large_emphasized = { size = 16, line_height = 24, weight = 500 },
    body_medium_emphasized = { size = 14, line_height = 20, weight = 500 },
    body_small_emphasized = { size = 12, line_height = 16, weight = 500 },
    label_large_emphasized = { size = 14, line_height = 20, weight = 600 },
    label_medium_emphasized = { size = 12, line_height = 16, weight = 600 },
    label_small_emphasized = { size = 11, line_height = 16, weight = 600 },
}
tokens.typography = typography

tokens.button = {
    xs = {
        height = 32,
        padding_x = 12,
        icon_size = 20,
        gap = 4,
        pressed_radius = 8,
        square_radius = 12,
        outline_width = 1,
        text = "label_large",
    },
    s = {
        height = 40,
        padding_x = 16,
        icon_size = 20,
        gap = 8,
        pressed_radius = 8,
        square_radius = 12,
        outline_width = 1,
        text = "label_large",
    },
    m = {
        height = 56,
        padding_x = 24,
        icon_size = 24,
        gap = 8,
        pressed_radius = 12,
        square_radius = 16,
        outline_width = 1,
        text = "title_medium",
    },
    l = {
        height = 96,
        padding_x = 48,
        icon_size = 32,
        gap = 12,
        pressed_radius = 16,
        square_radius = 28,
        outline_width = 2,
        text = "headline_small",
    },
    xl = {
        height = 136,
        padding_x = 64,
        icon_size = 40,
        gap = 16,
        pressed_radius = 16,
        square_radius = 28,
        outline_width = 3,
        text = "headline_large",
    },
}

tokens.button_group = {
    connected_gap = 2,
    standard_gap = 8,
    inner_radius = 8,
    pressed_expand_ratio = 0.12,
}

tokens.split_button = {
    height = 40,
    gap = 2,
    inner_radius = 4,
    trailing_width = 48,
    icon_size = 22,
    xs = {
        height = 32,
        gap = 2,
        inner_radius = 4,
        pressed_inner_radius = 8,
        padding_left = 12,
        padding_right = 10,
        trailing_padding = 13,
        icon_size = 20,
        trailing_icon_size = 22,
        text = "label_large",
    },
    s = {
        height = 40,
        gap = 2,
        inner_radius = 4,
        pressed_inner_radius = 12,
        padding_left = 16,
        padding_right = 12,
        trailing_padding = 13,
        icon_size = 20,
        trailing_icon_size = 22,
        text = "label_large",
    },
    m = {
        height = 56,
        gap = 2,
        inner_radius = 4,
        pressed_inner_radius = 12,
        padding_left = 24,
        padding_right = 24,
        trailing_padding = 15,
        icon_size = 24,
        trailing_icon_size = 26,
        text = "title_medium",
    },
    l = {
        height = 96,
        gap = 2,
        inner_radius = 8,
        pressed_inner_radius = 20,
        padding_left = 48,
        padding_right = 48,
        trailing_padding = 29,
        icon_size = 32,
        trailing_icon_size = 38,
        text = "headline_small",
    },
    xl = {
        height = 136,
        gap = 2,
        inner_radius = 12,
        pressed_inner_radius = 20,
        padding_left = 64,
        padding_right = 64,
        trailing_padding = 43,
        icon_size = 40,
        trailing_icon_size = 50,
        text = "headline_large",
    },
}

tokens.icon_button = {
    xs = {
        height = 32,
        icon_size = 20,
        square_radius = 12,
        selected_radius = 12,
        pressed_radius = 8,
        outline_width = 1,
        narrow_pad = 4,
        default_pad = 6,
        wide_pad = 10,
    },
    s = {
        height = 40,
        icon_size = 24,
        square_radius = 12,
        selected_radius = 12,
        pressed_radius = 8,
        outline_width = 1,
        narrow_pad = 4,
        default_pad = 8,
        wide_pad = 14,
    },
    m = {
        height = 56,
        icon_size = 24,
        square_radius = 16,
        selected_radius = 16,
        pressed_radius = 12,
        outline_width = 1,
        narrow_pad = 12,
        default_pad = 16,
        wide_pad = 24,
    },
    l = {
        height = 96,
        icon_size = 32,
        square_radius = 28,
        selected_radius = 28,
        pressed_radius = 16,
        outline_width = 2,
        narrow_pad = 16,
        default_pad = 32,
        wide_pad = 48,
    },
    xl = {
        height = 136,
        icon_size = 40,
        square_radius = 28,
        selected_radius = 28,
        pressed_radius = 16,
        outline_width = 3,
        narrow_pad = 32,
        default_pad = 48,
        wide_pad = 72,
    },
}

local fab: { [string]: { size: number, icon_size: number, radius: number, padding_x: number } } = {
    s = { size = 40, icon_size = 24, radius = 12, padding_x = 12 },
    m = { size = 56, icon_size = 24, radius = 16, padding_x = 16 },
    l = { size = 96, icon_size = 36, radius = 28, padding_x = 28 },
}
tokens.fab = fab

tokens.switch = {
    track_width = 52,
    track_height = 32,
    track_outline_width = 2,
    unselected_handle = 16,
    selected_handle = 24,
    pressed_handle = 28,
}

tokens.checkbox = {
    box_size = 18,
    state_layer = 40,
    outline_width = 2,
    radius = 2,
}

tokens.radio = {
    icon_size = 20,
    state_layer = 40,
    outline_width = 2,
    dot_size = 10,
}

tokens.text_field = {
    min_height = 56,
    padding_x = 16,
    padding_y = 8,
    radius = 4,
    outline_width = 1,
    focused_outline_width = 2,
    active_indicator_height = 1,
    focused_indicator_height = 2,
}

tokens.slider = {
    track_height = 16,
    handle_height = 44,
    handle_width = 4,
    pressed_handle_width = 2,
    handle_gap = 6,
    stop_size = 4,
}

tokens.chip = {
    height = 32,
    padding_x = 16,
    icon_size = 18,
    gap = 8,
    radius = 8,
    outline_width = 1,
}

tokens.card = {
    radius = 12,
    padding = 16,
    outline_width = 1,
}

tokens.progress = {
    height = 4,
    large_height = 10,
    wave_amplitude = 3,
    wave_wavelength = 40,
    indeterminate_wavelength = 20,
    gap = 4,
    stop_size = 4,
}

tokens.circular_progress = {
    size = 40,
    large_size = 48,
    thickness = 4,
    wave_amplitude = 1.6,
    wave_wavelength = 15,
}

tokens.loading_indicator = {
    container_size = 48,
    indicator_size = 38,
    morph_period_s = 0.65,
}

tokens.navigation_bar = {
    height = 80,
    indicator_width = 64,
    indicator_height = 32,
    icon_size = 24,
}

tokens.navigation_rail = {
    width = 80,
    indicator_width = 56,
    indicator_height = 32,
    icon_size = 24,
}

tokens.top_app_bar = {
    height = 64,
    padding_x = 16,
    gap = 12,
}

tokens.tabs = {
    height = 48,
    indicator_height = 3,
}

tokens.floating_toolbar = {
    height = 64,
    padding = 8,
    gap = 4,
    radius = 9999,
}

tokens.dialog = {
    min_width = 280,
    max_width = 560,
    padding = 24,
    radius = 28,
    gap = 16,
}

tokens.menu = {
    min_width = 112,
    max_width = 280,
    item_height = 48,
    padding_y = 8,
    padding_x = 12,
    radius = 4,
    segmented_radius = 16,
    group_radius = 8,
    group_padding = 4,
    group_gap = 2,
    item_radius = 12,
    active_radius = 24,
    elevation = 2,
}

tokens.snackbar = {
    height = 48,
    padding_x = 16,
    radius = 4,
}

tokens.tooltip = {
    min_height = 24,
    max_width = 320,
    padding_x = 8,
    padding_y = 4,
    radius = 4,
}

tokens.rich_tooltip = {
    max_width = 320,
    padding_x = 16,
    padding_y = 12,
    gap = 8,
    radius = 12,
    elevation = 2,
}

tokens.docked_toolbar = {
    height = 64,
    padding_x = 16,
    min_gap = 4,
    max_gap = 32,
}

tokens.search_bar = {
    height = 56,
    radius = 9999,
    icon_size = 24,
    avatar_size = 30,
    padding_x = 16,
    gap = 16,
    contained_leading_margin = 24,
    contained_trailing_margin = 24,
    contained_gap = 4,
    elevation = 3,
}

tokens.search_view = {
    docked_header_height = 56,
    full_screen_header_height = 72,
    docked_radius = 28,
    contained_bar_radius = 9999,
    contained_results_radius = 12,
    contained_gap = 2,
    contained_margin = 12,
    padding_x = 16,
    gap = 16,
    divider_height = 1,
    elevation = 3,
}

tokens.bottom_sheet = {
    radius = 28,
    handle_width = 32,
    handle_height = 4,
    padding = 20,
}

tokens.badge = {
    dot_size = 6,
    height = 16,
    padding_x = 4,
}

tokens.divider = {
    thickness = 1,
}

tokens.list_item = {
    min_height = 56,
    two_line_height = 72,
    three_line_height = 88,
    padding_x = 16,
    padding_y = 8,
    gap = 16,
    outer_radius = 16,
    inner_radius = 4,
    selected_radius = 16,
    group_gap = 2,
}

export type Theme = {
    mode: string,
    variant: string,
    spec: string,
    contrast: number,
    seed: string | color.RGBA,
    colors: { [string]: color.RGBA },
    motion: motion.MotionScheme,
    shape: typeof(tokens.shape),
    typography: typeof(tokens.typography),
    elevation: typeof(tokens.elevation),
    state: typeof(tokens.state),
    font: string?,
    font_emphasized: string?,
    icon_font: string?,
}

export type Shadow = {
    offset_x: number?,
    offset_y: number?,
    blur: number?,
    spread: number?,
    color: (string | color.RGBA)?,
}

function tokens.shadow(theme: Theme, level: number?): Shadow?
    if not level or level <= 0 then
        return nil
    end
    local e = theme.elevation["level" .. tostring(math.clamp(math.floor(level), 1, 5))]
    if not e then
        return nil
    end
    return {
        blur = e.blur,
        offset_y = e.offset_y,
        color = { 0, 0, 0, e.alpha },
    }
end

return tokens

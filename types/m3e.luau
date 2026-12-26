--!strict

local state = require("./state")
local widgets = require("./ui")

export type RGBA = { number }

export type Hct = {
    hue: number,
    chroma: number,
    tone: number,
}

export type Palette = {
    hue: number,
    chroma: number,
    tone: (self: Palette, lstar: number) -> RGBA,
}

export type SchemeOptions = {
    mode: string?,
    variant: string?,
    contrast: number?,
    spec: string?,
}

export type ColorModule = {
    parse: (value: string | RGBA) -> RGBA,
    hct_from_rgb: (rgb: string | RGBA) -> Hct,
    solve_to_rgb: (hue_degrees: number, chroma: number, tone: number) -> RGBA,
    contrast_ratio: (tone_a: number, tone_b: number) -> number,
    lighter: (tone: number, ratio: number) -> number,
    darker: (tone: number, ratio: number) -> number,
    lighter_unsafe: (tone: number, ratio: number) -> number,
    darker_unsafe: (tone: number, ratio: number) -> number,
    contrast_curve: (low: number, normal: number, medium: number, high: number, level: number) -> number,
    foreground_tone: (bg_tone: number, ratio: number) -> number,
    is_disliked: (hct: Hct) -> boolean,
    fix_if_disliked: (hct: Hct) -> Hct,
    tone_delta_pair: (tone_a: number, tone_b: number, delta: number, polarity: string, is_dark: boolean) -> (number, number),
    tonal_palette: (hue: number, chroma: number) -> Palette,
    scheme: (seed: string | RGBA, opts: SchemeOptions?) -> { [string]: RGBA },
}

export type SpringSpec = widgets.SpringSpec

export type MotionScheme = {
    fast_spatial: SpringSpec,
    default_spatial: SpringSpec,
    slow_spatial: SpringSpec,
    fast_effects: SpringSpec,
    default_effects: SpringSpec,
    slow_effects: SpringSpec,
}

export type MotionModule = {
    expressive: MotionScheme,
    standard: MotionScheme,
    step: (value: number, velocity: number, target: number, spec: SpringSpec, dt: number) -> (number, number),
}

export type Vertex = {
    x: number,
    y: number,
    r: number,
    s: number,
}

export type Cubic = { number }

export type Polygon = {
    cubics: { Cubic },
}

export type ShapesModule = {
    names: { string },
    loading_sequence: { string },
    get: (name: string) -> Polygon,
    svg: (name: string, rotation_deg: number?) -> string,
    morph_svg: (from_name: string, to_name: string, progress: number, rotation_deg: number?) -> string,
    wavy_line_svg: (width: number, height: number, amplitude: number, wavelength: number, phase: number, thickness: number) -> string,
    arc_svg: (size: number, thickness: number, start_deg: number, sweep_deg: number, wave_amp: number?, wave_count: number?, phase: number?) -> string,
}

export type Elevation = {
    blur: number,
    offset_y: number,
    alpha: number,
}

export type TypographySpec = {
    size: number,
    line_height: number,
    weight: number,
}

export type StateTokens = {
    hover: number,
    focus: number,
    pressed: number,
    dragged: number,
    disabled_container: number,
    disabled_content: number,
}

export type ButtonSizeToken = {
    height: number,
    padding_x: number,
    icon_size: number,
    gap: number,
    pressed_radius: number,
    square_radius: number,
    outline_width: number,
    text: string,
}

export type SplitButtonSizeToken = {
    height: number,
    gap: number,
    inner_radius: number,
    pressed_inner_radius: number,
    padding_left: number,
    padding_right: number,
    trailing_padding: number,
    icon_size: number,
    trailing_icon_size: number,
    text: string,
}

export type IconButtonSizeToken = {
    height: number,
    icon_size: number,
    square_radius: number,
    selected_radius: number,
    pressed_radius: number,
    outline_width: number,
    narrow_pad: number,
    default_pad: number,
    wide_pad: number,
}

export type FabSizeToken = {
    size: number,
    icon_size: number,
    radius: number,
    padding_x: number,
}

export type Theme = {
    mode: string,
    variant: string,
    spec: string,
    contrast: number,
    seed: string | RGBA,
    colors: { [string]: RGBA },
    motion: MotionScheme,
    shape: { [string]: number },
    typography: { [string]: TypographySpec },
    elevation: { [string]: Elevation },
    state: StateTokens,
    font: string?,
    font_emphasized: string?,
    icon_font: string?,
}

export type TokensModule = {
    shape: { [string]: number },
    elevation: { [string]: Elevation },
    state: StateTokens,
    typography: { [string]: TypographySpec },
    button: {
        xs: ButtonSizeToken,
        s: ButtonSizeToken,
        m: ButtonSizeToken,
        l: ButtonSizeToken,
        xl: ButtonSizeToken,
    },
    button_group: {
        connected_gap: number,
        standard_gap: number,
        inner_radius: number,
        pressed_expand_ratio: number,
    },
    split_button: {
        height: number,
        gap: number,
        inner_radius: number,
        trailing_width: number,
        icon_size: number,
        xs: SplitButtonSizeToken,
        s: SplitButtonSizeToken,
        m: SplitButtonSizeToken,
        l: SplitButtonSizeToken,
        xl: SplitButtonSizeToken,
    },
    icon_button: {
        xs: IconButtonSizeToken,
        s: IconButtonSizeToken,
        m: IconButtonSizeToken,
        l: IconButtonSizeToken,
        xl: IconButtonSizeToken,
    },
    fab: { [string]: FabSizeToken },
    switch: {
        track_width: number,
        track_height: number,
        track_outline_width: number,
        unselected_handle: number,
        selected_handle: number,
        pressed_handle: number,
    },
    checkbox: {
        box_size: number,
        state_layer: number,
        outline_width: number,
        radius: number,
    },
    radio: {
        icon_size: number,
        state_layer: number,
        outline_width: number,
        dot_size: number,
    },
    text_field: {
        min_height: number,
        padding_x: number,
        padding_y: number,
        radius: number,
        outline_width: number,
        focused_outline_width: number,
        active_indicator_height: number,
        focused_indicator_height: number,
    },
    slider: {
        track_height: number,
        handle_height: number,
        handle_width: number,
        pressed_handle_width: number,
        handle_gap: number,
        stop_size: number,
    },
    chip: {
        height: number,
        padding_x: number,
        icon_size: number,
        gap: number,
        radius: number,
        outline_width: number,
    },
    card: {
        radius: number,
        padding: number,
        outline_width: number,
    },
    progress: {
        height: number,
        large_height: number,
        wave_amplitude: number,
        wave_wavelength: number,
        indeterminate_wavelength: number,
        gap: number,
        stop_size: number,
    },
    circular_progress: {
        size: number,
        large_size: number,
        thickness: number,
        wave_amplitude: number,
        wave_wavelength: number,
    },
    loading_indicator: {
        container_size: number,
        indicator_size: number,
        morph_period_s: number,
    },
    navigation_bar: {
        height: number,
        indicator_width: number,
        indicator_height: number,
        icon_size: number,
    },
    navigation_rail: {
        width: number,
        indicator_width: number,
        indicator_height: number,
        icon_size: number,
    },
    top_app_bar: {
        height: number,
        padding_x: number,
        gap: number,
    },
    tabs: {
        height: number,
        indicator_height: number,
    },
    floating_toolbar: {
        height: number,
        padding: number,
        gap: number,
        radius: number,
    },
    dialog: {
        min_width: number,
        max_width: number,
        padding: number,
        radius: number,
        gap: number,
    },
    menu: {
        min_width: number,
        max_width: number,
        item_height: number,
        padding_y: number,
        padding_x: number,
        radius: number,
        segmented_radius: number,
        group_radius: number,
        group_padding: number,
        group_gap: number,
        item_radius: number,
        active_radius: number,
        elevation: number,
    },
    snackbar: {
        height: number,
        padding_x: number,
        radius: number,
    },
    tooltip: {
        min_height: number,
        max_width: number,
        padding_x: number,
        padding_y: number,
        radius: number,
    },
    rich_tooltip: {
        max_width: number,
        padding_x: number,
        padding_y: number,
        gap: number,
        radius: number,
        elevation: number,
    },
    docked_toolbar: {
        height: number,
        padding_x: number,
        min_gap: number,
        max_gap: number,
    },
    search_bar: {
        height: number,
        radius: number,
        icon_size: number,
        avatar_size: number,
        padding_x: number,
        gap: number,
        contained_leading_margin: number,
        contained_trailing_margin: number,
        contained_gap: number,
        elevation: number,
    },
    search_view: {
        docked_header_height: number,
        full_screen_header_height: number,
        docked_radius: number,
        contained_bar_radius: number,
        contained_results_radius: number,
        contained_gap: number,
        contained_margin: number,
        padding_x: number,
        gap: number,
        divider_height: number,
        elevation: number,
    },
    bottom_sheet: {
        radius: number,
        handle_width: number,
        handle_height: number,
        padding: number,
    },
    badge: {
        dot_size: number,
        height: number,
        padding_x: number,
    },
    divider: {
        thickness: number,
    },
    list_item: {
        min_height: number,
        two_line_height: number,
        three_line_height: number,
        padding_x: number,
        padding_y: number,
        gap: number,
        outer_radius: number,
        inner_radius: number,
        selected_radius: number,
        group_gap: number,
    },
    shadow: (theme: Theme, level: number?) -> widgets.Shadow?,
}

export type ItemId = string | number
export type SizeToken = "xs" | "s" | "m" | "l" | "xl"
export type WidthVariant = "narrow" | "default" | "wide"
export type ButtonVariant = "filled" | "tonal" | "elevated" | "outlined" | "text" | "error" | "error_tonal"
export type IconButtonVariant = "standard" | "filled" | "tonal" | "outlined"
export type ShapeMode = "round" | "square"

export type ThemeOptions = {
    seed: (string | RGBA)?,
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

type M3EBoxProps = widgets.StyleProps & {
    key: string?,
    style: widgets.StyleProps?,
    opacity: number?,
    background: widgets.Color?,
    radius: (widgets.Radii | string)?,
    border_width: number?,
    border_color: widgets.Color?,
    shadow: (widgets.Shadow | boolean)?,
    clip: boolean?,
    ripple_color: widgets.Color?,
    cursor: string?,
    focusable: boolean?,
    focus_ring: widgets.FocusRing?,
    interactive: boolean?,
    children: widgets.Children?,
    on_click: widgets.Click?,
    on_right_click: widgets.Click?,
    on_middle_click: widgets.Click?,
    on_press: ((x: number, y: number, box: widgets.Box, button: string) -> ())?,
    on_release: ((x: number, y: number, box: widgets.Box, button: string) -> ())?,
    on_hover: ((hovered: boolean) -> ())?,
    on_drag: widgets.Click?,
    on_scroll: ((dy: number, dx: number, node: widgets.Node) -> ())?,
    on_key: widgets.KeyHandler?,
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
    color: widgets.Color?,
    font: string?,
    text_align: string?,
    width: widgets.Dimension?,
    height: widgets.Dimension?,
    flex_grow: number?,
    flex_shrink: number?,
    margin: widgets.Dimension?,
    margin_x: widgets.Dimension?,
    margin_y: widgets.Dimension?,
}

export type IconProps = {
    theme: Theme?,
    key: string?,
    size: number?,
    color: widgets.Color?,
    width: widgets.Dimension?,
    height: widgets.Dimension?,
    margin: widgets.Dimension?,
}

export type FabProps = {
    theme: Theme?,
    key: string?,
    size: ("s" | "m" | "l")?,
    variant: ("primary" | "secondary" | "tertiary" | "surface")?,
    icon: widgets.IconSource?,
    label: string?,
    disabled: boolean?,
    font: string?,
    on_click: (() -> ())?,
}

export type ChipProps = {
    theme: Theme?,
    key: string?,
    label: string?,
    icon: widgets.IconSource?,
    selected: boolean?,
    disabled: boolean?,
    font: string?,
    width: widgets.Dimension?,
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
    background: widgets.Color?,
    color: widgets.Color?,
}

export type DividerProps = {
    key: string?,
    theme: Theme?,
    vertical: boolean?,
    inset: number?,
    color: widgets.Color?,
}

export type AppOptions = ThemeOptions & {
    theme: Theme?,
    layer: ("background" | "bottom" | "top" | "overlay")?,
    anchor: { "top" | "bottom" | "left" | "right" }?,
    width: number?,
    height: number?,
    margin: widgets.WindowMargins?,
    exclusive_zone: number?,
    keyboard: ("none" | "exclusive" | "on_demand")?,
    input: ("normal" | "passthrough")?,
    namespace: string?,
    output: string?,
    role: string?,
    radius: (widgets.Radii | string)?,
    padding: widgets.Dimension?,
    gap: number?,
    direction: string?,
    align: string?,
    justify: string?,
}

export type ButtonProps = {
    key: string?,
    theme: Theme?,
    label: string?,
    icon: widgets.IconSource?,
    variant: ButtonVariant?,
    size: SizeToken?,
    shape: ShapeMode?,
    selected: boolean?,
    disabled: boolean?,
    width: widgets.Dimension?,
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
    icon: widgets.IconSource?,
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

export type ListItemProps = {
    key: string?,
    id: ItemId?,
    theme: Theme?,
    overline: string?,
    headline: string?,
    supporting: string?,
    leading: widgets.Node?,
    trailing: widgets.Node?,
    selected: boolean?,
    disabled: boolean?,
    position: ("single" | "first" | "middle" | "last")?,
    background: widgets.Color?,
    radius: (widgets.Radii | string)?,
    min_height: number?,
    on_click: (() -> ())?,
}

export type ListProps = {
    key: string?,
    theme: Theme?,
    items: { ListItemProps },
    selected: ItemId?,
    width: widgets.Dimension?,
    gap: number?,
    on_select: ((id: ItemId, item: ListItemProps) -> ())?,
}

export type SwitchProps = {
    theme: Theme?,
    key: string?,
    disabled: boolean?,
    checked: boolean?,
    on_change: ((boolean) -> ())?,
}

export type SliderProps = {
    theme: Theme?,
    key: string?,
    disabled: boolean?,
    value: number?,
    min: number?,
    max: number?,
    step: number?,
    width: widgets.Dimension?,
    flex_grow: number?,
    on_change: ((number) -> ())?,
}

export type ShapeProps = {
    theme: Theme?,
    key: string?,
    size: number?,
    width: widgets.Dimension?,
    height: widgets.Dimension?,
    color: widgets.Color?,
    to: string?,
    progress: number?,
    rotation: number?,
}

export type LoadingIndicatorProps = {
    theme: Theme?,
    key: string?,
    size: number?,
    shapes: { string }?,
    period: number?,
    contained: boolean?,
    color: widgets.Color?,
    background: widgets.Color?,
}

export type ProgressProps = {
    theme: Theme?,
    key: string?,
    value: number?,
    wavy: boolean?,
    color: widgets.Color?,
    track_color: widgets.Color?,
    width: widgets.Dimension?,
    height: number?,
    flex_grow: number?,
    amplitude: number?,
}

export type CircularProgressProps = {
    theme: Theme?,
    key: string?,
    value: number?,
    wavy: boolean?,
    size: number?,
    thickness: number?,
    color: widgets.Color?,
    track_color: widgets.Color?,
}

export type SearchItem = {
    id: ItemId?,
    key: string?,
    title: string?,
    subtitle: string?,
    leading: widgets.Node?,
    trailing: widgets.Node?,
    icon: widgets.IconSource?,
    height: number?,
    on_click: (() -> ())?,
}

export type SearchBarProps = {
    key: string?,
    theme: Theme?,
    value: string?,
    placeholder: string?,
    width: widgets.Dimension?,
    expanded_width: number?,
    expanded: boolean?,
    height: number?,
    flex: number?,
    padding_x: number?,
    gap: number?,
    font: string?,
    font_size: number?,
    line_height: number?,
    background: widgets.Color?,
    opacity: number?,
    radius: number?,
    elevation: number?,
    border_width: number?,
    border_color: widgets.Color?,
    input_background: widgets.Color?,
    input_height: number?,
    input_radius: number?,
    input_padding_x: number?,
    input_border_width: number?,
    input_border_color: widgets.Color?,
    input_focus_border_color: widgets.Color?,
    leading: widgets.Node?,
    leading_icon: widgets.IconSource?,
    icon_size: number?,
    trailing: widgets.Children?,
    show_clear: boolean?,
    disabled: boolean?,
    auto_focus: boolean?,
    on_back: (() -> ())?,
    on_change: ((value: string) -> ())?,
    on_submit: ((value: string) -> ())?,
    on_escape: (() -> ())?,
    on_key: ((name: string, text: string, mods: widgets.Modifiers) -> boolean?)?,
}

export type SearchViewProps<T> = {
    key: string?,
    theme: Theme?,
    style: ("contained" | "divided")?,
    layout: ("docked" | "full_screen")?,
    open: boolean?,
    show_empty_results: boolean?,
    value: string?,
    placeholder: string?,
    width: widgets.Dimension?,
    collapsed_width: number?,
    expanded_width: number?,
    height: widgets.Dimension?,
    max_height: number?,
    item_height: number?,
    item_gap: number?,
    elevation: number?,
    font: string?,
    font_size: number?,
    leading: widgets.Node?,
    leading_icon: widgets.IconSource?,
    trailing: widgets.Children?,
    chips: { widgets.Node }?,
    footer: widgets.Node?,
    empty: widgets.Node?,
    empty_text: string?,
    show_clear: boolean?,
    scrollbar: boolean?,
    auto_focus: boolean?,
    items: { T }?,
    selected: number?,
    on_selected_change: ((index: number) -> ())?,
    on_change: ((value: string) -> ())?,
    on_submit: ((value: string) -> ())?,
    on_select: ((item: T, index: number) -> ())?,
    on_back: (() -> ())?,
    on_escape: (() -> ())?,
    on_key: ((name: string, text: string, mods: widgets.Modifiers) -> boolean?)?,
    render_item: ((item: T, index: number, selected: boolean) -> widgets.Node)?,
}

export type MenuItemProps = {
    key: string?,
    label: string?,
    icon: widgets.IconSource?,
    trailing_text: string?,
    selected: boolean?,
    disabled: boolean?,
    divider: boolean?,
    on_click: (() -> ())?,
}

export type MenuProps = {
    key: string?,
    theme: Theme?,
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
    theme: Theme?,
    key: string?,
    open: boolean?,
    icon: widgets.IconSource?,
    icon_color: widgets.Color?,
    title: string?,
    title_font: string?,
    body: (string | widgets.Node)?,
    actions: widgets.Children?,
    width: widgets.Dimension?,
    background: widgets.Color?,
    on_dismiss: (() -> ())?,
}

export type BottomSheetProps = {
    theme: Theme?,
    key: string?,
    open: boolean?,
    gap: number?,
    on_dismiss: (() -> ())?,
}

export type SnackbarProps = {
    theme: Theme?,
    key: string?,
    open: boolean?,
    message: string?,
    action_label: string?,
    on_action: (() -> ())?,
}

export type TooltipProps = {
    theme: Theme?,
    key: string?,
    text: string?,
}

export type RichTooltipProps = {
    theme: Theme?,
    key: string?,
    open: boolean?,
    title: string?,
    body: string?,
    action_label: string?,
    max_width: number?,
    offset_x: number?,
    offset_y: number?,
    on_action: (() -> ())?,
}

export type NavigationItem = {
    id: ItemId?,
    key: string?,
    selected: boolean?,
    label: string?,
    icon: widgets.IconSource?,
    on_click: (() -> ())?,
}

export type TopAppBarProps = {
    theme: Theme?,
    key: string?,
    title: string?,
    subtitle: string?,
    centered: boolean?,
    scrolled: boolean?,
    height: number?,
    leading: widgets.Node?,
    actions: widgets.Children?,
}

export type FloatingToolbarProps = {
    theme: Theme?,
    key: string?,
    variant: ("standard" | "vibrant")?,
    orientation: ("horizontal" | "vertical")?,
    gap: number?,
}

export type DockedToolbarProps = {
    theme: Theme?,
    key: string?,
    variant: ("standard" | "vibrant")?,
    width: widgets.Dimension?,
    height: number?,
    padding_x: number?,
    gap: number?,
    justify: string?,
}

export type NavigationBarProps = {
    theme: Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: number?,
    width: widgets.Dimension?,
}

export type NavigationRailProps = {
    theme: Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: widgets.Dimension?,
    width: widgets.Dimension?,
    header: widgets.Node?,
}

export type TabsProps = {
    theme: Theme?,
    key: string?,
    items: { NavigationItem }?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    height: number?,
    width: widgets.Dimension?,
    divider: boolean?,
    background: widgets.Color?,
    opacity: number?,
}

export type DrawerItem = {
    id: ItemId?,
    key: string?,
    section: string?,
    divider: boolean?,
    selected: boolean?,
    label: string?,
    icon: widgets.IconSource?,
    badge: (number | string)?,
    on_click: (() -> ())?,
}

export type DrawerProps = {
    theme: Theme?,
    key: string?,
    items: { DrawerItem }?,
    header: widgets.Node?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    width: number?,
    height: widgets.Dimension?,
    modal: boolean?,
    open: boolean?,
    on_dismiss: (() -> ())?,
}

export type SideSheetProps = {
    theme: Theme?,
    key: string?,
    open: boolean?,
    title: string?,
    width: widgets.Dimension?,
    gap: number?,
    on_dismiss: (() -> ())?,
}

export type CarouselItem = {
    id: ItemId?,
    key: string?,
    background: widgets.Color?,
    color: widgets.Color?,
    title: string?,
    subtitle: string?,
    width: number?,
    on_click: (() -> ())?,
}

export type CarouselProps = {
    theme: Theme?,
    key: string?,
    items: { CarouselItem }?,
    item_width: number?,
    height: number?,
    width: widgets.Dimension?,
    gap: number?,
    on_select: ((ItemId) -> ())?,
}

export type DatePickerProps = {
    theme: Theme?,
    key: string?,
    year: number?,
    month: number?,
    day: number?,
    width: widgets.Dimension?,
    on_change: ((number, number, number) -> ())?,
}

export type TimePickerProps = {
    theme: Theme?,
    key: string?,
    hour: number?,
    minute: number?,
    title: string?,
    on_change: ((number, number) -> ())?,
}

export type ButtonItem = {
    id: ItemId?,
    key: string?,
    label: string?,
    icon: widgets.IconSource?,
    selected: boolean?,
    disabled: boolean?,
    on_click: (() -> ())?,
}

export type ButtonGroupProps = {
    theme: Theme?,
    key: string?,
    items: { ButtonItem }?,
    connected: boolean?,
    height: number?,
    width: widgets.Dimension?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
}

export type TextFieldProps = {
    theme: Theme?,
    key: string?,
    variant: ("filled" | "outlined")?,
    value: string?,
    placeholder: string?,
    label: string?,
    supporting: string?,
    error: (boolean | string)?,
    disabled: boolean?,
    auto_focus: boolean?,
    width: widgets.Dimension?,
    font_size: number?,
    font: string?,
    on_change: ((string) -> ())?,
    on_submit: ((string) -> ())?,
    on_escape: (() -> ())?,
    on_key: ((string, string, widgets.Modifiers) -> boolean?)?,
}

export type SplitButtonProps = {
    theme: Theme?,
    key: string?,
    label: string?,
    icon: widgets.IconSource?,
    trailing_icon: widgets.IconSource?,
    variant: ("filled" | "tonal")?,
    size: SizeToken?,
    height: number?,
    expanded: boolean?,
    disabled: boolean?,
    on_click: (() -> ())?,
    on_toggle: ((boolean) -> ())?,
}

export type CheckboxProps = {
    theme: Theme?,
    key: string?,
    checked: (boolean | "indeterminate")?,
    disabled: boolean?,
    error: boolean?,
    label: string?,
    on_change: ((boolean) -> ())?,
}

export type RadioProps = {
    theme: Theme?,
    key: string?,
    selected: boolean?,
    disabled: boolean?,
    label: string?,
    on_select: (() -> ())?,
}

export type FabMenuProps = {
    theme: Theme?,
    key: string?,
    expanded: boolean?,
    items: { ButtonItem }?,
    icon: widgets.IconSource?,
    on_toggle: ((boolean) -> ())?,
}

export type M3EModule = {
    color: ColorModule,
    motion: MotionModule,
    tokens: TokensModule,
    shapes: ShapesModule,
    signal: typeof(state.signal),
    computed: typeof(state.computed),
    box: typeof(widgets.box),
    row: typeof(widgets.row),
    column: typeof(widgets.column),
    stack: typeof(widgets.stack),
    spacer: typeof(widgets.spacer),
    popup: typeof(widgets.popup),
    virtual_list: typeof(widgets.virtual_list),
    app: (opts: AppOptions?, render_fn: (theme: Theme, win: widgets.Window) -> widgets.Children?) -> widgets.Window,
    theme: (opts: (string | ThemeOptions)?) -> Theme,
    setup: (seed_or_opts: (string | ThemeOptions)?) -> Theme,
    seed_from_image: (path: string, no_cache: boolean?) -> string,
    set_theme: (theme: Theme) -> (),
    get_theme: () -> Theme,
    with_theme: <T>(theme: Theme, fn: () -> T) -> T,
    surface: (props: SurfaceProps?, children: (widgets.Children | (theme: Theme) -> widgets.Children?)?) -> widgets.Node,
    scroll: typeof(widgets.scroll),
    text: (value: unknown, props: (string | TextProps)?) -> widgets.Node,
    icon: (src: widgets.IconSource, props: IconProps?) -> widgets.Node,
    shape: (name: string, props: ShapeProps?) -> widgets.Node,
    button: (props: ButtonProps) -> widgets.Node,
    icon_button: (props: IconButtonProps?) -> widgets.Node,
    button_group: (props: ButtonGroupProps?) -> widgets.Node,
    split_button: (props: SplitButtonProps?) -> widgets.Node,
    fab: (props: FabProps?) -> widgets.Node,
    fab_menu: (props: FabMenuProps?) -> widgets.Node,
    switch: (props: SwitchProps) -> widgets.Node,
    checkbox: (props: CheckboxProps?) -> widgets.Node,
    radio: (props: RadioProps?) -> widgets.Node,
    text_field: (props: TextFieldProps?) -> widgets.Node,
    slider: (props: SliderProps) -> widgets.Node,
    chip: (props: ChipProps) -> widgets.Node,
    card: (props_or_children: (CardProps | widgets.Children)?, children: widgets.Children?) -> widgets.Node,
    progress: (props: ProgressProps?) -> widgets.Node,
    circular_progress: (props: CircularProgressProps?) -> widgets.Node,
    loading_indicator: (props: LoadingIndicatorProps?) -> widgets.Node,
    badge: (props_or_label: (string | number | BadgeProps)?) -> widgets.Node,
    divider: (props: DividerProps?) -> widgets.Node,
    list_item: (props: ListItemProps?) -> widgets.Node,
    list: (props: ListProps) -> widgets.Node,
    top_app_bar: (props: TopAppBarProps?) -> widgets.Node,
    navigation_bar: (props: NavigationBarProps?) -> widgets.Node,
    navigation_rail: (props: NavigationRailProps?) -> widgets.Node,
    navigation_drawer: (props: DrawerProps?) -> widgets.Node?,
    tabs: (props: TabsProps?) -> widgets.Node,
    floating_toolbar: (props: FloatingToolbarProps?, children: widgets.Children?) -> widgets.Node,
    docked_toolbar: (props: DockedToolbarProps?, children: widgets.Children?) -> widgets.Node,
    search_bar: (props: SearchBarProps?) -> widgets.Node,
    search_view: <T>(props: SearchViewProps<T>?) -> widgets.Node,
    carousel: (props: CarouselProps?) -> widgets.Node,
    date_picker: (props: DatePickerProps?) -> widgets.Node,
    time_picker: (props: TimePickerProps?) -> widgets.Node,
    dialog: (props: DialogProps?) -> widgets.Node?,
    bottom_sheet: (props: BottomSheetProps?, children: widgets.Children?) -> widgets.Node?,
    side_sheet: (props: SideSheetProps?, children: widgets.Children?) -> widgets.Node?,
    menu: (props: MenuProps?) -> widgets.Node?,
    snackbar: (props: SnackbarProps?) -> widgets.Node?,
    tooltip: (props: TooltipProps?, child: widgets.Node?) -> widgets.Node,
    rich_tooltip: (props: RichTooltipProps?, child: widgets.Node?) -> widgets.Node,
}

return {} :: M3EModule

--!strict

export type Color = { number } | string
export type Dimension = number | string
export type FlexDirection = "row" | "row_reverse" | "column" | "column_reverse"
export type Justify = "start" | "flex_start" | "center" | "end" | "flex_end" | "space_between" | "space_around" | "space_evenly"
export type Align = "auto" | "start" | "flex_start" | "center" | "end" | "flex_end" | "stretch" | "baseline" | "space_between" | "space_around" | "space_evenly"
export type FlexWrap = "nowrap" | "wrap" | "wrap_reverse"
export type CursorShape = "default" | "pointer" | "text" | "grab" | "grabbing" | "crosshair" | "move" | "ew_resize" | "ns_resize" | "not_allowed"
export type ImageFit = "fill" | "contain" | "cover"

export type Box = {
    x: number,
    y: number,
    w: number,
    h: number,
    rx: number,
    ry: number,
}

export type Modifiers = {
    shift: boolean,
    ctrl: boolean,
    alt: boolean,
    super: boolean,
}

export type SpringSpec = {
    damping: number,
    stiffness: number,
}

export type Shadow = {
    offset_x: number?,
    offset_y: number?,
    blur: number?,
    spread: number?,
    radius: number?,
    radii: { number }?,
    color: Color?,
}

export type FocusRing = {
    offset: number?,
    width: number?,
    color: Color?,
}

export type StyleProps = {
    direction: FlexDirection?,
    justify: Justify?,
    align: Align?,
    align_self: Align?,
    align_content: Align?,
    wrap: FlexWrap?,
    position: ("relative" | "absolute")?,
    display: ("flex" | "none")?,
    overflow: ("visible" | "hidden" | "scroll")?,
    flex: number?,
    flex_grow: number?,
    flex_shrink: number?,
    flex_basis: Dimension?,
    aspect_ratio: number?,
    width: Dimension?,
    height: Dimension?,
    min_width: Dimension?,
    min_height: Dimension?,
    max_width: Dimension?,
    max_height: Dimension?,
    padding: Dimension?,
    padding_x: Dimension?,
    padding_y: Dimension?,
    padding_top: Dimension?,
    padding_right: Dimension?,
    padding_bottom: Dimension?,
    padding_left: Dimension?,
    margin: Dimension?,
    margin_x: Dimension?,
    margin_y: Dimension?,
    margin_top: Dimension?,
    margin_right: Dimension?,
    margin_bottom: Dimension?,
    margin_left: Dimension?,
    gap: number?,
    row_gap: number?,
    column_gap: number?,
    top: Dimension?,
    right: Dimension?,
    bottom: Dimension?,
    left: Dimension?,
}

export type BoxProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    opacity: number?,
    bg: Color?,
    radius: number?,
    radii: { number }?,
    border_width: number?,
    border_color: Color?,
    shadow: (Shadow | boolean)?,
    clip: boolean?,
    ripple_color: Color?,
    cursor: CursorShape?,
    focusable: boolean?,
    focus_ring: FocusRing?,
    interactive: boolean?,
    children: any?,
    on_click: ((x: number, y: number, box: Box) -> ())?,
    on_right_click: ((x: number, y: number, box: Box) -> ())?,
    on_middle_click: ((x: number, y: number, box: Box) -> ())?,
    on_press: ((x: number, y: number, box: Box, button: string) -> ())?,
    on_release: ((x: number, y: number, box: Box, button: string) -> ())?,
    on_hover: ((hovered: boolean) -> ())?,
    on_drag: ((x: number, y: number, box: Box) -> ())?,
    on_scroll: ((dy: number, dx: number, node: any) -> ())?,
    on_key: ((name: string, text: string, mods: Modifiers) -> ())?,
}

export type ScrollProps = BoxProps & {
    horizontal: boolean?,
    scroll_to: number?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
}

export type TextProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    size: number?,
    line_height: number?,
    color: Color?,
    font: string?,
    text_align: ("left" | "center" | "right")?,
    opacity: number?,
}

export type IconProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    size: number?,
    tint: Color?,
    radius: number?,
    radii: { number }?,
    opacity: number?,
}

export type ImageProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    tint: Color?,
    radius: number?,
    radii: { number }?,
    fit: ImageFit?,
    opacity: number?,
}

export type ViewportProps = BoxProps & {
    tint: Color?,
}

export type DrawCtx = {
    rect: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color, opts: {
        radius: number?,
        radii: { number }?,
        border_width: number?,
        border_color: Color?,
    }?) -> (),
    shadow: (self: DrawCtx, x: number, y: number, w: number, h: number, opts: Shadow?) -> (),
    gradient: (self: DrawCtx, x: number, y: number, w: number, h: number, start_color: Color, end_color: Color, opts: {
        angle: number?,
        radial: boolean?,
        radius: number?,
        radii: { number }?,
    }?) -> (),
    arc: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color, opts: {
        start_angle: number?,
        sweep_angle: number?,
        thickness: number?,
        wave_amplitude: number?,
        wave_cycles: number?,
        wave_phase: number?,
    }?) -> (),
    wave: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color, opts: {
        amplitude: number?,
        wavelength: number?,
        phase: number?,
        thickness: number?,
    }?) -> (),
    text: (self: DrawCtx, x: number, y: number, value: string, size: number?, col: Color?, font: string?) -> (),
    svg: (self: DrawCtx, x: number, y: number, w: number, h: number, src: string, tint: Color?, radii: (number | { number })?) -> (),
    image: (self: DrawCtx, x: number, y: number, w: number, h: number, path: string, opts: {
        radius: number?,
        radii: { number }?,
        tint: Color?,
        fit: ImageFit?,
    }?) -> (boolean, boolean),
    viewport: (self: DrawCtx, x: number, y: number, w: number, h: number, scene: any, opts: {
        radius: number?,
        radii: { number }?,
        tint: Color?,
    }?) -> boolean,
    push_clip: (self: DrawCtx, x: number, y: number, w: number, h: number, radii: (number | { number })?) -> (),
    pop_clip: (self: DrawCtx) -> (),
    push_opacity: (self: DrawCtx, alpha: number) -> (),
    pop_opacity: (self: DrawCtx) -> (),
    get_opacity: (self: DrawCtx) -> number,
}

export type WindowMargins = {
    top: number?,
    right: number?,
    bottom: number?,
    left: number?,
}

export type WindowOptions = {
    kind: ("layer" | "toplevel")?,
    layer: ("background" | "bottom" | "top" | "overlay")?,
    anchor: { "top" | "bottom" | "left" | "right" }?,
    margin: WindowMargins?,
    width: number?,
    height: number?,
    min_width: number?,
    min_height: number?,
    max_width: number?,
    max_height: number?,
    exclusive_zone: number?,
    keyboard: ("none" | "exclusive" | "on_demand")?,
    input: ("normal" | "passthrough")?,
    namespace: string?,
    title: string?,
    app_id: string?,
    output: string?,
    background: Color?,
    scene: any?,
    align: ("left" | "center" | "right")?,
    on_press: ((x: number, y: number, button: string) -> ())?,
    on_release: ((x: number, y: number, button: string) -> ())?,
    on_move: ((x: number, y: number) -> ())?,
    on_leave: (() -> ())?,
    on_drag: ((x: number, y: number) -> ())?,
    on_scroll: ((dy: number, dx: number) -> ())?,
    on_key: ((name: string, text: string, mods: Modifiers) -> ())?,
    on_dismiss: (() -> ())?,
    on_close: (() -> ())?,
    on_frame: ((seconds: number, dt: number) -> ())?,
    on_resize: ((width: number, height: number) -> ())?,
    on_scale: ((scale: number) -> ())?,
}

export type VirtualListProps<T> = {
    key: string?,
    items: { T },
    item_height: number | ((item: T, index: number) -> number),
    gap: number?,
    overscan: number?,
    width: Dimension?,
    height: number?,
    max_height: number?,
    flex_grow: number?,
    padding: number?,
    padding_x: number?,
    padding_y: number?,
    padding_top: number?,
    padding_bottom: number?,
    padding_left: number?,
    padding_right: number?,
    selected_index: number?,
    empty: any?,
    empty_height: number?,
    bg: Color?,
    radius: number?,
    radii: { number }?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
    render_item: (item: T, index: number) -> any,
}

export type Window = {
    width: number,
    height: number,
    redraw: (self: Window) -> Window,
    mount: (self: Window, render_fn: (win: Window) -> any) -> Window,
    on: (self: Window, event: string, callback: any) -> Window,
    margin: (self: Window, top: number, right: number, bottom: number, left: number) -> Window,
    configure: (self: Window, opts: WindowOptions) -> Window,
    scene: (self: Window, s: any?) -> Window,
    start_move: (self: Window) -> Window,
    show: (self: Window, x: number, y: number, w: number, h: number) -> Window,
    hide: (self: Window) -> Window,
    delete: (self: Window) -> (),
}

export type Pixmap = {
    uri: string,
    width: number,
    height: number,
    mosaic: (self: Pixmap, x: number, y: number, w: number, h: number, block_px: number?) -> (Pixmap?, string?),
    release: (self: Pixmap) -> boolean,
}

export type ExportCanvasOpts = {
    path: string?,
    clipboard: boolean?,
    scale: number?,
}

export type Capture = {
    output: (output_name: string) -> (Pixmap?, string?),
    export: (width: number, height: number, draw_fn: (ctx: DrawCtx) -> (), opts: ExportCanvasOpts?) -> (boolean, string?),
}

export type Ui = {
    color: (value: any, fallback: { number }?) -> { number },
    with_alpha: (color: Color, alpha: number) -> { number },
    blend: (base: Color, overlay: Color, alpha: number) -> { number },
    create_context: <T>(default_value: T) -> any,
    provide: <T, R>(ctx: any, value: T, fn: () -> R) -> R,
    use: (ctx: any) -> any,
    next_key: (prefix: string?) -> string,
    interaction: (key: string) -> { hovered: boolean, hovered_within: boolean, pressed: boolean, dragging: boolean, focused: boolean, focus_visible: boolean, ripple: any? },
    focus: (key: string?) -> (),
    caret_visible: (key: string) -> boolean,
    caret_reset: () -> (),
    clock: () -> number,
    overlay: (node: any) -> (),
    cursor: (shape: CursorShape) -> (),
    spring: (key: string, target: number, spec: SpringSpec?) -> number,
    local_state: <T>(key: string, initial: T) -> T,
    scroll_offset: (key: string) -> number,
    scroll_to: (key: string, offset: number) -> (),
    scroll_into_view: (key: string, item_top: number, item_size: number, viewport_size: number, padding: number?) -> (),
    box: (props: BoxProps?, children: any?) -> any,
    row: (props: BoxProps?, children: any?) -> any,
    column: (props: BoxProps?, children: any?) -> any,
    stack: (props: BoxProps?, children: any?) -> any,
    scroll: (props: ScrollProps?, children: any?) -> any,
    virtual_list: <T>(props: VirtualListProps<T>) -> any,
    text: (value: any, props: TextProps?) -> any,
    icon: (src: string, props: IconProps?) -> any,
    image: (src: string, props: ImageProps?, fallback: any?) -> any,
    window_preview: (target: any, props: ImageProps?, fallback: any?) -> any,
    viewport: (scene: any, props: ViewportProps?, fallback: any?) -> any,
    spacer: (size: number?) -> any,
    canvas: (props: BoxProps?, draw_fn: (ctx: DrawCtx, box: Box) -> ()) -> any,
    window: (options: WindowOptions?, render_fn: ((win: Window) -> any)?) -> Window,
    popup: (parent: Window, options: WindowOptions?, render_fn: ((win: Window) -> any)?) -> Window,
    load_font: (path: string) -> (number?, string?),
    measure_text: (value: string, size: number?, font: string?) -> (number, number),
    outputs: () -> { string },
    on_outputs_changed: (callback: (({ string }) -> ())?) -> (),
    clipboard_get: () -> string?,
    clipboard_set: (text: string) -> boolean,
    pointer: () -> { x: number, y: number }?,
    extract_seed: (path: string) -> (string?, string?),
    capture: Capture,
}

return (nil :: any) :: Ui

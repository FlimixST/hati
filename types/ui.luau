--!strict

local scene = require("./scene")

export type Color = { number } | string
export type Dimension = number | string
export type FlexDirection = "row" | "row_reverse" | "column" | "column_reverse"
export type Justify = "start" | "center" | "end" | "space_between" | "space_around" | "space_evenly"
export type Align = "auto" | "start" | "center" | "end" | "stretch" | "baseline" | "space_between" | "space_around" | "space_evenly"
export type FlexWrap = "nowrap" | "wrap" | "wrap_reverse"
export type CursorShape =
    "default"
    | "pointer"
    | "text"
    | "move"
    | "grab"
    | "grabbing"
    | "not_allowed"
    | "wait"
    | "progress"
    | "crosshair"
    | "ew_resize"
    | "ns_resize"
    | "nesw_resize"
    | "nwse_resize"
    | "col_resize"
    | "row_resize"
export type ImageFit = "fill" | "contain" | "cover"
export type FilletCorner = "top_left" | "top_right" | "bottom_left" | "bottom_right"
export type LineCap = "butt" | "round" | "square"
export type LineJoin = "miter" | "round" | "bevel"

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
    radius: Radii?,
    color: Color?,
}

export type FocusRing = {
    offset: number?,
    width: number?,
    color: Color?,
}

export type SceneRef = scene.Scene

export type WindowPreviewTarget = {
    id: (string | number)?,
    app_id: string?,
    title: string?,
}

export type RippleEntry = {
    x: number,
    y: number,
    progress: number,
    alpha: number,
    holding: boolean,
}

export type Interaction = {
    hovered: boolean,
    hovered_within: boolean,
    pressed: boolean,
    dragging: boolean,
    focused: boolean,
    focus_visible: boolean,
    ripple: RippleEntry?,
}

export type Context<T> = {
    _default: T,
}

export type Node = {
    kind: string,
    key: string?,
    style: StyleProps?,
    children: { Node }?,
    _box: Box?,
    opacity: number?,
    background: Color?,
    radius: Radii?,
    border_width: number?,
    border_color: Color?,
    shadow: (Shadow | boolean)?,
    clip: boolean?,
    interactive: boolean?,
    focusable: boolean?,
    focus_ring: FocusRing?,
    cursor: string?,
    ripple_color: Color?,
    text: string?,
    font_size: number?,
    line_height: number?,
    color: Color?,
    font: string?,
    text_align: ("left" | "center" | "right")?,
    src: string?,
    tint: Color?,
    fit: ImageFit?,
    blur: number?,
    target: WindowPreviewTarget?,
    scene: SceneRef?,
    draw: ((DrawCtx, Box) -> ())?,
    on_hover: ((boolean) -> ())?,
    on_press: ((number, number, Box, string) -> ())?,
    on_release: ((number, number, Box, string) -> ())?,
    on_drag: ((number, number, Box) -> ())?,
    on_click: ((number, number, Box) -> ())?,
    on_right_click: ((number, number, Box) -> ())?,
    on_middle_click: ((number, number, Box) -> ())?,
    on_key: KeyHandler?,
    on_scroll: ((number, number, Node) -> ())?,
}

export type Radii = number | { number }
export type Click = ((x: number, y: number, box: Box) -> ()) | (() -> ())
export type KeyHandler = ((name: string, text: string, mods: Modifiers) -> boolean?) | ((name: string, text: string, mods: Modifiers) -> ())
export type Child = Node | boolean | nil
export type Children = Node | { Node } | { Node? } | { Child }

export type WindowCallback =
    (() -> ())
    | ((number) -> ())
    | ((number, number) -> ())
    | ((number, number, string) -> ())
    | ((string, string, Modifiers) -> boolean?)
    | ((string, string, Modifiers) -> ())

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
    gap: Dimension?,
    row_gap: Dimension?,
    column_gap: Dimension?,
    top: Dimension?,
    right: Dimension?,
    bottom: Dimension?,
    left: Dimension?,
}

export type BoxProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    opacity: number?,
    background: Color?,
    radius: Radii?,
    border_width: number?,
    border_color: Color?,
    shadow: (Shadow | boolean)?,
    clip: boolean?,
    ripple_color: Color?,
    cursor: CursorShape?,
    focusable: boolean?,
    focus_ring: FocusRing?,
    interactive: boolean?,
    children: Children?,
    on_click: Click?,
    on_right_click: Click?,
    on_middle_click: Click?,
    on_press: ((x: number, y: number, box: Box, button: string) -> ())?,
    on_release: ((x: number, y: number, box: Box, button: string) -> ())?,
    on_hover: ((hovered: boolean) -> ())?,
    on_drag: Click?,
    on_scroll: ((dy: number, dx: number, node: Node) -> ())?,
    on_key: KeyHandler?,
}

export type ScrollProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    opacity: number?,
    background: Color?,
    radius: Radii?,
    border_width: number?,
    border_color: Color?,
    shadow: (Shadow | boolean)?,
    clip: boolean?,
    cursor: CursorShape?,
    horizontal: boolean?,
    scroll_to: number?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
}

export type TextProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    font_size: number?,
    line_height: number?,
    color: Color?,
    font: string?,
    text_align: ("left" | "center" | "right")?,
    opacity: number?,
}

export type IconGlyph = {
    glyph: string,
    font: string?,
}

export type IconSource = string | IconGlyph

export type IconProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    size: number?,
    color: Color?,
    radius: Radii?,
    opacity: number?,
}

export type ImageProps = StyleProps & {
    key: string?,
    style: StyleProps?,
    tint: Color?,
    radius: Radii?,
    fit: ImageFit?,
    blur: number?,
    opacity: number?,
}

export type ViewportProps = BoxProps & {
    tint: Color?,
}

export type UiShader = {
    _id: number,
    destroy: (self: UiShader) -> boolean,
}

export type ShaderOpts = {
    color: Color?,
    radius: Radii?,
    params: { number }?,
    extra: { number }?,
    image: string?,
    fit: ImageFit?,
}

export type DrawCtx = {
    rect: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: {
        radius: Radii?,
        border_width: number?,
        border_color: Color?,
    }?) -> (),
    shadow: (self: DrawCtx, x: number, y: number, w: number, h: number, opts: Shadow?) -> (),
    gradient: (self: DrawCtx, x: number, y: number, w: number, h: number, start_color: Color?, end_color: Color?, opts: {
        angle: number?,
        radial: boolean?,
        radius: Radii?,
    }?) -> (),
    arc: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: {
        start_angle: number?,
        sweep_angle: number?,
        thickness: number?,
        wave_amplitude: number?,
        wave_cycles: number?,
        wave_phase: number?,
    }?) -> (),
    wave: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: {
        amplitude: number?,
        wavelength: number?,
        phase: number?,
        thickness: number?,
    }?) -> (),
    fillet: (self: DrawCtx, x: number, y: number, w: number, h: number, col: Color?, opts: {
        corner: FilletCorner?,
    }?) -> (),
    path: (self: DrawCtx, x: number, y: number, w: number, h: number, d: string, col: Color?, opts: {
        stroke_width: number?,
        fill: boolean?,
        line_cap: LineCap?,
        line_join: LineJoin?,
        view_box: { number }?,
        radius: Radii?,
    }?) -> (),
    shader: (self: DrawCtx, x: number, y: number, w: number, h: number, shader: UiShader, opts: ShaderOpts?) -> (),
    text: (self: DrawCtx, x: number, y: number, value: string, size: number?, col: Color?, font: string?) -> (),
    svg: (self: DrawCtx, x: number, y: number, w: number, h: number, src: string, tint: Color?, radius: Radii?) -> (),
    image: (self: DrawCtx, x: number, y: number, w: number, h: number, path: string, opts: {
        radius: Radii?,
        tint: Color?,
        fit: ImageFit?,
        blur: number?,
    }?) -> (boolean, boolean),
    window_preview: (self: DrawCtx, x: number, y: number, w: number, h: number, target: WindowPreviewTarget, opts: {
        radius: Radii?,
        tint: Color?,
        fit: ImageFit?,
        blur: number?,
    }?) -> boolean,
    viewport: (self: DrawCtx, x: number, y: number, w: number, h: number, scene: SceneRef, opts: {
        radius: Radii?,
        tint: Color?,
    }?) -> boolean,
    push_clip: (self: DrawCtx, x: number, y: number, w: number, h: number, radius: Radii?) -> (),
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

export type InputRect = {
    x: number,
    y: number,
    w: number,
    h: number,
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
    input_region: ({ InputRect } | false)?,
    namespace: string?,
    title: string?,
    app_id: string?,
    output: string?,
    background: Color?,
    scene: (SceneRef | false)?,
    align: ("left" | "right")?,
    on_press: ((x: number, y: number, button: string) -> ())?,
    on_release: ((x: number, y: number, button: string) -> ())?,
    on_move: ((x: number, y: number) -> ())?,
    on_leave: (() -> ())?,
    on_drag: ((x: number, y: number) -> ())?,
    on_scroll: ((dy: number, dx: number) -> ())?,
    on_key: KeyHandler?,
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
    empty: Node?,
    empty_height: number?,
    background: Color?,
    radius: Radii?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
    render_item: (item: T, index: number) -> Node?,
}

export type Window = {
    width: number,
    height: number,
    redraw: (self: Window) -> Window,
    schedule_redraw: (self: Window) -> Window,
    mount: (self: Window, render_fn: (win: Window) -> Node?) -> Window,
    on: (self: Window, event: string, callback: WindowCallback?) -> Window,
    margin: (self: Window, top: number, right: number, bottom: number, left: number) -> Window,
    configure: (self: Window, opts: WindowOptions) -> Window,
    input_region: (self: Window, rects: { InputRect }?) -> Window,
    scene: (self: Window, s: (SceneRef | false)?) -> Window,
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
    color: (value: Color?, fallback: { number }?) -> { number },
    with_alpha: (color: Color?, alpha: number) -> { number },
    blend: (base: Color, overlay: Color, alpha: number) -> { number },
    create_context: <T>(default_value: T) -> Context<T>,
    provide: <T, R>(ctx: Context<T>, value: T, fn: () -> R) -> R,
    use: <T>(ctx: Context<T>) -> T,
    next_key: (prefix: string?) -> string,
    interaction: (key: string) -> Interaction,
    focus: (key: string?) -> (),
    caret_visible: (key: string) -> boolean,
    caret_reset: () -> (),
    clock: () -> number,
    overlay: (node: Node?) -> (),
    cursor: (shape: CursorShape) -> (),
    spring: (key: string, target: number, spec: SpringSpec?, initial: number?) -> number,
    local_state: <T>(key: string, initial: T) -> T,
    scroll_offset: (key: string) -> number,
    scroll_to: (key: string, offset: number) -> (),
    scroll_into_view: (key: string, item_top: number, item_size: number, viewport_size: number, padding: number?) -> (),
    box: (props: BoxProps?, children: Children?) -> Node,
    row: (props: BoxProps?, children: Children?) -> Node,
    column: (props: BoxProps?, children: Children?) -> Node,
    stack: (props: BoxProps?, children: Children?) -> Node,
    scroll: (props: ScrollProps?, children: Children?) -> Node,
    virtual_list: <T>(props: VirtualListProps<T>) -> Node,
    text: (value: unknown, props: TextProps?) -> Node,
    icon: (src: IconSource, props: IconProps?) -> Node,
    image: (src: string, props: ImageProps?, fallback: Children?) -> Node,
    window_preview: (target: WindowPreviewTarget, props: ImageProps?, fallback: Children?) -> Node,
    viewport: (scene: SceneRef, props: ViewportProps?, fallback: Children?) -> Node,
    spacer: (size: number?) -> Node,
    canvas: (props: BoxProps?, draw_fn: (ctx: DrawCtx, box: Box) -> ()) -> Node,
    window: (options: WindowOptions?, render_fn: ((win: Window) -> Node?)?) -> Window,
    popup: (parent: Window, options: WindowOptions?, render_fn: ((win: Window) -> Node?)?) -> Window,
    shader: (source_or_path: string) -> (UiShader?, string?),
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

return {} :: Ui

--!strict

local state = require("./state")
local native = (require :: any)("@_hati_ui")

local ui = {}

export type Dimension = number | string
export type Color = string | { number }
export type Radius = number | { number }

export type BorderSpec = {
    width: number?,
    color: Color?,
}

export type ShadowSpec = {
    offset_x: number?,
    offset_y: number?,
    blur: number?,
    spread: number?,
    color: Color?,
}

export type GradientSpec = {
    kind: ("linear" | "radial")?,
    angle: number?,
    from: Color,
    to: Color,
}

export type StyleProps = {
    width: Dimension?,
    height: Dimension?,
    min_width: Dimension?,
    min_height: Dimension?,
    max_width: Dimension?,
    max_height: Dimension?,
    flex_direction: ("row" | "column" | "row_reverse" | "column_reverse")?,
    flex: number?,
    flex_grow: number?,
    flex_shrink: number?,
    flex_basis: Dimension?,
    flex_wrap: ("nowrap" | "wrap" | "wrap_reverse")?,
    align: ("start" | "center" | "end" | "stretch" | "baseline")?,
    align_self: ("auto" | "start" | "center" | "end" | "stretch" | "baseline")?,
    justify: ("start" | "center" | "end" | "space_between" | "space_around" | "space_evenly")?,
    gap: number?,
    row_gap: number?,
    column_gap: number?,
    padding: number?,
    padding_x: number?,
    padding_y: number?,
    padding_top: number?,
    padding_right: number?,
    padding_bottom: number?,
    padding_left: number?,
    margin: number?,
    margin_x: number?,
    margin_y: number?,
    margin_top: number?,
    margin_right: number?,
    margin_bottom: number?,
    margin_left: number?,
    position: ("relative" | "absolute")?,
    top: Dimension?,
    right: Dimension?,
    bottom: Dimension?,
    left: Dimension?,
}

export type NodeProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    min_width: Dimension?,
    min_height: Dimension?,
    max_width: Dimension?,
    max_height: Dimension?,
    flex_direction: ("row" | "column" | "row_reverse" | "column_reverse")?,
    flex: number?,
    flex_grow: number?,
    flex_shrink: number?,
    flex_basis: Dimension?,
    flex_wrap: ("nowrap" | "wrap" | "wrap_reverse")?,
    align: ("start" | "center" | "end" | "stretch" | "baseline")?,
    align_self: ("auto" | "start" | "center" | "end" | "stretch" | "baseline")?,
    justify: ("start" | "center" | "end" | "space_between" | "space_around" | "space_evenly")?,
    gap: number?,
    row_gap: number?,
    column_gap: number?,
    padding: number?,
    padding_x: number?,
    padding_y: number?,
    padding_top: number?,
    padding_right: number?,
    padding_bottom: number?,
    padding_left: number?,
    margin: number?,
    margin_x: number?,
    margin_y: number?,
    margin_top: number?,
    margin_right: number?,
    margin_bottom: number?,
    margin_left: number?,
    position: ("relative" | "absolute")?,
    top: Dimension?,
    right: Dimension?,
    bottom: Dimension?,
    left: Dimension?,
    background: Color?,
    gradient: GradientSpec?,
    border: BorderSpec?,
    border_width: number?,
    border_color: Color?,
    shadow: ShadowSpec?,
    radius: Radius?,
    opacity: number?,
    clip: boolean?,
    scroll_x: boolean?,
    scroll_y: boolean?,
    cursor: string?,
    focusable: boolean?,
    on_click: ((number, number) -> ())?,
    on_right_click: ((number, number) -> ())?,
    on_middle_click: ((number, number) -> ())?,
    on_press: ((number, number, number) -> ())?,
    on_release: ((number, number, number) -> ())?,
    on_hover: ((boolean) -> ())?,
    on_drag: ((number, number, number, number) -> ())?,
    on_scroll: ((number, number) -> ())?,
    on_key: ((string, string?, any) -> ())?,
}

export type TextProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    opacity: number?,
    font: string?,
    font_size: number?,
    line_height: number?,
    weight: number?,
    italic: boolean?,
    wrap: boolean?,
    align: ("left" | "center" | "right")?,
    color: Color?,
    axes: { [string]: number }?,
}

export type ImageProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    radius: Radius?,
    opacity: number?,
    fit: ("contain" | "cover" | "fill" | "none")?,
    tint: Color?,
    blur: number?,
    max_dim: number?,
}

export type SvgProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    opacity: number?,
    tint: Color?,
    color: Color?,
    is_inline: boolean?,
}

export type PreviewProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    radius: Radius?,
    opacity: number?,
    fit: ("contain" | "cover" | "fill" | "none")?,
    tint: Color?,
    blur: number?,
}

export type ViewportProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    radius: Radius?,
    opacity: number?,
    fit: ("contain" | "cover" | "fill" | "none")?,
    tint: Color?,
}

export type InputProps = {
    key: string?,
    style: StyleProps?,
    width: Dimension?,
    height: Dimension?,
    padding: number?,
    padding_x: number?,
    padding_y: number?,
    background: Color?,
    border: BorderSpec?,
    radius: Radius?,
    opacity: number?,
    value: string?,
    placeholder: string?,
    font: string?,
    font_size: number?,
    color: Color?,
    placeholder_color: Color?,
    caret_color: Color?,
    selection_color: Color?,
    disabled: boolean?,
    auto_focus: boolean?,
    on_change: ((string) -> ())?,
    on_submit: ((string) -> ())?,
    on_escape: (() -> ())?,
}

export type CanvasCtx = {
    size: (self: CanvasCtx) -> (number, number),
    bounds: (self: CanvasCtx) -> (number, number, number, number),
    rect: (self: CanvasCtx, opts: { [string]: any }) -> (),
    gradient: (self: CanvasCtx, opts: { [string]: any }) -> (),
    text: (self: CanvasCtx, text: string, opts: { [string]: any }?) -> (),
    image: (self: CanvasCtx, path: string, opts: { [string]: any }?) -> (),
    svg: (self: CanvasCtx, src: string, opts: { [string]: any }?) -> (),
    shader: (self: CanvasCtx, name: string, opts: { [string]: any }?) -> (),
    push_clip: (self: CanvasCtx, opts: { [string]: any }) -> (),
    pop_clip: (self: CanvasCtx) -> (),
}

export type Node = {
    kind: string,
    children: { Node }?,
    [string]: any,
}

export type SpringSpec = {
    stiffness: number?,
    damping: number?,
}

export type WindowOptions = {
    kind: ("layer" | "toplevel" | "popup")?,
    layer: ("background" | "bottom" | "top" | "overlay")?,
    anchor: { string }?,
    margins: { top: number?, right: number?, bottom: number?, left: number? }?,
    width: number?,
    height: number?,
    min_width: number?,
    min_height: number?,
    max_width: number?,
    max_height: number?,
    exclusive_zone: number?,
    keyboard: ("none" | "on_demand" | "exclusive")?,
    input: ("full" | "none")?,
    namespace: string?,
    title: string?,
    app_id: string?,
    output: string?,
    scene: any?,
    on_resize: ((number, number) -> ())?,
}

export type VirtualListProps<T> = {
    key: string,
    items: { T },
    item_height: number,
    gap: number?,
    overscan: number?,
    width: Dimension?,
    height: number,
    padding: number?,
    padding_x: number?,
    padding_y: number?,
    background: Color?,
    radius: Radius?,
    empty: Node?,
    render_item: (item: T, index: number) -> Node?,
}

export type PopupPlacement = {
    x: number,
    y: number,
    width: number,
    height: number,
    alignment: ("left" | "right")?,
    serial: number?,
}

export type InputRect = {
    x: number,
    y: number,
    w: number,
    h: number,
}

export type Window = {
    update: (self: Window, patch: { [string]: any }) -> (),
    show_popup: (self: Window, placement: PopupPlacement) -> (),
    hide: (self: Window) -> (),
    close: (self: Window) -> (),
    invalidate: (self: Window) -> (),
    size: (self: Window) -> (number, number),
    scale: (self: Window) -> number,
    start_move: (self: Window) -> (),
    input_region: (self: Window, rects: { InputRect }?) -> (),
}

type SpringState = {
    value: number,
    velocity: number,
    last_time: number,
}

local springs: { [string]: SpringState } = {}

local function clone_props(props: { [string]: any }?): { [string]: any }
    if props == nil then
        return {}
    end
    return table.clone(props)
end

local function normalize_children(children: { Node? }?): { Node }?
    if children == nil then
        return nil
    end
    local out: { Node } = {}
    for _, child in ipairs(children) do
        if child ~= nil then
            out[#out + 1] = child
        end
    end
    return out
end

function ui.box(props: NodeProps?, children: { Node? }?): Node
    local node = clone_props(props :: any)
    node.kind = "box"
    node.children = normalize_children(children)
    return node :: Node
end

function ui.row(props: NodeProps?, children: { Node? }?): Node
    local node = clone_props(props :: any)
    node.kind = "box"
    if node.flex_direction == nil then
        node.flex_direction = "row"
    end
    node.children = normalize_children(children)
    return node :: Node
end

function ui.column(props: NodeProps?, children: { Node? }?): Node
    local node = clone_props(props :: any)
    node.kind = "box"
    if node.flex_direction == nil then
        node.flex_direction = "column"
    end
    node.children = normalize_children(children)
    return node :: Node
end

function ui.stack(props: NodeProps?, children: { Node? }?): Node
    local node = clone_props(props :: any)
    node.kind = "box"
    local list = normalize_children(children)
    if list ~= nil then
        for i, child in ipairs(list) do
            if i > 1 and child.position == nil then
                child.position = "absolute"
            end
        end
    end
    node.children = list
    return node :: Node
end

function ui.text(text: string, props: TextProps?): Node
    local node = clone_props(props :: any)
    node.kind = "text"
    node.text = text
    return node :: Node
end

function ui.image(path: string, props: ImageProps?): Node
    local node = clone_props(props :: any)
    node.kind = "image"
    node.path = path
    return node :: Node
end

function ui.svg(source: string, props: SvgProps?): Node
    local node = clone_props(props :: any)
    node.kind = "svg"
    node.source = source
    if node.is_inline == nil then
        node.is_inline = string.sub(source, 1, 1) == "<"
    end
    if node.tint == nil and node.color ~= nil then
        node.tint = node.color
    end
    return node :: Node
end

function ui.preview(toplevel_id: string, props: PreviewProps?): Node
    local node = clone_props(props :: any)
    node.kind = "preview"
    node.toplevel_id = toplevel_id
    return node :: Node
end

function ui.viewport(scene: any, props: ViewportProps?): Node
    local node = clone_props(props :: any)
    node.kind = "viewport"
    node.scene = scene
    return node :: Node
end

function ui.input(props: InputProps?): Node
    local node = clone_props(props :: any)
    node.kind = "input"
    return node :: Node
end

function ui.canvas(draw_fn: (CanvasCtx) -> (), props: NodeProps?): Node
    local node = clone_props(props :: any)
    node.kind = "canvas"
    node.draw = draw_fn
    return node :: Node
end

function ui.clock(): number
    return native.clock()
end

function ui.spring(key: string, target: number, spec: SpringSpec?, initial: number?): number
    local now = native.now_sec()
    local st = springs[key]
    if st == nil then
        local start_val = if initial ~= nil then initial else target
        st = { value = start_val, velocity = 0, last_time = now }
        springs[key] = st
    end

    local raw_dt = now - st.last_time
    local dt = if st.velocity == 0 and raw_dt > 0.05 then (1 / 120) else math.clamp(raw_dt, 0, 0.05)
    st.last_time = now

    local stiffness = math.max(1.0, if spec and spec.stiffness then spec.stiffness else 260)
    local zeta = math.max(0.05, if spec and spec.damping then spec.damping else 0.85)
    local omega = math.sqrt(stiffness)

    if dt > 0 then
        local x0 = st.value - target
        local v0 = st.velocity
        if zeta < 0.9999 then
            local wd = omega * math.sqrt(1.0 - zeta * zeta)
            local decay = math.exp(-zeta * omega * dt)
            local c = math.cos(wd * dt)
            local s = math.sin(wd * dt)
            local b = (v0 + zeta * omega * x0) / wd
            st.value = target + decay * (x0 * c + b * s)
            st.velocity = decay * ((b * wd - x0 * zeta * omega) * c - (x0 * wd + b * zeta * omega) * s)
        elseif zeta <= 1.0001 then
            local decay = math.exp(-omega * dt)
            local b = v0 + omega * x0
            st.value = target + decay * (x0 + b * dt)
            st.velocity = decay * (v0 - omega * b * dt)
        else
            local wd = omega * math.sqrt(zeta * zeta - 1.0)
            local r1 = -omega * zeta + wd
            local r2 = -omega * zeta - wd
            local c1 = (v0 - r2 * x0) / (r1 - r2)
            local c2 = x0 - c1
            local e1 = math.exp(r1 * dt)
            local e2 = math.exp(r2 * dt)
            st.value = target + c1 * e1 + c2 * e2
            st.velocity = c1 * r1 * e1 + c2 * r2 * e2
        end
    end

    local pos_eps = math.max(0.001, math.abs(target) * 0.0005)
    local vel_eps = math.max(0.01, math.abs(target) * 0.005)
    if st.value ~= st.value or st.velocity ~= st.velocity then
        st.value = target
        st.velocity = 0
    elseif math.abs(st.value - target) < pos_eps and math.abs(st.velocity) < vel_eps then
        st.value = target
        st.velocity = 0
    else
        native.request_animation_frame()
    end

    return st.value
end

local function wrap_reactive_render(handle: any, render_fn: (() -> Node?)?): (() -> Node?)?
    if render_fn == nil then
        return nil
    end
    local dispose_prev: (() -> ())? = nil
    return function(): Node?
        if dispose_prev ~= nil then
            dispose_prev()
            dispose_prev = nil
        end
        local tree, dispose = state.track(render_fn, function()
            handle:invalidate()
        end)
        dispose_prev = dispose
        return tree
    end
end

function ui.window(opts: WindowOptions, render_fn: (() -> Node?)?): Window
    local handle = native.create_window(opts)
    local wrapped = wrap_reactive_render(handle, render_fn)
    if wrapped ~= nil then
        native.set_window_render(handle, wrapped)
    end
    return handle
end

function ui.popup(parent: Window, opts: WindowOptions, render_fn: (() -> Node?)?): Window
    local handle = native.create_popup(parent, opts)
    local wrapped = wrap_reactive_render(handle, render_fn)
    if wrapped ~= nil then
        native.set_window_render(handle, wrapped)
    end
    return handle
end

function ui.load_font(spec: string): string?
    return native.load_font(spec)
end

function ui.measure_text(text: string, font_size: number?, font: string?): (number, number)
    return native.measure_text(text, font_size, font)
end

function ui.scroll_offset(key: string): number
    return native.scroll_offset(key)
end

function ui.scroll_to(key: string, offset: number)
    native.scroll_to(key, offset)
end

function ui.scroll_into_view(
    key: string,
    item_top: number,
    item_size: number,
    viewport_size: number,
    padding: number?
)
    native.scroll_into_view(key, item_top, item_size, viewport_size, padding)
end

function ui.pointer(): { x: number, y: number }?
    return native.pointer()
end

function ui.virtual_list<T>(props: VirtualListProps<T>): Node
    local items = props.items
    local count = #items
    local children: { Node? } = {}

    if count == 0 then
        if props.empty ~= nil then
            children[1] = props.empty
        end
    else
        local gap = props.gap or 0
        local stride = math.max(1, props.item_height + gap)
        local overscan = props.overscan or 2
        local scroll_y = ui.scroll_offset(props.key)
        local first = math.clamp(math.floor(scroll_y / stride) + 1 - overscan, 1, count)
        local last = math.clamp(math.ceil((scroll_y + props.height) / stride) + overscan, 1, count)

        local top_pad = (first - 1) * stride
        local bottom_pad = math.max(0, (count - last) * stride - gap)

        if top_pad > 0 then
            children[#children + 1] = ui.box({ height = top_pad, flex_shrink = 0 })
        end
        for i = first, last do
            local rendered = props.render_item(items[i], i)
            if rendered ~= nil then
                if gap > 0 and i < last then
                    rendered.margin_bottom = gap
                end
                children[#children + 1] = rendered
            end
        end
        if bottom_pad > 0 then
            children[#children + 1] = ui.box({ height = bottom_pad, flex_shrink = 0 })
        end
    end

    return ui.column({
        key = props.key,
        width = props.width or "100%",
        height = props.height,
        padding = props.padding,
        padding_x = props.padding_x,
        padding_y = props.padding_y,
        background = props.background,
        radius = props.radius,
        scroll_y = true,
        clip = true,
    }, children)
end

function ui.register_shader(name: string, wgsl: string): boolean
    return native.register_shader(name, wgsl)
end

function ui.pixmap(key: string, width: number, height: number, data: string, fmt: ("rgba" | "argb")?): boolean
    return native.pixmap(key, width, height, data, fmt)
end

function ui.extract_palette(path_or_key: string): { number }?
    return native.extract_palette(path_or_key)
end

function ui.export_canvas(
    width: number,
    height: number,
    draw: (CanvasCtx) -> (),
    opts: { scale: number? }?
): (string?, string?)
    return native.export_canvas(width, height, draw, opts)
end

return ui

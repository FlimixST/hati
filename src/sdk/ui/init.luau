--!strict

local native, _ = ...
local color = require("@hati/ui/color")
local tree = require("@hati/ui/tree")
local draw_mod = require("@hati/ui/draw")
local window_mod = require("@hati/ui/window")

export type Color = { number } | string
export type Radii = tree.Radii
export type FocusRing = tree.FocusRing
export type Node = tree.Node
export type Layout = tree.Layout
export type Child = tree.Child
export type Children = tree.Children
export type BoxProps = tree.BoxProps
export type Modifiers = tree.Modifiers
export type Box = tree.Box
export type IconGlyph = tree.IconGlyph
export type IconSource = tree.IconSource
export type InputRect = window_mod.InputRect
export type DrawCtx = draw_mod.DrawCtx
export type UiShader = draw_mod.UiShader
export type ShaderOpts = draw_mod.ShaderOpts
export type FilletCorner = draw_mod.FilletCorner
export type LineCap = draw_mod.LineCap
export type LineJoin = draw_mod.LineJoin
export type Context<T> = { _default: T }
export type Interaction = {
    hovered: boolean,
    hovered_within: boolean,
    pressed: boolean,
    dragging: boolean,
    focused: boolean,
    focus_visible: boolean,
    ripple: tree.RippleEntry?,
}

export type ScrollProps = tree.Layout & {
    key: string?,
    style: tree.Layout?,
    opacity: number?,
    background: Color?,
    radius: tree.Radii?,
    border_width: number?,
    border_color: Color?,
    shadow: (tree.Shadow | boolean)?,
    clip: boolean?,
    cursor: string?,
    horizontal: boolean?,
    scroll_to: number?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
}

export type VirtualListProps<T> = {
    key: string?,
    items: { T },
    item_height: number | ((item: T, index: number) -> number),
    gap: number?,
    overscan: number?,
    width: tree.Dimension?,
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
    radius: tree.Radii?,
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
    render_item: (item: T, index: number) -> Node?,
}

type ScrollState = { offset: number }
type ScrollbarState = { active: boolean, grab: number, scrollable: boolean }
type ScrollFrameOpts = {
    scrollbar: boolean?,
    scrollbar_color: Color?,
    on_scroll: ((offset: number) -> ())?,
}

local ui = {}

ui.color = color.parse
ui.with_alpha = color.with_alpha
ui.blend = color.blend

ui.box = tree.box
ui.row = tree.row
ui.column = tree.column
ui.stack = tree.stack
ui.text = tree.text
ui.icon = tree.icon
ui.image = tree.image
ui.window_preview = tree.window_preview
ui.viewport = tree.viewport
ui.spacer = tree.spacer
ui.canvas = tree.canvas

ui.window = window_mod.create
ui.popup = window_mod.popup
ui.shader = draw_mod.shader
ui.next_key = window_mod.next_key

local context_stacks: { [unknown]: { unknown } } = {}

function ui.create_context<T>(default_value: T): Context<T>
    local ctx: Context<T> = { _default = default_value }
    context_stacks[ctx] = {}
    return ctx
end

function ui.provide<T, R>(ctx: Context<T>, value: T, fn: () -> R): R
    local stack = context_stacks[ctx]
    assert(stack ~= nil, "invalid ui context")
    stack[#stack + 1] = value
    local ok, res = pcall(fn)
    stack[#stack] = nil
    if not ok then error(res, 0) end
    return res
end

function ui.use<T>(ctx: Context<T>): T
    local stack = context_stacks[ctx]
    if stack and #stack > 0 then
        return stack[#stack] :: T
    end
    return ctx._default
end

function ui.interaction(key: string): {
    hovered: boolean,
    hovered_within: boolean,
    pressed: boolean,
    dragging: boolean,
    focused: boolean,
    focus_visible: boolean,
    ripple: tree.RippleEntry?,
}
    local win = window_mod.active()
    if not win then
        return {
            hovered = false,
            hovered_within = false,
            pressed = false,
            dragging = false,
            focused = false,
            focus_visible = false,
            ripple = nil,
        }
    end
    return {
        hovered = win._hovered_key == key,
        hovered_within = win._hovered_keys[key] == true,
        pressed = win._pressed_key == key,
        dragging = win._pressed_key == key and win._dragging,
        focused = win._focused_key == key,
        focus_visible = win._focus_visible and win._focused_key == key,
        ripple = win._ripples[key],
    }
end

function ui.focus(key: string?)
    local win = window_mod.active()
    if win then
        if win._focused_key ~= key then
            window_mod.reset_caret(win)
        end
        win._focused_key = key
    end
end

function ui.caret_visible(key: string): boolean
    local win = window_mod.active()
    if not win or win._focused_key ~= key then
        return false
    end
    win._needs_caret = true
    return win._caret_visible == true
end

function ui.caret_reset()
    local win = window_mod.active()
    if win then
        window_mod.reset_caret(win)
    end
end

function ui.clock(): number
    local win = window_mod.active()
    if not win then return 0 end
    win._needs_clock = true
    return win._clock_s
end

function ui.overlay(node: Node?)
    local win = window_mod.active()
    if win and node then
        win._overlays[#win._overlays + 1] = node
    end
end

function ui.cursor(shape: string)
    native.set_cursor(shape)
end

function ui.spring(
    key: string,
    target: number,
    spec: { damping: number, stiffness: number }?,
    initial: number?
): number
    local win = window_mod.active()
    if not win then return target end
    local damping = if spec then spec.damping else 0.8
    local stiffness = if spec then spec.stiffness else 380.0
    local entry = win._springs[key]
    if not entry then
        local start = if initial ~= nil then initial else target
        local active = math.abs(start - target) > 1e-4
        local value = if active then start else target
        win._springs[key] = {
            value = value,
            velocity = 0,
            target = target,
            damping = damping,
            stiffness = stiffness,
            active = active,
            seen = true,
        }
        if active then
            win._has_active_springs = true
        end
        return value
    end
    entry.seen = true
    entry.damping = damping
    entry.stiffness = stiffness
    if math.abs(entry.target - target) > 1e-4 then
        entry.target = target
        entry.active = true
    end
    if entry.active then
        win._has_active_springs = true
    end
    return entry.value
end

function ui.local_state<T>(key: string, initial: T): T
    local win = window_mod.active()
    if not win then return initial end
    win._locals_seen[key] = true
    if win._locals[key] == nil then
        win._locals[key] = initial
    end
    return win._locals[key] :: T
end

function ui.scroll_offset(key: string): number
    local win = window_mod.active()
    if not win then return 0 end
    local scroll_key = key .. ":scroll"
    win._locals_seen[scroll_key] = true
    local st = win._locals[scroll_key]
    return if type(st) == "table" and type((st :: ScrollState).offset) == "number" then (st :: ScrollState).offset else 0
end

function ui.scroll_to(key: string, offset: number)
    local win = window_mod.active()
    if not win then return end
    local scroll_key = key .. ":scroll"
    win._locals_seen[scroll_key] = true
    local raw = win._locals[scroll_key]
    local st: ScrollState
    if type(raw) == "table" then
        st = raw :: ScrollState
    else
        st = { offset = 0 }
        win._locals[scroll_key] = st
    end
    st.offset = math.max(0, offset)
end

function ui.scroll_into_view(key: string, item_top: number, item_size: number, viewport_size: number, padding: number?)
    if viewport_size <= 0 then return end
    local pad = padding or 0
    local cur = ui.scroll_offset(key)
    local item_bottom = item_top + item_size
    if item_top - pad < cur then
        ui.scroll_to(key, math.max(0, item_top - pad))
    elseif item_bottom + pad > cur + viewport_size then
        ui.scroll_to(key, math.max(0, item_bottom + pad - viewport_size))
    end
end

local function boost_scrollbar_color(col: Color, active: boolean): Color
    if not active then
        return col
    end
    local rgba = color.parse(col)
    if rgba[4] <= 0 then
        return rgba
    end
    return { rgba[1], rgba[2], rgba[3], math.min(255, math.floor(rgba[4] * 1.9 + 0.5)) }
end

local function scroll_states(key: string): (ScrollState, ScrollbarState)
    local scroll = ui.local_state(key .. ":scroll", { offset = 0 })
    local bar = ui.local_state(key .. ":sb:drag", { active = false, grab = 0, scrollable = false })
    return scroll, bar
end

local function animated_offset(key: string, scroll: ScrollState, bar: ScrollbarState): number
    local offset = ui.spring(key .. ":so", scroll.offset, { damping = 1.0, stiffness = 900.0 })
    return if bar.active then scroll.offset else offset
end

local function scroll_by(scroll: ScrollState, delta: number, limit: number, callback: ((number) -> ())?)
    scroll.offset = math.clamp(scroll.offset - delta * 36, 0, limit)
    if callback then callback(scroll.offset) end
end

local function make_scrollbar(
    sb_key: string,
    horizontal: boolean,
    scroll_state: ScrollState,
    sb_state: ScrollbarState,
    offset: number,
    bar_color: Color,
    can_interact: boolean,
    get_metrics: (box: Box) -> (number, number),
    on_scroll_cb: ((number) -> ())?
): Node
    local inter = ui.interaction(sb_key)
    local highlighted = can_interact and (inter.hovered or sb_state.active)
    local pad = 3
    local hit_thick = 12

    local function apply_drag(px: number, py: number, box: Box, is_press: boolean)
        local view_len, content_len = get_metrics(box)
        if content_len <= view_len + 1 then return end
        local max_s = content_len - view_len
        local axis_start = if horizontal then box.x else box.y
        local axis_len = if horizontal then box.w else box.h
        local track = math.max(1, axis_len - pad * 2)
        local thumb_len = math.max(24, track * (view_len / content_len))
        local travel = math.max(1, track - thumb_len)
        local pos = if horizontal then px else py

        if is_press then
            local cur_ratio = math.clamp(scroll_state.offset / max_s, 0, 1)
            local thumb_pos = axis_start + pad + travel * cur_ratio
            sb_state.active = true
            if pos >= thumb_pos and pos <= thumb_pos + thumb_len then
                sb_state.grab = pos - thumb_pos
                return
            end
            sb_state.grab = thumb_len * 0.5
        end
        if not sb_state.active then return end
        local next_ratio = math.clamp((pos - sb_state.grab - (axis_start + pad)) / travel, 0, 1)
        scroll_state.offset = next_ratio * max_s
        if on_scroll_cb then
            on_scroll_cb(scroll_state.offset)
        end
    end

    local props: BoxProps = {
        key = sb_key,
        position = "absolute",
    }
    if horizontal then
        props.left = 0
        props.bottom = 0
        props.width = "100%"
        props.height = hit_thick
    else
        props.right = 0
        props.top = 0
        props.width = hit_thick
        props.height = "100%"
    end

    if can_interact then
        props.cursor = "pointer"
        props.on_press = function(px: number, py: number, box: Box, btn: string)
            if btn ~= "left" then return end
            apply_drag(px, py, box, true)
        end
        props.on_drag = function(px: number, py: number, box: Box)
            apply_drag(px, py, box, false)
        end
        props.on_release = function()
            sb_state.active = false
        end
        props.on_scroll = function(dy: number, dx: number, node: Node)
            local box = node._box
            if not box then return end
            local view_len, content_len = get_metrics(box)
            if content_len <= view_len + 1 then return end
            local max_s = content_len - view_len
            local delta = if horizontal and dx ~= 0 then dx else dy
            scroll_by(scroll_state, delta, max_s, on_scroll_cb)
        end
    end

    return ui.canvas(props, function(ctx: DrawCtx, box: Box)
        local view_len, content_len = get_metrics(box)
        sb_state.scrollable = content_len > view_len + 1
        if not sb_state.scrollable then return end
        local max_s = content_len - view_len
        if scroll_state.offset > max_s then
            scroll_state.offset = max_s
        end
        local thick = if highlighted then 6 else 4
        local col = boost_scrollbar_color(bar_color, highlighted)
        local cur_offset = if sb_state.active then scroll_state.offset else offset
        if horizontal then
            local track = math.max(1, box.w - pad * 2)
            local thumb_w = math.max(24, track * (view_len / content_len))
            local ratio = math.clamp(cur_offset / max_s, 0, 1)
            local tx = box.x + pad + (track - thumb_w) * ratio
            ctx:rect(tx, box.y + box.h - thick - pad, thumb_w, thick, col, { radius = thick * 0.5 })
        else
            local track = math.max(1, box.h - pad * 2)
            local thumb_h = math.max(24, track * (view_len / content_len))
            local ratio = math.clamp(cur_offset / max_s, 0, 1)
            local ty = box.y + pad + (track - thumb_h) * ratio
            ctx:rect(box.x + box.w - thick - pad, ty, thick, thumb_h, col, { radius = thick * 0.5 })
        end
    end)
end

local function scroll_frame(
    p: ScrollFrameOpts, outer: BoxProps, inner: Node, scroll: ScrollState, bar: ScrollbarState,
    offset: number, horizontal: boolean, content_h: number?
): Node
    -- Virtual lists know their full height before layout. Other containers measure the child.
    local function metrics(box: Box): (number, number)
        if content_h ~= nil then return box.h, content_h end
        local child = inner._box
        if not child then return 0, 0 end
        if horizontal then return box.w, child.w end
        return box.h, child.h
    end

    outer.clip = true
    outer.overflow = "hidden"
    outer.interactive = true
    outer.on_scroll = function(dy: number, dx: number, node: Node)
        local delta = if horizontal and dx ~= 0 then dx else dy
        local limit = 0
        if content_h ~= nil and type(outer.height) == "number" then
            limit = content_h - outer.height
        elseif node._box then
            local view, content = metrics(node._box)
            limit = content - view
        end
        scroll_by(scroll, delta, math.max(0, limit), p.on_scroll)
    end

    local children: { Child } = { inner }
    local outer_h = if type(outer.height) == "number" then outer.height else 0
    if p.scrollbar ~= false and (content_h == nil or content_h > outer_h + 1) then
        children[2] = make_scrollbar(
            (outer.key or "scroll") .. ":sb", horizontal, scroll, bar, offset,
            p.scrollbar_color or { 255, 255, 255, 72 },
            content_h ~= nil or bar.scrollable or bar.active, metrics, p.on_scroll
        )
    end
    return ui.box(outer, children)
end

local SCROLL_INNER_KEYS: { [string]: boolean } = {
    gap = true,
    row_gap = true,
    column_gap = true,
    padding = true,
    padding_x = true,
    padding_y = true,
    padding_top = true,
    padding_right = true,
    padding_bottom = true,
    padding_left = true,
}

local SCROLL_ONLY_KEYS: { [string]: boolean } = {
    horizontal = true,
    scroll_to = true,
    scrollbar = true,
    scrollbar_color = true,
    on_scroll = true,
}

function ui.scroll(props: ScrollProps?, children: Children?): Node
    local p: ScrollProps = props or ({} :: ScrollProps)
    local key = p.key or ui.next_key("scroll")
    local horizontal = p.horizontal == true
    local scroll_state, sb_state = scroll_states(key)
    if type(p.scroll_to) == "number" then
        scroll_state.offset = math.max(0, p.scroll_to)
    end
    local offset = animated_offset(key, scroll_state, sb_state)

    local inner_raw: { [string]: unknown } = {}
    if type(p.style) == "table" then
        for k, v in pairs(p.style :: { [string]: unknown }) do
            if type(k) == "string" and SCROLL_INNER_KEYS[k] then
                inner_raw[k] = v
            end
        end
    end
    for k, v in pairs(p :: { [string]: unknown }) do
        if type(k) == "string" and SCROLL_INNER_KEYS[k] then
            inner_raw[k] = v
        end
    end
    local inner_style = inner_raw :: tree.Layout
    inner_style.direction = if horizontal then "row" else "column"
    inner_style.width = if horizontal then nil else "100%"
    inner_style.height = if horizontal then "100%" else nil
    inner_style.flex_shrink = 0
    if horizontal then
        inner_style.left = -offset
    else
        inner_style.top = -offset
    end
    local inner = ui.box({ style = inner_style }, children)

    local outer_raw: { [string]: unknown } = {}
    for k, v in pairs(p :: { [string]: unknown }) do
        if type(k) == "string" and not SCROLL_INNER_KEYS[k] and not SCROLL_ONLY_KEYS[k] then
            if k == "style" and type(v) == "table" then
                local outer_style: { [string]: unknown } = {}
                for sk, sv in pairs(v :: { [string]: unknown }) do
                    if type(sk) == "string" and not SCROLL_INNER_KEYS[sk] then
                        outer_style[sk] = sv
                    end
                end
                outer_raw.style = outer_style
            else
                outer_raw[k] = v
            end
        end
    end
    local outer_props = outer_raw :: BoxProps
    outer_props.key = key
    -- Keep the content on the main flex axis so it can exceed the viewport.
    if horizontal then outer_props.direction = "row" end
    return scroll_frame(p, outer_props, inner, scroll_state, sb_state, offset, horizontal, nil)
end

function ui.virtual_list<T>(props: VirtualListProps<T>): Node
    local p = props
    local key = p.key or ui.next_key("vlist")
    local items = p.items
    local count = #items
    local height_fn: ((T, number) -> number?)? = if type(p.item_height) == "function" then p.item_height else nil
    local item_h = if type(p.item_height) == "number" then math.max(1, p.item_height) else 48
    local gap = p.gap or 0
    local stride = item_h + gap
    local overscan = p.overscan or 3
    local pad_top = p.padding_top or p.padding_y or p.padding or 0
    local pad_bottom = p.padding_bottom or p.padding_y or p.padding or 0
    local pad_left = p.padding_left or p.padding_x or p.padding or 0
    local pad_right = p.padding_right or p.padding_x or p.padding or 0

    local tops: { number }? = nil
    local heights: { number }? = nil
    local total_items_h = 0
    if height_fn ~= nil and count > 0 then
        local t: { number } = {}
        local h_arr: { number } = {}
        local y = 0
        for i = 1, count do
            local h = math.max(1, height_fn(items[i], i) or 48)
            t[i] = y
            h_arr[i] = h
            y += h
            if i < count then
                y += gap
            end
        end
        tops = t
        heights = h_arr
        total_items_h = y
    elseif count > 0 then
        total_items_h = count * item_h + math.max(0, count - 1) * gap
    end

    local content_h = total_items_h + pad_top + pad_bottom

    local view_h: number
    if type(p.height) == "number" then
        view_h = p.height
    elseif type(p.max_height) == "number" then
        view_h = math.min(content_h, p.max_height)
    else
        view_h = math.min(content_h, 400)
    end
    if count == 0 and p.empty ~= nil and type(p.height) ~= "number" then
        view_h = p.empty_height or 64
    end

    local scroll_state, sb_state = scroll_states(key)
    local max_scroll = math.max(0, content_h - view_h)
    scroll_state.offset = math.clamp(scroll_state.offset, 0, max_scroll)

    local track_sel = ui.local_state(key .. ":sel", { last = 0 })
    if type(p.selected_index) == "number" and p.selected_index >= 1 and p.selected_index <= count then
        if p.selected_index ~= track_sel.last then
            track_sel.last = p.selected_index
            local sel_top = if tops ~= nil then (pad_top + tops[p.selected_index]) else (pad_top + (p.selected_index - 1) * stride)
            local sel_h = if heights ~= nil then heights[p.selected_index] else item_h
            ui.scroll_into_view(key, sel_top, sel_h, view_h, 4)
            scroll_state.offset = math.clamp(scroll_state.offset, 0, max_scroll)
        end
    else
        track_sel.last = 0
    end

    local offset = animated_offset(key, scroll_state, sb_state)

    local visible_children: { Child } = {}
    if count == 0 then
        if p.empty ~= nil then
            visible_children[1] = p.empty
        end
    else
        local first_idx = 1
        local last_idx = count
        local top_h = 0
        local bottom_h = 0

        if tops ~= nil and heights ~= nil then
            local view_top = offset - pad_top
            local view_bot = offset + view_h - pad_top
            first_idx = count
            for i = 1, count do
                if tops[i] + heights[i] >= view_top then
                    first_idx = i
                    break
                end
            end
            last_idx = first_idx
            for i = first_idx, count do
                last_idx = i
                if tops[i] > view_bot then
                    break
                end
            end
            first_idx = math.clamp(first_idx - overscan, 1, count)
            last_idx = math.clamp(last_idx + overscan, 1, count)
            top_h = tops[first_idx]
            if last_idx < count then
                bottom_h = math.max(0, total_items_h - (tops[last_idx] + heights[last_idx] + gap))
            end
        else
            first_idx = math.clamp(math.floor((offset - pad_top) / stride) + 1 - overscan, 1, count)
            last_idx = math.clamp(math.ceil((offset + view_h - pad_top) / stride) + overscan, 1, count)
            top_h = (first_idx - 1) * stride
            local bottom_count = count - last_idx
            if bottom_count > 0 then
                bottom_h = bottom_count * item_h + math.max(0, bottom_count - 1) * gap
            end
        end

        if top_h > 0 then
            visible_children[#visible_children + 1] = ui.box({
                width = "100%",
                height = top_h,
                flex_shrink = 0,
            })
        end

        for i = first_idx, last_idx do
            local node = p.render_item(items[i], i)
            if node ~= nil then
                if gap > 0 and i < count then
                    local st: tree.Layout = node.style or {}
                    node.style = st
                    local prev_mb = if type(st.margin_bottom) == "number" then st.margin_bottom else 0
                    st.margin_bottom = prev_mb + gap
                end
                visible_children[#visible_children + 1] = node
            end
        end

        if bottom_h > 0 then
            visible_children[#visible_children + 1] = ui.box({
                width = "100%",
                height = bottom_h,
                flex_shrink = 0,
            })
        end
    end

    local inner = ui.column({
        width = "100%",
        height = if count > 0 then content_h else view_h,
        padding_top = pad_top,
        padding_bottom = pad_bottom,
        padding_left = pad_left,
        padding_right = pad_right,
        top = -offset,
        flex_shrink = 0,
    }, visible_children)

    local outer_props: BoxProps = {
        key = key,
        width = p.width or "100%",
        height = view_h,
        flex_grow = p.flex_grow,
        background = p.background,
        radius = p.radius,
    }
    return scroll_frame(p, outer_props, inner, scroll_state, sb_state, offset, false, content_h)
end

function ui.load_font(path: string): (number?, string?)
    return native.ui_load_font(path)
end

function ui.measure_text(value: string, size: number?, font: string?): (number, number)
    local sz = size or 14
    local w, h = native.ui_measure_text(value, sz, font)
    if w == nil then return 0, sz end
    return w, h
end

function ui.outputs(): { string }
    return native.outputs()
end

function ui.on_outputs_changed(callback: (({ string }) -> ())?)
    native.on_outputs_changed(callback)
end

function ui.clipboard_get(): string?
    return native.clipboard_get()
end

function ui.clipboard_set(text: string): boolean
    return native.clipboard_set(text) == true
end

function ui.pointer(): { x: number, y: number }?
    local x, y = native.pointer()
    if x == nil then return nil end
    return { x = x, y = y }
end

function ui.extract_seed(path: string): (string?, string?)
    return native.ui_extract_seed(path)
end

local PixmapMt = {}
PixmapMt.__index = PixmapMt

type PixmapData = {
    uri: string,
    width: number,
    height: number,
    _released: boolean,
}
export type Pixmap = setmetatable<PixmapData, typeof(PixmapMt)>

export type ExportCanvasOpts = {
    path: string?,
    clipboard: boolean?,
    scale: number?,
}

local pixmap_seq = 0

local function next_pixmap_uri(kind: string): string
    pixmap_seq += 1
    return "pixmap://hati/" .. kind .. "/" .. tostring(pixmap_seq)
end

local function make_pixmap(uri: string, width: number, height: number): Pixmap
    local handle: PixmapData = {
        uri = uri,
        width = width,
        height = height,
        _released = false,
    }
    return setmetatable(handle, PixmapMt)
end

function PixmapMt.mosaic(
    self: Pixmap,
    x: number,
    y: number,
    w: number,
    h: number,
    block_px: number?
): (Pixmap?, string?)
    if self._released then
        return nil, "pixmap released"
    end
    local dst_uri = next_pixmap_uri("mosaic")
    local ok, err = native.ui_mosaic_pixmap(self.uri, dst_uri, x, y, w, h, block_px or 12)
    if not ok then
        return nil, if err ~= nil then tostring(err) else "mosaic failed"
    end
    local out_w = math.min(w, math.max(0, self.width - x))
    local out_h = math.min(h, math.max(0, self.height - y))
    return make_pixmap(dst_uri, out_w, out_h), nil
end

function PixmapMt.release(self: Pixmap): boolean
    if self._released then
        return false
    end
    self._released = true
    return native.ui_unregister_pixmap(self.uri) == true
end

local capture = {}

function capture.output(output_name: string): (Pixmap?, string?)
    local uri = next_pixmap_uri("cap")
    local w, h = native.ui_capture_output(output_name, uri)
    if w == nil then
        return nil, if h ~= nil then tostring(h) else "capture failed"
    end
    return make_pixmap(uri, w, h), nil
end

function capture.export(
    width: number,
    height: number,
    draw_fn: (draw: DrawCtx) -> (),
    opts: ExportCanvasOpts?
): (boolean, string?)
    local o: ExportCanvasOpts = opts or {}
    local scale = o.scale or 1.0
    local ok_begin, err_begin = native.ui_offscreen_begin(scale)
    if not ok_begin then
        return false, tostring(err_begin)
    end
    local draw_ctx = draw_mod.create(-1)
    local ok_draw, err_draw = pcall(draw_fn, draw_ctx)
    if not ok_draw then
        native.ui_offscreen_cancel()
        return false, tostring(err_draw)
    end
    local ok_exp, err_exp = native.ui_offscreen_export(
        width,
        height,
        o.path or "",
        o.clipboard == true
    )
    if not ok_exp then
        return false, tostring(err_exp)
    end
    return true, nil
end

ui.capture = capture

return ui

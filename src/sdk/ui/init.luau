--!strict

local native, req = ...
local time = req("@hati/time")
local color = req("@hati/ui/color")
local tree = req("@hati/ui/tree")
local draw_mod = req("@hati/ui/draw")
local window_mod = req("@hati/ui/window")

export type Color = color.Color
export type Box = tree.Box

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
ui.next_key = window_mod.next_key

local context_stacks: { [any]: { any } } = {}

function ui.create_context(default_value: any): any
    local ctx = { _default = default_value }
    context_stacks[ctx] = {}
    return ctx
end

function ui.provide(ctx: any, value: any, fn: () -> any): any
    local stack = context_stacks[ctx]
    assert(stack ~= nil, "invalid ui context")
    stack[#stack + 1] = value
    local ok, res = pcall(fn)
    stack[#stack] = nil
    if not ok then error(res, 0) end
    return res
end

function ui.use(ctx: any): any
    local stack = context_stacks[ctx]
    if stack and #stack > 0 then
        return stack[#stack]
    end
    return ctx._default
end

function ui.interaction(key: string): {
    hovered: boolean,
    pressed: boolean,
    dragging: boolean,
    focused: boolean,
    focus_visible: boolean,
    ripple: any,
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
            win._caret_visible = true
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
        win._caret_visible = true
        win._caret_reset_ms = time.now()
    end
end

function ui.clock(): number
    local win = window_mod.active()
    if not win then return 0 end
    win._needs_clock = true
    return win._clock_s
end

function ui.overlay(node: any)
    local win = window_mod.active()
    if win and node then
        win._overlays[#win._overlays + 1] = node
    end
end

function ui.cursor(shape: string)
    native.set_cursor(shape)
end

function ui.spring(key: string, target: number, spec: { damping: number, stiffness: number }?): number
    local win = window_mod.active()
    if not win then return target end
    local damping = if spec then spec.damping else 0.8
    local stiffness = if spec then spec.stiffness else 380.0
    local entry = win._springs[key]
    if not entry then
        win._springs[key] = {
            value = target,
            velocity = 0,
            target = target,
            damping = damping,
            stiffness = stiffness,
            active = false,
            seen = true,
        }
        return target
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

function ui.local_state(key: string, initial: any): any
    local win = window_mod.active()
    if not win then return initial end
    win._locals_seen[key] = true
    if win._locals[key] == nil then
        win._locals[key] = initial
    end
    return win._locals[key]
end

function ui.scroll_offset(key: string): number
    local win = window_mod.active()
    if not win then return 0 end
    local scroll_key = key .. ":scroll"
    win._locals_seen[scroll_key] = true
    local st = win._locals[scroll_key]
    return if st and type(st.offset) == "number" then st.offset else 0
end

function ui.scroll_to(key: string, offset: number)
    local win = window_mod.active()
    if not win then return end
    local scroll_key = key .. ":scroll"
    win._locals_seen[scroll_key] = true
    local st = win._locals[scroll_key]
    if not st then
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

local function boost_scrollbar_color(color: any, active: boolean): any
    if not active or type(color) ~= "table" then
        return color
    end
    local a = color[4]
    if type(a) ~= "number" or a <= 0 then
        return color
    end
    return { color[1], color[2], color[3], math.min(255, math.floor(a * 1.9 + 0.5)) }
end

local function make_scrollbar(
    sb_key: string,
    horizontal: boolean,
    scroll_state: any,
    sb_state: any,
    offset: number,
    bar_color: any,
    can_interact: boolean,
    get_metrics: (box: any) -> (number, number),
    on_scroll_cb: ((number) -> ())?
): any
    local inter = ui.interaction(sb_key)
    local highlighted = can_interact and (inter.hovered or sb_state.active)
    local pad = 3
    local hit_thick = 12

    local function apply_drag(px: number, py: number, box: any, is_press: boolean)
        if not box then return end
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

    local props: { [string]: any } = {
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
        props.on_press = function(px: number, py: number, box: any, btn: string?)
            if btn ~= "left" then return end
            apply_drag(px, py, box, true)
        end
        props.on_drag = function(px: number, py: number, box: any)
            apply_drag(px, py, box, false)
        end
        props.on_release = function()
            sb_state.active = false
        end
        props.on_scroll = function(dy: number, dx: number, node: any)
            local box = node._box
            if not box then return end
            local view_len, content_len = get_metrics(box)
            if content_len <= view_len + 1 then return end
            local max_s = content_len - view_len
            local delta = if horizontal and dx ~= 0 then dx else dy
            scroll_state.offset = math.clamp(scroll_state.offset - delta * 36, 0, max_s)
            if on_scroll_cb then
                on_scroll_cb(scroll_state.offset)
            end
        end
    end

    return ui.canvas(props, function(ctx, box)
        local view_len, content_len = get_metrics(box)
        sb_state.scrollable = content_len > view_len + 1
        if not sb_state.scrollable then return end
        local max_s = content_len - view_len
        if scroll_state.offset > max_s then
            scroll_state.offset = max_s
        end
        local thick = if highlighted then 6 else 4
        local color = boost_scrollbar_color(bar_color, highlighted)
        local cur_offset = if sb_state.active then scroll_state.offset else offset
        if horizontal then
            local track = math.max(1, box.w - pad * 2)
            local thumb_w = math.max(24, track * (view_len / content_len))
            local ratio = math.clamp(cur_offset / max_s, 0, 1)
            local tx = box.x + pad + (track - thumb_w) * ratio
            ctx:rect(tx, box.y + box.h - thick - pad, thumb_w, thick, color, { radius = thick * 0.5 })
        else
            local track = math.max(1, box.h - pad * 2)
            local thumb_h = math.max(24, track * (view_len / content_len))
            local ratio = math.clamp(cur_offset / max_s, 0, 1)
            local ty = box.y + pad + (track - thumb_h) * ratio
            ctx:rect(box.x + box.w - thick - pad, ty, thick, thumb_h, color, { radius = thick * 0.5 })
        end
    end)
end

function ui.scroll(props: any?, children: any?): any
    local p = props or {}
    local key = p.key or ui.next_key("scroll")
    local horizontal = p.horizontal == true
    local scroll_state = ui.local_state(key .. ":scroll", { offset = 0 })
    local sb_state = ui.local_state(key .. ":sb:drag", { active = false, grab = 0, scrollable = false })
    if type(p.scroll_to) == "number" then
        scroll_state.offset = math.max(0, p.scroll_to)
    end
    local spring_offset = ui.spring(key .. ":so", scroll_state.offset, { damping = 1.0, stiffness = 900.0 })
    local offset = if sb_state.active then scroll_state.offset else spring_offset

    local inner_style: { [string]: any } = {
        direction = if horizontal then "row" else "column",
        gap = p.gap,
        padding = p.padding,
        padding_x = p.padding_x,
        padding_y = p.padding_y,
        width = if horizontal then nil else "100%",
        height = if horizontal then "100%" else nil,
        flex_shrink = 0,
    }
    if horizontal then
        inner_style.left = -offset
    else
        inner_style.top = -offset
    end
    local inner = ui.box({ style = inner_style }, children)

    local outer_props: { [string]: any } = {}
    for k, v in pairs(p) do
        if k ~= "gap"
            and k ~= "padding"
            and k ~= "padding_x"
            and k ~= "padding_y"
            and k ~= "scrollbar"
            and k ~= "scrollbar_color"
        then
            outer_props[k] = v
        end
    end
    outer_props.key = key
    outer_props.clip = true
    outer_props.overflow = "hidden"
    outer_props.interactive = true
    outer_props.on_scroll = function(dy: number, dx: number, node: any)
        local delta = if horizontal and dx ~= 0 then dx else dy
        local box = node._box
        local child_box = if node.children and node.children[1] then node.children[1]._box else nil
        local max_scroll = 0
        if box and child_box then
            max_scroll = if horizontal
                then math.max(0, child_box.w - box.w)
                else math.max(0, child_box.h - box.h)
        end
        scroll_state.offset = math.clamp(scroll_state.offset - delta * 36, 0, max_scroll)
        if p.on_scroll then
            p.on_scroll(scroll_state.offset)
        end
    end

    local scroll_children: { any } = { inner }
    if p.scrollbar ~= false then
        local bar_color = p.scrollbar_color or { 255, 255, 255, 72 }
        scroll_children[2] = make_scrollbar(
            key .. ":sb",
            horizontal,
            scroll_state,
            sb_state,
            offset,
            bar_color,
            sb_state.scrollable or sb_state.active,
            function(box: any)
                local child_box = inner._box
                if not child_box then return 0, 0 end
                if horizontal then
                    return box.w, child_box.w
                end
                return box.h, child_box.h
            end,
            p.on_scroll
        )
    end
    return ui.box(outer_props, scroll_children)
end

function ui.virtual_list(props: any): any
    local p = props or {}
    local key = p.key or ui.next_key("vlist")
    local items = p.items or {}
    local count = #items
    local height_fn = if type(p.item_height) == "function" then p.item_height else nil
    local item_h = if height_fn == nil then math.max(1, p.item_height or 48) else 48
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

    local scroll_state = ui.local_state(key .. ":scroll", { offset = 0 })
    local sb_state = ui.local_state(key .. ":sb:drag", { active = false, grab = 0, scrollable = false })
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

    local spring_offset = ui.spring(key .. ":so", scroll_state.offset, { damping = 1.0, stiffness = 900.0 })
    local offset = if sb_state.active then scroll_state.offset else spring_offset

    local visible_children: { any } = {}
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
                    node.style = node.style or {}
                    node.style.margin_bottom = (node.style.margin_bottom or 0) + gap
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

    local outer_props: { [string]: any } = {
        key = key,
        width = p.width or "100%",
        height = view_h,
        flex_grow = p.flex_grow,
        bg = p.bg,
        radius = p.radius,
        radii = p.radii,
        clip = true,
        overflow = "hidden",
        interactive = true,
        on_scroll = function(dy: number)
            scroll_state.offset = math.clamp(scroll_state.offset - dy * 36, 0, max_scroll)
            if p.on_scroll then
                p.on_scroll(scroll_state.offset)
            end
        end,
    }

    local scroll_children: { any } = { inner }
    if p.scrollbar ~= false and content_h > view_h + 1 then
        local bar_color = p.scrollbar_color or { 255, 255, 255, 72 }
        scroll_children[2] = make_scrollbar(
            key .. ":sb",
            false,
            scroll_state,
            sb_state,
            offset,
            bar_color,
            true,
            function(box: any)
                return box.h, content_h
            end,
            p.on_scroll
        )
    end
    return ui.box(outer_props, scroll_children)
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

local pixmap_seq = 0

local function next_pixmap_uri(kind: string): string
    pixmap_seq += 1
    return "pixmap://hati/" .. kind .. "/" .. tostring(pixmap_seq)
end

local PixmapMt = {}
PixmapMt.__index = PixmapMt

local function make_pixmap(uri: string, width: number, height: number): Pixmap
    local handle: any = {
        uri = uri,
        width = width,
        height = height,
        _released = false,
    }
    return setmetatable(handle, PixmapMt) :: any
end

function PixmapMt:mosaic(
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

function PixmapMt:release(): boolean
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
    draw_fn: (draw: any) -> (),
    opts: ExportCanvasOpts?
): (boolean, string?)
    local o = opts or {}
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

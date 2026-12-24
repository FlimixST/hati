--!strict

local native, req = ...
local color = req("@hati/ui/color")

export type Box = {
    x: number,
    y: number,
    w: number,
    h: number,
    rx: number,
    ry: number,
}

export type RippleEntry = {
    x: number,
    y: number,
    progress: number,
    alpha: number,
    holding: boolean,
}

local STYLE_KEYS: { [string]: boolean } = {
    direction = true,
    justify = true,
    align = true,
    align_self = true,
    align_content = true,
    wrap = true,
    position = true,
    display = true,
    overflow = true,
    flex = true,
    flex_grow = true,
    flex_shrink = true,
    flex_basis = true,
    aspect_ratio = true,
    width = true,
    height = true,
    min_width = true,
    min_height = true,
    max_width = true,
    max_height = true,
    padding = true,
    padding_x = true,
    padding_y = true,
    padding_top = true,
    padding_right = true,
    padding_bottom = true,
    padding_left = true,
    margin = true,
    margin_x = true,
    margin_y = true,
    margin_top = true,
    margin_right = true,
    margin_bottom = true,
    margin_left = true,
    gap = true,
    row_gap = true,
    column_gap = true,
    top = true,
    right = true,
    bottom = true,
    left = true,
}

local tree = {}

local measure_cache: { [string]: { number } } = {}
local measure_cache_count = 0
local MEASURE_CACHE_MAX = 512

local function measure_cached(text: string, font_size: number, font: string?): (number, number)
    local key = (font or "") .. ":" .. tostring(font_size) .. ":" .. text
    local cached = measure_cache[key]
    if cached ~= nil then
        return cached[1], cached[2]
    end
    local w, h = native.ui_measure_text(text, font_size, font)
    local mw = w or 0
    local mh = h or font_size
    if measure_cache_count >= MEASURE_CACHE_MAX then
        table.clear(measure_cache)
        measure_cache_count = 0
    end
    measure_cache[key] = { mw, mh }
    measure_cache_count += 1
    return mw, mh
end

local function extract_style(props: any): { [string]: any }
    local style: { [string]: any } = {}
    if type(props) ~= "table" then
        return style
    end
    if type(props.style) == "table" then
        for k, v in pairs(props.style) do
            style[k] = v
        end
    end
    for k, v in pairs(props) do
        if STYLE_KEYS[k] then
            style[k] = v
        end
    end
    return style
end

local function normalize_children(children: any): { any }
    if children == nil then
        return {}
    end
    if type(children) == "table" and children.kind ~= nil then
        return { children }
    end
    local out = {}
    if type(children) == "table" then
        for i = 1, #children do
            local child = children[i]
            if type(child) == "table" then
                out[#out + 1] = child
            end
        end
    end
    return out
end

function tree.box(props: any?, children: any?): any
    local p = props or {}
    local style = extract_style(p)
    local is_interactive = p.interactive == true
        or p.focusable == true
        or p.on_click ~= nil
        or p.on_right_click ~= nil
        or p.on_middle_click ~= nil
        or p.on_press ~= nil
        or p.on_release ~= nil
        or p.on_hover ~= nil
        or p.on_drag ~= nil
        or p.on_scroll ~= nil
        or p.on_key ~= nil
    local default_cursor = if p.cursor ~= nil
        then p.cursor
        elseif p.on_click ~= nil then "pointer"
        else nil
    return {
        kind = "box",
        key = p.key,
        style = style,
        opacity = p.opacity,
        bg = p.bg,
        radius = p.radius,
        radii = p.radii,
        border_width = p.border_width,
        border_color = p.border_color,
        shadow = p.shadow,
        clip = p.clip or style.overflow == "hidden" or style.overflow == "scroll",
        ripple_color = p.ripple_color,
        cursor = default_cursor,
        focusable = p.focusable == true,
        focus_ring = p.focus_ring,
        interactive = is_interactive,
        on_click = p.on_click,
        on_right_click = p.on_right_click,
        on_middle_click = p.on_middle_click,
        on_press = p.on_press,
        on_release = p.on_release,
        on_hover = p.on_hover,
        on_drag = p.on_drag,
        on_scroll = p.on_scroll,
        on_key = p.on_key,
        children = normalize_children(children or p.children),
    }
end

function tree.row(props: any?, children: any?): any
    local node = tree.box(props, children)
    node.style.direction = "row"
    return node
end

function tree.column(props: any?, children: any?): any
    local node = tree.box(props, children)
    node.style.direction = "column"
    return node
end

function tree.stack(props: any?, children: any?): any
    local node = tree.box(props, children)
    node.style.position = node.style.position or "relative"
    return node
end

function tree.text(value: any, props: any?): any
    local p = props or {}
    return {
        kind = "text",
        key = p.key,
        text = tostring(value),
        font_size = p.size or 14,
        line_height = p.line_height,
        color = p.color or "#ffffff",
        font = p.font,
        text_align = p.text_align or "left",
        opacity = p.opacity,
        style = extract_style(p),
        children = {},
    }
end

function tree.icon(src: string, props: any?): any
    local p = props or {}
    local size = p.size or 20
    local style = extract_style(p)
    if style.width == nil then style.width = size end
    if style.height == nil then style.height = size end
    return {
        kind = "icon",
        key = p.key,
        src = src,
        tint = p.tint or "#ffffff",
        radius = p.radius,
        radii = p.radii,
        opacity = p.opacity,
        style = style,
        children = {},
    }
end

function tree.image(src: string, props: any?, fallback: any?): any
    local p = props or {}
    return {
        kind = "image",
        key = p.key,
        src = src,
        tint = p.tint or "#ffffff",
        radius = p.radius,
        radii = p.radii,
        fit = p.fit,
        opacity = p.opacity,
        style = extract_style(p),
        children = normalize_children(fallback),
    }
end

function tree.window_preview(target: any, props: any?, fallback: any?): any
    local p = props or {}
    return {
        kind = "window_preview",
        key = p.key,
        target = target,
        tint = p.tint or "#ffffff",
        radius = p.radius,
        radii = p.radii,
        fit = p.fit or "cover",
        opacity = p.opacity,
        style = extract_style(p),
        children = normalize_children(fallback),
    }
end

function tree.spacer(size: number?): any
    if size ~= nil then
        return tree.box({ width = size, height = size })
    end
    return tree.box({ flex_grow = 1 })
end

function tree.canvas(props: any?, draw_fn: (any, Box) -> ()): any
    local node = tree.box(props, nil)
    node.kind = "canvas"
    node.draw = draw_fn
    return node
end

function tree.viewport(scene: any, props: any?, fallback: any?): any
    local p = props or {}
    local node = tree.box(p, fallback)
    node.kind = "viewport"
    node.scene = scene
    node.tint = p.tint or "#ffffff"
    return node
end

function tree.point_in_box(x: number, y: number, box: Box): boolean
    return x >= box.x and x <= box.x + box.w and y >= box.y and y <= box.y + box.h
end

function tree.hit_test(node: any, x: number, y: number, predicate: ((any) -> boolean)?): any
    if not node then return nil end
    if node.style and node.style.display == "none" then return nil end
    local box: Box? = node._box
    if not box then return nil end
    local inside = tree.point_in_box(x, y, box)
    if node.clip and not inside then return nil end
    if node.children then
        for i = #node.children, 1, -1 do
            local hit = tree.hit_test(node.children[i], x, y, predicate)
            if hit then return hit end
        end
    end
    if inside and node.interactive then
        if predicate == nil or predicate(node) then return node end
    end
    return nil
end

function tree.collect_hovered_keys(node: any, x: number, y: number, out: { [string]: boolean }): boolean
    if not node then return false end
    if node.style and node.style.display == "none" then return false end
    local box: Box? = node._box
    if not box then return false end
    local inside = tree.point_in_box(x, y, box)
    if node.clip and not inside then return false end
    local child_hit = false
    if node.children then
        for i = #node.children, 1, -1 do
            if tree.collect_hovered_keys(node.children[i], x, y, out) then
                child_hit = true
                break
            end
        end
    end
    if inside or child_hit then
        if node.key then out[node.key] = true end
        return true
    end
    return false
end

function tree.find_by_key(node: any, key: string): any
    if not node then return nil end
    if node.key == key then return node end
    if node.children then
        for i = 1, #node.children do
            local found = tree.find_by_key(node.children[i], key)
            if found then return found end
        end
    end
    return nil
end

function tree.assign_keys(node: any, path: string?)
    if not node then return end
    local cur = if node.key ~= nil then tostring(node.key) else (path or "0")
    if node.interactive and node.key == nil then
        node.key = "__auto:" .. cur
    end
    local children = node.children
    if children then
        for i = 1, #children do
            tree.assign_keys(children[i], cur .. "." .. tostring(i))
        end
    end
end

function tree.collect_focusables(node: any, out: { string })
    if not node or (node.style and node.style.display == "none") then return end
    if node.focusable and node.key then out[#out + 1] = node.key end
    if node.children then
        for i = 1, #node.children do
            tree.collect_focusables(node.children[i], out)
        end
    end
end

local function is_raster_path(src: string): boolean
    if src:byte(1) == 60 then
        return false
    end
    if src:sub(1, 9) == "pixmap://" then
        return true
    end
    local ext = src:lower():match("(%.%a+)$")
    return ext == ".png"
        or ext == ".jpg"
        or ext == ".jpeg"
        or ext == ".webp"
        or ext == ".bmp"
        or ext == ".tga"
end

local function paint_node(
    win: any,
    ctx: any,
    node: any,
    cx0: number?,
    cy0: number?,
    cx1: number?,
    cy1: number?
)
    local box: Box? = node._box
    if not box or box.w <= 0 or box.h <= 0 then return end
    if node.style and node.style.display == "none" then return end

    local pushed_opacity = false
    if node.opacity ~= nil then
        local op = math.clamp(node.opacity, 0, 1)
        if op * ctx:get_opacity() <= 0.001 then
            return
        end
        ctx:push_opacity(op)
        pushed_opacity = true
    end

    local bx0 = box.x
    local by0 = box.y
    local bx1 = bx0 + box.w
    local by1 = by0 + box.h
    local visible = true
    if cx0 ~= nil and cy0 ~= nil and cx1 ~= nil and cy1 ~= nil then
        if bx1 <= cx0 or bx0 >= cx1 or by1 <= cy0 or by0 >= cy1 then
            visible = false
        end
    end

    local radius = node.radii or node.radius or 0
    local ripple: RippleEntry? = if node.key and node.ripple_color then win._ripples[node.key] else nil
    local need_clip = node.clip or ripple ~= nil

    if not visible and need_clip then
        if pushed_opacity then
            ctx:pop_opacity()
        end
        return
    end

    if visible then
        if node.shadow then
            local sh = if type(node.shadow) == "table" then node.shadow else {}
            local ox = sh.offset_x or 0
            local oy = sh.offset_y or 2
            ctx:shadow(bx0 + ox, by0 + oy, box.w, box.h, {
                radii = sh.radii or sh.radius or radius,
                blur = sh.blur or 12,
                spread = sh.spread or 0,
                color = sh.color or { 0, 0, 0, 72 },
            })
        end

        if node.bg ~= nil or (node.border_width ~= nil and node.border_width > 0) then
            ctx:rect(bx0, by0, box.w, box.h, node.bg or { 0, 0, 0, 0 }, {
                radii = radius,
                border_width = node.border_width or 0,
                border_color = node.border_color,
            })
        end
    end

    local next_cx0 = cx0
    local next_cy0 = cy0
    local next_cx1 = cx1
    local next_cy1 = cy1
    if need_clip then
        ctx:push_clip(bx0, by0, box.w, box.h, radius)
        if cx0 ~= nil and cy0 ~= nil and cx1 ~= nil and cy1 ~= nil then
            next_cx0 = math.max(cx0, bx0)
            next_cy0 = math.max(cy0, by0)
            next_cx1 = math.min(cx1, bx1)
            next_cy1 = math.min(cy1, by1)
        else
            next_cx0 = bx0
            next_cy0 = by0
            next_cx1 = bx1
            next_cy1 = by1
        end
    end

    if visible and ripple and ripple.alpha > 0.002 then
        local max_r = math.sqrt(box.w * box.w + box.h * box.h)
        local r = max_r * ripple.progress
        local rc = color.with_alpha(node.ripple_color, ripple.alpha)
        ctx:rect(bx0 + ripple.x - r, by0 + ripple.y - r, r * 2, r * 2, rc, { radius = r })
    end

    local skip_children = false
    if visible then
        if node.kind == "canvas" and node.draw then
            node.draw(ctx, box)
        elseif node.kind == "text" then
            local font_size = node.font_size or 14
            local measured_w, measured_h = measure_cached(node.text, font_size, node.font)
            local y_offset = math.max(0, (box.h - measured_h) * 0.5)
            local x_offset = 0
            if node.text_align == "center" then
                x_offset = math.max(0, (box.w - measured_w) * 0.5)
            elseif node.text_align == "right" then
                x_offset = math.max(0, box.w - measured_w)
            end
            ctx:text(bx0 + x_offset, by0 + y_offset, node.text, font_size, node.color, node.font)
        elseif node.kind == "icon" and node.src then
            if is_raster_path(node.src) then
                local _, loading = ctx:image(bx0, by0, box.w, box.h, node.src, {
                    radii = radius,
                    tint = node.tint,
                    fit = "contain",
                })
                if loading then
                    win._waiting_images = true
                end
            else
                pcall(ctx.svg, ctx, bx0, by0, box.w, box.h, node.src, node.tint, radius)
            end
        elseif node.kind == "image" and node.src then
            local ready, loading = ctx:image(bx0, by0, box.w, box.h, node.src, {
                radii = radius,
                tint = node.tint,
                fit = node.fit,
            })
            if loading then
                win._waiting_images = true
            end
            skip_children = ready
        elseif node.kind == "window_preview" and node.target then
            skip_children = ctx:window_preview(bx0, by0, box.w, box.h, node.target, {
                radii = radius,
                tint = node.tint,
                fit = node.fit,
            })
        elseif node.kind == "viewport" and node.scene then
            skip_children = ctx:viewport(bx0, by0, box.w, box.h, node.scene, {
                radii = radius,
                tint = node.tint,
            })
        end
    end

    local clip_non_empty = next_cx0 == nil
        or (next_cx1 ~= nil and next_cy0 ~= nil and next_cy1 ~= nil and next_cx1 > next_cx0 and next_cy1 > next_cy0)
    if node.children and not skip_children and clip_non_empty then
        for i = 1, #node.children do
            paint_node(win, ctx, node.children[i], next_cx0, next_cy0, next_cx1, next_cy1)
        end
    end

    if need_clip then
        ctx:pop_clip()
    end

    if visible and win._focus_visible and node.key and win._focused_key == node.key and node.focus_ring then
        local fr = node.focus_ring
        local off = fr.offset or 2
        local w = fr.width or 2
        local r = if type(radius) == "number" then radius + off else radius
        ctx:rect(bx0 - off, by0 - off, box.w + off * 2, box.h + off * 2, { 0, 0, 0, 0 }, {
            radius = r,
            border_width = w,
            border_color = fr.color or "#d0bcff",
        })
    end

    if pushed_opacity then
        ctx:pop_opacity()
    end
end

function tree.paint(win: any, ctx: any, node: any)
    paint_node(win, ctx, node, nil, nil, nil, nil)
end

return tree

--!strict

local _, req = ...
local ui = require("@hati/ui")
local time = req("@hati/time")

local text_input = {}

export type InputState = {
    pos: number,
    anchor: number,
    scroll_x: number,
    mounted: boolean,
    last_click_ms: number,
    last_click_x: number,
    click_count: number,
    drag_mode: string,
    word_start: number,
    word_end: number,
}

export type InputProps = {
    key: string,
    value: string,
    placeholder: string?,
    font_size: number?,
    line_height: number?,
    font: string?,
    color: (string | ui.Color)?,
    placeholder_color: (string | ui.Color)?,
    caret_color: (string | ui.Color)?,
    selection_color: (string | ui.Color)?,
    disabled: boolean?,
    auto_focus: boolean?,
    on_change: ((string) -> ())?,
    on_submit: ((string) -> ())?,
    on_escape: (() -> ())?,
    on_key: ((name: string, text: string, mods: ui.Modifiers) -> boolean?)?,
}

local function is_word_byte(b: number?): boolean
    if b == nil then
        return false
    end
    return (b >= 48 and b <= 57)
        or (b >= 65 and b <= 90)
        or (b >= 97 and b <= 122)
        or b == 95
        or b >= 0x80
end

function text_input.prev_char(s: string, pos: number): number
    if pos <= 0 then
        return 0
    end
    local i = pos - 1
    while i > 0 do
        local b = string.byte(s, i + 1)
        if b == nil or b < 0x80 or b >= 0xC0 then
            break
        end
        i -= 1
    end
    return i
end

function text_input.next_char(s: string, pos: number): number
    local len = #s
    if pos >= len then
        return len
    end
    local i = pos + 1
    while i < len do
        local b = string.byte(s, i + 1)
        if b == nil or b < 0x80 or b >= 0xC0 then
            break
        end
        i += 1
    end
    return i
end

function text_input.prev_word(s: string, pos: number): number
    local i = text_input.prev_char(s, pos)
    while i > 0 and not is_word_byte(string.byte(s, i + 1)) do
        i = text_input.prev_char(s, i)
    end
    while i > 0 and is_word_byte(string.byte(s, i)) do
        i = text_input.prev_char(s, i)
    end
    return i
end

function text_input.next_word(s: string, pos: number): number
    local len = #s
    local i = pos
    while i < len and not is_word_byte(string.byte(s, i + 1)) do
        i = text_input.next_char(s, i)
    end
    while i < len and is_word_byte(string.byte(s, i + 1)) do
        i = text_input.next_char(s, i)
    end
    return i
end

local function word_bounds(s: string, pos: number): (number, number)
    local len = #s
    if len == 0 then
        return 0, 0
    end
    local p = math.clamp(pos, 0, len)
    if p == len and p > 0 then
        p = text_input.prev_char(s, p)
    end
    local is_w = is_word_byte(string.byte(s, p + 1))
    local start_p = p
    while start_p > 0 do
        local prev = text_input.prev_char(s, start_p)
        if is_word_byte(string.byte(s, prev + 1)) ~= is_w then
            break
        end
        start_p = prev
    end
    local end_p = text_input.next_char(s, p)
    while end_p < len do
        if is_word_byte(string.byte(s, end_p + 1)) ~= is_w then
            break
        end
        end_p = text_input.next_char(s, end_p)
    end
    return start_p, end_p
end

local function sel_range(st: InputState): (number, number)
    if st.anchor <= st.pos then
        return st.anchor, st.pos
    end
    return st.pos, st.anchor
end

local function has_selection(st: InputState): boolean
    return st.anchor ~= st.pos
end

local function hit_caret_pos(s: string, local_x: number, font_size: number, font: string?): number
    if #s == 0 or local_x <= 0 then
        return 0
    end
    local prev_i = 0
    local prev_w = 0
    local i = 0
    while i < #s do
        local nxt = text_input.next_char(s, i)
        local w = ui.measure_text(s:sub(1, nxt), font_size, font)
        if local_x < (prev_w + w) * 0.5 then
            return prev_i
        end
        prev_i = nxt
        prev_w = w
        i = nxt
    end
    return #s
end

-- Map Latin and Russian xkb keysym names so Ctrl shortcuts work on both layouts.
local function ctrl_action(name: string): string?
    if name == "a" or name == "A" or name == "Cyrillic_ef" or name == "Cyrillic_EF" then
        return "select_all"
    elseif name == "c" or name == "C" or name == "Cyrillic_es" or name == "Cyrillic_ES" then
        return "copy"
    elseif name == "x" or name == "X" or name == "Cyrillic_che" or name == "Cyrillic_CHE" then
        return "cut"
    elseif name == "v" or name == "V" or name == "Cyrillic_em" or name == "Cyrillic_EM" then
        return "paste"
    elseif name == "u" or name == "U" or name == "Cyrillic_ghe" or name == "Cyrillic_GHE" then
        return "clear"
    end
    return nil
end

function text_input.create(props: InputProps): {
    focused: boolean,
    state: InputState,
    canvas: ui.Node,
    on_press: (x: number, y: number, box: ui.Box, button: string?) -> (),
    on_drag: (x: number, y: number, box: ui.Box) -> (),
    on_key: (name: string, text: string, mods: ui.Modifiers?) -> (),
}
    local key = props.key
    local value = tostring(props.value or "")
    local disabled = props.disabled == true
    local font_size = props.font_size or 16
    local line_h = math.max(props.line_height or 24, font_size + 6)
    local font = props.font

    local st: InputState = ui.local_state(key .. ":ti", {
        pos = #value,
        anchor = #value,
        scroll_x = 0,
        mounted = false,
        last_click_ms = 0,
        last_click_x = 0,
        click_count = 0,
        drag_mode = "char",
        word_start = 0,
        word_end = 0,
    })

    if not st.mounted then
        st.mounted = true
        st.pos = #value
        st.anchor = #value
        if props.auto_focus and not disabled then
            ui.focus(key)
        end
    end

    st.pos = math.clamp(st.pos, 0, #value)
    st.anchor = math.clamp(st.anchor, 0, #value)

    local inter = ui.interaction(key)
    local focused = inter.focused and not disabled
    local caret_on = if focused then ui.caret_visible(key) else false

    local display = if #value > 0 then value else (props.placeholder or "")
    local text_c = if #value > 0
        then (props.color or { 255, 255, 255, 255 })
        else (props.placeholder_color or { 180, 180, 180, 255 })
    local caret_c = props.caret_color or { 208, 188, 255, 255 }
    local sel_c = props.selection_color or ui.with_alpha(caret_c, 0.28)

    local init_box: { box: ui.Box? } = { box = nil }
    local canvas_ref = ui.local_state(key .. ":cbox", init_box)

    local canvas = ui.canvas({
        flex_grow = 1,
        height = line_h,
        clip = true,
    }, function(draw: ui.DrawCtx, box: ui.Box)
        canvas_ref.box = box
        local caret_x = if #value > 0 and st.pos > 0
            then (ui.measure_text(value:sub(1, st.pos), font_size, font))
            else 0

        local max_visible = math.max(1, box.w - 4)
        if caret_x - st.scroll_x > max_visible then
            st.scroll_x = caret_x - max_visible
        elseif caret_x - st.scroll_x < 0 then
            st.scroll_x = math.max(0, caret_x - 8)
        end
        if #value == 0 then
            st.scroll_x = 0
        end

        local draw_x = box.x - st.scroll_x

        if focused and has_selection(st) then
            local s0, s1 = sel_range(st)
            local x0 = if s0 > 0 then (ui.measure_text(value:sub(1, s0), font_size, font)) else 0
            local x1 = if s1 > 0 then (ui.measure_text(value:sub(1, s1), font_size, font)) else 0
            if x1 > x0 then
                draw:rect(draw_x + x0, box.y + 2, x1 - x0, box.h - 4, sel_c, { radius = 3 })
            end
        end

        if #display > 0 then
            local _, mh = ui.measure_text(display, font_size, font)
            local ty = box.y + math.max(0, (box.h - mh) * 0.5)
            local tx = if #value == 0 then box.x + (if focused then 4 else 0) else draw_x
            draw:text(tx, ty, display, font_size, text_c, font)
        end

        if caret_on then
            draw:rect(draw_x + caret_x, box.y + 3, 2, box.h - 6, caret_c, { radius = 1 })
        end
    end)

    local function set_pos(next_pos: number, keep_anchor: boolean)
        st.pos = math.clamp(next_pos, 0, #value)
        if not keep_anchor then
            st.anchor = st.pos
        end
        ui.caret_reset()
    end

    local function replace_range(s0: number, s1: number, insert: string)
        if not props.on_change then
            return
        end
        local next_val = value:sub(1, s0) .. insert .. value:sub(s1 + 1)
        st.pos = s0 + #insert
        st.anchor = st.pos
        ui.caret_reset()
        props.on_change(next_val)
    end

    local function on_press(x: number, _y: number, _box: ui.Box, button: string?)
        if button ~= nil and button ~= "left" then
            return
        end
        local now_ms = time.now()
        if (now_ms - st.last_click_ms) <= 400 and math.abs(x - st.last_click_x) <= 6 then
            st.click_count = (st.click_count % 3) + 1
        else
            st.click_count = 1
        end
        st.last_click_ms = now_ms
        st.last_click_x = x

        local cbox = canvas_ref.box
        local click_pos = if cbox and #value > 0
            then hit_caret_pos(value, x - cbox.x + st.scroll_x, font_size, font)
            else #value

        if st.click_count == 2 then
            local ws, we = word_bounds(value, click_pos)
            st.anchor = ws
            st.pos = we
            st.word_start = ws
            st.word_end = we
            st.drag_mode = "word"
            ui.caret_reset()
        elseif st.click_count == 3 then
            st.anchor = 0
            st.pos = #value
            st.drag_mode = "all"
            ui.caret_reset()
        else
            st.drag_mode = "char"
            set_pos(click_pos, false)
        end
    end

    local function on_drag(x: number, _y: number, _box: ui.Box)
        if disabled or #value == 0 or st.drag_mode == "all" then
            return
        end
        local cbox = canvas_ref.box
        if not cbox then
            return
        end
        if x < cbox.x + 8 then
            st.scroll_x = math.max(0, st.scroll_x - 14)
        elseif x > cbox.x + cbox.w - 8 then
            st.scroll_x += 14
        end
        local drag_pos = hit_caret_pos(value, x - cbox.x + st.scroll_x, font_size, font)
        if st.drag_mode == "word" then
            local ws, we = word_bounds(value, drag_pos)
            if drag_pos < st.word_start then
                st.anchor = st.word_end
                st.pos = ws
            else
                st.anchor = st.word_start
                st.pos = we
            end
        else
            st.pos = math.clamp(drag_pos, 0, #value)
        end
        ui.caret_reset()
    end

    local function on_key(name: string, text: string, mods: ui.Modifiers?)
        if disabled then
            return
        end
        local m = mods or { ctrl = false, shift = false, alt = false, super = false }
        if props.on_key then
            local handled = props.on_key(name, text, m)
            if handled == true then
                return
            end
        end

        local ctrl = m.ctrl == true
        local shift = m.shift == true
        local alt = m.alt == true
        local super = m.super == true
        local pos = math.clamp(st.pos, 0, #value)
        st.pos = pos
        st.anchor = math.clamp(st.anchor, 0, #value)

        if ctrl then
            local act = ctrl_action(name)
            if act == "select_all" then
                st.anchor = 0
                st.pos = #value
                ui.caret_reset()
                return
            elseif act == "copy" then
                local s0, s1 = sel_range(st)
                local clip = if s1 > s0 then value:sub(s0 + 1, s1) else value
                ui.clipboard_set(clip)
                return
            elseif act == "cut" then
                local s0, s1 = sel_range(st)
                if s1 > s0 then
                    ui.clipboard_set(value:sub(s0 + 1, s1))
                    replace_range(s0, s1, "")
                elseif #value > 0 then
                    ui.clipboard_set(value)
                    replace_range(0, #value, "")
                end
                return
            elseif act == "paste" then
                local pasted = ui.clipboard_get()
                if pasted and #pasted > 0 then
                    local clean = pasted:gsub("[\r\n]+", " ")
                    local s0, s1 = sel_range(st)
                    replace_range(s0, s1, clean)
                end
                return
            elseif act == "clear" then
                replace_range(0, #value, "")
                return
            end
        end

        if name == "Left" then
            if not shift and has_selection(st) then
                local s0 = sel_range(st)
                set_pos(s0, false)
            else
                local target = if ctrl then text_input.prev_word(value, pos) else text_input.prev_char(value, pos)
                set_pos(target, shift)
            end
        elseif name == "Right" then
            if not shift and has_selection(st) then
                local _, s1 = sel_range(st)
                set_pos(s1, false)
            else
                local target = if ctrl then text_input.next_word(value, pos) else text_input.next_char(value, pos)
                set_pos(target, shift)
            end
        elseif name == "Home" then
            set_pos(0, shift)
        elseif name == "End" then
            set_pos(#value, shift)
        elseif name == "BackSpace" then
            if has_selection(st) then
                local s0, s1 = sel_range(st)
                replace_range(s0, s1, "")
            elseif pos > 0 then
                local target = if ctrl then text_input.prev_word(value, pos) else text_input.prev_char(value, pos)
                replace_range(target, pos, "")
            end
        elseif name == "Delete" then
            if has_selection(st) then
                local s0, s1 = sel_range(st)
                replace_range(s0, s1, "")
            elseif pos < #value then
                local target = if ctrl then text_input.next_word(value, pos) else text_input.next_char(value, pos)
                replace_range(pos, target, "")
            end
        elseif name == "Escape" then
            if props.on_escape then
                props.on_escape()
            elseif #value > 0 and props.on_change then
                replace_range(0, #value, "")
            else
                ui.focus(nil)
            end
        elseif name == "Return" or name == "KP_Enter" then
            if props.on_submit then
                props.on_submit(value)
            end
        elseif text and #text > 0 and not ctrl and not alt and not super then
            local b = string.byte(text, 1)
            if b ~= nil and b >= 32 and b ~= 127 then
                local s0, s1 = sel_range(st)
                replace_range(s0, s1, text)
            end
        end
    end

    return {
        focused = focused,
        state = st,
        canvas = canvas,
        on_press = on_press,
        on_drag = on_drag,
        on_key = on_key,
    }
end

return text_input

--!strict

local native, req = ...
local state = req("@hati/state")
local time = req("@hati/time")
local color = req("@hati/ui/color")
local spring = req("@hati/ui/spring")
local draw = req("@hati/ui/draw")
local tree = req("@hati/ui/tree")

export type Modifiers = {
    shift: boolean,
    ctrl: boolean,
    alt: boolean,
    super: boolean,
}

local window_mod = {}

local active_window: any = nil
local auto_id_counter = 0
local waiting_image_windows: { [any]: boolean } = {}
local live_windows: { [any]: boolean } = {}

local function schedule_other_windows(except_win: any?)
    for w in pairs(live_windows) do
        if w ~= except_win and w._handle and w._render then
            w:schedule_redraw()
        end
    end
end

if native.ui_on_images_ready then
    native.ui_on_images_ready(function()
        local to_redraw: { any } = {}
        for win in pairs(waiting_image_windows) do
            to_redraw[#to_redraw + 1] = win
        end
        table.clear(waiting_image_windows)
        for _, win in ipairs(to_redraw) do
            win._waiting_images = false
            if win._handle then
                win:schedule_redraw()
            end
        end
    end)
end

function window_mod.active(): any
    return active_window
end

function window_mod.next_key(prefix: string?): string
    auto_id_counter += 1
    return (prefix or "k") .. "_" .. tostring(auto_id_counter)
end

local Window = {}
Window.__index = Window

local function has_active_ripples(win: any): boolean
    for _, r in pairs(win._ripples) do
        if r.alpha > 0.002 or r.holding then return true end
    end
    return false
end

local function stop_caret_timer(self: any)
    if self._caret_timer ~= nil then
        time.cancel(self._caret_timer)
        self._caret_timer = nil
    end
end

local function sync_caret_timer(self: any)
    if self._needs_caret and self._focused_key ~= nil and self._handle ~= nil then
        if self._caret_timer == nil then
            local id = time.every(530, function()
                if not self._handle or not self._needs_caret or self._focused_key == nil then
                    stop_caret_timer(self)
                    return
                end
                if (time.now() - (self._caret_reset_ms or 0)) < 500 then
                    if not self._caret_visible then
                        self._caret_visible = true
                        self:schedule_redraw()
                    end
                    return
                end
                self._caret_visible = not self._caret_visible
                self:schedule_redraw()
            end)
            self._caret_timer = id
        end
    else
        stop_caret_timer(self)
    end
end

local function sync_frame_hook(self: any)
    local need_frame = self._needs_redraw
        or self._has_active_springs
        or self._needs_clock
        or has_active_ripples(self)
        or self._user_frame ~= nil
    if need_frame and not self._frame_hooked then
        self._frame_hooked = true
        self._last_frame_s = nil
        native.window_on(self._handle, "frame", function(seconds: number)
            local dt = if self._last_frame_s
                then math.clamp(seconds - self._last_frame_s, 0.001, 0.05)
                else (1 / 60)
            self._last_frame_s = seconds
            self._clock_s += dt

            local still_active = false
            for _, entry in pairs(self._springs) do
                if entry.active then
                    local next_v, next_vel = spring.step(
                        entry.value, entry.velocity, entry.target,
                        entry.damping, entry.stiffness, dt
                    )
                    if math.abs(next_v - entry.target) < 0.001 and math.abs(next_vel) < 0.001 then
                        entry.value = entry.target
                        entry.velocity = 0
                        entry.active = false
                    else
                        entry.value = next_v
                        entry.velocity = next_vel
                        still_active = true
                    end
                end
            end

            for k, r in pairs(self._ripples) do
                r.progress = math.min(1.0, r.progress + dt * 3.8)
                if not r.holding then
                    r.alpha = math.max(0, r.alpha - dt * 0.55)
                    if r.alpha <= 0.002 then self._ripples[k] = nil end
                end
            end

            self._has_active_springs = still_active
            if self._user_frame then self._user_frame(seconds, dt) end
            if self._render then
                self._needs_redraw = false
                self:redraw()
            end
            if not self._needs_redraw
                and not self._has_active_springs
                and not self._needs_clock
                and not has_active_ripples(self)
                and self._user_frame == nil
            then
                self._frame_hooked = false
                self._last_frame_s = nil
                native.window_on(self._handle, "frame", nil)
            end
        end)
    elseif not need_frame and self._frame_hooked then
        self._frame_hooked = false
        self._last_frame_s = nil
        native.window_on(self._handle, "frame", nil)
    end
end

function Window:schedule_redraw()
    if not self._handle then return self end
    self._needs_redraw = true
    sync_frame_hook(self)
    return self
end

function Window:redraw()
    if not self._handle then return self end
    self._needs_redraw = false
    if self._render then
        if self._dispose_track then
            self._dispose_track()
            self._dispose_track = nil
        end

        for _, entry in pairs(self._springs) do entry.seen = false end
        table.clear(self._locals_seen)
        self._has_active_springs = false
        self._needs_clock = false
        self._needs_caret = false
        self._overlays = {}

        local prev_win = active_window
        local prev_counter = auto_id_counter
        active_window = self
        auto_id_counter = 0

        local ok_track, root_node, dispose = pcall(state.track, function()
            return self._render(self)
        end, function()
            self:schedule_redraw()
        end)

        active_window = prev_win
        auto_id_counter = prev_counter
        if not ok_track then
            error(root_node, 0)
        end
        self._dispose_track = dispose

        for k, entry in pairs(self._springs) do
            if not entry.seen then self._springs[k] = nil end
        end
        for k in pairs(self._locals) do
            if not self._locals_seen[k] then self._locals[k] = nil end
        end

        if root_node and #self._overlays > 0 then
            local layers = { root_node }
            for i = 1, #self._overlays do
                local ov = self._overlays[i]
                ov.style = ov.style or {}
                ov.style.position = "absolute"
                ov.style.top = ov.style.top or 0
                ov.style.left = ov.style.left or 0
                ov.style.width = ov.style.width or "100%"
                ov.style.height = ov.style.height or "100%"
                layers[#layers + 1] = ov
            end
            root_node = tree.stack({ width = "100%", height = "100%" }, layers)
        end

        self._tree = root_node
        if root_node then
            tree.assign_keys(root_node)
            local ok, err = native.yoga_layout(root_node, self.width, self.height)
            if not ok then error(err, 2) end
        end

        local ok_clear, clear_info = native.window_clear(self._handle)
        if not ok_clear then error(clear_info, 2) end
        if clear_info == true then
            schedule_other_windows(self)
        end
        local bg = color.parse(self._options.background, { 0, 0, 0, 0 })
        if bg[4] > 0 then
            self._draw_ctx:rect(0, 0, self.width, self.height, bg)
        end
        self._waiting_images = false
        if root_node then
            tree.paint(self, self._draw_ctx, root_node)
        end
        if self._waiting_images then
            waiting_image_windows[self] = true
        else
            waiting_image_windows[self] = nil
        end
        sync_caret_timer(self)
        sync_frame_hook(self)
    end

    local ok, paint_info = native.window_paint(self._handle)
    if not ok then error(paint_info, 2) end
    if paint_info == true then
        schedule_other_windows(nil)
    end
    return self
end

local attach_input_handlers: (win: any) -> ()

function Window:mount(render_fn: (any) -> any)
    self._render = render_fn
    attach_input_handlers(self)
    self:redraw()
    return self
end

function Window:on(event: string, callback: any)
    if event == "frame" then
        self._user_frame = callback
        sync_frame_hook(self)
        return self
    end
    if event == "key" then
        self._user_key = callback
        return self
    end
    if event == "resize" then
        self._user_resize = callback
        return self
    end
    if event == "leave" then
        self._user_leave = callback
        return self
    end
    if event == "move" then
        self._user_move = callback
        return self
    end
    if event == "scale" then
        self._user_scale = callback
        return self
    end
    local ok, err = native.window_on(self._handle, event, callback)
    if not ok then error(err, 2) end
    return self
end

function Window:margin(top: number, right: number, bottom: number, left: number)
    local ok, err = native.margin(self._handle, top, right, bottom, left)
    if not ok then error(err, 2) end
    return self
end

function Window:configure(opts: { [string]: any })
    if opts.width then self.width = opts.width end
    if opts.height then self.height = opts.height end
    local ok, err = native.window_configure(self._handle, opts)
    if not ok then error(err, 2) end
    if opts.scene ~= nil then
        self:scene(opts.scene)
    end
    return self
end

function Window:scene(s: any?)
    local sid: any = if type(s) == "table" and s._id ~= nil then s._id else nil
    local ok, err = native.window_scene(self._handle, sid)
    if not ok then error(err, 2) end
    return self
end

function Window:start_move()
    if self._handle and native.window_start_move then
        native.window_start_move(self._handle)
    end
    return self
end

function Window:show(x: number, y: number, w: number, h: number)
    local ok, err = native.popup_show(self._handle, x, y, w, h)
    if not ok then error(err, 2) end
    return self
end

function Window:hide()
    local ok, err = native.popup_hide(self._handle)
    if not ok then error(err, 2) end
    return self
end

function Window:delete()
    if not self._handle then return end
    live_windows[self] = nil
    waiting_image_windows[self] = nil
    stop_caret_timer(self)
    if self._dispose_track then
        self._dispose_track()
        self._dispose_track = nil
    end
    local ok, err = native.window_remove(self._handle)
    if not ok then error(err, 2) end
    self._handle = nil
end

function window_mod.create(options: any?, render_fn: ((any) -> any)?): any
    local opts = options or {}
    local handle, scale_or_err = native.window(opts)
    if not handle then error(scale_or_err, 2) end
    local win = setmetatable({
        _options = opts,
        _handle = handle,
        _scale = scale_or_err,
        _draw_ctx = draw.create(handle),
        _render = render_fn,
        _tree = nil,
        _dispose_track = nil,
        _springs = {},
        _ripples = {},
        _locals = {},
        _locals_seen = {},
        _overlays = {},
        _input_hooked = false,
        _has_active_springs = false,
        _needs_clock = false,
        _needs_caret = false,
        _caret_visible = true,
        _caret_reset_ms = 0,
        _caret_timer = nil,
        _needs_redraw = false,
        _clock_s = 0,
        _frame_hooked = false,
        _last_frame_s = nil,
        _hovered_key = nil,
        _hovered_keys = {},
        _pressed_key = nil,
        _pressed_button = nil,
        _focused_key = nil,
        _focus_visible = false,
        _dragging = false,
        _last_cursor = "default",
        _user_frame = nil,
        _user_key = nil,
        _user_resize = nil,
        _user_leave = nil,
        _user_scale = nil,
        width = opts.width or 1920,
        height = opts.height or 64,
    }, Window)

    native.window_on(handle, "resize", function(w: number, h: number)
        win.width = w
        win.height = h
        if win._user_resize then win._user_resize(w, h) end
        if win._render then win:schedule_redraw() end
    end)

    native.window_on(handle, "scale", function(next_scale: number)
        win._scale = next_scale
        if win._user_scale then win._user_scale(next_scale) end
        if win._render then win:schedule_redraw() end
    end)

    if opts.scene ~= nil then
        win:scene(opts.scene)
    end
    if opts.on_frame ~= nil then
        win:on("frame", opts.on_frame)
    end

    if render_fn ~= nil then
        attach_input_handlers(win)
        win:redraw()
    end

    live_windows[win] = true
    return win
end

local function with_active(win: any, fn: () -> ())
    local prev = active_window
    active_window = win
    local ok, err = pcall(fn)
    active_window = prev
    if not ok then
        error(err, 0)
    end
end

local function keys_equal(a: { [string]: boolean }, b: { [string]: boolean }): boolean
    for k in pairs(a) do
        if not b[k] then return false end
    end
    for k in pairs(b) do
        if not a[k] then return false end
    end
    return true
end

attach_input_handlers = function(win: any)
    if win._input_hooked or not win._handle then return end
    win._input_hooked = true
    local handle = win._handle

    native.window_on(handle, "move", function(x: number, y: number)
        with_active(win, function()
            local hit = tree.hit_test(win._tree, x, y, nil)
            local next_cursor = if hit and hit.cursor then hit.cursor else "default"
            if next_cursor ~= win._last_cursor then
                win._last_cursor = next_cursor
                native.set_cursor(next_cursor)
            end
            local next_keys: { [string]: boolean } = {}
            tree.collect_hovered_keys(win._tree, x, y, next_keys)
            local hovered_path_changed = not keys_equal(win._hovered_keys, next_keys)
            win._hovered_keys = next_keys
            local next_key = if hit then hit.key else nil
            if next_key ~= win._hovered_key then
                local prev_node = if win._hovered_key then tree.find_by_key(win._tree, win._hovered_key) else nil
                win._hovered_key = next_key
                if prev_node and prev_node.on_hover then prev_node.on_hover(false) end
                if hit and hit.on_hover then hit.on_hover(true) end
                win:schedule_redraw()
            elseif hovered_path_changed then
                win:schedule_redraw()
            end
            if win._user_move then win._user_move(x, y) end
        end)
    end)

    native.window_on(handle, "leave", function()
        with_active(win, function()
            if win._last_cursor ~= "default" then
                win._last_cursor = "default"
                native.set_cursor("default")
            end
            local dirty = next(win._hovered_keys) ~= nil
            table.clear(win._hovered_keys)
            if win._hovered_key then
                local prev_node = tree.find_by_key(win._tree, win._hovered_key)
                win._hovered_key = nil
                if prev_node and prev_node.on_hover then prev_node.on_hover(false) end
                dirty = true
            end
            if win._pressed_key then
                local pressed_key = win._pressed_key
                local pressed_btn = win._pressed_button or "left"
                local rip = win._ripples[pressed_key]
                if rip then rip.holding = false end
                win._pressed_key = nil
                win._pressed_button = nil
                win._dragging = false
                local target = tree.find_by_key(win._tree, pressed_key)
                if target and target.on_release then
                    target.on_release(0, 0, target._box, pressed_btn)
                end
                dirty = true
            end
            if dirty then
                win:schedule_redraw()
            end
            if win._user_leave then win._user_leave() end
        end)
    end)

    native.window_on(handle, "press", function(x: number, y: number, button: string?)
        with_active(win, function()
            local btn = button or "left"
            local hit = tree.hit_test(win._tree, x, y, nil)
            win._pressed_key = if hit then hit.key else nil
            win._pressed_button = btn
            win._dragging = false
            if btn == "left" then
                win._focus_visible = false
                if hit and hit.focusable and hit.key then
                    win._focused_key = hit.key
                    win._caret_visible = true
                    win._caret_reset_ms = time.now()
                else
                    win._focused_key = nil
                end
                if hit and hit.key and hit.ripple_color and hit._box then
                    win._ripples[hit.key] = {
                        x = x - hit._box.x,
                        y = y - hit._box.y,
                        progress = 0.1,
                        alpha = 0.14,
                        holding = true,
                    }
                end
            end
            if hit and hit.on_press then hit.on_press(x, y, hit._box, btn) end
            win:schedule_redraw()
        end)
    end)

    native.window_on(handle, "drag", function(x: number, y: number)
        with_active(win, function()
            if not win._pressed_key then return end
            win._dragging = true
            win._caret_visible = true
            win._caret_reset_ms = time.now()
            local target = tree.find_by_key(win._tree, win._pressed_key)
            if target and target.on_drag then
                target.on_drag(x, y, target._box)
                win:schedule_redraw()
            end
        end)
    end)

    native.window_on(handle, "release", function(x: number, y: number, button: string?)
        with_active(win, function()
            local btn = button or win._pressed_button or "left"
            local pressed_key = win._pressed_key
            win._pressed_key = nil
            win._pressed_button = nil
            win._dragging = false
            if pressed_key then
                local rip = win._ripples[pressed_key]
                if rip then rip.holding = false end
                local target = tree.find_by_key(win._tree, pressed_key)
                if target then
                    if target.on_release then target.on_release(x, y, target._box, btn) end
                    if target._box and tree.point_in_box(x, y, target._box) then
                        if btn == "left" and target.on_click then
                            target.on_click(x, y, target._box)
                        elseif btn == "right" and target.on_right_click then
                            target.on_right_click(x, y, target._box)
                        elseif btn == "middle" and target.on_middle_click then
                            target.on_middle_click(x, y, target._box)
                        end
                    end
                end
            end
            win:schedule_redraw()
        end)
    end)

    native.window_on(handle, "scroll", function(dy: number, dx: number?)
        with_active(win, function()
            local px, py = native.pointer()
            if px == nil or py == nil then return end
            local hit = tree.hit_test(win._tree, px, py, function(n) return n.on_scroll ~= nil end)
            if hit and hit.on_scroll then
                hit.on_scroll(dy, dx or 0, hit)
                win:schedule_redraw()
            end
        end)
    end)

    native.window_on(handle, "key", function(name: string, text: string, mods: Modifiers?)
        with_active(win, function()
            local m = mods or { shift = false, ctrl = false, alt = false, super = false }
            local is_tab = name == "Tab" or name == "ISO_Left_Tab"

            if win._focused_key then
                local focused = tree.find_by_key(win._tree, win._focused_key)
                if focused then
                    if focused.on_key then
                        win._caret_visible = true
                        win._caret_reset_ms = time.now()
                        local consumed = focused.on_key(name, text, m)
                        if not is_tab or consumed == true then
                            win:schedule_redraw()
                            return
                        end
                    elseif not is_tab and (name == "Return" or name == "space") and focused.on_click then
                        focused.on_click(0, 0, focused._box)
                        win:schedule_redraw()
                        return
                    end
                end
            end

            if is_tab then
                local list: { string } = {}
                tree.collect_focusables(win._tree, list)
                if #list > 0 then
                    local idx = 0
                    for i, k in ipairs(list) do
                        if k == win._focused_key then idx = i; break end
                    end
                    local reverse = name == "ISO_Left_Tab" or m.shift
                    if idx == 0 then
                        win._focused_key = if reverse then list[#list] else list[1]
                    else
                        local step = if reverse then -1 else 1
                        win._focused_key = list[((idx - 1 + step) % #list) + 1]
                    end
                    win._focus_visible = true
                    win:schedule_redraw()
                    return
                end
            end

            if win._user_key then win._user_key(name, text, m) end
        end)
    end)
end

function window_mod.popup(parent: any, options: any?, render_fn: ((any) -> any)?): any
    assert(type(parent) == "table" and parent._handle ~= nil, "expected a parent window")
    local opts: { [string]: any } = {}
    if type(options) == "table" then
        for k, v in pairs(options) do opts[k] = v end
    end
    opts.popup = true
    opts.parent = parent._handle
    return window_mod.create(opts, render_fn)
end

return window_mod

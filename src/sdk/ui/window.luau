--!strict

local native, req = ...
local state = require("@hati/state")
local time = req("@hati/time")
local color = require("@hati/ui/color")
local spring = require("@hati/ui/spring")
local draw = require("@hati/ui/draw")
local tree = require("@hati/ui/tree")

export type Modifiers = tree.Modifiers

local Window = {}
Window.__index = Window

type Node = tree.Node
export type InputRect = {
    x: number,
    y: number,
    w: number,
    h: number,
}
export type Options = {
    width: number?, height: number?, background: draw.Color?,
    scene: (draw.SceneRef | false)?, popup: boolean?, parent: number?,
    input_region: ({ InputRect } | false)?,
    on_frame: ((number, number) -> ())?,
    on_key: ((string, string, Modifiers) -> boolean?)?,
    on_resize: ((number, number) -> ())?,
    on_scale: ((number) -> ())?,
    on_move: ((number, number) -> ())?,
    on_leave: (() -> ())?,
    on_press: ((number, number, string) -> ())?,
    on_release: ((number, number, string) -> ())?,
    on_drag: ((number, number) -> ())?,
    on_scroll: ((number, number) -> ())?,
    on_close: (() -> ())?,
}
export type WindowCallback =
    (() -> ())
    | ((number) -> ())
    | ((number, number) -> ())
    | ((number, number, string) -> ())
    | ((string, string, Modifiers) -> boolean?)
    | ((string, string, Modifiers) -> ())
type WindowData = {
    width: number, height: number,
    _options: Options, _handle: number?, _scale: number, _draw_ctx: draw.DrawCtx,
    _parent: WindowInstance?, _children: { [WindowInstance]: boolean },
    _render: ((WindowInstance) -> Node?)?, _tree: Node?, _dispose_track: (() -> ())?,
    _springs: { [string]: spring.SpringEntry }, _ripples: { [string]: tree.RippleEntry },
    _locals: { [string]: unknown }, _locals_seen: { [string]: boolean }, _overlays: { Node },
    _input_hooked: boolean, _has_active_springs: boolean, _needs_clock: boolean,
    _needs_caret: boolean, _caret_visible: boolean, _caret_reset_ms: number, _caret_timer: number?,
    _needs_redraw: boolean, _clock_s: number, _frame_hooked: boolean, _last_frame_s: number?,
    _hovered_key: string?, _hovered_keys: { [string]: boolean }, _pressed_key: string?,
    _pressed_button: string?, _focused_key: string?, _focus_visible: boolean,
    _dragging: boolean, _last_cursor: string, _waiting_images: boolean, _uses_svg: boolean,
    _in_render: boolean, _hidden_in_render: boolean,
    _user_frame: ((number, number) -> ())?, _user_key: ((string, string, Modifiers) -> boolean?)?,
    _user_resize: ((number, number) -> ())?, _user_leave: (() -> ())?,
    _user_move: ((number, number) -> ())?, _user_scale: ((number) -> ())?,
    _user_press: ((number, number, string) -> ())?,
    _user_release: ((number, number, string) -> ())?,
    _user_drag: ((number, number) -> ())?,
    _user_scroll: ((number, number) -> ())?,
    _user_close: (() -> ())?,
}
export type WindowInstance = setmetatable<WindowData, typeof(Window)>

local window_mod = {}

local active_window: WindowInstance? = nil
local auto_id_counter = 0
local waiting_image_windows: { [WindowInstance]: boolean } = {}
local live_windows: { [WindowInstance]: boolean } = {}

local function schedule_other_svg_windows(except_win: WindowInstance?)
    for w in live_windows do
        if w ~= except_win and w._uses_svg and w._handle and w._render then
            w:schedule_redraw()
        end
    end
end

if native.ui_on_images_ready then
    native.ui_on_images_ready(function()
        local to_redraw: { WindowInstance } = {}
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

function window_mod.active(): WindowInstance?
    return active_window
end

function window_mod.reset_caret(win: WindowInstance)
    win._caret_visible = true
    win._caret_reset_ms = time.now()
end

local function with_active(win: WindowInstance, fn: () -> ())
    local prev = active_window
    active_window = win
    local ok, err = pcall(fn)
    active_window = prev
    if not ok then
        error(err, 0)
    end
end

function window_mod.next_key(prefix: string?): string
    auto_id_counter += 1
    return (prefix or "k") .. "_" .. tostring(auto_id_counter)
end

local function has_active_ripples(win: WindowInstance): boolean
    for _, r in pairs(win._ripples) do
        if r.alpha > 0.002 or r.holding then return true end
    end
    return false
end

local function stop_caret_timer(self: WindowInstance)
    if self._caret_timer ~= nil then
        time.cancel(self._caret_timer)
        self._caret_timer = nil
    end
end

local function sync_caret_timer(self: WindowInstance)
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

local function sync_frame_hook(self: WindowInstance)
    if not self._handle then return end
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
            if not self._handle then return end
            if self._frame_hooked
                and not self._needs_redraw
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

function Window.schedule_redraw(self: WindowInstance): WindowInstance
    if not self._handle then return self end
    self._needs_redraw = true
    sync_frame_hook(self)
    return self
end

function Window.redraw(self: WindowInstance): WindowInstance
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

        local prev_counter = auto_id_counter
        auto_id_counter = 0

        local render = self._render
        local root_node: Node? = nil
        local dispose: (() -> ())? = nil
        self._in_render = true
        self._hidden_in_render = false
        local ok_track, track_err = pcall(with_active, self, function()
            root_node, dispose = state.track(function()
                return render(self)
            end, function()
                self:schedule_redraw()
            end)
        end)

        self._in_render = false
        auto_id_counter = prev_counter
        if not ok_track then
            self._hidden_in_render = false
            error(track_err, 0)
        end
        if not self._handle then
            if dispose then dispose() end
            return self
        end
        if self._hidden_in_render then
            self._hidden_in_render = false
            self._dispose_track = dispose
            self._tree = nil
            self._has_active_springs = false
            self._needs_clock = false
            self._needs_caret = false
            self._needs_redraw = false
            table.clear(self._ripples)
            waiting_image_windows[self] = nil
            stop_caret_timer(self)
            sync_frame_hook(self)
            return self
        end
        self._dispose_track = dispose

        for k, entry in pairs(self._springs) do
            if not entry.seen then self._springs[k] = nil end
        end
        for k in pairs(self._locals) do
            if not self._locals_seen[k] then self._locals[k] = nil end
        end

        if root_node and #self._overlays > 0 then
            local layers: { Node } = { root_node }
            for i = 1, #self._overlays do
                local ov = self._overlays[i]
                local style: tree.Layout = ov.style or {}
                ov.style = style
                style.position = "absolute"
                style.top = style.top or 0
                style.left = style.left or 0
                style.width = style.width or "100%"
                style.height = style.height or "100%"
                layers[#layers + 1] = ov
            end
            root_node = tree.stack({ width = "100%", height = "100%" }, layers)
        end

        self._tree = root_node
        if root_node then
            tree.assign_keys(root_node)
            local ok, err = native.layout(root_node, self.width, self.height)
            if not ok then error(err, 2) end
        end

        local ok_clear, clear_info = native.window_clear(self._handle)
        if not ok_clear then error(clear_info, 2) end
        if clear_info == true then
            schedule_other_svg_windows(self)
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

    local ok, paint_info, used_svg = native.window_paint(self._handle)
    if not ok then error(paint_info, 2) end
    self._uses_svg = used_svg == true
    if paint_info == true then
        schedule_other_svg_windows(nil)
    end
    return self
end

local attach_input_handlers: (win: WindowInstance) -> ()

function Window.mount(self: WindowInstance, render_fn: (WindowInstance) -> Node?)
    self._render = render_fn
    attach_input_handlers(self)
    self:redraw()
    return self
end

function Window.on(self: WindowInstance, event: string, callback: WindowCallback?): WindowInstance
    if event == "frame" then
        self._user_frame = callback :: ((number, number) -> ())?
        sync_frame_hook(self)
        return self
    end
    if event == "resize" then
        self._user_resize = callback :: ((number, number) -> ())?
        return self
    end
    if event == "scale" then
        self._user_scale = callback :: ((number) -> ())?
        return self
    end
    if event == "close" then
        self._user_close = callback :: (() -> ())?
        return self
    end
    if event == "key" then
        self._user_key = callback :: ((string, string, Modifiers) -> boolean?)?
        if self._input_hooked then return self end
    elseif event == "leave" then
        self._user_leave = callback :: (() -> ())?
        if self._input_hooked then return self end
    elseif event == "move" then
        self._user_move = callback :: ((number, number) -> ())?
        if self._input_hooked then return self end
    elseif event == "press" then
        self._user_press = callback :: ((number, number, string) -> ())?
        if self._input_hooked then return self end
    elseif event == "release" then
        self._user_release = callback :: ((number, number, string) -> ())?
        if self._input_hooked then return self end
    elseif event == "drag" then
        self._user_drag = callback :: ((number, number) -> ())?
        if self._input_hooked then return self end
    elseif event == "scroll" then
        self._user_scroll = callback :: ((number, number) -> ())?
        if self._input_hooked then return self end
    end
    local ok, err = native.window_on(self._handle, event, callback)
    if not ok then error(err, 2) end
    return self
end

function Window.margin(self: WindowInstance, top: number, right: number, bottom: number, left: number): WindowInstance
    local ok, err = native.margin(self._handle, top, right, bottom, left)
    if not ok then error(err, 2) end
    return self
end

function Window.configure(self: WindowInstance, opts: Options): WindowInstance
    if opts.width then self.width = opts.width end
    if opts.height then self.height = opts.height end
    local ok, err = native.window_configure(self._handle, opts)
    if not ok then error(err, 2) end
    if opts.scene ~= nil then
        self:scene(opts.scene)
    end
    return self
end

function Window.input_region(self: WindowInstance, rects: { InputRect }?): WindowInstance
    if not self._handle then return self end
    local ok, err = native.window_input_region(self._handle, rects)
    if not ok then error(err, 2) end
    return self
end

function Window.scene(self: WindowInstance, s: (draw.SceneRef | false)?): WindowInstance
    local sid: number? = if type(s) == "table" and s._id ~= nil then s._id else nil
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
    if not self._handle then return self end
    self._hidden_in_render = false
    local ok, err = native.popup_show(self._handle, x, y, w, h)
    if not ok then error(err, 2) end
    return self
end

function Window:hide()
    if not self._handle then return self end
    local ok, err = native.popup_hide(self._handle)
    if not ok then error(err, 2) end
    if self._in_render then
        self._hidden_in_render = true
    else
        self._has_active_springs = false
        self._needs_clock = false
        self._needs_caret = false
        self._needs_redraw = false
        table.clear(self._ripples)
        waiting_image_windows[self] = nil
        stop_caret_timer(self)
        sync_frame_hook(self)
    end
    return self
end

local function cleanup_window_local(win: WindowInstance)
    live_windows[win] = nil
    waiting_image_windows[win] = nil
    if win._parent then
        win._parent._children[win] = nil
        win._parent = nil
    end
    stop_caret_timer(win)
    if win._dispose_track then
        win._dispose_track()
        win._dispose_track = nil
    end
    win._handle = nil
    win._frame_hooked = false
    local children: { WindowInstance } = {}
    for child in pairs(win._children) do
        children[#children + 1] = child
    end
    table.clear(win._children)
    for _, child in ipairs(children) do
        cleanup_window_local(child)
    end
end

function Window.delete(self: WindowInstance)
    if not self._handle then return end
    local handle = self._handle
    cleanup_window_local(self)
    local ok, err = native.window_remove(handle)
    if not ok then error(err, 2) end
end

function window_mod.create(options: Options?, render_fn: ((WindowInstance) -> Node?)?): WindowInstance
    local opts: Options = options or {}
    local handle, scale_or_err = native.window(opts)
    if not handle then error(scale_or_err, 2) end
    local data: WindowData = {
        _options = opts,
        _handle = handle,
        _scale = scale_or_err,
        _draw_ctx = draw.create(handle),
        _parent = nil,
        _children = {},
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
        _waiting_images = false,
        _in_render = false,
        _hidden_in_render = false,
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
        _uses_svg = false,
        _user_frame = opts.on_frame,
        _user_key = opts.on_key,
        _user_resize = opts.on_resize,
        _user_leave = opts.on_leave,
        _user_move = opts.on_move,
        _user_scale = opts.on_scale,
        _user_press = opts.on_press,
        _user_release = opts.on_release,
        _user_drag = opts.on_drag,
        _user_scroll = opts.on_scroll,
        _user_close = opts.on_close,
        width = opts.width or 1920,
        height = opts.height or 64,
    }
    local win: WindowInstance = setmetatable(data, Window)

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

    native.window_on(handle, "close", function()
        if win._user_close then win._user_close() end
        cleanup_window_local(win)
    end)

    if opts.scene ~= nil then
        win:scene(opts.scene)
    end
    if opts.on_frame ~= nil then
        sync_frame_hook(win)
    end

    live_windows[win] = true
    if render_fn ~= nil then
        attach_input_handlers(win)
        win:redraw()
    end

    return win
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

attach_input_handlers = function(win: WindowInstance)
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
                if target and target.on_release and target._box then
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
                    window_mod.reset_caret(win)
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
            if hit and hit.on_press and hit._box then hit.on_press(x, y, hit._box, btn) end
            if win._user_press then win._user_press(x, y, btn) end
            win:schedule_redraw()
        end)
    end)

    native.window_on(handle, "drag", function(x: number, y: number)
        with_active(win, function()
            if win._pressed_key then
                win._dragging = true
                window_mod.reset_caret(win)
                local target = tree.find_by_key(win._tree, win._pressed_key)
                if target and target.on_drag and target._box then
                    (target.on_drag :: (number, number, tree.Box) -> ())(x, y, target._box)
                    win:schedule_redraw()
                end
            end
            if win._user_drag then win._user_drag(x, y) end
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
                    if target.on_release and target._box then target.on_release(x, y, target._box, btn) end
                    if target._box and tree.point_in_box(x, y, target._box) then
                        if btn == "left" and target.on_click then
                            (target.on_click :: (number, number, tree.Box) -> ())(x, y, target._box)
                        elseif btn == "right" and target.on_right_click then
                            (target.on_right_click :: (number, number, tree.Box) -> ())(x, y, target._box)
                        elseif btn == "middle" and target.on_middle_click then
                            (target.on_middle_click :: (number, number, tree.Box) -> ())(x, y, target._box)
                        end
                    end
                end
            end
            if win._user_release then win._user_release(x, y, btn) end
            win:schedule_redraw()
        end)
    end)

    native.window_on(handle, "scroll", function(dy: number, dx: number?)
        with_active(win, function()
            local scroll_dx = dx or 0
            local px, py = native.pointer()
            if px ~= nil and py ~= nil then
                local hit = tree.hit_test(win._tree, px, py, function(n) return n.on_scroll ~= nil end)
                if hit and hit.on_scroll then
                    hit.on_scroll(dy, scroll_dx, hit)
                    win:schedule_redraw()
                end
            end
            if win._user_scroll then win._user_scroll(dy, scroll_dx) end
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
                        window_mod.reset_caret(win)
                        local consumed = (focused.on_key :: (string, string, Modifiers) -> boolean?)(name, text, m)
                        if not is_tab or consumed == true then
                            win:schedule_redraw()
                            return
                        end
                    elseif not is_tab and (name == "Return" or name == "space") and focused.on_click and focused._box then
                        (focused.on_click :: (number, number, tree.Box) -> ())(0, 0, focused._box)
                        win:schedule_redraw()
                        return
                    end
                end
            end

            if is_tab then
                if win._user_key and win._user_key(name, text, m) == true then
                    return
                end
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
                end
                return
            end

            if win._user_key then win._user_key(name, text, m) end
        end)
    end)
end

function window_mod.popup(parent: WindowInstance, options: Options?, render_fn: ((WindowInstance) -> Node?)?): WindowInstance
    assert(type(parent) == "table" and parent._handle ~= nil, "expected a parent window")
    local opts: Options = if options then table.clone(options) else {}
    opts.popup = true
    opts.parent = parent._handle
    local child = window_mod.create(opts, render_fn)
    if child._handle then
        child._parent = parent
        parent._children[child] = true
    end
    return child
end

return window_mod

const std = @import("std");
const c = @import("native");
const z3d = @import("z3d");
const wp = @import("wayland").client.wp;
const platform = @import("../platform/window.zig");
const wayland_mod = @import("../platform/wayland.zig");
const outputs_max = wayland_mod.outputs_max;
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");
const UiAssets = @import("../gpu/assets.zig").UiAssets;
const compositor_mod = @import("../gpu/compositor.zig");
const Compositor = compositor_mod.Compositor;
const WindowId = @import("handle.zig").WindowId;
const draw_bindings = @import("draw_bindings.zig");
const layout = @import("layout.zig");

pub const windows_max: usize = 64;

pub const PopupInfo = struct {
    parent: usize,
    alignment: platform.Align = .left,
};

pub const PopupRequest = union(enum) {
    show: platform.Anchor,
    hide,
};

pub const UiWindow = struct {
    active: bool = false,
    generation: u16 = 1,
    surface: ?*anyopaque = null,
    options: platform.Options = .{},
    scale_num: u32 = 120,
    popup: ?PopupInfo = null,
    width: u32 = 0,
    height: u32 = 0,
    dirty: bool = false,
    options_dirty: bool = false,
    draw_list: ?z3d.ui.UiDrawList = null,
    surface_target: ?z3d.gpu.SurfaceTarget = null,
    backdrop: ?compositor_mod.LayerHook = null,
    on_press: c_int = vm.no_ref,
    on_release: c_int = vm.no_ref,
    on_move: c_int = vm.no_ref,
    on_leave: c_int = vm.no_ref,
    on_drag: c_int = vm.no_ref,
    on_scroll: c_int = vm.no_ref,
    on_key: c_int = vm.no_ref,
    on_dismiss: c_int = vm.no_ref,
    on_close: c_int = vm.no_ref,
    on_frame: c_int = vm.no_ref,
    on_resize: c_int = vm.no_ref,
    on_scale: c_int = vm.no_ref,

    pub fn close(self: *UiWindow) void {
        self.backdrop = null;
        if (self.surface_target) |*target| target.deinit();
        self.surface_target = null;
        if (self.draw_list) |*dl| dl.deinit();
        self.draw_list = null;
        self.width = 0;
        self.height = 0;
        self.dirty = false;
    }

    pub fn scaleFactor(self: *const UiWindow) f32 {
        return @as(f32, @floatFromInt(self.scale_num)) / 120.0;
    }
};

pub const WindowManager = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    assets: *UiAssets = undefined,
    compositor: *Compositor = undefined,
    wayland_display: ?*anyopaque = null,
    wayland_conn: ?*wayland_mod.Connection = null,
    windows: [windows_max]UiWindow = @splat(.{}),
    count: usize = 0,
    pending_popups: [windows_max]?PopupRequest = @splat(null),
    pending_moves: [windows_max]bool = @splat(false),
    pending_cursor: ?wp.CursorShapeDeviceV1.Shape = null,
    on_outputs_changed: c_int = vm.no_ref,
    on_wl_wm_changed: c_int = vm.no_ref,
    on_wl_capture_changed: c_int = vm.no_ref,
    on_wl_hotkeys_event: c_int = vm.no_ref,
    on_images_ready: c_int = vm.no_ref,
    pointer: ?platform.Position = null,
    window_dirty: bool = false,
    svg_atlas_reset: bool = false,
    scale_num: u32 = 120,
    namespaces: [windows_max][64]u8 = std.mem.zeroes([windows_max][64]u8),
    titles: [windows_max][128]u8 = std.mem.zeroes([windows_max][128]u8),
    app_ids: [windows_max][64]u8 = std.mem.zeroes([windows_max][64]u8),
    outputs: [outputs_max][64]u8 = std.mem.zeroes([outputs_max][64]u8),
    output_lengths: [outputs_max]u8 = @splat(0),
    output_count: usize = 0,
    output_scales: [outputs_max]u32 = @splat(0),
    output_names: [windows_max][64]u8 = std.mem.zeroes([windows_max][64]u8),
    offscreen_dl: ?z3d.ui.UiDrawList = null,
    offscreen_scale: f32 = 1.0,

    pub fn init(
        self: *WindowManager,
        allocator: std.mem.Allocator,
        loop: *reactor.Loop,
        state: vm.State,
        assets: *UiAssets,
        compositor: *Compositor,
        scale_num: u32,
    ) void {
        self.* = .{
            .allocator = allocator,
            .loop = loop,
            .state = state,
            .assets = assets,
            .compositor = compositor,
            .scale_num = scale_num,
        };
    }

    pub fn deinit(self: *WindowManager) void {
        if (self.offscreen_dl) |*dl| {
            dl.deinit();
            self.offscreen_dl = null;
        }
        vm.unref(self.state, &self.on_outputs_changed);
        vm.unref(self.state, &self.on_wl_wm_changed);
        vm.unref(self.state, &self.on_wl_capture_changed);
        vm.unref(self.state, &self.on_wl_hotkeys_event);
        vm.unref(self.state, &self.on_images_ready);
        for (0..windows_max) |i| {
            self.releaseRefs(i);
            if (self.windows[i].active) self.windows[i].close();
            self.windows[i].active = false;
        }
        self.count = 0;
    }

    pub fn resolve(self: *WindowManager, id: WindowId) ?*UiWindow {
        if (id.index >= windows_max) return null;
        const win = &self.windows[id.index];
        if (!win.active or win.generation != id.generation) return null;
        return win;
    }

    pub fn resolveRaw(self: *WindowManager, raw: i32) ?*UiWindow {
        const id = WindowId.decode(raw) orelse return null;
        return self.resolve(id);
    }

    pub fn pushNativeTable(self: *WindowManager, lua: vm.State) void {
        const mgr_entries = [_]vm.FnEntry{
            .{ .name = "window", .func = luaNewWindow },
            .{ .name = "margin", .func = luaWindowMargin },
            .{ .name = "window_configure", .func = luaWindowConfigure },
            .{ .name = "window_start_move", .func = luaWindowStartMove },
            .{ .name = "popup_show", .func = luaPopupShow },
            .{ .name = "popup_hide", .func = luaPopupHide },
            .{ .name = "pointer", .func = luaPointer },
            .{ .name = "set_cursor", .func = luaSetCursor },
            .{ .name = "outputs", .func = luaOutputs },
            .{ .name = "on_outputs_changed", .func = luaOnOutputsChanged },
            .{ .name = "clipboard_get", .func = luaClipboardGet },
            .{ .name = "clipboard_set", .func = luaClipboardSet },
            .{ .name = "window_on", .func = luaWindowOn },
            .{ .name = "window_remove", .func = luaWindowRemove },
            .{ .name = "wl_wm_available", .func = luaWlWmAvailable },
            .{ .name = "wl_wm_state", .func = luaWlWmState },
            .{ .name = "wl_wm_on_change", .func = luaWlWmOnChange },
            .{ .name = "wl_wm_focus_workspace", .func = luaWlWmFocusWorkspace },
            .{ .name = "wl_wm_focus_window", .func = luaWlWmFocusWindow },
            .{ .name = "wl_wm_close_window", .func = luaWlWmCloseWindow },
            .{ .name = "wl_capture_available", .func = luaWlCaptureAvailable },
            .{ .name = "wl_capture_start", .func = luaWlCaptureStart },
            .{ .name = "wl_capture_stop", .func = luaWlCaptureStop },
            .{ .name = "wl_capture_refresh", .func = luaWlCaptureRefresh },
            .{ .name = "wl_capture_revision", .func = luaWlCaptureRevision },
            .{ .name = "wl_capture_on_change", .func = luaWlCaptureOnChange },
            .{ .name = "wl_hotkeys_ready", .func = luaWlHotkeysReady },
            .{ .name = "wl_hotkeys_protocols", .func = luaWlHotkeysProtocols },
            .{ .name = "wl_hotkeys_bind_xx", .func = luaWlHotkeysBindXx },
            .{ .name = "wl_hotkeys_bind_shortcut", .func = luaWlHotkeysBindShortcut },
            .{ .name = "wl_hotkeys_unbind", .func = luaWlHotkeysUnbind },
            .{ .name = "wl_hotkeys_on_event", .func = luaWlHotkeysOnEvent },
            .{ .name = "ui_on_images_ready", .func = luaUiOnImagesReady },
        };
        const total = mgr_entries.len + draw_bindings.entries.len + 1;
        c.lua_createtable(lua, 0, @intCast(total));
        for (mgr_entries) |entry| {
            c.lua_pushlightuserdata(lua, self);
            c.lua_pushcclosurek(lua, entry.func, entry.name.ptr, 1, null);
            c.lua_setfield(lua, -2, entry.name.ptr);
        }
        for (draw_bindings.entries) |entry| {
            c.lua_pushlightuserdata(lua, self);
            c.lua_pushcclosurek(lua, entry.func, entry.name.ptr, 1, null);
            c.lua_setfield(lua, -2, entry.name.ptr);
        }
        c.lua_pushlightuserdata(lua, self.assets);
        c.lua_pushcclosurek(lua, layout.layoutTree, "yoga_layout", 1, null);
        c.lua_setfield(lua, -2, "yoga_layout");
    }

    pub fn setOutputs(self: *WindowManager, names: []const []const u8, scales: []const u32) void {
        self.output_count = @min(names.len, outputs_max);
        for (names[0..self.output_count], 0..) |name, i| {
            const len = @min(name.len, self.outputs[i].len - 1);
            @memcpy(self.outputs[i][0..len], name[0..len]);
            self.outputs[i][len] = 0;
            self.output_lengths[i] = @intCast(len);
        }
        const sc = @min(scales.len, outputs_max);
        for (scales[0..sc], 0..) |s, i| self.output_scales[i] = s;
    }

    pub fn notifyOutputsChanged(self: *WindowManager) void {
        if (self.on_outputs_changed == vm.no_ref) return;
        c.lua_createtable(self.state, @intCast(self.output_count), 0);
        for (0..self.output_count, 1..) |i, pos| {
            vm.pushString(self.state, self.outputs[i][0..self.output_lengths[i]]);
            c.lua_rawseti(self.state, -2, @intCast(pos));
        }
        _ = vm.invokeRef(self.state, self.on_outputs_changed, 1, "outputs_changed");
    }

    pub fn notifyWlWmChanged(self: *WindowManager) void {
        if (self.on_wl_wm_changed == vm.no_ref) return;
        _ = vm.invokeRef(self.state, self.on_wl_wm_changed, 0, "wl_wm_changed");
    }

    pub fn notifyWlCaptureChanged(self: *WindowManager) void {
        if (self.on_wl_capture_changed == vm.no_ref) return;
        _ = vm.invokeRef(self.state, self.on_wl_capture_changed, 0, "wl_capture_changed");
    }

    pub fn pumpHotkeys(self: *WindowManager) void {
        const conn = self.wayland_conn orelse return;
        const hotkeys_mod = @import("../platform/hotkeys.zig");
        var batch: [hotkeys_mod.events_max]hotkeys_mod.HotkeyEvent = undefined;
        const count = conn.hotkeys.drainEvents(&batch);
        if (count == 0 or self.on_wl_hotkeys_event == vm.no_ref) return;
        const lua = self.state;
        for (batch[0..count]) |*ev| {
            c.lua_pushinteger(lua, @intCast(ev.id));
            vm.pushString(lua, @tagName(ev.kind));
            if (ev.reason.len > 0) {
                vm.pushString(lua, ev.reason);
            } else {
                c.lua_pushnil(lua);
            }
            const msg = ev.messageSlice();
            if (msg.len > 0) {
                vm.pushString(lua, msg);
            } else {
                c.lua_pushnil(lua);
            }
            _ = vm.invokeRef(lua, self.on_wl_hotkeys_event, 4, "wl_hotkeys_event");
        }
    }

    pub fn pumpImages(self: *WindowManager) void {
        const dev = self.compositor.ensureDevice() catch null;
        if (!self.assets.pumpImages(dev)) return;
        if (self.on_images_ready == vm.no_ref) return;
        _ = vm.invokeRef(self.state, self.on_images_ready, 0, "images_ready");
    }

    pub fn scaleForOutput(self: *const WindowManager, name: []const u8) u32 {
        if (name.len == 0) return self.scale_num;
        for (self.outputs[0..self.output_count], 0..) |*buf, i| {
            if (!std.mem.eql(u8, buf[0..self.output_lengths[i]], name)) continue;
            return if (self.output_scales[i] != 0) self.output_scales[i] else self.scale_num;
        }
        return self.scale_num;
    }

    pub fn hasOutput(self: *const WindowManager, name: []const u8) bool {
        for (self.outputs[0..self.output_count], 0..) |*buf, i| {
            if (std.mem.eql(u8, buf[0..self.output_lengths[i]], name)) return true;
        }
        return false;
    }

    pub fn copyOutput(self: *WindowManager, index: usize, name: []const u8) ![:0]const u8 {
        if (name.len == 0 or name.len >= self.output_names[index].len) {
            return error.InvalidWindowOutput;
        }
        @memcpy(self.output_names[index][0..name.len], name);
        self.output_names[index][name.len] = 0;
        return self.output_names[index][0..name.len :0];
    }

    pub fn copyNamespace(self: *WindowManager, index: usize, name: []const u8) ![:0]const u8 {
        if (index >= windows_max) return error.TooManyWindows;
        if (name.len == 0 or name.len >= self.namespaces[index].len) {
            return error.InvalidWindowNamespace;
        }
        if (std.mem.findScalar(u8, name, 0) != null) return error.InvalidWindowNamespace;
        @memcpy(self.namespaces[index][0..name.len], name);
        self.namespaces[index][name.len] = 0;
        return self.namespaces[index][0..name.len :0];
    }

    pub fn copyTitle(self: *WindowManager, index: usize, title: []const u8) ![:0]const u8 {
        if (index >= windows_max) return error.TooManyWindows;
        if (title.len == 0 or title.len >= self.titles[index].len) {
            return error.InvalidWindowTitle;
        }
        if (std.mem.findScalar(u8, title, 0) != null) return error.InvalidWindowTitle;
        @memcpy(self.titles[index][0..title.len], title);
        self.titles[index][title.len] = 0;
        return self.titles[index][0..title.len :0];
    }

    pub fn copyAppId(self: *WindowManager, index: usize, app_id: []const u8) ![:0]const u8 {
        if (index >= windows_max) return error.TooManyWindows;
        if (app_id.len == 0 or app_id.len >= self.app_ids[index].len) {
            return error.InvalidWindowAppId;
        }
        if (std.mem.findScalar(u8, app_id, 0) != null) return error.InvalidWindowAppId;
        @memcpy(self.app_ids[index][0..app_id.len], app_id);
        self.app_ids[index][app_id.len] = 0;
        return self.app_ids[index][0..app_id.len :0];
    }

    pub fn releaseRefs(self: *WindowManager, index: usize) void {
        const w = &self.windows[index];
        vm.unref(self.state, &w.on_press);
        vm.unref(self.state, &w.on_release);
        vm.unref(self.state, &w.on_move);
        vm.unref(self.state, &w.on_leave);
        vm.unref(self.state, &w.on_drag);
        vm.unref(self.state, &w.on_scroll);
        vm.unref(self.state, &w.on_key);
        vm.unref(self.state, &w.on_dismiss);
        vm.unref(self.state, &w.on_close);
        vm.unref(self.state, &w.on_frame);
        vm.unref(self.state, &w.on_resize);
        vm.unref(self.state, &w.on_scale);
    }

    pub fn deleteWindow(self: *WindowManager, index: usize) void {
        if (index >= self.count or !self.windows[index].active) return;
        const next_gen = nextGeneration(self.windows[index].generation);
        self.releaseRefs(index);
        self.windows[index].close();
        self.windows[index] = .{ .generation = next_gen };
        self.pending_moves[index] = false;
        self.pending_popups[index] = null;
        for (0..self.count) |child_idx| {
            if (child_idx == index or !self.windows[child_idx].active) continue;
            if (self.windows[child_idx].popup) |info| {
                if (info.parent == index) {
                    const child_gen = nextGeneration(self.windows[child_idx].generation);
                    self.releaseRefs(child_idx);
                    self.windows[child_idx].close();
                    self.windows[child_idx] = .{ .generation = child_gen };
                    self.pending_moves[child_idx] = false;
                    self.pending_popups[child_idx] = null;
                }
            }
        }
        self.window_dirty = true;
        self.loop.wake();
    }

    pub fn takePopup(self: *WindowManager, index: usize) ?PopupRequest {
        if (index >= windows_max) return null;
        const req = self.pending_popups[index];
        self.pending_popups[index] = null;
        return req;
    }

    pub fn takeMove(self: *WindowManager, index: usize) bool {
        if (index >= windows_max) return false;
        const pending = self.pending_moves[index];
        self.pending_moves[index] = false;
        return pending;
    }

    pub fn hasFrameCallback(self: *const WindowManager, index: usize) bool {
        if (index >= self.count) return false;
        const w = &self.windows[index];
        return w.active and w.on_frame != vm.no_ref;
    }

    pub fn hasBackdrop(self: *const WindowManager, index: usize) bool {
        if (index >= self.count) return false;
        const w = &self.windows[index];
        return w.active and w.backdrop != null;
    }

    pub fn needsPaint(self: *const WindowManager, index: usize) bool {
        if (index >= self.count) return false;
        const w = &self.windows[index];
        return w.active and (w.dirty or w.backdrop != null);
    }

    pub fn renderGpu(self: *WindowManager, index: usize, pixel_w: u32, pixel_h: u32) !void {
        if (index >= self.count) return;
        const win = &self.windows[index];
        if (!win.active) return;
        const w = @max(pixel_w, 1);
        const h = @max(pixel_h, 1);
        win.width = w;
        win.height = h;

        const dl = &(win.draw_list orelse return);
        const ui_layer: z3d.ui.UiLayer = .{
            .draw_list = dl,
            .fonts = if (self.assets.fonts) |*f| f else null,
            .svgs = if (self.assets.svgs) |*s| s else null,
        };

        const display = self.wayland_display orelse return error.WaylandUnavailable;
        const surface = win.surface orelse return error.WindowNotReady;
        const target = try self.compositor.ensureSurface(
            &win.surface_target,
            display,
            surface,
            w,
            h,
        );
        try self.compositor.renderUi(target, ui_layer, win.backdrop);
        win.dirty = false;
    }

    pub fn onPress(self: *WindowManager, index: usize, button: u32, pos: platform.Position) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_press;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, pos.x);
        c.lua_pushnumber(self.state, pos.y);
        vm.pushString(self.state, buttonName(button));
        _ = vm.invokeRef(self.state, ref, 3, "window.press");
    }

    pub fn onRelease(self: *WindowManager, index: usize, button: u32, pos: platform.Position) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_release;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, pos.x);
        c.lua_pushnumber(self.state, pos.y);
        vm.pushString(self.state, buttonName(button));
        _ = vm.invokeRef(self.state, ref, 3, "window.release");
    }

    pub fn onMove(self: *WindowManager, index: usize, pos: platform.Position) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_move;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, pos.x);
        c.lua_pushnumber(self.state, pos.y);
        _ = vm.invokeRef(self.state, ref, 2, "window.move");
    }

    pub fn onLeave(self: *WindowManager, index: usize) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_leave;
        if (ref == vm.no_ref) return;
        _ = vm.invokeRef(self.state, ref, 0, "window.leave");
    }

    pub fn onDrag(self: *WindowManager, index: usize, pos: platform.Position) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_drag;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, pos.x);
        c.lua_pushnumber(self.state, pos.y);
        _ = vm.invokeRef(self.state, ref, 2, "window.drag");
    }

    pub fn onScroll(self: *WindowManager, index: usize, dy: f64, dx: f64) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_scroll;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, dy);
        c.lua_pushnumber(self.state, dx);
        _ = vm.invokeRef(self.state, ref, 2, "window.scroll");
    }

    pub fn onKey(
        self: *WindowManager,
        index: usize,
        name: []const u8,
        text: []const u8,
        mods: platform.Modifiers,
    ) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_key;
        if (ref == vm.no_ref) return;
        const lua = self.state;
        vm.pushString(lua, name);
        vm.pushString(lua, text);
        c.lua_createtable(lua, 0, 4);
        c.lua_pushboolean(lua, @intFromBool(mods.shift));
        c.lua_setfield(lua, -2, "shift");
        c.lua_pushboolean(lua, @intFromBool(mods.ctrl));
        c.lua_setfield(lua, -2, "ctrl");
        c.lua_pushboolean(lua, @intFromBool(mods.alt));
        c.lua_setfield(lua, -2, "alt");
        c.lua_pushboolean(lua, @intFromBool(mods.super));
        c.lua_setfield(lua, -2, "super");
        _ = vm.invokeRef(lua, ref, 3, "window.key");
    }

    pub fn onResize(self: *WindowManager, index: usize, width: i32, height: i32) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_resize;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, @floatFromInt(width));
        c.lua_pushnumber(self.state, @floatFromInt(height));
        _ = vm.invokeRef(self.state, ref, 2, "window.resize");
    }

    pub fn onScale(self: *WindowManager, index: usize, scale_num: u32) void {
        if (index >= self.count or !self.windows[index].active) return;
        const win = &self.windows[index];
        if (scale_num == 0 or win.scale_num == scale_num) return;
        win.scale_num = scale_num;
        win.dirty = true;
        const ref = win.on_scale;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, @as(f64, @floatFromInt(scale_num)) / 120.0);
        _ = vm.invokeRef(self.state, ref, 1, "window.scale");
    }

    pub fn onFrame(self: *WindowManager, index: usize, seconds: f64) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_frame;
        if (ref == vm.no_ref) return;
        c.lua_pushnumber(self.state, seconds);
        _ = vm.invokeRef(self.state, ref, 1, "window.frame");
    }

    pub fn onDismiss(self: *WindowManager, index: usize) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_dismiss;
        if (ref == vm.no_ref) return;
        _ = vm.invokeRef(self.state, ref, 0, "window.dismiss");
    }

    pub fn onClose(self: *WindowManager, index: usize) void {
        if (index >= self.count or !self.windows[index].active) return;
        const ref = self.windows[index].on_close;
        if (ref == vm.no_ref) return;
        _ = vm.invokeRef(self.state, ref, 0, "window.close");
    }
};

fn nextGeneration(gen: u16) u16 {
    const bumped = gen +% 1;
    return if (bumped == 0) 1 else bumped;
}

fn buttonName(code: u32) []const u8 {
    return switch (code) {
        0x110 => "left",
        0x111 => "right",
        0x112 => "middle",
        0x113 => "back",
        0x114 => "forward",
        else => "other",
    };
}

fn resolveArg(mgr: *WindowManager, lua: vm.State, arg: c_int) ?struct { index: usize, win: *UiWindow } {
    const raw = vm.intArg(lua, arg, std.math.minInt(i32), std.math.maxInt(i32)) orelse return null;
    const id = WindowId.decode(raw) orelse return null;
    const win = mgr.resolve(id) orelse return null;
    return .{ .index = id.index, .win = win };
}

fn luaOutputs(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    c.lua_createtable(lua, @intCast(mgr.output_count), 0);
    for (0..mgr.output_count, 1..) |i, pos| {
        vm.pushString(lua, mgr.outputs[i][0..mgr.output_lengths[i]]);
        c.lua_rawseti(lua, -2, @intCast(pos));
    }
    return 1;
}

fn luaOnOutputsChanged(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    vm.unref(lua, &mgr.on_outputs_changed);
    if (c.lua_type(lua, 1) == c.LUA_TFUNCTION) {
        mgr.on_outputs_changed = c.lua_ref(lua, 1);
    }
    return 0;
}

fn luaWlWmAvailable(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, @intFromBool(conn.wm.available()));
    return 1;
}

fn luaWlWmOnChange(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    vm.unref(lua, &mgr.on_wl_wm_changed);
    if (c.lua_type(lua, 1) == c.LUA_TFUNCTION) {
        mgr.on_wl_wm_changed = c.lua_ref(lua, 1);
    }
    return 0;
}

fn luaWlCaptureAvailable(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, @intFromBool(conn.capture.available()));
    return 1;
}

fn luaWlCaptureStart(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushinteger(lua, 0);
        return 1;
    };
    const max_dim: u32 = if (vm.numArg(lua, 1)) |v|
        @intFromFloat(std.math.clamp(v, 64.0, 1024.0))
    else
        384;
    if (mgr.compositor.ensureDevice() catch null) |dev| {
        conn.capture.setGpuDevice(dev.gctx.device);
    }
    const started = conn.capture.startStreaming(max_dim);
    if (started > 0) {
        _ = conn.display.flush();
    }
    c.lua_pushinteger(lua, @intCast(started));
    return 1;
}

fn luaWlCaptureStop(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse return 0;
    conn.capture.stopStreaming();
    _ = conn.display.flush();
    return 0;
}

fn luaWlCaptureRefresh(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushinteger(lua, 0);
        return 1;
    };
    const max_dim: u32 = if (vm.numArg(lua, 1)) |v|
        @intFromFloat(std.math.clamp(v, 64.0, 1024.0))
    else
        384;
    if (mgr.compositor.ensureDevice() catch null) |dev| {
        conn.capture.setGpuDevice(dev.gctx.device);
    }
    const started = conn.capture.refreshAll(max_dim);
    if (started > 0) {
        _ = conn.display.flush();
    }
    c.lua_pushinteger(lua, @intCast(started));
    return 1;
}

fn luaWlCaptureRevision(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushnumber(lua, 0);
        return 1;
    };
    c.lua_pushnumber(lua, @floatFromInt(conn.capture.ready_revision));
    return 1;
}

fn luaWlCaptureOnChange(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    vm.unref(lua, &mgr.on_wl_capture_changed);
    if (c.lua_type(lua, 1) == c.LUA_TFUNCTION) {
        mgr.on_wl_capture_changed = c.lua_ref(lua, 1);
    }
    return 0;
}

fn luaWlHotkeysReady(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    c.lua_pushboolean(lua, @intFromBool(mgr.wayland_conn != null));
    return 1;
}

fn luaWlHotkeysProtocols(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const has_xx = if (mgr.wayland_conn) |conn| conn.hotkeys.hasXx() else false;
    const has_gs = if (mgr.wayland_conn) |conn| conn.hotkeys.hasHyprland() else false;
    c.lua_createtable(lua, 0, 2);
    c.lua_pushboolean(lua, @intFromBool(has_xx));
    c.lua_setfield(lua, -2, "xx_hotkey");
    c.lua_pushboolean(lua, @intFromBool(has_gs));
    c.lua_setfield(lua, -2, "global_shortcuts");
    return 1;
}

fn luaWlHotkeysBindXx(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse return vm.failure(lua, "WaylandUnavailable");
    if (c.lua_type(lua, 1) != c.LUA_TTABLE) return vm.failure(lua, "expected options table");

    const hotkeys_mod = @import("../platform/hotkeys.zig");
    const xx_mods_type = @import("wayland").client.xx.HotkeyManagerV1.Modifiers;

    const desc = vm.optString(lua, 1, "description") orelse "";
    const app_id = vm.optString(lua, 1, "app_id") orelse "hati";

    var mods: xx_mods_type = .{};
    vm.field(lua, 1, "modifiers");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
        const mod_idx = c.lua_gettop(lua);
        if (vm.optBool(lua, mod_idx, "shift") == true) mods.shift = true;
        if (vm.optBool(lua, mod_idx, "ctrl") == true) mods.ctrl = true;
        if (vm.optBool(lua, mod_idx, "alt") == true) mods.alt = true;
        if (vm.optBool(lua, mod_idx, "super") == true) mods.super = true;
    }
    vm.pop(lua);

    const id = if (vm.optString(lua, 1, "key")) |combo_str| blk: {
        const parsed = hotkeys_mod.parseCombo(combo_str) orelse return vm.failure(lua, "InvalidKeyCombo");
        var combined = parsed.modifiers;
        if (mods.shift) combined.shift = true;
        if (mods.ctrl) combined.ctrl = true;
        if (mods.alt) combined.alt = true;
        if (mods.super) combined.super = true;
        break :blk conn.hotkeys.registerXxKey(parsed.keysym, combined, desc, app_id) catch |err| {
            return vm.failure(lua, @errorName(err));
        };
    } else if (vm.optNumber(lua, 1, "keysym")) |sym_f| blk: {
        if (!std.math.isFinite(sym_f) or sym_f <= 0 or sym_f > std.math.maxInt(u32)) {
            return vm.failure(lua, "InvalidTrigger");
        }
        const keysym: u32 = @intFromFloat(sym_f);
        break :blk conn.hotkeys.registerXxKey(keysym, mods, desc, app_id) catch |err| {
            return vm.failure(lua, @errorName(err));
        };
    } else if (vm.optNumber(lua, 1, "button")) |btn_f| blk: {
        if (!std.math.isFinite(btn_f) or btn_f <= 0 or btn_f > std.math.maxInt(u32)) {
            return vm.failure(lua, "InvalidTrigger");
        }
        const button: u32 = @intFromFloat(btn_f);
        break :blk conn.hotkeys.registerXxButton(button, mods, desc, app_id) catch |err| {
            return vm.failure(lua, @errorName(err));
        };
    } else {
        return vm.failure(lua, "MissingTrigger");
    };

    _ = conn.display.flush();
    c.lua_pushinteger(lua, @intCast(id));
    return 1;
}

fn luaWlHotkeysBindShortcut(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse return vm.failure(lua, "WaylandUnavailable");
    if (c.lua_type(lua, 1) != c.LUA_TTABLE) return vm.failure(lua, "expected options table");

    const shortcut_id = vm.optString(lua, 1, "id") orelse return vm.failure(lua, "MissingShortcutId");
    const app_id = vm.optString(lua, 1, "app_id") orelse "hati";
    const desc = vm.optString(lua, 1, "description") orelse "";
    const trig = vm.optString(lua, 1, "trigger_description") orelse "";

    const id = conn.hotkeys.registerShortcut(shortcut_id, app_id, desc, trig) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    _ = conn.display.flush();
    c.lua_pushinteger(lua, @intCast(id));
    return 1;
}

fn luaWlHotkeysUnbind(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const id_val = vm.intArg(lua, 1, 1, std.math.maxInt(i32)) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const ok = conn.hotkeys.unregister(@intCast(id_val));
    if (ok) _ = conn.display.flush();
    c.lua_pushboolean(lua, @intFromBool(ok));
    return 1;
}

fn luaWlHotkeysOnEvent(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    vm.unref(lua, &mgr.on_wl_hotkeys_event);
    if (c.lua_type(lua, 1) == c.LUA_TFUNCTION) {
        mgr.on_wl_hotkeys_event = c.lua_ref(lua, 1);
    }
    return 0;
}

fn luaUiOnImagesReady(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    vm.unref(lua, &mgr.on_images_ready);
    if (c.lua_type(lua, 1) == c.LUA_TFUNCTION) {
        mgr.on_images_ready = c.lua_ref(lua, 1);
    }
    return 0;
}

fn luaWlWmState(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    c.lua_createtable(lua, 0, 3);

    c.lua_createtable(lua, 0, 0);
    if (mgr.wayland_conn) |conn| {
        var ws_pos: c_int = 1;
        for (&conn.wm.workspaces) |*slot| {
            if (slot.handle == null or slot.hidden) continue;
            c.lua_createtable(lua, 0, 7);
            const id_num = std.fmt.parseInt(i32, slot.label(), 10) catch ws_pos;
            c.lua_pushinteger(lua, id_num);
            c.lua_setfield(lua, -2, "id");
            vm.pushString(lua, slot.label());
            c.lua_setfield(lua, -2, "name");
            c.lua_pushboolean(lua, @intFromBool(slot.active));
            c.lua_setfield(lua, -2, "active");
            c.lua_pushboolean(lua, @intFromBool(slot.active));
            c.lua_setfield(lua, -2, "focused");
            c.lua_pushboolean(lua, 1);
            c.lua_setfield(lua, -2, "occupied");
            c.lua_pushboolean(lua, @intFromBool(slot.urgent));
            c.lua_setfield(lua, -2, "urgent");
            vm.pushString(lua, "");
            c.lua_setfield(lua, -2, "output");
            c.lua_rawseti(lua, -2, ws_pos);
            ws_pos += 1;
        }
    }
    c.lua_setfield(lua, -2, "workspaces");

    c.lua_createtable(lua, 0, 0);
    var active_slot: ?*const @import("../platform/wm_tracker.zig").ToplevelSlot = null;
    if (mgr.wayland_conn) |conn| {
        var win_pos: c_int = 1;
        for (&conn.wm.toplevels) |*slot| {
            if (slot.handle == null) continue;
            if (slot.activated) active_slot = slot;
            c.lua_createtable(lua, 0, 12);
            var id_buf: [16]u8 = undefined;
            const id_str = std.fmt.bufPrint(&id_buf, "{d}", .{slot.id}) catch "0";
            vm.pushString(lua, id_str);
            c.lua_setfield(lua, -2, "id");
            vm.pushString(lua, slot.appIdSlice());
            c.lua_setfield(lua, -2, "app_id");
            vm.pushString(lua, slot.titleSlice());
            c.lua_setfield(lua, -2, "title");
            vm.pushString(lua, "");
            c.lua_setfield(lua, -2, "output");
            c.lua_pushboolean(lua, 0);
            c.lua_setfield(lua, -2, "floating");
            c.lua_pushboolean(lua, @intFromBool(slot.fullscreen));
            c.lua_setfield(lua, -2, "fullscreen");
            c.lua_pushboolean(lua, 0);
            c.lua_setfield(lua, -2, "pinned");
            c.lua_pushboolean(lua, @intFromBool(slot.activated));
            c.lua_setfield(lua, -2, "focused");
            c.lua_pushboolean(lua, 0);
            c.lua_setfield(lua, -2, "urgent");
            c.lua_pushinteger(lua, 0);
            c.lua_setfield(lua, -2, "x");
            c.lua_pushinteger(lua, 0);
            c.lua_setfield(lua, -2, "y");
            c.lua_pushinteger(lua, 0);
            c.lua_setfield(lua, -2, "width");
            c.lua_pushinteger(lua, 0);
            c.lua_setfield(lua, -2, "height");
            c.lua_rawseti(lua, -2, win_pos);
            win_pos += 1;
        }
    }
    c.lua_setfield(lua, -2, "windows");

    if (active_slot) |act| {
        c.lua_createtable(lua, 0, 5);
        var id_buf: [16]u8 = undefined;
        const id_str = std.fmt.bufPrint(&id_buf, "{d}", .{act.id}) catch "0";
        vm.pushString(lua, id_str);
        c.lua_setfield(lua, -2, "id");
        vm.pushString(lua, act.titleSlice());
        c.lua_setfield(lua, -2, "title");
        vm.pushString(lua, act.appIdSlice());
        c.lua_setfield(lua, -2, "app_id");
        c.lua_pushboolean(lua, 0);
        c.lua_setfield(lua, -2, "floating");
        c.lua_pushboolean(lua, @intFromBool(act.fullscreen));
        c.lua_setfield(lua, -2, "fullscreen");
        c.lua_setfield(lua, -2, "active_window");
    }

    return 1;
}

fn luaWlWmFocusWorkspace(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const target = vm.bytes(lua, 1) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const ok = conn.wm.activateWorkspace(target);
    if (ok) mgr.loop.wake();
    c.lua_pushboolean(lua, @intFromBool(ok));
    return 1;
}

fn luaWlWmFocusWindow(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const id_val = vm.intArg(lua, 1, 1, std.math.maxInt(i32)) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const ok = conn.wm.activateToplevel(@intCast(id_val), conn.seat);
    if (ok) mgr.loop.wake();
    c.lua_pushboolean(lua, @intFromBool(ok));
    return 1;
}

fn luaWlWmCloseWindow(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const id_val = vm.intArg(lua, 1, 1, std.math.maxInt(i32)) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const ok = conn.wm.closeToplevel(@intCast(id_val));
    if (ok) mgr.loop.wake();
    c.lua_pushboolean(lua, @intFromBool(ok));
    return 1;
}

fn luaClipboardGet(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const conn = mgr.wayland_conn orelse {
        c.lua_pushnil(lua);
        return 1;
    };
    const buf = mgr.allocator.alloc(u8, 65536) catch {
        c.lua_pushnil(lua);
        return 1;
    };
    defer mgr.allocator.free(buf);
    const text = conn.getClipboard(buf) orelse {
        c.lua_pushnil(lua);
        return 1;
    };
    vm.pushString(lua, text);
    return 1;
}

fn luaClipboardSet(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const text = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected string");
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, @intFromBool(conn.setClipboard(text)));
    return 1;
}

fn luaPointer(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const pos = vm.owner(WindowManager, lua).pointer orelse {
        c.lua_pushnil(lua);
        return 1;
    };
    c.lua_pushnumber(lua, pos.x);
    c.lua_pushnumber(lua, pos.y);
    return 2;
}

fn luaSetCursor(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const name = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected cursor shape");
    mgr.pending_cursor = if (std.mem.eql(u8, name, "pointer"))
        .pointer
    else if (std.mem.eql(u8, name, "text"))
        .text
    else if (std.mem.eql(u8, name, "grab"))
        .grab
    else if (std.mem.eql(u8, name, "grabbing"))
        .grabbing
    else if (std.mem.eql(u8, name, "crosshair"))
        .crosshair
    else if (std.mem.eql(u8, name, "move"))
        .move
    else if (std.mem.eql(u8, name, "ew_resize"))
        .ew_resize
    else if (std.mem.eql(u8, name, "ns_resize"))
        .ns_resize
    else if (std.mem.eql(u8, name, "nwse_resize"))
        .nwse_resize
    else if (std.mem.eql(u8, name, "nesw_resize"))
        .nesw_resize
    else if (std.mem.eql(u8, name, "not_allowed"))
        .not_allowed
    else
        .default;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaNewWindow(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    var pos: usize = windows_max;
    for (mgr.windows, 0..) |entry, i| {
        if (!entry.active) {
            pos = i;
            break;
        }
    }
    if (pos >= windows_max) return vm.failure(lua, "too many windows");
    const options = readWindowOptions(mgr, lua, 1, pos) catch |err| {
        return vm.failure(lua, @errorName(err));
    };

    var scale_num: u32 = mgr.scale_num;
    var popup: ?PopupInfo = null;
    if (vm.optBool(lua, 1, "popup") orelse false) {
        vm.field(lua, 1, "parent");
        const parent_raw = vm.intArg(lua, -1, std.math.minInt(i32), std.math.maxInt(i32)) orelse {
            vm.pop(lua);
            return vm.failure(lua, "expected a parent window");
        };
        vm.pop(lua);
        const parent_id = WindowId.decode(parent_raw) orelse {
            return vm.failure(lua, "expected a live parent window");
        };
        const parent_win = mgr.resolve(parent_id) orelse {
            return vm.failure(lua, "expected a live parent window");
        };
        var alignment: platform.Align = .left;
        if (vm.optString(lua, 1, "align")) |a| {
            alignment = std.meta.stringToEnum(platform.Align, a) orelse .left;
        }
        popup = .{ .parent = parent_id.index, .alignment = alignment };
        scale_num = parent_win.scale_num;
        if (options.width == 0) return vm.failure(lua, "popups need a width");
    } else {
        const out_name = vm.optString(lua, 1, "output") orelse "";
        scale_num = mgr.scaleForOutput(out_name);
    }

    const lw: i32 = if (options.width > 0) @intCast(options.width) else 1920;
    const lh: i32 = if (options.height > 0) @intCast(options.height) else 64;
    const scale = @as(f64, @floatFromInt(scale_num)) / 120.0;
    const pw: i32 = @intFromFloat(@as(f64, @floatFromInt(lw)) * scale);
    const ph: i32 = @intFromFloat(@as(f64, @floatFromInt(lh)) * scale);
    const gen = mgr.windows[pos].generation;

    mgr.windows[pos] = .{
        .active = true,
        .generation = gen,
        .options = options,
        .scale_num = scale_num,
        .popup = popup,
        .width = @intCast(@max(pw, 1)),
        .height = @intCast(@max(ph, 1)),
        .dirty = true,
        .draw_list = z3d.ui.UiDrawList.init(mgr.allocator),
        .on_press = vm.readHook(lua, 1, "on_press"),
        .on_release = vm.readHook(lua, 1, "on_release"),
        .on_move = vm.readHook(lua, 1, "on_move"),
        .on_leave = vm.readHook(lua, 1, "on_leave"),
        .on_drag = vm.readHook(lua, 1, "on_drag"),
        .on_scroll = vm.readHook(lua, 1, "on_scroll"),
        .on_key = vm.readHook(lua, 1, "on_key"),
        .on_dismiss = vm.readHook(lua, 1, "on_dismiss"),
        .on_close = vm.readHook(lua, 1, "on_close"),
        .on_frame = vm.readHook(lua, 1, "on_frame"),
        .on_resize = vm.readHook(lua, 1, "on_resize"),
        .on_scale = vm.readHook(lua, 1, "on_scale"),
    };
    if (pos >= mgr.count) mgr.count = pos + 1;
    mgr.window_dirty = true;
    mgr.loop.wake();

    const win_id: WindowId = .{ .index = @intCast(pos), .generation = gen };
    c.lua_pushinteger(lua, win_id.encode());
    c.lua_pushnumber(lua, scale);
    return 2;
}

fn luaWindowRemove(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    mgr.deleteWindow(entry.index);
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowMargin(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    var margins: platform.Margins = .{};
    inline for (.{ "top", "right", "bottom", "left" }, 2..) |name, arg| {
        const val = vm.intArg(lua, @intCast(arg), -32768, 32768) orelse {
            return vm.failure(lua, "expected a whole margin");
        };
        @field(margins, name) = val;
    }
    entry.win.options.margins = margins;
    entry.win.options_dirty = true;
    mgr.window_dirty = true;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowConfigure(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    if (c.lua_type(lua, 2) != c.LUA_TTABLE) return vm.failure(lua, "expected options table");

    var opts = entry.win.options;
    vm.field(lua, 2, "width");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.width = @intCast(v);
    vm.pop(lua);
    vm.field(lua, 2, "height");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.height = @intCast(v);
    vm.pop(lua);
    vm.field(lua, 2, "exclusive_zone");
    if (vm.intArg(lua, -1, -1, 32768)) |v| opts.exclusive_zone = v;
    vm.pop(lua);
    if (vm.optString(lua, 2, "keyboard")) |s| {
        opts.keyboard = std.meta.stringToEnum(platform.Keyboard, s) orelse {
            return vm.failure(lua, "InvalidWindowKeyboard");
        };
    }
    if (vm.optString(lua, 2, "input")) |s| {
        opts.input = std.meta.stringToEnum(platform.Input, s) orelse {
            return vm.failure(lua, "InvalidWindowInput");
        };
    }
    vm.field(lua, 2, "margin");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
        opts.margins = readMargins(lua, -1) catch {
            vm.pop(lua);
            return vm.failure(lua, "InvalidWindowMargin");
        };
    }
    vm.pop(lua);

    vm.field(lua, 2, "min_width");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.min_width = v;
    vm.pop(lua);
    vm.field(lua, 2, "min_height");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.min_height = v;
    vm.pop(lua);
    vm.field(lua, 2, "max_width");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.max_width = v;
    vm.pop(lua);
    vm.field(lua, 2, "max_height");
    if (vm.intArg(lua, -1, 0, 32768)) |v| opts.max_height = v;
    vm.pop(lua);
    if (vm.optString(lua, 2, "title")) |s| {
        opts.title = mgr.copyTitle(entry.index, s) catch {
            return vm.failure(lua, "InvalidWindowTitle");
        };
    }

    entry.win.options = opts;
    entry.win.options_dirty = true;
    mgr.window_dirty = true;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowStartMove(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    mgr.pending_moves[entry.index] = true;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaPopupShow(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid popup");
    if (entry.win.popup == null) return vm.failure(lua, "not a popup");
    const anchor: platform.Anchor = .{
        .x = vm.intArg(lua, 2, -32768, 32768) orelse return vm.failure(lua, "invalid x"),
        .y = vm.intArg(lua, 3, -32768, 32768) orelse return vm.failure(lua, "invalid y"),
        .width = vm.intArg(lua, 4, 1, 32768) orelse return vm.failure(lua, "invalid width"),
        .height = vm.intArg(lua, 5, 1, 32768) orelse return vm.failure(lua, "invalid height"),
    };
    mgr.pending_popups[entry.index] = .{ .show = anchor };
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaPopupHide(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid popup");
    if (entry.win.popup == null) return vm.failure(lua, "not a popup");
    mgr.pending_popups[entry.index] = .hide;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowOn(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const entry = resolveArg(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const win = entry.win;
    const event = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected an event name");
    const slot: *c_int = if (std.mem.eql(u8, event, "press"))
        &win.on_press
    else if (std.mem.eql(u8, event, "release"))
        &win.on_release
    else if (std.mem.eql(u8, event, "move"))
        &win.on_move
    else if (std.mem.eql(u8, event, "leave"))
        &win.on_leave
    else if (std.mem.eql(u8, event, "drag"))
        &win.on_drag
    else if (std.mem.eql(u8, event, "scroll"))
        &win.on_scroll
    else if (std.mem.eql(u8, event, "key"))
        &win.on_key
    else if (std.mem.eql(u8, event, "dismiss"))
        &win.on_dismiss
    else if (std.mem.eql(u8, event, "close"))
        &win.on_close
    else if (std.mem.eql(u8, event, "frame"))
        &win.on_frame
    else if (std.mem.eql(u8, event, "resize"))
        &win.on_resize
    else if (std.mem.eql(u8, event, "scale"))
        &win.on_scale
    else
        return vm.failure(lua, "unknown event");

    vm.unref(lua, slot);
    if (c.lua_type(lua, 3) == c.LUA_TFUNCTION) {
        slot.* = c.lua_ref(lua, 3);
    } else if (c.lua_type(lua, 3) != c.LUA_TNIL and c.lua_type(lua, 3) != c.LUA_TNONE) {
        return vm.failure(lua, "expected a callback or nil");
    }
    if (std.mem.eql(u8, event, "frame") and slot.* != vm.no_ref) {
        mgr.loop.wake();
    }
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn readWindowOptions(
    mgr: *WindowManager,
    lua: vm.State,
    index: c_int,
    pos: usize,
) !platform.Options {
    var opts: platform.Options = .{};
    if (vm.optString(lua, index, "kind")) |s| {
        if (std.mem.eql(u8, s, "layer")) {
            opts.kind = .layer;
        } else if (std.mem.eql(u8, s, "toplevel")) {
            opts.kind = .toplevel;
        } else {
            return error.InvalidWindowKind;
        }
    }
    if (vm.optString(lua, index, "layer")) |s| {
        opts.layer = std.meta.stringToEnum(platform.Layer, s) orelse return error.InvalidWindowLayer;
    }
    vm.field(lua, index, "anchor");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) opts.anchor = try readAnchors(lua, -1);
    vm.pop(lua);
    vm.field(lua, index, "margin");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) opts.margins = try readMargins(lua, -1);
    vm.pop(lua);
    vm.field(lua, index, "width");
    opts.width = @intCast(vm.intArg(lua, -1, 0, 32768) orelse 0);
    vm.pop(lua);
    vm.field(lua, index, "height");
    opts.height = @intCast(vm.intArg(lua, -1, 0, 32768) orelse 0);
    vm.pop(lua);
    vm.field(lua, index, "min_width");
    opts.min_width = vm.intArg(lua, -1, 0, 32768) orelse 0;
    vm.pop(lua);
    vm.field(lua, index, "min_height");
    opts.min_height = vm.intArg(lua, -1, 0, 32768) orelse 0;
    vm.pop(lua);
    vm.field(lua, index, "max_width");
    opts.max_width = vm.intArg(lua, -1, 0, 32768) orelse 0;
    vm.pop(lua);
    vm.field(lua, index, "max_height");
    opts.max_height = vm.intArg(lua, -1, 0, 32768) orelse 0;
    vm.pop(lua);
    vm.field(lua, index, "exclusive_zone");
    opts.exclusive_zone = vm.intArg(lua, -1, -1, 32768) orelse 0;
    vm.pop(lua);
    if (vm.optString(lua, index, "keyboard")) |s| {
        opts.keyboard = std.meta.stringToEnum(platform.Keyboard, s) orelse {
            return error.InvalidWindowKeyboard;
        };
    }
    if (vm.optString(lua, index, "input")) |s| {
        opts.input = std.meta.stringToEnum(platform.Input, s) orelse return error.InvalidWindowInput;
    }
    if (vm.optString(lua, index, "namespace")) |s| {
        opts.namespace = try mgr.copyNamespace(pos, s);
    }
    if (vm.optString(lua, index, "title")) |s| {
        opts.title = try mgr.copyTitle(pos, s);
    }
    if (vm.optString(lua, index, "app_id")) |s| {
        opts.app_id = try mgr.copyAppId(pos, s);
    }
    if (vm.optString(lua, index, "output")) |s| {
        if (!mgr.hasOutput(s)) return error.InvalidWindowOutput;
        opts.output = try mgr.copyOutput(pos, s);
    }
    return opts;
}

fn readAnchors(lua: vm.State, index: c_int) !platform.Anchors {
    var anchors: platform.Anchors = .{};
    const count: usize = @intCast(c.lua_objlen(lua, index));
    for (1..count + 1) |i| {
        _ = c.lua_rawgeti(lua, index, @intCast(i));
        const name = vm.bytes(lua, -1) orelse {
            vm.pop(lua);
            return error.InvalidWindowAnchor;
        };
        vm.pop(lua);
        if (std.mem.eql(u8, name, "top")) {
            anchors.top = true;
        } else if (std.mem.eql(u8, name, "bottom")) {
            anchors.bottom = true;
        } else if (std.mem.eql(u8, name, "left")) {
            anchors.left = true;
        } else if (std.mem.eql(u8, name, "right")) {
            anchors.right = true;
        } else {
            return error.InvalidWindowAnchor;
        }
    }
    return anchors;
}

fn readMargins(lua: vm.State, index: c_int) !platform.Margins {
    return .{
        .top = try marginField(lua, index, "top"),
        .right = try marginField(lua, index, "right"),
        .bottom = try marginField(lua, index, "bottom"),
        .left = try marginField(lua, index, "left"),
    };
}

fn marginField(lua: vm.State, index: c_int, name: [:0]const u8) !i32 {
    vm.field(lua, index, name);
    defer vm.pop(lua);
    if (c.lua_type(lua, -1) == c.LUA_TNIL) return 0;
    return vm.intArg(lua, -1, -32768, 32768) orelse error.InvalidWindowMargin;
}

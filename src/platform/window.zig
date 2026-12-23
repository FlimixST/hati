const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const xdg = client.xdg;
const zwlr = client.zwlr;
const Surface = @import("surface.zig").Surface;
const reactor = @import("../runtime/loop.zig");
const conn_mod = @import("wayland.zig");
const Connection = conn_mod.Connection;

pub const Position = conn_mod.Position;
pub const Modifiers = conn_mod.Modifiers;

pub const Layer = enum {
    background,
    bottom,
    top,
    overlay,

    fn protocol(layer: Layer) zwlr.LayerShellV1.Layer {
        return switch (layer) {
            .background => .background,
            .bottom => .bottom,
            .top => .top,
            .overlay => .overlay,
        };
    }
};

pub const Anchors = struct {
    top: bool = false,
    bottom: bool = false,
    left: bool = false,
    right: bool = false,
};

pub const Margins = struct {
    top: i32 = 0,
    right: i32 = 0,
    bottom: i32 = 0,
    left: i32 = 0,

    pub fn any(margins: Margins) bool {
        return margins.top != 0 or margins.right != 0 or
            margins.bottom != 0 or margins.left != 0;
    }
};

pub const Keyboard = enum { none, on_demand, exclusive };
pub const Input = enum { full, none };
pub const Kind = enum { layer, popup, toplevel };

pub const Anchor = struct {
    x: i32 = 0,
    y: i32 = 0,
    width: i32 = 0,
    height: i32 = 0,
};

pub const Align = enum { left, right };

pub const Placement = struct {
    anchor: Anchor,
    serial: u32 = 0,
    alignment: Align = .left,
};

pub const Options = struct {
    kind: Kind = .layer,
    layer: Layer = .top,
    anchor: Anchors = .{ .top = true, .left = true, .right = true },
    margins: Margins = .{},
    width: u32 = 0,
    height: u32 = 0,
    min_width: i32 = 0,
    min_height: i32 = 0,
    max_width: i32 = 0,
    max_height: i32 = 0,
    exclusive_zone: i32 = 0,
    keyboard: Keyboard = .none,
    input: Input = .full,
    namespace: [:0]const u8 = "hati",
    title: [:0]const u8 = "Hati",
    app_id: [:0]const u8 = "hati",
    output: ?[:0]const u8 = null,
};

pub const Callbacks = struct {
    context: *anyopaque,
    button: *const fn (*anyopaque, u32, bool, Position) void,
    motion: *const fn (*anyopaque, ?Position, ?Position) void,
    scroll: *const fn (*anyopaque, Position, f64, f64) void,
    key: *const fn (*anyopaque, []const u8, []const u8, Modifiers) void,
    keyboard_leave: ?*const fn (*anyopaque) void = null,
    resize: ?*const fn (*anyopaque, i32, i32) void = null,
    scale: ?*const fn (*anyopaque, u32) void = null,
};

const ScrollAxis = struct {
    distance: f64 = 0,
    discrete: ?f64 = null,

    fn take(axis: *ScrollAxis) f64 {
        // Legacy axis events report distance even when discrete steps are available.
        const steps = axis.discrete orelse axis.distance / 10.0;
        axis.* = .{};
        return -steps;
    }
};

const ScrollFrame = struct {
    vertical: ScrollAxis = .{},
    horizontal: ScrollAxis = .{},

    fn take(scroll: *ScrollFrame) struct { dx: f64, dy: f64 } {
        return .{
            .dx = scroll.horizontal.take(),
            .dy = scroll.vertical.take(),
        };
    }
};

pub const Window = struct {
    connection: *Connection,
    loop: *reactor.Loop,
    callbacks: Callbacks,
    output: ?*wl.Output = null,
    scale_num: u32 = 120,
    kind: Kind = .layer,
    layer: ?*zwlr.LayerSurfaceV1 = null,
    xdg_surface: ?*xdg.Surface = null,
    xdg_popup: ?*xdg.Popup = null,
    xdg_toplevel: ?*xdg.Toplevel = null,
    requested_width: i32 = 0,
    requested_height: i32 = 0,
    surface: Surface = .{},
    width: i32 = 0,
    height: i32 = 0,
    mapped: bool = false,
    configured: bool = false,
    closed: bool = false,
    popup_done: bool = false,
    position: ?Position = null,
    scroll: ScrollFrame = .{},
    failure: ?anyerror = null,

    pub fn init(
        window: *Window,
        connection: *Connection,
        options: Options,
        callbacks: Callbacks,
        output: ?*wl.Output,
    ) !void {
        window.* = .{
            .connection = connection,
            .loop = connection.loop,
            .callbacks = callbacks,
            .output = output,
            .scale_num = connection.scaleFor(output),
        };
        const compositor = connection.compositor orelse return error.MissingWaylandCompositor;
        const layer_shell = connection.layer_shell orelse return error.MissingWaylandLayerShell;
        try window.surface.init(.{
            .compositor = compositor,
            .viewporter = connection.viewporter,
            .fractional_scale = connection.fractional_scale,
            .scale_num = window.scale_num,
        });
        errdefer window.surface.deinit();
        const layer = try layer_shell.getLayerSurface(
            window.surface.surface,
            output,
            options.layer.protocol(),
            options.namespace,
        );
        window.layer = layer;
        errdefer layer.destroy();
        window.surface.on_scale_ctx = window;
        window.surface.on_scale = onScale;
        window.surface.on_frame_ctx = window.loop;
        window.surface.on_frame = onFrame;
        layer.setListener(*Window, onLayer, window);
        window.mapped = true;
        window.applyOptions(options);
        try connection.register(window);
    }

    pub fn initToplevel(
        window: *Window,
        connection: *Connection,
        options: Options,
        callbacks: Callbacks,
        output: ?*wl.Output,
    ) !void {
        const init_w: i32 = if (options.width > 0) @intCast(options.width) else 960;
        const init_h: i32 = if (options.height > 0) @intCast(options.height) else 640;
        window.* = .{
            .connection = connection,
            .loop = connection.loop,
            .callbacks = callbacks,
            .output = output,
            .scale_num = connection.scaleFor(output),
            .kind = .toplevel,
            .requested_width = init_w,
            .requested_height = init_h,
        };
        const compositor = connection.compositor orelse return error.MissingWaylandCompositor;
        const wm_base = connection.wm_base orelse return error.MissingWaylandXdgWmBase;
        try window.surface.init(.{
            .compositor = compositor,
            .viewporter = connection.viewporter,
            .fractional_scale = connection.fractional_scale,
            .scale_num = window.scale_num,
        });
        errdefer window.surface.deinit();

        const xdg_surface = try wm_base.getXdgSurface(window.surface.surface);
        window.xdg_surface = xdg_surface;
        errdefer {
            xdg_surface.destroy();
            window.xdg_surface = null;
        }
        xdg_surface.setListener(*Window, onXdgSurface, window);

        const toplevel = try xdg_surface.getToplevel();
        window.xdg_toplevel = toplevel;
        errdefer {
            toplevel.destroy();
            window.xdg_toplevel = null;
        }
        toplevel.setListener(*Window, onToplevel, window);
        toplevel.setTitle(options.title);
        toplevel.setAppId(options.app_id);
        if (options.min_width > 0 or options.min_height > 0) {
            toplevel.setMinSize(options.min_width, options.min_height);
        }
        if (options.max_width > 0 or options.max_height > 0) {
            toplevel.setMaxSize(options.max_width, options.max_height);
        }

        window.surface.on_scale_ctx = window;
        window.surface.on_scale = onScale;
        window.surface.on_frame_ctx = window.loop;
        window.surface.on_frame = onFrame;
        window.mapped = true;
        window.surface.surface.commit();
        try connection.register(window);
    }

    pub fn startMove(window: *Window) void {
        if (window.kind != .toplevel) return;
        const toplevel = window.xdg_toplevel orelse return;
        const seat = window.connection.seat orelse return;
        if (window.connection.serial == 0) return;
        toplevel.move(seat, window.connection.serial);
    }

    pub fn initPopup(
        window: *Window,
        connection: *Connection,
        options: Options,
        callbacks: Callbacks,
        scale_num: u32,
    ) !void {
        window.* = .{
            .connection = connection,
            .loop = connection.loop,
            .callbacks = callbacks,
            .scale_num = scale_num,
            .kind = .popup,
            .requested_width = @intCast(options.width),
            .requested_height = @intCast(options.height),
            .configured = false,
        };
        if (window.requested_width <= 0 or window.requested_height <= 0) {
            return error.InvalidWindowSize;
        }
    }

    pub fn showPopup(
        window: *Window,
        parent: *zwlr.LayerSurfaceV1,
        placement: Placement,
    ) !void {
        if (window.xdg_popup != null) return;
        const connection = window.connection;
        const wm_base = connection.wm_base orelse return error.MissingWaylandXdgWmBase;
        const seat = connection.seat orelse return error.MissingWaylandSeat;
        const compositor = connection.compositor orelse return error.MissingWaylandCompositor;

        try window.surface.init(.{
            .compositor = compositor,
            .viewporter = connection.viewporter,
            .fractional_scale = connection.fractional_scale,
            .scale_num = window.scale_num,
        });
        window.mapped = true;
        errdefer window.hidePopup();

        window.surface.on_scale_ctx = window;
        window.surface.on_scale = onScale;
        window.surface.on_frame_ctx = window.loop;
        window.surface.on_frame = onFrame;

        const anchor = placement.anchor;
        if (anchor.width <= 0 or anchor.height <= 0) return error.InvalidPopupAnchor;
        const positioner = try wm_base.createPositioner();
        defer positioner.destroy();
        positioner.setSize(window.requested_width, window.requested_height);
        positioner.setAnchorRect(anchor.x, anchor.y, anchor.width, anchor.height);
        switch (placement.alignment) {
            .left => {
                positioner.setAnchor(.bottom_left);
                positioner.setGravity(.bottom_right);
            },
            .right => {
                positioner.setAnchor(.bottom_right);
                positioner.setGravity(.bottom_left);
            },
        }
        positioner.setConstraintAdjustment(.{
            .slide_x = true,
            .slide_y = true,
            .flip_x = true,
            .flip_y = true,
        });

        const xdg_surface = try wm_base.getXdgSurface(window.surface.surface);
        window.xdg_surface = xdg_surface;
        xdg_surface.setListener(*Window, onXdgSurface, window);
        const popup = try xdg_surface.getPopup(null, positioner);
        window.xdg_popup = popup;
        popup.setListener(*Window, onPopup, window);
        parent.getPopup(popup);
        if (placement.serial != 0) popup.grab(seat, placement.serial);

        window.width = 0;
        window.height = 0;
        window.configured = false;
        window.popup_done = false;
        window.surface.surface.commit();
        try connection.register(window);
    }

    pub fn hidePopup(window: *Window) void {
        if (window.kind != .popup) return;
        window.connection.unregister(window);
        if (window.xdg_popup) |popup| {
            popup.destroy();
            window.xdg_popup = null;
        }
        if (window.xdg_surface) |surface| {
            surface.destroy();
            window.xdg_surface = null;
        }
        if (window.mapped) {
            window.surface.deinit();
            window.mapped = false;
        }
        window.width = 0;
        window.height = 0;
        window.configured = false;
        window.popup_done = false;
    }

    pub fn applyOptions(window: *Window, options: Options) void {
        if (window.kind == .popup) {
            if (options.width > 0) window.requested_width = @intCast(options.width);
            if (options.height > 0) window.requested_height = @intCast(options.height);
            return;
        }
        if (window.kind == .toplevel) {
            const toplevel = window.xdg_toplevel orelse return;
            toplevel.setTitle(options.title);
            toplevel.setMinSize(options.min_width, options.min_height);
            toplevel.setMaxSize(options.max_width, options.max_height);
            window.surface.surface.commit();
            return;
        }
        const layer = window.layer.?;
        window.requested_width = @intCast(options.width);
        window.requested_height = @intCast(options.height);
        layer.setAnchor(.{
            .top = options.anchor.top,
            .bottom = options.anchor.bottom,
            .left = options.anchor.left,
            .right = options.anchor.right,
        });
        layer.setSize(options.width, options.height);
        layer.setMargin(
            options.margins.top,
            options.margins.right,
            options.margins.bottom,
            options.margins.left,
        );
        layer.setExclusiveZone(options.exclusive_zone);
        layer.setKeyboardInteractivity(switch (options.keyboard) {
            .none => .none,
            .on_demand => .on_demand,
            .exclusive => .exclusive,
        });
        window.setInput(options.input);
        window.surface.surface.commit();
    }

    fn setInput(window: *Window, input: Input) void {
        const surface = window.surface.surface;
        switch (input) {
            .full => surface.setInputRegion(null),
            .none => {
                const compositor = window.connection.compositor orelse return;
                const region = compositor.createRegion() catch |err| {
                    std.log.warn("window: input region failed: {t}", .{err});
                    return;
                };
                defer region.destroy();
                surface.setInputRegion(region);
            },
        }
    }

    pub fn deinit(window: *Window) void {
        if (window.kind == .popup) {
            window.hidePopup();
            return;
        }
        window.connection.unregister(window);
        if (window.kind == .toplevel) {
            if (window.xdg_toplevel) |toplevel| {
                toplevel.destroy();
                window.xdg_toplevel = null;
            }
            if (window.xdg_surface) |surface| {
                surface.destroy();
                window.xdg_surface = null;
            }
            if (window.mapped) {
                window.surface.deinit();
                window.mapped = false;
            }
            return;
        }
        if (window.layer) |layer| {
            layer.destroy();
            window.layer = null;
            window.surface.deinit();
            window.mapped = false;
        }
    }

    pub fn invalidate(window: *Window) void {
        if (!window.mapped) return;
        window.surface.dirty = true;
        window.loop.wake();
    }

    pub fn movePointer(window: *Window, position: ?Position) void {
        const previous = window.position;
        window.position = position;
        if (position == null) window.scroll = .{};
        window.callbacks.motion(window.callbacks.context, previous, position);
    }

    pub fn keyboardKey(window: *Window, name: []const u8, text: []const u8, mods: Modifiers) void {
        window.callbacks.key(window.callbacks.context, name, text, mods);
    }

    pub fn keyboardLeave(window: *Window) void {
        if (window.callbacks.keyboard_leave) |cb| cb(window.callbacks.context);
    }

    pub fn pointerButton(window: *Window, button: u32, down: bool, position: Position) void {
        window.callbacks.button(window.callbacks.context, button, down, position);
    }

    pub fn pointerAxis(window: *Window, axis: wl.Pointer.Axis, value: f64, discrete: ?i32) void {
        const target: *ScrollAxis = switch (axis) {
            .vertical_scroll => &window.scroll.vertical,
            .horizontal_scroll => &window.scroll.horizontal,
            _ => return,
        };
        target.distance += value;
        if (discrete) |steps| {
            target.discrete = (target.discrete orelse 0) + @as(f64, @floatFromInt(steps));
        }
    }

    pub fn pointerFrame(window: *Window) void {
        const delta = window.scroll.take();
        const position = window.position orelse return;
        if (delta.dx != 0 or delta.dy != 0) {
            window.callbacks.scroll(window.callbacks.context, position, delta.dy, delta.dx);
        }
    }

    fn notifyResize(window: *Window, prev_w: i32, prev_h: i32) void {
        if (window.width <= 0 or window.height <= 0) return;
        if (window.width == prev_w and window.height == prev_h) return;
        if (window.callbacks.resize) |cb| cb(window.callbacks.context, window.width, window.height);
    }

    fn onLayer(
        layer: *zwlr.LayerSurfaceV1,
        event: zwlr.LayerSurfaceV1.Event,
        window: *Window,
    ) void {
        switch (event) {
            .configure => |configure| {
                layer.ackConfigure(configure.serial);
                const size_max = std.math.maxInt(i32);
                if (configure.width > size_max or configure.height > size_max) {
                    window.failure = error.InvalidWindowSize;
                    window.loop.stop();
                    return;
                }
                const resolved_w: i32 = if (configure.width != 0)
                    @intCast(configure.width)
                else if (window.width > 0)
                    window.width
                else
                    window.requested_width;
                const resolved_h: i32 = if (configure.height != 0)
                    @intCast(configure.height)
                else if (window.height > 0)
                    window.height
                else
                    window.requested_height;
                if (resolved_w <= 0 or resolved_h <= 0) {
                    window.failure = error.InvalidWindowSize;
                    window.loop.stop();
                    return;
                }
                const prev_w = window.width;
                const prev_h = window.height;
                window.width = resolved_w;
                window.height = resolved_h;
                window.configured = true;
                window.notifyResize(prev_w, prev_h);
                window.invalidate();
            },
            .closed => {
                window.closed = true;
                window.loop.wake();
            },
        }
    }

    fn onXdgSurface(
        surface: *xdg.Surface,
        event: xdg.Surface.Event,
        window: *Window,
    ) void {
        switch (event) {
            .configure => |configure| {
                surface.ackConfigure(configure.serial);
                if (window.width > 0 and window.height > 0) {
                    surface.setWindowGeometry(0, 0, window.width, window.height);
                }
                window.invalidate();
            },
        }
    }

    fn onToplevel(_: *xdg.Toplevel, event: xdg.Toplevel.Event, window: *Window) void {
        switch (event) {
            .configure => |configure| {
                const prev_w = window.width;
                const prev_h = window.height;
                window.width = if (configure.width > 0)
                    configure.width
                else
                    window.requested_width;
                window.height = if (configure.height > 0)
                    configure.height
                else
                    window.requested_height;
                window.configured = true;
                window.notifyResize(prev_w, prev_h);
                window.invalidate();
            },
            .close => {
                window.closed = true;
                window.loop.wake();
            },
        }
    }

    fn onPopup(_: *xdg.Popup, event: xdg.Popup.Event, window: *Window) void {
        switch (event) {
            .configure => |configure| {
                if (configure.width <= 0 or configure.height <= 0) {
                    window.failure = error.InvalidWindowSize;
                    window.loop.stop();
                    return;
                }
                const prev_w = window.width;
                const prev_h = window.height;
                window.width = configure.width;
                window.height = configure.height;
                window.configured = true;
                if (window.xdg_surface) |surface| {
                    surface.setWindowGeometry(0, 0, configure.width, configure.height);
                }
                window.notifyResize(prev_w, prev_h);
                window.invalidate();
            },
            .popup_done => {
                window.popup_done = true;
                window.configured = false;
                window.connection.unregister(window);
                window.loop.wake();
            },
        }
    }

    fn onScale(context: ?*anyopaque) void {
        const window: *Window = @ptrCast(@alignCast(context.?));
        window.scale_num = window.surface.scale_num;
        window.connection.setOutputScale(window.output, window.scale_num);
        if (window.callbacks.scale) |cb| cb(window.callbacks.context, window.scale_num);
        window.invalidate();
    }

    fn onFrame(context: ?*anyopaque) void {
        const loop: *reactor.Loop = @ptrCast(@alignCast(context.?));
        loop.wake();
    }
};

test "wheel frames use discrete steps once and preserve fractional touchpad distance" {
    var scroll: ScrollAxis = .{ .distance = 15, .discrete = 2 };
    try std.testing.expectEqual(@as(f64, -2), scroll.take());
    try std.testing.expectEqual(@as(f64, 0), scroll.take());
    scroll.distance = -2.5;
    try std.testing.expectEqual(@as(f64, 0.25), scroll.take());
}

const KeySeen = struct {
    name: []const u8 = "",
    text: []const u8 = "",
    ctrl: bool = false,

    fn key(context: *anyopaque, name: []const u8, text: []const u8, mods: Modifiers) void {
        const seen: *KeySeen = @ptrCast(@alignCast(context));
        seen.* = .{ .name = name, .text = text, .ctrl = mods.ctrl };
    }
};

test "key events reach the window callback with modifiers" {
    const noop = struct {
        fn button(_: *anyopaque, _: u32, _: bool, _: Position) void {}
        fn motion(_: *anyopaque, _: ?Position, _: ?Position) void {}
        fn scroll(_: *anyopaque, _: Position, _: f64, _: f64) void {}
    };
    var seen: KeySeen = .{};
    var window: Window = .{
        .connection = undefined,
        .loop = undefined,
        .callbacks = .{
            .context = &seen,
            .button = noop.button,
            .motion = noop.motion,
            .scroll = noop.scroll,
            .key = KeySeen.key,
        },
    };
    window.keyboardKey("c", "", .{ .ctrl = true });
    try std.testing.expectEqualStrings("c", seen.name);
    try std.testing.expect(seen.ctrl);
}

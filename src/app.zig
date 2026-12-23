const std = @import("std");
const c = @import("native");
const reactor = @import("runtime/loop.zig");
const rt_mod = @import("runtime/runtime.zig");
const Runtime = rt_mod.Runtime;
const windows_max = @import("ui/manager.zig").windows_max;
const platform = @import("platform/window.zig");
const wayland = @import("platform/wayland.zig");
const Connection = wayland.Connection;
const outputs_max = wayland.outputs_max;
const Inotify = @import("sys/inotify.zig").Inotify;

pub const RunOptions = struct {
    script_path: []const u8,
    hot_reload: bool = true,
};

pub fn run(allocator: std.mem.Allocator, io: std.Io, options: RunOptions) !void {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = true });
    defer loop.deinit();

    var connection: Connection = undefined;
    try connection.init(&loop, allocator);
    defer connection.deinit();

    var output_names: [outputs_max][]const u8 = undefined;
    var output_scales: [outputs_max]u32 = undefined;
    const outputs = connection.outputNames(&output_names);
    const scales = connection.outputScales(&output_scales);

    const rt = try Runtime.create(
        allocator,
        io,
        &loop,
        options.script_path,
        outputs,
        scales,
        connection.scaleFor(null),
        @ptrCast(connection.display),
        &connection,
    );

    var app: App = .{
        .io = io,
        .rt = rt,
        .path = options.script_path,
        .connection = &connection,
    };
    defer app.rt.destroy();
    defer connection.hotkeys.clearAll();
    // Release GPU-imported DMA-BUF textures before destroying the WebGPU device.
    defer connection.capture.stopStreaming();
    try app.syncWindows();
    defer app.destroyWindows();

    const watcher = if (options.hot_reload)
        app.watch() catch |err| blk: {
            std.log.warn("script reload unavailable: {t}", .{err});
            break :blk null;
        }
    else
        null;
    defer if (watcher) |handle| {
        loop.removeFd(handle);
        app.inotify.deinit();
    };

    try loop.run(&app, App.beforeWait, App.afterWait);
    if (app.failure) |err| return err;
    if (app.connection.failure) |err| return err;
    for (app.slots) |maybe| {
        const slot = maybe orelse continue;
        if (slot.window.failure) |err| return err;
    }
}

pub fn checkScript(allocator: std.mem.Allocator, io: std.Io, script_path: []const u8) !void {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(allocator, io, &loop, 120);
    defer rt.deinit();
    rt.windows.setOutputs(&.{}, &.{});
    try rt.loadFile(script_path);
}

fn monotonicSeconds() f64 {
    var ts: c.struct_timespec = undefined;
    if (c.clock_gettime(c.CLOCK_MONOTONIC, &ts) != 0) return 0;
    return @as(f64, @floatFromInt(ts.tv_sec)) +
        @as(f64, @floatFromInt(ts.tv_nsec)) / 1_000_000_000.0;
}

const Slot = struct {
    app: *App,
    index: usize,
    window: platform.Window = undefined,
    down: bool = false,

    fn onButton(context: ?*anyopaque, button: u32, down: bool, position: platform.Position) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        if (button == 0x110) slot.down = down;
        if (down) {
            slot.app.rt.windows.onPress(slot.index, button, position);
        } else {
            slot.app.rt.windows.onRelease(slot.index, button, position);
        }
    }

    fn onMotion(context: ?*anyopaque, _: ?platform.Position, after: ?platform.Position) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        const position = after orelse {
            slot.app.rt.windows.pointer = null;
            slot.down = false;
            slot.app.rt.windows.onLeave(slot.index);
            return;
        };
        slot.app.rt.windows.pointer = position;
        slot.app.rt.windows.onMove(slot.index, position);
        if (slot.down) slot.app.rt.windows.onDrag(slot.index, position);
    }

    fn onKey(context: ?*anyopaque, name: []const u8, text: []const u8, mods: platform.Modifiers) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        slot.app.rt.windows.onKey(slot.index, name, text, mods);
    }

    fn onKeyboardLeave(context: ?*anyopaque) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        if (slot.window.kind == .layer) {
            slot.app.rt.windows.onDismiss(slot.index);
        }
    }

    fn onScroll(context: ?*anyopaque, _: platform.Position, dy: f64, dx: f64) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        if (dy == 0 and dx == 0) return;
        slot.app.rt.windows.onScroll(slot.index, dy, dx);
    }

    fn onResize(context: ?*anyopaque, width: i32, height: i32) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        slot.app.rt.windows.onResize(slot.index, width, height);
    }

    fn onScale(context: ?*anyopaque, scale_num: u32) void {
        const slot: *Slot = @ptrCast(@alignCast(context.?));
        slot.app.rt.windows.onScale(slot.index, scale_num);
    }
};

const App = struct {
    io: std.Io,
    rt: *Runtime,
    path: []const u8,
    connection: *Connection,
    slots: [windows_max]?*Slot = @splat(null),
    inotify: Inotify = .{},
    reload_pending: bool = false,
    failure: ?anyerror = null,

    fn syncWindows(app: *App) !void {
        const allocator = app.rt.allocator;
        for (0..app.rt.windows.count) |index| {
            const ui_win = &app.rt.windows.windows[index];
            if (!ui_win.active) {
                if (app.slots[index]) |slot| {
                    slot.window.deinit();
                    allocator.destroy(slot);
                    app.slots[index] = null;
                }
                continue;
            }
            if (app.slots[index]) |slot| {
                if (ui_win.surface != null or ui_win.popup != null) {
                    if (ui_win.options_dirty) {
                        slot.window.applyOptions(ui_win.options);
                        ui_win.options_dirty = false;
                    }
                    continue;
                }
                slot.window.deinit();
                allocator.destroy(slot);
                app.slots[index] = null;
            }

            const slot = try allocator.create(Slot);
            errdefer allocator.destroy(slot);
            slot.* = .{ .app = app, .index = index };
            const callbacks: platform.Callbacks = .{
                .context = slot,
                .button = Slot.onButton,
                .motion = Slot.onMotion,
                .scroll = Slot.onScroll,
                .key = Slot.onKey,
                .keyboard_leave = Slot.onKeyboardLeave,
                .resize = Slot.onResize,
                .scale = Slot.onScale,
            };
            if (ui_win.popup) |_| {
                try slot.window.initPopup(
                    app.connection,
                    ui_win.options,
                    callbacks,
                    ui_win.scale_num,
                );
                ui_win.surface = null;
            } else if (ui_win.options.kind == .toplevel) {
                const output = if (ui_win.options.output) |name|
                    app.connection.findOutput(name)
                else
                    null;
                try slot.window.initToplevel(app.connection, ui_win.options, callbacks, output);
                ui_win.surface = @ptrCast(slot.window.surface.surface);
            } else {
                const output = if (ui_win.options.output) |name|
                    app.connection.findOutput(name)
                else
                    null;
                try slot.window.init(app.connection, ui_win.options, callbacks, output);
                ui_win.surface = @ptrCast(slot.window.surface.surface);
            }
            ui_win.options_dirty = false;
            slot.window.invalidate();
            app.slots[index] = slot;
        }
    }

    fn destroyWindows(app: *App) void {
        const allocator = app.rt.allocator;
        for (&app.slots) |*maybe| {
            const slot = maybe.* orelse continue;
            if (slot.index < app.rt.windows.count and app.rt.windows.windows[slot.index].active) {
                app.rt.windows.windows[slot.index].close();
            }
            slot.window.deinit();
            allocator.destroy(slot);
            maybe.* = null;
        }
    }

    fn watch(app: *App) !reactor.Handle {
        app.inotify = try Inotify.init();
        errdefer app.inotify.deinit();
        try app.addWatches();
        return app.rt.loop.addFd(app.inotify.fd, std.os.linux.EPOLL.IN, app, onScriptChange);
    }

    fn addWatches(app: *App) !void {
        _ = try app.inotify.addDir(std.fs.path.dirname(app.path) orelse ".");
        for (app.rt.modulePaths()) |path| {
            const dir = std.fs.path.dirname(path) orelse continue;
            _ = app.inotify.addDir(dir) catch continue;
        }
    }

    fn onScriptChange(context: ?*anyopaque, _: c_int, _: u32) void {
        const app: *App = @ptrCast(@alignCast(context.?));
        const State = struct {
            changed: bool = false,
            fn handle(state: *@This(), _: i32, name: []const u8) void {
                if (std.mem.endsWith(u8, name, ".luau")) state.changed = true;
            }
        };
        var st: State = .{};
        app.inotify.drain(&st, State.handle);
        if (st.changed) app.reload_pending = true;
    }

    fn reload(app: *App) void {
        const prev = app.rt;
        const alloc = prev.allocator;
        var output_names: [outputs_max][]const u8 = undefined;
        var output_scales: [outputs_max]u32 = undefined;
        const outputs = app.connection.outputNames(&output_names);
        const scales = app.connection.outputScales(&output_scales);

        const next = Runtime.create(
            alloc,
            app.io,
            prev.loop,
            app.path,
            outputs,
            scales,
            app.connection.scaleFor(null),
            @ptrCast(app.connection.display),
            null,
        ) catch |err| {
            std.log.warn("script reload rejected: {t}", .{err});
            return;
        };
        app.connection.hotkeys.clearAll();
        app.destroyWindows();
        prev.destroy();
        next.windows.wayland_conn = app.connection;
        app.rt = next;
        app.syncWindows() catch |err| {
            app.failure = err;
            return;
        };
        app.addWatches() catch {};
    }

    fn beforeWait(context: ?*anyopaque) bool {
        const app: *App = @ptrCast(@alignCast(context.?));
        return app.update() catch |err| {
            app.failure = err;
            return false;
        };
    }

    fn afterWait(context: ?*anyopaque) bool {
        const app: *App = @ptrCast(@alignCast(context.?));
        app.connection.cancelRead();
        return true;
    }

    fn syncPopups(app: *App) void {
        for (0..app.rt.windows.count) |index| {
            const slot = app.slots[index] orelse continue;
            const ui_win = &app.rt.windows.windows[index];
            const request = app.rt.windows.takePopup(index);
            if (request == null and slot.window.kind == .popup and slot.window.popup_done) {
                if (ui_win.surface_target) |*target| target.deinit();
                ui_win.surface_target = null;
                ui_win.surface = null;
                slot.window.hidePopup();
                app.rt.windows.onDismiss(index);
                continue;
            }
            const action = request orelse continue;
            switch (action) {
                .show => |anchor| {
                    const info = ui_win.popup orelse continue;
                    const parent_slot = app.slots[info.parent] orelse continue;
                    const parent = parent_slot.window.layer orelse continue;
                    if (ui_win.surface_target) |*target| target.deinit();
                    ui_win.surface_target = null;
                    ui_win.surface = null;
                    // Destroy the prior wl_surface before creating a new swapchain;
                    // NVIDIA WSI rejects attaching a second drm_syncobj to the same surface.
                    slot.window.hidePopup();
                    slot.window.showPopup(parent, .{
                        .anchor = anchor,
                        .serial = app.connection.serial,
                        .alignment = info.alignment,
                    }) catch |err| {
                        std.log.warn("popup {d}: {t}", .{ index, err });
                        continue;
                    };
                    ui_win.surface = @ptrCast(slot.window.surface.surface);
                    ui_win.dirty = true;
                },
                .hide => {
                    if (ui_win.surface_target) |*target| target.deinit();
                    ui_win.surface_target = null;
                    ui_win.surface = null;
                    slot.window.hidePopup();
                },
            }
        }
    }

    fn update(app: *App) !bool {
        if (app.connection.outputs_dirty) {
            app.connection.outputs_dirty = false;
            app.connection.probeOutputScales();
            var output_names: [outputs_max][]const u8 = undefined;
            var output_scales: [outputs_max]u32 = undefined;
            const outputs = app.connection.outputNames(&output_names);
            const scales = app.connection.outputScales(&output_scales);
            app.rt.windows.setOutputs(outputs, scales);
            app.rt.windows.notifyOutputsChanged();
        }
        if (app.connection.wm.dirty) {
            app.connection.wm.dirty = false;
            app.rt.windows.notifyWlWmChanged();
        }
        if (app.connection.capture.dirty) {
            app.connection.capture.dirty = false;
            app.rt.windows.notifyWlCaptureChanged();
        }
        if (app.connection.hotkeys.dirty) {
            app.rt.windows.pumpHotkeys();
        }
        app.rt.windows.pumpImages();
        if (app.reload_pending) {
            app.reload_pending = false;
            app.reload();
        }
        app.rt.pump();
        if (app.rt.windows.pending_cursor) |shape| {
            app.rt.windows.pending_cursor = null;
            app.connection.setCursorShape(shape);
        }
        if (app.rt.windows.window_dirty) {
            app.rt.windows.window_dirty = false;
            try app.syncWindows();
        }
        app.syncPopups();
        if (app.rt.windows.window_dirty) {
            app.rt.windows.window_dirty = false;
            try app.syncWindows();
        }

        var rendered_any = false;
        for (&app.slots) |*maybe| {
            const slot = maybe.* orelse continue;
            if (app.rt.windows.takeMove(slot.index)) {
                slot.window.startMove();
            }
            if (slot.window.closed) {
                const idx = slot.index;
                app.rt.windows.onClose(idx);
                if (idx < app.rt.windows.count and app.rt.windows.windows[idx].active) {
                    app.rt.windows.deleteWindow(idx);
                }
                slot.window.deinit();
                app.rt.allocator.destroy(slot);
                maybe.* = null;
                continue;
            }
            if (!slot.window.mapped or !slot.window.configured) continue;

            const has_frame_cb = app.rt.windows.hasFrameCallback(slot.index);
            const has_backdrop = app.rt.windows.hasBackdrop(slot.index);
            if (has_frame_cb and slot.window.surface.frame_cb == null) {
                app.rt.windows.onFrame(slot.index, monotonicSeconds());
            }
            const animated = (has_frame_cb or has_backdrop) and slot.window.surface.frame_cb == null;
            const should_paint = app.rt.windows.needsPaint(slot.index) or animated;
            if (should_paint and slot.window.surface.frame_cb == null) {
                const lw = if (slot.window.width > 0)
                    slot.window.width
                else
                    slot.window.requested_width;
                const lh = if (slot.window.height > 0)
                    slot.window.height
                else
                    slot.window.requested_height;
                if (lw > 0 and lh > 0) {
                    const scale = slot.window.surface.scaleFactor();
                    const pw: u32 = @intFromFloat(@max(@round(@as(f64, @floatFromInt(lw)) * scale), 1.0));
                    const ph: u32 = @intFromFloat(@max(@round(@as(f64, @floatFromInt(lh)) * scale), 1.0));
                    if (slot.window.surface.viewport) |vp| {
                        vp.setDestination(lw, lh);
                    }
                    // Pace commits to compositor frame callbacks so high-rate input cannot queue GPU frames.
                    slot.window.surface.requestFrame();
                    if (app.rt.windows.renderGpu(slot.index, pw, ph)) {
                        rendered_any = true;
                    } else |err| {
                        std.log.err("render failed: {t}", .{err});
                    }
                }
            }
        }
        if (rendered_any) {
            app.connection.capture.commitRenderedPreviews();
        }
        app.connection.capture.pumpStreaming();
        return app.connection.beforeWait();
    }
};

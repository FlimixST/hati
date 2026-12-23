const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const wp = client.wp;
const xdg = client.xdg;
const ext = client.ext;
const hyprland = client.hyprland;
const xx = client.xx;
const zwlr = client.zwlr;
const zwp = client.zwp;
const reactor = @import("../runtime/loop.zig");
const xkb = @import("xkbcommon");
const linux = std.os.linux;
const Window = @import("window.zig").Window;
const WmTracker = @import("wm_tracker.zig").WmTracker;
const ToplevelCapture = @import("capture.zig").ToplevelCapture;
const output_capture = @import("output_capture.zig");
const Hotkeys = @import("hotkeys.zig").Hotkeys;

pub const CapturedImage = output_capture.CapturedImage;

pub const Position = struct { x: f64, y: f64 };
pub const Modifiers = packed struct(u8) {
    shift: bool = false,
    ctrl: bool = false,
    alt: bool = false,
    super: bool = false,
    _pad: u4 = 0,
};

pub const windows_max = 64;
pub const outputs_max = 8;

pub const Output = struct {
    handle: ?*wl.Output = null,
    global: u32 = 0,
    version: u32 = 0,
    length: u8 = 0,
    name: [64]u8 = @splat(0),
    model_len: u8 = 0,
    model: [64]u8 = @splat(0),
    x: i32 = 0,
    y: i32 = 0,
    width: i32 = 1920,
    height: i32 = 1080,
    scale_num: u32 = 120,

    pub fn label(output: *const Output) []const u8 {
        return output.name[0..output.length];
    }

    pub fn modelName(output: *const Output) []const u8 {
        return output.model[0..output.model_len];
    }
};

const OutputContext = struct {
    connection: *Connection,
    output: *Output,
};

const ScaleProbe = struct {
    scale_num: u32 = 120,

    fn onPreferredScale(
        _: *wp.FractionalScaleV1,
        event: wp.FractionalScaleV1.Event,
        probe: *ScaleProbe,
    ) void {
        switch (event) {
            .preferred_scale => |ev| {
                if (ev.scale != 0) probe.scale_num = ev.scale;
            },
        }
    }
};

/// One Wayland connection shared by every layer surface of a shell.
pub const Connection = struct {
    gpa: std.mem.Allocator = undefined,
    loop: *reactor.Loop,
    display: *wl.Display,
    registry: ?*wl.Registry = null,
    watcher: ?reactor.Handle = null,
    compositor: ?*wl.Compositor = null,
    shm: ?*wl.Shm = null,
    dmabuf: ?*zwp.LinuxDmabufV1 = null,
    output_source_mgr: ?*ext.OutputImageCaptureSourceManagerV1 = null,
    layer_shell: ?*zwlr.LayerShellV1 = null,
    wm_base: ?*xdg.WmBase = null,
    viewporter: ?*wp.Viewporter = null,
    fractional_scale: ?*wp.FractionalScaleManagerV1 = null,
    cursor_shape_mgr: ?*wp.CursorShapeManagerV1 = null,
    cursor_device: ?*wp.CursorShapeDeviceV1 = null,
    data_device_manager: ?*wl.DataDeviceManager = null,
    data_device: ?*wl.DataDevice = null,
    pending_offer: ?*wl.DataOffer = null,
    pending_offer_mime: ?[*:0]const u8 = null,
    clipboard_offer: ?*wl.DataOffer = null,
    clipboard_offer_mime: ?[*:0]const u8 = null,
    clipboard_source: ?*wl.DataSource = null,
    clipboard_data: []u8 = &.{},
    clipboard_is_image: bool = false,
    seat: ?*wl.Seat = null,
    pointer: ?*wl.Pointer = null,
    keyboard: ?*wl.Keyboard = null,
    keyboard_context: ?*xkb.Context = null,
    keymap: ?*xkb.Keymap = null,
    keyboard_state: ?*xkb.State = null,
    keyboard_focus: ?*Window = null,
    repeat_rate: i32 = 25,
    repeat_delay: i32 = 400,
    repeat_timer: ?reactor.Timer = null,
    capture_retry_timer: ?reactor.Timer = null,
    repeat_code: ?u32 = null,
    repeat_name_buf: [64]u8 = @splat(0),
    repeat_name_len: usize = 0,
    repeat_text_buf: [64]u8 = @splat(0),
    repeat_text_len: usize = 0,
    outputs: [outputs_max]Output = @splat(.{}),
    output_contexts: [outputs_max]OutputContext = @splat(.{
        .connection = undefined,
        .output = undefined,
    }),
    default_scale_num: u32 = 120,
    scale_dirty: bool = false,
    outputs_dirty: bool = false,
    ready: bool = false,
    serial: u32 = 0,
    pointer_enter_serial: u32 = 0,
    active: ?*Window = null,
    targets: [windows_max]?*Window = @splat(null),
    wm: WmTracker = .{},
    capture: ToplevelCapture = .{},
    hotkeys: Hotkeys = .{},
    prepared: bool = false,
    failure: ?anyerror = null,

    pub fn init(connection: *Connection, loop: *reactor.Loop, gpa: std.mem.Allocator) !void {
        connection.* = .{
            .gpa = gpa,
            .loop = loop,
            .display = try wl.Display.connect(null),
        };
        connection.capture.init(gpa);
        errdefer connection.deinit();
        const registry = try connection.display.getRegistry();
        connection.registry = registry;
        registry.setListener(*Connection, onRegistry, connection);
        if (connection.display.roundtrip() != .SUCCESS) return error.WaylandRoundtripFailed;
        if (connection.compositor == null) return error.MissingWaylandCompositor;
        if (connection.layer_shell == null) return error.MissingWaylandLayerShell;
        if (connection.display.roundtrip() != .SUCCESS) return error.WaylandRoundtripFailed;
        connection.probeScale();
        connection.probeOutputScales();
        connection.ready = true;
        connection.watcher = try loop.addFd(
            connection.display.getFd(),
            linux.EPOLL.IN,
            connection,
            onFd,
        );
    }

    fn probeScale(connection: *Connection) void {
        const manager = connection.fractional_scale orelse return;
        const compositor = connection.compositor orelse return;
        const surface = compositor.createSurface() catch return;
        defer surface.destroy();
        const scale = manager.getFractionalScale(surface) catch return;
        defer scale.destroy();
        scale.setListener(*Connection, onProbeScale, connection);
        _ = connection.display.roundtrip();
    }

    pub fn probeOutputScales(connection: *Connection) void {
        const manager = connection.fractional_scale orelse return;
        const compositor = connection.compositor orelse return;
        const layer_shell = connection.layer_shell orelse return;
        for (&connection.outputs) |*output| {
            const handle = output.handle orelse continue;
            const surface = compositor.createSurface() catch continue;
            const scale = manager.getFractionalScale(surface) catch {
                surface.destroy();
                continue;
            };
            var probe: ScaleProbe = .{};
            scale.setListener(*ScaleProbe, ScaleProbe.onPreferredScale, &probe);
            const layer = layer_shell.getLayerSurface(
                surface,
                handle,
                .overlay,
                "hati-probe",
            ) catch {
                scale.destroy();
                surface.destroy();
                continue;
            };
            layer.setAnchor(.{ .top = true, .left = true });
            layer.setSize(1, 1);
            layer.setKeyboardInteractivity(.none);
            surface.commit();
            _ = connection.display.roundtrip();
            output.scale_num = probe.scale_num;
            layer.destroy();
            scale.destroy();
            surface.destroy();
        }
    }

    pub fn deinit(connection: *Connection) void {
        connection.cancelRead();
        if (connection.repeat_timer) |*timer| timer.deinit();
        connection.repeat_timer = null;
        if (connection.capture_retry_timer) |*timer| timer.deinit();
        connection.capture_retry_timer = null;
        connection.repeat_code = null;
        if (connection.watcher) |watcher| connection.loop.removeFd(watcher);
        for (&connection.outputs) |*output| {
            if (output.handle) |handle| {
                if (output.version >= 3) handle.release();
            }
            output.* = .{};
        }
        connection.hotkeys.deinit();
        connection.capture.deinit();
        connection.wm.deinit();
        if (connection.clipboard_source) |src| src.destroy();
        if (connection.clipboard_data.len > 0) {
            connection.gpa.free(connection.clipboard_data);
            connection.clipboard_data = &.{};
        }
        if (connection.clipboard_offer) |offer| offer.destroy();
        if (connection.pending_offer) |offer| offer.destroy();
        if (connection.data_device) |dev| dev.release();
        if (connection.data_device_manager) |mgr| mgr.destroy();
        if (connection.output_source_mgr) |mgr| mgr.destroy();
        if (connection.dmabuf) |dmabuf| dmabuf.destroy();
        if (connection.shm) |shm| shm.destroy();
        if (connection.cursor_device) |dev| dev.destroy();
        if (connection.cursor_shape_mgr) |mgr| mgr.destroy();
        if (connection.keyboard) |keyboard| keyboard.release();
        if (connection.pointer) |pointer| pointer.release();
        if (connection.seat) |seat| seat.release();
        if (connection.keyboard_state) |state| state.unref();
        if (connection.keymap) |keymap| keymap.unref();
        if (connection.keyboard_context) |context| context.unref();
        if (connection.fractional_scale) |manager| manager.destroy();
        if (connection.wm_base) |wm_base| wm_base.destroy();
        if (connection.viewporter) |viewporter| viewporter.destroy();
        if (connection.layer_shell) |layer_shell| layer_shell.destroy();
        if (connection.compositor) |compositor| compositor.destroy();
        if (connection.registry) |registry| registry.destroy();
        connection.display.disconnect();
    }

    pub fn setCursorShape(connection: *Connection, shape: wp.CursorShapeDeviceV1.Shape) void {
        const dev = connection.cursor_device orelse return;
        if (connection.pointer_enter_serial == 0) return;
        dev.setShape(connection.pointer_enter_serial, shape);
    }

    pub fn register(connection: *Connection, window: *Window) !void {
        for (&connection.targets) |*slot| {
            if (slot.* != null) continue;
            slot.* = window;
            return;
        }
        return error.TooManyWindows;
    }

    pub fn unregister(connection: *Connection, window: *Window) void {
        for (&connection.targets) |*slot| {
            if (slot.* == window) slot.* = null;
        }
        if (connection.active == window) connection.active = null;
        if (connection.keyboard_focus == window) {
            connection.stopRepeat();
            connection.keyboard_focus = null;
        }
    }

    fn stopRepeat(connection: *Connection) void {
        connection.repeat_code = null;
        if (connection.repeat_timer) |*timer| {
            timer.disarm() catch {};
        }
    }

    fn startRepeat(connection: *Connection, code: u32, name: []const u8, text: []const u8) void {
        if (connection.repeat_rate <= 0 or connection.repeat_delay < 0) return;
        const km = connection.keymap orelse return;
        if (km.keyRepeats(code) == 0) return;

        const n_len = @min(name.len, connection.repeat_name_buf.len);
        const t_len = @min(text.len, connection.repeat_text_buf.len);
        @memcpy(connection.repeat_name_buf[0..n_len], name[0..n_len]);
        @memcpy(connection.repeat_text_buf[0..t_len], text[0..t_len]);
        connection.repeat_name_len = n_len;
        connection.repeat_text_len = t_len;
        connection.repeat_code = code;

        const delay_ms: u32 = @intCast(@max(1, connection.repeat_delay));
        const interval_ms: u32 = @intCast(@max(1, @divTrunc(1000, connection.repeat_rate)));
        if (connection.repeat_timer) |*timer| {
            timer.arm(delay_ms, interval_ms) catch {};
        } else {
            connection.repeat_timer = connection.loop.addTimer(
                delay_ms,
                interval_ms,
                connection,
                onKeyRepeat,
            ) catch null;
        }
    }

    fn onKeyRepeat(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const connection: *Connection = @ptrCast(@alignCast(ctx.?));
        if (connection.repeat_timer) |*timer| _ = timer.drain();
        if (connection.repeat_code == null) return;
        const window = connection.keyboard_focus orelse {
            connection.stopRepeat();
            return;
        };
        const state = connection.keyboard_state orelse {
            connection.stopRepeat();
            return;
        };
        window.keyboardKey(
            connection.repeat_name_buf[0..connection.repeat_name_len],
            connection.repeat_text_buf[0..connection.repeat_text_len],
            currentModifiers(state),
        );
    }

    fn onCaptureRetryTimer(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const connection: *Connection = @ptrCast(@alignCast(ctx.?));
        if (connection.capture_retry_timer) |*timer| _ = timer.drain();
    }

    fn syncCaptureRetryTimer(connection: *Connection) void {
        const delay_ms = connection.capture.nextRetryDelayMs() orelse {
            if (connection.capture_retry_timer) |*timer| {
                timer.disarm() catch {};
            }
            return;
        };
        if (connection.capture_retry_timer) |*timer| {
            timer.arm(delay_ms, 0) catch {};
        } else {
            connection.capture_retry_timer = connection.loop.addTimer(
                delay_ms,
                0,
                connection,
                onCaptureRetryTimer,
            ) catch null;
        }
    }

    pub fn beforeWait(connection: *Connection) !bool {
        connection.syncCaptureRetryTimer();
        for (0..32) |_| {
            if (connection.display.prepareRead()) {
                connection.prepared = true;
                try connection.flush();
                return true;
            }
            try connection.dispatch();
            if (!connection.loop.running) return false;
        }
        return error.WaylandQueueDidNotDrain;
    }

    pub fn cancelRead(connection: *Connection) void {
        if (!connection.prepared) return;
        connection.display.cancelRead();
        connection.prepared = false;
    }

    fn flush(connection: *Connection) !void {
        const events: u32 = switch (connection.display.flush()) {
            .SUCCESS => linux.EPOLL.IN,
            .AGAIN => linux.EPOLL.IN | linux.EPOLL.OUT,
            else => return error.WaylandDisconnected,
        };
        try connection.loop.modFd(connection.watcher.?, events);
    }

    fn dispatch(connection: *Connection) !void {
        if (connection.display.dispatchPending() != .SUCCESS) return error.WaylandDisconnected;
    }

    fn onFd(context: ?*anyopaque, _: c_int, events: u32) void {
        const connection: *Connection = @ptrCast(@alignCast(context.?));
        connection.handleFd(events) catch |err| {
            connection.failure = err;
            connection.loop.stop();
        };
    }

    fn handleFd(connection: *Connection, events: u32) !void {
        if (events & linux.EPOLL.IN != 0) {
            std.debug.assert(connection.prepared);
            connection.prepared = false;
            if (connection.display.readEvents() != .SUCCESS) return error.WaylandDisconnected;
            try connection.dispatch();
        } else if (events & (linux.EPOLL.HUP | linux.EPOLL.ERR) != 0) {
            return error.WaylandDisconnected;
        }
        if (events & linux.EPOLL.OUT != 0) try connection.flush();
    }

    fn targetFor(connection: *Connection, surface: *wl.Surface) ?*Window {
        for (connection.targets) |maybe| {
            const window = maybe orelse continue;
            if (window.surface.surface == surface) return window;
        }
        return null;
    }

    fn addOutput(connection: *Connection, registry: *wl.Registry, global: anytype) void {
        for (&connection.outputs, 0..) |*slot, index| {
            if (slot.handle != null) continue;
            const version = @min(global.version, 4);
            const handle = registry.bind(global.name, wl.Output, version) catch return;
            slot.* = .{
                .handle = handle,
                .global = global.name,
                .version = version,
            };
            if (std.fmt.bufPrint(slot.name[0..], "output-{d}", .{index})) |text| {
                slot.length = @intCast(text.len);
            } else |_| {
                slot.length = 0;
            }
            connection.output_contexts[index] = .{
                .connection = connection,
                .output = slot,
            };
            handle.setListener(*OutputContext, onOutput, &connection.output_contexts[index]);
            if (connection.ready) connection.outputs_dirty = true;
            return;
        }
    }

    fn removeOutput(connection: *Connection, global_name: u32) void {
        for (&connection.outputs) |*slot| {
            if (slot.handle == null or slot.global != global_name) continue;
            if (slot.version >= 3) slot.handle.?.release();
            slot.* = .{};
            if (connection.ready) connection.outputs_dirty = true;
            return;
        }
    }

    fn onOutput(_: *wl.Output, event: wl.Output.Event, context: *OutputContext) void {
        const slot = context.output;
        switch (event) {
            .name => |named| {
                const text = std.mem.span(named.name);
                const length = @min(text.len, slot.name.len - 1);
                const changed = length != slot.length or !std.mem.eql(u8, slot.name[0..length], text[0..length]);
                @memcpy(slot.name[0..length], text[0..length]);
                slot.name[length] = 0;
                slot.length = @intCast(length);
                if (changed and context.connection.ready) {
                    context.connection.outputs_dirty = true;
                }
            },
            .geometry => |geom| {
                slot.x = geom.x;
                slot.y = geom.y;
                const model_txt = std.mem.span(geom.model);
                const mlen = @min(model_txt.len, slot.model.len - 1);
                @memcpy(slot.model[0..mlen], model_txt[0..mlen]);
                slot.model[mlen] = 0;
                slot.model_len = @intCast(mlen);
                if (context.connection.ready) context.connection.outputs_dirty = true;
            },
            .mode => |m| {
                if (m.flags.current and m.width > 0 and m.height > 0) {
                    slot.width = m.width;
                    slot.height = m.height;
                    if (context.connection.ready) context.connection.outputs_dirty = true;
                }
            },
            .scale => |scaled| {
                if (scaled.factor <= 0 or scaled.factor > 10) return;
                const scale_num: u32 = @intCast(scaled.factor * 120);
                if (scale_num == slot.scale_num) return;
                slot.scale_num = scale_num;
                context.connection.scale_dirty = true;
            },
            else => {},
        }
    }

    pub fn outputNames(
        connection: *Connection,
        buffer: *[outputs_max][]const u8,
    ) []const []const u8 {
        var count: usize = 0;
        for (&connection.outputs) |*output| {
            if (output.handle == null) continue;
            buffer[count] = output.label();
            count += 1;
        }
        return buffer[0..count];
    }

    pub fn outputScales(
        connection: *Connection,
        buffer: *[outputs_max]u32,
    ) []const u32 {
        var count: usize = 0;
        for (&connection.outputs) |*output| {
            if (output.handle == null) continue;
            buffer[count] = output.scale_num;
            count += 1;
        }
        return buffer[0..count];
    }

    pub fn findOutput(connection: *Connection, name: []const u8) ?*wl.Output {
        for (&connection.outputs) |*output| {
            if (output.handle == null) continue;
            if (std.mem.eql(u8, output.label(), name)) return output.handle;
        }
        return null;
    }

    pub fn scaleFor(connection: *Connection, output: ?*wl.Output) u32 {
        const handle = output orelse {
            for (&connection.outputs) |*slot| {
                if (slot.handle != null) return slot.scale_num;
            }
            return connection.default_scale_num;
        };
        for (&connection.outputs) |*slot| {
            if (slot.handle == handle) return slot.scale_num;
        }
        return connection.default_scale_num;
    }

    pub fn setOutputScale(connection: *Connection, output: ?*wl.Output, scale_num: u32) void {
        const handle = output orelse {
            connection.default_scale_num = scale_num;
            return;
        };
        for (&connection.outputs) |*slot| {
            if (slot.handle != handle) continue;
            slot.scale_num = scale_num;
            return;
        }
    }

    fn ensureCursorDevice(connection: *Connection) void {
        if (connection.cursor_device != null) return;
        const mgr = connection.cursor_shape_mgr orelse return;
        const pointer = connection.pointer orelse return;
        connection.cursor_device = mgr.getPointer(pointer) catch null;
    }

    fn ensureDataDevice(connection: *Connection) void {
        if (connection.data_device != null) return;
        const mgr = connection.data_device_manager orelse return;
        const seat = connection.seat orelse return;
        const dev = mgr.getDataDevice(seat) catch return;
        dev.setListener(*Connection, onDataDevice, connection);
        connection.data_device = dev;
    }

    pub fn setClipboard(connection: *Connection, text: []const u8) bool {
        return connection.setClipboardBytes(text, false);
    }

    pub fn setClipboardPng(connection: *Connection, png_bytes: []const u8) bool {
        return connection.setClipboardBytes(png_bytes, true);
    }

    fn setClipboardBytes(connection: *Connection, data: []const u8, is_image: bool) bool {
        const mgr = connection.data_device_manager orelse return false;
        const dev = connection.data_device orelse return false;

        const copy = connection.gpa.dupe(u8, data) catch return false;
        if (connection.clipboard_data.len > 0) {
            connection.gpa.free(connection.clipboard_data);
        }
        connection.clipboard_data = copy;
        connection.clipboard_is_image = is_image;

        if (connection.clipboard_source) |old| {
            old.destroy();
            connection.clipboard_source = null;
        }
        const source = mgr.createDataSource() catch return false;
        if (is_image) {
            source.offer("image/png");
        } else {
            source.offer("text/plain;charset=utf-8");
            source.offer("text/plain");
        }
        source.setListener(*Connection, onDataSource, connection);
        dev.setSelection(source, connection.serial);
        connection.clipboard_source = source;
        _ = connection.display.flush();
        return true;
    }

    pub fn captureOutputRgba(
        connection: *Connection,
        output_name: []const u8,
        gpa: std.mem.Allocator,
    ) !CapturedImage {
        connection.cancelRead();
        const shm = connection.shm orelse return error.CaptureUnavailable;
        const output_source_mgr = connection.output_source_mgr orelse return error.CaptureUnavailable;
        const capture_mgr = connection.capture.capture_mgr orelse return error.CaptureUnavailable;
        const target_output = connection.findOutput(output_name) orelse return error.OutputNotFound;
        return output_capture.captureOutputRgba(
            connection.display,
            shm,
            output_source_mgr,
            capture_mgr,
            target_output,
            gpa,
        );
    }

    pub fn getClipboard(connection: *Connection, out: []u8) ?[]const u8 {
        if (connection.clipboard_source != null and !connection.clipboard_is_image) {
            const len = @min(connection.clipboard_data.len, out.len);
            @memcpy(out[0..len], connection.clipboard_data[0..len]);
            return out[0..len];
        }
        const offer = connection.clipboard_offer orelse return null;
        const mime = connection.clipboard_offer_mime orelse return null;

        var fds: [2]i32 = .{ -1, -1 };
        const pipe_rc = linux.pipe2(&fds, .{ .CLOEXEC = true, .NONBLOCK = true });
        if (linux.errno(pipe_rc) != .SUCCESS) return null;
        const read_fd = fds[0];
        const write_fd = fds[1];

        offer.receive(mime, write_fd);
        _ = std.c.close(write_fd);
        _ = connection.display.flush();
        defer _ = std.c.close(read_fd);

        var total: usize = 0;
        var poll_fds = [1]std.posix.pollfd{.{
            .fd = read_fd,
            .events = std.posix.POLL.IN,
            .revents = 0,
        }};
        for (0..8) |_| {
            if (total >= out.len) break;
            const ready = std.posix.poll(&poll_fds, 20) catch break;
            if (ready == 0) break;
            if (poll_fds[0].revents & std.posix.POLL.IN == 0) break;
            const n = std.c.read(read_fd, out[total..].ptr, out.len - total);
            if (n <= 0) break;
            total += @intCast(n);
        }
        return out[0..total];
    }

    fn onDataDevice(_: *wl.DataDevice, event: wl.DataDevice.Event, connection: *Connection) void {
        switch (event) {
            .data_offer => |ev| {
                if (connection.pending_offer) |old| old.destroy();
                connection.pending_offer = ev.id;
                connection.pending_offer_mime = null;
                ev.id.setListener(*Connection, onDataOffer, connection);
            },
            .selection => |ev| {
                if (connection.clipboard_offer) |old| {
                    if (old != ev.id) old.destroy();
                }
                connection.clipboard_offer = ev.id;
                if (ev.id == null) {
                    connection.clipboard_offer_mime = null;
                } else if (ev.id == connection.pending_offer) {
                    connection.clipboard_offer_mime = connection.pending_offer_mime;
                    connection.pending_offer = null;
                    connection.pending_offer_mime = null;
                } else {
                    connection.clipboard_offer_mime = null;
                }
            },
            else => {},
        }
    }

    fn onDataOffer(offer: *wl.DataOffer, event: wl.DataOffer.Event, connection: *Connection) void {
        if (offer != connection.pending_offer) return;
        switch (event) {
            .offer => |ev| {
                const mime = std.mem.span(ev.mime_type);
                if (std.mem.eql(u8, mime, "text/plain;charset=utf-8")) {
                    connection.pending_offer_mime = "text/plain;charset=utf-8";
                } else if (std.mem.eql(u8, mime, "text/plain") and connection.pending_offer_mime == null) {
                    connection.pending_offer_mime = "text/plain";
                }
            },
            else => {},
        }
    }

    fn onDataSource(source: *wl.DataSource, event: wl.DataSource.Event, connection: *Connection) void {
        switch (event) {
            .send => |ev| {
                defer _ = std.c.close(ev.fd);
                const flags = linux.fcntl(ev.fd, linux.F.GETFL, 0);
                if (linux.errno(flags) == .SUCCESS) {
                    const nonblock: usize = @as(u32, @bitCast(linux.O{ .NONBLOCK = true }));
                    _ = linux.fcntl(ev.fd, linux.F.SETFL, flags | nonblock);
                }
                const data = connection.clipboard_data;
                var offset: usize = 0;
                var poll_fds = [1]std.posix.pollfd{.{
                    .fd = ev.fd,
                    .events = std.posix.POLL.OUT,
                    .revents = 0,
                }};
                for (0..2048) |_| {
                    if (offset >= data.len) break;
                    const written = std.c.write(ev.fd, data[offset..].ptr, data.len - offset);
                    if (written > 0) {
                        offset += @intCast(written);
                        continue;
                    }
                    const err = std.posix.errno(written);
                    if (err == .AGAIN) {
                        const ready = std.posix.poll(&poll_fds, 50) catch break;
                        if (ready == 0) break;
                        if (poll_fds[0].revents & (std.posix.POLL.ERR | std.posix.POLL.HUP) != 0) break;
                        continue;
                    }
                    break;
                }
            },
            .cancelled => {
                if (connection.clipboard_source == source) {
                    connection.clipboard_source = null;
                }
                source.destroy();
            },
            else => {},
        }
    }

    fn onRegistry(registry: *wl.Registry, event: wl.Registry.Event, connection: *Connection) void {
        const global = switch (event) {
            .global => |global| global,
            .global_remove => |removed| {
                connection.removeOutput(removed.name);
                return;
            },
        };
        const name = std.mem.span(global.interface);
        if (std.mem.eql(u8, name, "wl_output")) {
            connection.addOutput(registry, global);
        } else if (std.mem.eql(u8, name, "wl_compositor") and connection.compositor == null and
            global.version >= 4)
        {
            connection.compositor = registry.bind(global.name, wl.Compositor, 4) catch null;
        } else if (std.mem.eql(u8, name, "zwlr_layer_shell_v1") and
            connection.layer_shell == null)
        {
            const version = @min(global.version, 4);
            connection.layer_shell = registry.bind(
                global.name,
                zwlr.LayerShellV1,
                version,
            ) catch null;
        } else if (std.mem.eql(u8, name, "xdg_wm_base") and connection.wm_base == null) {
            const wm_base = registry.bind(global.name, xdg.WmBase, 1) catch null;
            connection.wm_base = wm_base;
            if (wm_base) |base| base.setListener(*Connection, onWmBase, connection);
        } else if (std.mem.eql(u8, name, "wp_viewporter") and
            connection.viewporter == null)
        {
            connection.viewporter = registry.bind(
                global.name,
                wp.Viewporter,
                1,
            ) catch null;
        } else if (std.mem.eql(u8, name, "wp_fractional_scale_manager_v1") and
            connection.fractional_scale == null)
        {
            connection.fractional_scale = registry.bind(
                global.name,
                wp.FractionalScaleManagerV1,
                1,
            ) catch null;
        } else if (std.mem.eql(u8, name, "wp_cursor_shape_manager_v1") and
            connection.cursor_shape_mgr == null)
        {
            connection.cursor_shape_mgr = registry.bind(
                global.name,
                wp.CursorShapeManagerV1,
                1,
            ) catch null;
            connection.ensureCursorDevice();
        } else if (std.mem.eql(u8, name, "ext_foreign_toplevel_list_v1") and
            connection.capture.toplevel_list == null)
        {
            if (registry.bind(global.name, ext.ForeignToplevelListV1, 1) catch null) |list| {
                connection.capture.bindToplevelList(list);
            }
        } else if (std.mem.eql(u8, name, "ext_foreign_toplevel_image_capture_source_manager_v1") and
            connection.capture.source_mgr == null)
        {
            if (registry.bind(
                global.name,
                ext.ForeignToplevelImageCaptureSourceManagerV1,
                1,
            ) catch null) |mgr| {
                connection.capture.bindSourceManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "wl_shm") and connection.shm == null) {
            if (registry.bind(global.name, wl.Shm, 1) catch null) |shm| {
                connection.shm = shm;
                connection.capture.bindShm(shm);
            }
        } else if (std.mem.eql(u8, name, "zwp_linux_dmabuf_v1") and
            connection.dmabuf == null and global.version >= 2)
        {
            const version = @min(global.version, 4);
            if (registry.bind(global.name, zwp.LinuxDmabufV1, version) catch null) |dmabuf| {
                connection.dmabuf = dmabuf;
                connection.capture.bindDmabuf(dmabuf);
            }
        } else if (std.mem.eql(u8, name, "ext_output_image_capture_source_manager_v1") and
            connection.output_source_mgr == null)
        {
            connection.output_source_mgr = registry.bind(
                global.name,
                ext.OutputImageCaptureSourceManagerV1,
                1,
            ) catch null;
        } else if (std.mem.eql(u8, name, "ext_image_copy_capture_manager_v1") and
            connection.capture.capture_mgr == null)
        {
            if (registry.bind(global.name, ext.ImageCopyCaptureManagerV1, 1) catch null) |mgr| {
                connection.capture.bindCaptureManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "ext_workspace_manager_v1") and
            connection.wm.workspace_mgr == null)
        {
            if (registry.bind(global.name, ext.WorkspaceManagerV1, 1) catch null) |mgr| {
                connection.wm.bindWorkspaceManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "zwlr_foreign_toplevel_manager_v1") and
            connection.wm.toplevel_mgr == null)
        {
            const version = @min(global.version, 3);
            if (registry.bind(global.name, zwlr.ForeignToplevelManagerV1, version) catch null) |mgr| {
                connection.wm.bindToplevelManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "hyprland_global_shortcuts_manager_v1") and
            connection.hotkeys.hypr_mgr == null)
        {
            if (registry.bind(global.name, hyprland.GlobalShortcutsManagerV1, 1) catch null) |mgr| {
                connection.hotkeys.bindHyprlandManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "xx_hotkey_manager_v1") and
            connection.hotkeys.xx_mgr == null)
        {
            if (registry.bind(global.name, xx.HotkeyManagerV1, 1) catch null) |mgr| {
                connection.hotkeys.bindXxManager(mgr);
            }
        } else if (std.mem.eql(u8, name, "wl_data_device_manager") and
            connection.data_device_manager == null)
        {
            const version = @min(global.version, 3);
            connection.data_device_manager = registry.bind(
                global.name,
                wl.DataDeviceManager,
                version,
            ) catch null;
            connection.ensureDataDevice();
        } else if (std.mem.eql(u8, name, "wl_seat") and connection.seat == null and
            global.version >= 5)
        {
            connection.seat = registry.bind(global.name, wl.Seat, 5) catch null;
            if (connection.seat) |seat| seat.setListener(*Connection, onSeat, connection);
            connection.ensureDataDevice();
        }
    }

    fn onWmBase(wm_base: *xdg.WmBase, event: xdg.WmBase.Event, _: *Connection) void {
        switch (event) {
            .ping => |ping| wm_base.pong(ping.serial),
        }
    }

    fn onSeat(_: *wl.Seat, event: wl.Seat.Event, connection: *Connection) void {
        switch (event) {
            .capabilities => |caps| {
                if (caps.capabilities.pointer) {
                    if (connection.pointer == null) {
                        const seat = connection.seat orelse return;
                        const pointer = seat.getPointer() catch return;
                        pointer.setListener(*Connection, onPointer, connection);
                        connection.pointer = pointer;
                        connection.ensureCursorDevice();
                    }
                } else if (connection.pointer) |pointer| {
                    if (connection.cursor_device) |dev| {
                        dev.destroy();
                        connection.cursor_device = null;
                    }
                    pointer.release();
                    connection.pointer = null;
                    if (connection.active) |window| window.movePointer(null);
                    connection.active = null;
                }
                if (caps.capabilities.keyboard) {
                    if (connection.keyboard == null) {
                        const seat = connection.seat orelse return;
                        const keyboard = seat.getKeyboard() catch return;
                        keyboard.setListener(*Connection, onKeyboard, connection);
                        connection.keyboard = keyboard;
                    }
                } else if (connection.keyboard) |keyboard| {
                    keyboard.release();
                    connection.keyboard = null;
                    connection.keyboard_focus = null;
                }
            },
            .name => {},
        }
    }

    fn onProbeScale(
        _: *wp.FractionalScaleV1,
        event: wp.FractionalScaleV1.Event,
        connection: *Connection,
    ) void {
        switch (event) {
            .preferred_scale => |ev| {
                if (ev.scale != 0) connection.default_scale_num = ev.scale;
            },
        }
    }

    fn currentModifiers(state: *xkb.State) Modifiers {
        const eff: xkb.State.Component = @fromBackingInt(xkb.State.Component.mods_effective);
        return .{
            .shift = state.modNameIsActive(xkb.names.mod.shift, eff) == 1,
            .ctrl = state.modNameIsActive(xkb.names.mod.ctrl, eff) == 1,
            .alt = state.modNameIsActive(xkb.names.mod.alt, eff) == 1,
            .super = state.modNameIsActive(xkb.names.mod.logo, eff) == 1,
        };
    }

    fn onKeyboard(_: *wl.Keyboard, event: wl.Keyboard.Event, connection: *Connection) void {
        switch (event) {
            .keymap => |keymap| {
                defer _ = std.c.close(keymap.fd);
                if (keymap.format != .xkb_v1) return;
                const data = std.posix.mmap(
                    null,
                    keymap.size,
                    .{ .READ = true },
                    .{ .TYPE = .PRIVATE },
                    keymap.fd,
                    0,
                ) catch return;
                defer std.posix.munmap(data);
                if (connection.keyboard_state) |state| state.unref();
                connection.keyboard_state = null;
                if (connection.keymap) |previous| previous.unref();
                connection.keymap = null;
                if (connection.keyboard_context == null) {
                    connection.keyboard_context = xkb.Context.new(.no_flags);
                }
                const context = connection.keyboard_context orelse return;
                const compiled = xkb.Keymap.newFromBuffer(
                    context,
                    data.ptr,
                    data.len,
                    .text_v1,
                    .no_flags,
                ) orelse return;
                connection.keymap = compiled;
                connection.keyboard_state = xkb.State.new(compiled);
            },
            .enter => |enter| {
                connection.stopRepeat();
                connection.serial = enter.serial;
                connection.keyboard_focus = connection.targetFor(enter.surface orelse return);
            },
            .leave => {
                connection.stopRepeat();
                if (connection.keyboard_focus) |prev| {
                    connection.keyboard_focus = null;
                    prev.keyboardLeave();
                }
            },
            .repeat_info => |info| {
                connection.repeat_rate = info.rate;
                connection.repeat_delay = info.delay;
                if (info.rate <= 0) connection.stopRepeat();
            },
            .modifiers => |modifiers| {
                const state = connection.keyboard_state orelse return;
                _ = state.updateMask(
                    modifiers.mods_depressed,
                    modifiers.mods_latched,
                    modifiers.mods_locked,
                    modifiers.group,
                    0,
                    0,
                );
            },
            .key => |key| {
                connection.serial = key.serial;
                const state = connection.keyboard_state orelse return;
                const code = key.key + 8;
                const direction: xkb.KeyDirection = if (key.state == .pressed) .down else .up;
                _ = state.updateKey(code, direction);
                if (direction == .up) {
                    if (connection.repeat_code == code) connection.stopRepeat();
                    return;
                }
                const window = connection.keyboard_focus orelse return;
                var name_buffer: [64]u8 = undefined;
                const name_length = xkb.Keysym.getName(
                    state.keyGetOneSym(code),
                    &name_buffer,
                    name_buffer.len,
                );
                var text_buffer: [64]u8 = undefined;
                const text_length = state.keyGetUtf8(code, &text_buffer);
                const name_slice = name_buffer[0..@intCast(@max(name_length, 0))];
                const text_slice = text_buffer[0..text_length];
                window.keyboardKey(name_slice, text_slice, currentModifiers(state));
                connection.startRepeat(code, name_slice, text_slice);
            },
        }
    }

    fn onPointer(_: *wl.Pointer, event: wl.Pointer.Event, connection: *Connection) void {
        switch (event) {
            .enter => |enter| {
                connection.pointer_enter_serial = enter.serial;
                const surface = enter.surface orelse {
                    connection.active = null;
                    return;
                };
                const target = connection.targetFor(surface);
                if (connection.active) |previous| {
                    if (previous != target) previous.movePointer(null);
                }
                connection.active = target;
                if (target) |window| {
                    window.movePointer(.{
                        .x = enter.surface_x.toDouble(),
                        .y = enter.surface_y.toDouble(),
                    });
                }
            },
            .leave => {
                if (connection.active) |window| window.movePointer(null);
                connection.active = null;
            },
            .motion => |motion| {
                const window = connection.active orelse return;
                if (window.position == null) return;
                window.movePointer(.{
                    .x = motion.surface_x.toDouble(),
                    .y = motion.surface_y.toDouble(),
                });
            },
            .button => |button| {
                connection.serial = button.serial;
                const window = connection.active orelse return;
                const position = window.position orelse return;
                window.pointerButton(button.button, button.state == .pressed, position);
            },
            .axis => |axis| {
                const window = connection.active orelse return;
                window.pointerAxis(axis.axis, axis.value.toDouble(), null);
            },
            .axis_discrete => |axis| {
                const window = connection.active orelse return;
                window.pointerAxis(axis.axis, 0, axis.discrete);
            },
            .frame => {
                const window = connection.active orelse return;
                window.pointerFrame();
            },
            else => {},
        }
    }
};

const std = @import("std");
const c = @import("native");
const reactor = @import("loop.zig");
const vm = @import("vm.zig");
const fs_svc = @import("../services/fs.zig");
const json_svc = @import("../services/json.zig");
const time_svc = @import("../services/time.zig");
const process_svc = @import("../services/process.zig");
const ipc_svc = @import("../services/ipc.zig");
const net_svc = @import("../services/net.zig");
const dbus_svc = @import("../services/dbus.zig");
const audio_svc = @import("../services/audio.zig");
const UiAssets = @import("../gpu/assets.zig").UiAssets;
const Compositor = @import("../gpu/compositor.zig").Compositor;
const WindowManager = @import("../ui/manager.zig").WindowManager;

pub const version = "0.2.0";

const builtin_luau = [_]struct { name: []const u8, source: []const u8 }{
    .{ .name = "state", .source = @embedFile("../sdk/state.luau") },
    .{ .name = "ui", .source = @embedFile("../sdk/ui/init.luau") },
    .{ .name = "ui/color", .source = @embedFile("../sdk/ui/color.luau") },
    .{ .name = "ui/spring", .source = @embedFile("../sdk/ui/spring.luau") },
    .{ .name = "ui/draw", .source = @embedFile("../sdk/ui/draw.luau") },
    .{ .name = "ui/tree", .source = @embedFile("../sdk/ui/tree.luau") },
    .{ .name = "ui/window", .source = @embedFile("../sdk/ui/window.luau") },
    .{ .name = "ui/text_input", .source = @embedFile("../sdk/ui/text_input.luau") },
    .{ .name = "m3e", .source = @embedFile("../sdk/m3e/init.luau") },
    .{ .name = "m3e/color", .source = @embedFile("../sdk/m3e/color.luau") },
    .{ .name = "m3e/motion", .source = @embedFile("../sdk/m3e/motion.luau") },
    .{ .name = "m3e/tokens", .source = @embedFile("../sdk/m3e/tokens.luau") },
    .{ .name = "m3e/shapes", .source = @embedFile("../sdk/m3e/shapes.luau") },
    .{ .name = "m3e/indicators", .source = @embedFile("../sdk/m3e/indicators.luau") },
    .{ .name = "m3e/inputs", .source = @embedFile("../sdk/m3e/inputs.luau") },
    .{ .name = "m3e/navigation", .source = @embedFile("../sdk/m3e/navigation.luau") },
    .{ .name = "m3e/overlays", .source = @embedFile("../sdk/m3e/overlays.luau") },
    .{ .name = "m3e/search", .source = @embedFile("../sdk/m3e/search.luau") },
    .{ .name = "m3e/extras", .source = @embedFile("../sdk/m3e/extras.luau") },
    .{ .name = "audio", .source = @embedFile("../sdk/modules/audio.luau") },
    .{ .name = "mpris", .source = @embedFile("../sdk/modules/mpris.luau") },
    .{ .name = "battery", .source = @embedFile("../sdk/modules/battery.luau") },
    .{ .name = "wm", .source = @embedFile("../sdk/modules/wm/init.luau") },
    .{ .name = "wm/skoll", .source = @embedFile("../sdk/modules/wm/skoll.luau") },
    .{ .name = "wm/wayland", .source = @embedFile("../sdk/modules/wm/wayland.luau") },
    .{ .name = "notifications", .source = @embedFile("../sdk/modules/notifications.luau") },
    .{ .name = "brightness", .source = @embedFile("../sdk/modules/brightness.luau") },
    .{ .name = "apps", .source = @embedFile("../sdk/modules/apps.luau") },
    .{ .name = "sysinfo", .source = @embedFile("../sdk/modules/sysinfo.luau") },
    .{ .name = "network", .source = @embedFile("../sdk/modules/network.luau") },
    .{ .name = "bluetooth", .source = @embedFile("../sdk/modules/bluetooth.luau") },
    .{ .name = "power", .source = @embedFile("../sdk/modules/power.luau") },
    .{ .name = "tray", .source = @embedFile("../sdk/modules/tray.luau") },
    .{ .name = "hotkeys", .source = @embedFile("../sdk/modules/hotkeys.luau") },
};

pub const Runtime = struct {
    allocator: std.mem.Allocator = undefined,
    io: std.Io = undefined,
    loop: *reactor.Loop = undefined,
    lua: vm.State = undefined,
    entry_dir: []const u8 = ".",
    entry_dir_owned: ?[]u8 = null,
    module_paths: std.ArrayList([]u8) = .empty,

    fs: fs_svc.Fs = .{},
    json: json_svc.Json = .{ .allocator = undefined },
    time: time_svc.Time = .{},
    processes: process_svc.Processes = .{},
    ipc: ipc_svc.Ipc = .{},
    net: net_svc.Net = .{},
    dbus: dbus_svc.DbusManager = .{},
    audio: audio_svc.AudioService = .{},
    assets: UiAssets = .{},
    compositor: Compositor = .{},
    windows: WindowManager = .{},

    pub fn create(
        allocator: std.mem.Allocator,
        io: std.Io,
        loop: *reactor.Loop,
        path: []const u8,
        outputs: []const []const u8,
        output_scales: []const u32,
        scale_num: u32,
        wayland_display: ?*anyopaque,
        wayland_conn: ?*@import("../platform/wayland.zig").Connection,
    ) !*Runtime {
        const rt = try allocator.create(Runtime);
        errdefer allocator.destroy(rt);
        try rt.init(allocator, io, loop, scale_num);
        errdefer rt.deinit();
        rt.windows.wayland_display = wayland_display;
        rt.windows.wayland_conn = wayland_conn;
        rt.windows.setOutputs(outputs, output_scales);
        try rt.loadFile(path);
        return rt;
    }

    pub fn destroy(self: *Runtime) void {
        const alloc = self.allocator;
        self.deinit();
        alloc.destroy(self);
    }

    pub fn init(
        self: *Runtime,
        allocator: std.mem.Allocator,
        io: std.Io,
        loop: *reactor.Loop,
        scale_num: u32,
    ) !void {
        const lua = c.luaL_newstate() orelse return error.LuauStateFailed;
        self.* = .{
            .allocator = allocator,
            .io = io,
            .loop = loop,
            .lua = lua,
            .json = .{ .allocator = allocator },
        };
        self.fs.init(allocator, io, loop, lua);
        self.time.init(allocator, loop, lua);
        self.processes.init(allocator, loop, lua);
        self.ipc.init(allocator, loop, lua);
        self.dbus.init(allocator, loop, lua);
        self.audio.init(allocator, loop, lua);
        self.assets.init(allocator, io, wakeLoop, loop);
        self.compositor.init(allocator);
        self.windows.init(allocator, loop, lua, &self.assets, &self.compositor, scale_num);
        errdefer self.deinit();

        try self.net.init(allocator, io, loop, lua);

        c.luaL_openlibs(lua);
        try vm.compileAndLoad(lua, @embedFile("../sdk/init.luau"), "@hati/init.luau");
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "entry_dir", .func = luaEntryDir },
            .{ .name = "load_native", .func = luaLoadNative },
            .{ .name = "load_builtin", .func = luaLoadBuiltin },
            .{ .name = "load_module", .func = luaLoadModule },
            .{ .name = "ui_native", .func = luaUiNative },
        });
        try vm.pcall(lua, 1, 1, "initialize loader");
        c.lua_setglobal(lua, "require");
        c.luaL_sandbox(lua);
        c.luaL_sandboxthread(lua);
    }

    pub fn deinit(self: *Runtime) void {
        self.time.deinit();
        self.audio.deinit();
        self.dbus.deinit();
        self.processes.deinit();
        self.ipc.deinit();
        self.net.deinit();
        self.fs.deinit();
        self.windows.deinit();
        self.assets.releaseGpu();
        self.compositor.deinit();
        self.assets.deinit();
        for (self.module_paths.items) |p| self.allocator.free(p);
        self.module_paths.deinit(self.allocator);
        if (self.entry_dir_owned) |dir| self.allocator.free(dir);
        self.entry_dir_owned = null;
        self.entry_dir = ".";
        c.lua_close(self.lua);
    }

    pub fn loadFile(self: *Runtime, path: []const u8) !void {
        const dir_slice = std.fs.path.dirname(path) orelse ".";
        const dir_copy = try self.allocator.dupe(u8, dir_slice);
        if (self.entry_dir_owned) |old| self.allocator.free(old);
        self.entry_dir_owned = dir_copy;
        self.entry_dir = dir_copy;
        self.assets.base_dir = self.entry_dir;
        const source = try std.Io.Dir.cwd().readFileAlloc(
            self.io,
            path,
            self.allocator,
            .unlimited,
        );
        defer self.allocator.free(source);
        const name = try self.allocator.printSentinel("@{s}", .{path}, 0);
        defer self.allocator.free(name);
        try vm.compileAndLoad(self.lua, source, name);
        try self.runEntry();
    }

    pub fn loadBuffer(self: *Runtime, source: []const u8, name: [:0]const u8) !void {
        try vm.compileAndLoad(self.lua, source, name);
    }

    pub fn runEntry(self: *Runtime) !void {
        try vm.pcall(self.lua, 0, 1, "run entry");
        vm.pop(self.lua);
    }

    pub fn pump(self: *Runtime) void {
        self.audio.pump();
    }

    pub fn modulePaths(self: *const Runtime) []const []u8 {
        return self.module_paths.items;
    }

    fn recordModule(self: *Runtime, path: []const u8) !void {
        for (self.module_paths.items) |known| {
            if (std.mem.eql(u8, known, path)) return;
        }
        const copy = try self.allocator.dupe(u8, path);
        errdefer self.allocator.free(copy);
        try self.module_paths.append(self.allocator, copy);
    }
};

fn wakeLoop(ctx: ?*anyopaque) void {
    const loop: *reactor.Loop = @ptrCast(@alignCast(ctx.?));
    loop.wake();
}

fn luaEntryDir(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const rt = vm.owner(Runtime, lua);
    vm.pushString(lua, rt.entry_dir);
    return 1;
}

fn luaUiNative(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const rt = vm.owner(Runtime, lua);
    rt.windows.pushNativeTable(lua);
    return 1;
}

fn luaLoadNative(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const rt = vm.owner(Runtime, lua);
    const name = vm.bytes(lua, 1) orelse {
        c.lua_pushnil(lua);
        return 1;
    };
    if (std.mem.eql(u8, name, "fs")) {
        rt.fs.pushModule(lua);
    } else if (std.mem.eql(u8, name, "json")) {
        rt.json.pushModule(lua);
    } else if (std.mem.eql(u8, name, "time")) {
        rt.time.pushModule(lua);
    } else if (std.mem.eql(u8, name, "process")) {
        rt.processes.pushModule(lua);
    } else if (std.mem.eql(u8, name, "ipc")) {
        rt.ipc.pushModule(lua);
    } else if (std.mem.eql(u8, name, "net")) {
        rt.net.pushModule(lua);
    } else if (std.mem.eql(u8, name, "dbus")) {
        rt.dbus.pushModule(lua);
    } else if (std.mem.eql(u8, name, "_audio")) {
        rt.audio.pushModule(lua);
    } else {
        c.lua_pushnil(lua);
    }
    return 1;
}

fn luaLoadBuiltin(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const name = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a module name");
    inline for (builtin_luau) |entry| {
        if (std.mem.eql(u8, name, entry.name)) {
            var size: usize = 0;
            const bytecode = c.luau_compile(entry.source.ptr, entry.source.len, null, &size);
            if (bytecode == null) return vm.failure(lua, "cannot compile builtin module");
            defer c.free(bytecode);
            const chunk: [*c]const u8 = comptime "@hati/" ++ entry.name;
            if (c.luau_load(lua, chunk, bytecode, size, 0) != c.LUA_OK) {
                c.lua_pushnil(lua);
                c.lua_insert(lua, -2);
                return 2;
            }
            return 1;
        }
    }
    return vm.failure(lua, "unknown builtin module");
}

fn luaLoadModule(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const rt = vm.owner(Runtime, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a module path");
    if (path.len == 0 or path.len > 4096 or std.mem.findScalar(u8, path, 0) != null) {
        return vm.failure(lua, "invalid module path");
    }
    const source = std.Io.Dir.cwd().readFileAlloc(
        rt.io,
        path,
        rt.allocator,
        .limited(1024 * 1024),
    ) catch |err| {
        return switch (err) {
            error.FileNotFound,
            error.NotDir,
            error.AccessDenied,
            error.PermissionDenied,
            error.IsDir,
            => blk: {
                c.lua_pushnil(lua);
                vm.pushString(lua, "missing");
                break :blk 2;
            },
            else => vm.failure(lua, @errorName(err)),
        };
    };
    defer rt.allocator.free(source);

    var script: []const u8 = source;
    if (std.mem.startsWith(u8, script, "\xef\xbb\xbf")) script = script[3..];
    if (std.mem.startsWith(u8, script, "#!")) {
        script = script[std.mem.findScalar(u8, script, '\n') orelse script.len ..];
    }

    var size: usize = 0;
    const bytecode = c.luau_compile(script.ptr, script.len, null, &size);
    if (bytecode == null) return vm.failure(lua, "OutOfMemory");
    defer c.free(bytecode);
    const name = rt.allocator.printSentinel("@{s}", .{path}, 0) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer rt.allocator.free(name);
    if (c.luau_load(lua, name.ptr, bytecode, size, 0) != c.LUA_OK) {
        c.lua_pushnil(lua);
        c.lua_insert(lua, -2);
        return 2;
    }
    rt.recordModule(path) catch |err| return vm.failure(lua, @errorName(err));
    return 1;
}

test "core services json, fs, time, state, ui, and m3e work end to end" {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(std.testing.allocator, std.testing.io, &loop, 120);
    defer rt.deinit();

    const source =
        \\local json = require("@hati/json")
        \\local fs = require("@hati/fs")
        \\local time = require("@hati/time")
        \\local state = require("@hati/state")
        \\local ui = require("@hati/ui")
        \\local m3e = require("@hati/m3e")
        \\
        \\local encoded = json.encode({ a = 1, b = "hi", arr = { 10, 20, 30 } })
        \\local decoded = json.decode(encoded)
        \\assert(decoded.a == 1 and decoded.b == "hi" and decoded.arr[2] == 20)
        \\
        \\assert(fs.exists("/dev/null"))
        \\assert(fs.env("PATH") ~= nil)
        \\assert(type(fs.cwd()) == "string" and #fs.cwd() > 0)
        \\assert(time.now() > 0)
        \\
        \\local ThemeCtx = ui.create_context({ accent = "#ff5588" })
        \\local count = state.signal(0)
        \\local win = ui.window({ width = 320, height = 100 }, function()
        \\    return ui.provide(ThemeCtx, { accent = "#00ccaa" }, function()
        \\        local t = ui.use(ThemeCtx)
        \\        return ui.row({ width = "100%", height = "100%", padding = 8, gap = 8 }, {
        \\            ui.box({
        \\                key = "btn",
        \\                width = 80,
        \\                height = 36,
        \\                radius = 8,
        \\                bg = t.accent,
        \\                on_click = function() count:set(count:get() + 1) end,
        \\                on_right_click = function() count:set(count:get() + 10) end,
        \\            }, ui.text(tostring(count:get()))),
        \\            m3e.chip({ label = "M3E", selected = true }),
        \\            m3e.progress({ value = 0.6, wavy = true, width = 80 }),
        \\            m3e.circular_progress({ value = 0.75, size = 32 }),
        \\        })
        \\    end)
        \\end)
        \\assert(win._tree._box.w == 320)
        \\
        \\local t1 = m3e.setup("#7aa2f7")
        \\local t2 = m3e.theme("#7aa2f7")
        \\assert(t1 == t2)
        \\local win2 = ui.window({ width = 320, height = 160 }, function()
        \\    return m3e.card({
        \\        m3e.text("Hello", "title_medium"),
        \\        m3e.button("Click", function() end),
        \\        m3e.button("XL", { size = "xl", shape = "square", selected = true }),
        \\        m3e.chip("Wi-Fi", true, function() end),
        \\        m3e.switch(true, function() end),
        \\        m3e.checkbox(false, function() end),
        \\        m3e.slider(0.4, function() end),
        \\        m3e.progress(0.5),
        \\        m3e.circular_progress(0.75),
        \\        m3e.badge(9),
        \\        m3e.loading_indicator({ contained = true }),
        \\    })
        \\end)
        \\assert(win2._tree._box.w == 320)
        \\return win
    ;

    try rt.loadBuffer(source, "=hati smoke");
    try rt.runEntry();

    rt.windows.onPress(0, 0x110, .{ .x = 20, .y = 20 });
    rt.windows.onRelease(0, 0x110, .{ .x = 20, .y = 20 });
    rt.windows.onResize(0, 640, 48);
    rt.windows.onScale(0, 180);

    const dl = &(rt.windows.windows[0].draw_list orelse return error.MissingDrawList);
    try std.testing.expect(dl.slice().len > 0);
}

test "ipc unix server and client exchange messages" {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(std.testing.allocator, std.testing.io, &loop, 120);
    defer rt.deinit();

    const source =
        \\local ipc = require("@hati/ipc")
        \\local time = require("@hati/time")
        \\local sock_path = "/tmp/hati-v2-test-ipc.sock"
        \\local got_reply = false
        \\local srv = assert(ipc.listen(sock_path, function(conn)
        \\    conn:on_data(function(chunk)
        \\        conn:write("echo:" .. chunk)
        \\    end)
        \\end))
        \\local client = assert(ipc.connect(sock_path, {
        \\    data = function(chunk)
        \\        if chunk == "echo:ping" then
        \\            got_reply = true
        \\        end
        \\    end,
        \\}))
        \\assert(client:write("ping"))
        \\time.after(50, function()
        \\    assert(got_reply, "did not receive ipc echo")
        \\    client:close()
        \\    srv:close()
        \\end)
    ;
    try rt.loadBuffer(source, "=ipc test");
    try rt.runEntry();

    const Stop = struct {
        fn onTick(ctx: ?*anyopaque, _: c_int, _: u32) void {
            const l: *reactor.Loop = @ptrCast(@alignCast(ctx.?));
            l.stop();
        }
    };
    var stop_timer = try loop.addTimer(100, 0, &loop, Stop.onTick);
    defer stop_timer.deinit();
    try loop.run(null, null, null);
}

test "desktop battery modules load and expose reactive APIs" {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(std.testing.allocator, std.testing.io, &loop, 120);
    defer rt.deinit();

    const source =
        \\local wm = require("@hati/wm")
        \\local notifications = require("@hati/notifications")
        \\local brightness = require("@hati/brightness")
        \\local apps = require("@hati/apps")
        \\local sysinfo = require("@hati/sysinfo")
        \\
        \\assert(type(wm.backend()) == "string")
        \\assert(type(wm.workspaces:peek()) == "table")
        \\assert(type(wm.windows:peek()) == "table")
        \\assert(type(wm.outputs:peek()) == "table")
        \\assert(type(wm.keyboard:peek()) == "table")
        \\assert(type(wm.cursor:peek()) == "table")
        \\assert(type(wm.layers:peek()) == "table")
        \\local unsub_bell = wm.on_bell(function() end)
        \\unsub_bell()
        \\
        \\notifications.set_dnd(true)
        \\assert(notifications.dnd:peek() == true)
        \\notifications.set_dnd(false)
        \\assert(type(notifications.history:peek()) == "table")
        \\
        \\assert(type(brightness.available()) == "boolean")
        \\assert(type(brightness.percent:peek()) == "number")
        \\
        \\local list = apps.list()
        \\assert(type(list) == "table")
        \\assert(type(apps.search("term", 5)) == "table")
        \\
        \\local ram = sysinfo.ram:get()
        \\assert(type(ram) == "table" and ram.total_mb > 0)
        \\assert(sysinfo.uptime:get() > 0)
        \\
        \\local network = require("@hati/network")
        \\local bluetooth = require("@hati/bluetooth")
        \\local power = require("@hati/power")
        \\local tray = require("@hati/tray")
        \\
        \\assert(type(network.state:peek()) == "table")
        \\assert(type(network.networks:peek()) == "table")
        \\assert(type(bluetooth.devices:peek()) == "table")
        \\assert(type(power.profile:peek()) == "string")
        \\assert(type(tray.items:peek()) == "table")
    ;
    try rt.loadBuffer(source, "=batteries test");
    try rt.runEntry();
}

test "state batch deduplication, keyless clicks, mount input, local pruning, and unified signals" {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(std.testing.allocator, std.testing.io, &loop, 120);
    defer rt.deinit();

    const source =
        \\local state = require("@hati/state")
        \\local ui = require("@hati/ui")
        \\local audio = require("@hati/audio")
        \\local battery = require("@hati/battery")
        \\local mpris = require("@hati/mpris")
        \\
        \\local s = state.signal(0)
        \\local calls = 0
        \\local last = -1
        \\s:subscribe(function(v)
        \\    calls += 1
        \\    last = v
        \\end)
        \\state.batch(function()
        \\    s:set(1)
        \\    s:set(2)
        \\    s:set(3)
        \\end)
        \\assert(calls == 1 and last == 3, "batch should deduplicate watcher calls")
        \\
        \\local lazy_inits = 0
        \\local inner = state.signal(10)
        \\local lazy = state.lazy(inner, function() lazy_inits += 1 end)
        \\assert(lazy:get() == 10 and lazy_inits == 1)
        \\
        \\assert(type(audio.snapshot:peek()) == "table")
        \\local _ = battery.info:peek()
        \\local _ = mpris.player:peek()
        \\
        \\local show_local = state.signal(true)
        \\local clicks = 0
        \\local win = ui.window({ width = 200, height = 80 })
        \\win:mount(function()
        \\    if show_local:get() then
        \\        ui.local_state("temp_widget", { value = 42 })
        \\    end
        \\    return ui.box({
        \\        width = 200,
        \\        height = 80,
        \\        on_click = function() clicks += 1 end,
        \\    })
        \\end)
        \\assert(win._locals["temp_widget"] ~= nil)
        \\show_local:set(false)
        \\win:redraw()
        \\assert(win._locals["temp_widget"] == nil, "unmounted local_state should be pruned")
        \\
        \\return function() return clicks end
    ;
    try rt.loadBuffer(source, "=api fixes test");
    try vm.pcall(rt.lua, 0, 1, "run entry");
    var getter_ref = c.lua_ref(rt.lua, -1);
    vm.pop(rt.lua);
    defer vm.unref(rt.lua, &getter_ref);

    rt.windows.onPress(0, 0x110, .{ .x = 50, .y = 40 });
    rt.windows.onRelease(0, 0x110, .{ .x = 50, .y = 40 });

    _ = c.lua_rawgeti(rt.lua, c.LUA_REGISTRYINDEX, getter_ref);
    try vm.pcall(rt.lua, 0, 1, "read clicks");
    const click_count = vm.intArg(rt.lua, -1, 0, 100) orelse return error.InvalidClickCount;
    vm.pop(rt.lua);
    try std.testing.expectEqual(@as(i32, 1), click_count);
}

test "ipc, process, and fs watch release entries without leaking or uaf" {
    var loop: reactor.Loop = .{};
    try loop.init(.{ .handle_signals = false });
    defer loop.deinit();

    var rt: Runtime = undefined;
    try rt.init(std.testing.allocator, std.testing.io, &loop, 120);
    defer rt.deinit();

    const source =
        \\local fs = require("@hati/fs")
        \\local ipc = require("@hati/ipc")
        \\local process = require("@hati/process")
        \\local time = require("@hati/time")
        \\
        \\local stop_watch = assert(fs.watch("/tmp", function() end))
        \\stop_watch()
        \\stop_watch()
        \\
        \\local done_exec = false
        \\assert(process.exec({ "/bin/true" }, function(ok)
        \\    assert(ok == true)
        \\    done_exec = true
        \\end))
        \\
        \\local sock = "/tmp/hati-v2-test-cleanup.sock"
        \\local srv = assert(ipc.listen(sock, function(conn)
        \\    conn:on_data(function() conn:close() end)
        \\end))
        \\local client = assert(ipc.connect(sock, {}))
        \\assert(client:write("bye"))
        \\time.after(60, function()
        \\    assert(done_exec, "process.exec did not finish")
        \\    client:close()
        \\    client:close()
        \\    srv:close()
        \\    srv:close()
        \\end)
    ;
    try rt.loadBuffer(source, "=cleanup test");
    try rt.runEntry();

    const Stop = struct {
        fn onTick(ctx: ?*anyopaque, _: c_int, _: u32) void {
            const l: *reactor.Loop = @ptrCast(@alignCast(ctx.?));
            l.stop();
        }
    };
    var stop_timer = try loop.addTimer(120, 0, &loop, Stop.onTick);
    defer stop_timer.deinit();
    try loop.run(null, null, null);

    try std.testing.expectEqual(@as(usize, 0), rt.fs.watches.items.len);
    try std.testing.expectEqual(@as(usize, 0), rt.processes.children.items.len);
    try std.testing.expectEqual(@as(usize, 0), rt.ipc.conns.items.len);
    try std.testing.expectEqual(@as(usize, 0), rt.ipc.servers.items.len);
}

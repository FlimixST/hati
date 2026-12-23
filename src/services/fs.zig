const std = @import("std");
const c = @import("native");
const linux = std.os.linux;
const Inotify = @import("../sys/inotify.zig").Inotify;
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");

const WatchEntry = struct {
    id: u32,
    wd: i32,
    callback: c_int,
    dead: bool = false,
};

pub const Fs = struct {
    allocator: std.mem.Allocator = undefined,
    io: std.Io = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    inotify: Inotify = .{},
    inotify_handle: ?reactor.Handle = null,
    in_event: bool = false,
    watches: std.ArrayList(*WatchEntry) = .empty,
    next_watch_id: u32 = 1,

    pub fn init(
        self: *Fs,
        allocator: std.mem.Allocator,
        io: std.Io,
        loop: *reactor.Loop,
        state: vm.State,
    ) void {
        self.* = .{
            .allocator = allocator,
            .io = io,
            .loop = loop,
            .state = state,
        };
    }

    pub fn deinit(self: *Fs) void {
        if (self.inotify_handle) |handle| {
            self.loop.removeFd(handle);
            self.inotify_handle = null;
        }
        self.inotify.deinit();
        for (self.watches.items) |entry| {
            vm.unref(self.state, &entry.callback);
            self.allocator.destroy(entry);
        }
        self.watches.deinit(self.allocator);
        self.* = .{};
    }

    pub fn pushModule(self: *Fs, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "read", .func = luaRead },
            .{ .name = "write", .func = luaWrite },
            .{ .name = "append", .func = luaAppend },
            .{ .name = "exists", .func = luaExists },
            .{ .name = "stat", .func = luaStat },
            .{ .name = "statvfs", .func = luaStatvfs },
            .{ .name = "list", .func = luaList },
            .{ .name = "mkdir", .func = luaMkdir },
            .{ .name = "remove", .func = luaRemove },
            .{ .name = "watch", .func = luaWatch },
            .{ .name = "env", .func = luaEnv },
            .{ .name = "cwd", .func = luaCwd },
        });
    }

    fn ensureInotify(self: *Fs) !void {
        if (self.inotify_handle != null) return;
        var inotify = try Inotify.init();
        errdefer inotify.deinit();
        const handle = try self.loop.addFd(inotify.fd, linux.EPOLL.IN, self, onInotify);
        self.inotify = inotify;
        self.inotify_handle = handle;
    }

    fn onInotify(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Fs = @ptrCast(@alignCast(ctx.?));
        self.in_event = true;
        const DrainCtx = struct {
            fs: *Fs,

            fn onItem(d: *@This(), wd: i32, name: []const u8) void {
                const lua = d.fs.state;
                var idx: usize = 0;
                while (idx < d.fs.watches.items.len) : (idx += 1) {
                    const entry = d.fs.watches.items[idx];
                    if (entry.dead or entry.wd != wd) continue;
                    vm.pushString(lua, name);
                    _ = vm.invokeRef(lua, entry.callback, 1, "fs.watch");
                }
            }
        };
        var drain_ctx: DrainCtx = .{ .fs = self };
        self.inotify.drain(&drain_ctx, DrainCtx.onItem);
        self.in_event = false;

        var i: usize = 0;
        while (i < self.watches.items.len) {
            const entry = self.watches.items[i];
            if (entry.dead) {
                _ = self.watches.orderedRemove(i);
                self.allocator.destroy(entry);
            } else {
                i += 1;
            }
        }
    }

    fn addWatch(self: *Fs, lua: vm.State, path: []const u8, cb_idx: c_int) !u32 {
        try self.ensureInotify();
        const wd = try self.inotify.addDir(path);

        const entry = try self.allocator.create(WatchEntry);
        errdefer self.allocator.destroy(entry);

        const cb = c.lua_ref(lua, cb_idx);
        errdefer _ = c.lua_unref(lua, cb);

        const id = self.next_watch_id;
        self.next_watch_id +%= 1;
        if (self.next_watch_id == 0) self.next_watch_id = 1;

        entry.* = .{
            .id = id,
            .wd = wd,
            .callback = cb,
        };
        try self.watches.append(self.allocator, entry);
        return id;
    }

    fn stopWatchById(self: *Fs, id: u32) void {
        for (self.watches.items, 0..) |entry, idx| {
            if (entry.id != id or entry.dead) continue;
            const wd = entry.wd;
            entry.dead = true;
            vm.unref(self.state, &entry.callback);
            if (!self.in_event) {
                _ = self.watches.orderedRemove(idx);
                self.allocator.destroy(entry);
            }
            var still_used = false;
            for (self.watches.items) |other| {
                if (!other.dead and other.wd == wd) {
                    still_used = true;
                    break;
                }
            }
            if (!still_used) {
                self.inotify.removeWatch(wd);
            }
            return;
        }
    }
};

const read_bytes_max: usize = 16 * 1024 * 1024;
const read_chunk_bytes: usize = 16 * 1024;

// Sequential read avoids fstat().st_size, which is 0 for /proc and /sys files.
fn readFileAll(allocator: std.mem.Allocator, path: []const u8, max_bytes: usize) ![]u8 {
    if (std.mem.findScalar(u8, path, 0) != null) return error.InvalidPath;
    const path_z = try allocator.dupeSentinel(u8, path, 0);
    defer allocator.free(path_z);

    const flags: linux.O = .{ .ACCMODE = .RDONLY, .CLOEXEC = true };
    const open_rc = linux.open(path_z.ptr, flags, 0);
    switch (linux.errno(open_rc)) {
        .SUCCESS => {},
        .NOENT => return error.FileNotFound,
        .ACCES, .PERM => return error.AccessDenied,
        .ISDIR => return error.IsDir,
        else => return error.OpenFailed,
    }
    const fd: c_int = @intCast(open_rc);
    defer _ = linux.close(fd);

    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(allocator);

    var chunk: [read_chunk_bytes]u8 = undefined;
    var eintr_count: u32 = 0;
    const eintr_max: u32 = 1024;
    while (out.items.len <= max_bytes) {
        const remaining = (max_bytes - out.items.len) + 1;
        const to_read = @min(chunk.len, remaining);
        const rc = linux.read(fd, &chunk, to_read);
        const err = linux.errno(rc);
        if (err == .INTR) {
            eintr_count += 1;
            if (eintr_count >= eintr_max) return error.ReadFailed;
            continue;
        }
        if (err != .SUCCESS) return error.ReadFailed;
        if (rc == 0) break;
        if (out.items.len + rc > max_bytes) return error.StreamTooLong;
        try out.appendSlice(allocator, chunk[0..rc]);
    }
    return try out.toOwnedSlice(allocator);
}

fn luaRead(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a file path");
    const contents = readFileAll(self.allocator, path, read_bytes_max) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer self.allocator.free(contents);
    vm.pushString(lua, contents);
    return 1;
}

fn luaWrite(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a file path");
    const data = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected content bytes");
    std.Io.Dir.cwd().writeFile(self.io, .{ .sub_path = path, .data = data }) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaAppend(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a file path");
    const data = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected content bytes");
    const path_z = self.allocator.dupeSentinel(u8, path, 0) catch return vm.failure(lua, "OutOfMemory");
    defer self.allocator.free(path_z);
    const flags: linux.O = .{ .ACCMODE = .WRONLY, .CREAT = true, .APPEND = true, .CLOEXEC = true };
    const rc = linux.open(path_z.ptr, flags, 0o644);
    if (linux.errno(rc) != .SUCCESS) return vm.failure(lua, "OpenFailed");
    const fd: c_int = @intCast(rc);
    defer _ = linux.close(fd);
    var offset: usize = 0;
    while (offset < data.len) {
        const w = linux.write(fd, data[offset..].ptr, data.len - offset);
        const err = linux.errno(w);
        if (err == .INTR) continue;
        if (err != .SUCCESS) return vm.failure(lua, "WriteFailed");
        offset += w;
    }
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaExists(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    _ = std.Io.Dir.cwd().statFile(self.io, path, .{}) catch {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaStat(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a path");
    const info = std.Io.Dir.cwd().statFile(self.io, path, .{}) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    c.lua_createtable(lua, 0, 3);
    const kind_name = @tagName(info.kind);
    vm.pushString(lua, kind_name);
    c.lua_setfield(lua, -2, "kind");
    c.lua_pushnumber(lua, @floatFromInt(info.size));
    c.lua_setfield(lua, -2, "size");
    c.lua_pushnumber(lua, @floatFromInt(info.mtime.toSeconds()));
    c.lua_setfield(lua, -2, "mtime");
    return 1;
}

fn luaStatvfs(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a path");
    if (path.len == 0 or std.mem.findScalar(u8, path, 0) != null) {
        return vm.failure(lua, "InvalidPath");
    }
    const path_z = self.allocator.dupeSentinel(u8, path, 0) catch {
        return vm.failure(lua, "OutOfMemory");
    };
    defer self.allocator.free(path_z);

    var vfs: c.struct_statvfs = undefined;
    if (c.statvfs(path_z.ptr, &vfs) != 0) {
        return vm.failure(lua, "StatvfsFailed");
    }
    const unit: u64 = if (vfs.f_frsize > 0) @intCast(vfs.f_frsize) else @intCast(vfs.f_bsize);
    const total: u64 = @as(u64, @intCast(vfs.f_blocks)) *| unit;
    const free: u64 = @as(u64, @intCast(vfs.f_bfree)) *| unit;
    const avail: u64 = @as(u64, @intCast(vfs.f_bavail)) *| unit;
    const used: u64 = total -| free;

    c.lua_createtable(lua, 0, 4);
    c.lua_pushnumber(lua, @floatFromInt(total));
    c.lua_setfield(lua, -2, "total");
    c.lua_pushnumber(lua, @floatFromInt(used));
    c.lua_setfield(lua, -2, "used");
    c.lua_pushnumber(lua, @floatFromInt(avail));
    c.lua_setfield(lua, -2, "avail");
    c.lua_pushnumber(lua, @floatFromInt(free));
    c.lua_setfield(lua, -2, "free");
    return 1;
}

fn luaList(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a directory path");
    var dir = std.Io.Dir.cwd().openDir(self.io, path, .{ .iterate = true }) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer dir.close(self.io);
    c.lua_createtable(lua, 0, 8);
    var it = dir.iterate();
    var idx: c_int = 1;
    while (it.next(self.io) catch null) |entry| {
        vm.pushString(lua, entry.name);
        c.lua_rawseti(lua, -2, idx);
        idx += 1;
    }
    return 1;
}

fn luaMkdir(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a directory path");
    std.Io.Dir.cwd().createDirPath(self.io, path) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaRemove(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a path");
    std.Io.Dir.cwd().deleteFile(self.io, path) catch {
        std.Io.Dir.cwd().deleteDir(self.io, path) catch |err| {
            return vm.failure(lua, @errorName(err));
        };
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWatch(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a path to watch");
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) return vm.failure(lua, "expected a callback");

    const id = self.addWatch(lua, path, 2) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushlightuserdata(lua, self);
    c.lua_pushinteger(lua, @intCast(id));
    c.lua_pushcclosurek(lua, luaStopWatch, "stop_watch", 2, null);
    return 1;
}

fn luaStopWatch(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const id = vm.intArg(lua, c.lua_upvalueindex(2), 1, std.math.maxInt(i32)) orelse return 0;
    self.stopWatchById(@intCast(id));
    return 0;
}

fn luaEnv(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Fs, lua);
    const name = vm.bytes(lua, 1) orelse {
        c.lua_pushnil(lua);
        return 1;
    };
    const name_z = self.allocator.dupeSentinel(u8, name, 0) catch {
        c.lua_pushnil(lua);
        return 1;
    };
    defer self.allocator.free(name_z);
    const val = std.c.getenv(name_z.ptr);
    if (val == null) {
        c.lua_pushnil(lua);
        return 1;
    }
    vm.pushString(lua, std.mem.span(val.?));
    return 1;
}

fn luaCwd(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    var buf: [4096]u8 = undefined;
    const rc = linux.getcwd(&buf, buf.len);
    if (linux.errno(rc) != .SUCCESS) return vm.failure(lua, "GetCwdFailed");
    const len = std.mem.indexOfScalar(u8, &buf, 0) orelse buf.len;
    vm.pushString(lua, buf[0..len]);
    return 1;
}

test "readFileAll reads virtual proc files with zero st_size" {
    const allocator = std.testing.allocator;
    const uptime = try readFileAll(allocator, "/proc/uptime", read_bytes_max);
    defer allocator.free(uptime);
    try std.testing.expect(uptime.len > 0);
    try std.testing.expect(std.mem.findScalar(u8, uptime, ' ') != null);

    const meminfo = try readFileAll(allocator, "/proc/meminfo", read_bytes_max);
    defer allocator.free(meminfo);
    try std.testing.expect(std.mem.find(u8, meminfo, "MemTotal:") != null);

    try std.testing.expectError(
        error.StreamTooLong,
        readFileAll(allocator, "/proc/meminfo", 8),
    );
}

const std = @import("std");
const c = @import("native");
const linux = std.os.linux;
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");

const max_in_flight: usize = 16;
const max_body_bytes: usize = 16 * 1024 * 1024;

const LimitedAllocWriter = struct {
    allocator: std.mem.Allocator,
    list: std.ArrayList(u8) = .empty,
    max_bytes: usize,
    too_large: bool = false,
    writer: std.Io.Writer,

    fn init(allocator: std.mem.Allocator, max_bytes: usize) LimitedAllocWriter {
        return .{
            .allocator = allocator,
            .max_bytes = max_bytes,
            .writer = .{
                .buffer = &.{},
                .vtable = &.{ .drain = drain },
            },
        };
    }

    fn deinit(self: *LimitedAllocWriter) void {
        self.list.deinit(self.allocator);
    }

    fn appendBytes(self: *LimitedAllocWriter, bytes: []const u8) std.Io.Writer.Error!void {
        if (bytes.len > self.max_bytes - self.list.items.len) {
            self.too_large = true;
            return error.WriteFailed;
        }
        self.list.appendSlice(self.allocator, bytes) catch return error.WriteFailed;
    }

    fn drain(w: *std.Io.Writer, data: []const []const u8, splat: usize) std.Io.Writer.Error!usize {
        const self: *LimitedAllocWriter = @fieldParentPtr("writer", w);
        if (w.end > 0) {
            try self.appendBytes(w.buffer[0..w.end]);
            w.end = 0;
        }
        if (data.len == 0) return 0;
        var consumed: usize = 0;
        for (data[0 .. data.len - 1]) |slice| {
            try self.appendBytes(slice);
            consumed += slice.len;
        }
        const pattern = data[data.len - 1];
        for (0..splat) |_| {
            try self.appendBytes(pattern);
            consumed += pattern.len;
        }
        return consumed;
    }
};

const WorkerSlot = struct {
    thread: ?std.Thread = null,
    done: std.atomic.Value(bool) = .init(false),
};

const Completed = struct {
    callback: c_int,
    status: u16 = 0,
    body: []u8 = &.{},
    err_msg: ?[]u8 = null,
};

const Shared = struct {
    allocator: std.mem.Allocator,
    io: std.Io,
    mutex: std.Io.Mutex = .init,
    done_queue: std.ArrayList(Completed) = .empty,
    wake_fd: c_int = -1,
    alive: bool = true,
    workers: [max_in_flight]WorkerSlot = @splat(.{}),

    fn postResult(self: *Shared, result: Completed) void {
        self.mutex.lockUncancelable(self.io);
        defer self.mutex.unlock(self.io);
        if (!self.alive) {
            if (result.body.len > 0) self.allocator.free(result.body);
            if (result.err_msg) |m| self.allocator.free(m);
            return;
        }
        self.done_queue.append(self.allocator, result) catch {
            if (result.body.len > 0) self.allocator.free(result.body);
            if (result.err_msg) |m| self.allocator.free(m);
            return;
        };
        if (self.wake_fd >= 0) {
            const one: u64 = 1;
            _ = std.c.write(self.wake_fd, @ptrCast(&one), @sizeOf(u64));
        }
    }
};

const RequestJob = struct {
    shared: *Shared,
    slot_index: usize,
    callback: c_int,
    method: std.http.Method,
    url: []u8,
    body: ?[]u8 = null,
    headers: []std.http.Header = &.{},

    fn deinit(self: *RequestJob) void {
        const alloc = self.shared.allocator;
        alloc.free(self.url);
        if (self.body) |b| alloc.free(b);
        for (self.headers) |h| {
            alloc.free(h.name);
            alloc.free(h.value);
        }
        if (self.headers.len > 0) alloc.free(self.headers);
        alloc.destroy(self);
    }
};

/// Non-blocking HTTP/HTTPS client using background threads and eventfd wakeup.
pub const Net = struct {
    allocator: std.mem.Allocator = undefined,
    io: std.Io = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    shared: ?*Shared = null,
    wake_handle: ?reactor.Handle = null,

    pub fn init(
        self: *Net,
        allocator: std.mem.Allocator,
        io: std.Io,
        loop: *reactor.Loop,
        state: vm.State,
    ) !void {
        self.* = .{
            .allocator = allocator,
            .io = io,
            .loop = loop,
            .state = state,
        };
        const rc = linux.eventfd(0, linux.EFD.NONBLOCK | linux.EFD.CLOEXEC);
        if (linux.errno(rc) != .SUCCESS) return error.EventFdFailed;
        const wake_fd: c_int = @intCast(rc);
        errdefer _ = linux.close(wake_fd);

        const shared = try allocator.create(Shared);
        errdefer allocator.destroy(shared);
        shared.* = .{
            .allocator = allocator,
            .io = io,
            .wake_fd = wake_fd,
        };
        self.shared = shared;
        errdefer self.shared = null;
        self.wake_handle = try loop.addFd(wake_fd, linux.EPOLL.IN, self, onWake);
    }

    pub fn deinit(self: *Net) void {
        const shared = self.shared orelse return;
        self.shared = null;
        if (self.wake_handle) |h| {
            self.loop.removeFd(h);
            self.wake_handle = null;
        }
        shared.mutex.lockUncancelable(shared.io);
        shared.alive = false;
        if (shared.wake_fd >= 0) {
            _ = linux.close(shared.wake_fd);
            shared.wake_fd = -1;
        }
        shared.mutex.unlock(shared.io);

        for (&shared.workers) |*slot| {
            if (slot.thread) |thread| {
                thread.join();
                slot.thread = null;
                slot.done.store(false, .release);
            }
        }

        for (shared.done_queue.items) |*item| {
            vm.unref(self.state, &item.callback);
            if (item.body.len > 0) shared.allocator.free(item.body);
            if (item.err_msg) |m| shared.allocator.free(m);
        }
        shared.done_queue.deinit(shared.allocator);
        shared.allocator.destroy(shared);
    }

    fn reapFinishedWorkers(shared: *Shared) void {
        for (&shared.workers) |*slot| {
            if (slot.thread != null and slot.done.load(.acquire)) {
                slot.thread.?.join();
                slot.thread = null;
                slot.done.store(false, .release);
            }
        }
    }

    pub fn pushModule(self: *Net, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "request", .func = luaRequest },
            .{ .name = "get", .func = luaGet },
        });
    }

    fn onWake(ctx: ?*anyopaque, fd: c_int, _: u32) void {
        const self: *Net = @ptrCast(@alignCast(ctx.?));
        var val: u64 = 0;
        _ = std.c.read(fd, @ptrCast(&val), @sizeOf(u64));
        self.drainCompleted();
    }

    fn drainCompleted(self: *Net) void {
        const shared = self.shared orelse return;
        reapFinishedWorkers(shared);
        var batch: std.ArrayList(Completed) = .empty;
        defer batch.deinit(self.allocator);

        shared.mutex.lockUncancelable(shared.io);
        std.mem.swap(std.ArrayList(Completed), &batch, &shared.done_queue);
        shared.mutex.unlock(shared.io);

        const lua = self.state;
        for (batch.items) |item| {
            defer {
                if (item.body.len > 0) self.allocator.free(item.body);
                if (item.err_msg) |m| self.allocator.free(m);
                _ = c.lua_unref(lua, item.callback);
            }
            if (item.err_msg) |msg| {
                c.lua_pushboolean(lua, 0);
                vm.pushString(lua, msg);
                _ = vm.invokeRef(lua, item.callback, 2, "net.request");
            } else {
                c.lua_pushboolean(lua, 1);
                c.lua_createtable(lua, 0, 2);
                c.lua_pushinteger(lua, @intCast(item.status));
                c.lua_setfield(lua, -2, "status");
                vm.pushString(lua, item.body);
                c.lua_setfield(lua, -2, "body");
                _ = vm.invokeRef(lua, item.callback, 2, "net.request");
            }
        }
    }

    fn workerMain(job: *RequestJob) void {
        const shared = job.shared;
        const slot_index = job.slot_index;
        defer {
            job.deinit();
            shared.workers[slot_index].done.store(true, .release);
        }

        var client: std.http.Client = .{ .allocator = shared.allocator, .io = shared.io };
        defer client.deinit();

        var body_writer = LimitedAllocWriter.init(shared.allocator, max_body_bytes);
        defer body_writer.deinit();

        const res = client.fetch(.{
            .location = .{ .url = job.url },
            .method = job.method,
            .payload = job.body,
            .extra_headers = job.headers,
            .response_writer = &body_writer.writer,
        }) catch |err| {
            const err_name = if (body_writer.too_large) "ResponseTooLarge" else @errorName(err);
            const msg = shared.allocator.dupe(u8, err_name) catch null;
            shared.postResult(.{ .callback = job.callback, .err_msg = msg });
            return;
        };

        const body: []u8 = body_writer.list.toOwnedSlice(shared.allocator) catch &.{};
        shared.postResult(.{
            .callback = job.callback,
            .status = @backingInt(res.status),
            .body = body,
        });
    }

    fn startRequest(
        self: *Net,
        method: std.http.Method,
        url: []const u8,
        body: ?[]const u8,
        headers: []std.http.Header,
        callback: c_int,
    ) !void {
        const shared = self.shared orelse return error.NetClosed;
        reapFinishedWorkers(shared);

        var free_slot: ?usize = null;
        for (shared.workers, 0..) |slot, i| {
            if (slot.thread == null) {
                free_slot = i;
                break;
            }
        }
        const slot_index = free_slot orelse return error.TooManyRequests;

        const job = try self.allocator.create(RequestJob);
        errdefer self.allocator.destroy(job);
        const url_copy = try self.allocator.dupe(u8, url);
        errdefer self.allocator.free(url_copy);
        const body_copy = if (body) |b| try self.allocator.dupe(u8, b) else null;
        errdefer if (body_copy) |b| self.allocator.free(b);

        job.* = .{
            .shared = shared,
            .slot_index = slot_index,
            .callback = callback,
            .method = method,
            .url = url_copy,
            .body = body_copy,
            .headers = headers,
        };
        shared.workers[slot_index].done.store(false, .release);
        shared.workers[slot_index].thread = try std.Thread.spawn(.{}, workerMain, .{job});
    }
};

fn parseMethod(name: []const u8) std.http.Method {
    if (std.ascii.eqlIgnoreCase(name, "POST")) return .POST;
    if (std.ascii.eqlIgnoreCase(name, "PUT")) return .PUT;
    if (std.ascii.eqlIgnoreCase(name, "PATCH")) return .PATCH;
    if (std.ascii.eqlIgnoreCase(name, "DELETE")) return .DELETE;
    if (std.ascii.eqlIgnoreCase(name, "HEAD")) return .HEAD;
    return .GET;
}

fn luaGet(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Net, lua);
    const url = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected url");
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) return vm.failure(lua, "expected callback");
    const cb = c.lua_ref(lua, 2);
    self.startRequest(.GET, url, null, &.{}, cb) catch |err| {
        _ = c.lua_unref(lua, cb);
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn readHeaders(allocator: std.mem.Allocator, lua: vm.State, table_idx: c_int) ![]std.http.Header {
    var headers_list: std.ArrayList(std.http.Header) = .empty;
    errdefer {
        for (headers_list.items) |h| {
            allocator.free(h.name);
            allocator.free(h.value);
        }
        headers_list.deinit(allocator);
    }
    vm.field(lua, table_idx, "headers");
    defer vm.pop(lua);
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
        const hdr_idx = c.lua_gettop(lua);
        c.lua_pushnil(lua);
        while (c.lua_next(lua, hdr_idx) != 0) {
            defer vm.pop(lua);
            const k = vm.bytes(lua, -2) orelse continue;
            const v = vm.bytes(lua, -1) orelse continue;
            const kn = try allocator.dupe(u8, k);
            errdefer allocator.free(kn);
            const vn = try allocator.dupe(u8, v);
            errdefer allocator.free(vn);
            try headers_list.append(allocator, .{ .name = kn, .value = vn });
        }
    }
    return try headers_list.toOwnedSlice(allocator);
}

fn luaRequest(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Net, lua);
    if (c.lua_type(lua, 1) != c.LUA_TTABLE) return vm.failure(lua, "expected options table");
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) return vm.failure(lua, "expected callback");

    const url = vm.optString(lua, 1, "url") orelse return vm.failure(lua, "expected url");
    const method_str = vm.optString(lua, 1, "method") orelse "GET";
    const body = vm.optString(lua, 1, "body");

    const headers = readHeaders(self.allocator, lua, 1) catch return vm.failure(lua, "OutOfMemory");
    const cb = c.lua_ref(lua, 2);
    self.startRequest(parseMethod(method_str), url, body, headers, cb) catch |err| {
        for (headers) |h| {
            self.allocator.free(h.name);
            self.allocator.free(h.value);
        }
        if (headers.len > 0) self.allocator.free(headers);
        _ = c.lua_unref(lua, cb);
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

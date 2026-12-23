const std = @import("std");
const c = @import("native");
const linux = std.os.linux;
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");

const max_write_buf: usize = 4 * 1024 * 1024;

const Conn = struct {
    service: *Ipc,
    id: u32,
    fd: c_int,
    handle: reactor.Handle,
    on_data: c_int,
    on_close: c_int,
    write_buf: std.ArrayList(u8) = .empty,
    write_pos: usize = 0,
    dead: bool = false,
    in_callback: bool = false,

    fn onEvents(ctx: ?*anyopaque, _: c_int, events: u32) void {
        const self: *Conn = @ptrCast(@alignCast(ctx.?));
        if (self.dead) return;

        const svc = self.service;
        self.in_callback = true;
        if (events & linux.EPOLL.OUT != 0) {
            self.flushWrite();
        }
        if (!self.dead and events & linux.EPOLL.IN != 0) {
            self.readLoop();
        }
        if (!self.dead and events & (linux.EPOLL.HUP | linux.EPOLL.ERR) != 0) {
            self.close();
        }
        self.in_callback = false;
        if (self.dead) {
            svc.allocator.destroy(self);
        }
    }

    fn readLoop(self: *Conn) void {
        var buf: [8192]u8 = undefined;
        for (0..64) |_| {
            const count = linux.read(self.fd, &buf, buf.len);
            if (count == 0) {
                self.close();
                return;
            }
            const err = linux.errno(count);
            if (err == .INTR) continue;
            if (err == .AGAIN) return;
            if (err != .SUCCESS) {
                self.close();
                return;
            }
            const chunk = buf[0..count];
            vm.pushString(self.service.state, chunk);
            _ = vm.invokeRef(self.service.state, self.on_data, 1, "ipc.data");
            if (self.dead) return;
        }
    }

    fn enqueueWrite(self: *Conn, data: []const u8) bool {
        if (self.dead) return false;
        if (data.len == 0) return true;
        const pending = self.write_buf.items.len - self.write_pos;
        if (pending + data.len > max_write_buf) return false;

        if (self.write_pos == self.write_buf.items.len) {
            self.write_buf.clearRetainingCapacity();
            self.write_pos = 0;
        }
        self.write_buf.appendSlice(self.service.allocator, data) catch return false;
        const was_in_cb = self.in_callback;
        self.in_callback = true;
        self.flushWrite();
        self.in_callback = was_in_cb;
        const ok = !self.dead;
        if (self.dead and !self.in_callback) {
            self.service.allocator.destroy(self);
        }
        return ok;
    }

    fn flushWrite(self: *Conn) void {
        while (self.write_pos < self.write_buf.items.len) {
            const slice = self.write_buf.items[self.write_pos..];
            const rc = linux.write(self.fd, slice.ptr, slice.len);
            const err = linux.errno(rc);
            if (err == .INTR) continue;
            if (err == .AGAIN) {
                self.service.loop.modFd(self.handle, linux.EPOLL.IN | linux.EPOLL.OUT) catch {};
                return;
            }
            if (err != .SUCCESS) {
                self.close();
                return;
            }
            self.write_pos += rc;
        }
        self.write_buf.clearRetainingCapacity();
        self.write_pos = 0;
        self.service.loop.modFd(self.handle, linux.EPOLL.IN) catch {};
    }

    fn close(self: *Conn) void {
        if (self.dead) return;
        const svc = self.service;
        self.dead = true;
        svc.detachConn(self.id);
        svc.loop.removeFd(self.handle);
        if (self.fd >= 0) {
            _ = linux.close(self.fd);
            self.fd = -1;
        }
        self.write_buf.deinit(svc.allocator);
        self.write_buf = .empty;
        self.write_pos = 0;
        const on_close = self.on_close;
        self.on_close = vm.no_ref;
        vm.unref(svc.state, &self.on_data);
        const was_in_cb = self.in_callback;
        self.in_callback = true;
        if (on_close != vm.no_ref) {
            _ = vm.invokeRef(svc.state, on_close, 0, "ipc.close");
            _ = c.lua_unref(svc.state, on_close);
        }
        self.in_callback = was_in_cb;
        if (!self.in_callback) {
            svc.allocator.destroy(self);
        }
    }
};

const Server = struct {
    service: *Ipc,
    id: u32,
    fd: c_int,
    handle: reactor.Handle,
    path: [:0]u8,
    on_connect: c_int,
    dead: bool = false,
    in_callback: bool = false,

    fn onAccept(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Server = @ptrCast(@alignCast(ctx.?));
        if (self.dead) return;
        const svc = self.service;
        self.in_callback = true;
        for (0..32) |_| {
            const rc = linux.accept4(
                self.fd,
                null,
                null,
                linux.SOCK.NONBLOCK | linux.SOCK.CLOEXEC,
            );
            const err = linux.errno(rc);
            if (err == .INTR) continue;
            if (err == .AGAIN) break;
            if (err != .SUCCESS) break;

            const client_fd: c_int = @intCast(rc);
            const conn = svc.adoptFd(client_fd, vm.no_ref, vm.no_ref) catch {
                _ = linux.close(client_fd);
                break;
            };
            pushConn(svc.state, svc, conn.id);
            _ = vm.invokeRef(svc.state, self.on_connect, 1, "ipc.connect");
            if (self.dead) break;
        }
        self.in_callback = false;
        if (self.dead) {
            svc.allocator.free(self.path);
            svc.allocator.destroy(self);
        }
    }

    fn close(self: *Server) void {
        if (self.dead) return;
        const svc = self.service;
        self.dead = true;
        svc.detachServer(self.id);
        svc.loop.removeFd(self.handle);
        if (self.fd >= 0) {
            _ = linux.close(self.fd);
            self.fd = -1;
        }
        _ = linux.unlink(self.path.ptr);
        vm.unref(svc.state, &self.on_connect);
        if (!self.in_callback) {
            svc.allocator.free(self.path);
            svc.allocator.destroy(self);
        }
    }
};

pub const Ipc = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    conns: std.ArrayList(*Conn) = .empty,
    servers: std.ArrayList(*Server) = .empty,
    next_conn_id: u32 = 1,
    next_server_id: u32 = 1,

    pub fn init(self: *Ipc, allocator: std.mem.Allocator, loop: *reactor.Loop, state: vm.State) void {
        self.* = .{
            .allocator = allocator,
            .loop = loop,
            .state = state,
        };
    }

    pub fn deinit(self: *Ipc) void {
        for (self.servers.items) |srv| {
            if (!srv.dead) {
                self.loop.removeFd(srv.handle);
                if (srv.fd >= 0) _ = linux.close(srv.fd);
                _ = linux.unlink(srv.path.ptr);
            }
            vm.unref(self.state, &srv.on_connect);
            self.allocator.free(srv.path);
            self.allocator.destroy(srv);
        }
        self.servers.deinit(self.allocator);

        for (self.conns.items) |conn| {
            if (!conn.dead) {
                self.loop.removeFd(conn.handle);
                _ = linux.close(conn.fd);
            }
            conn.write_buf.deinit(self.allocator);
            vm.unref(self.state, &conn.on_data);
            vm.unref(self.state, &conn.on_close);
            self.allocator.destroy(conn);
        }
        self.conns.deinit(self.allocator);
        self.* = .{};
    }

    fn findConn(self: *Ipc, id: u32) ?*Conn {
        for (self.conns.items) |conn| {
            if (conn.id == id) return conn;
        }
        return null;
    }

    fn detachConn(self: *Ipc, id: u32) void {
        for (self.conns.items, 0..) |conn, idx| {
            if (conn.id != id) continue;
            _ = self.conns.orderedRemove(idx);
            return;
        }
    }

    fn findServer(self: *Ipc, id: u32) ?*Server {
        for (self.servers.items) |srv| {
            if (srv.id == id) return srv;
        }
        return null;
    }

    fn detachServer(self: *Ipc, id: u32) void {
        for (self.servers.items, 0..) |srv, idx| {
            if (srv.id != id) continue;
            _ = self.servers.orderedRemove(idx);
            return;
        }
    }

    pub fn pushModule(self: *Ipc, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "connect", .func = luaConnect },
            .{ .name = "listen", .func = luaListen },
        });
    }

    fn adoptFd(self: *Ipc, fd: c_int, on_data: c_int, on_close: c_int) !*Conn {
        const conn = try self.allocator.create(Conn);
        errdefer self.allocator.destroy(conn);
        const id = self.next_conn_id;
        self.next_conn_id +%= 1;
        if (self.next_conn_id == 0) self.next_conn_id = 1;
        conn.* = .{
            .service = self,
            .id = id,
            .fd = fd,
            .handle = undefined,
            .on_data = on_data,
            .on_close = on_close,
        };
        conn.handle = try self.loop.addFd(fd, linux.EPOLL.IN, conn, Conn.onEvents);
        errdefer self.loop.removeFd(conn.handle);
        try self.conns.append(self.allocator, conn);
        return conn;
    }

    fn connectUnix(self: *Ipc, lua: vm.State, path: []const u8, handlers_idx: c_int) !*Conn {
        if (std.mem.findScalar(u8, path, 0) != null) return error.InvalidPath;
        var addr: std.posix.sockaddr.un = .{ .path = @splat(0) };
        if (path.len + 1 > addr.path.len) return error.PathTooLong;
        @memcpy(addr.path[0..path.len], path);

        const fd = std.c.socket(
            std.c.AF.UNIX,
            std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC | std.c.SOCK.NONBLOCK,
            0,
        );
        if (fd < 0) return error.SocketFailed;
        errdefer _ = std.c.close(fd);
        if (std.c.connect(fd, @ptrCast(&addr), @sizeOf(std.posix.sockaddr.un)) < 0) {
            const err = std.c._errno().*;
            if (err != @backingInt(std.posix.E.INPROGRESS) and err != @backingInt(std.posix.E.AGAIN)) {
                return error.ConnectFailed;
            }
        }
        const on_data = vm.readHook(lua, handlers_idx, "data");
        errdefer _ = c.lua_unref(lua, on_data);
        const on_close = vm.readHook(lua, handlers_idx, "close");
        errdefer _ = c.lua_unref(lua, on_close);
        return self.adoptFd(fd, on_data, on_close);
    }

    fn listenUnix(self: *Ipc, lua: vm.State, path: []const u8, on_connect_idx: c_int) !*Server {
        if (std.mem.findScalar(u8, path, 0) != null) return error.InvalidPath;
        var addr: std.posix.sockaddr.un = .{ .path = @splat(0) };
        if (path.len + 1 > addr.path.len) return error.PathTooLong;
        @memcpy(addr.path[0..path.len], path);

        const path_z = try self.allocator.dupeSentinel(u8, path, 0);
        errdefer self.allocator.free(path_z);
        var stx: linux.Statx = undefined;
        if (linux.errno(linux.statx(
            linux.AT.FDCWD,
            path_z.ptr,
            linux.AT.SYMLINK_NOFOLLOW,
            .{ .TYPE = true },
            &stx,
        )) == .SUCCESS) {
            if ((stx.mode & linux.S.IFMT) != linux.S.IFSOCK) return error.PathExists;
            _ = linux.unlink(path_z.ptr);
        }

        const fd = std.c.socket(
            std.c.AF.UNIX,
            std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC | std.c.SOCK.NONBLOCK,
            0,
        );
        if (fd < 0) return error.SocketFailed;
        errdefer _ = std.c.close(fd);

        if (std.c.bind(fd, @ptrCast(&addr), @sizeOf(std.posix.sockaddr.un)) < 0) {
            return error.BindFailed;
        }
        if (std.c.listen(fd, 32) < 0) return error.ListenFailed;

        const srv = try self.allocator.create(Server);
        errdefer self.allocator.destroy(srv);
        const cb = c.lua_ref(lua, on_connect_idx);
        errdefer _ = c.lua_unref(lua, cb);

        const id = self.next_server_id;
        self.next_server_id +%= 1;
        if (self.next_server_id == 0) self.next_server_id = 1;

        srv.* = .{
            .service = self,
            .id = id,
            .fd = fd,
            .handle = undefined,
            .path = path_z,
            .on_connect = cb,
        };
        srv.handle = try self.loop.addFd(fd, linux.EPOLL.IN, srv, Server.onAccept);
        errdefer self.loop.removeFd(srv.handle);
        try self.servers.append(self.allocator, srv);
        return srv;
    }
};

fn luaConnect(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a socket path");
    const conn = self.connectUnix(lua, path, 2) catch |err| return vm.failure(lua, @errorName(err));
    pushConn(lua, self, conn.id);
    return 1;
}

fn luaListen(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a socket path");
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) return vm.failure(lua, "expected on_connect callback");
    const srv = self.listenUnix(lua, path, 2) catch |err| return vm.failure(lua, @errorName(err));
    pushServer(lua, self, srv.id);
    return 1;
}

fn pushConn(lua: vm.State, ipc: *Ipc, id: u32) void {
    vm.pushHandleTable(lua, ipc, id, &.{
        .{ .name = "write", .func = luaConnWrite },
        .{ .name = "on_data", .func = luaConnOnData },
        .{ .name = "on_close", .func = luaConnOnClose },
        .{ .name = "close", .func = luaConnClose },
    });
}

fn pushServer(lua: vm.State, ipc: *Ipc, id: u32) void {
    vm.pushHandleTable(lua, ipc, id, &.{
        .{ .name = "close", .func = luaServerClose },
    });
}

fn luaConnWrite(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const id = vm.handleId(lua) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const conn = self.findConn(id) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const data = vm.bytes(lua, 2) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, @intFromBool(conn.enqueueWrite(data)));
    return 1;
}

fn luaConnOnData(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const id = vm.handleId(lua) orelse return 0;
    const conn = self.findConn(id) orelse return 0;
    vm.unref(lua, &conn.on_data);
    if (c.lua_type(lua, 2) == c.LUA_TFUNCTION) {
        conn.on_data = c.lua_ref(lua, 2);
    }
    return 0;
}

fn luaConnOnClose(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const id = vm.handleId(lua) orelse return 0;
    const conn = self.findConn(id) orelse return 0;
    vm.unref(lua, &conn.on_close);
    if (c.lua_type(lua, 2) == c.LUA_TFUNCTION) {
        conn.on_close = c.lua_ref(lua, 2);
    }
    return 0;
}

fn luaConnClose(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const id = vm.handleId(lua) orelse return 0;
    const conn = self.findConn(id) orelse return 0;
    conn.close();
    return 0;
}

fn luaServerClose(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Ipc, lua);
    const id = vm.handleId(lua) orelse return 0;
    const srv = self.findServer(id) orelse return 0;
    srv.close();
    return 0;
}

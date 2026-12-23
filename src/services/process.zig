const std = @import("std");
const c = @import("native");
const linux = std.os.linux;
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");

const max_exec_capture: usize = 4 * 1024 * 1024;

const Child = struct {
    service: *Processes,
    id: u32,
    pid: std.posix.pid_t,
    pidfd: c_int,
    stdin_fd: c_int,
    stdout_fd: c_int,
    stderr_fd: c_int,
    stdin_handle: ?reactor.Handle = null,
    stdout_handle: ?reactor.Handle = null,
    stderr_handle: ?reactor.Handle = null,
    pid_handle: reactor.Handle,
    on_stdout: c_int = vm.no_ref,
    on_stderr: c_int = vm.no_ref,
    on_exit: c_int = vm.no_ref,
    exec_mode: bool = false,
    exec_stdout: std.ArrayList(u8) = .empty,
    exec_stderr: std.ArrayList(u8) = .empty,
    stdin_buf: std.ArrayList(u8) = .empty,
    stdin_pos: usize = 0,
    dead: bool = false,

    fn readPipe(self: *Child, fd: c_int, is_stdout: bool) void {
        var buf: [8192]u8 = undefined;
        for (0..64) |_| {
            const count = linux.read(fd, &buf, buf.len);
            if (count == 0) {
                self.closePipe(fd);
                return;
            }
            const err = linux.errno(count);
            if (err == .INTR) continue;
            if (err == .AGAIN) return;
            if (err != .SUCCESS) {
                self.closePipe(fd);
                return;
            }
            const chunk = buf[0..count];
            if (self.exec_mode) {
                const target = if (is_stdout) &self.exec_stdout else &self.exec_stderr;
                if (target.items.len + chunk.len <= max_exec_capture) {
                    target.appendSlice(self.service.allocator, chunk) catch {};
                }
            } else {
                const cb = if (is_stdout) self.on_stdout else self.on_stderr;
                if (cb != vm.no_ref) {
                    vm.pushString(self.service.state, chunk);
                    _ = vm.invokeRef(self.service.state, cb, 1, "process.pipe");
                }
            }
        }
    }

    fn closePipe(self: *Child, fd: c_int) void {
        if (fd == self.stdout_fd) {
            if (self.stdout_handle) |h| {
                self.service.loop.removeFd(h);
                self.stdout_handle = null;
            }
            self.stdout_fd = -1;
        } else if (fd == self.stderr_fd) {
            if (self.stderr_handle) |h| {
                self.service.loop.removeFd(h);
                self.stderr_handle = null;
            }
            self.stderr_fd = -1;
        }
        _ = linux.close(fd);
    }

    fn onStdout(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Child = @ptrCast(@alignCast(ctx.?));
        if (self.stdout_fd >= 0) self.readPipe(self.stdout_fd, true);
    }

    fn onStderr(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Child = @ptrCast(@alignCast(ctx.?));
        if (self.stderr_fd >= 0) self.readPipe(self.stderr_fd, false);
    }

    fn onStdinWritable(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Child = @ptrCast(@alignCast(ctx.?));
        self.flushStdin();
    }

    fn enqueueStdin(self: *Child, data: []const u8) bool {
        if (self.dead or self.stdin_fd < 0) return false;
        if (data.len == 0) return true;
        if (self.stdin_pos == self.stdin_buf.items.len) {
            self.stdin_buf.clearRetainingCapacity();
            self.stdin_pos = 0;
        }
        self.stdin_buf.appendSlice(self.service.allocator, data) catch return false;
        self.flushStdin();
        return !self.dead;
    }

    fn flushStdin(self: *Child) void {
        while (self.stdin_pos < self.stdin_buf.items.len) {
            const slice = self.stdin_buf.items[self.stdin_pos..];
            const rc = linux.write(self.stdin_fd, slice.ptr, slice.len);
            const err = linux.errno(rc);
            if (err == .INTR) continue;
            if (err == .AGAIN) {
                if (self.stdin_handle == null) {
                    self.stdin_handle = self.service.loop.addFd(
                        self.stdin_fd,
                        linux.EPOLL.OUT,
                        self,
                        onStdinWritable,
                    ) catch null;
                }
                return;
            }
            if (err != .SUCCESS) {
                self.closeStdin();
                return;
            }
            self.stdin_pos += rc;
        }
        self.stdin_buf.clearRetainingCapacity();
        self.stdin_pos = 0;
        if (self.stdin_handle) |h| {
            self.service.loop.removeFd(h);
            self.stdin_handle = null;
        }
    }

    fn closeStdin(self: *Child) void {
        if (self.stdin_handle) |h| {
            self.service.loop.removeFd(h);
            self.stdin_handle = null;
        }
        closeFd(&self.stdin_fd);
        self.stdin_buf.deinit(self.service.allocator);
        self.stdin_buf = .empty;
        self.stdin_pos = 0;
    }

    fn onExit(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const self: *Child = @ptrCast(@alignCast(ctx.?));
        if (self.stdout_fd >= 0) self.readPipe(self.stdout_fd, true);
        if (self.stderr_fd >= 0) self.readPipe(self.stderr_fd, false);

        self.service.loop.removeFd(self.pid_handle);
        closeFd(&self.pidfd);
        var status: i32 = 0;
        var wait_res: usize = 0;
        var wait_err: linux.E = .SUCCESS;
        for (0..8) |_| {
            wait_res = linux.waitpid(self.pid, &status, 0);
            wait_err = linux.errno(wait_res);
            if (wait_err != .INTR) break;
        }
        const lua = self.service.state;
        const exited_ok = wait_err == .SUCCESS;

        const on_exit = self.on_exit;
        self.on_exit = vm.no_ref;
        defer if (on_exit != vm.no_ref) {
            _ = c.lua_unref(lua, on_exit);
        };

        if (exited_ok and on_exit != vm.no_ref) {
            const bits: u32 = @bitCast(status);
            if (self.exec_mode) {
                const ok = linux.W.IFEXITED(bits) and linux.W.EXITSTATUS(bits) == 0;
                c.lua_pushboolean(lua, @intFromBool(ok));
                c.lua_createtable(lua, 0, 4);
                if (linux.W.IFEXITED(bits)) {
                    c.lua_pushinteger(lua, @intCast(linux.W.EXITSTATUS(bits)));
                    c.lua_setfield(lua, -2, "code");
                } else {
                    c.lua_pushinteger(lua, @intCast(@backingInt(linux.W.TERMSIG(bits))));
                    c.lua_setfield(lua, -2, "signal");
                }
                vm.pushString(lua, self.exec_stdout.items);
                c.lua_setfield(lua, -2, "stdout");
                vm.pushString(lua, self.exec_stderr.items);
                c.lua_setfield(lua, -2, "stderr");
                _ = vm.invokeRef(lua, on_exit, 2, "process.exec");
            } else {
                if (linux.W.IFEXITED(bits)) {
                    c.lua_pushinteger(lua, @intCast(linux.W.EXITSTATUS(bits)));
                    c.lua_pushnil(lua);
                } else {
                    c.lua_pushnil(lua);
                    c.lua_pushinteger(lua, @intCast(@backingInt(linux.W.TERMSIG(bits))));
                }
                _ = vm.invokeRef(lua, on_exit, 2, "process.exit");
            }
        }

        self.finish();
        self.service.removeById(self.id);
    }

    fn finish(self: *Child) void {
        self.dead = true;
        self.closeStdin();
        if (self.stdout_handle) |h| {
            self.service.loop.removeFd(h);
            self.stdout_handle = null;
        }
        if (self.stderr_handle) |h| {
            self.service.loop.removeFd(h);
            self.stderr_handle = null;
        }
        closeFd(&self.stdout_fd);
        closeFd(&self.stderr_fd);
        vm.unref(self.service.state, &self.on_stdout);
        vm.unref(self.service.state, &self.on_stderr);
        vm.unref(self.service.state, &self.on_exit);
        self.exec_stdout.deinit(self.service.allocator);
        self.exec_stdout = .empty;
        self.exec_stderr.deinit(self.service.allocator);
        self.exec_stderr = .empty;
    }
};

pub const Processes = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    children: std.ArrayList(*Child) = .empty,
    next_id: u32 = 1,

    pub fn init(self: *Processes, allocator: std.mem.Allocator, loop: *reactor.Loop, state: vm.State) void {
        self.* = .{
            .allocator = allocator,
            .loop = loop,
            .state = state,
        };
    }

    fn findById(self: *Processes, id: u32) ?*Child {
        for (self.children.items) |child| {
            if (child.id == id) return child;
        }
        return null;
    }

    fn removeById(self: *Processes, id: u32) void {
        for (self.children.items, 0..) |child, idx| {
            if (child.id != id) continue;
            _ = self.children.orderedRemove(idx);
            self.allocator.destroy(child);
            return;
        }
    }

    pub fn deinit(self: *Processes) void {
        for (self.children.items) |child| {
            if (!child.dead) {
                self.loop.removeFd(child.pid_handle);
                _ = linux.kill(child.pid, linux.SIG.KILL);
                var status: i32 = 0;
                _ = linux.waitpid(child.pid, &status, 0);
            }
            child.finish();
            closeFd(&child.pidfd);
            self.allocator.destroy(child);
        }
        self.children.deinit(self.allocator);
        self.* = .{};
    }

    pub fn pushModule(self: *Processes, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "spawn", .func = luaSpawn },
            .{ .name = "exec", .func = luaExec },
        });
    }

    fn spawnInternal(
        self: *Processes,
        lua: vm.State,
        argv_idx: c_int,
        opts_idx: c_int,
        exec_cb_idx: c_int,
    ) !*Child {
        if (c.lua_type(lua, argv_idx) != c.LUA_TTABLE) return error.ExpectedArgv;
        const length: usize = @intCast(c.lua_objlen(lua, argv_idx));
        if (length < 1) return error.ExpectedArgv;

        var strings = try self.allocator.alloc([:0]u8, length);
        var populated: usize = 0;
        defer {
            for (strings[0..populated]) |s| self.allocator.free(s);
            self.allocator.free(strings);
        }

        for (0..length) |i| {
            _ = c.lua_rawgeti(lua, argv_idx, @intCast(i + 1));
            defer vm.pop(lua);
            const val = vm.bytes(lua, -1) orelse return error.ExpectedArgv;
            strings[i] = try self.allocator.dupeSentinel(u8, val, 0);
            populated += 1;
        }

        const executable = try resolveExecutable(self.allocator, strings[0]);
        defer self.allocator.free(executable);

        var cwd_z: ?[:0]u8 = null;
        defer if (cwd_z) |p| self.allocator.free(p);
        if (opts_idx != 0 and c.lua_type(lua, opts_idx) == c.LUA_TTABLE) {
            if (vm.optString(lua, opts_idx, "cwd")) |dir| {
                cwd_z = try self.allocator.dupeSentinel(u8, dir, 0);
            }
        }

        var argv = try self.allocator.alloc(?[*:0]const u8, length + 1);
        defer self.allocator.free(argv);
        for (strings, 0..) |s, i| argv[i] = s.ptr;
        argv[length] = null;

        var stdin_pipe: [2]c_int = .{ -1, -1 };
        var stdout_pipe: [2]c_int = .{ -1, -1 };
        var stderr_pipe: [2]c_int = .{ -1, -1 };
        if (linux.errno(linux.pipe2(&stdin_pipe, .{ .CLOEXEC = true })) != .SUCCESS) return error.PipeFailed;
        errdefer closeFd(&stdin_pipe[0]);
        errdefer closeFd(&stdin_pipe[1]);
        if (linux.errno(linux.pipe2(&stdout_pipe, .{ .CLOEXEC = true })) != .SUCCESS) return error.PipeFailed;
        errdefer closeFd(&stdout_pipe[0]);
        errdefer closeFd(&stdout_pipe[1]);
        if (linux.errno(linux.pipe2(&stderr_pipe, .{ .CLOEXEC = true })) != .SUCCESS) return error.PipeFailed;
        errdefer closeFd(&stderr_pipe[0]);
        errdefer closeFd(&stderr_pipe[1]);

        const fork_rc = linux.fork();
        if (linux.errno(fork_rc) != .SUCCESS) return error.ForkFailed;
        const pid: std.posix.pid_t = @intCast(fork_rc);
        if (fork_rc == 0) {
            if (cwd_z) |dir| {
                if (linux.errno(linux.chdir(dir.ptr)) != .SUCCESS) linux.exit(126);
            }
            _ = linux.dup2(stdin_pipe[0], 0);
            _ = linux.dup2(stdout_pipe[1], 1);
            _ = linux.dup2(stderr_pipe[1], 2);
            closeFd(&stdin_pipe[0]);
            closeFd(&stdin_pipe[1]);
            closeFd(&stdout_pipe[0]);
            closeFd(&stdout_pipe[1]);
            closeFd(&stderr_pipe[0]);
            closeFd(&stderr_pipe[1]);
            _ = linux.execve(executable.ptr, @ptrCast(argv.ptr), @ptrCast(std.c.environ));
            linux.exit(127);
        }

        closeFd(&stdin_pipe[0]);
        closeFd(&stdout_pipe[1]);
        closeFd(&stderr_pipe[1]);
        setNonblocking(stdin_pipe[1]);
        setNonblocking(stdout_pipe[0]);
        setNonblocking(stderr_pipe[0]);

        errdefer {
            _ = linux.kill(pid, linux.SIG.KILL);
            var st: i32 = 0;
            _ = linux.waitpid(pid, &st, 0);
        }

        const pidfd_rc = linux.pidfd_open(pid, 0);
        if (linux.errno(pidfd_rc) != .SUCCESS) return error.PidfdFailed;
        var pidfd: c_int = @intCast(pidfd_rc);
        errdefer closeFd(&pidfd);

        const child = try self.allocator.create(Child);
        errdefer self.allocator.destroy(child);
        const exec_mode = exec_cb_idx != 0;
        const id = self.next_id;
        self.next_id +%= 1;
        if (self.next_id == 0) self.next_id = 1;

        child.* = .{
            .service = self,
            .id = id,
            .pid = pid,
            .pidfd = pidfd,
            .stdin_fd = stdin_pipe[1],
            .stdout_fd = stdout_pipe[0],
            .stderr_fd = stderr_pipe[0],
            .pid_handle = undefined,
            .exec_mode = exec_mode,
            .on_stdout = if (!exec_mode and opts_idx != 0) vm.readHook(lua, opts_idx, "stdout") else vm.no_ref,
            .on_stderr = if (!exec_mode and opts_idx != 0) vm.readHook(lua, opts_idx, "stderr") else vm.no_ref,
            .on_exit = if (exec_mode)
                c.lua_ref(lua, exec_cb_idx)
            else if (opts_idx != 0)
                vm.readHook(lua, opts_idx, "exit")
            else
                vm.no_ref,
        };
        errdefer {
            vm.unref(lua, &child.on_stdout);
            vm.unref(lua, &child.on_stderr);
            vm.unref(lua, &child.on_exit);
        }

        child.pid_handle = try self.loop.addFd(pidfd, linux.EPOLL.IN, child, Child.onExit);
        errdefer self.loop.removeFd(child.pid_handle);
        child.stdout_handle = try self.loop.addFd(stdout_pipe[0], linux.EPOLL.IN, child, Child.onStdout);
        errdefer if (child.stdout_handle) |h| self.loop.removeFd(h);
        child.stderr_handle = try self.loop.addFd(stderr_pipe[0], linux.EPOLL.IN, child, Child.onStderr);
        errdefer if (child.stderr_handle) |h| self.loop.removeFd(h);

        try self.children.append(self.allocator, child);
        return child;
    }
};

fn luaSpawn(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Processes, lua);
    const opts_idx: c_int = if (c.lua_type(lua, 2) == c.LUA_TTABLE) 2 else 0;
    const child = self.spawnInternal(lua, 1, opts_idx, 0) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    vm.pushHandleTable(lua, self, child.id, &.{
        .{ .name = "write", .func = luaChildWrite },
        .{ .name = "close_stdin", .func = luaChildCloseStdin },
        .{ .name = "kill", .func = luaChildKill },
    });
    return 1;
}

fn luaExec(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Processes, lua);
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) return vm.failure(lua, "expected callback");
    _ = self.spawnInternal(lua, 1, 0, 2) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaChildWrite(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Processes, lua);
    const id = vm.handleId(lua) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const child = self.findById(id) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const data = vm.bytes(lua, 2) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    c.lua_pushboolean(lua, @intFromBool(child.enqueueStdin(data)));
    return 1;
}

fn luaChildCloseStdin(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Processes, lua);
    const id = vm.handleId(lua) orelse return 0;
    const child = self.findById(id) orelse return 0;
    child.closeStdin();
    return 0;
}

fn luaChildKill(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Processes, lua);
    const id = vm.handleId(lua) orelse return 0;
    const child = self.findById(id) orelse return 0;
    const sig = vm.intArg(lua, 2, 1, 63) orelse @as(i32, @intCast(@backingInt(linux.SIG.TERM)));
    if (!child.dead and child.pidfd >= 0) {
        _ = linux.pidfd_send_signal(@intCast(child.pidfd), @fromBackingInt(@as(u6, @intCast(sig))), null, 0);
    }
    return 0;
}

fn closeFd(fd: *c_int) void {
    if (fd.* >= 0) {
        _ = linux.close(fd.*);
        fd.* = -1;
    }
}

fn setNonblocking(fd: c_int) void {
    const current = linux.fcntl(fd, linux.F.GETFL, 0);
    var flags: linux.O = @bitCast(@as(u32, @truncate(current)));
    flags.NONBLOCK = true;
    _ = linux.fcntl(fd, linux.F.SETFL, @as(usize, @as(u32, @bitCast(flags))));
}

fn envValue(name: []const u8) ?[]const u8 {
    var i: usize = 0;
    while (true) : (i += 1) {
        const entry = std.c.environ[i] orelse break;
        const text = std.mem.span(entry);
        if (std.mem.startsWith(u8, text, name) and text.len > name.len and text[name.len] == '=') {
            return text[name.len + 1 ..];
        }
    }
    return null;
}

fn resolveExecutable(allocator: std.mem.Allocator, name: []const u8) ![:0]u8 {
    if (std.mem.indexOfScalar(u8, name, '/') != null) return allocator.dupeSentinel(u8, name, 0);
    const path = envValue("PATH") orelse return allocator.dupeSentinel(u8, name, 0);
    var parts = std.mem.splitScalar(u8, path, ':');
    while (parts.next()) |part| {
        const dir = if (part.len == 0) "." else part;
        const candidate = try std.fs.path.join(allocator, &.{ dir, name });
        defer allocator.free(candidate);
        const z = try allocator.dupeSentinel(u8, candidate, 0);
        if (linux.access(z.ptr, std.posix.X_OK) == 0) return z;
        allocator.free(z);
    }
    return error.ExecutableNotFound;
}

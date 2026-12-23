const std = @import("std");
const c = @import("native");
const sd = @import("sd_bus");
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");
const linux = std.os.linux;

const State = *c.lua_State;

pub const BusKind = enum { session, system };

pub const DbusManager = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: State = undefined,
    session: Dbus = .{},
    system: Dbus = .{},

    pub fn init(self: *DbusManager, allocator: std.mem.Allocator, loop: *reactor.Loop, state: State) void {
        self.* = .{
            .allocator = allocator,
            .loop = loop,
            .state = state,
        };
    }

    pub fn deinit(self: *DbusManager) void {
        self.session.deinit();
        self.system.deinit();
    }

    pub fn pushModule(self: *DbusManager, lua: State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "session", .func = luaSession },
            .{ .name = "system", .func = luaSystem },
        });
    }
};

fn luaSession(state: ?*c.lua_State) callconv(.c) c_int {
    return openBus(state, .session);
}

fn luaSystem(state: ?*c.lua_State) callconv(.c) c_int {
    return openBus(state, .system);
}

fn openBus(state: ?*c.lua_State, kind: BusKind) c_int {
    const lua = state.?;
    const mgr = vm.owner(DbusManager, lua);
    const bus = if (kind == .system) &mgr.system else &mgr.session;
    bus.open(mgr.allocator, mgr.loop, mgr.state, kind) catch |err| {
        return failure(lua, @errorName(err));
    };
    pushApi(lua, bus);
    return 1;
}

const Call = struct {
    dbus: *Dbus,
    callback: c_int,
};

const Match = struct {
    id: u32,
    dbus: *Dbus,
    callback: c_int,
    slot: ?*sd.sd_bus_slot = null,
};

/// A session or system bus bound to the reactor. It is process-local, so the
/// shell owns it and drops the connection when the Lua VM goes away.
pub const Dbus = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: State = undefined,
    bus: ?*sd.sd_bus = null,
    fd: c_int = -1,
    handle: ?reactor.Handle = null,
    kind: BusKind = .session,
    next_match_id: u32 = 1,
    matches: std.ArrayList(*Match) = .empty,
    calls: std.ArrayList(*Call) = .empty,
    exports: std.ArrayList(*Export) = .empty,
    owned_names: std.ArrayList([:0]u8) = .empty,
    ready: bool = false,

    pub fn open(
        self: *Dbus,
        allocator: std.mem.Allocator,
        loop: *reactor.Loop,
        state: State,
        kind: BusKind,
    ) !void {
        if (self.ready) return;
        self.* = .{ .allocator = allocator, .loop = loop, .state = state, .kind = kind };

        var bus: ?*sd.sd_bus = null;
        const rc = switch (kind) {
            .session => sd.sd_bus_open_user(&bus),
            .system => sd.sd_bus_open_system(&bus),
        };
        if (rc < 0 or bus == null) return error.DbusOpenFailed;
        errdefer _ = sd.sd_bus_flush_close_unref(bus);
        self.bus = bus;

        const fd = sd.sd_bus_get_fd(bus);
        if (fd < 0) return error.DbusFdFailed;
        self.fd = fd;
        self.handle = try loop.addFd(fd, self.desiredEvents(), self, onReadable);
        self.ready = true;
        self.flush();
    }

    pub fn deinit(self: *Dbus) void {
        if (!self.ready) return;
        for (self.matches.items) |entry| {
            if (entry.slot) |slot| _ = sd.sd_bus_slot_unref(slot);
            _ = c.lua_unref(self.state, entry.callback);
            self.allocator.destroy(entry);
        }
        self.matches.deinit(self.allocator);
        if (self.handle) |handle| {
            self.loop.removeFd(handle);
            self.handle = null;
        }
        for (self.owned_names.items) |name| {
            _ = sd.sd_bus_release_name(self.bus, name);
            self.allocator.free(name);
        }
        self.owned_names.deinit(self.allocator);
        if (self.bus) |bus| _ = sd.sd_bus_flush_close_unref(bus);
        self.bus = null;
        // Closing the bus drops every queued call, so their requests are safe
        // to free only now.
        for (self.calls.items) |request| {
            _ = c.lua_unref(self.state, request.callback);
            self.allocator.destroy(request);
        }
        self.calls.deinit(self.allocator);
        for (self.exports.items) |object| object.deinit();
        self.exports.deinit(self.allocator);
        self.fd = -1;
        self.ready = false;
    }

    fn desiredEvents(self: *const Dbus) u32 {
        const bus = self.bus orelse return linux.EPOLL.IN;
        const mask = sd.sd_bus_get_events(bus);
        if (mask < 0) return linux.EPOLL.IN;
        var events: u32 = 0;
        if (mask & std.posix.POLL.IN != 0) events |= linux.EPOLL.IN;
        if (mask & std.posix.POLL.OUT != 0) events |= linux.EPOLL.OUT;
        return if (events == 0) linux.EPOLL.IN else events;
    }

    fn syncMask(self: *Dbus) void {
        const handle = self.handle orelse return;
        self.loop.modFd(handle, self.desiredEvents()) catch {};
    }

    fn flush(self: *Dbus) void {
        const bus = self.bus orelse return;
        _ = sd.sd_bus_flush(bus);
        self.syncMask();
    }

    fn drain(self: *Dbus) void {
        const bus = self.bus orelse return;
        for (0..64) |_| {
            if (sd.sd_bus_process(bus, null) <= 0) break;
        }
        self.syncMask();
    }

    pub fn call(
        self: *Dbus,
        destination: [*:0]const u8,
        path: [*:0]const u8,
        interface: [*:0]const u8,
        member: [*:0]const u8,
        lua: State,
        args_index: c_int,
        callback_index: c_int,
    ) !void {
        const bus = self.bus orelse return error.DbusClosed;
        var message: ?*sd.sd_bus_message = null;
        const rc = sd.sd_bus_message_new_method_call(
            bus,
            &message,
            destination,
            path,
            interface,
            member,
        );
        if (rc < 0 or message == null) return error.DbusMessageFailed;
        defer _ = sd.sd_bus_message_unref(message);
        try appendArgs(lua, message, args_index);

        const request = try self.allocator.create(Call);
        request.* = .{ .dbus = self, .callback = c.lua_ref(lua, callback_index) };
        self.calls.append(self.allocator, request) catch |err| {
            _ = c.lua_unref(lua, request.callback);
            self.allocator.destroy(request);
            return err;
        };
        const call_rc = sd.sd_bus_call_async(bus, null, message, onReply, request, 0);
        if (call_rc < 0) {
            self.calls.items.len -= 1;
            _ = c.lua_unref(lua, request.callback);
            self.allocator.destroy(request);
            return error.DbusCallFailed;
        }
        // shortcut: no per-call watchdog; sd-bus relies on the daemon's default
        // timeout. Add sd_bus_get_timeout tracking if wedged calls show up.
        self.flush();
    }

    pub fn callTyped(
        self: *Dbus,
        destination: [*:0]const u8,
        path: [*:0]const u8,
        interface: [*:0]const u8,
        member: [*:0]const u8,
        signature: []const u8,
        lua: State,
        args_index: c_int,
        callback_index: c_int,
    ) !void {
        const bus = self.bus orelse return error.DbusClosed;
        var message: ?*sd.sd_bus_message = null;
        const rc = sd.sd_bus_message_new_method_call(
            bus,
            &message,
            destination,
            path,
            interface,
            member,
        );
        if (rc < 0 or message == null) return error.DbusMessageFailed;
        defer _ = sd.sd_bus_message_unref(message);
        if (signature.len > 0) {
            try appendOutputs(self, lua, message, signature, args_index);
        }

        const request = try self.allocator.create(Call);
        request.* = .{ .dbus = self, .callback = c.lua_ref(lua, callback_index) };
        self.calls.append(self.allocator, request) catch |err| {
            _ = c.lua_unref(lua, request.callback);
            self.allocator.destroy(request);
            return err;
        };
        const call_rc = sd.sd_bus_call_async(bus, null, message, onReply, request, 0);
        if (call_rc < 0) {
            self.calls.items.len -= 1;
            _ = c.lua_unref(lua, request.callback);
            self.allocator.destroy(request);
            return error.DbusCallFailed;
        }
        self.flush();
    }

    pub fn emitSignal(
        self: *Dbus,
        path: [*:0]const u8,
        interface: [*:0]const u8,
        member: [*:0]const u8,
        signature: []const u8,
        lua: State,
        args_index: c_int,
    ) !void {
        const bus = self.bus orelse return error.DbusClosed;
        var message: ?*sd.sd_bus_message = null;
        const rc = sd.sd_bus_message_new_signal(bus, &message, path, interface, member);
        if (rc < 0 or message == null) return error.DbusMessageFailed;
        defer _ = sd.sd_bus_message_unref(message);
        if (signature.len > 0) {
            try appendOutputs(self, lua, message, signature, args_index);
        }
        if (sd.sd_bus_send(bus, message, null) < 0) return error.DbusSendFailed;
        self.flush();
    }

    pub fn match(
        self: *Dbus,
        sender: ?[*:0]const u8,
        path: ?[*:0]const u8,
        interface: ?[*:0]const u8,
        member: ?[*:0]const u8,
        lua: State,
        callback_index: c_int,
    ) !u32 {
        const bus = self.bus orelse return error.DbusClosed;
        const id = self.next_match_id;
        self.next_match_id +%= 1;
        if (self.next_match_id == 0) self.next_match_id = 1;

        const entry = try self.allocator.create(Match);
        errdefer self.allocator.destroy(entry);
        entry.* = .{ .id = id, .dbus = self, .callback = c.lua_ref(lua, callback_index) };

        var slot: ?*sd.sd_bus_slot = null;
        const rc = sd.sd_bus_match_signal(
            bus,
            &slot,
            sender,
            path,
            interface,
            member,
            onSignal,
            entry,
        );
        if (rc < 0 or slot == null) {
            _ = c.lua_unref(lua, entry.callback);
            return error.DbusMatchFailed;
        }
        entry.slot = slot;
        self.matches.append(self.allocator, entry) catch |err| {
            _ = sd.sd_bus_slot_unref(slot);
            _ = c.lua_unref(lua, entry.callback);
            return err;
        };
        self.flush();
        return id;
    }

    pub fn unmatch(self: *Dbus, id: u32) void {
        for (self.matches.items, 0..) |entry, idx| {
            if (entry.id != id) continue;
            if (entry.slot) |slot| _ = sd.sd_bus_slot_unref(slot);
            _ = c.lua_unref(self.state, entry.callback);
            _ = self.matches.orderedRemove(idx);
            self.allocator.destroy(entry);
            self.flush();
            return;
        }
    }

    fn onReadable(context: ?*anyopaque, _: c_int, events: u32) void {
        const self: *Dbus = @ptrCast(@alignCast(context.?));
        self.drain();
        if (events & (linux.EPOLL.HUP | linux.EPOLL.ERR) != 0) {
            if (self.handle) |handle| {
                self.loop.removeFd(handle);
                self.handle = null;
            }
        }
    }
};

fn onReply(
    message: ?*sd.sd_bus_message,
    userdata: ?*anyopaque,
    _: [*c]sd.sd_bus_error,
) callconv(.c) c_int {
    const request: *Call = @ptrCast(@alignCast(userdata orelse return 0));
    const dbus = request.dbus;
    const lua = dbus.state;
    defer {
        for (dbus.calls.items, 0..) |pending, index| {
            if (pending != request) continue;
            _ = dbus.calls.orderedRemove(index);
            break;
        }
        _ = c.lua_unref(lua, request.callback);
        dbus.allocator.destroy(request);
    }

    if (message) |reply| {
        if (sd.sd_bus_message_is_method_error(reply, null) > 0) {
            c.lua_pushboolean(lua, 0);
            pushError(lua, reply);
        } else {
            c.lua_pushboolean(lua, 1);
            pushResults(lua, reply) catch {
                c.lua_settop(lua, -2);
                c.lua_pushboolean(lua, 0);
                pushString(lua, "cannot decode reply");
            };
        }
    } else {
        c.lua_pushboolean(lua, 0);
        pushString(lua, "no reply");
    }
    invokeRef(lua, request.callback, 2);
    return 0;
}

fn onSignal(
    message: ?*sd.sd_bus_message,
    userdata: ?*anyopaque,
    _: [*c]sd.sd_bus_error,
) callconv(.c) c_int {
    const entry: *Match = @ptrCast(@alignCast(userdata orelse return 0));
    const lua = entry.dbus.state;
    pushResults(lua, message) catch {
        c.lua_settop(lua, -2);
        return 0;
    };
    invokeRef(lua, entry.callback, 1);
    return 0;
}

/// The function sits in the registry, so it is pushed after the arguments and
/// then moved below them, where lua_pcall expects it.
fn invokeRef(lua: State, reference: c_int, arguments: c_int) void {
    _ = c.lua_rawgeti(lua, c.LUA_REGISTRYINDEX, reference);
    c.lua_insert(lua, -(arguments + 1));
    invoke(lua, arguments);
}

fn invoke(lua: State, arguments: c_int) void {
    if (c.lua_pcall(lua, arguments, 0, 0) == c.LUA_OK) return;
    const message = c.lua_tolstring(lua, -1, null);
    std.log.err("dbus callback: {s}", .{
        if (message == null) "non-string error" else std.mem.span(message),
    });
    c.lua_settop(lua, -2);
}

/// Turns a reply into a table of return values. A dict (`a{sv}`) becomes a
/// Lua map, arrays and structs become arrays, variants are unwrapped.
fn pushResults(lua: State, message: ?*sd.sd_bus_message) !void {
    c.lua_createtable(lua, 0, 4);
    errdefer c.lua_settop(lua, -2);
    var index: c_int = 1;
    while (true) {
        const ended = sd.sd_bus_message_at_end(message, 1);
        if (ended < 0) return error.DbusReadFailed;
        if (ended > 0) break;
        try pushValue(lua, message);
        c.lua_rawseti(lua, -2, index);
        index += 1;
    }
}

fn pushValue(lua: State, message: ?*sd.sd_bus_message) anyerror!void {
    var kind: u8 = 0;
    var contents: [*c]const u8 = null;
    if (sd.sd_bus_message_peek_type(message, &kind, &contents) < 0) {
        return error.DbusReadFailed;
    }

    switch (kind) {
        'v' => {
            _ = sd.sd_bus_message_enter_container(message, 'v', null);
            try pushValue(lua, message);
            _ = sd.sd_bus_message_exit_container(message);
        },
        'a' => {
            if (contents != null and contents[0] == 'y' and contents[1] == 0) {
                var raw_ptr: ?*const anyopaque = null;
                var raw_len: usize = 0;
                if (sd.sd_bus_message_read_array(message, 'y', &raw_ptr, &raw_len) < 0) {
                    return error.DbusReadFailed;
                }
                if (raw_len == 0 or raw_ptr == null) {
                    c.lua_pushlstring(lua, "", 0);
                } else {
                    c.lua_pushlstring(lua, @ptrCast(raw_ptr.?), raw_len);
                }
            } else {
                if (sd.sd_bus_message_enter_container(message, 'a', contents) < 0) {
                    return error.DbusReadFailed;
                }
                defer _ = sd.sd_bus_message_exit_container(message);
                try pushArray(lua, message, contents);
            }
        },
        '(', 'r' => {
            if (sd.sd_bus_message_enter_container(message, 'r', contents) < 0) {
                return error.DbusReadFailed;
            }
            defer _ = sd.sd_bus_message_exit_container(message);
            try pushSequence(lua, message);
        },
        else => try pushBasic(lua, message, kind),
    }
}

fn pushArray(lua: State, message: ?*sd.sd_bus_message, contents: [*c]const u8) anyerror!void {
    c.lua_createtable(lua, 0, 8);
    const dict = contents != null and contents[0] == '{';
    var index: c_int = 1;
    while (true) {
        const ended = sd.sd_bus_message_at_end(message, 0);
        if (ended < 0) return error.DbusReadFailed;
        if (ended > 0) break;
        if (dict) {
            // The array contents are "{sv}", but a dict entry container only
            // takes the inner signature "sv".
            var entry_kind: u8 = 0;
            var entry_contents: [*c]const u8 = null;
            if (sd.sd_bus_message_peek_type(message, &entry_kind, &entry_contents) < 0) {
                return error.DbusReadFailed;
            }
            if (sd.sd_bus_message_enter_container(message, 'e', entry_contents) < 0) {
                return error.DbusReadFailed;
            }
            defer _ = sd.sd_bus_message_exit_container(message);
            try pushValue(lua, message);
            try pushValue(lua, message);
            c.lua_rawset(lua, -3);
        } else {
            try pushValue(lua, message);
            c.lua_rawseti(lua, -2, index);
            index += 1;
        }
    }
}

fn pushSequence(lua: State, message: ?*sd.sd_bus_message) anyerror!void {
    c.lua_createtable(lua, 0, 4);
    var index: c_int = 1;
    while (true) {
        const ended = sd.sd_bus_message_at_end(message, 0);
        if (ended < 0) return error.DbusReadFailed;
        if (ended > 0) break;
        try pushValue(lua, message);
        c.lua_rawseti(lua, -2, index);
        index += 1;
    }
}

fn pushBasic(lua: State, message: ?*sd.sd_bus_message, kind: u8) !void {
    switch (kind) {
        's', 'o', 'g' => {
            var value: [*c]const u8 = null;
            if (sd.sd_bus_message_read_basic(message, kind, @ptrCast(&value)) < 0) {
                return error.DbusReadFailed;
            }
            if (value == null) return pushString(lua, "");
            const text = std.mem.span(value);
            c.lua_pushlstring(lua, text.ptr, text.len);
        },
        'b' => {
            var value: c_int = 0;
            if (sd.sd_bus_message_read_basic(message, kind, &value) < 0) {
                return error.DbusReadFailed;
            }
            c.lua_pushboolean(lua, @intFromBool(value != 0));
        },
        'y' => try pushInt(lua, message, kind, u8),
        'n' => try pushInt(lua, message, kind, i16),
        'q' => try pushInt(lua, message, kind, u16),
        'i' => try pushInt(lua, message, kind, i32),
        'u' => try pushInt(lua, message, kind, u32),
        'x' => try pushInt(lua, message, kind, i64),
        't' => try pushInt(lua, message, kind, u64),
        'h' => try pushInt(lua, message, kind, u32),
        'd' => {
            var value: f64 = 0;
            if (sd.sd_bus_message_read_basic(message, kind, &value) < 0) {
                return error.DbusReadFailed;
            }
            c.lua_pushnumber(lua, value);
        },
        else => {
            _ = sd.sd_bus_message_skip(message, null);
            c.lua_pushnil(lua);
        },
    }
}

fn pushInt(lua: State, message: ?*sd.sd_bus_message, kind: u8, comptime T: type) !void {
    var value: T = 0;
    if (sd.sd_bus_message_read_basic(message, kind, &value) < 0) {
        return error.DbusReadFailed;
    }
    // shortcut: D-Bus 64-bit integers above 2^53 lose precision in Lua numbers.
    c.lua_pushnumber(lua, @floatFromInt(value));
}

fn pushError(lua: State, message: ?*sd.sd_bus_message) void {
    var buffer: [512]u8 = undefined;
    var text: []const u8 = "D-Bus call failed";
    const err = sd.sd_bus_message_get_error(message);
    if (err != null and err.*.name != null) {
        const name = std.mem.span(err.*.name);
        const detail = if (err.*.message != null) std.mem.span(err.*.message) else "";
        text = std.fmt.bufPrint(&buffer, "{s}: {s}", .{ name, detail }) catch name;
    }
    pushString(lua, text);
}

fn pushString(lua: State, text: []const u8) void {
    c.lua_pushlstring(lua, text.ptr, text.len);
}

fn appendArgs(lua: State, message: ?*sd.sd_bus_message, index: c_int) !void {
    if (c.lua_type(lua, index) == c.LUA_TNIL) return;
    if (c.lua_type(lua, index) != c.LUA_TTABLE) return error.UnsupportedArgument;
    const count = c.lua_objlen(lua, index);
    var position: usize = 1;
    while (position <= count) : (position += 1) {
        _ = c.lua_rawgeti(lua, index, @intCast(position));
        defer c.lua_settop(lua, -2);
        try appendValue(lua, message, -1);
    }
}

fn appendValue(lua: State, message: ?*sd.sd_bus_message, index: c_int) !void {
    switch (c.lua_type(lua, index)) {
        c.LUA_TSTRING => {
            var length: usize = 0;
            const text = c.lua_tolstring(lua, index, &length);
            if (sd.sd_bus_message_append_basic(message, 's', @ptrCast(text)) < 0) {
                return error.DbusWriteFailed;
            }
        },
        c.LUA_TBOOLEAN => {
            var value: c_int = @intFromBool(c.lua_toboolean(lua, index) != 0);
            if (sd.sd_bus_message_append_basic(message, 'b', &value) < 0) {
                return error.DbusWriteFailed;
            }
        },
        c.LUA_TNUMBER => {
            const value = c.lua_tonumberx(lua, index, null);
            if (std.math.isFinite(value) and value == @trunc(value) and
                value >= @as(f64, @floatFromInt(std.math.minInt(i32))) and
                value <= @as(f64, @floatFromInt(std.math.maxInt(i32))))
            {
                var number: i32 = @intFromFloat(value);
                if (sd.sd_bus_message_append_basic(message, 'i', &number) < 0) {
                    return error.DbusWriteFailed;
                }
            } else {
                var number = value;
                if (sd.sd_bus_message_append_basic(message, 'd', &number) < 0) {
                    return error.DbusWriteFailed;
                }
            }
        },
        else => return error.UnsupportedArgument,
    }
}

/// Methods are called as `bus:call(...)` and `bus:on(...)`, so the table is at
/// index 1 and the D-Bus object is the closure upvalue.
pub fn pushApi(lua: State, dbus: *Dbus) void {
    c.lua_createtable(lua, 0, 8);
    inline for (.{
        .{ "call", luaCall },
        .{ "call_typed", luaCallTyped },
        .{ "on", luaOn },
        .{ "own", luaOwn },
        .{ "export", luaAddObject },
        .{ "add_object", luaAddObject },
        .{ "emit", luaEmit },
        .{ "emit_properties_changed", luaEmitPropertiesChanged },
    }) |entry| {
        c.lua_pushlightuserdata(lua, dbus);
        c.lua_pushcclosurek(lua, entry[1], entry[0], 1, null);
        c.lua_setfield(lua, -2, entry[0]);
    }
}

fn luaCall(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const destination = stringArg(lua, 2) orelse return failure(lua, "expected a destination");
    const path = stringArg(lua, 3) orelse return failure(lua, "expected an object path");
    const interface = stringArg(lua, 4) orelse return failure(lua, "expected an interface");
    const member = stringArg(lua, 5) orelse return failure(lua, "expected a member");
    if (c.lua_type(lua, 7) != c.LUA_TFUNCTION) return failure(lua, "expected a callback");
    dbus.call(destination, path, interface, member, lua, 6, 7) catch |err| {
        return failure(lua, @errorName(err));
    };
    return 0;
}

fn luaCallTyped(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const destination = stringArg(lua, 2) orelse return failure(lua, "expected a destination");
    const path = stringArg(lua, 3) orelse return failure(lua, "expected an object path");
    const interface = stringArg(lua, 4) orelse return failure(lua, "expected an interface");
    const member = stringArg(lua, 5) orelse return failure(lua, "expected a member");
    const sig = luaBytes(lua, 6) orelse return failure(lua, "expected a signature");
    if (c.lua_type(lua, 8) != c.LUA_TFUNCTION) return failure(lua, "expected a callback");
    dbus.callTyped(destination, path, interface, member, sig, lua, 7, 8) catch |err| {
        return failure(lua, @errorName(err));
    };
    return 0;
}

fn luaEmit(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const path = stringArg(lua, 2) orelse return failure(lua, "expected an object path");
    const interface = stringArg(lua, 3) orelse return failure(lua, "expected an interface");
    const member = stringArg(lua, 4) orelse return failure(lua, "expected a member");
    const sig = luaBytes(lua, 5) orelse "";
    dbus.emitSignal(path, interface, member, sig, lua, 6) catch |err| {
        return failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaEmitPropertiesChanged(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const bus = dbus.bus orelse return failure(lua, "DbusClosed");
    const path = stringArg(lua, 2) orelse return failure(lua, "expected an object path");
    const interface = stringArg(lua, 3) orelse return failure(lua, "expected an interface");
    if (c.lua_type(lua, 4) != c.LUA_TTABLE) return failure(lua, "expected a property name list");

    const count = c.lua_objlen(lua, 4);
    var names: std.ArrayList(?[*:0]u8) = .empty;
    defer {
        for (names.items) |maybe| {
            if (maybe) |ptr| dbus.allocator.free(std.mem.span(ptr));
        }
        names.deinit(dbus.allocator);
    }

    var position: usize = 1;
    while (position <= count) : (position += 1) {
        _ = c.lua_rawgeti(lua, 4, @intCast(position));
        defer c.lua_settop(lua, -2);
        const raw = luaBytes(lua, -1) orelse return failure(lua, "expected string property names");
        const duped = copyString(dbus, raw) catch return failure(lua, "OutOfMemory");
        names.append(dbus.allocator, duped.ptr) catch {
            dbus.allocator.free(duped);
            return failure(lua, "OutOfMemory");
        };
    }
    names.append(dbus.allocator, null) catch return failure(lua, "OutOfMemory");

    const rc = sd.sd_bus_emit_properties_changed_strv(
        bus,
        path,
        interface,
        @ptrCast(names.items.ptr),
    );
    if (rc < 0) return failure(lua, "DbusEmitFailed");
    dbus.flush();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaOn(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    if (c.lua_type(lua, 6) != c.LUA_TFUNCTION) return failure(lua, "expected a callback");
    const id = dbus.match(
        stringArg(lua, 2),
        stringArg(lua, 3),
        stringArg(lua, 4),
        stringArg(lua, 5),
        lua,
        6,
    ) catch |err| {
        return failure(lua, @errorName(err));
    };
    c.lua_pushlightuserdata(lua, dbus);
    c.lua_pushinteger(lua, @intCast(id));
    c.lua_pushcclosurek(lua, luaUnmatch, "unmatch", 2, null);
    return 1;
}

fn luaUnmatch(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const ptr = c.lua_touserdata(lua, c.lua_upvalueindex(1)) orelse return 0;
    const dbus: *Dbus = @ptrCast(@alignCast(ptr));
    const raw_id = c.lua_tointegerx(lua, c.lua_upvalueindex(2), null);
    if (raw_id <= 0) return 0;
    dbus.unmatch(@intCast(raw_id));
    return 0;
}

fn upvalue(lua: State) *Dbus {
    const pointer = c.lua_touserdata(lua, c.lua_upvalueindex(1)).?;
    return @ptrCast(@alignCast(pointer));
}

fn stringArg(lua: State, index: c_int) ?[*:0]const u8 {
    if (c.lua_type(lua, index) != c.LUA_TSTRING) return null;
    var length: usize = 0;
    const text = c.lua_tolstring(lua, index, &length);
    return @ptrCast(text);
}

fn failure(lua: State, message: []const u8) c_int {
    c.lua_pushnil(lua);
    c.lua_pushlstring(lua, message.ptr, message.len);
    return 2;
}

// sd-bus vtables are unions of C structs; translate-c cannot expand the
// initializer macros, so the ABI layout is declared here.
extern const sd_bus_object_vtable_format: c_uint;

const Vtable = extern struct {
    type_flags: u64,
    x: extern union {
        start: extern struct {
            element_size: usize,
            features: u64,
            vtable_format_reference: ?*const c_uint,
        },
        end: extern struct { reserved: usize },
        method: extern struct {
            member: ?[*:0]const u8,
            signature: ?[*:0]const u8,
            result: ?[*:0]const u8,
            handler: sd.sd_bus_message_handler_t,
            offset: usize,
            names: ?[*:0]const u8,
        },
        signal: extern struct {
            member: ?[*:0]const u8,
            signature: ?[*:0]const u8,
            names: ?[*:0]const u8,
        },
        property: extern struct {
            member: ?[*:0]const u8,
            signature: ?[*:0]const u8,
            get: ?*const anyopaque,
            set: ?*const anyopaque,
            offset: usize,
        },
    },
};

const Method = struct {
    name: []const u8,
    input: []const u8,
    output: []const u8,
    callback: c_int,
};

const Property = struct {
    name: []const u8,
    signature: []const u8,
    get_callback: c_int,
    set_callback: c_int = vm.no_ref,
};

const Export = struct {
    dbus: *Dbus,
    slot: ?*sd.sd_bus_slot = null,
    vtable: []Vtable = &.{},
    methods: []Method = &.{},
    properties: []Property = &.{},
    owned: std.ArrayList([:0]u8) = .empty,

    fn deinit(object: *Export) void {
        if (object.slot) |slot| _ = sd.sd_bus_slot_unref(slot);
        for (object.methods) |method| {
            _ = c.lua_unref(object.dbus.state, method.callback);
        }
        for (object.properties) |prop| {
            _ = c.lua_unref(object.dbus.state, prop.get_callback);
            if (prop.set_callback != vm.no_ref) {
                _ = c.lua_unref(object.dbus.state, prop.set_callback);
            }
        }
        object.dbus.allocator.free(object.methods);
        object.dbus.allocator.free(object.properties);
        object.dbus.allocator.free(object.vtable);
        for (object.owned.items) |text| object.dbus.allocator.free(text);
        object.owned.deinit(object.dbus.allocator);
        object.dbus.allocator.destroy(object);
    }
};

fn luaOwn(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const name = stringArg(lua, 2) orelse return failure(lua, "expected a bus name");
    const bus = dbus.bus orelse return failure(lua, "DbusClosed");
    const rc = sd.sd_bus_request_name(bus, name, 0);
    if (rc < 0) return failure(lua, "cannot own the bus name");
    const stored = dbus.allocator.dupeSentinel(u8, std.mem.span(name), 0) catch
        return failure(lua, "OutOfMemory");
    dbus.owned_names.append(dbus.allocator, stored) catch {
        dbus.allocator.free(stored);
        return failure(lua, "OutOfMemory");
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaAddObject(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const dbus = upvalue(lua);
    const path = stringArg(lua, 2) orelse return failure(lua, "expected an object path");
    const interface = stringArg(lua, 3) orelse return failure(lua, "expected an interface");
    if (c.lua_type(lua, 4) != c.LUA_TTABLE) return failure(lua, "expected a method table");
    const props_index: ?c_int = if (c.lua_type(lua, 5) == c.LUA_TTABLE) 5 else null;
    const object = addObject(dbus, lua, path, interface, 4, props_index) catch |err| {
        return failure(lua, @errorName(err));
    };
    dbus.exports.append(dbus.allocator, object) catch {
        object.deinit();
        return failure(lua, "OutOfMemory");
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn addObject(
    dbus: *Dbus,
    lua: State,
    path: [*:0]const u8,
    interface: [*:0]const u8,
    methods_index: c_int,
    props_index: ?c_int,
) !*Export {
    const bus = dbus.bus orelse return error.DbusClosed;
    const object = try dbus.allocator.create(Export);
    object.* = .{ .dbus = dbus };
    errdefer object.deinit();

    var methods: std.ArrayList(Method) = .empty;
    errdefer methods.deinit(dbus.allocator);
    _ = c.lua_pushvalue(lua, methods_index);
    var table_index: c_int = c.lua_gettop(lua);
    var depth: usize = 0;
    while (depth < 8) : (depth += 1) {
        c.lua_pushnil(lua);
        while (c.lua_next(lua, table_index) != 0) {
            var length: usize = 0;
            const name = c.lua_tolstring(lua, -2, &length);
            if (name == null or c.lua_type(lua, -1) != c.LUA_TTABLE) {
                return error.ExpectedMethod;
            }
            var duplicate = false;
            for (methods.items) |existing| {
                if (std.mem.eql(u8, existing.name, name[0..length])) {
                    duplicate = true;
                    break;
                }
            }
            if (duplicate) {
                c.lua_settop(lua, -2);
                continue;
            }

            const member = try copyString(dbus, name[0..length]);
            try object.owned.append(dbus.allocator, member);
            _ = c.lua_getfield(lua, -1, "input");
            const input = luaBytes(lua, -1) orelse "";
            const signature = try copyString(dbus, input);
            try object.owned.append(dbus.allocator, signature);
            c.lua_settop(lua, -2);

            _ = c.lua_getfield(lua, -1, "output");
            const output = luaBytes(lua, -1) orelse "";
            const result = try copyString(dbus, output);
            try object.owned.append(dbus.allocator, result);
            c.lua_settop(lua, -2);

            _ = c.lua_getfield(lua, -1, "call");
            if (c.lua_type(lua, -1) != c.LUA_TFUNCTION) return error.ExpectedCallback;
            const callback = c.lua_ref(lua, -1);
            c.lua_settop(lua, -2);
            try methods.append(dbus.allocator, .{
                .name = member[0..length],
                .input = signature,
                .output = result,
                .callback = callback,
            });
            c.lua_settop(lua, -2);
        }
        if (c.lua_getmetatable(lua, table_index) == 0) break;
        _ = c.lua_getfield(lua, -1, "__index");
        if (c.lua_type(lua, -1) != c.LUA_TTABLE) {
            c.lua_settop(lua, -2);
            break;
        }
        c.lua_remove(lua, -2);
        table_index = c.lua_gettop(lua);
    }
    c.lua_settop(lua, -2);
    object.methods = try methods.toOwnedSlice(dbus.allocator);

    var properties: std.ArrayList(Property) = .empty;
    errdefer properties.deinit(dbus.allocator);
    if (props_index) |pidx| {
        c.lua_pushnil(lua);
        while (c.lua_next(lua, pidx) != 0) {
            var length: usize = 0;
            const name = c.lua_tolstring(lua, -2, &length);
            if (name == null or c.lua_type(lua, -1) != c.LUA_TTABLE) {
                return error.ExpectedProperty;
            }
            const member = try copyString(dbus, name[0..length]);
            try object.owned.append(dbus.allocator, member);

            _ = c.lua_getfield(lua, -1, "signature");
            const raw_sig = luaBytes(lua, -1) orelse return error.ExpectedSignature;
            const sig = try copyString(dbus, raw_sig);
            try object.owned.append(dbus.allocator, sig);
            c.lua_settop(lua, -2);

            _ = c.lua_getfield(lua, -1, "get");
            if (c.lua_type(lua, -1) != c.LUA_TFUNCTION) return error.ExpectedCallback;
            const get_cb = c.lua_ref(lua, -1);
            c.lua_settop(lua, -2);

            _ = c.lua_getfield(lua, -1, "set");
            const set_cb: c_int = if (c.lua_type(lua, -1) == c.LUA_TFUNCTION)
                c.lua_ref(lua, -1)
            else
                vm.no_ref;
            c.lua_settop(lua, -2);

            try properties.append(dbus.allocator, .{
                .name = member[0..length],
                .signature = sig,
                .get_callback = get_cb,
                .set_callback = set_cb,
            });
            c.lua_settop(lua, -2);
        }
    }
    object.properties = try properties.toOwnedSlice(dbus.allocator);

    const count = object.methods.len + object.properties.len + 2;
    const vtable = try dbus.allocator.alloc(Vtable, count);
    @memset(std.mem.sliceAsBytes(vtable), 0);
    vtable[0] = .{
        .type_flags = '<',
        .x = .{ .start = .{
            .element_size = @sizeOf(Vtable),
            .features = 0,
            .vtable_format_reference = &sd_bus_object_vtable_format,
        } },
    };
    var slot_idx: usize = 1;
    for (object.methods) |method| {
        vtable[slot_idx] = .{
            .type_flags = 'M',
            .x = .{ .method = .{
                .member = @ptrCast(method.name.ptr),
                .signature = @ptrCast(method.input.ptr),
                .result = @ptrCast(method.output.ptr),
                .handler = onExportedMethod,
                .offset = 0,
                .names = null,
            } },
        };
        slot_idx += 1;
    }
    for (object.properties) |prop| {
        const writable = prop.set_callback != vm.no_ref;
        vtable[slot_idx] = .{
            .type_flags = if (writable) 'W' else 'P',
            .x = .{ .property = .{
                .member = @ptrCast(prop.name.ptr),
                .signature = @ptrCast(prop.signature.ptr),
                .get = @ptrCast(&onExportedPropertyGet),
                .set = if (writable) @ptrCast(&onExportedPropertySet) else null,
                .offset = 0,
            } },
        };
        slot_idx += 1;
    }
    vtable[count - 1] = .{ .type_flags = '>', .x = .{ .end = .{ .reserved = 0 } } };
    object.vtable = vtable;

    var slot: ?*sd.sd_bus_slot = null;
    const rc = sd.sd_bus_add_object_vtable(
        bus,
        &slot,
        path,
        interface,
        @ptrCast(vtable.ptr),
        object,
    );
    if (rc < 0 or slot == null) return error.VtableFailed;
    object.slot = slot;
    dbus.flush();
    return object;
}

fn onExportedPropertyGet(
    _: ?*sd.sd_bus,
    _: [*c]const u8,
    _: [*c]const u8,
    property_name: [*c]const u8,
    reply: ?*sd.sd_bus_message,
    userdata: ?*anyopaque,
    ret_error: [*c]sd.sd_bus_error,
) callconv(.c) c_int {
    const object: *Export = @ptrCast(@alignCast(userdata orelse return -1));
    const lua = object.dbus.state;
    const target_name = std.mem.span(property_name);
    var found: ?Property = null;
    for (object.properties) |entry| {
        if (std.mem.eql(u8, entry.name, target_name)) {
            found = entry;
            break;
        }
    }
    const prop = found orelse {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.UnknownProperty", "unknown property");
        return -1;
    };

    _ = c.lua_rawgeti(lua, c.LUA_REGISTRYINDEX, prop.get_callback);
    if (c.lua_pcall(lua, 0, 1, 0) != c.LUA_OK) {
        const text = c.lua_tolstring(lua, -1, null);
        std.log.err("dbus property get {s}: {s}", .{
            target_name,
            if (text == null) "non-string error" else std.mem.span(text),
        });
        c.lua_settop(lua, -2);
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "property getter failed");
        return -1;
    }
    defer c.lua_settop(lua, -2);
    var cursor: usize = 0;
    appendType(object.dbus, lua, reply, prop.signature, &cursor, -1) catch {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "cannot encode property");
        return -1;
    };
    return 1;
}

fn onExportedPropertySet(
    _: ?*sd.sd_bus,
    _: [*c]const u8,
    _: [*c]const u8,
    property_name: [*c]const u8,
    value: ?*sd.sd_bus_message,
    userdata: ?*anyopaque,
    ret_error: [*c]sd.sd_bus_error,
) callconv(.c) c_int {
    const object: *Export = @ptrCast(@alignCast(userdata orelse return -1));
    const lua = object.dbus.state;
    const target_name = std.mem.span(property_name);
    var found: ?Property = null;
    for (object.properties) |entry| {
        if (std.mem.eql(u8, entry.name, target_name)) {
            found = entry;
            break;
        }
    }
    const prop = found orelse {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.UnknownProperty", "unknown property");
        return -1;
    };
    if (prop.set_callback == vm.no_ref) {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.PropertyReadOnly", "read-only property");
        return -1;
    }

    pushValue(lua, value) catch {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "cannot decode property");
        return -1;
    };
    _ = c.lua_rawgeti(lua, c.LUA_REGISTRYINDEX, prop.set_callback);
    c.lua_insert(lua, -2);
    if (c.lua_pcall(lua, 1, 0, 0) != c.LUA_OK) {
        const text = c.lua_tolstring(lua, -1, null);
        std.log.err("dbus property set {s}: {s}", .{
            target_name,
            if (text == null) "non-string error" else std.mem.span(text),
        });
        c.lua_settop(lua, -2);
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "property setter failed");
        return -1;
    }
    return 1;
}

fn copyString(self: *Dbus, text: []const u8) ![:0]u8 {
    return self.allocator.dupeSentinel(u8, text, 0);
}

fn onExportedMethod(
    message: ?*sd.sd_bus_message,
    userdata: ?*anyopaque,
    ret_error: [*c]sd.sd_bus_error,
) callconv(.c) c_int {
    const object: *Export = @ptrCast(@alignCast(userdata orelse return 0));
    const lua = object.dbus.state;
    const member = std.mem.span(sd.sd_bus_message_get_member(message));
    var method: ?Method = null;
    for (object.methods) |entry| {
        if (std.mem.eql(u8, entry.name, member)) {
            method = entry;
            break;
        }
    }
    const chosen = method orelse {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.UnknownMethod", "unknown method");
        return -1;
    };

    pushResults(lua, message) catch {
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "cannot decode arguments");
        return -1;
    };
    _ = c.lua_rawgeti(lua, c.LUA_REGISTRYINDEX, chosen.callback);
    c.lua_insert(lua, -2);
    if (sd.sd_bus_message_get_sender(message)) |sender_ptr| {
        const sender = std.mem.span(sender_ptr);
        c.lua_pushlstring(lua, sender.ptr, sender.len);
    } else {
        c.lua_pushnil(lua);
    }
    if (c.lua_pcall(lua, 2, 1, 0) != c.LUA_OK) {
        const text = c.lua_tolstring(lua, -1, null);
        std.log.err("dbus method {s}: {s}", .{
            member,
            if (text == null) "non-string error" else std.mem.span(text),
        });
        c.lua_settop(lua, -2);
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "callback failed");
        return -1;
    }

    const output = chosen.output;
    var reply: ?*sd.sd_bus_message = null;
    if (sd.sd_bus_message_new_method_return(message, &reply) < 0) {
        c.lua_settop(lua, -2);
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "cannot build reply");
        return -1;
    }
    defer _ = sd.sd_bus_message_unref(reply);
    const written = appendOutputs(object.dbus, lua, reply, output, -1) catch {
        c.lua_settop(lua, -2);
        _ = sd.sd_bus_error_set_const(ret_error, "org.freedesktop.DBus.Error.Failed", "cannot encode reply");
        return -1;
    };
    c.lua_settop(lua, -2);
    _ = written;
    if (sd.sd_bus_message_send(reply) < 0) {
        return -1;
    }
    return 1;
}

fn appendOutputs(
    dbus: *Dbus,
    lua: State,
    message: ?*sd.sd_bus_message,
    signature: []const u8,
    values_index: c_int,
) !void {
    var cursor: usize = 0;
    var position: usize = 1;
    while (cursor < signature.len) : (position += 1) {
        _ = c.lua_rawgeti(lua, values_index, @intCast(position));
        const value_index = c.lua_gettop(lua);
        defer c.lua_settop(lua, value_index - 1);
        try appendType(dbus, lua, message, signature, &cursor, value_index);
    }
}

fn appendType(
    dbus: *Dbus,
    lua: State,
    message: ?*sd.sd_bus_message,
    signature: []const u8,
    cursor: *usize,
    index: c_int,
) anyerror!void {
    if (cursor.* >= signature.len) return error.ShortSignature;
    const kind = signature[cursor.*];
    switch (kind) {
        'a' => {
            cursor.* += 1;
            const start = cursor.*;
            const end = typeEnd(signature, start);
            const inner = signature[start..end];
            cursor.* = end;
            const contents = try signatureZ(dbus, inner);
            defer dbus.allocator.free(contents);
            if (sd.sd_bus_message_open_container(message, 'a', contents) < 0) {
                return error.DbusWriteFailed;
            }
            defer _ = sd.sd_bus_message_close_container(message);
            if (c.lua_type(lua, index) != c.LUA_TTABLE) return error.UnsupportedArgument;
            if (inner[0] == '{') {
                const entry_sig = inner[1 .. inner.len - 1];
                const entry_contents = try signatureZ(dbus, entry_sig);
                defer dbus.allocator.free(entry_contents);
                c.lua_pushnil(lua);
                while (c.lua_next(lua, index) != 0) {
                    const key_index = c.lua_gettop(lua) - 1;
                    const value_index = c.lua_gettop(lua);
                    if (sd.sd_bus_message_open_container(message, 'e', entry_contents) < 0) {
                        return error.DbusWriteFailed;
                    }
                    defer _ = sd.sd_bus_message_close_container(message);
                    var key_cursor: usize = 0;
                    var value_cursor: usize = 1;
                    try appendType(dbus, lua, message, entry_sig, &key_cursor, key_index);
                    try appendType(dbus, lua, message, entry_sig, &value_cursor, value_index);
                    c.lua_settop(lua, value_index - 1);
                }
            } else {
                const count = c.lua_objlen(lua, index);
                var position: usize = 1;
                while (position <= count) : (position += 1) {
                    _ = c.lua_rawgeti(lua, index, @intCast(position));
                    const element_index = c.lua_gettop(lua);
                    defer c.lua_settop(lua, element_index - 1);
                    var sub: usize = 0;
                    try appendType(dbus, lua, message, inner, &sub, element_index);
                }
            }
        },
        '(' => {
            const open_pos = cursor.*;
            const close_pos = findMatchingClose(signature, open_pos, '(', ')') orelse return error.BadSignature;
            const inner = signature[open_pos + 1 .. close_pos];
            cursor.* = close_pos + 1;
            const contents = try signatureZ(dbus, inner);
            defer dbus.allocator.free(contents);
            if (sd.sd_bus_message_open_container(message, 'r', contents) < 0) {
                return error.DbusWriteFailed;
            }
            defer _ = sd.sd_bus_message_close_container(message);
            try appendOutputs(dbus, lua, message, inner, index);
        },
        'v' => {
            cursor.* += 1;
            if (c.lua_type(lua, index) != c.LUA_TTABLE) return error.UnsupportedArgument;
            _ = c.lua_getfield(lua, index, "signature");
            defer c.lua_settop(lua, -2);
            const inner = luaBytes(lua, -1) orelse return error.UnsupportedArgument;
            const contents = try signatureZ(dbus, inner);
            defer dbus.allocator.free(contents);
            var variant_cursor: usize = 0;
            if (sd.sd_bus_message_open_container(message, 'v', contents) < 0) {
                return error.DbusWriteFailed;
            }
            defer _ = sd.sd_bus_message_close_container(message);
            _ = c.lua_getfield(lua, index, "value");
            defer c.lua_settop(lua, -2);
            try appendType(dbus, lua, message, inner, &variant_cursor, -1);
        },
        else => {
            cursor.* += 1;
            try appendBasic(dbus, lua, message, kind, index);
        },
    }
}

fn findMatchingClose(signature: []const u8, start: usize, open: u8, close: u8) ?usize {
    var depth: usize = 0;
    var i = start;
    while (i < signature.len) : (i += 1) {
        if (signature[i] == open) {
            depth += 1;
        } else if (signature[i] == close) {
            if (depth == 0) return null;
            depth -= 1;
            if (depth == 0) return i;
        }
    }
    return null;
}

fn typeEnd(signature: []const u8, start: usize) usize {
    if (start >= signature.len) return start;
    return switch (signature[start]) {
        'a' => typeEnd(signature, start + 1),
        '(' => (findMatchingClose(signature, start, '(', ')') orelse signature.len - 1) + 1,
        '{' => (findMatchingClose(signature, start, '{', '}') orelse signature.len - 1) + 1,
        else => start + 1,
    };
}

fn signatureZ(dbus: *Dbus, text: []const u8) ![:0]u8 {
    return dbus.allocator.dupeSentinel(u8, text, 0);
}

fn appendBasic(dbus: *Dbus, lua: State, message: ?*sd.sd_bus_message, kind: u8, index: c_int) !void {
    switch (kind) {
        's', 'o', 'g' => {
            const text = luaBytes(lua, index) orelse return error.UnsupportedArgument;
            const value = try signatureZ(dbus, text);
            defer dbus.allocator.free(value);
            if (sd.sd_bus_message_append_basic(message, kind, @ptrCast(value.ptr)) < 0) {
                return error.DbusWriteFailed;
            }
        },
        'b' => {
            var value: c_int = @intFromBool(c.lua_toboolean(lua, index) != 0);
            if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
        },
        'y', 'n', 'q', 'i', 'u', 'x', 't', 'd' => {
            if (c.lua_type(lua, index) != c.LUA_TNUMBER) return error.UnsupportedArgument;
            const number = c.lua_tonumberx(lua, index, null);
            if (kind != 'd' and !std.math.isFinite(number)) return error.UnsupportedArgument;
            switch (kind) {
                'y' => {
                    var value: u8 = @intFromFloat(@max(0.0, @min(255.0, number)));
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'n' => {
                    var value: i16 = @intFromFloat(@max(-32768.0, @min(32767.0, number)));
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'q' => {
                    var value: u16 = @intFromFloat(@max(0.0, @min(65535.0, number)));
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'i' => {
                    var value: i32 = @intFromFloat(@max(-2147483648.0, @min(2147483647.0, number)));
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'u' => {
                    var value: u32 = @intFromFloat(@max(0.0, @min(4294967295.0, number)));
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'x' => {
                    const clamped = @max(-9007199254740992.0, @min(9007199254740992.0, number));
                    var value: i64 = @intFromFloat(clamped);
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                't' => {
                    const clamped = @max(0.0, @min(9007199254740992.0, number));
                    var value: u64 = @intFromFloat(clamped);
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                'd' => {
                    var value = number;
                    if (sd.sd_bus_message_append_basic(message, kind, &value) < 0) return error.DbusWriteFailed;
                },
                else => unreachable,
            }
        },
        else => return error.UnsupportedArgument,
    }
}

fn luaBytes(lua: State, index: c_int) ?[]const u8 {
    if (c.lua_type(lua, index) != c.LUA_TSTRING) return null;
    var length: usize = 0;
    const text = c.lua_tolstring(lua, index, &length);
    return text[0..length];
}

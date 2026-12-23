const std = @import("std");
const c = @import("native");
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");

const Entry = struct {
    service: *Time,
    id: u32,
    one_shot: bool,
    timer: reactor.Timer,
    callback: c_int,
    dead: bool = false,
    in_tick: bool = false,

    fn onTick(ctx: ?*anyopaque, _: c_int, _: u32) void {
        const entry: *Entry = @ptrCast(@alignCast(ctx.?));
        if (entry.dead) return;
        _ = entry.timer.drain();
        const svc = entry.service;
        entry.in_tick = true;
        const ok = vm.invokeRef(svc.state, entry.callback, 0, "timer");
        entry.in_tick = false;
        if (entry.dead) {
            svc.allocator.destroy(entry);
            return;
        }
        if (entry.one_shot or !ok) {
            svc.removeById(entry.id);
        }
    }
};

pub const Time = struct {
    allocator: std.mem.Allocator = undefined,
    loop: *reactor.Loop = undefined,
    state: vm.State = undefined,
    entries: std.ArrayList(*Entry) = .empty,
    next_id: u32 = 1,

    pub fn init(self: *Time, allocator: std.mem.Allocator, loop: *reactor.Loop, state: vm.State) void {
        self.* = .{
            .allocator = allocator,
            .loop = loop,
            .state = state,
        };
    }

    pub fn deinit(self: *Time) void {
        for (self.entries.items) |entry| {
            entry.timer.deinit();
            vm.unref(self.state, &entry.callback);
            self.allocator.destroy(entry);
        }
        self.entries.deinit(self.allocator);
        self.* = .{};
    }

    pub fn pushModule(self: *Time, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "now", .func = luaNow },
            .{ .name = "every", .func = luaEvery },
            .{ .name = "after", .func = luaAfter },
            .{ .name = "cancel", .func = luaCancel },
        });
    }

    pub fn monotonicMs() f64 {
        var ts: c.struct_timespec = undefined;
        if (c.clock_gettime(c.CLOCK_MONOTONIC, &ts) != 0) return 0.0;
        return @as(f64, @floatFromInt(ts.tv_sec)) * 1000.0 +
            @as(f64, @floatFromInt(ts.tv_nsec)) / 1_000_000.0;
    }

    fn schedule(self: *Time, lua: vm.State, ms: u32, one_shot: bool) !u32 {
        const entry = try self.allocator.create(Entry);
        errdefer self.allocator.destroy(entry);
        const cb = c.lua_ref(lua, 2);
        errdefer _ = c.lua_unref(lua, cb);

        const interval: u32 = if (one_shot) 0 else ms;
        const timer = try self.loop.addTimer(ms, interval, entry, Entry.onTick);
        errdefer {
            var t = timer;
            t.deinit();
        }

        const id = self.next_id;
        self.next_id +%= 1;
        if (self.next_id == 0) self.next_id = 1;

        entry.* = .{
            .service = self,
            .id = id,
            .one_shot = one_shot,
            .timer = timer,
            .callback = cb,
        };
        try self.entries.append(self.allocator, entry);
        return id;
    }

    fn removeById(self: *Time, id: u32) void {
        for (self.entries.items, 0..) |entry, idx| {
            if (entry.id != id) continue;
            entry.dead = true;
            _ = self.entries.orderedRemove(idx);
            entry.timer.deinit();
            vm.unref(self.state, &entry.callback);
            if (!entry.in_tick) {
                self.allocator.destroy(entry);
            }
            return;
        }
    }
};

fn luaNow(state: ?*c.lua_State) callconv(.c) c_int {
    c.lua_pushnumber(state.?, Time.monotonicMs());
    return 1;
}

fn luaEvery(state: ?*c.lua_State) callconv(.c) c_int {
    return luaSchedule(state, false);
}

fn luaAfter(state: ?*c.lua_State) callconv(.c) c_int {
    return luaSchedule(state, true);
}

fn luaSchedule(state: ?*c.lua_State, one_shot: bool) c_int {
    const lua = state.?;
    const self = vm.owner(Time, lua);
    const ms = vm.intArg(lua, 1, 1, std.math.maxInt(i32)) orelse {
        return vm.failure(lua, "expected positive delay in milliseconds");
    };
    if (c.lua_type(lua, 2) != c.LUA_TFUNCTION) {
        return vm.failure(lua, "expected a callback function");
    }
    const id = self.schedule(lua, @intCast(ms), one_shot) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushinteger(lua, @intCast(id));
    return 1;
}

fn luaCancel(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Time, lua);
    const id = vm.intArg(lua, 1, 1, std.math.maxInt(i32)) orelse return 0;
    self.removeById(@intCast(id));
    return 0;
}

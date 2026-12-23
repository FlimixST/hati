const std = @import("std");
const c = @import("native");
const vm = @import("../runtime/vm.zig");

const max_depth: u32 = 64;

pub const Json = struct {
    allocator: std.mem.Allocator,

    pub fn pushModule(self: *Json, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "encode", .func = luaEncode },
            .{ .name = "decode", .func = luaDecode },
        });
    }
};

fn luaDecode(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Json, lua);
    const input = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected a json string");

    var parsed = std.json.parseFromSlice(std.json.Value, self.allocator, input, .{}) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer parsed.deinit();

    pushValue(lua, parsed.value, 0) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    return 1;
}

fn pushValue(lua: vm.State, value: std.json.Value, depth: u32) !void {
    if (depth >= max_depth) return error.JsonTooDeep;
    switch (value) {
        .null => c.lua_pushnil(lua),
        .bool => |b| c.lua_pushboolean(lua, @intFromBool(b)),
        .integer => |n| c.lua_pushnumber(lua, @floatFromInt(n)),
        .float => |f| c.lua_pushnumber(lua, f),
        .number_string => |s| {
            const f = std.fmt.parseFloat(f64, s) catch 0.0;
            c.lua_pushnumber(lua, f);
        },
        .string => |s| vm.pushString(lua, s),
        .array => |arr| {
            c.lua_createtable(lua, @intCast(arr.items.len), 0);
            for (arr.items, 1..) |item, i| {
                try pushValue(lua, item, depth + 1);
                c.lua_rawseti(lua, -2, @intCast(i));
            }
        },
        .object => |obj| {
            c.lua_createtable(lua, 0, @intCast(obj.count()));
            var it = obj.iterator();
            while (it.next()) |entry| {
                vm.pushString(lua, entry.key_ptr.*);
                try pushValue(lua, entry.value_ptr.*, depth + 1);
                c.lua_rawset(lua, -3);
            }
        },
    }
}

fn luaEncode(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(Json, lua);
    var out: std.ArrayList(u8) = .empty;
    defer out.deinit(self.allocator);

    writeLuaValue(self.allocator, &out, lua, 1, 0) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    vm.pushString(lua, out.items);
    return 1;
}

fn writeLuaValue(
    alloc: std.mem.Allocator,
    out: *std.ArrayList(u8),
    lua: vm.State,
    index: c_int,
    depth: u32,
) !void {
    if (depth >= max_depth) return error.JsonTooDeep;
    const abs = vm.absIndex(lua, index);
    switch (c.lua_type(lua, abs)) {
        c.LUA_TNIL, c.LUA_TNONE => try out.appendSlice(alloc, "null"),
        c.LUA_TBOOLEAN => {
            const s = if (c.lua_toboolean(lua, abs) != 0) "true" else "false";
            try out.appendSlice(alloc, s);
        },
        c.LUA_TNUMBER => {
            const val = c.lua_tonumberx(lua, abs, null);
            if (!std.math.isFinite(val)) {
                try out.appendSlice(alloc, "null");
                return;
            }
            var buf: [64]u8 = undefined;
            if (val == @trunc(val) and val >= -9007199254740992.0 and val <= 9007199254740992.0) {
                const n: i64 = @intFromFloat(val);
                const s = std.fmt.bufPrint(&buf, "{d}", .{n}) catch return error.FormatFailed;
                try out.appendSlice(alloc, s);
            } else {
                const s = std.fmt.bufPrint(&buf, "{d}", .{val}) catch return error.FormatFailed;
                try out.appendSlice(alloc, s);
            }
        },
        c.LUA_TSTRING => {
            const text = vm.bytes(lua, abs) orelse "";
            try writeJsonString(alloc, out, text);
        },
        c.LUA_TTABLE => {
            if (isLuaArray(lua, abs)) {
                try out.append(alloc, '[');
                const len: usize = @intCast(c.lua_objlen(lua, abs));
                for (1..len + 1) |i| {
                    if (i > 1) try out.append(alloc, ',');
                    _ = c.lua_rawgeti(lua, abs, @intCast(i));
                    defer vm.pop(lua);
                    try writeLuaValue(alloc, out, lua, -1, depth + 1);
                }
                try out.append(alloc, ']');
            } else {
                try out.append(alloc, '{');
                var first = true;
                c.lua_pushnil(lua);
                while (c.lua_next(lua, abs) != 0) {
                    if (c.lua_type(lua, -2) == c.LUA_TSTRING) {
                        if (!first) try out.append(alloc, ',');
                        first = false;
                        const k = vm.bytes(lua, -2) orelse "";
                        try writeJsonString(alloc, out, k);
                        try out.append(alloc, ':');
                        try writeLuaValue(alloc, out, lua, -1, depth + 1);
                    }
                    vm.pop(lua);
                }
                try out.append(alloc, '}');
            }
        },
        else => try out.appendSlice(alloc, "null"),
    }
}

fn isLuaArray(lua: vm.State, abs: c_int) bool {
    var count: usize = 0;
    var max_key: usize = 0;
    c.lua_pushnil(lua);
    while (c.lua_next(lua, abs) != 0) {
        vm.pop(lua);
        if (c.lua_type(lua, -1) != c.LUA_TNUMBER) {
            vm.pop(lua);
            return false;
        }
        const n = c.lua_tonumberx(lua, -1, null);
        if (n < 1.0 or n != @trunc(n) or n > 1e9) {
            vm.pop(lua);
            return false;
        }
        const idx: usize = @intFromFloat(n);
        if (idx > max_key) max_key = idx;
        count += 1;
    }
    return count > 0 and count == max_key;
}

fn writeJsonString(alloc: std.mem.Allocator, out: *std.ArrayList(u8), s: []const u8) !void {
    try out.append(alloc, '"');
    for (s) |ch| {
        switch (ch) {
            '"' => try out.appendSlice(alloc, "\\\""),
            '\\' => try out.appendSlice(alloc, "\\\\"),
            '\n' => try out.appendSlice(alloc, "\\n"),
            '\r' => try out.appendSlice(alloc, "\\r"),
            '\t' => try out.appendSlice(alloc, "\\t"),
            0x08 => try out.appendSlice(alloc, "\\b"),
            0x0c => try out.appendSlice(alloc, "\\f"),
            else => {
                if (ch < 0x20) {
                    var buf: [6]u8 = undefined;
                    const esc = std.fmt.bufPrint(&buf, "\\u{x:0>4}", .{ch}) catch unreachable;
                    try out.appendSlice(alloc, esc);
                } else {
                    try out.append(alloc, ch);
                }
            },
        }
    }
    try out.append(alloc, '"');
}

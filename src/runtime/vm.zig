const std = @import("std");
const c = @import("native");

pub const State = *c.lua_State;
pub const CFunction = *const fn (?*c.lua_State) callconv(.c) c_int;
pub const no_ref: c_int = c.LUA_NOREF;

pub const FnEntry = struct {
    name: [:0]const u8,
    func: CFunction,
};

pub fn owner(comptime T: type, lua: State) *T {
    const pointer = c.lua_touserdata(lua, c.lua_upvalueindex(1)).?;
    return @ptrCast(@alignCast(pointer));
}

pub fn failure(lua: State, message: []const u8) c_int {
    c.lua_pushnil(lua);
    c.lua_pushlstring(lua, message.ptr, message.len);
    return 2;
}

pub fn pushString(lua: State, text: []const u8) void {
    c.lua_pushlstring(lua, text.ptr, text.len);
}

pub fn logError(lua: State, index: c_int, action: []const u8) void {
    std.log.err("{s}: {s}", .{ action, bytes(lua, index) orelse "non-string Luau error" });
}

pub fn field(lua: State, index: c_int, name: [:0]const u8) void {
    _ = c.lua_getfield(lua, index, name.ptr);
}

pub fn pop(lua: State) void {
    c.lua_settop(lua, -2);
}

pub fn absIndex(lua: State, index: c_int) c_int {
    return if (index < 0 and index > c.LUA_REGISTRYINDEX)
        c.lua_gettop(lua) + index + 1
    else
        index;
}

pub fn bytes(lua: State, index: c_int) ?[]const u8 {
    if (c.lua_type(lua, index) != c.LUA_TSTRING) return null;
    var len: usize = 0;
    const ptr = c.lua_tolstring(lua, index, &len);
    if (ptr == null) return null;
    return ptr[0..len];
}

pub fn intArg(lua: State, index: c_int, min: i32, max: i32) ?i32 {
    if (c.lua_type(lua, index) != c.LUA_TNUMBER) return null;
    const value = c.lua_tonumberx(lua, index, null);
    if (!std.math.isFinite(value) or value < @as(f64, @floatFromInt(min)) or
        value > @as(f64, @floatFromInt(max)) or value != @trunc(value)) return null;
    return @intFromFloat(value);
}

pub fn numArg(lua: State, index: c_int) ?f64 {
    if (c.lua_type(lua, index) != c.LUA_TNUMBER) return null;
    const value = c.lua_tonumberx(lua, index, null);
    if (!std.math.isFinite(value)) return null;
    return value;
}

pub fn boolArg(lua: State, index: c_int) ?bool {
    if (c.lua_type(lua, index) != c.LUA_TBOOLEAN) return null;
    return c.lua_toboolean(lua, index) != 0;
}

pub fn optString(lua: State, table_index: c_int, name: [:0]const u8) ?[]const u8 {
    field(lua, table_index, name);
    const val = bytes(lua, -1);
    pop(lua);
    return val;
}

pub fn optNumber(lua: State, table_index: c_int, name: [:0]const u8) ?f64 {
    field(lua, table_index, name);
    defer pop(lua);
    return numArg(lua, -1);
}

pub fn optBool(lua: State, table_index: c_int, name: [:0]const u8) ?bool {
    field(lua, table_index, name);
    defer pop(lua);
    return boolArg(lua, -1);
}

pub fn readHook(lua: State, table_index: c_int, name: [:0]const u8) c_int {
    if (c.lua_type(lua, table_index) != c.LUA_TTABLE) return no_ref;
    field(lua, table_index, name);
    defer pop(lua);
    if (c.lua_type(lua, -1) != c.LUA_TFUNCTION) return no_ref;
    return c.lua_ref(lua, -1);
}

pub fn unref(lua: State, ref: *c_int) void {
    if (ref.* == no_ref) return;
    _ = c.lua_unref(lua, ref.*);
    ref.* = no_ref;
}

pub fn pushModuleTable(lua: State, ctx: *anyopaque, entries: []const FnEntry) void {
    c.lua_createtable(lua, 0, @intCast(entries.len));
    for (entries) |entry| {
        c.lua_pushlightuserdata(lua, ctx);
        c.lua_pushcclosurek(lua, entry.func, entry.name.ptr, 1, null);
        c.lua_setfield(lua, -2, entry.name.ptr);
    }
}

pub fn pushHandleTable(lua: State, ctx: *anyopaque, id: u32, entries: []const FnEntry) void {
    c.lua_createtable(lua, 0, @intCast(entries.len));
    for (entries) |entry| {
        c.lua_pushlightuserdata(lua, ctx);
        c.lua_pushinteger(lua, @intCast(id));
        c.lua_pushcclosurek(lua, entry.func, entry.name.ptr, 2, null);
        c.lua_setfield(lua, -2, entry.name.ptr);
    }
}

pub fn handleId(lua: State) ?u32 {
    const raw = intArg(lua, c.lua_upvalueindex(2), 1, std.math.maxInt(i32)) orelse return null;
    return @intCast(raw);
}

/// Invokes a registry function with `arg_count` arguments already pushed onto the stack.
pub fn invokeRef(lua: State, ref: c_int, arg_count: c_int, label: []const u8) bool {
    if (ref == no_ref) {
        if (arg_count > 0) c.lua_settop(lua, -(arg_count + 1));
        return false;
    }
    _ = c.lua_rawgeti(lua, c.LUA_REGISTRYINDEX, ref);
    c.lua_insert(lua, -(arg_count + 1));
    if (c.lua_pcall(lua, arg_count, 0, 0) == c.LUA_OK) return true;
    logError(lua, -1, label);
    pop(lua);
    return false;
}

pub fn compileAndLoad(lua: State, source: []const u8, chunk_name: [:0]const u8) !void {
    var script = source;
    if (std.mem.startsWith(u8, script, "\xef\xbb\xbf")) script = script[3..];
    if (std.mem.startsWith(u8, script, "#!")) {
        script = script[std.mem.findScalar(u8, script, '\n') orelse script.len ..];
    }
    var size: usize = 0;
    const bytecode = c.luau_compile(script.ptr, script.len, null, &size);
    if (bytecode == null) return error.OutOfMemory;
    defer c.free(bytecode);
    if (c.luau_load(lua, chunk_name.ptr, bytecode, size, 0) != c.LUA_OK) {
        logError(lua, -1, "load chunk");
        pop(lua);
        return error.LuauLoadFailed;
    }
}

pub fn pcall(lua: State, nargs: c_int, nresults: c_int, action: []const u8) !void {
    if (c.lua_pcall(lua, nargs, nresults, 0) == c.LUA_OK) return;
    logError(lua, -1, action);
    pop(lua);
    return error.LuauFailed;
}

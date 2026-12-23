const std = @import("std");
const c = @import("native");
const reactor = @import("../runtime/loop.zig");
const vm = @import("../runtime/vm.zig");
const linux = std.os.linux;

pub const volume_max = 500;

pub const Snapshot = struct { available: bool = false, volume: u16 = 0, muted: bool = false };

const NodeKind = enum(u8) {
    sink = c.HATI_PW_NODE_SINK,
    source = c.HATI_PW_NODE_SOURCE,
    app = c.HATI_PW_NODE_APP,
};

const Node = struct {
    id: u32,
    kind: NodeKind,
    name: []u8,
    nick: []u8 = &.{},
    description: []u8 = &.{},
    app_name: []u8 = &.{},
    app_icon: []u8 = &.{},
    media_name: []u8 = &.{},
    form_factor: []u8 = &.{},
    bus: []u8 = &.{},
    volume: ?u16 = null,
    muted: bool = false,
    corked: bool = false,

    fn deinit(self: *Node, allocator: std.mem.Allocator) void {
        allocator.free(self.name);
        if (self.nick.len > 0) allocator.free(self.nick);
        if (self.description.len > 0) allocator.free(self.description);
        if (self.app_name.len > 0) allocator.free(self.app_name);
        if (self.app_icon.len > 0) allocator.free(self.app_icon);
        if (self.media_name.len > 0) allocator.free(self.media_name);
        if (self.form_factor.len > 0) allocator.free(self.form_factor);
        if (self.bus.len > 0) allocator.free(self.bus);
    }
};

pub const AudioService = struct {
    allocator: std.mem.Allocator = undefined,
    state: vm.State = undefined,
    audio: Audio = undefined,
    requested: bool = false,
    last: Snapshot = .{},
    last_mixer_version: u64 = 0,
    watchers: std.ArrayList(c_int) = .empty,
    mixer_watchers: std.ArrayList(c_int) = .empty,

    pub fn init(self: *AudioService, allocator: std.mem.Allocator, loop: *reactor.Loop, state: vm.State) void {
        self.* = .{
            .allocator = allocator,
            .state = state,
            .audio = .{ .allocator = allocator, .loop = loop },
        };
    }

    pub fn deinit(self: *AudioService) void {
        for (self.watchers.items) |*ref| vm.unref(self.state, ref);
        self.watchers.deinit(self.allocator);
        for (self.mixer_watchers.items) |*ref| vm.unref(self.state, ref);
        self.mixer_watchers.deinit(self.allocator);
        self.audio.deinit();
    }

    pub fn pushModule(self: *AudioService, lua: vm.State) void {
        vm.pushModuleTable(lua, self, &.{
            .{ .name = "state", .func = luaAudioState },
            .{ .name = "toggle_mute", .func = luaToggleMute },
            .{ .name = "adjust_volume", .func = luaAdjustVolume },
            .{ .name = "watch", .func = luaWatch },
            .{ .name = "mixer_state", .func = luaMixerState },
            .{ .name = "watch_mixer", .func = luaWatchMixer },
            .{ .name = "set_node_volume", .func = luaSetNodeVolume },
            .{ .name = "set_node_mute", .func = luaSetNodeMute },
            .{ .name = "set_default", .func = luaSetDefault },
        });
    }

    pub fn pump(self: *AudioService) void {
        if (!self.requested) return;
        if (self.watchers.items.len > 0) {
            const snap = self.audio.snapshot();
            if (!std.meta.eql(snap, self.last)) {
                self.last = snap;
                const refs = self.allocator.dupe(c_int, self.watchers.items) catch return;
                defer self.allocator.free(refs);
                for (refs) |ref| {
                    if (std.mem.indexOfScalar(c_int, self.watchers.items, ref) == null) continue;
                    pushSnapshot(self.state, snap);
                    _ = vm.invokeRef(self.state, ref, 1, "audio.watch");
                }
            }
        }
        if (self.mixer_watchers.items.len > 0 and self.audio.mixer_version != self.last_mixer_version) {
            self.last_mixer_version = self.audio.mixer_version;
            const refs = self.allocator.dupe(c_int, self.mixer_watchers.items) catch return;
            defer self.allocator.free(refs);
            for (refs) |ref| {
                if (std.mem.indexOfScalar(c_int, self.mixer_watchers.items, ref) == null) continue;
                pushMixerState(self.state, &self.audio);
                _ = vm.invokeRef(self.state, ref, 1, "audio.watch_mixer");
            }
        }
    }

    fn ensureConnected(self: *AudioService) void {
        if (self.audio.connection != null) return;
        self.requested = true;
        self.audio.connect() catch |err| std.log.info("audio: {t}", .{err});
        self.last = self.audio.snapshot();
        self.last_mixer_version = self.audio.mixer_version;
    }
};

fn pushSnapshot(lua: vm.State, snap: Snapshot) void {
    c.lua_createtable(lua, 0, 3);
    c.lua_pushboolean(lua, @intFromBool(snap.available));
    c.lua_setfield(lua, -2, "available");
    c.lua_pushinteger(lua, snap.volume);
    c.lua_setfield(lua, -2, "volume");
    c.lua_pushboolean(lua, @intFromBool(snap.muted));
    c.lua_setfield(lua, -2, "muted");
}

fn pushMixerState(lua: vm.State, audio: *const Audio) void {
    c.lua_createtable(lua, 0, 4);
    c.lua_pushboolean(lua, @intFromBool(audio.connection != null));
    c.lua_setfield(lua, -2, "loaded");
    vm.pushString(lua, audio.default_sink);
    c.lua_setfield(lua, -2, "default_sink");
    vm.pushString(lua, audio.default_source);
    c.lua_setfield(lua, -2, "default_source");

    c.lua_createtable(lua, @intCast(audio.nodes.items.len), 0);
    for (audio.nodes.items, 0..) |node, idx| {
        c.lua_createtable(lua, 0, 12);
        c.lua_pushinteger(lua, @intCast(node.id));
        c.lua_setfield(lua, -2, "id");
        vm.pushString(lua, @tagName(node.kind));
        c.lua_setfield(lua, -2, "kind");
        vm.pushString(lua, node.name);
        c.lua_setfield(lua, -2, "name");
        vm.pushString(lua, node.nick);
        c.lua_setfield(lua, -2, "nick");
        vm.pushString(lua, node.description);
        c.lua_setfield(lua, -2, "description");
        vm.pushString(lua, node.app_name);
        c.lua_setfield(lua, -2, "app_name");
        vm.pushString(lua, node.app_icon);
        c.lua_setfield(lua, -2, "app_icon");
        vm.pushString(lua, node.media_name);
        c.lua_setfield(lua, -2, "media_name");
        vm.pushString(lua, node.form_factor);
        c.lua_setfield(lua, -2, "form_factor");
        vm.pushString(lua, node.bus);
        c.lua_setfield(lua, -2, "bus");
        c.lua_pushinteger(lua, @intCast(node.volume orelse 100));
        c.lua_setfield(lua, -2, "volume");
        c.lua_pushboolean(lua, @intFromBool(node.muted));
        c.lua_setfield(lua, -2, "muted");
        c.lua_pushboolean(lua, @intFromBool(node.corked));
        c.lua_setfield(lua, -2, "corked");
        c.lua_rawseti(lua, -2, @intCast(idx + 1));
    }
    c.lua_setfield(lua, -2, "nodes");
}

fn luaAudioState(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    self.ensureConnected();
    pushSnapshot(lua, self.audio.snapshot());
    return 1;
}

fn luaToggleMute(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    self.ensureConnected();
    c.lua_pushboolean(lua, @intFromBool(self.audio.toggleMute()));
    return 1;
}

fn luaAdjustVolume(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const delta = vm.intArg(lua, 1, -volume_max, volume_max) orelse {
        return vm.failure(lua, "expected volume delta");
    };
    const limit = vm.intArg(lua, 2, 1, volume_max) orelse 100;
    self.ensureConnected();
    c.lua_pushboolean(lua, @intFromBool(self.audio.adjustVolume(delta, limit)));
    return 1;
}

fn luaWatch(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    if (c.lua_type(lua, 1) != c.LUA_TFUNCTION) return vm.failure(lua, "expected callback");
    self.ensureConnected();
    const ref = c.lua_ref(lua, 1);
    self.watchers.append(self.allocator, ref) catch {
        _ = c.lua_unref(lua, ref);
        return vm.failure(lua, "OutOfMemory");
    };
    pushSnapshot(lua, self.audio.snapshot());
    _ = vm.invokeRef(lua, ref, 1, "audio.watch");
    c.lua_pushlightuserdata(lua, self);
    c.lua_pushinteger(lua, ref);
    c.lua_pushcclosurek(lua, luaUnwatch, "unwatch", 2, null);
    return 1;
}

fn luaUnwatch(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const target = c.lua_tointegerx(lua, c.lua_upvalueindex(2), null);
    for (self.watchers.items, 0..) |ref, idx| {
        if (ref != target) continue;
        _ = self.watchers.orderedRemove(idx);
        _ = c.lua_unref(lua, ref);
        break;
    }
    return 0;
}

fn luaMixerState(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    self.ensureConnected();
    pushMixerState(lua, &self.audio);
    return 1;
}

fn luaWatchMixer(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    if (c.lua_type(lua, 1) != c.LUA_TFUNCTION) return vm.failure(lua, "expected callback");
    self.ensureConnected();
    const ref = c.lua_ref(lua, 1);
    self.mixer_watchers.append(self.allocator, ref) catch {
        _ = c.lua_unref(lua, ref);
        return vm.failure(lua, "OutOfMemory");
    };
    pushMixerState(lua, &self.audio);
    _ = vm.invokeRef(lua, ref, 1, "audio.watch_mixer");
    c.lua_pushlightuserdata(lua, self);
    c.lua_pushinteger(lua, ref);
    c.lua_pushcclosurek(lua, luaUnwatchMixer, "unwatch_mixer", 2, null);
    return 1;
}

fn luaUnwatchMixer(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const target = c.lua_tointegerx(lua, c.lua_upvalueindex(2), null);
    for (self.mixer_watchers.items, 0..) |ref, idx| {
        if (ref != target) continue;
        _ = self.mixer_watchers.orderedRemove(idx);
        _ = c.lua_unref(lua, ref);
        break;
    }
    return 0;
}

fn luaSetNodeVolume(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const id = vm.intArg(lua, 1, 0, std.math.maxInt(i32)) orelse {
        return vm.failure(lua, "expected node id");
    };
    const pct = vm.intArg(lua, 2, 0, volume_max) orelse {
        return vm.failure(lua, "expected volume percent");
    };
    self.ensureConnected();
    c.lua_pushboolean(lua, @intFromBool(self.audio.setNodeVolume(@intCast(id), @intCast(pct))));
    return 1;
}

fn luaSetNodeMute(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const id = vm.intArg(lua, 1, 0, std.math.maxInt(i32)) orelse {
        return vm.failure(lua, "expected node id");
    };
    const muted = c.lua_toboolean(lua, 2) != 0;
    self.ensureConnected();
    c.lua_pushboolean(lua, @intFromBool(self.audio.setNodeMute(@intCast(id), muted)));
    return 1;
}

fn luaSetDefault(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const self = vm.owner(AudioService, lua);
    const is_sink = c.lua_toboolean(lua, 1) != 0;
    const name = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected node name");
    self.ensureConnected();
    c.lua_pushboolean(lua, @intFromBool(self.audio.setDefault(is_sink, name)));
    return 1;
}

fn replaceOptionalString(allocator: std.mem.Allocator, slot: *[]u8, raw: [*c]const u8) void {
    if (raw == null) return;
    const span = std.mem.span(raw);
    if (std.mem.eql(u8, slot.*, span)) return;
    const copy = allocator.dupe(u8, span) catch return;
    if (slot.*.len > 0) allocator.free(slot.*);
    slot.* = copy;
}

pub const Audio = struct {
    allocator: std.mem.Allocator,
    loop: *reactor.Loop,
    connection: ?*c.HatiPw = null,
    watcher: ?reactor.Handle = null,
    nodes: std.ArrayList(Node) = .empty,
    default_sink: []u8 = &.{},
    default_source: []u8 = &.{},
    mixer_version: u64 = 0,

    pub fn connect(audio: *Audio) !void {
        const callbacks: c.HatiPwCallbacks = .{
            .on_node_info = onNode,
            .on_node_props = onProps,
            .on_metadata_prop = onMetadata,
            .on_global_remove = onRemove,
        };
        const connection = c.hati_pw_create(&callbacks, audio) orelse
            return error.PipeWireUnavailable;
        audio.connection = connection;
        errdefer audio.disconnect();
        const fd = c.hati_pw_get_fd(connection);
        if (fd < 0) return error.PipeWireFdFailed;
        audio.watcher = try audio.loop.addFd(fd, linux.EPOLL.IN, audio, onFd);
        audio.mixer_version += 1;
    }

    pub fn deinit(audio: *Audio) void {
        audio.disconnect();
        audio.nodes.deinit(audio.allocator);
    }

    pub fn snapshot(audio: *Audio) Snapshot {
        if (audio.connection == null) return .{};
        const sink = audio.selectedSink() orelse return .{};
        const volume = sink.volume orelse return .{};
        return .{ .available = true, .volume = volume, .muted = sink.muted };
    }

    pub fn toggleMute(audio: *Audio) bool {
        const sink = audio.selectedSink() orelse return false;
        if (sink.volume == null) return false;
        return audio.setNodeMute(sink.id, !sink.muted);
    }

    pub fn adjustVolume(audio: *Audio, delta: i32, limit: i32) bool {
        const sink = audio.selectedSink() orelse return false;
        const current = sink.volume orelse return false;
        const target = volumeTarget(current, delta, limit);
        if (target == current) return true;
        return audio.setNodeVolume(sink.id, target);
    }

    pub fn setNodeVolume(audio: *Audio, id: u32, pct: u16) bool {
        const connection = audio.connection orelse return false;
        const index = audio.findNode(id) orelse return false;
        const node = &audio.nodes.items[index];
        const fraction: f32 = @as(f32, @floatFromInt(pct)) / 100.0;
        if (c.hati_pw_set_node_volume(connection, id, fraction * fraction * fraction) < 0) {
            return false;
        }
        node.volume = pct;
        audio.mixer_version += 1;
        audio.loop.wake();
        return true;
    }

    pub fn setNodeMute(audio: *Audio, id: u32, muted: bool) bool {
        const connection = audio.connection orelse return false;
        const index = audio.findNode(id) orelse return false;
        const node = &audio.nodes.items[index];
        if (c.hati_pw_set_node_mute(connection, id, muted) < 0) return false;
        node.muted = muted;
        audio.mixer_version += 1;
        audio.loop.wake();
        return true;
    }

    pub fn setDefault(audio: *Audio, is_sink: bool, name: []const u8) bool {
        const connection = audio.connection orelse return false;
        if (name.len == 0 or std.mem.findScalar(u8, name, 0) != null) return false;
        const name_z = audio.allocator.dupeSentinel(u8, name, 0) catch return false;
        defer audio.allocator.free(name_z);
        if (c.hati_pw_set_default_node(connection, is_sink, name_z.ptr) < 0) return false;
        const copy = audio.allocator.dupe(u8, name) catch return true;
        const target_slot = if (is_sink) &audio.default_sink else &audio.default_source;
        if (target_slot.*.len > 0) audio.allocator.free(target_slot.*);
        target_slot.* = copy;
        audio.mixer_version += 1;
        audio.loop.wake();
        return true;
    }

    fn selectedSink(audio: *Audio) ?*Node {
        if (audio.default_sink.len > 0) {
            for (audio.nodes.items) |*node| {
                if (node.kind == .sink and std.mem.eql(u8, node.name, audio.default_sink)) {
                    return node;
                }
            }
        }
        for (audio.nodes.items) |*node| {
            if (node.kind == .sink) return node;
        }
        return null;
    }

    fn findNode(audio: *const Audio, id: u32) ?usize {
        for (audio.nodes.items, 0..) |node, index| {
            if (node.id == id) return index;
        }
        return null;
    }

    fn disconnect(audio: *Audio) void {
        if (audio.watcher) |watcher| audio.loop.removeFd(watcher);
        audio.watcher = null;
        if (audio.connection) |connection| c.hati_pw_destroy(connection);
        audio.connection = null;
        for (audio.nodes.items) |*node| node.deinit(audio.allocator);
        audio.nodes.clearRetainingCapacity();
        if (audio.default_sink.len > 0) audio.allocator.free(audio.default_sink);
        audio.default_sink = &.{};
        if (audio.default_source.len > 0) audio.allocator.free(audio.default_source);
        audio.default_source = &.{};
        audio.mixer_version += 1;
    }

    fn onFd(context: ?*anyopaque, _: c_int, events: u32) void {
        const audio: *Audio = @ptrCast(@alignCast(context.?));
        const connection = audio.connection.?;
        if (events & (linux.EPOLL.ERR | linux.EPOLL.HUP) != 0) {
            audio.disconnect();
            return;
        }
        for (0..8) |_| {
            const result = c.hati_pw_iterate(connection);
            if (result < 0) {
                if (result != -@as(c_int, @backingInt(linux.E.INTR))) audio.disconnect();
                break;
            }
            if (result == 0) break;
        }
    }

    fn onNode(context: ?*anyopaque, raw_info: [*c]const c.HatiPwNodeInfo) callconv(.c) void {
        const audio: *Audio = @ptrCast(@alignCast(context.?));
        if (raw_info == null) return;
        const info = raw_info.*;
        const kind: NodeKind = switch (info.node_kind) {
            c.HATI_PW_NODE_SINK => .sink,
            c.HATI_PW_NODE_SOURCE => .source,
            c.HATI_PW_NODE_APP => .app,
            else => return,
        };

        const existing = audio.findNode(info.id);
        if (existing) |index| {
            const node = &audio.nodes.items[index];
            node.kind = kind;
            node.corked = info.corked;
            replaceOptionalString(audio.allocator, &node.name, info.name);
            replaceOptionalString(audio.allocator, &node.nick, info.nick);
            replaceOptionalString(audio.allocator, &node.description, info.description);
            replaceOptionalString(audio.allocator, &node.app_name, info.app_name);
            replaceOptionalString(audio.allocator, &node.app_icon, info.app_icon);
            replaceOptionalString(audio.allocator, &node.media_name, info.media_name);
            replaceOptionalString(audio.allocator, &node.form_factor, info.form_factor);
            replaceOptionalString(audio.allocator, &node.bus, info.bus);
            audio.mixer_version += 1;
            return;
        }

        const name_span = if (info.name != null) std.mem.span(info.name) else "";
        const name_copy = audio.allocator.dupe(u8, name_span) catch |err| {
            std.log.warn("audio node name: {t}", .{err});
            return;
        };
        var node: Node = .{
            .id = info.id,
            .kind = kind,
            .name = name_copy,
            .corked = info.corked,
        };
        replaceOptionalString(audio.allocator, &node.nick, info.nick);
        replaceOptionalString(audio.allocator, &node.description, info.description);
        replaceOptionalString(audio.allocator, &node.app_name, info.app_name);
        replaceOptionalString(audio.allocator, &node.app_icon, info.app_icon);
        replaceOptionalString(audio.allocator, &node.media_name, info.media_name);
        replaceOptionalString(audio.allocator, &node.form_factor, info.form_factor);
        replaceOptionalString(audio.allocator, &node.bus, info.bus);
        audio.nodes.append(audio.allocator, node) catch |err| {
            node.deinit(audio.allocator);
            std.log.warn("audio node: {t}", .{err});
            return;
        };
        audio.mixer_version += 1;
    }

    fn onProps(
        context: ?*anyopaque,
        id: u32,
        has_mute: bool,
        muted: bool,
        has_volume: bool,
        linear_volume: f32,
    ) callconv(.c) void {
        const audio: *Audio = @ptrCast(@alignCast(context.?));
        const index = audio.findNode(id) orelse return;
        const node = &audio.nodes.items[index];
        if (has_mute) node.muted = muted;
        if (has_volume and std.math.isFinite(linear_volume)) {
            const volume = std.math.cbrt(@as(f64, @max(0, linear_volume))) * 100;
            node.volume = @intFromFloat(@round(@min(volume, volume_max)));
        }
        audio.mixer_version += 1;
    }

    fn onMetadata(context: ?*anyopaque, key: [*c]const u8, value: [*c]const u8) callconv(.c) void {
        const audio: *Audio = @ptrCast(@alignCast(context.?));
        if (key == null) return;
        const key_span = std.mem.span(key);
        const is_sink = std.mem.eql(u8, key_span, "default.audio.sink");
        const is_source = std.mem.eql(u8, key_span, "default.audio.source");
        if (!is_sink and !is_source) return;

        const target_slot = if (is_sink) &audio.default_sink else &audio.default_source;
        if (value == null) {
            if (target_slot.*.len > 0) audio.allocator.free(target_slot.*);
            target_slot.* = &.{};
            audio.mixer_version += 1;
            return;
        }
        const Metadata = struct { name: []const u8 };
        const metadata = std.json.parseFromSlice(Metadata, audio.allocator, std.mem.span(value), .{
            .ignore_unknown_fields = true,
        }) catch |err| {
            std.log.warn("default audio metadata: {t}", .{err});
            return;
        };
        defer metadata.deinit();
        const name = audio.allocator.dupe(u8, metadata.value.name) catch |err| {
            std.log.warn("default audio name: {t}", .{err});
            return;
        };
        if (target_slot.*.len > 0) audio.allocator.free(target_slot.*);
        target_slot.* = name;
        audio.mixer_version += 1;
    }

    fn onRemove(context: ?*anyopaque, id: u32) callconv(.c) void {
        const audio: *Audio = @ptrCast(@alignCast(context.?));
        const index = audio.findNode(id) orelse return;
        var node = audio.nodes.orderedRemove(index);
        node.deinit(audio.allocator);
        audio.mixer_version += 1;
    }
};

fn volumeTarget(current: u16, delta: i32, limit: i32) u16 {
    return @intCast(std.math.clamp(@as(i32, current) + delta, 0, @max(current, limit)));
}

test "volume steps respect the limit without snapping an amplified sink to it" {
    try std.testing.expectEqual(@as(u16, 100), volumeTarget(98, 5, 100));
    try std.testing.expectEqual(@as(u16, 125), volumeTarget(125, 5, 100));
    try std.testing.expectEqual(@as(u16, 120), volumeTarget(125, -5, 100));
    try std.testing.expectEqual(@as(u16, 0), volumeTarget(3, -5, 100));
}

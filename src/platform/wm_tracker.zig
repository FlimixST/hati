const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const ext = client.ext;
const zwlr = client.zwlr;

pub const workspaces_max: usize = 64;
pub const toplevels_max: usize = 128;

pub const WorkspaceSlot = struct {
    tracker: *WmTracker = undefined,
    handle: ?*ext.WorkspaceHandleV1 = null,
    name: [64]u8 = @splat(0),
    name_len: u8 = 0,
    id_str: [64]u8 = @splat(0),
    id_len: u8 = 0,
    active: bool = false,
    urgent: bool = false,
    hidden: bool = false,

    pub fn label(self: *const WorkspaceSlot) []const u8 {
        if (self.name_len > 0) return self.name[0..self.name_len];
        return self.id_str[0..self.id_len];
    }
};

pub const ToplevelSlot = struct {
    tracker: *WmTracker = undefined,
    handle: ?*zwlr.ForeignToplevelHandleV1 = null,
    id: u32 = 0,
    title: [256]u8 = @splat(0),
    title_len: u16 = 0,
    app_id: [128]u8 = @splat(0),
    app_id_len: u8 = 0,
    activated: bool = false,
    fullscreen: bool = false,
    minimized: bool = false,
    maximized: bool = false,

    pub fn titleSlice(self: *const ToplevelSlot) []const u8 {
        return self.title[0..self.title_len];
    }

    pub fn appIdSlice(self: *const ToplevelSlot) []const u8 {
        return self.app_id[0..self.app_id_len];
    }
};

/// Generic Wayland compositor state tracker backed by ext-workspace-v1 and
/// zwlr-foreign-toplevel-management-v1.
pub const WmTracker = struct {
    workspace_mgr: ?*ext.WorkspaceManagerV1 = null,
    toplevel_mgr: ?*zwlr.ForeignToplevelManagerV1 = null,
    workspaces: [workspaces_max]WorkspaceSlot = @splat(.{}),
    toplevels: [toplevels_max]ToplevelSlot = @splat(.{}),
    next_toplevel_id: u32 = 1,
    dirty: bool = false,

    pub fn bindWorkspaceManager(self: *WmTracker, mgr: *ext.WorkspaceManagerV1) void {
        if (self.workspace_mgr) |old| old.destroy();
        self.workspace_mgr = mgr;
        mgr.setListener(*WmTracker, onWorkspaceManager, self);
    }

    pub fn bindToplevelManager(self: *WmTracker, mgr: *zwlr.ForeignToplevelManagerV1) void {
        if (self.toplevel_mgr) |old| old.stop();
        self.toplevel_mgr = mgr;
        mgr.setListener(*WmTracker, onToplevelManager, self);
    }

    pub fn deinit(self: *WmTracker) void {
        for (&self.workspaces) |*slot| {
            if (slot.handle) |h| h.destroy();
            slot.* = .{};
        }
        for (&self.toplevels) |*slot| {
            if (slot.handle) |h| h.destroy();
            slot.* = .{};
        }
        if (self.workspace_mgr) |mgr| {
            mgr.destroy();
            self.workspace_mgr = null;
        }
        if (self.toplevel_mgr) |mgr| {
            mgr.stop();
            self.toplevel_mgr = null;
        }
        self.dirty = false;
    }

    pub fn available(self: *const WmTracker) bool {
        return self.workspace_mgr != null or self.toplevel_mgr != null;
    }

    pub fn activateWorkspace(self: *WmTracker, target: []const u8) bool {
        const mgr = self.workspace_mgr orelse return false;
        const target_num = std.fmt.parseInt(usize, target, 10) catch null;
        var visible_idx: usize = 0;
        for (&self.workspaces) |*slot| {
            const handle = slot.handle orelse continue;
            if (slot.hidden) continue;
            visible_idx += 1;
            const by_name = std.mem.eql(u8, slot.label(), target);
            const by_id = slot.id_len > 0 and std.mem.eql(u8, slot.id_str[0..slot.id_len], target);
            const by_idx = target_num != null and target_num.? == visible_idx;
            if (by_name or by_id or by_idx) {
                handle.activate();
                mgr.commit();
                return true;
            }
        }
        return false;
    }

    pub fn activateToplevel(self: *WmTracker, id: u32, seat: ?*wl.Seat) bool {
        const s = seat orelse return false;
        for (&self.toplevels) |*slot| {
            const handle = slot.handle orelse continue;
            if (slot.id == id) {
                handle.activate(s);
                return true;
            }
        }
        return false;
    }

    pub fn closeToplevel(self: *WmTracker, id: u32) bool {
        for (&self.toplevels) |*slot| {
            const handle = slot.handle orelse continue;
            if (slot.id == id) {
                handle.close();
                return true;
            }
        }
        return false;
    }

    fn onWorkspaceManager(
        _: *ext.WorkspaceManagerV1,
        event: ext.WorkspaceManagerV1.Event,
        self: *WmTracker,
    ) void {
        switch (event) {
            .workspace => |ev| {
                for (&self.workspaces) |*slot| {
                    if (slot.handle != null) continue;
                    slot.* = .{ .tracker = self, .handle = ev.workspace };
                    ev.workspace.setListener(*WorkspaceSlot, onWorkspace, slot);
                    return;
                }
                ev.workspace.destroy();
            },
            .workspace_group => |ev| {
                ev.workspace_group.destroy();
            },
            .done => {
                self.dirty = true;
            },
            .finished => {
                self.workspace_mgr = null;
            },
        }
    }

    fn onWorkspace(
        handle: *ext.WorkspaceHandleV1,
        event: ext.WorkspaceHandleV1.Event,
        slot: *WorkspaceSlot,
    ) void {
        switch (event) {
            .id => |ev| {
                const text = std.mem.span(ev.id);
                const len = @min(text.len, slot.id_str.len - 1);
                @memcpy(slot.id_str[0..len], text[0..len]);
                slot.id_str[len] = 0;
                slot.id_len = @intCast(len);
            },
            .name => |ev| {
                const text = std.mem.span(ev.name);
                const len = @min(text.len, slot.name.len - 1);
                @memcpy(slot.name[0..len], text[0..len]);
                slot.name[len] = 0;
                slot.name_len = @intCast(len);
            },
            .state => |ev| {
                slot.active = ev.state.active;
                slot.urgent = ev.state.urgent;
                slot.hidden = ev.state.hidden;
            },
            .removed => {
                const tracker = slot.tracker;
                handle.destroy();
                slot.* = .{};
                tracker.dirty = true;
            },
            else => {},
        }
    }

    fn onToplevelManager(
        _: *zwlr.ForeignToplevelManagerV1,
        event: zwlr.ForeignToplevelManagerV1.Event,
        self: *WmTracker,
    ) void {
        switch (event) {
            .toplevel => |ev| {
                for (&self.toplevels) |*slot| {
                    if (slot.handle != null) continue;
                    const id = self.next_toplevel_id;
                    self.next_toplevel_id +%= 1;
                    if (self.next_toplevel_id == 0) self.next_toplevel_id = 1;
                    slot.* = .{ .tracker = self, .handle = ev.toplevel, .id = id };
                    ev.toplevel.setListener(*ToplevelSlot, onToplevel, slot);
                    return;
                }
                ev.toplevel.destroy();
            },
            .finished => {
                self.toplevel_mgr = null;
            },
        }
    }

    fn onToplevel(
        handle: *zwlr.ForeignToplevelHandleV1,
        event: zwlr.ForeignToplevelHandleV1.Event,
        slot: *ToplevelSlot,
    ) void {
        switch (event) {
            .title => |ev| {
                const text = std.mem.span(ev.title);
                const len = @min(text.len, slot.title.len - 1);
                @memcpy(slot.title[0..len], text[0..len]);
                slot.title[len] = 0;
                slot.title_len = @intCast(len);
            },
            .app_id => |ev| {
                const text = std.mem.span(ev.app_id);
                const len = @min(text.len, slot.app_id.len - 1);
                @memcpy(slot.app_id[0..len], text[0..len]);
                slot.app_id[len] = 0;
                slot.app_id_len = @intCast(len);
            },
            .state => |ev| {
                slot.activated = false;
                slot.fullscreen = false;
                slot.minimized = false;
                slot.maximized = false;
                const states = ev.state.slice(u32);
                for (states) |raw| {
                    if (raw == @backingInt(zwlr.ForeignToplevelHandleV1.State.activated)) {
                        slot.activated = true;
                    } else if (raw == @backingInt(zwlr.ForeignToplevelHandleV1.State.fullscreen)) {
                        slot.fullscreen = true;
                    } else if (raw == @backingInt(zwlr.ForeignToplevelHandleV1.State.minimized)) {
                        slot.minimized = true;
                    } else if (raw == @backingInt(zwlr.ForeignToplevelHandleV1.State.maximized)) {
                        slot.maximized = true;
                    }
                }
            },
            .done => {
                slot.tracker.dirty = true;
            },
            .closed => {
                const tracker = slot.tracker;
                handle.destroy();
                slot.* = .{};
                tracker.dirty = true;
            },
            else => {},
        }
    }
};

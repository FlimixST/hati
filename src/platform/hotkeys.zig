const std = @import("std");
const client = @import("wayland").client;
const hyprland = client.hyprland;
const xx = client.xx;
const xkb = @import("xkbcommon");

pub const slots_max: usize = 128;
pub const events_max: usize = 128;

pub const EventKind = enum {
    pressed,
    released,
    bound,
    denied,
    revoked,
};

pub const HotkeyEvent = struct {
    id: u32 = 0,
    kind: EventKind = .pressed,
    serial: u32 = 0,
    reason: []const u8 = "",
    message: [128]u8 = @splat(0),
    message_len: u8 = 0,

    pub fn messageSlice(self: *const HotkeyEvent) []const u8 {
        return self.message[0..self.message_len];
    }
};

pub const ParsedCombo = struct {
    keysym: u32,
    modifiers: xx.HotkeyManagerV1.Modifiers,
};

const SlotKind = enum {
    empty,
    hyprland,
    xx,
};

const HotkeySlot = struct {
    owner: *Hotkeys = undefined,
    id: u32 = 0,
    kind: SlotKind = .empty,
    hypr_handle: ?*hyprland.GlobalShortcutV1 = null,
    xx_handle: ?*xx.HotkeyV1 = null,
};

/// Client-side manager for global hotkeys over xx-hotkey-v1 and
/// hyprland-global-shortcuts-v1.
pub const Hotkeys = struct {
    hypr_mgr: ?*hyprland.GlobalShortcutsManagerV1 = null,
    xx_mgr: ?*xx.HotkeyManagerV1 = null,
    xx_app_id_sent: bool = false,
    slots: [slots_max]HotkeySlot = @splat(.{}),
    next_id: u32 = 1,
    events: [events_max]HotkeyEvent = @splat(.{}),
    event_count: usize = 0,
    dirty: bool = false,

    pub fn bindHyprlandManager(self: *Hotkeys, mgr: *hyprland.GlobalShortcutsManagerV1) void {
        if (self.hypr_mgr) |old| old.destroy();
        self.hypr_mgr = mgr;
    }

    pub fn bindXxManager(self: *Hotkeys, mgr: *xx.HotkeyManagerV1) void {
        if (self.xx_mgr) |old| old.destroy();
        self.xx_mgr = mgr;
        self.xx_app_id_sent = false;
    }

    pub fn hasHyprland(self: *const Hotkeys) bool {
        return self.hypr_mgr != null;
    }

    pub fn hasXx(self: *const Hotkeys) bool {
        return self.xx_mgr != null;
    }

    pub fn available(self: *const Hotkeys) bool {
        return self.hypr_mgr != null or self.xx_mgr != null;
    }

    pub fn clearAll(self: *Hotkeys) void {
        for (&self.slots) |*slot| {
            destroySlot(slot);
        }
        self.event_count = 0;
        self.dirty = false;
    }

    pub fn deinit(self: *Hotkeys) void {
        self.clearAll();
        if (self.hypr_mgr) |mgr| {
            mgr.destroy();
            self.hypr_mgr = null;
        }
        if (self.xx_mgr) |mgr| {
            mgr.destroy();
            self.xx_mgr = null;
        }
        self.xx_app_id_sent = false;
    }

    pub fn drainEvents(self: *Hotkeys, out: *[events_max]HotkeyEvent) usize {
        const count = self.event_count;
        if (count > 0) {
            @memcpy(out[0..count], self.events[0..count]);
            self.event_count = 0;
        }
        self.dirty = false;
        return count;
    }

    pub fn registerShortcut(
        self: *Hotkeys,
        shortcut_id: []const u8,
        app_id: []const u8,
        description: []const u8,
        trigger_description: []const u8,
    ) !u32 {
        const mgr = self.hypr_mgr orelse return error.ProtocolUnavailable;
        if (shortcut_id.len == 0 or app_id.len == 0) return error.InvalidArguments;
        const slot = self.allocSlot() orelse return error.TooManyHotkeys;

        var id_buf: [128]u8 = undefined;
        var app_buf: [128]u8 = undefined;
        var desc_buf: [256]u8 = undefined;
        var trig_buf: [128]u8 = undefined;

        const id_z = copyZ(&id_buf, shortcut_id) orelse return error.StringTooLong;
        const app_z = copyZ(&app_buf, app_id) orelse return error.StringTooLong;
        const desc_z = copyZ(&desc_buf, description) orelse return error.StringTooLong;
        const trig_z = copyZ(&trig_buf, trigger_description) orelse return error.StringTooLong;

        const handle = try mgr.registerShortcut(id_z, app_z, desc_z, trig_z);
        const uid = self.allocId();
        slot.* = .{
            .owner = self,
            .id = uid,
            .kind = .hyprland,
            .hypr_handle = handle,
        };
        handle.setListener(*HotkeySlot, onHyprlandShortcut, slot);
        return uid;
    }

    pub fn registerXxKey(
        self: *Hotkeys,
        keysym: u32,
        modifiers: xx.HotkeyManagerV1.Modifiers,
        description: []const u8,
        app_id: []const u8,
    ) !u32 {
        if (keysym == 0) return error.InvalidTrigger;
        return self.registerXxCommon(.{ .key = .{ .keysym = keysym, .modifiers = modifiers } }, description, app_id);
    }

    pub fn registerXxButton(
        self: *Hotkeys,
        button: u32,
        modifiers: xx.HotkeyManagerV1.Modifiers,
        description: []const u8,
        app_id: []const u8,
    ) !u32 {
        if (button == 0) return error.InvalidTrigger;
        return self.registerXxCommon(.{ .button = .{ .button = button, .modifiers = modifiers } }, description, app_id);
    }

    const XxTrigger = union(enum) {
        key: struct { keysym: u32, modifiers: xx.HotkeyManagerV1.Modifiers },
        button: struct { button: u32, modifiers: xx.HotkeyManagerV1.Modifiers },
    };

    fn registerXxCommon(
        self: *Hotkeys,
        trigger: XxTrigger,
        description: []const u8,
        app_id: []const u8,
    ) !u32 {
        const mgr = self.xx_mgr orelse return error.ProtocolUnavailable;
        const slot = self.allocSlot() orelse return error.TooManyHotkeys;

        // xx_hotkey_manager_v1.set_app_id may only be sent once before the first commit.
        if (!self.xx_app_id_sent and app_id.len > 0) {
            var app_buf: [128]u8 = undefined;
            if (copyZ(&app_buf, app_id)) |app_z| {
                mgr.setAppId(app_z);
                self.xx_app_id_sent = true;
            }
        }

        const handle = try mgr.createHotkey();
        const uid = self.allocId();
        slot.* = .{
            .owner = self,
            .id = uid,
            .kind = .xx,
            .xx_handle = handle,
        };
        handle.setListener(*HotkeySlot, onXxHotkey, slot);

        if (description.len > 0) {
            var desc_buf: [256]u8 = undefined;
            if (copyZ(&desc_buf, description)) |desc_z| {
                handle.setDescription(desc_z);
            }
        }
        switch (trigger) {
            .key => |k| handle.setKeyTrigger(k.keysym, k.modifiers),
            .button => |b| handle.setButtonTrigger(b.button, b.modifiers),
        }
        handle.commit();
        self.xx_app_id_sent = true;
        return uid;
    }

    pub fn unregister(self: *Hotkeys, id: u32) bool {
        if (id == 0) return false;
        for (&self.slots) |*slot| {
            if (slot.kind == .empty or slot.id != id) continue;
            destroySlot(slot);
            return true;
        }
        return false;
    }

    fn allocId(self: *Hotkeys) u32 {
        const id = self.next_id;
        self.next_id +%= 1;
        if (self.next_id == 0) self.next_id = 1;
        return id;
    }

    fn allocSlot(self: *Hotkeys) ?*HotkeySlot {
        for (&self.slots) |*slot| {
            if (slot.kind == .empty) return slot;
        }
        return null;
    }

    fn pushEvent(self: *Hotkeys, ev: HotkeyEvent) void {
        if (self.event_count >= events_max) return;
        self.events[self.event_count] = ev;
        self.event_count += 1;
        self.dirty = true;
    }

    fn destroySlot(slot: *HotkeySlot) void {
        if (slot.hypr_handle) |h| {
            h.destroy();
            slot.hypr_handle = null;
        }
        if (slot.xx_handle) |h| {
            h.destroy();
            slot.xx_handle = null;
        }
        slot.* = .{};
    }

    fn onHyprlandShortcut(
        _: *hyprland.GlobalShortcutV1,
        event: hyprland.GlobalShortcutV1.Event,
        slot: *HotkeySlot,
    ) void {
        if (slot.kind != .hyprland) return;
        switch (event) {
            .pressed => slot.owner.pushEvent(.{
                .id = slot.id,
                .kind = .pressed,
            }),
            .released => slot.owner.pushEvent(.{
                .id = slot.id,
                .kind = .released,
            }),
        }
    }

    fn onXxHotkey(
        _: *xx.HotkeyV1,
        event: xx.HotkeyV1.Event,
        slot: *HotkeySlot,
    ) void {
        if (slot.kind != .xx) return;
        switch (event) {
            .bound => slot.owner.pushEvent(.{
                .id = slot.id,
                .kind = .bound,
            }),
            .denied => |ev| {
                var out: HotkeyEvent = .{
                    .id = slot.id,
                    .kind = .denied,
                    .reason = switch (ev.reason) {
                        .already_bound => "already_bound",
                        .not_permitted => "not_permitted",
                        _ => "denied",
                    },
                };
                copyMessage(&out, std.mem.span(ev.message));
                slot.owner.pushEvent(out);
            },
            .revoked => |ev| {
                var out: HotkeyEvent = .{
                    .id = slot.id,
                    .kind = .revoked,
                };
                copyMessage(&out, std.mem.span(ev.message));
                slot.owner.pushEvent(out);
            },
            .triggered => |ev| slot.owner.pushEvent(.{
                .id = slot.id,
                .kind = .pressed,
                .serial = ev.serial,
            }),
            .released => |ev| slot.owner.pushEvent(.{
                .id = slot.id,
                .kind = .released,
                .serial = ev.serial,
            }),
        }
    }
};

pub fn parseCombo(spec: []const u8) ?ParsedCombo {
    if (spec.len == 0) return null;
    var mods: xx.HotkeyManagerV1.Modifiers = .{};
    var key_token: []const u8 = "";

    var it = std.mem.splitScalar(u8, spec, '+');
    while (it.next()) |raw| {
        const part = std.mem.trim(u8, raw, " \t");
        if (part.len == 0) continue;
        if (std.ascii.eqlIgnoreCase(part, "shift")) {
            mods.shift = true;
        } else if (std.ascii.eqlIgnoreCase(part, "ctrl") or std.ascii.eqlIgnoreCase(part, "control")) {
            mods.ctrl = true;
        } else if (std.ascii.eqlIgnoreCase(part, "alt") or std.ascii.eqlIgnoreCase(part, "mod1")) {
            mods.alt = true;
        } else if (std.ascii.eqlIgnoreCase(part, "super") or
            std.ascii.eqlIgnoreCase(part, "logo") or
            std.ascii.eqlIgnoreCase(part, "meta") or
            std.ascii.eqlIgnoreCase(part, "mod4"))
        {
            mods.super = true;
        } else {
            key_token = part;
        }
    }

    if (key_token.len == 0) return null;
    const keysym = parseKeysym(key_token) orelse return null;
    return .{ .keysym = keysym, .modifiers = mods };
}

pub fn parseKeysym(name: []const u8) ?u32 {
    if (name.len == 0 or name.len >= 64) return null;
    var buf: [64]u8 = undefined;
    const z = copyZ(&buf, name) orelse return null;
    const sym = xkb.Keysym.fromName(z, .case_insensitive);
    const raw: u32 = @backingInt(sym);
    if (raw == 0) return null;
    // xx-hotkey-v1 expects unshifted lowercase keysyms for ASCII letters.
    if (raw >= 'A' and raw <= 'Z') return raw + ('a' - 'A');
    return raw;
}

fn copyZ(buf: []u8, text: []const u8) ?[*:0]const u8 {
    if (text.len >= buf.len) return null;
    if (std.mem.findScalar(u8, text, 0) != null) return null;
    @memcpy(buf[0..text.len], text);
    buf[text.len] = 0;
    return @ptrCast(buf.ptr);
}

fn copyMessage(out: *HotkeyEvent, text: []const u8) void {
    const len = @min(text.len, out.message.len);
    @memcpy(out.message[0..len], text[0..len]);
    out.message_len = @intCast(len);
}

test "parseCombo parses modifiers and keysyms" {
    const c1 = parseCombo("Super+Space").?;
    try std.testing.expect(c1.modifiers.super);
    try std.testing.expect(!c1.modifiers.ctrl);
    try std.testing.expectEqual(@as(u32, 0x0020), c1.keysym);

    const c2 = parseCombo("Ctrl+Shift+A").?;
    try std.testing.expect(c2.modifiers.ctrl);
    try std.testing.expect(c2.modifiers.shift);
    try std.testing.expectEqual(@as(u32, 'a'), c2.keysym);

    try std.testing.expect(parseCombo("") == null);
    try std.testing.expect(parseCombo("Super+") == null);
}

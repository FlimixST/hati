const std = @import("std");
const linux = std.os.linux;

const drain_iterations_max: usize = 32;
const event_buf_bytes: usize = 4096;

/// Non-blocking Linux inotify wrapper for file and directory change notifications.
pub const Inotify = struct {
    fd: c_int = -1,

    pub fn init() !Inotify {
        const flags = linux.IN.NONBLOCK | linux.IN.CLOEXEC;
        const rc = linux.inotify_init1(flags);
        if (linux.errno(rc) != .SUCCESS) return error.InotifyInitFailed;
        return .{ .fd = @intCast(rc) };
    }

    pub fn deinit(self: *Inotify) void {
        if (self.fd >= 0) {
            _ = linux.close(self.fd);
            self.fd = -1;
        }
    }

    pub fn addDir(self: *const Inotify, path: []const u8) !i32 {
        std.debug.assert(self.fd >= 0);
        if (path.len == 0 or path.len >= 4096) return error.InvalidPath;
        if (std.mem.findScalar(u8, path, 0) != null) return error.InvalidPath;

        var buf: [4096]u8 = undefined;
        @memcpy(buf[0..path.len], path);
        buf[path.len] = 0;

        const mask: u32 = linux.IN.CLOSE_WRITE |
            linux.IN.MOVED_TO |
            linux.IN.CREATE |
            linux.IN.DELETE |
            linux.IN.MODIFY;
        const rc = linux.inotify_add_watch(self.fd, @ptrCast(&buf), mask);
        if (linux.errno(rc) != .SUCCESS) return error.InotifyWatchFailed;
        return @intCast(rc);
    }

    pub fn removeWatch(self: *const Inotify, wd: i32) void {
        if (self.fd < 0 or wd < 0) return;
        _ = linux.inotify_rm_watch(self.fd, wd);
    }

    pub fn drain(
        self: *const Inotify,
        ctx: anytype,
        comptime callback: fn (@TypeOf(ctx), i32, []const u8) void,
    ) void {
        if (self.fd < 0) return;
        var buf: [event_buf_bytes]u8 align(@alignOf(linux.inotify_event)) = undefined;
        const header_size = @sizeOf(linux.inotify_event);

        for (0..drain_iterations_max) |_| {
            const rc = linux.read(self.fd, &buf, buf.len);
            const err = linux.errno(rc);
            if (err == .INTR) continue;
            if (err == .AGAIN or rc == 0) return;
            if (err != .SUCCESS) return;

            const total: usize = @intCast(rc);
            var offset: usize = 0;
            while (offset + header_size <= total) {
                const ev: *const linux.inotify_event = @ptrCast(@alignCast(&buf[offset]));
                const name_start = offset + header_size;
                const name_end = name_start + ev.len;
                if (name_end > total) break;

                var name: []const u8 = "";
                if (ev.len > 0) {
                    const raw = buf[name_start..name_end];
                    const nul = std.mem.findScalar(u8, raw, 0) orelse raw.len;
                    name = raw[0..nul];
                }
                callback(ctx, ev.wd, name);
                offset = name_end;
            }
        }
    }
};

test "inotify initializes and watches /tmp" {
    var watcher = try Inotify.init();
    defer watcher.deinit();
    const wd = try watcher.addDir("/tmp");
    try std.testing.expect(wd >= 0);
}

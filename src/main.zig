const std = @import("std");
const app = @import("app.zig");
const rt_mod = @import("runtime/runtime.zig");

const usage =
    \\Usage:
    \\  hati [options] [script.luau]
    \\  hati check <script.luau>
    \\
    \\Options:
    \\  --no-reload    Disable automatic reload on .luau file changes
    \\  -V, --version  Print version
    \\  -h, --help     Print this help
    \\
    \\If no script is given, hati loads $XDG_CONFIG_HOME/hati/init.luau
    \\or ~/.config/hati/init.luau.
    \\
;

pub fn main(init: std.process.Init) !void {
    const args = try init.minimal.args.toSlice(init.arena.allocator());
    const arena = init.arena.allocator();

    var check_only = false;
    var hot_reload = true;
    var script_arg: ?[]const u8 = null;

    var i: usize = 1;
    while (i < args.len) : (i += 1) {
        const arg = args[i];
        if (std.mem.eql(u8, arg, "-h") or std.mem.eql(u8, arg, "--help")) {
            try std.Io.File.stdout().writeStreamingAll(init.io, usage);
            return;
        }
        if (std.mem.eql(u8, arg, "-V") or std.mem.eql(u8, arg, "--version")) {
            try std.Io.File.stdout().writeStreamingAll(init.io, "hati " ++ rt_mod.version ++ "\n");
            return;
        }
        if (std.mem.eql(u8, arg, "--no-reload")) {
            hot_reload = false;
            continue;
        }
        if (std.mem.eql(u8, arg, "check") and script_arg == null and !check_only) {
            check_only = true;
            continue;
        }
        if (std.mem.eql(u8, arg, "run") and script_arg == null and !check_only) {
            continue;
        }
        if (std.mem.startsWith(u8, arg, "-") or script_arg != null) {
            try std.Io.File.stderr().writeStreamingAll(init.io, usage);
            return error.InvalidArguments;
        }
        script_arg = arg;
    }

    const script_path = script_arg orelse (try defaultConfigPath(arena)) orelse {
        try std.Io.File.stderr().writeStreamingAll(
            init.io,
            "No script specified and HOME/XDG_CONFIG_HOME is unset.\n" ++ usage,
        );
        return error.InvalidArguments;
    };

    if (check_only) {
        try app.checkScript(init.gpa, init.io, script_path);
        try std.Io.File.stdout().writeStreamingAll(init.io, "OK\n");
        return;
    }

    try app.run(init.gpa, init.io, .{
        .script_path = script_path,
        .hot_reload = hot_reload,
    });
}

fn defaultConfigPath(arena: std.mem.Allocator) !?[]const u8 {
    if (std.c.getenv("XDG_CONFIG_HOME")) |xdg_raw| {
        const xdg = std.mem.span(xdg_raw);
        if (xdg.len > 0) {
            return try std.fs.path.join(arena, &.{ xdg, "hati", "init.luau" });
        }
    }
    if (std.c.getenv("HOME")) |home_raw| {
        const home = std.mem.span(home_raw);
        if (home.len > 0) {
            return try std.fs.path.join(arena, &.{ home, ".config", "hati", "init.luau" });
        }
    }
    return null;
}

test {
    _ = @import("sys/inotify.zig");
    _ = @import("gpu/palette.zig");
    _ = @import("runtime/loop.zig");
    _ = @import("runtime/runtime.zig");
    _ = @import("platform/window.zig");
    _ = @import("platform/hotkeys.zig");
    _ = @import("platform/dmabuf.zig");
    _ = @import("platform/capture.zig");
    _ = @import("ui/handle.zig");
    _ = @import("services/audio.zig");
    _ = @import("services/fs.zig");
}

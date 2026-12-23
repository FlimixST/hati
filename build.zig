const std = @import("std");
const Translator = @import("translate_c").Translator;

pub fn build(b: *std.Build) !void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});

    const luau = b.dependency("luau", .{});
    const yoga = b.dependency("yoga", .{});
    const translator = b.dependency("translate_c", .{ .optimize = .fast });
    const xkbcommon = b.dependency("xkbcommon", .{}).module("xkbcommon");
    const z3d = b.dependency("z3d", .{ .target = target, .optimize = optimize });

    const native: Translator = .init(translator, .{
        .name = "native",
        .c_source_file = b.path("src/ffi/native.h"),
        .target = target,
        .optimize = optimize,
        .func_bodies = false,
    });
    native.addIncludePath(luau.path("VM/include"));
    native.addIncludePath(luau.path("Compiler/include"));

    const sd_bus: Translator = .init(translator, .{
        .name = "sd_bus",
        .c_source_file = b.path("src/ffi/sd_bus.h"),
        .target = target,
        .optimize = optimize,
        .func_bodies = false,
        .link_system_libs = &.{
            .{ .name = "libsystemd", .options = .{ .use_pkg_config = .force } },
        },
    });

    const yoga_c: Translator = .init(translator, .{
        .name = "yoga",
        .c_source_file = b.path("src/ffi/yoga.h"),
        .target = target,
        .optimize = optimize,
        .func_bodies = false,
    });
    yoga_c.addIncludePath(yoga.path(""));

    const luau_lib = try luauLibrary(b, luau, target, optimize);
    const yoga_lib = try yogaLibrary(b, yoga, target, optimize);

    const root = b.createModule(.{
        .root_source_file = b.path("src/main.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = true,
        .imports = &.{
            .{ .name = "wayland", .module = waylandModule(b, target) },
            .{ .name = "native", .module = native.mod },
            .{ .name = "sd_bus", .module = sd_bus.mod },
            .{ .name = "yoga", .module = yoga_c.mod },
            .{ .name = "z3d", .module = z3d.module("z3d") },
            .{ .name = "xkbcommon", .module = xkbcommon },
        },
    });

    root.linkLibrary(luau_lib);
    root.linkLibrary(yoga_lib);
    root.linkSystemLibrary("wayland-client", .{ .use_pkg_config = .force });
    root.linkSystemLibrary("xkbcommon", .{ .use_pkg_config = .force });
    root.linkSystemLibrary("fontconfig", .{ .use_pkg_config = .force });
    root.linkSystemLibrary("gbm", .{ .use_pkg_config = .force });
    root.linkSystemLibrary("libdrm", .{ .use_pkg_config = .force });
    // Zig's pkg-config parser rejects compiler flags inside libpipewire's .pc file.
    root.addSystemIncludePath(.{ .cwd_relative = "/usr/include/pipewire-0.3" });
    root.addSystemIncludePath(.{ .cwd_relative = "/usr/include/spa-0.2" });
    root.linkSystemLibrary("pipewire-0.3", .{ .use_pkg_config = .no });
    root.addCSourceFile(.{
        .file = b.path("src/ffi/pw_shim.c"),
        .flags = &.{
            "-std=gnu11",
            "-Wall",
            "-Wextra",
            "-fno-strict-aliasing",
            "-fno-strict-overflow",
        },
    });
    root.addIncludePath(luau.path("VM/include"));
    root.addIncludePath(luau.path("Compiler/include"));
    root.addRPath(b.path("zig-out/lib"));
    root.linkSystemLibrary("dl", .{});
    root.linkSystemLibrary("pthread", .{});
    root.linkSystemLibrary("m", .{});
    root.linkSystemLibrary("z", .{});

    const exe = b.addExecutable(.{ .name = "hati", .root_module = root });
    b.installArtifact(exe);

    const run = b.addRunArtifact(exe);
    run.addPassthruArgs();
    b.step("run", "Run a Luau shell").dependOn(&run.step);

    const tests = b.addTest(.{
        .root_module = root,
        .use_llvm = true,
    });
    b.step("test", "Run hati tests").dependOn(&b.addRunArtifact(tests).step);

    const fmt = b.addFmt(.{
        .paths = b.pathList(&.{ "src", "build.zig", "build.zig.zon" }),
    });
    b.step("fmt", "Format Zig sources").dependOn(&fmt.step);
}

fn yogaLibrary(
    b: *std.Build,
    dependency: *std.Build.Dependency,
    target: std.Build.ResolvedTarget,
    optimize: std.lang.Optimize,
) !*std.Build.Step.Compile {
    const module = b.createModule(.{
        .target = target,
        .optimize = optimize,
        .link_libc = true,
        .link_libcpp = true,
    });
    module.addIncludePath(dependency.path(""));
    const io = b.graph.io;
    const source = "yoga";
    b.dependOnDirectoryContents(dependency.path(source));
    var directory = try dependency.builder.root.openDir(io, source, .{ .iterate = true });
    defer directory.close(io);
    var walker = try directory.walk(b.allocator);
    defer walker.deinit();
    var files: std.ArrayList([]const u8) = .empty;
    while (try walker.next(io)) |entry| {
        if (entry.kind != .file or !std.mem.endsWith(u8, entry.basename, ".cpp")) continue;
        try files.append(b.allocator, b.dupe(entry.path));
    }
    std.mem.sort([]const u8, files.items, {}, sourceNameLessThan);
    module.addCSourceFiles(.{
        .root = dependency.path(source),
        .files = files.items,
        .flags = &.{ "-std=c++20", "-fno-exceptions", "-fno-rtti" },
    });
    return b.addLibrary(.{ .name = "yoga", .linkage = .static, .root_module = module });
}

fn luauLibrary(
    b: *std.Build,
    dependency: *std.Build.Dependency,
    target: std.Build.ResolvedTarget,
    optimize: std.lang.Optimize,
) !*std.Build.Step.Compile {
    const module = b.createModule(.{
        .target = target,
        .optimize = optimize,
        .link_libcpp = true,
        .sanitize_c = .off,
    });
    const io = b.graph.io;
    for ([_][]const u8{ "Common", "Ast", "Bytecode", "Compiler", "VM" }) |part| {
        module.addIncludePath(dependency.path(b.fmt("{s}/include", .{part})));
        const source = b.fmt("{s}/src", .{part});
        const root = dependency.path(source);
        b.dependOnDirectoryContents(root);
        var directory = try dependency.builder.root.openDir(io, source, .{ .iterate = true });
        defer directory.close(io);
        var files: std.ArrayList([]const u8) = .empty;
        var entries = directory.iterate();
        while (try entries.next(io)) |entry| {
            if (entry.kind != .file or !std.mem.endsWith(u8, entry.name, ".cpp")) continue;
            try files.append(b.allocator, b.dupe(entry.name));
        }
        std.mem.sort([]const u8, files.items, {}, sourceNameLessThan);
        module.addCSourceFiles(.{
            .root = root,
            .files = files.items,
            .flags = &.{
                "-std=c++17",
                "-fno-math-errno",
                "-DLUA_USE_LONGJMP=1",
                "-DLUA_API=extern\"C\"",
                "-DLUACODE_API=extern\"C\"",
            },
        });
    }
    return b.addLibrary(.{ .name = "luau", .linkage = .static, .root_module = module });
}

fn sourceNameLessThan(_: void, left: []const u8, right: []const u8) bool {
    return std.mem.lessThan(u8, left, right);
}

fn waylandModule(b: *std.Build, target: std.Build.ResolvedTarget) *std.Build.Module {
    const dependency = b.dependency("wayland", .{});
    const scanner = b.addExecutable(.{
        .name = "zig-wayland-scanner",
        .root_module = b.createModule(.{
            .root_source_file = dependency.path("src/scanner.zig"),
            .target = b.graph.host,
        }),
    });
    const run = b.addRunArtifact(scanner);
    run.addArg("-o");
    const source = run.addOutputFileArg("wayland.zig");
    for ([_][]const u8{
        "protocols/wayland.xml",
        "protocols/viewporter.xml",
        "protocols/fractional-scale-v1.xml",
        "protocols/xdg-shell.xml",
        "protocols/tablet-v2.xml",
        "protocols/cursor-shape-v1.xml",
        "protocols/wlr-layer-shell-unstable-v1.xml",
        "protocols/ext-workspace-v1.xml",
        "protocols/ext-foreign-toplevel-list-v1.xml",
        "protocols/ext-image-capture-source-v1.xml",
        "protocols/ext-image-copy-capture-v1.xml",
        "protocols/linux-dmabuf-v1.xml",
        "protocols/wlr-foreign-toplevel-management-unstable-v1.xml",
        "protocols/hyprland-global-shortcuts-v1.xml",
        "protocols/xx-hotkey-v1.xml",
    }) |path| {
        run.addArg("-i");
        run.addFileArg(b.path(path));
    }
    for ([_][2][]const u8{
        .{ "wl_compositor", "4" },
        .{ "wl_shm", "1" },
        .{ "wl_output", "4" },
        .{ "wl_seat", "5" },
        .{ "wl_data_device_manager", "3" },
        .{ "wp_viewporter", "1" },
        .{ "wp_fractional_scale_manager_v1", "1" },
        .{ "wp_cursor_shape_manager_v1", "1" },
        .{ "xdg_wm_base", "1" },
        .{ "zwlr_layer_shell_v1", "4" },
        .{ "ext_workspace_manager_v1", "1" },
        .{ "ext_foreign_toplevel_list_v1", "1" },
        .{ "ext_foreign_toplevel_image_capture_source_manager_v1", "1" },
        .{ "ext_output_image_capture_source_manager_v1", "1" },
        .{ "ext_image_copy_capture_manager_v1", "1" },
        .{ "zwp_linux_dmabuf_v1", "4" },
        .{ "zwlr_foreign_toplevel_manager_v1", "3" },
        .{ "hyprland_global_shortcuts_manager_v1", "1" },
        .{ "xx_hotkey_manager_v1", "1" },
    }) |global| {
        run.addArgs(&.{ "-g", global[0], global[1] });
    }
    return b.createModule(.{ .root_source_file = source, .target = target });
}

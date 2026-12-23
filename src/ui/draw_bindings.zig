const std = @import("std");
const c = @import("native");
const z3d = @import("z3d");
const vm = @import("../runtime/vm.zig");
const assets_mod = @import("../gpu/assets.zig");
const png = @import("../gpu/png.zig");
const manager_mod = @import("manager.zig");
const WindowId = @import("handle.zig").WindowId;
const WindowManager = manager_mod.WindowManager;
const UiWindow = manager_mod.UiWindow;

const offscreen_handle: i32 = -1;

pub const entries = [_]vm.FnEntry{
    .{ .name = "window_rect", .func = luaWindowRect },
    .{ .name = "window_shadow", .func = luaWindowShadow },
    .{ .name = "window_gradient", .func = luaWindowGradient },
    .{ .name = "window_text", .func = luaWindowText },
    .{ .name = "window_svg", .func = luaWindowSvg },
    .{ .name = "window_image", .func = luaWindowImage },
    .{ .name = "window_preview", .func = luaWindowPreview },
    .{ .name = "window_push_clip", .func = luaWindowPushClip },
    .{ .name = "window_pop_clip", .func = luaWindowPopClip },
    .{ .name = "window_clear", .func = luaWindowClear },
    .{ .name = "window_paint", .func = luaWindowPaint },
    .{ .name = "ui_load_font", .func = luaLoadFont },
    .{ .name = "ui_measure_text", .func = luaMeasureText },
    .{ .name = "ui_extract_seed", .func = luaExtractSeed },
    .{ .name = "ui_register_pixmap", .func = luaRegisterPixmap },
    .{ .name = "ui_unregister_pixmap", .func = luaUnregisterPixmap },
    .{ .name = "ui_capture_output", .func = luaCaptureOutput },
    .{ .name = "ui_mosaic_pixmap", .func = luaMosaicPixmap },
    .{ .name = "ui_offscreen_begin", .func = luaOffscreenBegin },
    .{ .name = "ui_offscreen_export", .func = luaOffscreenExport },
    .{ .name = "ui_offscreen_cancel", .func = luaOffscreenCancel },
};

const DrawTarget = struct {
    dl: *z3d.ui.UiDrawList,
    scale: f32,
    window_index: ?usize = null,
};

fn resolveWindow(mgr: *WindowManager, lua: vm.State, arg: c_int) ?*UiWindow {
    const raw = vm.intArg(lua, arg, std.math.minInt(i32), std.math.maxInt(i32)) orelse return null;
    return mgr.resolveRaw(raw);
}

fn resolveDrawTarget(mgr: *WindowManager, lua: vm.State, arg: c_int) ?DrawTarget {
    const raw = vm.intArg(lua, arg, std.math.minInt(i32), std.math.maxInt(i32)) orelse return null;
    if (raw == offscreen_handle) {
        const dl = &(mgr.offscreen_dl orelse return null);
        return .{ .dl = dl, .scale = mgr.offscreen_scale, .window_index = null };
    }
    const id = WindowId.decode(raw) orelse return null;
    const win = mgr.resolve(id) orelse return null;
    const dl = &(win.draw_list orelse return null);
    return .{ .dl = dl, .scale = win.scaleFactor(), .window_index = id.index };
}

fn rgbaNorm(r: f64, g: f64, b: f64, a: f64) [4]f32 {
    return .{
        @floatCast(std.math.clamp(r / 255.0, 0.0, 1.0)),
        @floatCast(std.math.clamp(g / 255.0, 0.0, 1.0)),
        @floatCast(std.math.clamp(b / 255.0, 0.0, 1.0)),
        @floatCast(std.math.clamp(a / 255.0, 0.0, 1.0)),
    };
}

fn readRadii(lua: vm.State, index: c_int, scale: f32) [4]f32 {
    if (c.lua_type(lua, index) == c.LUA_TTABLE) {
        var out: [4]f32 = .{ 0, 0, 0, 0 };
        for (0..4) |i| {
            _ = c.lua_rawgeti(lua, index, @intCast(i + 1));
            out[i] = @as(f32, @floatCast(vm.numArg(lua, -1) orelse 0.0)) * scale;
            vm.pop(lua);
        }
        return out;
    }
    const r: f32 = @as(f32, @floatCast(vm.numArg(lua, index) orelse 0.0)) * scale;
    return .{ r, r, r, r };
}

fn luaWindowRect(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const r = vm.numArg(lua, 6) orelse return vm.failure(lua, "invalid color");
    const g = vm.numArg(lua, 7) orelse return vm.failure(lua, "invalid color");
    const b = vm.numArg(lua, 8) orelse return vm.failure(lua, "invalid color");
    const a = vm.numArg(lua, 9) orelse 255.0;
    const radii = readRadii(lua, 10, s);
    const bw: f32 = @floatCast(vm.numArg(lua, 11) orelse 0.0);
    const br = vm.numArg(lua, 12) orelse 0.0;
    const bg = vm.numArg(lua, 13) orelse 0.0;
    const bb = vm.numArg(lua, 14) orelse 0.0;
    const ba = vm.numArg(lua, 15) orelse 0.0;
    dl.addRect(.{
        .x = x * s,
        .y = y * s,
        .w = w * s,
        .h = h * s,
        .color = rgbaNorm(r, g, b, a),
        .radii = radii,
        .border_width = bw * s,
        .border_color = rgbaNorm(br, bg, bb, ba),
    }) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowShadow(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const radii = readRadii(lua, 6, s);
    const blur: f32 = @floatCast(vm.numArg(lua, 7) orelse 12.0);
    const spread: f32 = @floatCast(vm.numArg(lua, 8) orelse 0.0);
    const r = vm.numArg(lua, 9) orelse 0.0;
    const g = vm.numArg(lua, 10) orelse 0.0;
    const b = vm.numArg(lua, 11) orelse 0.0;
    const a = vm.numArg(lua, 12) orelse 90.0;
    dl.addShadow(.{
        .x = x * s,
        .y = y * s,
        .w = w * s,
        .h = h * s,
        .color = rgbaNorm(r, g, b, a),
        .radii = radii,
        .blur = blur * s,
        .spread = spread * s,
    }) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowGradient(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const r0 = vm.numArg(lua, 6) orelse 0.0;
    const g0 = vm.numArg(lua, 7) orelse 0.0;
    const b0 = vm.numArg(lua, 8) orelse 0.0;
    const a0 = vm.numArg(lua, 9) orelse 255.0;
    const r1 = vm.numArg(lua, 10) orelse 0.0;
    const g1 = vm.numArg(lua, 11) orelse 0.0;
    const b1 = vm.numArg(lua, 12) orelse 0.0;
    const a1 = vm.numArg(lua, 13) orelse 255.0;
    const angle: f32 = @floatCast(vm.numArg(lua, 14) orelse 0.0);
    const radial = c.lua_toboolean(lua, 15) != 0;
    const radii = readRadii(lua, 16, s);
    dl.addGradient(.{
        .x = x * s,
        .y = y * s,
        .w = w * s,
        .h = h * s,
        .start_color = rgbaNorm(r0, g0, b0, a0),
        .end_color = rgbaNorm(r1, g1, b1, a1),
        .angle_rad = angle,
        .radial = radial,
        .radii = radii,
    }) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowText(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const value = vm.bytes(lua, 4) orelse return vm.failure(lua, "expected text");
    const size: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid size"));
    const r = vm.numArg(lua, 6) orelse return vm.failure(lua, "invalid color");
    const g = vm.numArg(lua, 7) orelse return vm.failure(lua, "invalid color");
    const b = vm.numArg(lua, 8) orelse return vm.failure(lua, "invalid color");
    const a = vm.numArg(lua, 9) orelse 255.0;
    const font_opt = vm.bytes(lua, 10);

    const fonts = mgr.assets.ensureFonts() catch |err| return vm.failure(lua, @errorName(err));
    const svgs = mgr.assets.ensureSvgs() catch null;
    const font_id = mgr.assets.resolveFont(font_opt) orelse {
        c.lua_pushboolean(lua, 1);
        return 1;
    };
    const px_size: u16 = @intFromFloat(std.math.clamp(@round(size * s), 4.0, 512.0));
    _ = dl.addTextWithEmoji(
        fonts,
        svgs,
        font_id,
        px_size,
        .{ x * s, y * s },
        value,
        rgbaNorm(r, g, b, a),
    ) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn parseViewBoxSize(src: []const u8) ?[2]u16 {
    const marker = "viewBox=\"";
    const start_idx = std.mem.indexOf(u8, src, marker) orelse return null;
    const rest = src[start_idx + marker.len ..];
    const end_idx = std.mem.indexOfScalar(u8, rest, '"') orelse return null;
    var it = std.mem.tokenizeAny(u8, rest[0..end_idx], " ,\t\r\n");
    _ = it.next() orelse return null;
    _ = it.next() orelse return null;
    const w_str = it.next() orelse return null;
    const h_str = it.next() orelse return null;
    const w = std.fmt.parseFloat(f32, w_str) catch return null;
    const h = std.fmt.parseFloat(f32, h_str) catch return null;
    if (w <= 0 or h <= 0) return null;
    return .{
        @intFromFloat(std.math.clamp(@ceil(w), 1.0, 1024.0)),
        @intFromFloat(std.math.clamp(@ceil(h), 1.0, 1024.0)),
    };
}

fn addInlineSvg(
    dl: *z3d.ui.UiDrawList,
    svgs: *z3d.ui.SvgCache,
    src: []const u8,
    desc: z3d.ui.IconDesc,
) !void {
    const rw: u16, const rh: u16 = if (desc.w > 64.0 or desc.h > 64.0) blk: {
        if (parseViewBoxSize(src)) |vb| {
            if (vb[0] > 64 or vb[1] > 64) break :blk .{ vb[0], vb[1] };
        }
        break :blk .{
            @intFromFloat(std.math.clamp(@ceil(desc.w), 1.0, 1024.0)),
            @intFromFloat(std.math.clamp(@ceil(desc.h), 1.0, 1024.0)),
        };
    } else .{
        @intFromFloat(std.math.clamp(@ceil(desc.w), 1.0, 1024.0)),
        @intFromFloat(std.math.clamp(@ceil(desc.h), 1.0, 1024.0)),
    };
    const region = try svgs.getOrRasterizeMemory(src, rw, rh);
    try dl.addIconRegion(region, desc);
}

fn luaWindowSvg(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const src = vm.bytes(lua, 6) orelse return vm.failure(lua, "expected svg source");
    const r = vm.numArg(lua, 7) orelse 255.0;
    const g = vm.numArg(lua, 8) orelse 255.0;
    const b = vm.numArg(lua, 9) orelse 255.0;
    const a = vm.numArg(lua, 10) orelse 255.0;
    const radii = readRadii(lua, 11, s);

    const svgs = mgr.assets.ensureSvgs() catch |err| return vm.failure(lua, @errorName(err));
    const desc: z3d.ui.IconDesc = .{
        .x = x * s,
        .y = y * s,
        .w = w * s,
        .h = h * s,
        .tint = rgbaNorm(r, g, b, a),
        .radii = radii,
    };
    const trimmed = std.mem.trimStart(u8, src, " \t\r\n");
    const is_inline = std.mem.startsWith(u8, trimmed, "<");
    const first_res = if (is_inline)
        addInlineSvg(dl, svgs, src, desc)
    else
        dl.addSvgFile(svgs, src, desc);
    first_res catch |err| switch (err) {
        error.AtlasFull => {
            mgr.assets.clearSvgs();
            mgr.svg_atlas_reset = true;
            const retry_res = if (is_inline)
                addInlineSvg(dl, svgs, src, desc)
            else
                dl.addSvgFile(svgs, src, desc);
            retry_res catch |retry_err| return vm.failure(lua, @errorName(retry_err));
        },
        else => return vm.failure(lua, @errorName(err)),
    };
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowImage(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const path = vm.bytes(lua, 6) orelse return vm.failure(lua, "expected image path");
    const radii = readRadii(lua, 7, s);
    const r = vm.numArg(lua, 8) orelse 255.0;
    const g = vm.numArg(lua, 9) orelse 255.0;
    const b = vm.numArg(lua, 10) orelse 255.0;
    const a = vm.numArg(lua, 11) orelse 255.0;
    const fit_opt = vm.bytes(lua, 12);

    const req_max: u32 = @intFromFloat(@min(@max(1.0, @max(w * s, h * s)), 8192.0));
    var dx = x * s;
    var dy = y * s;
    var dw = w * s;
    var dh = h * s;

    if (mgr.wayland_display == null) {
        c.lua_pushboolean(lua, 0);
        return 1;
    }

    const acquired = if (std.mem.startsWith(u8, path, assets_mod.pixmap_uri_prefix)) blk: {
        const dev = (mgr.compositor.ensureDevice() catch null) orelse {
            c.lua_pushboolean(lua, 0);
            return 1;
        };
        break :blk mgr.assets.acquirePixmapGpu(dev, path);
    } else mgr.assets.acquireImageGpu(path, req_max);

    switch (acquired) {
        .ready => |tex| {
            var uv: [4]f32 = .{ 0, 0, 1, 1 };
            applyFitUv(fit_opt, tex.width, tex.height, &uv, &dx, &dy, &dw, &dh);
            dl.addExternalTexture(
                @ptrCast(tex.view),
                uv,
                .{
                    .x = dx,
                    .y = dy,
                    .w = dw,
                    .h = dh,
                    .tint = rgbaNorm(r, g, b, a),
                    .radii = radii,
                },
                false,
            ) catch |err| return vm.failure(lua, @errorName(err));
            c.lua_pushboolean(lua, 1);
            return 1;
        },
        .loading => {
            c.lua_pushboolean(lua, 0);
            vm.pushString(lua, "loading");
            return 2;
        },
        .failed => {
            c.lua_pushboolean(lua, 0);
            return 1;
        },
    }
}

fn luaWindowPreview(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const conn = mgr.wayland_conn orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };

    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const win_id = vm.bytes(lua, 6) orelse "";
    const app_id = vm.bytes(lua, 7) orelse "";
    const title = vm.bytes(lua, 8) orelse "";
    const radii = readRadii(lua, 9, s);
    const r = vm.numArg(lua, 10) orelse 255.0;
    const g = vm.numArg(lua, 11) orelse 255.0;
    const b = vm.numArg(lua, 12) orelse 255.0;
    const a = vm.numArg(lua, 13) orelse 255.0;
    const fit_opt = vm.bytes(lua, 14);

    const slot = conn.capture.findSlot(win_id, app_id, title) orelse {
        if (std.c.getenv("HATI_CAPTURE_DEBUG") != null) {
            std.log.warn("capture-dbg: no slot id={s} app={s}", .{ win_id, app_id });
        }
        c.lua_pushboolean(lua, 0);
        return 1;
    };

    var dx = x * s;
    var dy = y * s;
    var dw = w * s;
    var dh = h * s;

    const dev = (mgr.compositor.ensureDevice() catch null) orelse {
        c.lua_pushboolean(lua, 0);
        return 1;
    };
    const gpu_preview = slot.acquireGpuPreview(dev.gctx.device, dev.gctx.queue) orelse {
        if (std.c.getenv("HATI_CAPTURE_DEBUG") != null) {
            std.log.warn(
                "capture-dbg: no preview app={s} backend={s} has_front={} dmabuf_has_front={}",
                .{ app_id, @tagName(slot.active_backend), slot.has_front, slot.dmabuf_has_front },
            );
        }
        c.lua_pushboolean(lua, 0);
        return 1;
    };

    var uv: [4]f32 = .{ 0, 0, 1, 1 };
    applyFitUv(fit_opt, gpu_preview.width, gpu_preview.height, &uv, &dx, &dy, &dw, &dh);
    dl.addExternalTexture(
        @ptrCast(gpu_preview.view),
        uv,
        .{
            .x = dx,
            .y = dy,
            .w = dw,
            .h = dh,
            .tint = rgbaNorm(r, g, b, a),
            .radii = radii,
        },
        gpu_preview.force_opaque,
    ) catch |err| return vm.failure(lua, @errorName(err));
    slot.markDrawnByWindow(target.window_index);
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn applyFitUv(
    fit_opt: ?[]const u8,
    img_w: u32,
    img_h: u32,
    uv: *[4]f32,
    dx: *f32,
    dy: *f32,
    dw: *f32,
    dh: *f32,
) void {
    var reg: z3d.ui.AtlasRegion = .{
        .x = 0,
        .y = 0,
        .w = @intCast(@min(img_w, 65535)),
        .h = @intCast(@min(img_h, 65535)),
        .uv = uv.*,
    };
    applyFit(fit_opt, img_w, img_h, &reg, dx, dy, dw, dh);
    uv.* = reg.uv;
}

fn applyFit(
    fit_opt: ?[]const u8,
    region_w: u32,
    region_h: u32,
    reg: *z3d.ui.AtlasRegion,
    dx: *f32,
    dy: *f32,
    dw: *f32,
    dh: *f32,
) void {
    const fit = fit_opt orelse return;
    if (region_w == 0 or region_h == 0 or dw.* <= 0.0 or dh.* <= 0.0) return;
    const img_aspect = @as(f32, @floatFromInt(region_w)) / @as(f32, @floatFromInt(region_h));
    const box_aspect = dw.* / dh.*;
    if (std.mem.eql(u8, fit, "cover")) {
        if (img_aspect > box_aspect) {
            const k = box_aspect / img_aspect;
            const trim = (reg.uv[2] - reg.uv[0]) * (1.0 - k) * 0.5;
            reg.uv[0] += trim;
            reg.uv[2] -= trim;
        } else {
            const k = img_aspect / box_aspect;
            const trim = (reg.uv[3] - reg.uv[1]) * (1.0 - k) * 0.5;
            reg.uv[1] += trim;
            reg.uv[3] -= trim;
        }
    } else if (std.mem.eql(u8, fit, "contain")) {
        if (img_aspect > box_aspect) {
            const next_h = dw.* / img_aspect;
            dy.* += (dh.* - next_h) * 0.5;
            dh.* = next_h;
        } else {
            const next_w = dh.* * img_aspect;
            dx.* += (dw.* - next_w) * 0.5;
            dw.* = next_w;
        }
    }
}

fn luaWindowPushClip(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = target.dl;
    const s = target.scale;
    const x: f32 = @floatCast(vm.numArg(lua, 2) orelse return vm.failure(lua, "invalid x"));
    const y: f32 = @floatCast(vm.numArg(lua, 3) orelse return vm.failure(lua, "invalid y"));
    const w: f32 = @floatCast(vm.numArg(lua, 4) orelse return vm.failure(lua, "invalid width"));
    const h: f32 = @floatCast(vm.numArg(lua, 5) orelse return vm.failure(lua, "invalid height"));
    const radii = readRadii(lua, 6, s);
    dl.pushClip(.{ .x = x * s, .y = y * s, .w = w * s, .h = h * s, .radii = radii });
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowPopClip(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const target = resolveDrawTarget(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    target.dl.popClip();
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaWindowClear(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const win = resolveWindow(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const dl = &(win.draw_list orelse return vm.failure(lua, "window is closed"));
    const recycled = mgr.assets.maybeRecycleSvgs();
    dl.clear();
    c.lua_pushboolean(lua, 1);
    c.lua_pushboolean(lua, @intFromBool(recycled));
    return 2;
}

fn luaWindowPaint(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const win = resolveWindow(mgr, lua, 1) orelse return vm.failure(lua, "invalid window");
    const reset = mgr.svg_atlas_reset;
    mgr.svg_atlas_reset = false;
    win.dirty = true;
    mgr.loop.wake();
    c.lua_pushboolean(lua, 1);
    c.lua_pushboolean(lua, @intFromBool(reset));
    return 2;
}

fn luaLoadFont(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected font path");
    const fonts = mgr.assets.ensureFonts() catch |err| return vm.failure(lua, @errorName(err));
    const id = fonts.loadFontFile(path) catch |err| return vm.failure(lua, @errorName(err));
    if (mgr.assets.default_font == null) mgr.assets.default_font = id;
    c.lua_pushinteger(lua, @intCast(id));
    return 1;
}

fn luaMeasureText(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const value = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected text");
    const size: f32 = @floatCast(vm.numArg(lua, 2) orelse 14.0);
    const font_opt = vm.bytes(lua, 3);
    const fonts = mgr.assets.ensureFonts() catch |err| return vm.failure(lua, @errorName(err));
    const font_id = mgr.assets.resolveFont(font_opt) orelse {
        c.lua_pushnumber(lua, 0);
        c.lua_pushnumber(lua, size);
        return 2;
    };
    const px_size: u16 = @intFromFloat(std.math.clamp(@round(size), 4.0, 512.0));
    const bounds = fonts.measureText(font_id, px_size, value);
    c.lua_pushnumber(lua, bounds.width);
    c.lua_pushnumber(lua, bounds.height);
    return 2;
}

fn luaExtractSeed(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const path = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected image path");
    const rgb = mgr.assets.extractSeed(path) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    var hex_buf: [7]u8 = undefined;
    const hex = std.fmt.bufPrint(&hex_buf, "#{x:0>2}{x:0>2}{x:0>2}", .{
        rgb[0],
        rgb[1],
        rgb[2],
    }) catch return vm.failure(lua, "format failed");
    vm.pushString(lua, hex);
    return 1;
}

fn luaRegisterPixmap(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const key = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected pixmap key");
    const width = vm.intArg(lua, 2, 1, 2048) orelse return vm.failure(lua, "invalid width");
    const height = vm.intArg(lua, 3, 1, 2048) orelse return vm.failure(lua, "invalid height");
    const raw_bytes = vm.bytes(lua, 4) orelse return vm.failure(lua, "expected pixel bytes");
    const fmt_str = vm.bytes(lua, 5) orelse "rgba";
    const format: assets_mod.PixmapFormat = if (std.mem.eql(u8, fmt_str, "argb"))
        .argb
    else if (std.mem.eql(u8, fmt_str, "rgba"))
        .rgba
    else
        return vm.failure(lua, "invalid pixmap format");

    mgr.assets.registerPixmap(
        key,
        @intCast(width),
        @intCast(height),
        raw_bytes,
        format,
    ) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaUnregisterPixmap(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const key = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected pixmap key");
    mgr.assets.unregisterPixmap(key);
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaCaptureOutput(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const output_name = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected output name");
    const uri = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected pixmap uri");
    const conn = mgr.wayland_conn orelse return vm.failure(lua, "wayland unavailable");

    const captured = conn.captureOutputRgba(output_name, mgr.allocator) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer mgr.allocator.free(captured.pixels);

    mgr.assets.registerPixmap(
        uri,
        captured.width,
        captured.height,
        captured.pixels,
        .rgba,
    ) catch |err| return vm.failure(lua, @errorName(err));

    c.lua_pushinteger(lua, @intCast(captured.width));
    c.lua_pushinteger(lua, @intCast(captured.height));
    return 2;
}

fn luaMosaicPixmap(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const src_uri = vm.bytes(lua, 1) orelse return vm.failure(lua, "expected source uri");
    const dst_uri = vm.bytes(lua, 2) orelse return vm.failure(lua, "expected target uri");
    const x = vm.intArg(lua, 3, 0, 16384) orelse return vm.failure(lua, "invalid x");
    const y = vm.intArg(lua, 4, 0, 16384) orelse return vm.failure(lua, "invalid y");
    const w = vm.intArg(lua, 5, 1, 16384) orelse return vm.failure(lua, "invalid width");
    const h = vm.intArg(lua, 6, 1, 16384) orelse return vm.failure(lua, "invalid height");
    const block = vm.intArg(lua, 7, 2, 256) orelse 12;

    mgr.assets.createMosaicPixmap(
        src_uri,
        dst_uri,
        @intCast(x),
        @intCast(y),
        @intCast(w),
        @intCast(h),
        @intCast(block),
    ) catch |err| return vm.failure(lua, @errorName(err));
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaOffscreenBegin(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    const scale: f32 = @floatCast(vm.numArg(lua, 1) orelse 1.0);
    if (scale <= 0.0 or scale > 8.0) return vm.failure(lua, "invalid scale");
    if (mgr.offscreen_dl) |*existing| {
        existing.deinit();
        mgr.offscreen_dl = null;
    }
    mgr.offscreen_dl = z3d.ui.UiDrawList.init(mgr.allocator);
    mgr.offscreen_scale = scale;
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaOffscreenCancel(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    if (mgr.offscreen_dl) |*existing| {
        existing.deinit();
        mgr.offscreen_dl = null;
    }
    c.lua_pushboolean(lua, 1);
    return 1;
}

fn luaOffscreenExport(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const mgr = vm.owner(WindowManager, lua);
    defer {
        if (mgr.offscreen_dl) |*existing| {
            existing.deinit();
            mgr.offscreen_dl = null;
        }
    }
    const dl = &(mgr.offscreen_dl orelse return vm.failure(lua, "no offscreen draw pass"));
    const width = vm.intArg(lua, 1, 1, 8192) orelse return vm.failure(lua, "invalid width");
    const height = vm.intArg(lua, 2, 1, 8192) orelse return vm.failure(lua, "invalid height");
    const out_path = vm.bytes(lua, 3) orelse "";
    const copy_clipboard = c.lua_toboolean(lua, 4) != 0;

    const ui_layer: z3d.ui.UiLayer = .{
        .draw_list = dl,
        .fonts = if (mgr.assets.fonts) |*f| f else null,
        .svgs = if (mgr.assets.svgs) |*s| s else null,
    };

    const rgba = mgr.compositor.renderOffscreenRgba(
        ui_layer,
        @intCast(width),
        @intCast(height),
        mgr.allocator,
    ) catch |err| return vm.failure(lua, @errorName(err));
    defer mgr.allocator.free(rgba);

    const png_bytes = png.encodeRgba(
        mgr.allocator,
        @intCast(width),
        @intCast(height),
        rgba,
    ) catch |err| return vm.failure(lua, @errorName(err));
    defer mgr.allocator.free(png_bytes);

    if (out_path.len > 0) {
        std.Io.Dir.cwd().writeFile(mgr.assets.io, .{
            .sub_path = out_path,
            .data = png_bytes,
        }) catch |err| return vm.failure(lua, @errorName(err));
    }

    if (copy_clipboard) {
        const conn = mgr.wayland_conn orelse return vm.failure(lua, "wayland unavailable");
        if (!conn.setClipboardPng(png_bytes)) {
            return vm.failure(lua, "clipboard unavailable");
        }
    }

    c.lua_pushboolean(lua, 1);
    return 1;
}

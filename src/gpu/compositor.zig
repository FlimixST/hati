const std = @import("std");
const z3d = @import("z3d");
const wgpu = z3d.zgpu.wgpu;

/// Optional background layer pass (such as a 3D scene or backdrop effect) encoded
/// into the same CommandEncoder before the 2D UI overlay draws on top.
pub const LayerHook = struct {
    ctx: ?*anyopaque = null,
    encode: *const fn (
        ctx: ?*anyopaque,
        encoder: wgpu.CommandEncoder,
        back_view: wgpu.TextureView,
        width_px: u32,
        height_px: u32,
        premul: bool,
    ) anyerror!void,
};

/// Shared WebGPU device and 2D UI renderer backing all Wayland windows.
pub const Compositor = struct {
    allocator: std.mem.Allocator = undefined,
    device: ?*z3d.gpu.Device = null,
    ui_renderer: ?*z3d.render2d.UiRenderer = null,

    pub fn init(self: *Compositor, allocator: std.mem.Allocator) void {
        self.* = .{ .allocator = allocator };
    }

    pub fn deinit(self: *Compositor) void {
        if (self.ui_renderer) |ur| {
            ur.deinit();
            self.ui_renderer = null;
        }
        if (self.device) |dev| {
            dev.deinit();
            self.device = null;
        }
    }

    pub fn ensureDevice(self: *Compositor) !*z3d.gpu.Device {
        if (self.device) |dev| return dev;
        const dev = try z3d.gpu.Device.init(self.allocator);
        self.device = dev;
        return dev;
    }

    pub fn ensureUiRenderer(self: *Compositor) !*z3d.render2d.UiRenderer {
        if (self.ui_renderer) |ur| return ur;
        const dev = try self.ensureDevice();
        const ur = try z3d.render2d.UiRenderer.init(self.allocator, dev);
        self.ui_renderer = ur;
        return ur;
    }

    pub fn ensureSurface(
        self: *Compositor,
        slot: *?z3d.gpu.SurfaceTarget,
        wayland_display: *anyopaque,
        wayland_surface: *anyopaque,
        width_px: u32,
        height_px: u32,
    ) !*z3d.gpu.SurfaceTarget {
        const w = @max(width_px, 1);
        const h = @max(height_px, 1);
        if (slot.*) |*existing| {
            existing.resize(w, h);
            return existing;
        }
        const dev = try self.ensureDevice();
        slot.* = z3d.gpu.SurfaceTarget.init(
            dev,
            .{ .wayland = .{ .display = wayland_display, .surface = wayland_surface } },
            .{
                .width_px = w,
                .height_px = h,
                .alpha_mode = .premultiplied,
                .present_mode = .mailbox,
                .msaa_samples = 1,
            },
        );
        return &slot.*.?;
    }

    pub fn renderUi(
        self: *Compositor,
        target: *z3d.gpu.SurfaceTarget,
        ui_layer: z3d.ui.UiLayer,
        backdrop: ?LayerHook,
    ) !void {
        const ur = try self.ensureUiRenderer();
        if (backdrop == null) {
            ur.renderToSurface(target, ui_layer, .{ 0.0, 0.0, 0.0, 0.0 });
            return;
        }

        const hook = backdrop.?;
        const dev = self.device.?;
        const gctx = dev.gctx;
        const back_view = target.currentTextureView();
        defer back_view.release();

        const quad_count = ur.prepare(ui_layer);
        const encoder = gctx.device.createCommandEncoder(null);
        defer encoder.release();

        const premul = target.alpha_mode == .premultiplied;
        try hook.encode(
            hook.ctx,
            encoder,
            back_view,
            target.width_px,
            target.height_px,
            premul,
        );

        if (quad_count > 0) {
            const color_attachments = [_]wgpu.RenderPassColorAttachment{.{
                .view = back_view,
                .load_op = .load,
                .store_op = .store,
            }};
            const pass = encoder.beginRenderPass(.{
                .color_attachment_count = color_attachments.len,
                .color_attachments = &color_attachments,
            });
            ur.drawPass(pass, target.width_px, target.height_px, quad_count, target.alpha_mode);
            pass.end();
            pass.release();
        }

        const commands = encoder.finish(null);
        defer commands.release();
        gctx.submit(&.{commands});
        target.present();
    }

    /// Renders a 2D UI layer into an offscreen GPU texture and reads back tightly packed RGBA.
    pub fn renderOffscreenRgba(
        self: *Compositor,
        ui_layer: z3d.ui.UiLayer,
        width_px: u32,
        height_px: u32,
        gpa: std.mem.Allocator,
    ) ![]u8 {
        if (width_px == 0 or height_px == 0) return error.InvalidDimensions;
        const ur = try self.ensureUiRenderer();
        const dev = self.device.?;
        const gctx = dev.gctx;
        const format = z3d.zgpu.GraphicsContext.swapchain_format;

        const tex = gctx.device.createTexture(.{
            .usage = .{ .render_attachment = true, .copy_src = true },
            .dimension = .tdim_2d,
            .size = .{ .width = width_px, .height = height_px, .depth_or_array_layers = 1 },
            .format = format,
            .mip_level_count = 1,
            .sample_count = 1,
        });
        defer tex.release();
        defer tex.destroy();

        const view = tex.createView(.{
            .format = format,
            .dimension = .tvdim_2d,
            .mip_level_count = 1,
            .array_layer_count = 1,
        });
        defer view.release();

        ur.renderToView(view, width_px, height_px, ui_layer, .{ 0.0, 0.0, 0.0, 0.0 }, .@"opaque");

        const unpadded_row: u32 = width_px * 4;
        const align_bytes: u32 = 256;
        const padded_row: u32 = ((unpadded_row + align_bytes - 1) / align_bytes) * align_bytes;
        const readback_size: usize = @as(usize, padded_row) * @as(usize, height_px);

        const staging = gctx.device.createBuffer(.{
            .usage = .{ .copy_dst = true, .map_read = true },
            .size = readback_size,
        });
        defer staging.release();
        defer staging.destroy();

        const encoder = gctx.device.createCommandEncoder(null);
        defer encoder.release();
        encoder.copyTextureToBuffer(
            .{ .texture = tex },
            .{
                .buffer = staging,
                .layout = .{
                    .offset = 0,
                    .bytes_per_row = padded_row,
                    .rows_per_image = height_px,
                },
            },
            .{ .width = width_px, .height = height_px, .depth_or_array_layers = 1 },
        );
        const commands = encoder.finish(null);
        defer commands.release();
        gctx.submit(&.{commands});

        const MapState = struct {
            done: bool = false,
            ok: bool = false,
            fn onMap(
                status: wgpu.MapAsyncStatus,
                _: wgpu.StringView,
                userdata1: ?*anyopaque,
                _: ?*anyopaque,
            ) callconv(.c) void {
                const st: *@This() = @ptrCast(@alignCast(userdata1.?));
                st.ok = status == .success;
                st.done = true;
            }
        };
        var map_state: MapState = .{};
        _ = staging.mapAsync(.{ .read = true }, 0, readback_size, .{
            .mode = .allow_spontaneous,
            .callback = MapState.onMap,
            .userdata1 = &map_state,
        });

        for (0..100_000) |_| {
            if (map_state.done) break;
            gctx.device.tick();
        }
        if (!map_state.done or !map_state.ok) return error.GpuReadbackFailed;
        defer staging.unmap();

        const mapped = staging.getConstMappedRange(u8, 0, readback_size) orelse {
            return error.GpuReadbackFailed;
        };

        const out = try gpa.alloc(u8, @as(usize, unpadded_row) * @as(usize, height_px));
        errdefer gpa.free(out);

        const is_bgra = format == .bgra8_unorm;
        for (0..height_px) |y| {
            const src = mapped[y * padded_row .. y * padded_row + unpadded_row];
            const dst = out[y * unpadded_row .. (y + 1) * unpadded_row];
            if (is_bgra) {
                var x: usize = 0;
                while (x < unpadded_row) : (x += 4) {
                    dst[x + 0] = src[x + 2];
                    dst[x + 1] = src[x + 1];
                    dst[x + 2] = src[x + 0];
                    dst[x + 3] = src[x + 3];
                }
            } else {
                @memcpy(dst, src);
            }
        }
        return out;
    }
};

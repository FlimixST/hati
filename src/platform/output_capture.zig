const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const ext = client.ext;
const linux = std.os.linux;

pub const CapturedImage = struct {
    width: u32,
    height: u32,
    pixels: []u8,
};

const max_capture_dim_px: u32 = 8192;
const max_dispatch_iters: usize = 256;

const ShmFormatChoice = struct {
    format: wl.Shm.Format,
    priority: u8,
    bpp: u8,
    bgra: bool,
    opaque_alpha: bool,
};

fn classifyShmFormat(fmt: wl.Shm.Format) ?ShmFormatChoice {
    return switch (fmt) {
        .xrgb8888 => .{ .format = fmt, .priority = 6, .bpp = 4, .bgra = true, .opaque_alpha = true },
        .argb8888 => .{ .format = fmt, .priority = 5, .bpp = 4, .bgra = true, .opaque_alpha = false },
        .xbgr8888 => .{ .format = fmt, .priority = 4, .bpp = 4, .bgra = false, .opaque_alpha = true },
        .abgr8888 => .{ .format = fmt, .priority = 3, .bpp = 4, .bgra = false, .opaque_alpha = false },
        .bgr888 => .{ .format = fmt, .priority = 2, .bpp = 3, .bgra = false, .opaque_alpha = true },
        .rgb888 => .{ .format = fmt, .priority = 1, .bpp = 3, .bgra = true, .opaque_alpha = true },
        else => null,
    };
}

const CaptureState = struct {
    shm: *wl.Shm,
    session: ?*ext.ImageCopyCaptureSessionV1 = null,
    frame: ?*ext.ImageCopyCaptureFrameV1 = null,
    pool: ?*wl.ShmPool = null,
    buffer: ?*wl.Buffer = null,
    fd: i32 = -1,
    mapped: ?[]align(std.heap.page_size_min) u8 = null,

    width: u32 = 0,
    height: u32 = 0,
    stride: u32 = 0,
    choice: ?ShmFormatChoice = null,

    done: bool = false,
    ok: bool = false,

    fn deinit(self: *CaptureState) void {
        if (self.frame) |f| {
            f.destroy();
            self.frame = null;
        }
        if (self.session) |s| {
            s.destroy();
            self.session = null;
        }
        if (self.buffer) |b| {
            b.destroy();
            self.buffer = null;
        }
        if (self.pool) |p| {
            p.destroy();
            self.pool = null;
        }
        if (self.mapped) |mem| {
            _ = linux.munmap(mem.ptr, mem.len);
            self.mapped = null;
        }
        if (self.fd >= 0) {
            _ = linux.close(self.fd);
            self.fd = -1;
        }
    }

    fn onSession(
        _: *ext.ImageCopyCaptureSessionV1,
        event: ext.ImageCopyCaptureSessionV1.Event,
        self: *CaptureState,
    ) void {
        switch (event) {
            .buffer_size => |ev| {
                self.width = ev.width;
                self.height = ev.height;
            },
            .shm_format => |ev| {
                const candidate = classifyShmFormat(ev.format) orelse {
                    std.log.warn("output_capture: unsupported shm format {}", .{ev.format});
                    return;
                };
                if (self.choice) |cur| {
                    if (candidate.priority <= cur.priority) return;
                }
                self.choice = candidate;
            },
            .dmabuf_device, .dmabuf_format => {},
            .done => {
                self.submitFrame();
            },
            .stopped => {
                std.log.warn("output_capture: session stopped", .{});
                self.done = true;
            },
        }
    }

    fn submitFrame(self: *CaptureState) void {
        if (self.frame != null or self.done) return;
        const session = self.session orelse {
            self.done = true;
            return;
        };
        const choice = self.choice orelse {
            self.done = true;
            return;
        };
        if (self.width == 0 or self.height == 0 or
            self.width > max_capture_dim_px or self.height > max_capture_dim_px)
        {
            self.done = true;
            return;
        }

        const stride: u32 = self.width * @as(u32, choice.bpp);
        const byte_len: usize = @as(usize, stride) * @as(usize, self.height);
        const fd_rc = linux.memfd_create("hati-capture", linux.MFD.CLOEXEC);
        if (linux.errno(fd_rc) != .SUCCESS) {
            std.log.warn("output_capture: memfd_create failed", .{});
            self.done = true;
            return;
        }
        self.fd = @intCast(fd_rc);
        if (linux.errno(linux.ftruncate(self.fd, @intCast(byte_len))) != .SUCCESS) {
            std.log.warn("output_capture: ftruncate failed", .{});
            self.done = true;
            return;
        }
        const map_rc = linux.mmap(
            null,
            byte_len,
            .{ .READ = true, .WRITE = true },
            .{ .TYPE = .SHARED },
            self.fd,
            0,
        );
        if (linux.errno(map_rc) != .SUCCESS) {
            std.log.warn("output_capture: mmap failed", .{});
            self.done = true;
            return;
        }
        const ptr: [*]align(std.heap.page_size_min) u8 = @ptrFromInt(map_rc);
        self.mapped = ptr[0..byte_len];
        self.stride = stride;

        const pool = self.shm.createPool(self.fd, @intCast(byte_len)) catch {
            self.done = true;
            return;
        };
        self.pool = pool;

        const buffer = pool.createBuffer(
            0,
            @intCast(self.width),
            @intCast(self.height),
            @intCast(stride),
            choice.format,
        ) catch {
            self.done = true;
            return;
        };
        self.buffer = buffer;

        const frame = session.createFrame() catch {
            self.done = true;
            return;
        };
        self.frame = frame;
        frame.setListener(*CaptureState, onFrame, self);
        frame.attachBuffer(buffer);
        frame.damageBuffer(0, 0, @intCast(self.width), @intCast(self.height));
        frame.capture();
    }

    fn onFrame(
        _: *ext.ImageCopyCaptureFrameV1,
        event: ext.ImageCopyCaptureFrameV1.Event,
        self: *CaptureState,
    ) void {
        switch (event) {
            .ready => {
                self.ok = true;
                self.done = true;
            },
            .failed => |ev| {
                std.log.warn("output_capture: frame failed: {}", .{ev.reason});
                self.ok = false;
                self.done = true;
            },
            .transform, .damage, .presentation_time => {},
        }
    }
};

/// Captures a single frame from a Wayland output into tightly packed 8-bit RGBA pixels.
pub fn captureOutputRgba(
    display: *wl.Display,
    shm: *wl.Shm,
    output_source_mgr: *ext.OutputImageCaptureSourceManagerV1,
    capture_mgr: *ext.ImageCopyCaptureManagerV1,
    output: *wl.Output,
    gpa: std.mem.Allocator,
) !CapturedImage {
    const source = try output_source_mgr.createSource(output);
    defer source.destroy();

    var state: CaptureState = .{ .shm = shm };
    defer state.deinit();

    const session = try capture_mgr.createSession(source, .{});
    state.session = session;
    session.setListener(*CaptureState, CaptureState.onSession, &state);

    _ = display.flush();
    for (0..max_dispatch_iters) |_| {
        if (state.done) break;
        if (display.dispatch() != .SUCCESS) {
            return error.CaptureDispatchFailed;
        }
    }
    if (!state.ok) return error.CaptureFailed;

    const choice = state.choice orelse return error.CaptureFailed;
    const mapped = state.mapped orelse return error.CaptureFailed;
    const src_len: usize = @as(usize, state.stride) * @as(usize, state.height);
    const pixel_count: usize = @as(usize, state.width) * @as(usize, state.height);
    if (mapped.len < src_len) return error.CaptureFailed;

    const pixels = try gpa.alloc(u8, pixel_count * 4);
    errdefer gpa.free(pixels);

    if (choice.bpp == 4) {
        var i: usize = 0;
        while (i < pixel_count * 4) : (i += 4) {
            if (choice.bgra) {
                pixels[i + 0] = mapped[i + 2];
                pixels[i + 1] = mapped[i + 1];
                pixels[i + 2] = mapped[i + 0];
            } else {
                pixels[i + 0] = mapped[i + 0];
                pixels[i + 1] = mapped[i + 1];
                pixels[i + 2] = mapped[i + 2];
            }
            pixels[i + 3] = if (choice.opaque_alpha) 255 else mapped[i + 3];
        }
    } else {
        for (0..pixel_count) |px| {
            const s = px * 3;
            const d = px * 4;
            if (choice.bgra) {
                pixels[d + 0] = mapped[s + 2];
                pixels[d + 1] = mapped[s + 1];
                pixels[d + 2] = mapped[s + 0];
            } else {
                pixels[d + 0] = mapped[s + 0];
                pixels[d + 1] = mapped[s + 1];
                pixels[d + 2] = mapped[s + 2];
            }
            pixels[d + 3] = 255;
        }
    }

    return .{
        .width = state.width,
        .height = state.height,
        .pixels = pixels,
    };
}

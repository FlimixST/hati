const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const ext = client.ext;
const zwp = client.zwp;
const linux = std.os.linux;
const z3d = @import("z3d");
const wgpu = z3d.zgpu.wgpu;
const dmabuf = @import("dmabuf.zig");

pub const slots_max: usize = 128;
pub const max_capture_dim_px: u32 = 8192;
pub const default_thumb_max_px: u32 = 384;

const dmabuf_ring_len: usize = 3;
const shm_ring_len: usize = 2;
const retry_backoff_ns = [_]i64{
    0,
    50 * std.time.ns_per_ms,
    100 * std.time.ns_per_ms,
    250 * std.time.ns_per_ms,
    500 * std.time.ns_per_ms,
};

comptime {
    std.debug.assert(slots_max > 0);
    std.debug.assert(max_capture_dim_px > 0);
    std.debug.assert(dmabuf_ring_len == 3);
    std.debug.assert(shm_ring_len == 2);
}

fn monotonicNs() i64 {
    var ts: linux.timespec = undefined;
    _ = linux.clock_gettime(.MONOTONIC, &ts);
    return @as(i64, @intCast(ts.sec)) * std.time.ns_per_s + @as(i64, @intCast(ts.nsec));
}

const BufferBackend = enum {
    none,
    dmabuf,
    shm,
};

const ShmFormatInfo = struct {
    wgpu_format: wgpu.TextureFormat,
    bpp: u8,
    force_opaque: bool,
    priority: u8,
};

fn shmFormatInfo(fmt: wl.Shm.Format) ?ShmFormatInfo {
    return switch (fmt) {
        .argb8888 => .{ .wgpu_format = .bgra8_unorm, .bpp = 4, .force_opaque = false, .priority = 6 },
        .xrgb8888 => .{ .wgpu_format = .bgra8_unorm, .bpp = 4, .force_opaque = true, .priority = 5 },
        .abgr8888 => .{ .wgpu_format = .rgba8_unorm, .bpp = 4, .force_opaque = false, .priority = 4 },
        .xbgr8888 => .{ .wgpu_format = .rgba8_unorm, .bpp = 4, .force_opaque = true, .priority = 3 },
        .bgr888 => .{ .wgpu_format = .rgba8_unorm, .bpp = 3, .force_opaque = true, .priority = 2 },
        .rgb888 => .{ .wgpu_format = .bgra8_unorm, .bpp = 3, .force_opaque = true, .priority = 1 },
        else => null,
    };
}

pub const GpuPreview = struct {
    view: wgpu.TextureView,
    width: u32,
    height: u32,
    force_opaque: bool,
};

const ShmBuffer = struct {
    fd: i32 = -1,
    mapped: ?[]align(std.heap.page_size_min) u8 = null,
    pool: ?*wl.ShmPool = null,
    wl_buffer: ?*wl.Buffer = null,
    width: u32 = 0,
    height: u32 = 0,
    stride: u32 = 0,
    bpp: u8 = 4,
    shm_format: ?wl.Shm.Format = null,
    wgpu_format: wgpu.TextureFormat = .bgra8_unorm,
    force_opaque: bool = true,

    fn deinit(self: *ShmBuffer) void {
        if (self.wl_buffer) |buf| {
            buf.destroy();
            self.wl_buffer = null;
        }
        if (self.pool) |pool| {
            pool.destroy();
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
        self.* = .{};
    }

    fn matches(self: *const ShmBuffer, width: u32, height: u32, fmt: wl.Shm.Format) bool {
        if (self.wl_buffer == null) return false;
        const cur_fmt = self.shm_format orelse return false;
        return self.width == width and self.height == height and cur_fmt == fmt;
    }

    fn allocate(
        self: *ShmBuffer,
        shm: *wl.Shm,
        width: u32,
        height: u32,
        fmt: wl.Shm.Format,
    ) bool {
        std.debug.assert(width > 0);
        std.debug.assert(height > 0);
        std.debug.assert(width <= max_capture_dim_px);
        std.debug.assert(height <= max_capture_dim_px);

        const info = shmFormatInfo(fmt) orelse return false;
        self.deinit();

        const stride: u32 = width * @as(u32, info.bpp);
        const byte_len: usize = @as(usize, stride) * @as(usize, height);
        const fd_rc = linux.memfd_create("hati-preview", linux.MFD.CLOEXEC);
        if (linux.errno(fd_rc) != .SUCCESS) return false;
        self.fd = @intCast(fd_rc);

        if (linux.errno(linux.ftruncate(self.fd, @intCast(byte_len))) != .SUCCESS) {
            self.deinit();
            return false;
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
            self.deinit();
            return false;
        }
        const ptr: [*]align(std.heap.page_size_min) u8 = @ptrFromInt(map_rc);
        self.mapped = ptr[0..byte_len];

        const pool = shm.createPool(self.fd, @intCast(byte_len)) catch {
            self.deinit();
            return false;
        };
        self.pool = pool;

        const wl_buf = pool.createBuffer(
            0,
            @intCast(width),
            @intCast(height),
            @intCast(stride),
            fmt,
        ) catch {
            self.deinit();
            return false;
        };

        self.wl_buffer = wl_buf;
        self.width = width;
        self.height = height;
        self.stride = stride;
        self.bpp = info.bpp;
        self.shm_format = fmt;
        self.wgpu_format = info.wgpu_format;
        self.force_opaque = info.force_opaque;
        return true;
    }
};

pub const CaptureSlot = struct {
    owner: *ToplevelCapture = undefined,
    handle: ?*ext.ForeignToplevelHandleV1 = null,
    identifier: [128]u8 = @splat(0),
    identifier_len: u8 = 0,
    app_id: [128]u8 = @splat(0),
    app_id_len: u8 = 0,
    title: [256]u8 = @splat(0),
    title_len: u16 = 0,

    source: ?*ext.ImageCaptureSourceV1 = null,
    session: ?*ext.ImageCopyCaptureSessionV1 = null,
    frame: ?*ext.ImageCopyCaptureFrameV1 = null,

    active_backend: BufferBackend = .none,
    capture_backend: BufferBackend = .none,

    // Triple-buffered DMA-BUF ring: front (current UI), prev (previous GPU submit), back (capture).
    dmabuf_buffers: [dmabuf_ring_len]dmabuf.DmaBufBuffer = @splat(.{}),
    dmabuf_front_idx: usize = 0,
    dmabuf_prev_idx: usize = 0,
    dmabuf_capture_idx: usize = 0,
    dmabuf_has_front: bool = false,
    dmabuf_has_prev: bool = false,
    dmabuf_front_seq: u64 = 0,
    dmabuf_linear_only: bool = false,
    dmabuf_disabled: bool = false,

    // Double-buffered SHM fallback when DMA-BUF is unavailable or unsupported.
    shm_buffers: [shm_ring_len]ShmBuffer = @splat(.{}),
    front_idx: usize = 0,
    capture_idx: usize = 0,
    has_front: bool = false,

    consumed: bool = false,
    drawn_windows: u64 = 0,
    dmabuf_formats_in_batch: bool = false,
    shm_formats_in_batch: bool = false,
    constraints_dirty: bool = false,
    needs_restart: bool = false,
    retry_count: u8 = 0,
    retry_after_ns: i64 = 0,

    dmabuf_dev_id: ?linux.dev_t = null,
    dmabuf_format: ?u32 = null,
    dmabuf_format_priority: u8 = 0,
    dmabuf_modifiers: [dmabuf.max_modifiers]u64 = @splat(0),
    dmabuf_modifier_count: usize = 0,
    dmabuf_has_linear: bool = false,

    shm_format: ?wl.Shm.Format = null,
    shm_format_priority: u8 = 0,
    buf_width: u32 = 0,
    buf_height: u32 = 0,
    in_flight_width: u32 = 0,
    in_flight_height: u32 = 0,
    capturing: bool = false,
    frame_seq: u64 = 0,

    gpu_device: ?wgpu.Device = null,
    gpu_tex: ?wgpu.Texture = null,
    gpu_view: ?wgpu.TextureView = null,
    gpu_width: u32 = 0,
    gpu_height: u32 = 0,
    gpu_format: wgpu.TextureFormat = .bgra8_unorm,
    gpu_force_opaque: bool = true,
    gpu_dirty: bool = false,
    upload_buf: []u8 = &.{},

    pub fn identifierSlice(self: *const CaptureSlot) []const u8 {
        return self.identifier[0..self.identifier_len];
    }

    pub fn appIdSlice(self: *const CaptureSlot) []const u8 {
        return self.app_id[0..self.app_id_len];
    }

    pub fn titleSlice(self: *const CaptureSlot) []const u8 {
        return self.title[0..self.title_len];
    }

    pub fn acquireGpuPreview(
        self: *CaptureSlot,
        device: wgpu.Device,
        queue: wgpu.Queue,
    ) ?GpuPreview {
        if (self.active_backend == .dmabuf) {
            return self.acquireDmaBufPreview(device);
        }
        if (self.active_backend == .shm) {
            return self.acquireShmPreview(device, queue);
        }
        return null;
    }

    fn acquireDmaBufPreview(self: *CaptureSlot, device: wgpu.Device) ?GpuPreview {
        if (!self.dmabuf_has_front) return null;
        const front = &self.dmabuf_buffers[self.dmabuf_front_idx];
        if (front.width == 0 or front.height == 0) return null;

        const view = front.acquireTextureView(device, self.dmabuf_front_seq) orelse {
            if (!self.dmabuf_linear_only and self.dmabuf_has_linear) {
                std.log.warn(
                    "capture: dmabuf import failed for modifier 0x{x}, retrying linear",
                    .{front.modifier},
                );
                self.dmabuf_linear_only = true;
                self.constraints_dirty = true;
            } else {
                std.log.warn(
                    "capture: dmabuf import failed for modifier 0x{x}, falling back to shm",
                    .{front.modifier},
                );
                self.dmabuf_disabled = true;
                self.dmabuf_has_front = false;
                self.active_backend = if (self.has_front) .shm else .none;
                self.constraints_dirty = true;
            }
            return null;
        };

        return .{
            .view = view,
            .width = front.width,
            .height = front.height,
            .force_opaque = front.force_opaque,
        };
    }

    fn acquireShmPreview(
        self: *CaptureSlot,
        device: wgpu.Device,
        queue: wgpu.Queue,
    ) ?GpuPreview {
        if (!self.has_front) return null;
        const front = &self.shm_buffers[self.front_idx];
        const mapped = front.mapped orelse return null;
        if (front.width == 0 or front.height == 0) return null;
        const byte_len: usize = @as(usize, front.stride) * @as(usize, front.height);
        if (mapped.len < byte_len) return null;

        const need_recreate = self.gpu_tex == null or
            self.gpu_view == null or
            self.gpu_device != device or
            self.gpu_width != front.width or
            self.gpu_height != front.height or
            self.gpu_format != front.wgpu_format;

        if (need_recreate) {
            self.releaseShmGpu();
            const tex = device.createTexture(.{
                .usage = .{ .texture_binding = true, .copy_dst = true },
                .dimension = .tdim_2d,
                .size = .{
                    .width = front.width,
                    .height = front.height,
                    .depth_or_array_layers = 1,
                },
                .format = front.wgpu_format,
                .mip_level_count = 1,
                .sample_count = 1,
            });
            const view = tex.createView(.{
                .format = front.wgpu_format,
                .dimension = .tvdim_2d,
                .mip_level_count = 1,
                .array_layer_count = 1,
            });
            self.gpu_device = device;
            self.gpu_tex = tex;
            self.gpu_view = view;
            self.gpu_width = front.width;
            self.gpu_height = front.height;
            self.gpu_format = front.wgpu_format;
            self.gpu_force_opaque = front.force_opaque;
            self.gpu_dirty = true;
        }

        if (self.gpu_dirty) {
            const tex = self.gpu_tex orelse return null;
            var upload_slice: []const u8 = mapped[0..byte_len];
            var upload_stride: u32 = front.stride;
            if (front.bpp == 3) {
                const pixel_count: usize = @as(usize, front.width) * @as(usize, front.height);
                const dst_len: usize = pixel_count * 4;
                if (self.upload_buf.len < dst_len) {
                    if (self.upload_buf.len > 0) {
                        self.owner.gpa.free(self.upload_buf);
                        self.upload_buf = &.{};
                    }
                    self.upload_buf = self.owner.gpa.alloc(u8, dst_len) catch return null;
                }
                const dst = self.upload_buf[0..dst_len];
                for (0..pixel_count) |px| {
                    const s = px * 3;
                    const d = px * 4;
                    dst[d + 0] = mapped[s + 0];
                    dst[d + 1] = mapped[s + 1];
                    dst[d + 2] = mapped[s + 2];
                    dst[d + 3] = 255;
                }
                upload_slice = dst;
                upload_stride = front.width * 4;
            }
            queue.writeTexture(
                .{
                    .texture = tex,
                    .mip_level = 0,
                    .origin = .{ .x = 0, .y = 0, .z = 0 },
                    .aspect = .all,
                },
                .{
                    .offset = 0,
                    .bytes_per_row = upload_stride,
                    .rows_per_image = front.height,
                },
                .{
                    .width = front.width,
                    .height = front.height,
                    .depth_or_array_layers = 1,
                },
                u8,
                upload_slice,
            );
            self.gpu_force_opaque = front.force_opaque;
            self.gpu_dirty = false;
        }

        const view = self.gpu_view orelse return null;
        return .{
            .view = view,
            .width = self.gpu_width,
            .height = self.gpu_height,
            .force_opaque = self.gpu_force_opaque,
        };
    }

    pub fn markDrawnByWindow(self: *CaptureSlot, window_index: ?usize) void {
        const idx = window_index orelse return;
        if (idx >= 64) return;
        self.drawn_windows |= (@as(u64, 1) << @intCast(idx));
    }

    fn pickFreeDmaBufIndex(self: *const CaptureSlot) usize {
        if (!self.dmabuf_has_front) return 0;
        for (0..dmabuf_ring_len) |idx| {
            if (idx == self.dmabuf_front_idx) continue;
            if (self.dmabuf_has_prev and idx == self.dmabuf_prev_idx) continue;
            return idx;
        }
        return (self.dmabuf_front_idx + 1) % dmabuf_ring_len;
    }

    fn pickFreeShmIndex(self: *const CaptureSlot) usize {
        if (!self.has_front) return 0;
        return (self.front_idx + 1) % shm_ring_len;
    }

    fn resetPendingConstraints(self: *CaptureSlot) void {
        self.buf_width = 0;
        self.buf_height = 0;
        self.dmabuf_dev_id = null;
        self.dmabuf_format = null;
        self.dmabuf_format_priority = 0;
        self.dmabuf_modifier_count = 0;
        self.dmabuf_has_linear = false;
        self.shm_format = null;
        self.shm_format_priority = 0;
    }

    fn releaseShmGpu(self: *CaptureSlot) void {
        if (self.gpu_view) |view| {
            view.release();
            self.gpu_view = null;
        }
        if (self.gpu_tex) |tex| {
            tex.destroy();
            tex.release();
            self.gpu_tex = null;
        }
        self.gpu_device = null;
        self.gpu_width = 0;
        self.gpu_height = 0;
        self.gpu_dirty = false;
    }

    fn releaseDmaBufBuffers(self: *CaptureSlot) void {
        for (&self.dmabuf_buffers) |*buf| {
            buf.deinit();
        }
        self.dmabuf_has_front = false;
        self.dmabuf_has_prev = false;
        self.dmabuf_front_idx = 0;
        self.dmabuf_prev_idx = 0;
        self.dmabuf_capture_idx = 0;
        self.dmabuf_front_seq = 0;
    }

    fn releaseShmBuffers(self: *CaptureSlot) void {
        self.releaseShmGpu();
        if (self.upload_buf.len > 0) {
            self.owner.gpa.free(self.upload_buf);
            self.upload_buf = &.{};
        }
        for (&self.shm_buffers) |*buf| {
            buf.deinit();
        }
        self.has_front = false;
        self.front_idx = 0;
        self.capture_idx = 0;
    }

    fn releaseSessionKeepFront(self: *CaptureSlot) void {
        if (self.frame) |frame| {
            frame.destroy();
            self.frame = null;
        }
        if (self.session) |session| {
            session.destroy();
            self.session = null;
        }
        if (self.source) |source| {
            source.destroy();
            self.source = null;
        }
        self.in_flight_width = 0;
        self.in_flight_height = 0;
        self.dmabuf_formats_in_batch = false;
        self.shm_formats_in_batch = false;
        self.constraints_dirty = false;
        self.resetPendingConstraints();
        self.capturing = false;
    }

    fn releaseCaptureResources(self: *CaptureSlot) void {
        self.releaseSessionKeepFront();
        self.releaseDmaBufBuffers();
        self.releaseShmBuffers();
        self.active_backend = .none;
        self.capture_backend = .none;
        self.consumed = false;
        self.drawn_windows = 0;
        self.frame_seq = 0;
    }

    fn scheduleRestart(self: *CaptureSlot) void {
        const idx = @min(@as(usize, self.retry_count), retry_backoff_ns.len - 1);
        const delay = retry_backoff_ns[idx];
        self.retry_after_ns = if (delay == 0) 0 else monotonicNs() + delay;
        if (self.retry_count < std.math.maxInt(u8)) {
            self.retry_count += 1;
        }
        self.needs_restart = true;
    }
};

/// Captures live window previews via ext-foreign-toplevel-list-v1 and
/// ext-image-copy-capture-v1, preferring zero-copy DMA-BUF with wl_shm fallback.
pub const ToplevelCapture = struct {
    gpa: std.mem.Allocator = std.heap.c_allocator,
    shm: ?*wl.Shm = null,
    dmabuf_mgr: ?*zwp.LinuxDmabufV1 = null,
    gbm_dev: dmabuf.GbmDevice = .{},
    gpu_device: ?wgpu.Device = null,
    vk_bgra_mods: [dmabuf.max_modifiers]u64 = @splat(0),
    vk_bgra_mod_count: usize = 0,
    vk_rgba_mods: [dmabuf.max_modifiers]u64 = @splat(0),
    vk_rgba_mod_count: usize = 0,
    toplevel_list: ?*ext.ForeignToplevelListV1 = null,
    source_mgr: ?*ext.ForeignToplevelImageCaptureSourceManagerV1 = null,
    capture_mgr: ?*ext.ImageCopyCaptureManagerV1 = null,

    slots: [slots_max]CaptureSlot = @splat(.{}),
    streaming: bool = false,
    next_frame_seq: u64 = 1,
    ready_revision: u64 = 0,
    dirty: bool = false,

    pub fn init(self: *ToplevelCapture, gpa: std.mem.Allocator) void {
        self.* = .{ .gpa = gpa };
    }

    pub fn bindShm(self: *ToplevelCapture, shm: *wl.Shm) void {
        self.shm = shm;
    }

    pub fn bindDmabuf(self: *ToplevelCapture, mgr: *zwp.LinuxDmabufV1) void {
        self.dmabuf_mgr = mgr;
    }

    pub fn setGpuDevice(self: *ToplevelCapture, device: wgpu.Device) void {
        if (self.gpu_device == device) return;
        self.gpu_device = device;
        self.vk_bgra_mod_count = z3d.zgpu.queryVulkanDmaBufModifiers(
            device,
            .bgra8_unorm,
            &self.vk_bgra_mods,
        ).len;
        self.vk_rgba_mod_count = z3d.zgpu.queryVulkanDmaBufModifiers(
            device,
            .rgba8_unorm,
            &self.vk_rgba_mods,
        ).len;
    }

    fn vulkanModifiersFor(self: *const ToplevelCapture, format: wgpu.TextureFormat) ?[]const u64 {
        if (self.gpu_device == null) return null;
        return switch (format) {
            .bgra8_unorm => self.vk_bgra_mods[0..self.vk_bgra_mod_count],
            .rgba8_unorm => self.vk_rgba_mods[0..self.vk_rgba_mod_count],
            else => &.{},
        };
    }

    pub fn bindToplevelList(self: *ToplevelCapture, list: *ext.ForeignToplevelListV1) void {
        if (self.toplevel_list) |old| old.destroy();
        self.toplevel_list = list;
        list.setListener(*ToplevelCapture, onToplevelList, self);
    }

    pub fn bindSourceManager(
        self: *ToplevelCapture,
        mgr: *ext.ForeignToplevelImageCaptureSourceManagerV1,
    ) void {
        if (self.source_mgr) |old| old.destroy();
        self.source_mgr = mgr;
    }

    pub fn bindCaptureManager(
        self: *ToplevelCapture,
        mgr: *ext.ImageCopyCaptureManagerV1,
    ) void {
        if (self.capture_mgr) |old| old.destroy();
        self.capture_mgr = mgr;
    }

    pub fn deinit(self: *ToplevelCapture) void {
        self.streaming = false;
        for (&self.slots) |*slot| {
            slot.releaseCaptureResources();
            if (slot.handle) |handle| handle.destroy();
            slot.* = .{};
        }
        self.gbm_dev.deinit();
        if (self.capture_mgr) |mgr| {
            mgr.destroy();
            self.capture_mgr = null;
        }
        if (self.source_mgr) |mgr| {
            mgr.destroy();
            self.source_mgr = null;
        }
        if (self.toplevel_list) |list| {
            list.destroy();
            self.toplevel_list = null;
        }
        // shm and dmabuf_mgr are owned by the Wayland connection.
        self.dmabuf_mgr = null;
        self.shm = null;
        self.dirty = false;
    }

    pub fn available(self: *const ToplevelCapture) bool {
        const has_buffer_mgr = self.dmabuf_mgr != null or self.shm != null;
        return has_buffer_mgr and
            self.toplevel_list != null and
            self.source_mgr != null and
            self.capture_mgr != null;
    }

    pub fn startStreaming(self: *ToplevelCapture, _: u32) u32 {
        if (!self.available()) return 0;
        self.streaming = true;
        var started: u32 = 0;
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            slot.retry_count = 0;
            slot.retry_after_ns = 0;
            slot.needs_restart = false;
            if (slot.session != null) continue;
            if (self.startSlotCapture(slot)) {
                started += 1;
            }
        }
        return started;
    }

    pub fn stopStreaming(self: *ToplevelCapture) void {
        self.streaming = false;
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            slot.retry_count = 0;
            slot.needs_restart = false;
            slot.releaseCaptureResources();
        }
    }

    pub fn refreshAll(self: *ToplevelCapture, _: u32) u32 {
        if (!self.available()) return 0;
        var started: u32 = 0;
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            if (slot.capturing or slot.session != null) continue;
            if (self.startSlotCapture(slot)) {
                started += 1;
            }
        }
        return started;
    }

    /// Marks previews drawn by `window_index` as consumed after GPU submission.
    pub fn commitRenderedPreviews(self: *ToplevelCapture, window_index: usize) void {
        if (window_index >= 64) return;
        const bit: u64 = @as(u64, 1) << @intCast(window_index);
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            if ((slot.drawn_windows & bit) == 0) continue;
            slot.drawn_windows &= ~bit;
            if (slot.drawn_windows == 0) {
                slot.consumed = true;
            }
        }
    }

    /// Drops pending preview ownership for a closed window.
    pub fn clearWindowPreviews(self: *ToplevelCapture, window_index: usize) void {
        if (window_index >= 64) return;
        const bit: u64 = @as(u64, 1) << @intCast(window_index);
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            slot.drawn_windows &= ~bit;
        }
    }

    pub fn pumpStreaming(self: *ToplevelCapture) void {
        if (!self.streaming) return;
        const now_ns = monotonicNs();
        for (&self.slots) |*slot| {
            if (slot.handle == null) continue;
            if (slot.needs_restart) {
                if (slot.retry_after_ns > 0 and now_ns < slot.retry_after_ns) continue;
                slot.needs_restart = false;
                slot.retry_after_ns = 0;
                if (!self.startSlotCaptureKeepFront(slot)) {
                    slot.scheduleRestart();
                }
                continue;
            }
            if (slot.session == null) {
                if (!slot.capturing) {
                    if (!self.startSlotCaptureKeepFront(slot)) {
                        slot.scheduleRestart();
                    }
                }
                continue;
            }
            if (slot.capturing) {
                if (slot.constraints_dirty) {
                    // Cancel an idle in-flight frame so fallback constraints take effect immediately.
                    if (!self.restartSessionKeepFront(slot)) {
                        slot.scheduleRestart();
                    }
                }
                continue;
            }
            if (!slot.consumed and !slot.constraints_dirty) continue;
            slot.consumed = false;
            slot.constraints_dirty = false;
            submitCaptureFrame(slot);
        }
    }

    pub fn nextRetryDelayMs(self: *const ToplevelCapture) ?u32 {
        if (!self.streaming) return null;
        const now_ns = monotonicNs();
        var earliest_ns: ?i64 = null;
        for (&self.slots) |*slot| {
            if (slot.handle == null or !slot.needs_restart) continue;
            if (slot.retry_after_ns <= now_ns) return 1;
            const remaining = slot.retry_after_ns - now_ns;
            if (earliest_ns == null or remaining < earliest_ns.?) {
                earliest_ns = remaining;
            }
        }
        const rem = earliest_ns orelse return null;
        const ms = @divCeil(rem, std.time.ns_per_ms);
        return @intCast(@max(ms, 1));
    }

    pub fn findSlot(
        self: *ToplevelCapture,
        id: []const u8,
        app_id: []const u8,
        title: []const u8,
    ) ?*CaptureSlot {
        if (id.len > 0) {
            for (&self.slots) |*slot| {
                if (slot.handle == null) continue;
                if (std.mem.eql(u8, slot.identifierSlice(), id)) return slot;
            }
        }
        if (app_id.len > 0 and title.len > 0) {
            for (&self.slots) |*slot| {
                if (slot.handle == null) continue;
                if (std.ascii.eqlIgnoreCase(slot.appIdSlice(), app_id) and
                    std.mem.eql(u8, slot.titleSlice(), title))
                {
                    return slot;
                }
            }
        }
        if (title.len > 0) {
            for (&self.slots) |*slot| {
                if (slot.handle == null) continue;
                if (std.mem.eql(u8, slot.titleSlice(), title)) return slot;
            }
        }
        if (app_id.len > 0) {
            for (&self.slots) |*slot| {
                if (slot.handle == null) continue;
                if (std.ascii.eqlIgnoreCase(slot.appIdSlice(), app_id)) return slot;
            }
        }
        return null;
    }

    fn restartSessionKeepFront(self: *ToplevelCapture, slot: *CaptureSlot) bool {
        const source = slot.source orelse return self.startSlotCaptureKeepFront(slot);
        const capture_mgr = self.capture_mgr orelse return false;

        if (slot.frame) |frame| {
            frame.destroy();
            slot.frame = null;
        }
        if (slot.session) |session| {
            session.destroy();
            slot.session = null;
        }
        slot.in_flight_width = 0;
        slot.in_flight_height = 0;
        slot.resetPendingConstraints();
        slot.dmabuf_formats_in_batch = false;
        slot.shm_formats_in_batch = false;
        slot.constraints_dirty = false;
        slot.capturing = true;

        const session = capture_mgr.createSession(source, .{}) catch {
            slot.releaseSessionKeepFront();
            return false;
        };
        slot.session = session;
        session.setListener(*CaptureSlot, onSession, slot);
        return true;
    }

    fn startSlotCaptureKeepFront(self: *ToplevelCapture, slot: *CaptureSlot) bool {
        const handle = slot.handle orelse return false;
        const source_mgr = self.source_mgr orelse return false;
        const capture_mgr = self.capture_mgr orelse return false;

        slot.releaseSessionKeepFront();
        slot.capturing = true;

        const source = source_mgr.createSource(handle) catch {
            slot.capturing = false;
            return false;
        };
        slot.source = source;

        const session = capture_mgr.createSession(source, .{}) catch {
            slot.releaseSessionKeepFront();
            return false;
        };
        slot.session = session;
        session.setListener(*CaptureSlot, onSession, slot);
        return true;
    }

    fn startSlotCapture(self: *ToplevelCapture, slot: *CaptureSlot) bool {
        slot.releaseCaptureResources();
        return self.startSlotCaptureKeepFront(slot);
    }

    fn onToplevelList(
        _: *ext.ForeignToplevelListV1,
        event: ext.ForeignToplevelListV1.Event,
        self: *ToplevelCapture,
    ) void {
        switch (event) {
            .toplevel => |ev| {
                for (&self.slots) |*slot| {
                    if (slot.handle != null) continue;
                    slot.* = .{ .owner = self, .handle = ev.toplevel };
                    ev.toplevel.setListener(*CaptureSlot, onToplevel, slot);
                    return;
                }
                ev.toplevel.destroy();
            },
            .finished => {
                self.toplevel_list = null;
            },
        }
    }

    fn onToplevel(
        handle: *ext.ForeignToplevelHandleV1,
        event: ext.ForeignToplevelHandleV1.Event,
        slot: *CaptureSlot,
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
            .identifier => |ev| {
                const text = std.mem.span(ev.identifier);
                const len = @min(text.len, slot.identifier.len - 1);
                @memcpy(slot.identifier[0..len], text[0..len]);
                slot.identifier[len] = 0;
                slot.identifier_len = @intCast(len);
            },
            .done => {
                const owner = slot.owner;
                if (owner.streaming and slot.session == null) {
                    _ = owner.startSlotCapture(slot);
                }
            },
            .closed => {
                slot.releaseCaptureResources();
                handle.destroy();
                slot.* = .{};
            },
        }
    }

    fn onSession(
        _: *ext.ImageCopyCaptureSessionV1,
        event: ext.ImageCopyCaptureSessionV1.Event,
        slot: *CaptureSlot,
    ) void {
        switch (event) {
            .buffer_size => |ev| {
                slot.buf_width = ev.width;
                slot.buf_height = ev.height;
            },
            .shm_format => |ev| {
                if (!slot.shm_formats_in_batch) {
                    slot.shm_formats_in_batch = true;
                    slot.shm_format = null;
                    slot.shm_format_priority = 0;
                }
                const info = shmFormatInfo(ev.format) orelse return;
                if (info.priority <= slot.shm_format_priority) return;
                slot.shm_format = ev.format;
                slot.shm_format_priority = info.priority;
            },
            .dmabuf_device => |ev| {
                if (ev.device.size == @sizeOf(linux.dev_t)) {
                    const ptr: *align(1) const linux.dev_t = @ptrCast(ev.device.data);
                    slot.dmabuf_dev_id = ptr.*;
                }
            },
            .dmabuf_format => |ev| {
                if (!slot.dmabuf_formats_in_batch) {
                    slot.dmabuf_formats_in_batch = true;
                    slot.dmabuf_format = null;
                    slot.dmabuf_format_priority = 0;
                    slot.dmabuf_modifier_count = 0;
                    slot.dmabuf_has_linear = false;
                }
                const vk_mods = if (dmabuf.formatInfo(ev.format)) |info|
                    slot.owner.vulkanModifiersFor(info.wgpu_format)
                else
                    null;
                recordDmabufFormat(slot, ev.format, ev.modifiers, vk_mods);
            },
            .done => {
                slot.dmabuf_formats_in_batch = false;
                slot.shm_formats_in_batch = false;
                if (slot.frame != null) {
                    const size_changed = slot.buf_width != slot.in_flight_width or
                        slot.buf_height != slot.in_flight_height;
                    if (size_changed and slot.owner.streaming) {
                        // Cancel the stale wrong-sized frame so moving across outputs does not stall.
                        if (!slot.owner.restartSessionKeepFront(slot)) {
                            slot.scheduleRestart();
                        }
                    } else {
                        slot.constraints_dirty = true;
                    }
                } else {
                    submitCaptureFrame(slot);
                }
            },
            .stopped => {
                const owner = slot.owner;
                if (owner.streaming) {
                    slot.releaseSessionKeepFront();
                    slot.scheduleRestart();
                } else {
                    slot.releaseCaptureResources();
                }
            },
        }
    }

    fn onFrame(
        frame: *ext.ImageCopyCaptureFrameV1,
        event: ext.ImageCopyCaptureFrameV1.Event,
        slot: *CaptureSlot,
    ) void {
        switch (event) {
            .ready => {
                if (slot.frame == frame) {
                    frame.destroy();
                    slot.frame = null;
                }
                slot.in_flight_width = 0;
                slot.in_flight_height = 0;
                const owner = slot.owner;
                const seq = owner.next_frame_seq;
                owner.next_frame_seq +%= 1;
                if (owner.next_frame_seq == 0) owner.next_frame_seq = 1;

                if (slot.capture_backend == .dmabuf) {
                    if (slot.dmabuf_has_front) {
                        slot.dmabuf_prev_idx = slot.dmabuf_front_idx;
                        slot.dmabuf_has_prev = true;
                    }
                    slot.dmabuf_front_idx = slot.dmabuf_capture_idx;
                    slot.dmabuf_has_front = true;
                    slot.dmabuf_front_seq = seq;
                    slot.active_backend = .dmabuf;
                } else if (slot.capture_backend == .shm) {
                    slot.front_idx = slot.capture_idx;
                    slot.capture_idx = (slot.capture_idx + 1) % shm_ring_len;
                    slot.has_front = true;
                    slot.gpu_dirty = true;
                    slot.active_backend = .shm;
                    if (std.c.getenv("HATI_CAPTURE_DEBUG") != null) {
                        const front = &slot.shm_buffers[slot.front_idx];
                        if (front.mapped) |m| {
                            const w = front.width;
                            const h = front.height;
                            const stride = front.stride;
                            const bpp = front.bpp;
                            if (w > 0 and h > 0 and bpp >= 3) {
                                const cx = w / 2;
                                const cy = h / 2;
                                const off = @as(usize, cy) * @as(usize, stride) + @as(usize, cx) * @as(usize, bpp);
                                if (off + bpp <= m.len) {
                                    const a_val: u8 = if (bpp == 4) m[off + 3] else 255;
                                    if (a_val == 0 and m[off] == 0 and m[off + 1] == 0 and m[off + 2] == 0) {
                                        std.log.warn(
                                            "capture-dbg: shm ZERO center pixel app={s} size={d}x{d} seq={d}",
                                            .{ slot.appIdSlice(), w, h, seq },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                slot.capturing = false;
                slot.retry_count = 0;
                slot.retry_after_ns = 0;
                slot.needs_restart = false;
                slot.frame_seq = seq;
                owner.ready_revision +%= 1;
                owner.dirty = true;
            },
            .failed => |ev| {
                if (slot.frame == frame) {
                    frame.destroy();
                    slot.frame = null;
                }
                slot.in_flight_width = 0;
                slot.in_flight_height = 0;
                const owner = slot.owner;
                if (ev.reason == .buffer_constraints and owner.streaming) {
                    // Recreate the session so wlroots triggers source_start and renders the resized frame.
                    if (!owner.restartSessionKeepFront(slot)) {
                        slot.scheduleRestart();
                    }
                } else if (slot.capture_backend == .dmabuf and ev.reason == .unknown and owner.streaming) {
                    slot.capturing = false;
                    if (!slot.dmabuf_linear_only and slot.dmabuf_has_linear) {
                        std.log.warn("capture: dmabuf frame failed, retrying linear", .{});
                        slot.dmabuf_linear_only = true;
                        slot.constraints_dirty = true;
                    } else if (owner.shm != null and slot.shm_format != null) {
                        std.log.warn("capture: dmabuf frame failed, falling back to shm", .{});
                        slot.dmabuf_disabled = true;
                        slot.constraints_dirty = true;
                    } else {
                        slot.releaseSessionKeepFront();
                        slot.scheduleRestart();
                    }
                } else if (owner.streaming) {
                    slot.releaseSessionKeepFront();
                    slot.scheduleRestart();
                } else {
                    slot.releaseCaptureResources();
                }
            },
            .transform, .damage, .presentation_time => {},
        }
    }
};

fn containsModifier(modifiers: []const u64, target: u64) bool {
    for (modifiers) |mod| {
        if (mod == target) return true;
    }
    return false;
}

fn recordDmabufFormat(
    slot: *CaptureSlot,
    drm_format: u32,
    modifiers_array: *const wl.Array,
    vk_modifiers: ?[]const u64,
) void {
    const info = dmabuf.formatInfo(drm_format) orelse return;
    if (info.priority <= slot.dmabuf_format_priority) return;

    const raw_count = modifiers_array.size / @sizeOf(u64);
    if (raw_count == 0) return;
    const raw_ptr: [*]align(1) const u64 = @ptrCast(modifiers_array.data);

    var valid_mods: [dmabuf.max_modifiers]u64 = @splat(0);
    var valid_count: usize = 0;
    var has_linear = false;

    const scan_count = @min(raw_count, 1024);
    for (0..scan_count) |i| {
        const mod = raw_ptr[i];
        if (mod == dmabuf.drm_format_mod_invalid) continue;
        if (vk_modifiers) |allowed| {
            if (!containsModifier(allowed, mod)) continue;
        }
        if (mod == dmabuf.drm_format_mod_linear) has_linear = true;
        if (valid_count < dmabuf.max_modifiers) {
            valid_mods[valid_count] = mod;
            valid_count += 1;
        }
    }

    // Dawn requires explicit DRM modifiers supported by Vulkan; skip incompatible formats.
    if (valid_count == 0) return;

    slot.dmabuf_format = drm_format;
    slot.dmabuf_format_priority = info.priority;
    slot.dmabuf_modifiers = valid_mods;
    slot.dmabuf_modifier_count = valid_count;
    slot.dmabuf_has_linear = has_linear;
}

fn submitCaptureFrame(slot: *CaptureSlot) void {
    const owner = slot.owner;
    if (slot.buf_width == 0 or slot.buf_height == 0 or
        slot.buf_width > max_capture_dim_px or slot.buf_height > max_capture_dim_px)
    {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    }

    const force_shm = if (std.c.getenv("HATI_CAPTURE_MODE")) |v|
        std.mem.eql(u8, std.mem.span(v), "shm")
    else
        false;
    if (!force_shm and !slot.dmabuf_disabled and owner.dmabuf_mgr != null and slot.dmabuf_format != null) {
        if (submitNextDmaBufFrame(slot)) return;
        if (!slot.dmabuf_linear_only and slot.dmabuf_has_linear) {
            slot.dmabuf_linear_only = true;
            if (submitNextDmaBufFrame(slot)) return;
        }
        std.log.warn("capture: dmabuf allocation failed, falling back to shm", .{});
        slot.dmabuf_disabled = true;
    }

    if (owner.shm == null or slot.shm_format == null) {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    }

    slot.capture_idx = slot.pickFreeShmIndex();
    submitNextShmFrame(slot);
}

fn submitNextDmaBufFrame(slot: *CaptureSlot) bool {
    const owner = slot.owner;
    const session = slot.session orelse return false;
    const dmabuf_mgr = owner.dmabuf_mgr orelse return false;
    const drm_format = slot.dmabuf_format orelse return false;
    if (slot.frame != null) return true;

    const gbm = owner.gbm_dev.ensureOpen(slot.dmabuf_dev_id) orelse return false;
    const capture_idx = slot.pickFreeDmaBufIndex();
    const back = &slot.dmabuf_buffers[capture_idx];

    // End Dawn SharedTextureMemory access before the compositor writes to this buffer.
    back.endAccess();

    const mods = slot.dmabuf_modifiers[0..slot.dmabuf_modifier_count];
    if (!back.matches(slot.buf_width, slot.buf_height, drm_format, slot.dmabuf_linear_only)) {
        if (!back.allocate(
            gbm,
            dmabuf_mgr,
            slot.buf_width,
            slot.buf_height,
            drm_format,
            mods,
            slot.dmabuf_linear_only,
        )) {
            return false;
        }
    }

    const wl_buf = back.wl_buffer orelse return false;
    const frame = session.createFrame() catch return false;
    slot.frame = frame;
    slot.capture_backend = .dmabuf;
    slot.dmabuf_capture_idx = capture_idx;
    slot.in_flight_width = back.width;
    slot.in_flight_height = back.height;
    slot.capturing = true;
    frame.setListener(*CaptureSlot, ToplevelCapture.onFrame, slot);
    frame.attachBuffer(wl_buf);
    frame.damageBuffer(0, 0, @intCast(back.width), @intCast(back.height));
    frame.capture();
    return true;
}

fn submitNextShmFrame(slot: *CaptureSlot) void {
    const owner = slot.owner;
    const session = slot.session orelse {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    };
    const shm = owner.shm orelse {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    };
    const fmt = slot.shm_format orelse {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    };
    if (slot.frame != null) return;

    const back = &slot.shm_buffers[slot.capture_idx];
    if (!back.matches(slot.buf_width, slot.buf_height, fmt)) {
        if (!back.allocate(shm, slot.buf_width, slot.buf_height, fmt)) {
            if (owner.streaming) {
                slot.releaseSessionKeepFront();
                slot.scheduleRestart();
            } else {
                slot.releaseCaptureResources();
            }
            return;
        }
    }
    const wl_buf = back.wl_buffer orelse {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    };

    const frame = session.createFrame() catch {
        if (owner.streaming) {
            slot.releaseSessionKeepFront();
            slot.scheduleRestart();
        } else {
            slot.releaseCaptureResources();
        }
        return;
    };
    slot.frame = frame;
    slot.capture_backend = .shm;
    slot.in_flight_width = back.width;
    slot.in_flight_height = back.height;
    slot.capturing = true;
    frame.setListener(*CaptureSlot, ToplevelCapture.onFrame, slot);
    frame.attachBuffer(wl_buf);
    frame.damageBuffer(0, 0, @intCast(back.width), @intCast(back.height));
    frame.capture();
}

test "pickFreeDmaBufIndex avoids front and prev in 3-slot ring" {
    var slot: CaptureSlot = .{};
    try std.testing.expectEqual(@as(usize, 0), slot.pickFreeDmaBufIndex());

    slot.dmabuf_has_front = true;
    slot.dmabuf_front_idx = 0;
    try std.testing.expectEqual(@as(usize, 1), slot.pickFreeDmaBufIndex());

    slot.dmabuf_has_prev = true;
    slot.dmabuf_prev_idx = 0;
    slot.dmabuf_front_idx = 1;
    try std.testing.expectEqual(@as(usize, 2), slot.pickFreeDmaBufIndex());

    slot.dmabuf_prev_idx = 1;
    slot.dmabuf_front_idx = 2;
    try std.testing.expectEqual(@as(usize, 0), slot.pickFreeDmaBufIndex());
}

test "recordDmabufFormat filters MOD_INVALID and tracks linear" {
    var slot: CaptureSlot = .{};
    var only_invalid = [_]u64{dmabuf.drm_format_mod_invalid};
    var arr_invalid: wl.Array = .{
        .size = @sizeOf(@TypeOf(only_invalid)),
        .alloc = @sizeOf(@TypeOf(only_invalid)),
        .data = &only_invalid,
    };
    recordDmabufFormat(&slot, dmabuf.drm_format_argb8888, &arr_invalid, null);
    try std.testing.expect(slot.dmabuf_format == null);

    var mixed = [_]u64{ dmabuf.drm_format_mod_invalid, 0x0300_0000_0060_6010, dmabuf.drm_format_mod_linear };
    var arr_mixed: wl.Array = .{
        .size = @sizeOf(@TypeOf(mixed)),
        .alloc = @sizeOf(@TypeOf(mixed)),
        .data = &mixed,
    };
    const vk_allowed = [_]u64{dmabuf.drm_format_mod_linear};
    recordDmabufFormat(&slot, dmabuf.drm_format_xrgb8888, &arr_mixed, &vk_allowed);
    try std.testing.expectEqual(@as(?u32, dmabuf.drm_format_xrgb8888), slot.dmabuf_format);
    try std.testing.expectEqual(@as(usize, 1), slot.dmabuf_modifier_count);
    try std.testing.expect(slot.dmabuf_has_linear);
}

test "live dmabuf capture and dawn render" {
    if (std.c.getenv("HATI_LIVE_DMABUF_TEST") == null) return error.SkipZigTest;

    const wayland_mod = @import("wayland.zig");
    const reactor = @import("../runtime/loop.zig");
    const Compositor = @import("../gpu/compositor.zig").Compositor;

    const gpa = std.testing.allocator;
    var loop: reactor.Loop = undefined;
    try loop.init(.{});
    defer loop.deinit();

    var conn: wayland_mod.Connection = undefined;
    try conn.init(&loop, gpa);
    defer conn.deinit();

    try std.testing.expect(conn.dmabuf != null);
    try std.testing.expect(conn.capture.available());

    var comp: Compositor = undefined;
    comp.init(gpa);
    defer comp.deinit();
    const dev = try comp.ensureDevice();
    conn.capture.setGpuDevice(dev.gctx.device);
    std.debug.print(
        "\n[live-dmabuf] vk_bgra_mods={d} vk_rgba_mods={d}\n",
        .{ conn.capture.vk_bgra_mod_count, conn.capture.vk_rgba_mod_count },
    );

    const started = conn.capture.startStreaming(0);
    std.debug.print("\n[live-dmabuf] started={d}\n", .{started});
    try std.testing.expect(started > 0);

    var target_slot: ?*CaptureSlot = null;
    for (0..200) |_| {
        conn.cancelRead();
        if (conn.display.dispatch() != .SUCCESS) return error.WaylandDispatchFailed;
        for (&conn.capture.slots) |*slot| {
            if (slot.handle != null and slot.dmabuf_has_front) {
                target_slot = slot;
                break;
            }
        }
        if (target_slot != null) break;
    }

    const slot = target_slot orelse return error.NoDmabufFrameCaptured;
    const front = &slot.dmabuf_buffers[slot.dmabuf_front_idx];
    std.debug.print(
        "[live-dmabuf] slot={s} size={d}x{d} fmt=0x{x} mod=0x{x} planes={d} backend={s}\n",
        .{
            slot.appIdSlice(),
            front.width,
            front.height,
            front.drm_format,
            front.modifier,
            front.plane_count,
            @tagName(slot.active_backend),
        },
    );
    try std.testing.expectEqual(BufferBackend.dmabuf, slot.active_backend);

    const preview = slot.acquireGpuPreview(dev.gctx.device, dev.gctx.queue) orelse
        return error.DmaBufImportFailed;
    try std.testing.expectEqual(BufferBackend.dmabuf, slot.active_backend);

    var dl: z3d.ui.UiDrawList = .init(gpa);
    defer dl.deinit();
    try dl.addExternalTexture(
        @ptrCast(preview.view),
        .{ 0, 0, 1, 1 },
        .{
            .x = 0,
            .y = 0,
            .w = 64,
            .h = 64,
            .tint = .{ 1, 1, 1, 1 },
            .radii = .{ 0, 0, 0, 0 },
        },
        preview.force_opaque,
    );

    const rgba = try comp.renderOffscreenRgba(.{ .draw_list = &dl }, 64, 64, gpa);
    defer gpa.free(rgba);

    var non_zero_pixels: usize = 0;
    var i: usize = 0;
    while (i + 3 < rgba.len) : (i += 4) {
        if (rgba[i] != 0 or rgba[i + 1] != 0 or rgba[i + 2] != 0) {
            non_zero_pixels += 1;
        }
    }
    std.debug.print("[live-dmabuf] rendered 64x64 non_zero_pixels={d}/4096\n", .{non_zero_pixels});
    try std.testing.expect(non_zero_pixels > 0);

    // Cycle 4 more frames to verify triple-buffer export/re-capture with zero errors.
    var prev_seq = slot.dmabuf_front_seq;
    for (0..4) |cycle| {
        slot.consumed = true;
        conn.capture.pumpStreaming();
        _ = conn.display.flush();
        var got_next = false;
        for (0..100) |_| {
            conn.cancelRead();
            if (conn.display.dispatchPending() != .SUCCESS) break;
            if (slot.dmabuf_front_seq != prev_seq) {
                got_next = true;
                break;
            }
            // Capture may wait for window damage; do not block indefinitely.
            var pfd = [_]std.posix.pollfd{.{
                .fd = conn.display.getFd(),
                .events = std.posix.POLL.IN,
                .revents = 0,
            }};
            const ready = std.posix.poll(&pfd, 15) catch 0;
            if (ready <= 0) break;
            if (conn.display.dispatch() != .SUCCESS) break;
            if (slot.dmabuf_front_seq != prev_seq) {
                got_next = true;
                break;
            }
        }
        if (got_next) {
            prev_seq = slot.dmabuf_front_seq;
            const next_preview = slot.acquireGpuPreview(dev.gctx.device, dev.gctx.queue) orelse
                return error.DmaBufReimportFailed;
            dl.clear();
            try dl.addExternalTexture(
                @ptrCast(next_preview.view),
                .{ 0, 0, 1, 1 },
                .{ .x = 0, .y = 0, .w = 64, .h = 64, .tint = .{ 1, 1, 1, 1 }, .radii = .{ 0, 0, 0, 0 } },
                next_preview.force_opaque,
            );
            const next_rgba = try comp.renderOffscreenRgba(.{ .draw_list = &dl }, 64, 64, gpa);
            gpa.free(next_rgba);
            std.debug.print("[live-dmabuf] cycle {d}: ok (front_idx={d})\n", .{ cycle, slot.dmabuf_front_idx });
        } else {
            std.debug.print("[live-dmabuf] cycle {d}: idle (no window damage)\n", .{cycle});
            break;
        }
    }

    conn.capture.stopStreaming();
}

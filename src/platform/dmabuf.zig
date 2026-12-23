const std = @import("std");
const client = @import("wayland").client;
const wl = client.wl;
const zwp = client.zwp;
const linux = std.os.linux;
const z3d = @import("z3d");
const wgpu = z3d.zgpu.wgpu;

pub const max_planes: usize = 3;
pub const max_modifiers: usize = 64;

pub const drm_format_mod_linear: u64 = 0;
pub const drm_format_mod_invalid: u64 = 0x00ff_ffff_ffff_ffff;

pub const drm_format_argb8888: u32 = fourcc('A', 'R', '2', '4');
pub const drm_format_xrgb8888: u32 = fourcc('X', 'R', '2', '4');
pub const drm_format_abgr8888: u32 = fourcc('A', 'B', '2', '4');
pub const drm_format_xbgr8888: u32 = fourcc('X', 'B', '2', '4');

const gbm_bo_use_rendering: u32 = 1 << 2;
const gbm_bo_use_linear: u32 = 1 << 4;

const drm_node_primary: usize = 0;
const drm_node_render: usize = 2;

comptime {
    std.debug.assert(max_planes == 3);
    std.debug.assert(max_modifiers > 0);
}

fn fourcc(a: u8, b: u8, c: u8, d: u8) u32 {
    return @as(u32, a) |
        (@as(u32, b) << 8) |
        (@as(u32, c) << 16) |
        (@as(u32, d) << 24);
}

const GbmDeviceHandle = opaque {};
const GbmBoHandle = opaque {};

const DrmDevice = extern struct {
    nodes: [*]?[*:0]u8,
    available_nodes: c_int,
};

extern "c" fn gbm_create_device(fd: c_int) ?*GbmDeviceHandle;
extern "c" fn gbm_device_destroy(gbm: *GbmDeviceHandle) void;
extern "c" fn gbm_bo_create(
    gbm: *GbmDeviceHandle,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
) ?*GbmBoHandle;
extern "c" fn gbm_bo_create_with_modifiers2(
    gbm: *GbmDeviceHandle,
    width: u32,
    height: u32,
    format: u32,
    modifiers: [*]const u64,
    count: c_uint,
    flags: u32,
) ?*GbmBoHandle;
extern "c" fn gbm_bo_destroy(bo: *GbmBoHandle) void;
extern "c" fn gbm_bo_get_plane_count(bo: *GbmBoHandle) c_int;
extern "c" fn gbm_bo_get_fd(bo: *GbmBoHandle) c_int;
extern "c" fn gbm_bo_get_fd_for_plane(bo: *GbmBoHandle, plane: c_int) c_int;
extern "c" fn gbm_bo_get_stride(bo: *GbmBoHandle) u32;
extern "c" fn gbm_bo_get_stride_for_plane(bo: *GbmBoHandle, plane: c_int) u32;
extern "c" fn gbm_bo_get_offset(bo: *GbmBoHandle, plane: c_int) u32;
extern "c" fn gbm_bo_get_modifier(bo: *GbmBoHandle) u64;

extern "c" fn drmGetDeviceFromDevId(
    dev_id: linux.dev_t,
    flags: u32,
    device: *?*DrmDevice,
) c_int;
extern "c" fn drmFreeDevice(device: *?*DrmDevice) void;

pub const DmaBufFormatInfo = struct {
    wgpu_format: wgpu.TextureFormat,
    force_opaque: bool,
    priority: u8,
};

pub fn formatInfo(drm_format: u32) ?DmaBufFormatInfo {
    return switch (drm_format) {
        drm_format_argb8888 => .{
            .wgpu_format = .bgra8_unorm,
            .force_opaque = false,
            .priority = 4,
        },
        drm_format_xrgb8888 => .{
            .wgpu_format = .bgra8_unorm,
            .force_opaque = true,
            .priority = 3,
        },
        drm_format_abgr8888 => .{
            .wgpu_format = .rgba8_unorm,
            .force_opaque = false,
            .priority = 2,
        },
        drm_format_xbgr8888 => .{
            .wgpu_format = .rgba8_unorm,
            .force_opaque = true,
            .priority = 1,
        },
        else => null,
    };
}

/// Cached DRM render node and GBM allocator device for DMA-BUF allocation.
pub const GbmDevice = struct {
    drm_fd: i32 = -1,
    gbm: ?*GbmDeviceHandle = null,
    dev_id: linux.dev_t = 0,
    has_dev_id: bool = false,

    pub fn deinit(self: *GbmDevice) void {
        if (self.gbm) |gbm| {
            gbm_device_destroy(gbm);
            self.gbm = null;
        }
        if (self.drm_fd >= 0) {
            _ = linux.close(self.drm_fd);
            self.drm_fd = -1;
        }
        self.dev_id = 0;
        self.has_dev_id = false;
    }

    pub fn ensureOpen(self: *GbmDevice, dev_id: ?linux.dev_t) ?*GbmDeviceHandle {
        if (self.gbm) |gbm| {
            if (dev_id) |want| {
                if (self.has_dev_id and self.dev_id == want) return gbm;
            } else {
                return gbm;
            }
        }

        self.deinit();

        const fd = openDrmNode(dev_id);
        if (fd < 0) return null;

        const gbm = gbm_create_device(fd) orelse {
            _ = linux.close(fd);
            return null;
        };

        self.drm_fd = fd;
        self.gbm = gbm;
        if (dev_id) |want| {
            self.dev_id = want;
            self.has_dev_id = true;
        } else {
            self.dev_id = 0;
            self.has_dev_id = false;
        }
        return gbm;
    }
};

fn openDrmNode(dev_id: ?linux.dev_t) i32 {
    if (dev_id) |id| {
        var drm_dev: ?*DrmDevice = null;
        if (drmGetDeviceFromDevId(id, 0, &drm_dev) == 0) {
            defer drmFreeDevice(&drm_dev);
            if (drm_dev) |dev| {
                if ((dev.available_nodes & (@as(c_int, 1) << drm_node_render)) != 0) {
                    if (dev.nodes[drm_node_render]) |path| {
                        const fd = openPathRdWr(path);
                        if (fd >= 0) return fd;
                    }
                }
                if ((dev.available_nodes & (@as(c_int, 1) << drm_node_primary)) != 0) {
                    if (dev.nodes[drm_node_primary]) |path| {
                        const fd = openPathRdWr(path);
                        if (fd >= 0) return fd;
                    }
                }
            }
        }
    }
    return openPathRdWr("/dev/dri/renderD128");
}

fn openPathRdWr(path: [*:0]const u8) i32 {
    const rc = linux.open(path, .{ .ACCMODE = .RDWR, .CLOEXEC = true }, 0);
    if (linux.errno(rc) != .SUCCESS) return -1;
    return @intCast(rc);
}

pub const DmaBufBuffer = struct {
    bo: ?*GbmBoHandle = null,
    wl_buffer: ?*wl.Buffer = null,
    plane_fds: [max_planes]i32 = @splat(-1),
    offsets: [max_planes]u64 = @splat(0),
    strides: [max_planes]u32 = @splat(0),
    plane_count: u32 = 0,
    width: u32 = 0,
    height: u32 = 0,
    drm_format: u32 = 0,
    modifier: u64 = drm_format_mod_invalid,
    wgpu_format: wgpu.TextureFormat = .bgra8_unorm,
    force_opaque: bool = true,
    linear_only: bool = false,

    gpu_device: ?wgpu.Device = null,
    shared_mem: ?wgpu.SharedTextureMemory = null,
    gpu_tex: ?wgpu.Texture = null,
    gpu_view: ?wgpu.TextureView = null,
    access_active: bool = false,
    wrapped_seq: u64 = 0,

    pub fn endAccess(self: *DmaBufBuffer) void {
        if (!self.access_active) return;
        if (self.shared_mem) |mem| {
            if (self.gpu_tex) |tex| {
                _ = z3d.zgpu.endDmaBufTextureAccess(mem, tex);
            }
        }
        self.access_active = false;
    }

    pub fn releaseGpu(self: *DmaBufBuffer) void {
        self.endAccess();
        if (self.gpu_view) |view| {
            view.release();
            self.gpu_view = null;
        }
        if (self.gpu_tex) |tex| {
            tex.release();
            self.gpu_tex = null;
        }
        if (self.shared_mem) |mem| {
            z3d.zgpu.releaseSharedTextureMemory(mem);
            self.shared_mem = null;
        }
        self.gpu_device = null;
        self.wrapped_seq = 0;
    }

    pub fn deinit(self: *DmaBufBuffer) void {
        self.releaseGpu();
        if (self.wl_buffer) |buf| {
            buf.destroy();
            self.wl_buffer = null;
        }
        for (&self.plane_fds) |*fd| {
            if (fd.* >= 0) {
                _ = linux.close(fd.*);
                fd.* = -1;
            }
        }
        if (self.bo) |bo| {
            gbm_bo_destroy(bo);
            self.bo = null;
        }
        self.* = .{};
    }

    pub fn matches(
        self: *const DmaBufBuffer,
        width: u32,
        height: u32,
        drm_format: u32,
        linear_only: bool,
    ) bool {
        if (self.wl_buffer == null or self.bo == null) return false;
        if (self.width != width or self.height != height) return false;
        if (self.drm_format != drm_format) return false;
        if (linear_only and self.modifier != drm_format_mod_linear) return false;
        return self.linear_only == linear_only;
    }

    pub fn allocate(
        self: *DmaBufBuffer,
        gbm: *GbmDeviceHandle,
        dmabuf_mgr: *zwp.LinuxDmabufV1,
        width: u32,
        height: u32,
        drm_format: u32,
        modifiers: []const u64,
        linear_only: bool,
    ) bool {
        std.debug.assert(width > 0);
        std.debug.assert(height > 0);

        const info = formatInfo(drm_format) orelse return false;
        self.deinit();

        const bo = allocateBo(gbm, width, height, drm_format, modifiers, linear_only) orelse {
            return false;
        };
        self.bo = bo;

        const modifier = gbm_bo_get_modifier(bo);
        if (modifier == drm_format_mod_invalid) {
            self.deinit();
            return false;
        }

        const raw_planes = gbm_bo_get_plane_count(bo);
        if (raw_planes <= 0 or raw_planes > max_planes) {
            self.deinit();
            return false;
        }
        const plane_count: u32 = @intCast(raw_planes);

        for (0..plane_count) |idx| {
            const plane_i: c_int = @intCast(idx);
            const fd = if (plane_count == 1)
                gbm_bo_get_fd(bo)
            else
                gbm_bo_get_fd_for_plane(bo, plane_i);
            if (fd < 0) {
                self.deinit();
                return false;
            }
            const stride = if (plane_count == 1)
                gbm_bo_get_stride(bo)
            else
                gbm_bo_get_stride_for_plane(bo, plane_i);
            if (stride == 0) {
                self.plane_fds[idx] = fd;
                self.deinit();
                return false;
            }
            self.plane_fds[idx] = fd;
            self.offsets[idx] = gbm_bo_get_offset(bo, plane_i);
            self.strides[idx] = stride;
        }

        const params = dmabuf_mgr.createParams() catch {
            self.deinit();
            return false;
        };
        defer params.destroy();

        const mod_hi: u32 = @truncate(modifier >> 32);
        const mod_lo: u32 = @truncate(modifier);
        for (0..plane_count) |idx| {
            params.add(
                self.plane_fds[idx],
                @intCast(idx),
                @intCast(self.offsets[idx]),
                self.strides[idx],
                mod_hi,
                mod_lo,
            );
        }

        const wl_buf = params.createImmed(
            @intCast(width),
            @intCast(height),
            drm_format,
            .{},
        ) catch {
            self.deinit();
            return false;
        };

        self.wl_buffer = wl_buf;
        self.plane_count = plane_count;
        self.width = width;
        self.height = height;
        self.drm_format = drm_format;
        self.modifier = modifier;
        self.wgpu_format = info.wgpu_format;
        self.force_opaque = info.force_opaque;
        self.linear_only = linear_only;
        return true;
    }

    /// Imports this DMA-BUF into Dawn SharedTextureMemory once per buffer and
    /// begins synchronized access whenever `frame_seq` advances.
    pub fn acquireTextureView(
        self: *DmaBufBuffer,
        device: wgpu.Device,
        frame_seq: u64,
    ) ?wgpu.TextureView {
        if (self.plane_count == 0 or self.plane_fds[0] < 0) return null;

        if (self.gpu_device != device or
            self.shared_mem == null or
            self.gpu_tex == null or
            self.gpu_view == null)
        {
            self.releaseGpu();

            var plane_fds_c: [max_planes]c_int = @splat(-1);
            var plane_offsets_u32: [max_planes]u32 = @splat(0);
            for (0..self.plane_count) |idx| {
                plane_fds_c[idx] = self.plane_fds[idx];
                plane_offsets_u32[idx] = @intCast(self.offsets[idx]);
            }

            const mem = z3d.zgpu.importDmaBufSharedTextureMemory(
                device,
                self.width,
                self.height,
                self.drm_format,
                self.modifier,
                plane_fds_c[0..self.plane_count],
                plane_offsets_u32[0..self.plane_count],
                self.strides[0..self.plane_count],
            ) orelse return null;

            const tex = z3d.zgpu.createSharedDmaBufTexture(
                mem,
                self.width,
                self.height,
                self.wgpu_format,
            ) orelse {
                z3d.zgpu.releaseSharedTextureMemory(mem);
                return null;
            };

            const view = tex.createView(.{
                .format = self.wgpu_format,
                .dimension = .tvdim_2d,
                .mip_level_count = 1,
                .array_layer_count = 1,
            });

            self.gpu_device = device;
            self.shared_mem = mem;
            self.gpu_tex = tex;
            self.gpu_view = view;
            self.access_active = false;
            self.wrapped_seq = 0;
        }

        if (self.access_active and self.wrapped_seq == frame_seq) {
            return self.gpu_view.?;
        }
        if (self.access_active) {
            self.endAccess();
        }

        if (!z3d.zgpu.beginDmaBufTextureAccess(
            device,
            self.shared_mem.?,
            self.gpu_tex.?,
            self.plane_fds[0],
        )) {
            return null;
        }
        self.access_active = true;
        self.wrapped_seq = frame_seq;
        return self.gpu_view.?;
    }
};

fn allocateBo(
    gbm: *GbmDeviceHandle,
    width: u32,
    height: u32,
    drm_format: u32,
    modifiers: []const u64,
    linear_only: bool,
) ?*GbmBoHandle {
    if (linear_only) {
        const linear_mods = [_]u64{drm_format_mod_linear};
        if (gbm_bo_create_with_modifiers2(
            gbm,
            width,
            height,
            drm_format,
            &linear_mods,
            linear_mods.len,
            gbm_bo_use_rendering,
        )) |bo| {
            return bo;
        }
        return gbm_bo_create(
            gbm,
            width,
            height,
            drm_format,
            gbm_bo_use_rendering | gbm_bo_use_linear,
        );
    }

    if (modifiers.len > 0) {
        if (gbm_bo_create_with_modifiers2(
            gbm,
            width,
            height,
            drm_format,
            modifiers.ptr,
            @intCast(modifiers.len),
            gbm_bo_use_rendering,
        )) |bo| {
            return bo;
        }
    }

    const linear_mods = [_]u64{drm_format_mod_linear};
    return gbm_bo_create_with_modifiers2(
        gbm,
        width,
        height,
        drm_format,
        &linear_mods,
        linear_mods.len,
        gbm_bo_use_rendering,
    );
}

test "dmabuf formatInfo maps supported DRM fourccs with priority" {
    const argb = formatInfo(drm_format_argb8888).?;
    try std.testing.expectEqual(wgpu.TextureFormat.bgra8_unorm, argb.wgpu_format);
    try std.testing.expect(!argb.force_opaque);

    const xrgb = formatInfo(drm_format_xrgb8888).?;
    try std.testing.expectEqual(wgpu.TextureFormat.bgra8_unorm, xrgb.wgpu_format);
    try std.testing.expect(xrgb.force_opaque);
    try std.testing.expect(argb.priority > xrgb.priority);

    const abgr = formatInfo(drm_format_abgr8888).?;
    try std.testing.expectEqual(wgpu.TextureFormat.rgba8_unorm, abgr.wgpu_format);
    try std.testing.expect(!abgr.force_opaque);
    try std.testing.expect(xrgb.priority > abgr.priority);

    const xbgr = formatInfo(drm_format_xbgr8888).?;
    try std.testing.expectEqual(wgpu.TextureFormat.rgba8_unorm, xbgr.wgpu_format);
    try std.testing.expect(xbgr.force_opaque);
    try std.testing.expect(abgr.priority > xbgr.priority);

    try std.testing.expect(formatInfo(0) == null);
}

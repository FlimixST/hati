const std = @import("std");
const z3d = @import("z3d");
const fontconfig = @import("fontconfig.zig");
const palette = @import("palette.zig");

const image_budget_bytes_max: usize = 96 * 1024 * 1024;
const image_entries_max: usize = 256;
const failed_images_max: usize = 2048;
const upload_batch_max: usize = 2;
const pixmaps_max: usize = 128;
const pixmap_dim_px_max: u32 = 8192;
const pixmap_key_hash_seed: u64 = 0x5049584d41505f31;

pub const pixmap_uri_prefix = "pixmap://";

pub const PixmapFormat = enum {
    rgba,
    argb,
};

const MemoryPixmap = struct {
    width: u32,
    height: u32,
    pixels: []u8,
    revision: u64,
};

// Ref-count process-global z3d init so hot-reload can overlap old and new runtimes.
var z3d_refcount: usize = 0;

pub const AcquireImageResult = union(enum) {
    ready: z3d.gpu.CachedTexture,
    loading,
    failed,
};

pub const UiAssets = struct {
    allocator: std.mem.Allocator = undefined,
    io: std.Io = undefined,
    base_dir: []const u8 = ".",
    z3d_ready: bool = false,
    fonts: ?z3d.ui.FontAtlas = null,
    default_font: ?z3d.ui.FontId = null,
    font_paths: std.StringHashMapUnmanaged(z3d.ui.FontId) = .empty,
    svgs: ?z3d.ui.SvgCache = null,
    tex_cache: z3d.gpu.TextureCache = .{},
    image_loader: z3d.core.AsyncImageLoader = .{},
    loader_ready: bool = false,
    images_dirty: std.atomic.Value(bool) = .init(false),
    failed_images: std.AutoHashMapUnmanaged(u64, void) = .empty,
    pixmaps: std.AutoHashMapUnmanaged(u64, MemoryPixmap) = .empty,
    pixmap_revision: u64 = 0,
    wake_fn: ?*const fn (?*anyopaque) void = null,
    wake_ctx: ?*anyopaque = null,

    pub fn init(
        self: *UiAssets,
        allocator: std.mem.Allocator,
        io: std.Io,
        wake_fn: ?*const fn (?*anyopaque) void,
        wake_ctx: ?*anyopaque,
    ) void {
        self.* = .{
            .allocator = allocator,
            .io = io,
            .wake_fn = wake_fn,
            .wake_ctx = wake_ctx,
        };
        self.tex_cache.init(allocator, .{
            .budget_bytes_max = image_budget_bytes_max,
            .entries_max = image_entries_max,
        });
    }

    /// Releases GPU-owned textures before destroying the WebGPU device.
    pub fn releaseGpu(self: *UiAssets) void {
        self.tex_cache.clear();
    }

    pub fn deinit(self: *UiAssets) void {
        if (self.loader_ready) {
            self.image_loader.deinit();
            self.loader_ready = false;
        }
        self.tex_cache.deinit();
        self.failed_images.deinit(self.allocator);

        var pit = self.pixmaps.valueIterator();
        while (pit.next()) |entry| self.allocator.free(entry.pixels);
        self.pixmaps.deinit(self.allocator);

        var fit = self.font_paths.keyIterator();
        while (fit.next()) |k| self.allocator.free(k.*);
        self.font_paths.deinit(self.allocator);

        if (self.fonts) |*f| f.deinit();
        if (self.svgs) |*s| s.deinit();
        if (self.z3d_ready) {
            self.z3d_ready = false;
            std.debug.assert(z3d_refcount > 0);
            z3d_refcount -= 1;
            if (z3d_refcount == 0) {
                z3d.deinitGlobal();
            }
        }
        self.* = .{};
    }

    pub fn ensureZ3d(self: *UiAssets) void {
        if (self.z3d_ready) return;
        if (z3d_refcount == 0) {
            z3d.initGlobal(self.allocator) catch |err| {
                std.log.err("z3d init failed: {t}", .{err});
                return;
            };
        }
        z3d_refcount += 1;
        self.z3d_ready = true;
    }

    pub fn ensureFonts(self: *UiAssets) !*z3d.ui.FontAtlas {
        if (self.fonts == null) {
            self.fonts = try z3d.ui.FontAtlas.init(self.allocator, 2048);
            fontconfig.loadFallbackChain(self.allocator, &self.fonts.?, &self.default_font);
        }
        return &self.fonts.?;
    }

    pub fn resolveFont(self: *UiAssets, opt_path: ?[]const u8) ?z3d.ui.FontId {
        if (opt_path) |path| {
            if (path.len > 0) {
                if (self.font_paths.get(path)) |cached| return cached;
                if (self.fonts) |*fonts| {
                    if (self.loadFontSpec(fonts, path)) |id| {
                        const owned = self.allocator.dupe(u8, path) catch return id;
                        self.font_paths.put(self.allocator, owned, id) catch {
                            self.allocator.free(owned);
                        };
                        return id;
                    }
                }
            }
        }
        return self.default_font;
    }

    fn loadFontSpec(self: *UiAssets, fonts: *z3d.ui.FontAtlas, spec: []const u8) ?z3d.ui.FontId {
        const hash_idx = std.mem.findScalar(u8, spec, '#');
        const raw_file = if (hash_idx) |idx| spec[0..idx] else spec;
        const var_part = if (hash_idx) |idx| spec[idx + 1 ..] else "";
        if (raw_file.len == 0) return null;

        var resolved_alloc: ?[]u8 = null;
        defer if (resolved_alloc) |buf| self.allocator.free(buf);
        const file_path: []const u8 = if (std.fs.path.isAbsolute(raw_file))
            raw_file
        else blk: {
            const joined = std.fs.path.join(
                self.allocator,
                &.{ self.base_dir, raw_file },
            ) catch return null;
            resolved_alloc = joined;
            break :blk joined;
        };

        const id = fonts.loadFontFile(file_path) catch return null;
        if (var_part.len > 0) {
            var tags: [8]u32 = undefined;
            var vals: [8]f32 = undefined;
            var count: usize = 0;
            var it = std.mem.splitScalar(u8, var_part, ',');
            while (it.next()) |pair| {
                if (count >= 8) break;
                const eq = std.mem.findScalar(u8, pair, '=') orelse continue;
                const tag_str = std.mem.trim(u8, pair[0..eq], " \t");
                const val_str = std.mem.trim(u8, pair[eq + 1 ..], " \t");
                if (tag_str.len != 4) continue;
                const val = std.fmt.parseFloat(f32, val_str) catch continue;
                tags[count] = std.mem.readInt(u32, tag_str[0..4], .big);
                vals[count] = val;
                count += 1;
            }
            if (count > 0) {
                fonts.setVariations(id, tags[0..count], vals[0..count]);
            }
        }
        return id;
    }

    pub fn ensureSvgs(self: *UiAssets) !*z3d.ui.SvgCache {
        if (self.svgs == null) {
            self.svgs = try z3d.ui.SvgCache.init(self.allocator, 2048);
        }
        return &self.svgs.?;
    }

    pub fn clearSvgs(self: *UiAssets) void {
        if (self.svgs) |*svgs| svgs.clear();
    }

    pub fn maybeRecycleSvgs(self: *UiAssets) bool {
        const svgs = &(self.svgs orelse return false);
        const used_h = svgs.atlas.cursor_y + svgs.atlas.shelf_h;
        // Recycle between frames before animated SVGs exhaust the shelf atlas.
        if (used_h * 10 >= svgs.atlas.height * 9) {
            self.clearSvgs();
            return true;
        }
        return false;
    }

    fn ensureImageLoader(self: *UiAssets) !void {
        self.ensureZ3d();
        if (self.loader_ready) return;
        try self.image_loader.init(self.allocator, self.io, .{
            .worker_count = 2,
            .on_ready = onImageDecoded,
            .on_ready_ctx = self,
        });
        self.loader_ready = true;
    }

    fn onImageDecoded(ctx: ?*anyopaque) void {
        const self: *UiAssets = @ptrCast(@alignCast(ctx.?));
        self.images_dirty.store(true, .release);
        if (self.wake_fn) |wake| wake(self.wake_ctx);
    }

    /// Looks up a GPU-cached image or queues an async background decode without blocking.
    pub fn acquireImageGpu(
        self: *UiAssets,
        raw_path: []const u8,
        max_dim_px: u32,
    ) AcquireImageResult {
        std.debug.assert(max_dim_px > 0);
        if (raw_path.len == 0) return .failed;

        const bucket = imageSizeBucket(max_dim_px);
        var owned_path: ?[]u8 = null;
        defer if (owned_path) |buf| self.allocator.free(buf);
        const resolved: []const u8 = if (std.fs.path.isAbsolute(raw_path))
            raw_path
        else blk: {
            const joined = std.fs.path.join(
                self.allocator,
                &.{ self.base_dir, raw_path },
            ) catch return .failed;
            owned_path = joined;
            break :blk joined;
        };

        const key_hash = std.hash.Wyhash.hash(bucket, resolved);
        if (self.tex_cache.get(key_hash)) |cached| {
            return .{ .ready = cached };
        }
        if (self.failed_images.contains(key_hash)) {
            return .failed;
        }

        self.ensureImageLoader() catch return .failed;
        _ = self.image_loader.request(key_hash, resolved, bucket) catch return .failed;
        return .loading;
    }

    /// Uploads a bounded batch of decoded images to GPU VRAM. Returns true if any finished.
    pub fn pumpImages(self: *UiAssets, device: ?*z3d.gpu.Device) bool {
        if (!self.loader_ready) return false;
        const dev = device orelse return false;
        if (!self.images_dirty.swap(false, .acq_rel)) return false;

        var batch: [upload_batch_max]z3d.core.CompletedImage = undefined;
        const count = self.image_loader.pollCompleted(&batch);
        if (count == 0) return false;

        if (count == upload_batch_max) {
            self.images_dirty.store(true, .release);
            if (self.wake_fn) |wake| wake(self.wake_ctx);
        }

        var changed = false;
        for (batch[0..count]) |*item| {
            if (item.image) |*img| {
                defer img.deinit(self.allocator);
                _ = self.tex_cache.putRgba(
                    dev,
                    item.key_hash,
                    img.width,
                    img.height,
                    img.pixels,
                ) catch {
                    self.recordFailedImage(item.key_hash);
                    continue;
                };
                changed = true;
            } else {
                self.recordFailedImage(item.key_hash);
            }
        }
        return changed;
    }

    fn recordFailedImage(self: *UiAssets, key_hash: u64) void {
        if (self.failed_images.count() >= failed_images_max) {
            self.failed_images.clearRetainingCapacity();
        }
        self.failed_images.put(self.allocator, key_hash, {}) catch {};
    }

    pub fn registerPixmap(
        self: *UiAssets,
        key: []const u8,
        width: u32,
        height: u32,
        raw_bytes: []const u8,
        format: PixmapFormat,
    ) !void {
        if (key.len == 0) return error.InvalidPixmapKey;
        if (width == 0 or height == 0) return error.InvalidPixmapSize;
        if (width > pixmap_dim_px_max or height > pixmap_dim_px_max) {
            return error.InvalidPixmapSize;
        }
        const byte_count: usize = @as(usize, width) * @as(usize, height) * 4;
        if (raw_bytes.len < byte_count) return error.InvalidPixmapData;

        const key_hash = pixmapKeyHash(key);
        if (!self.pixmaps.contains(key_hash) and self.pixmaps.count() >= pixmaps_max) {
            return error.PixmapLimitReached;
        }

        const pixels = try self.allocator.alloc(u8, byte_count);
        errdefer self.allocator.free(pixels);

        switch (format) {
            .rgba => @memcpy(pixels, raw_bytes[0..byte_count]),
            .argb => convertArgbToRgba(raw_bytes[0..byte_count], pixels),
        }

        const gop = try self.pixmaps.getOrPut(self.allocator, key_hash);
        if (gop.found_existing) {
            self.allocator.free(gop.value_ptr.pixels);
        }
        self.pixmap_revision += 1;
        gop.value_ptr.* = .{
            .width = width,
            .height = height,
            .pixels = pixels,
            .revision = self.pixmap_revision,
        };
    }

    pub fn unregisterPixmap(self: *UiAssets, key: []const u8) void {
        if (key.len == 0) return;
        const key_hash = pixmapKeyHash(key);
        if (self.pixmaps.fetchRemove(key_hash)) |removed| {
            self.allocator.free(removed.value.pixels);
        }
    }

    pub fn acquirePixmapGpu(
        self: *UiAssets,
        device: *z3d.gpu.Device,
        raw_path: []const u8,
    ) AcquireImageResult {
        if (raw_path.len == 0) return .failed;
        const key_hash = pixmapKeyHash(raw_path);
        const entry = self.pixmaps.get(key_hash) orelse return .failed;
        const tex_key = pixmapTextureHash(key_hash, entry.revision);
        if (self.tex_cache.get(tex_key)) |cached| {
            return .{ .ready = cached };
        }
        const uploaded = self.tex_cache.putRgba(
            device,
            tex_key,
            entry.width,
            entry.height,
            entry.pixels,
        ) catch return .failed;
        return .{ .ready = uploaded };
    }

    pub fn extractSeed(self: *UiAssets, raw_path: []const u8) ![3]u8 {
        self.ensureZ3d();
        return palette.extractSeedFromFile(self.allocator, self.io, self.base_dir, raw_path);
    }

    /// Creates a pixelated crop of an existing in-memory pixmap and stores it under dst_uri.
    pub fn createMosaicPixmap(
        self: *UiAssets,
        src_uri: []const u8,
        dst_uri: []const u8,
        crop_x: u32,
        crop_y: u32,
        crop_w: u32,
        crop_h: u32,
        block_px: u32,
    ) !void {
        if (crop_w == 0 or crop_h == 0) return error.InvalidPixmap;
        const src = self.pixmaps.get(pixmapKeyHash(src_uri)) orelse return error.PixmapNotFound;
        if (crop_x >= src.width or crop_y >= src.height) return error.InvalidPixmap;

        const w = @min(crop_w, src.width - crop_x);
        const h = @min(crop_h, src.height - crop_y);
        if (w == 0 or h == 0) return error.InvalidPixmap;

        const step = @max(block_px, 2);
        const out = try self.allocator.alloc(u8, @as(usize, w) * @as(usize, h) * 4);
        defer self.allocator.free(out);

        var by: u32 = 0;
        while (by < h) : (by += step) {
            const bh = @min(step, h - by);
            var bx: u32 = 0;
            while (bx < w) : (bx += step) {
                const bw = @min(step, w - bx);
                var sum_r: u64 = 0;
                var sum_g: u64 = 0;
                var sum_b: u64 = 0;
                var sum_a: u64 = 0;
                const count: u64 = @as(u64, bw) * @as(u64, bh);

                for (0..bh) |dy| {
                    const sy: usize = @as(usize, crop_y + by) + dy;
                    const row_off = sy * @as(usize, src.width) * 4;
                    for (0..bw) |dx| {
                        const sx: usize = @as(usize, crop_x + bx) + dx;
                        const p = row_off + sx * 4;
                        sum_r += src.pixels[p + 0];
                        sum_g += src.pixels[p + 1];
                        sum_b += src.pixels[p + 2];
                        sum_a += src.pixels[p + 3];
                    }
                }

                const avg = [4]u8{
                    @intCast(sum_r / count),
                    @intCast(sum_g / count),
                    @intCast(sum_b / count),
                    @intCast(sum_a / count),
                };
                for (0..bh) |dy| {
                    const dst_row = (@as(usize, by) + dy) * @as(usize, w) * 4;
                    for (0..bw) |dx| {
                        const p = dst_row + (@as(usize, bx) + dx) * 4;
                        @memcpy(out[p .. p + 4], &avg);
                    }
                }
            }
        }

        try self.registerPixmap(dst_uri, w, h, out, .rgba);
    }
};

fn pixmapKeyHash(key: []const u8) u64 {
    return std.hash.Wyhash.hash(pixmap_key_hash_seed, key);
}

fn pixmapTextureHash(key_hash: u64, revision: u64) u64 {
    return std.hash.Wyhash.hash(revision, std.mem.asBytes(&key_hash));
}

fn convertArgbToRgba(source: []const u8, target: []u8) void {
    std.debug.assert(source.len == target.len);
    std.debug.assert(source.len % 4 == 0);
    var offset: usize = 0;
    while (offset < source.len) : (offset += 4) {
        target[offset + 0] = source[offset + 1];
        target[offset + 1] = source[offset + 2];
        target[offset + 2] = source[offset + 3];
        target[offset + 3] = source[offset + 0];
    }
}

fn imageSizeBucket(max_dim_px: u32) u32 {
    if (max_dim_px <= 64) return 64;
    if (max_dim_px <= 128) return 128;
    if (max_dim_px <= 256) return 256;
    if (max_dim_px <= 512) return 512;
    if (max_dim_px <= 1024) return 1024;
    return 2048;
}

test "registerPixmap converts ARGB to RGBA and replaces cleanly" {
    var assets: UiAssets = .{};
    assets.init(std.testing.allocator, std.testing.io, null, null);
    defer assets.deinit();

    const argb = [_]u8{ 0x80, 0x11, 0x22, 0x33, 0xff, 0xaa, 0xbb, 0xcc };
    try assets.registerPixmap("pixmap://tray/test", 2, 1, &argb, .argb);

    const key_hash = pixmapKeyHash("pixmap://tray/test");
    const first = assets.pixmaps.get(key_hash).?;
    try std.testing.expectEqual(@as(u32, 2), first.width);
    try std.testing.expectEqual(@as(u32, 1), first.height);
    try std.testing.expectEqualSlices(
        u8,
        &.{ 0x11, 0x22, 0x33, 0x80, 0xaa, 0xbb, 0xcc, 0xff },
        first.pixels,
    );
    const rev1 = first.revision;

    const rgba = [_]u8{ 0x01, 0x02, 0x03, 0x04 };
    try assets.registerPixmap("pixmap://tray/test", 1, 1, &rgba, .rgba);
    const second = assets.pixmaps.get(key_hash).?;
    try std.testing.expect(second.revision > rev1);
    try std.testing.expectEqualSlices(u8, &rgba, second.pixels);

    assets.unregisterPixmap("pixmap://tray/test");
    try std.testing.expect(assets.pixmaps.get(key_hash) == null);
}

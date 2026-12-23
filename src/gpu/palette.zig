const std = @import("std");
const z3d = @import("z3d");

const sample_grid_max: u32 = 64;
const default_seed: [3]u8 = .{ 0x67, 0x50, 0xA4 };

const HueBucket = struct {
    weight: u64 = 0,
    best_score: f64 = -1.0,
    best_rgb: [3]u8 = default_seed,
};

/// Extracts a Material You seed color from an image file using hue-bucketed chroma scoring.
pub fn extractSeedFromFile(
    allocator: std.mem.Allocator,
    io: std.Io,
    base_dir: []const u8,
    raw_path: []const u8,
) ![3]u8 {
    var owned_path: ?[]u8 = null;
    defer if (owned_path) |buf| allocator.free(buf);
    const resolved: []const u8 = if (std.fs.path.isAbsolute(raw_path))
        raw_path
    else blk: {
        const joined = try std.fs.path.join(allocator, &.{ base_dir, raw_path });
        owned_path = joined;
        break :blk joined;
    };

    var img = try z3d.core.image.decodeFile(allocator, io, resolved, 512);
    defer img.deinit(allocator);
    if (img.width == 0 or img.height == 0) return error.InvalidImage;

    return extractSeedFromRgba(img.pixels, img.width, img.height);
}

/// Extracts a Material You seed color from an RGBA8 pixel buffer.
pub fn extractSeedFromRgba(pixels: []const u8, width: u32, height: u32) [3]u8 {
    std.debug.assert(width > 0);
    std.debug.assert(height > 0);
    std.debug.assert(pixels.len >= @as(usize, width) * height * 4);

    var buckets: [360]HueBucket = @splat(.{});
    var total_chroma_pixels: u64 = 0;

    const step_x = @max(1, width / sample_grid_max);
    const step_y = @max(1, height / sample_grid_max);

    var y: u32 = 0;
    while (y < height) : (y += step_y) {
        const row_off = @as(usize, y) * width * 4;
        var x: u32 = 0;
        while (x < width) : (x += step_x) {
            const off = row_off + @as(usize, x) * 4;
            const alpha = pixels[off + 3];
            if (alpha < 128) continue;

            const r = pixels[off];
            const g = pixels[off + 1];
            const b = pixels[off + 2];

            const hsv = rgbToHsv(r, g, b);
            // Skip near-neutral, very dark, or blown-out pixels.
            if (hsv.s < 0.14 or hsv.v < 0.15 or hsv.v > 0.97) continue;

            const hue_deg: usize = @min(@as(usize, @intFromFloat(@floor(hsv.h))), 359);
            const chroma_score = hsv.s * (1.0 - @abs(hsv.v - 0.58));
            buckets[hue_deg].weight += 1;
            if (chroma_score > buckets[hue_deg].best_score) {
                buckets[hue_deg].best_score = chroma_score;
                buckets[hue_deg].best_rgb = .{ r, g, b };
            }
            total_chroma_pixels += 1;
        }
    }

    if (total_chroma_pixels == 0) return default_seed;

    // Score each hue bucket by excited proportion within a +/-15 degree window (Google Score spec).
    var best_total: f64 = -1.0;
    var best_rgb: [3]u8 = default_seed;
    const total_f: f64 = @floatFromInt(total_chroma_pixels);

    for (0..360) |hue| {
        if (buckets[hue].weight == 0) continue;
        var window_weight: u64 = 0;
        var delta: i32 = -15;
        while (delta <= 15) : (delta += 1) {
            const idx: usize = @intCast(@mod(@as(i32, @intCast(hue)) + delta, 360));
            window_weight += buckets[idx].weight;
        }
        const proportion = @as(f64, @floatFromInt(window_weight)) / total_f;
        const score = proportion * 70.0 + buckets[hue].best_score * 30.0;
        if (score > best_total) {
            best_total = score;
            best_rgb = buckets[hue].best_rgb;
        }
    }

    return best_rgb;
}

const Hsv = struct { h: f64, s: f64, v: f64 };

fn rgbToHsv(r_u8: u8, g_u8: u8, b_u8: u8) Hsv {
    const r = @as(f64, @floatFromInt(r_u8)) / 255.0;
    const g = @as(f64, @floatFromInt(g_u8)) / 255.0;
    const b = @as(f64, @floatFromInt(b_u8)) / 255.0;
    const max_c = @max(r, @max(g, b));
    const min_c = @min(r, @min(g, b));
    const delta = max_c - min_c;

    var h: f64 = 0.0;
    if (delta > 1e-6) {
        if (max_c == r) {
            h = 60.0 * @mod((g - b) / delta, 6.0);
        } else if (max_c == g) {
            h = 60.0 * (((b - r) / delta) + 2.0);
        } else {
            h = 60.0 * (((r - g) / delta) + 4.0);
        }
        if (h < 0.0) h += 360.0;
    }
    const s = if (max_c > 1e-6) delta / max_c else 0.0;
    return .{ .h = h, .s = s, .v = max_c };
}

test "extractSeedFromRgba picks dominant vibrant accent color" {
    var img: [16 * 16 * 4]u8 = undefined;
    for (0..16 * 16) |i| {
        const off = i * 4;
        if (i < 160) {
            // Dominant muted gray background.
            img[off + 0] = 32;
            img[off + 1] = 34;
            img[off + 2] = 38;
            img[off + 3] = 255;
        } else {
            // Vibrant blue accent.
            img[off + 0] = 64;
            img[off + 1] = 140;
            img[off + 2] = 240;
            img[off + 3] = 255;
        }
    }
    const seed = extractSeedFromRgba(&img, 16, 16);
    try std.testing.expectEqual([3]u8{ 64, 140, 240 }, seed);
}

test "extractSeedFromRgba falls back to default seed for grayscale image" {
    var img: [4 * 4 * 4]u8 = undefined;
    for (0..16) |i| {
        const off = i * 4;
        img[off + 0] = 100;
        img[off + 1] = 100;
        img[off + 2] = 100;
        img[off + 3] = 255;
    }
    const seed = extractSeedFromRgba(&img, 4, 4);
    try std.testing.expectEqual(default_seed, seed);
}

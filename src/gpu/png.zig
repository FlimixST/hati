const std = @import("std");

const png_signature = [8]u8{ 0x89, 'P', 'N', 'G', 0x0d, 0x0a, 0x1a, 0x0a };
const png_dim_max: u32 = 16384;
const zlib_ok: c_int = 0;
const zlib_level_fast: c_int = 3;

extern "c" fn compressBound(source_len: c_ulong) c_ulong;
extern "c" fn compress2(
    dest: [*]u8,
    dest_len: *c_ulong,
    source: [*]const u8,
    source_len: c_ulong,
    level: c_int,
) c_int;

pub const EncodeError = error{
    InvalidDimensions,
    InvalidPixelBuffer,
    CompressFailed,
    OutOfMemory,
};

/// Encodes tightly packed 8-bit RGBA pixels into a PNG byte buffer.
pub fn encodeRgba(
    gpa: std.mem.Allocator,
    width: u32,
    height: u32,
    rgba: []const u8,
) EncodeError![]u8 {
    if (width == 0 or height == 0 or width > png_dim_max or height > png_dim_max) {
        return error.InvalidDimensions;
    }
    const row_bytes: usize = @as(usize, width) * 4;
    const expected_bytes: usize = row_bytes * @as(usize, height);
    if (rgba.len != expected_bytes) {
        return error.InvalidPixelBuffer;
    }

    const filtered_row_bytes: usize = row_bytes + 1;
    const raw_len: usize = filtered_row_bytes * @as(usize, height);
    const raw = try gpa.alloc(u8, raw_len);
    defer gpa.free(raw);

    // Apply PNG Sub filter (type 1) per scanline for better UI/screenshot compression.
    for (0..height) |y| {
        const src_row = rgba[y * row_bytes .. (y + 1) * row_bytes];
        const dst_row = raw[y * filtered_row_bytes .. (y + 1) * filtered_row_bytes];
        dst_row[0] = 1;
        @memcpy(dst_row[1..5], src_row[0..4]);
        var x: usize = 4;
        while (x < row_bytes) : (x += 1) {
            dst_row[1 + x] = src_row[x] -% src_row[x - 4];
        }
    }

    const bound: usize = @intCast(compressBound(@intCast(raw.len)));
    const compressed = try gpa.alloc(u8, bound);
    defer gpa.free(compressed);

    var compressed_len: c_ulong = @intCast(bound);
    const rc = compress2(
        compressed.ptr,
        &compressed_len,
        raw.ptr,
        @intCast(raw.len),
        zlib_level_fast,
    );
    if (rc != zlib_ok) {
        return error.CompressFailed;
    }
    const idat_payload = compressed[0..@intCast(compressed_len)];

    var ihdr: [13]u8 = undefined;
    std.mem.writeInt(u32, ihdr[0..4], width, .big);
    std.mem.writeInt(u32, ihdr[4..8], height, .big);
    ihdr[8] = 8; // 8 bits per channel
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0; // deflate
    ihdr[11] = 0; // adaptive filtering
    ihdr[12] = 0; // non-interlaced

    const total_len: usize = png_signature.len +
        (12 + ihdr.len) +
        (12 + idat_payload.len) +
        12;
    const out = try gpa.alloc(u8, total_len);
    errdefer gpa.free(out);

    var cursor: usize = 0;
    @memcpy(out[cursor .. cursor + png_signature.len], &png_signature);
    cursor += png_signature.len;
    cursor = writeChunk(out, cursor, "IHDR", &ihdr);
    cursor = writeChunk(out, cursor, "IDAT", idat_payload);
    cursor = writeChunk(out, cursor, "IEND", &.{});
    std.debug.assert(cursor == total_len);
    return out;
}

fn writeChunk(out: []u8, start: usize, chunk_type: *const [4]u8, payload: []const u8) usize {
    var cursor = start;
    std.mem.writeInt(u32, out[cursor .. cursor + 4][0..4], @intCast(payload.len), .big);
    cursor += 4;
    @memcpy(out[cursor .. cursor + 4], chunk_type);
    cursor += 4;
    if (payload.len > 0) {
        @memcpy(out[cursor .. cursor + payload.len], payload);
        cursor += payload.len;
    }
    var crc = std.hash.Crc32.init();
    crc.update(chunk_type);
    crc.update(payload);
    std.mem.writeInt(u32, out[cursor .. cursor + 4][0..4], crc.final(), .big);
    cursor += 4;
    return cursor;
}

test "encodeRgba writes valid PNG signature, IHDR, IDAT, and IEND" {
    const pixels = [_]u8{
        255, 0, 0,   255, 0,   255, 0,   255,
        0,   0, 255, 255, 255, 255, 255, 128,
    };
    const encoded = try encodeRgba(std.testing.allocator, 2, 2, &pixels);
    defer std.testing.allocator.free(encoded);

    try std.testing.expect(encoded.len > 40);
    try std.testing.expectEqualSlices(u8, &png_signature, encoded[0..8]);
    try std.testing.expectEqualSlices(u8, "IHDR", encoded[12..16]);
    try std.testing.expectEqual(@as(u32, 2), std.mem.readInt(u32, encoded[16..20], .big));
    try std.testing.expectEqual(@as(u32, 2), std.mem.readInt(u32, encoded[20..24], .big));
    try std.testing.expectEqualSlices(u8, "IEND", encoded[encoded.len - 8 .. encoded.len - 4]);
}

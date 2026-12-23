const std = @import("std");

/// Generational window identifier passed across the Luau boundary instead of raw pointers.
pub const WindowId = struct {
    index: u16,
    generation: u16,

    pub fn encode(self: WindowId) i32 {
        const packed_bits: u32 = (@as(u32, self.generation) << 16) | @as(u32, self.index);
        return @bitCast(packed_bits);
    }

    pub fn decode(raw: i32) ?WindowId {
        const packed_bits: u32 = @bitCast(raw);
        const gen: u16 = @truncate(packed_bits >> 16);
        if (gen == 0) return null;
        return .{
            .index = @truncate(packed_bits),
            .generation = gen,
        };
    }
};

test "window id roundtrips index and generation" {
    const id: WindowId = .{ .index = 17, .generation = 42 };
    const decoded = WindowId.decode(id.encode()).?;
    try std.testing.expectEqual(id.index, decoded.index);
    try std.testing.expectEqual(id.generation, decoded.generation);
    try std.testing.expect(WindowId.decode(0) == null);
}

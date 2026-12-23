const std = @import("std");
const z3d = @import("z3d");

const FcConfig = opaque {};
const FcPattern = opaque {};
const FcCharSet = opaque {};

const FcFontSet = extern struct {
    nfont: c_int,
    sfont: c_int,
    fonts: ?[*]?*FcPattern,
};

const fc_match_pattern: c_int = 0;
const fc_result_match: c_int = 0;
const fallback_fonts_max: usize = 32;

extern fn FcInit() c_int;
extern fn FcNameParse(name: [*:0]const u8) ?*FcPattern;
extern fn FcConfigSubstitute(config: ?*FcConfig, pattern: *FcPattern, kind: c_int) c_int;
extern fn FcDefaultSubstitute(pattern: *FcPattern) void;
extern fn FcFontSort(
    config: ?*FcConfig,
    pattern: *FcPattern,
    trim: c_int,
    csp: ?*?*FcCharSet,
    result: *c_int,
) ?*FcFontSet;
extern fn FcPatternGetString(
    pattern: *FcPattern,
    object: [*:0]const u8,
    index: c_int,
    out: *?[*:0]const u8,
) c_int;
extern fn FcFontSetDestroy(set: *FcFontSet) void;
extern fn FcPatternDestroy(pattern: *FcPattern) void;

/// Loads the trimmed system fontconfig fallback chain for `sans-serif` into `fonts`.
/// Sets `default_font` to the first successfully loaded face if it is currently null.
pub fn loadFallbackChain(
    allocator: std.mem.Allocator,
    fonts: *z3d.ui.FontAtlas,
    default_font: *?z3d.ui.FontId,
) void {
    if (FcInit() == 0) return;

    const pattern = FcNameParse("sans-serif") orelse return;
    defer FcPatternDestroy(pattern);

    _ = FcConfigSubstitute(null, pattern, fc_match_pattern);
    FcDefaultSubstitute(pattern);

    var match_result: c_int = 0;
    const font_set = FcFontSort(null, pattern, 1, null, &match_result) orelse return;
    defer FcFontSetDestroy(font_set);

    const font_list = font_set.fonts orelse return;
    if (font_set.nfont <= 0) return;

    var seen: std.StringHashMapUnmanaged(void) = .empty;
    defer seen.deinit(allocator);

    const limit: usize = @intCast(font_set.nfont);
    var loaded: usize = 0;
    for (0..limit) |i| {
        if (loaded >= fallback_fonts_max) break;
        const entry = font_list[i] orelse continue;
        var raw_path: ?[*:0]const u8 = null;
        if (FcPatternGetString(entry, "file", 0, &raw_path) != fc_result_match) continue;
        const path_z = raw_path orelse continue;
        const path = std.mem.span(path_z);
        if (path.len == 0) continue;
        if (seen.contains(path)) continue;
        seen.put(allocator, path, {}) catch continue;

        if (fonts.loadFontFile(path)) |id| {
            if (default_font.* == null) default_font.* = id;
            loaded += 1;
        } else |_| {}
    }
}

test "fontconfig loads system fallback fonts without hardcoded paths" {
    var atlas = try z3d.ui.FontAtlas.init(std.testing.allocator, 512);
    defer atlas.deinit();

    var default_id: ?z3d.ui.FontId = null;
    loadFallbackChain(std.testing.allocator, &atlas, &default_id);
    try std.testing.expect(default_id != null);
    try std.testing.expect(atlas.faces.items.len > 0);
}

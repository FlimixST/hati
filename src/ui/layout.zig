const std = @import("std");
const c = @import("native");
const yoga = @import("yoga");
const vm = @import("../runtime/vm.zig");
const UiAssets = @import("../gpu/assets.zig").UiAssets;

const tree_depth_max: u32 = 64;

const DimKind = enum { none, point, percent, auto };
const DimValue = struct {
    kind: DimKind = .none,
    value: f32 = 0.0,
};

pub fn layoutTree(state: ?*c.lua_State) callconv(.c) c_int {
    const lua = state.?;
    const assets = vm.owner(UiAssets, lua);
    if (c.lua_type(lua, 1) != c.LUA_TTABLE) {
        return vm.failure(lua, "expected a root node table");
    }
    const avail_w: f32 = if (vm.numArg(lua, 2)) |v| @floatCast(v) else std.math.nan(f32);
    const avail_h: f32 = if (vm.numArg(lua, 3)) |v| @floatCast(v) else std.math.nan(f32);

    const root = buildNode(assets, lua, 1, 0) catch |err| {
        return vm.failure(lua, @errorName(err));
    };
    defer yoga.YGNodeFreeRecursive(root);

    yoga.YGNodeCalculateLayout(root, avail_w, avail_h, yoga.YGDirectionLTR);
    writeLayout(lua, 1, root, 0.0, 0.0, 0);

    c.lua_pushboolean(lua, 1);
    return 1;
}

fn buildNode(assets: *UiAssets, lua: vm.State, table_index: c_int, depth: u32) !yoga.YGNodeRef {
    if (depth >= tree_depth_max) return error.LayoutTreeTooDeep;

    const abs = vm.absIndex(lua, table_index);
    const node = yoga.YGNodeNew() orelse return error.YogaNodeAllocFailed;
    errdefer yoga.YGNodeFreeRecursive(node);

    vm.field(lua, abs, "style");
    const has_style = c.lua_type(lua, -1) == c.LUA_TTABLE;
    const style_idx = if (has_style) c.lua_gettop(lua) else abs;
    applyStyle(node, lua, style_idx);
    vm.pop(lua);

    vm.field(lua, abs, "kind");
    const is_text = if (vm.bytes(lua, -1)) |kind| std.mem.eql(u8, kind, "text") else false;
    vm.pop(lua);
    if (is_text) {
        applyTextMeasure(assets, node, lua, abs, has_style);
    }

    vm.field(lua, abs, "children");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
        const children_idx = c.lua_gettop(lua);
        const count: usize = @intCast(c.lua_objlen(lua, children_idx));
        var inserted: usize = 0;
        for (1..count + 1) |i| {
            _ = c.lua_rawgeti(lua, children_idx, @intCast(i));
            if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
                const child = try buildNode(assets, lua, -1, depth + 1);
                yoga.YGNodeInsertChild(node, child, inserted);
                inserted += 1;
            }
            vm.pop(lua);
        }
    }
    vm.pop(lua);

    return node;
}

fn applyTextMeasure(
    assets: *UiAssets,
    node: yoga.YGNodeRef,
    lua: vm.State,
    node_idx: c_int,
    has_style: bool,
) void {
    var has_width = false;
    var has_height = false;
    if (has_style) {
        vm.field(lua, node_idx, "style");
        const style_idx = c.lua_gettop(lua);
        has_width = hasField(lua, style_idx, "width");
        has_height = hasField(lua, style_idx, "height");
        vm.pop(lua);
    } else {
        has_width = hasField(lua, node_idx, "width");
        has_height = hasField(lua, node_idx, "height");
    }
    if (has_width and has_height) return;

    const text = vm.optString(lua, node_idx, "text") orelse "";
    const size: f32 = @floatCast(vm.optNumber(lua, node_idx, "font_size") orelse 14.0);
    const line_height: f32 = @floatCast(vm.optNumber(lua, node_idx, "line_height") orelse 0.0);
    const font_opt = vm.optString(lua, node_idx, "font");

    var measured_w: f32 = @as(f32, @floatFromInt(text.len)) * size * 0.55;
    var measured_h: f32 = size * 1.25;
    if (assets.ensureFonts()) |fonts| {
        if (assets.resolveFont(font_opt)) |font_id| {
            const px_size: u16 = @intFromFloat(std.math.clamp(@round(size), 4.0, 512.0));
            const bounds = fonts.measureText(font_id, px_size, text);
            measured_w = bounds.width;
            measured_h = bounds.height;
        }
    } else |_| {}

    if (line_height > measured_h) measured_h = line_height;
    if (!has_width) yoga.YGNodeStyleSetWidth(node, @ceil(measured_w));
    if (!has_height) yoga.YGNodeStyleSetHeight(node, @ceil(measured_h));
}

fn writeLayout(
    lua: vm.State,
    table_index: c_int,
    node: yoga.YGNodeRef,
    parent_x: f32,
    parent_y: f32,
    depth: u32,
) void {
    if (depth >= tree_depth_max) return;
    const abs = vm.absIndex(lua, table_index);

    const rel_x = yoga.YGNodeLayoutGetLeft(node);
    const rel_y = yoga.YGNodeLayoutGetTop(node);
    const abs_x = parent_x + rel_x;
    const abs_y = parent_y + rel_y;
    const w = yoga.YGNodeLayoutGetWidth(node);
    const h = yoga.YGNodeLayoutGetHeight(node);

    c.lua_createtable(lua, 0, 6);
    c.lua_pushnumber(lua, abs_x);
    c.lua_setfield(lua, -2, "x");
    c.lua_pushnumber(lua, abs_y);
    c.lua_setfield(lua, -2, "y");
    c.lua_pushnumber(lua, w);
    c.lua_setfield(lua, -2, "w");
    c.lua_pushnumber(lua, h);
    c.lua_setfield(lua, -2, "h");
    c.lua_pushnumber(lua, rel_x);
    c.lua_setfield(lua, -2, "rx");
    c.lua_pushnumber(lua, rel_y);
    c.lua_setfield(lua, -2, "ry");
    c.lua_setfield(lua, abs, "_box");

    vm.field(lua, abs, "children");
    if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
        const children_idx = c.lua_gettop(lua);
        const count: usize = @intCast(c.lua_objlen(lua, children_idx));
        var child_slot: usize = 0;
        for (1..count + 1) |i| {
            _ = c.lua_rawgeti(lua, children_idx, @intCast(i));
            if (c.lua_type(lua, -1) == c.LUA_TTABLE) {
                if (yoga.YGNodeGetChild(node, child_slot)) |yg_child| {
                    writeLayout(lua, -1, yg_child, abs_x, abs_y, depth + 1);
                }
                child_slot += 1;
            }
            vm.pop(lua);
        }
    }
    vm.pop(lua);
}

fn hasField(lua: vm.State, table_idx: c_int, key: [:0]const u8) bool {
    vm.field(lua, table_idx, key);
    const present = c.lua_type(lua, -1) != c.LUA_TNIL;
    vm.pop(lua);
    return present;
}

fn readDim(lua: vm.State, table_idx: c_int, key: [:0]const u8) DimValue {
    vm.field(lua, table_idx, key);
    defer vm.pop(lua);
    const kind = c.lua_type(lua, -1);
    if (kind == c.LUA_TNUMBER) {
        return .{ .kind = .point, .value = @floatCast(vm.numArg(lua, -1) orelse 0.0) };
    }
    if (kind == c.LUA_TSTRING) {
        const text = vm.bytes(lua, -1) orelse return .{};
        if (std.mem.eql(u8, text, "auto")) return .{ .kind = .auto };
        if (text.len > 1 and text[text.len - 1] == '%') {
            const parsed = std.fmt.parseFloat(f32, text[0 .. text.len - 1]) catch return .{};
            return .{ .kind = .percent, .value = parsed };
        }
    }
    return .{};
}

fn readFloat(lua: vm.State, table_idx: c_int, key: [:0]const u8) ?f32 {
    if (vm.optNumber(lua, table_idx, key)) |v| return @floatCast(v);
    return null;
}

fn parseFlexDirection(name: []const u8) ?yoga.YGFlexDirection {
    if (std.mem.eql(u8, name, "column")) return yoga.YGFlexDirectionColumn;
    if (std.mem.eql(u8, name, "column_reverse")) return yoga.YGFlexDirectionColumnReverse;
    if (std.mem.eql(u8, name, "row")) return yoga.YGFlexDirectionRow;
    if (std.mem.eql(u8, name, "row_reverse")) return yoga.YGFlexDirectionRowReverse;
    return null;
}

fn parseJustify(name: []const u8) ?yoga.YGJustify {
    if (std.mem.eql(u8, name, "start") or std.mem.eql(u8, name, "flex_start")) return yoga.YGJustifyFlexStart;
    if (std.mem.eql(u8, name, "center")) return yoga.YGJustifyCenter;
    if (std.mem.eql(u8, name, "end") or std.mem.eql(u8, name, "flex_end")) return yoga.YGJustifyFlexEnd;
    if (std.mem.eql(u8, name, "space_between")) return yoga.YGJustifySpaceBetween;
    if (std.mem.eql(u8, name, "space_around")) return yoga.YGJustifySpaceAround;
    if (std.mem.eql(u8, name, "space_evenly")) return yoga.YGJustifySpaceEvenly;
    return null;
}

fn parseAlign(name: []const u8) ?yoga.YGAlign {
    if (std.mem.eql(u8, name, "auto")) return yoga.YGAlignAuto;
    if (std.mem.eql(u8, name, "start") or std.mem.eql(u8, name, "flex_start")) return yoga.YGAlignFlexStart;
    if (std.mem.eql(u8, name, "center")) return yoga.YGAlignCenter;
    if (std.mem.eql(u8, name, "end") or std.mem.eql(u8, name, "flex_end")) return yoga.YGAlignFlexEnd;
    if (std.mem.eql(u8, name, "stretch")) return yoga.YGAlignStretch;
    if (std.mem.eql(u8, name, "baseline")) return yoga.YGAlignBaseline;
    if (std.mem.eql(u8, name, "space_between")) return yoga.YGAlignSpaceBetween;
    if (std.mem.eql(u8, name, "space_around")) return yoga.YGAlignSpaceAround;
    if (std.mem.eql(u8, name, "space_evenly")) return yoga.YGAlignSpaceEvenly;
    return null;
}

fn parseWrap(name: []const u8) ?yoga.YGWrap {
    if (std.mem.eql(u8, name, "nowrap")) return yoga.YGWrapNoWrap;
    if (std.mem.eql(u8, name, "wrap")) return yoga.YGWrapWrap;
    if (std.mem.eql(u8, name, "wrap_reverse")) return yoga.YGWrapWrapReverse;
    return null;
}

fn applyStyle(node: yoga.YGNodeRef, lua: vm.State, idx: c_int) void {
    if (vm.optString(lua, idx, "direction") orelse vm.optString(lua, idx, "flex_direction")) |dir| {
        if (parseFlexDirection(dir)) |v| yoga.YGNodeStyleSetFlexDirection(node, v);
    }
    if (vm.optString(lua, idx, "justify") orelse vm.optString(lua, idx, "justify_content")) |j| {
        if (parseJustify(j)) |v| yoga.YGNodeStyleSetJustifyContent(node, v);
    }
    if (vm.optString(lua, idx, "align") orelse vm.optString(lua, idx, "align_items")) |a| {
        if (parseAlign(a)) |v| yoga.YGNodeStyleSetAlignItems(node, v);
    }
    if (vm.optString(lua, idx, "align_self")) |a| {
        if (parseAlign(a)) |v| yoga.YGNodeStyleSetAlignSelf(node, v);
    }
    if (vm.optString(lua, idx, "align_content")) |a| {
        if (parseAlign(a)) |v| yoga.YGNodeStyleSetAlignContent(node, v);
    }
    if (vm.optString(lua, idx, "wrap") orelse vm.optString(lua, idx, "flex_wrap")) |w| {
        if (parseWrap(w)) |v| yoga.YGNodeStyleSetFlexWrap(node, v);
    }
    if (vm.optString(lua, idx, "position")) |p| {
        if (std.mem.eql(u8, p, "absolute")) {
            yoga.YGNodeStyleSetPositionType(node, yoga.YGPositionTypeAbsolute);
        } else if (std.mem.eql(u8, p, "relative")) {
            yoga.YGNodeStyleSetPositionType(node, yoga.YGPositionTypeRelative);
        }
    }
    if (vm.optString(lua, idx, "display")) |d| {
        if (std.mem.eql(u8, d, "none")) {
            yoga.YGNodeStyleSetDisplay(node, yoga.YGDisplayNone);
        } else if (std.mem.eql(u8, d, "flex")) {
            yoga.YGNodeStyleSetDisplay(node, yoga.YGDisplayFlex);
        }
    }
    if (vm.optString(lua, idx, "overflow")) |ov| {
        if (std.mem.eql(u8, ov, "hidden")) {
            yoga.YGNodeStyleSetOverflow(node, yoga.YGOverflowHidden);
        } else if (std.mem.eql(u8, ov, "scroll")) {
            yoga.YGNodeStyleSetOverflow(node, yoga.YGOverflowScroll);
        } else if (std.mem.eql(u8, ov, "visible")) {
            yoga.YGNodeStyleSetOverflow(node, yoga.YGOverflowVisible);
        }
    }

    if (readFloat(lua, idx, "flex")) |v| yoga.YGNodeStyleSetFlex(node, v);
    if (readFloat(lua, idx, "flex_grow")) |v| yoga.YGNodeStyleSetFlexGrow(node, v);
    if (readFloat(lua, idx, "flex_shrink")) |v| yoga.YGNodeStyleSetFlexShrink(node, v);
    const basis = readDim(lua, idx, "flex_basis");
    switch (basis.kind) {
        .point => yoga.YGNodeStyleSetFlexBasis(node, basis.value),
        .percent => yoga.YGNodeStyleSetFlexBasisPercent(node, basis.value),
        .auto => yoga.YGNodeStyleSetFlexBasisAuto(node),
        .none => {},
    }
    if (readFloat(lua, idx, "aspect_ratio")) |v| yoga.YGNodeStyleSetAspectRatio(node, v);

    applySize(node, lua, idx);
    applySpacing(node, lua, idx);
    applyInsets(node, lua, idx);
}

fn applySize(node: yoga.YGNodeRef, lua: vm.State, idx: c_int) void {
    const w = readDim(lua, idx, "width");
    switch (w.kind) {
        .point => yoga.YGNodeStyleSetWidth(node, w.value),
        .percent => yoga.YGNodeStyleSetWidthPercent(node, w.value),
        .auto => yoga.YGNodeStyleSetWidthAuto(node),
        .none => {},
    }
    const h = readDim(lua, idx, "height");
    switch (h.kind) {
        .point => yoga.YGNodeStyleSetHeight(node, h.value),
        .percent => yoga.YGNodeStyleSetHeightPercent(node, h.value),
        .auto => yoga.YGNodeStyleSetHeightAuto(node),
        .none => {},
    }
    const min_w = readDim(lua, idx, "min_width");
    switch (min_w.kind) {
        .point => yoga.YGNodeStyleSetMinWidth(node, min_w.value),
        .percent => yoga.YGNodeStyleSetMinWidthPercent(node, min_w.value),
        else => {},
    }
    const min_h = readDim(lua, idx, "min_height");
    switch (min_h.kind) {
        .point => yoga.YGNodeStyleSetMinHeight(node, min_h.value),
        .percent => yoga.YGNodeStyleSetMinHeightPercent(node, min_h.value),
        else => {},
    }
    const max_w = readDim(lua, idx, "max_width");
    switch (max_w.kind) {
        .point => yoga.YGNodeStyleSetMaxWidth(node, max_w.value),
        .percent => yoga.YGNodeStyleSetMaxWidthPercent(node, max_w.value),
        else => {},
    }
    const max_h = readDim(lua, idx, "max_height");
    switch (max_h.kind) {
        .point => yoga.YGNodeStyleSetMaxHeight(node, max_h.value),
        .percent => yoga.YGNodeStyleSetMaxHeightPercent(node, max_h.value),
        else => {},
    }
}

fn setPadding(node: yoga.YGNodeRef, edge: yoga.YGEdge, dim: DimValue) void {
    switch (dim.kind) {
        .point => yoga.YGNodeStyleSetPadding(node, edge, dim.value),
        .percent => yoga.YGNodeStyleSetPaddingPercent(node, edge, dim.value),
        else => {},
    }
}

fn setMargin(node: yoga.YGNodeRef, edge: yoga.YGEdge, dim: DimValue) void {
    switch (dim.kind) {
        .point => yoga.YGNodeStyleSetMargin(node, edge, dim.value),
        .percent => yoga.YGNodeStyleSetMarginPercent(node, edge, dim.value),
        .auto => yoga.YGNodeStyleSetMarginAuto(node, edge),
        .none => {},
    }
}

fn applySpacing(node: yoga.YGNodeRef, lua: vm.State, idx: c_int) void {
    setPadding(node, yoga.YGEdgeAll, readDim(lua, idx, "padding"));
    setPadding(node, yoga.YGEdgeHorizontal, readDim(lua, idx, "padding_x"));
    setPadding(node, yoga.YGEdgeVertical, readDim(lua, idx, "padding_y"));
    setPadding(node, yoga.YGEdgeTop, readDim(lua, idx, "padding_top"));
    setPadding(node, yoga.YGEdgeRight, readDim(lua, idx, "padding_right"));
    setPadding(node, yoga.YGEdgeBottom, readDim(lua, idx, "padding_bottom"));
    setPadding(node, yoga.YGEdgeLeft, readDim(lua, idx, "padding_left"));

    setMargin(node, yoga.YGEdgeAll, readDim(lua, idx, "margin"));
    setMargin(node, yoga.YGEdgeHorizontal, readDim(lua, idx, "margin_x"));
    setMargin(node, yoga.YGEdgeVertical, readDim(lua, idx, "margin_y"));
    setMargin(node, yoga.YGEdgeTop, readDim(lua, idx, "margin_top"));
    setMargin(node, yoga.YGEdgeRight, readDim(lua, idx, "margin_right"));
    setMargin(node, yoga.YGEdgeBottom, readDim(lua, idx, "margin_bottom"));
    setMargin(node, yoga.YGEdgeLeft, readDim(lua, idx, "margin_left"));

    const gap = readDim(lua, idx, "gap");
    switch (gap.kind) {
        .point => yoga.YGNodeStyleSetGap(node, yoga.YGGutterAll, gap.value),
        .percent => yoga.YGNodeStyleSetGapPercent(node, yoga.YGGutterAll, gap.value),
        else => {},
    }
    const row_gap = readDim(lua, idx, "row_gap");
    switch (row_gap.kind) {
        .point => yoga.YGNodeStyleSetGap(node, yoga.YGGutterRow, row_gap.value),
        .percent => yoga.YGNodeStyleSetGapPercent(node, yoga.YGGutterRow, row_gap.value),
        else => {},
    }
    const col_gap = readDim(lua, idx, "column_gap");
    switch (col_gap.kind) {
        .point => yoga.YGNodeStyleSetGap(node, yoga.YGGutterColumn, col_gap.value),
        .percent => yoga.YGNodeStyleSetGapPercent(node, yoga.YGGutterColumn, col_gap.value),
        else => {},
    }
}

fn applyInsets(node: yoga.YGNodeRef, lua: vm.State, idx: c_int) void {
    const edges = [_]struct { key: [:0]const u8, edge: yoga.YGEdge }{
        .{ .key = "top", .edge = yoga.YGEdgeTop },
        .{ .key = "right", .edge = yoga.YGEdgeRight },
        .{ .key = "bottom", .edge = yoga.YGEdgeBottom },
        .{ .key = "left", .edge = yoga.YGEdgeLeft },
    };
    for (edges) |entry| {
        const dim = readDim(lua, idx, entry.key);
        switch (dim.kind) {
            .point => yoga.YGNodeStyleSetPosition(node, entry.edge, dim.value),
            .percent => yoga.YGNodeStyleSetPositionPercent(node, entry.edge, dim.value),
            .auto => yoga.YGNodeStyleSetPositionAuto(node, entry.edge),
            .none => {},
        }
    }
}

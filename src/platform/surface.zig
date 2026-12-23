const std = @import("std");
const wayland = @import("wayland");
const wl = wayland.client.wl;
const wp = wayland.client.wp;

const scale_base: u32 = 120;

/// Wayland surface wrapper for GPU-backed windows (fractional scale, viewport, frame callbacks).
pub const Surface = struct {
    surface: *wl.Surface = undefined,
    viewport: ?*wp.Viewport = null,
    fscale: ?*wp.FractionalScaleV1 = null,
    frame_cb: ?*wl.Callback = null,
    scale_num: u32 = scale_base,
    dirty: bool = false,
    on_scale_ctx: ?*anyopaque = null,
    on_scale: ?*const fn (?*anyopaque) void = null,
    on_frame_ctx: ?*anyopaque = null,
    on_frame: ?*const fn (?*anyopaque) void = null,

    pub const Globals = struct {
        compositor: *wl.Compositor,
        viewporter: ?*wp.Viewporter,
        fractional_scale: ?*wp.FractionalScaleManagerV1,
        scale_num: u32 = scale_base,
    };

    pub fn init(self: *Surface, globals: Globals) !void {
        const surface = try globals.compositor.createSurface();
        errdefer surface.destroy();

        self.* = .{
            .surface = surface,
            .scale_num = globals.scale_num,
        };

        if (globals.viewporter) |viewporter| {
            if (globals.fractional_scale) |manager| {
                const viewport = try viewporter.getViewport(surface);
                errdefer viewport.destroy();
                const scale = try manager.getFractionalScale(surface);
                self.viewport = viewport;
                self.fscale = scale;
                scale.setListener(*Surface, onPreferredScale, self);
            }
        }
    }

    pub fn deinit(self: *Surface) void {
        if (self.frame_cb) |cb| cb.destroy();
        if (self.fscale) |f| f.destroy();
        if (self.viewport) |v| v.destroy();
        self.surface.destroy();
    }

    pub fn scaleFactor(self: *const Surface) f64 {
        if (self.viewport == null) return 1.0;
        return @as(f64, @floatFromInt(self.scale_num)) / @as(f64, @floatFromInt(scale_base));
    }

    pub fn requestFrame(self: *Surface) void {
        if (self.frame_cb != null) return;
        const cb = self.surface.frame() catch return;
        self.frame_cb = cb;
        cb.setListener(*Surface, onFrameDone, self);
    }

    fn onPreferredScale(
        _: *wp.FractionalScaleV1,
        event: wp.FractionalScaleV1.Event,
        self: *Surface,
    ) void {
        switch (event) {
            .preferred_scale => |ev| {
                if (ev.scale == 0 or ev.scale == self.scale_num) return;
                self.scale_num = ev.scale;
                if (self.on_scale) |cb| cb(self.on_scale_ctx);
            },
        }
    }

    fn onFrameDone(cb: *wl.Callback, event: wl.Callback.Event, self: *Surface) void {
        switch (event) {
            .done => {
                if (self.frame_cb == cb) self.frame_cb = null;
                cb.destroy();
                if (self.on_frame) |hook| hook(self.on_frame_ctx);
            },
        }
    }
};

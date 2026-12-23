const std = @import("std");
const linux = std.os.linux;

pub const slots_max: usize = 256;
const events_batch_max: usize = 64;
const signals_drain_max: usize = 16;

pub const Callback = *const fn (ctx: ?*anyopaque, fd: c_int, events: u32) void;
pub const HookFn = *const fn (ctx: ?*anyopaque) bool;

pub const Handle = struct {
    index: u16,
    generation: u32,
};

pub const Timer = struct {
    loop: *Loop,
    fd: c_int,
    handle: Handle,

    pub fn arm(self: *const Timer, initial_ms: u32, interval_ms: u32) !void {
        const spec: linux.itimerspec = .{
            .it_interval = msToTimespec(interval_ms),
            .it_value = msToTimespec(initial_ms),
        };
        const rc = linux.timerfd_settime(self.fd, .{}, &spec, null);
        if (linux.errno(rc) != .SUCCESS) return error.TimerArmFailed;
    }

    pub fn disarm(self: *const Timer) !void {
        const spec: linux.itimerspec = .{
            .it_interval = .{ .sec = 0, .nsec = 0 },
            .it_value = .{ .sec = 0, .nsec = 0 },
        };
        const rc = linux.timerfd_settime(self.fd, .{}, &spec, null);
        if (linux.errno(rc) != .SUCCESS) return error.TimerDisarmFailed;
    }

    pub fn drain(self: *const Timer) u64 {
        return drainU64(self.fd);
    }

    pub fn deinit(self: *Timer) void {
        self.loop.removeFd(self.handle);
        if (self.fd >= 0) _ = std.c.close(self.fd);
        self.fd = -1;
    }
};

const Slot = struct {
    active: bool = false,
    generation: u32 = 1,
    fd: c_int = -1,
    events: u32 = 0,
    ctx: ?*anyopaque = null,
    callback: ?Callback = null,
};

pub const Options = struct {
    handle_signals: bool = true,
};

pub const Loop = struct {
    epoll_fd: c_int = -1,
    signal_fd: c_int = -1,
    event_fd: c_int = -1,
    signal_handle: ?Handle = null,
    event_handle: ?Handle = null,
    running: bool = false,
    slots: [slots_max]Slot = @splat(.{}),

    pub fn init(self: *Loop, options: Options) !void {
        self.* = .{};

        const ep_rc = linux.epoll_create1(linux.EPOLL.CLOEXEC);
        if (linux.errno(ep_rc) != .SUCCESS) return error.EpollCreateFailed;
        self.epoll_fd = @intCast(ep_rc);
        errdefer self.deinit();

        const ev_rc = linux.eventfd(0, linux.EFD.NONBLOCK | linux.EFD.CLOEXEC);
        if (linux.errno(ev_rc) != .SUCCESS) return error.EventFdCreateFailed;
        self.event_fd = @intCast(ev_rc);
        self.event_handle = try self.addFd(self.event_fd, linux.EPOLL.IN, null, onEventFd);

        if (options.handle_signals) {
            var mask = linux.sigemptyset();
            linux.sigaddset(&mask, .INT);
            linux.sigaddset(&mask, .TERM);
            if (linux.errno(linux.sigprocmask(linux.SIG.BLOCK, &mask, null)) != .SUCCESS) {
                return error.SigprocmaskFailed;
            }
            const sig_rc = linux.signalfd(-1, &mask, linux.SFD.NONBLOCK | linux.SFD.CLOEXEC);
            if (linux.errno(sig_rc) != .SUCCESS) return error.SignalFdCreateFailed;
            self.signal_fd = @intCast(sig_rc);
            self.signal_handle = try self.addFd(
                self.signal_fd,
                linux.EPOLL.IN,
                self,
                onSignalFd,
            );
        }
    }

    pub fn deinit(self: *Loop) void {
        if (self.signal_handle) |h| {
            self.removeFd(h);
            self.signal_handle = null;
        }
        if (self.event_handle) |h| {
            self.removeFd(h);
            self.event_handle = null;
        }
        if (self.signal_fd >= 0) {
            _ = std.c.close(self.signal_fd);
            self.signal_fd = -1;
        }
        if (self.event_fd >= 0) {
            _ = std.c.close(self.event_fd);
            self.event_fd = -1;
        }
        if (self.epoll_fd >= 0) {
            _ = std.c.close(self.epoll_fd);
            self.epoll_fd = -1;
        }
        self.running = false;
    }

    pub fn addFd(
        self: *Loop,
        fd: c_int,
        events: u32,
        ctx: ?*anyopaque,
        callback: Callback,
    ) !Handle {
        std.debug.assert(self.epoll_fd >= 0);
        std.debug.assert(fd >= 0);
        for (&self.slots, 0..) |*slot, idx| {
            if (slot.active) continue;
            const handle: Handle = .{
                .index = @intCast(idx),
                .generation = slot.generation,
            };
            var ev: linux.epoll_event = .{
                .events = events,
                .data = .{ .u64 = encodeHandle(handle) },
            };
            const rc = linux.epoll_ctl(self.epoll_fd, linux.EPOLL.CTL_ADD, fd, &ev);
            if (linux.errno(rc) != .SUCCESS) return error.EpollAddFailed;
            slot.* = .{
                .active = true,
                .generation = slot.generation,
                .fd = fd,
                .events = events,
                .ctx = ctx,
                .callback = callback,
            };
            return handle;
        }
        return error.TooManyWatchers;
    }

    pub fn modFd(self: *Loop, handle: Handle, events: u32) !void {
        const slot = self.resolveSlot(handle) orelse return error.InvalidHandle;
        if (slot.events == events) return;
        var ev: linux.epoll_event = .{
            .events = events,
            .data = .{ .u64 = encodeHandle(handle) },
        };
        const rc = linux.epoll_ctl(self.epoll_fd, linux.EPOLL.CTL_MOD, slot.fd, &ev);
        if (linux.errno(rc) != .SUCCESS) return error.EpollModFailed;
        slot.events = events;
    }

    pub fn removeFd(self: *Loop, handle: Handle) void {
        const slot = self.resolveSlot(handle) orelse return;
        _ = linux.epoll_ctl(self.epoll_fd, linux.EPOLL.CTL_DEL, slot.fd, null);
        slot.active = false;
        slot.generation +%= 1;
        slot.fd = -1;
        slot.events = 0;
        slot.ctx = null;
        slot.callback = null;
    }

    pub fn addTimer(
        self: *Loop,
        initial_ms: u32,
        interval_ms: u32,
        ctx: ?*anyopaque,
        callback: Callback,
    ) !Timer {
        const flags: linux.TFD = .{ .NONBLOCK = true, .CLOEXEC = true };
        const rc = linux.timerfd_create(.MONOTONIC, flags);
        if (linux.errno(rc) != .SUCCESS) return error.TimerCreateFailed;
        const fd: c_int = @intCast(rc);
        errdefer _ = std.c.close(fd);

        const handle = try self.addFd(fd, linux.EPOLL.IN, ctx, callback);
        var timer: Timer = .{ .loop = self, .fd = fd, .handle = handle };
        errdefer self.removeFd(handle);
        if (initial_ms > 0 or interval_ms > 0) {
            try timer.arm(initial_ms, interval_ms);
        }
        return timer;
    }

    pub fn wake(self: *const Loop) void {
        if (self.event_fd < 0) return;
        const value: u64 = 1;
        _ = std.c.write(self.event_fd, @ptrCast(&value), @sizeOf(u64));
    }

    pub fn stop(self: *Loop) void {
        self.running = false;
    }

    pub fn run(
        self: *Loop,
        hook_ctx: ?*anyopaque,
        before_wait: ?HookFn,
        after_wait: ?HookFn,
    ) !void {
        std.debug.assert(self.epoll_fd >= 0);
        self.running = true;
        var events: [events_batch_max]linux.epoll_event = undefined;

        while (self.running) {
            if (before_wait) |hook| {
                if (!hook(hook_ctx)) break;
            }
            const rc = linux.epoll_wait(self.epoll_fd, &events, events.len, -1);
            const err = linux.errno(rc);
            if (err == .INTR) {
                if (after_wait) |hook| {
                    if (!hook(hook_ctx)) break;
                }
                continue;
            }
            if (err != .SUCCESS) return error.EpollWaitFailed;

            const ready_count: usize = @intCast(rc);
            for (events[0..ready_count]) |ev| {
                if (!self.running) break;
                const handle = decodeHandle(ev.data.u64);
                const slot = self.resolveSlot(handle) orelse continue;
                const cb = slot.callback orelse continue;
                cb(slot.ctx, slot.fd, ev.events);
            }

            if (after_wait) |hook| {
                if (!hook(hook_ctx)) break;
            }
        }
    }

    fn resolveSlot(self: *Loop, handle: Handle) ?*Slot {
        if (handle.index >= slots_max) return null;
        const slot = &self.slots[handle.index];
        if (!slot.active or slot.generation != handle.generation) return null;
        return slot;
    }

    fn onEventFd(_: ?*anyopaque, fd: c_int, _: u32) void {
        _ = drainU64(fd);
    }

    fn onSignalFd(ctx: ?*anyopaque, fd: c_int, _: u32) void {
        const self: *Loop = @ptrCast(@alignCast(ctx orelse return));
        var info: linux.signalfd_siginfo = undefined;
        for (0..signals_drain_max) |_| {
            const count = std.c.read(fd, @ptrCast(&info), @sizeOf(linux.signalfd_siginfo));
            if (count <= 0) break;
            self.stop();
        }
    }
};

fn encodeHandle(handle: Handle) u64 {
    return (@as(u64, handle.generation) << 16) | handle.index;
}

fn decodeHandle(raw: u64) Handle {
    return .{
        .index = @truncate(raw),
        .generation = @truncate(raw >> 16),
    };
}

fn msToTimespec(ms: u32) linux.timespec {
    return .{
        .sec = @intCast(ms / 1000),
        .nsec = @as(isize, @intCast(ms % 1000)) * 1_000_000,
    };
}

fn drainU64(fd: c_int) u64 {
    var total: u64 = 0;
    var value: u64 = 0;
    for (0..8) |_| {
        const count = std.c.read(fd, @ptrCast(&value), @sizeOf(u64));
        if (count != @sizeOf(u64)) break;
        total +|= value;
    }
    return total;
}

test "loop dispatches timerfd event and stops cleanly" {
    const State = struct {
        loop: Loop = .{},
        timer: ?Timer = null,
        ticks: u32 = 0,

        fn onTick(ctx: ?*anyopaque, _: c_int, _: u32) void {
            const st: *@This() = @ptrCast(@alignCast(ctx.?));
            _ = st.timer.?.drain();
            st.ticks += 1;
            st.loop.stop();
        }
    };

    var state: State = .{};
    try state.loop.init(.{ .handle_signals = false });
    defer state.loop.deinit();

    state.timer = try state.loop.addTimer(1, 0, &state, State.onTick);
    defer if (state.timer) |*t| t.deinit();

    try state.loop.run(null, null, null);
    try std.testing.expectEqual(@as(u32, 1), state.ticks);
}

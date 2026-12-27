//! Single-threaded event loop backed by `calloop`.

use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

use calloop::generic::{FdWrapper, Generic};
use calloop::ping::{Ping, make_ping};
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, Mode, PostAction, Readiness, RegistrationToken};
use rustix::event::epoll::EventFlags;
use slotmap::SlotMap;

use crate::id::{FdToken, TimerToken};

const MIN_REPEAT_INTERVAL: Duration = Duration::from_nanos(1);

/// Thread-safe handle that wakes the reactor from any worker thread.
#[derive(Clone)]
pub struct Waker {
    ping: Ping,
}

impl Waker {
    pub fn wake(&self) {
        self.ping.ping();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ReactorOptions {
    pub handle_signals: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum ReactorEvent {
    Fd { token: FdToken, flags: EventFlags },
    Timer { token: TimerToken },
    Wake,
    Signal,
}

#[derive(Default)]
struct DispatchSink {
    events: Vec<ReactorEvent>,
    expired_timers: Vec<TimerToken>,
    signal_received: bool,
}

struct FdEntry {
    fd: RawFd,
    flags: EventFlags,
    reg: Option<RegistrationToken>,
}

/// Single-threaded event reactor backed by `calloop` with fd, timer, waker, and signal sources.
pub struct Reactor {
    event_loop: EventLoop<'static, DispatchSink>,
    waker: Waker,
    fds: SlotMap<FdToken, FdEntry>,
    timers: SlotMap<TimerToken, RegistrationToken>,
    running: bool,
}

impl Reactor {
    pub fn new(options: ReactorOptions) -> io::Result<Self> {
        let event_loop = EventLoop::<DispatchSink>::try_new().map_err(calloop_err_to_io)?;
        let handle = event_loop.handle();

        let (ping, ping_source) = make_ping()?;
        handle
            .insert_source(ping_source, |(), (), sink| {
                sink.events.push(ReactorEvent::Wake);
            })
            .map_err(|e| calloop_err_to_io(e.error))?;

        if options.handle_signals {
            let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM])?;
            handle
                .insert_source(signals, |_, (), sink| {
                    sink.signal_received = true;
                    sink.events.push(ReactorEvent::Signal);
                })
                .map_err(|e| calloop_err_to_io(e.error))?;
        }

        Ok(Self {
            event_loop,
            waker: Waker { ping },
            fds: SlotMap::with_key(),
            timers: SlotMap::with_key(),
            running: false,
        })
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    /// Registers a raw fd with the event loop.
    ///
    /// # Safety
    /// `fd` must remain open until [`Self::remove_fd`] is called for the returned token
    /// or this reactor is dropped.
    pub unsafe fn add_fd(&mut self, fd: RawFd, flags: EventFlags) -> io::Result<FdToken> {
        assert!(fd >= 0);
        let handle = self.event_loop.handle();
        let interest = flags_to_interest(flags);
        let mut insert_err: Option<io::Error> = None;

        let token = self.fds.insert_with_key(|token| {
            // SAFETY: caller guarantees `fd` stays valid until `remove_fd` or reactor drop.
            let wrapper = unsafe { FdWrapper::new(fd) };
            let source = Generic::new(wrapper, interest, Mode::Level);
            let reg = match handle.insert_source(source, move |readiness, _, sink| {
                sink.events.push(ReactorEvent::Fd {
                    token,
                    flags: readiness_to_flags(readiness),
                });
                Ok(PostAction::Continue)
            }) {
                Ok(reg) => Some(reg),
                Err(err) => {
                    insert_err = Some(calloop_err_to_io(err.error));
                    None
                }
            };
            FdEntry { fd, flags, reg }
        });

        if let Some(err) = insert_err {
            self.fds.remove(token);
            return Err(err);
        }
        Ok(token)
    }

    pub fn mod_fd(&mut self, token: FdToken, flags: EventFlags) -> io::Result<()> {
        let Some(entry) = self.fds.get_mut(token) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "invalid fd token"));
        };
        if entry.flags == flags {
            return Ok(());
        }
        let handle = self.event_loop.handle();
        if let Some(old_reg) = entry.reg.take() {
            handle.remove(old_reg);
        }
        // SAFETY: fd is registered and remains valid while present in `self.fds`.
        let wrapper = unsafe { FdWrapper::new(entry.fd) };
        let source = Generic::new(wrapper, flags_to_interest(flags), Mode::Level);
        let reg = handle
            .insert_source(source, move |readiness, _, sink| {
                sink.events.push(ReactorEvent::Fd {
                    token,
                    flags: readiness_to_flags(readiness),
                });
                Ok(PostAction::Continue)
            })
            .map_err(|e| calloop_err_to_io(e.error))?;
        entry.flags = flags;
        entry.reg = Some(reg);
        Ok(())
    }

    pub fn remove_fd(&mut self, token: FdToken) {
        if let Some(entry) = self.fds.remove(token)
            && let Some(reg) = entry.reg
        {
            self.event_loop.handle().remove(reg);
        }
    }

    pub fn add_timer(&mut self, delay: Duration, interval: Option<Duration>) -> TimerToken {
        let handle = self.event_loop.handle();
        let repeat = interval.map(|d| d.max(MIN_REPEAT_INTERVAL));
        let timer = Timer::from_duration(delay);
        self.timers.insert_with_key(|token| {
            handle
                .insert_source(timer, move |_, (), sink| {
                    sink.events.push(ReactorEvent::Timer { token });
                    match repeat {
                        Some(iv) => TimeoutAction::ToDuration(iv),
                        None => {
                            sink.expired_timers.push(token);
                            TimeoutAction::Drop
                        }
                    }
                })
                .expect("calloop timer insertion should not fail")
        })
    }

    pub fn cancel_timer(&mut self, token: TimerToken) -> bool {
        let Some(reg) = self.timers.remove(token) else {
            return false;
        };
        self.event_loop.handle().remove(reg);
        true
    }

    pub fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Waits for events and fills `out` with ready fd, timer, wake, and signal events.
    pub fn poll(
        &mut self,
        timeout: Option<Duration>,
        out: &mut Vec<ReactorEvent>,
    ) -> io::Result<()> {
        out.clear();
        let mut sink = DispatchSink {
            events: std::mem::take(out),
            expired_timers: Vec::new(),
            signal_received: false,
        };
        let res = self.event_loop.dispatch(timeout, &mut sink);
        *out = sink.events;
        for token in sink.expired_timers {
            self.timers.remove(token);
        }
        if sink.signal_received {
            self.running = false;
        }
        res.map_err(calloop_err_to_io)
    }
}

fn flags_to_interest(flags: EventFlags) -> Interest {
    Interest {
        readable: flags.contains(EventFlags::IN),
        writable: flags.contains(EventFlags::OUT),
    }
}

fn readiness_to_flags(readiness: Readiness) -> EventFlags {
    let mut flags = EventFlags::empty();
    if readiness.readable {
        flags |= EventFlags::IN;
    }
    if readiness.writable {
        flags |= EventFlags::OUT;
    }
    if readiness.error {
        flags |= EventFlags::ERR;
    }
    flags
}

fn calloop_err_to_io(err: calloop::Error) -> io::Error {
    match err {
        calloop::Error::IoError(io_err) => io_err,
        other => io::Error::other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn timer_and_waker_fire_in_order() {
        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor init");
        let waker = reactor.waker();
        let t1 = reactor.add_timer(Duration::from_millis(10), None);
        let t2 = reactor.add_timer(Duration::from_millis(25), None);
        waker.wake();

        let mut events = Vec::new();
        let mut saw_wake = false;
        let mut fired = Vec::new();
        let start = Instant::now();
        while fired.len() < 2 && start.elapsed() < Duration::from_secs(1) {
            reactor
                .poll(Some(Duration::from_millis(100)), &mut events)
                .expect("poll");
            for ev in &events {
                match *ev {
                    ReactorEvent::Wake => saw_wake = true,
                    ReactorEvent::Timer { token } => fired.push(token),
                    _ => {}
                }
            }
        }
        assert!(saw_wake);
        assert_eq!(fired, vec![t1, t2]);
        assert_eq!(reactor.timer_count(), 0);
    }

    #[test]
    fn zero_interval_repeating_timer_is_bounded() {
        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor init");
        let token = reactor.add_timer(Duration::ZERO, Some(Duration::ZERO));

        let mut events = Vec::new();
        reactor
            .poll(Some(Duration::from_millis(50)), &mut events)
            .expect("poll");

        let fired = events
            .iter()
            .filter(|ev| matches!(ev, ReactorEvent::Timer { token: t } if *t == token))
            .count();
        assert!(fired >= 1);
        assert!(fired <= 4096);
        assert!(reactor.cancel_timer(token));
        assert_eq!(reactor.timer_count(), 0);
    }
}

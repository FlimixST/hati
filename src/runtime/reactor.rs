use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::epoll::{self, CreateFlags as EpollCreateFlags, EventData, EventFlags};
use rustix::event::{EventfdFlags, eventfd};
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};
use slotmap::{Key, KeyData, SlotMap, new_key_type};

new_key_type! {
    pub struct FdToken;
    pub struct TimerToken;
}

/// Thread-safe handle that wakes the reactor's epoll_wait from any worker thread.
#[derive(Clone)]
pub struct Waker {
    fd: Arc<OwnedFd>,
}

impl Waker {
    pub fn wake(&self) {
        let value = 1u64.to_ne_bytes();
        let _ = rustix::io::write(&*self.fd, &value);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ReactorOptions {
    pub handle_signals: bool,
}

/// Event emitted by the reactor for a registered file descriptor or timer.
#[derive(Debug, Clone, Copy)]
pub enum ReactorEvent {
    Fd { token: FdToken, flags: EventFlags },
    Timer { token: TimerToken },
    Wake,
    Signal,
}

struct FdEntry {
    fd: RawFd,
    flags: EventFlags,
}

struct TimerEntry {
    deadline: Instant,
    interval: Option<Duration>,
    generation: u64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct HeapItem {
    deadline: Instant,
    token: TimerToken,
    generation: u64,
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.deadline
            .cmp(&other.deadline)
            .then_with(|| self.generation.cmp(&other.generation))
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

const SPECIAL_WAKE: u64 = u64::MAX;
const SPECIAL_TIMER: u64 = u64::MAX - 1;
const SPECIAL_SIGNAL: u64 = u64::MAX - 2;
const MAX_TIMER_DELAY: Duration = Duration::from_secs(100 * 365 * 86_400);
const TIMERS_PER_TICK_MAX: usize = 4096;
const DRAIN_INTR_MAX: usize = 16;

/// Single-threaded epoll reactor with one multiplexed timerfd and a thread-safe eventfd waker.
pub struct Reactor {
    epoll_fd: OwnedFd,
    wake_fd: Arc<OwnedFd>,
    timer_fd: OwnedFd,
    signal_fd: Option<OwnedFd>,
    prev_sigmask: Option<libc::sigset_t>,
    fds: SlotMap<FdToken, FdEntry>,
    timers: SlotMap<TimerToken, TimerEntry>,
    timer_heap: BinaryHeap<Reverse<HeapItem>>,
    next_timer_gen: u64,
    timer_dirty: bool,
    running: bool,
}

impl Reactor {
    pub fn new(options: ReactorOptions) -> io::Result<Self> {
        let epoll_fd = epoll::create(EpollCreateFlags::CLOEXEC).map_err(io::Error::from)?;

        let wake_fd = Arc::new(
            eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).map_err(io::Error::from)?,
        );
        epoll::add(
            &epoll_fd,
            &*wake_fd,
            EventData::new_u64(SPECIAL_WAKE),
            EventFlags::IN,
        )
        .map_err(io::Error::from)?;

        let timer_fd = timerfd_create(
            TimerfdClockId::Monotonic,
            TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC,
        )
        .map_err(io::Error::from)?;
        epoll::add(
            &epoll_fd,
            &timer_fd,
            EventData::new_u64(SPECIAL_TIMER),
            EventFlags::IN,
        )
        .map_err(io::Error::from)?;

        let (signal_fd, prev_sigmask) = if options.handle_signals {
            let (sfd, prev_mask) = create_signal_fd()?;
            if let Err(err) = epoll::add(
                &epoll_fd,
                &sfd,
                EventData::new_u64(SPECIAL_SIGNAL),
                EventFlags::IN,
            ) {
                // SAFETY: prev_mask was initialized by pthread_sigmask in create_signal_fd.
                unsafe {
                    libc::pthread_sigmask(libc::SIG_SETMASK, &prev_mask, std::ptr::null_mut());
                }
                return Err(io::Error::from(err));
            }
            (Some(sfd), Some(prev_mask))
        } else {
            (None, None)
        };

        Ok(Self {
            epoll_fd,
            wake_fd,
            timer_fd,
            signal_fd,
            prev_sigmask,
            fds: SlotMap::with_key(),
            timers: SlotMap::with_key(),
            timer_heap: BinaryHeap::new(),
            next_timer_gen: 1,
            timer_dirty: false,
            running: false,
        })
    }

    pub fn waker(&self) -> Waker {
        Waker {
            fd: Arc::clone(&self.wake_fd),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    /// Registers a raw fd with epoll.
    ///
    /// # Safety
    /// `fd` must be a valid, open file descriptor that remains open until [`Self::remove_fd`] is
    /// called for the returned token or this reactor is dropped.
    pub unsafe fn add_fd(&mut self, fd: RawFd, flags: EventFlags) -> io::Result<FdToken> {
        assert!(fd >= 0);
        let token = self.fds.insert(FdEntry { fd, flags });
        let data = EventData::new_u64(token.data().as_ffi());
        // SAFETY: caller guarantees fd stays valid until remove_fd.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        if let Err(err) = epoll::add(&self.epoll_fd, borrowed, data, flags) {
            self.fds.remove(token);
            return Err(io::Error::from(err));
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
        let data = EventData::new_u64(token.data().as_ffi());
        // SAFETY: fd is registered and valid while in self.fds.
        let borrowed = unsafe { BorrowedFd::borrow_raw(entry.fd) };
        epoll::modify(&self.epoll_fd, borrowed, data, flags).map_err(io::Error::from)?;
        entry.flags = flags;
        Ok(())
    }

    pub fn remove_fd(&mut self, token: FdToken) {
        if let Some(entry) = self.fds.remove(token) {
            // SAFETY: fd is still open when caller removes it; ignore EBADF/ENOENT on teardown.
            let borrowed = unsafe { BorrowedFd::borrow_raw(entry.fd) };
            let _ = epoll::delete(&self.epoll_fd, borrowed);
        }
    }

    pub fn add_timer(&mut self, delay: Duration, interval: Option<Duration>) -> TimerToken {
        let now = Instant::now();
        let deadline = now
            .checked_add(delay)
            .unwrap_or_else(|| now + MAX_TIMER_DELAY);
        let interval = interval.map(|d| d.max(Duration::from_nanos(1)));
        let generation = self.next_timer_gen;
        self.next_timer_gen = self.next_timer_gen.wrapping_add(1);
        let token = self.timers.insert(TimerEntry {
            deadline,
            interval,
            generation,
        });
        self.timer_heap.push(Reverse(HeapItem {
            deadline,
            token,
            generation,
        }));
        self.timer_dirty = true;
        token
    }

    pub fn cancel_timer(&mut self, token: TimerToken) -> bool {
        if self.timers.remove(token).is_some() {
            self.timer_dirty = true;
            if self.timer_heap.len() > self.timers.len().saturating_mul(2) + 64 {
                self.timer_heap.retain(|Reverse(item)| {
                    self.timers
                        .get(item.token)
                        .is_some_and(|entry| entry.generation == item.generation)
                });
            }
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Waits for epoll events and fills `out` with ready fd, timer, wake, and signal events.
    pub fn poll(
        &mut self,
        timeout: Option<Duration>,
        out: &mut Vec<ReactorEvent>,
    ) -> io::Result<()> {
        out.clear();
        if self.timer_dirty {
            self.arm_next_timer()?;
            self.timer_dirty = false;
        }

        let timeout = timeout.map(|d| Timespec {
            tv_sec: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(d.subsec_nanos()),
        });

        let mut buf = [std::mem::MaybeUninit::<epoll::Event>::uninit(); 64];
        let ready = match epoll::wait(&self.epoll_fd, &mut buf, timeout.as_ref()) {
            Ok((init, _)) => init,
            Err(Errno::INTR) => return Ok(()),
            Err(err) => return Err(io::Error::from(err)),
        };

        let mut timer_fired = false;
        for ev in ready.iter() {
            let tag = ev.data.u64();
            match tag {
                SPECIAL_WAKE => {
                    drain_u64(&*self.wake_fd);
                    out.push(ReactorEvent::Wake);
                }
                SPECIAL_TIMER => {
                    drain_u64(&self.timer_fd);
                    timer_fired = true;
                }
                SPECIAL_SIGNAL => {
                    if let Some(sfd) = &self.signal_fd {
                        drain_signals(sfd);
                    }
                    self.running = false;
                    out.push(ReactorEvent::Signal);
                }
                raw => {
                    let token = FdToken::from(KeyData::from_ffi(raw));
                    if self.fds.contains_key(token) {
                        out.push(ReactorEvent::Fd {
                            token,
                            flags: ev.flags,
                        });
                    }
                }
            }
        }

        if timer_fired {
            self.collect_expired_timers(out);
            self.arm_next_timer()?;
            self.timer_dirty = false;
        }

        Ok(())
    }

    fn collect_expired_timers(&mut self, out: &mut Vec<ReactorEvent>) {
        let now = Instant::now();
        let mut fired_count = 0usize;
        while fired_count < TIMERS_PER_TICK_MAX {
            let Some(Reverse(top)) = self.timer_heap.peek().copied() else {
                break;
            };
            let Some(entry) = self.timers.get(top.token) else {
                self.timer_heap.pop();
                continue;
            };
            if entry.generation != top.generation {
                self.timer_heap.pop();
                continue;
            }
            if top.deadline > now {
                break;
            }
            self.timer_heap.pop();

            if let Some(interval) = entry.interval {
                let next_gen = self.next_timer_gen;
                self.next_timer_gen = self.next_timer_gen.wrapping_add(1);
                let mut next_deadline = top
                    .deadline
                    .checked_add(interval)
                    .unwrap_or_else(|| now + MAX_TIMER_DELAY);
                if next_deadline <= now {
                    next_deadline = now
                        .checked_add(interval)
                        .unwrap_or_else(|| now + MAX_TIMER_DELAY);
                }
                if let Some(entry_mut) = self.timers.get_mut(top.token) {
                    entry_mut.deadline = next_deadline;
                    entry_mut.generation = next_gen;
                }
                self.timer_heap.push(Reverse(HeapItem {
                    deadline: next_deadline,
                    token: top.token,
                    generation: next_gen,
                }));
            } else {
                self.timers.remove(top.token);
            }
            out.push(ReactorEvent::Timer { token: top.token });
            fired_count += 1;
        }
    }

    fn arm_next_timer(&mut self) -> io::Result<()> {
        let next_deadline = loop {
            let Some(Reverse(top)) = self.timer_heap.peek().copied() else {
                break None;
            };
            match self.timers.get(top.token) {
                Some(entry) if entry.generation == top.generation => break Some(top.deadline),
                _ => {
                    self.timer_heap.pop();
                }
            }
        };

        let spec = match next_deadline {
            None => Itimerspec {
                it_interval: Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
                it_value: Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
            },
            Some(deadline) => {
                let now = Instant::now();
                let rem = if deadline <= now {
                    Duration::from_nanos(1)
                } else {
                    deadline - now
                };
                Itimerspec {
                    it_interval: Timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                    it_value: Timespec {
                        tv_sec: i64::try_from(rem.as_secs()).unwrap_or(i64::MAX),
                        tv_nsec: i64::from(rem.subsec_nanos()),
                    },
                }
            }
        };

        timerfd_settime(&self.timer_fd, TimerfdTimerFlags::empty(), &spec)
            .map_err(io::Error::from)?;
        Ok(())
    }
}

impl Drop for Reactor {
    fn drop(&mut self) {
        if let Some(prev_mask) = self.prev_sigmask.take() {
            // SAFETY: prev_mask was initialized by pthread_sigmask when this reactor blocked signals.
            unsafe {
                libc::pthread_sigmask(libc::SIG_SETMASK, &prev_mask, std::ptr::null_mut());
            }
        }
    }
}

fn drain_u64(fd: impl AsFd) -> u64 {
    let mut buf = [0u8; 8];
    let borrowed = fd.as_fd();
    // eventfd and timerfd reset their counter on a single 8-byte read.
    for _ in 0..DRAIN_INTR_MAX {
        match rustix::io::read(borrowed, &mut buf) {
            Ok(8) => return u64::from_ne_bytes(buf),
            Err(Errno::INTR) => continue,
            _ => return 0,
        }
    }
    0
}

fn create_signal_fd() -> io::Result<(OwnedFd, libc::sigset_t)> {
    use std::os::fd::FromRawFd;

    // SAFETY: mask and prev_mask are valid POD sigset_t structs; signalfd returns a fresh fd.
    unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        let mut prev_mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGINT);
        libc::sigaddset(&mut mask, libc::SIGTERM);
        if libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut prev_mask) != 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if fd < 0 {
            let err = io::Error::last_os_error();
            libc::pthread_sigmask(libc::SIG_SETMASK, &prev_mask, std::ptr::null_mut());
            return Err(err);
        }
        Ok((OwnedFd::from_raw_fd(fd), prev_mask))
    }
}

fn drain_signals(fd: impl AsFd) {
    let mut buf = [0u8; std::mem::size_of::<libc::signalfd_siginfo>()];
    let borrowed = fd.as_fd();
    for _ in 0..16 {
        match rustix::io::read(borrowed, &mut buf) {
            Ok(n) if n == buf.len() => continue,
            Err(Errno::INTR) => continue,
            _ => break,
        }
    }
}

#[cfg(test)]
mod tests {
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
        assert!(fired <= TIMERS_PER_TICK_MAX);
        assert!(reactor.cancel_timer(token));
        assert_eq!(reactor.timer_count(), 0);
    }
}

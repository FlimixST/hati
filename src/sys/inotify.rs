use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

const DRAIN_ITERATIONS_MAX: usize = 32;
const EVENT_BUF_BYTES: usize = 4096;

/// Non-blocking Linux inotify wrapper for file and directory change notifications.
pub struct Inotify {
    fd: OwnedFd,
}

impl Inotify {
    pub fn new() -> io::Result<Self> {
        let fd =
            inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(io::Error::from)?;
        Ok(Self { fd })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn add_dir(&self, path: &str) -> io::Result<i32> {
        if path.is_empty() || path.len() >= 4096 || path.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid watch path",
            ));
        }
        // Omit MODIFY so truncate-then-write saves do not fire mid-write before CLOSE_WRITE.
        let flags = WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO
            | WatchFlags::CREATE
            | WatchFlags::DELETE;
        inotify::add_watch(&self.fd, path, flags).map_err(io::Error::from)
    }

    pub fn remove_watch(&self, wd: i32) {
        if wd >= 0 {
            let _ = inotify::remove_watch(&self.fd, wd);
        }
    }

    /// Drains pending inotify events and returns true if the kernel queue overflowed.
    pub fn drain(&self, mut on_event: impl FnMut(i32, &str)) -> bool {
        let mut buf = [MaybeUninit::<u8>::uninit(); EVENT_BUF_BYTES];
        let mut reader = inotify::Reader::new(&self.fd, &mut buf);
        let mut reads = 0;
        let mut overflowed = false;

        loop {
            if reader.is_buffer_empty() {
                if reads >= DRAIN_ITERATIONS_MAX {
                    return overflowed;
                }
                reads += 1;
            }
            match reader.next() {
                Ok(ev) => {
                    if ev.events().contains(ReadFlags::QUEUE_OVERFLOW) || ev.wd() == -1 {
                        log::warn!("inotify queue overflowed; some file events were dropped");
                        overflowed = true;
                        continue;
                    }
                    let name = ev.file_name().and_then(|s| s.to_str().ok()).unwrap_or("");
                    on_event(ev.wd(), name);
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return overflowed,
                Err(err) => {
                    log::warn!("inotify read failed: {err}");
                    return overflowed;
                }
            }
        }
    }
}

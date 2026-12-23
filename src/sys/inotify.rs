use std::ffi::CStr;
use std::io;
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
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
            .map_err(io::Error::from)?;
        Ok(Self { fd })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn add_dir(&self, path: &str) -> io::Result<i32> {
        if path.is_empty() || path.len() >= 4096 || path.contains('\0') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid watch path"));
        }
        let flags = WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_TO
            | WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::MODIFY;
        inotify::add_watch(&self.fd, path, flags).map_err(io::Error::from)
    }

    pub fn remove_watch(&self, wd: i32) {
        if wd >= 0 {
            let _ = inotify::remove_watch(&self.fd, wd);
        }
    }

    pub fn drain(&self, mut on_event: impl FnMut(i32, &str)) {
        let mut buf = [0u8; EVENT_BUF_BYTES];
        let header_size = std::mem::size_of::<libc::inotify_event>();

        for _ in 0..DRAIN_ITERATIONS_MAX {
            match rustix::io::read(&self.fd, &mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    let mut offset = 0;
                    while offset + header_size <= n {
                        // SAFETY: inotify_event is a POD C struct aligned inside the kernel buffer.
                        let ev = unsafe {
                            std::ptr::read_unaligned(
                                buf.as_ptr().add(offset) as *const libc::inotify_event
                            )
                        };
                        let name_start = offset + header_size;
                        let name_len = ev.len as usize;
                        let name_end = name_start.saturating_add(name_len);
                        if name_end > n {
                            break;
                        }
                        let name = if name_len > 0 {
                            let raw = &buf[name_start..name_end];
                            let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                            std::str::from_utf8(&raw[..nul]).unwrap_or("")
                        } else {
                            ""
                        };
                        on_event(ev.wd, name);
                        offset = name_end;
                    }
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return,
                Err(_) => return,
            }
        }
    }

    pub fn read_flags_unused_guard(&self) -> ReadFlags {
        ReadFlags::empty()
    }
}

pub fn cstr_to_str(bytes: &[u8]) -> &str {
    let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    CStr::from_bytes_until_nul(&bytes[..=nul.min(bytes.len().saturating_sub(1))])
        .ok()
        .and_then(|s| s.to_str().ok())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inotify_watches_tmp() {
        let watcher = Inotify::new().expect("inotify init");
        let wd = watcher.add_dir("/tmp").expect("watch /tmp");
        assert!(wd >= 0);
        watcher.remove_watch(wd);
    }
}

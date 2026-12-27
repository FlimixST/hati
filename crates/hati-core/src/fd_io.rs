use std::io;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;

const DRAIN_CHUNK_BYTES: usize = 8192;
const DRAIN_ITERATIONS_MAX: usize = 256;

/// Sets `O_NONBLOCK` on an open file descriptor.
pub fn set_nonblock(fd: impl AsFd) -> io::Result<()> {
    let borrowed = fd.as_fd();
    let flags = fcntl_getfl(borrowed).map_err(io::Error::from)?;
    if !flags.contains(OFlags::NONBLOCK) {
        fcntl_setfl(borrowed, flags | OFlags::NONBLOCK).map_err(io::Error::from)?;
    }
    Ok(())
}

/// Polls a single file descriptor until `flags` become ready or `deadline` expires.
/// Returns `Ok(true)` if ready, `Ok(false)` on timeout.
pub fn poll_fd_until(fd: impl AsFd, flags: PollFlags, deadline: Instant) -> io::Result<bool> {
    let borrowed = fd.as_fd();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        let rem = deadline - now;
        let timeout = Timespec {
            tv_sec: i64::try_from(rem.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(rem.subsec_nanos()),
        };
        let mut pfds = [PollFd::new(&borrowed, flags)];
        match poll(&mut pfds, Some(&timeout)) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                let revents = pfds[0].revents();
                if revents.intersects(flags | PollFlags::HUP | PollFlags::ERR) {
                    return Ok(true);
                }
            }
            Err(Errno::INTR) => continue,
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

/// Result of draining a non-blocking readable file descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainStatus {
    /// Hit EAGAIN; more data may arrive later.
    WouldBlock,
    /// Reached EOF (0-byte read).
    Eof,
    /// Reached the caller's byte cap before EOF or EAGAIN.
    LimitReached,
}

/// Drains available bytes from a non-blocking fd into `out` up to `max_bytes`.
pub fn drain_fd(fd: impl AsFd, out: &mut Vec<u8>, max_bytes: usize) -> io::Result<DrainStatus> {
    let borrowed = fd.as_fd();
    let mut chunk = [0u8; DRAIN_CHUNK_BYTES];
    let mut total_read = 0usize;

    for _ in 0..DRAIN_ITERATIONS_MAX {
        if total_read >= max_bytes {
            return Ok(DrainStatus::LimitReached);
        }
        let to_read = (max_bytes - total_read).min(chunk.len());
        match rustix::io::read(borrowed, &mut chunk[..to_read]) {
            Ok(0) => return Ok(DrainStatus::Eof),
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                total_read += n;
            }
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => return Ok(DrainStatus::WouldBlock),
            Err(err) => return Err(io::Error::from(err)),
        }
    }

    Ok(DrainStatus::WouldBlock)
}

/// Bounded outgoing byte queue for non-blocking sockets and pipes.
pub struct WriteQueue {
    buf: Vec<u8>,
    offset: usize,
    max_bytes: usize,
}

impl WriteQueue {
    pub fn new(max_bytes: usize) -> Self {
        assert!(max_bytes > 0);
        Self {
            buf: Vec::new(),
            offset: 0,
            max_bytes,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.offset >= self.buf.len()
    }

    pub fn pending_bytes(&self) -> usize {
        self.buf.len().saturating_sub(self.offset)
    }

    /// Appends bytes to the queue, returning `false` if doing so would exceed `max_bytes`.
    pub fn push(&mut self, data: &[u8]) -> bool {
        if self.pending_bytes().saturating_add(data.len()) > self.max_bytes {
            return false;
        }
        self.compact_if_needed();
        self.buf.extend_from_slice(data);
        true
    }

    /// Flushes as many queued bytes as possible to a non-blocking fd.
    /// Returns `Ok(true)` if the queue is now empty, `Ok(false)` if bytes remain.
    pub fn flush(&mut self, fd: impl AsFd) -> io::Result<bool> {
        let borrowed = fd.as_fd();
        for _ in 0..DRAIN_ITERATIONS_MAX {
            if self.offset >= self.buf.len() {
                self.buf.clear();
                self.offset = 0;
                return Ok(true);
            }
            match rustix::io::write(borrowed, &self.buf[self.offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "write returned zero bytes",
                    ));
                }
                Ok(n) => {
                    self.offset += n;
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => {
                    self.compact_if_needed();
                    return Ok(false);
                }
                Err(err) => return Err(io::Error::from(err)),
            }
        }
        self.compact_if_needed();
        Ok(self.is_empty())
    }

    fn compact_if_needed(&mut self) {
        if self.offset == 0 {
            return;
        }
        if self.offset >= self.buf.len() {
            self.buf.clear();
            self.offset = 0;
        } else if self.offset >= 4096 && self.offset * 2 >= self.buf.len() {
            self.buf.drain(..self.offset);
            self.offset = 0;
        }
    }
}

/// Writes `data` to a non-blocking fd with a total wall-clock timeout.
pub fn write_all_timeout(fd: impl AsFd, data: &[u8], timeout: Duration) -> io::Result<()> {
    let borrowed = fd.as_fd();
    let deadline = Instant::now() + timeout;
    let mut written = 0usize;

    while written < data.len() {
        match rustix::io::write(borrowed, &data[written..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "write returned zero bytes",
                ));
            }
            Ok(n) => written += n,
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => {
                if !poll_fd_until(borrowed, PollFlags::OUT, deadline)? {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "write timed out"));
                }
            }
            Err(err) => return Err(io::Error::from(err)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_queue_enforces_capacity_and_flushes_pipe() {
        let (read_fd, write_fd) = rustix::pipe::pipe_with(
            rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK,
        )
        .expect("pipe");

        let mut q = WriteQueue::new(16);
        assert!(q.push(b"hello "));
        assert!(q.push(b"world"));
        assert!(!q.push(b"0123456789"));
        assert_eq!(q.pending_bytes(), 11);

        assert!(q.flush(&write_fd).expect("flush"));
        assert!(q.is_empty());

        let mut received = Vec::new();
        let status = drain_fd(&read_fd, &mut received, 64).expect("drain");
        assert_eq!(status, DrainStatus::WouldBlock);
        assert_eq!(received, b"hello world");
    }
}

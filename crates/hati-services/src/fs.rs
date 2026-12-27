use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use hati_core::{FdToken, Inotify, Reactor, ReactorEvent};
use rustix::event::epoll::EventFlags;
use thiserror::Error;

pub const READ_BYTES_MAX: usize = 16 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_DIR_ENTRIES: usize = 65_536;
const EINTR_RETRIES_MAX: u32 = 1024;

#[derive(Debug, Error)]
pub enum FsError {
    #[error("invalid path")]
    InvalidPath,
    #[error("file not found")]
    NotFound,
    #[error("permission denied")]
    PermissionDenied,
    #[error("path is a directory")]
    IsDirectory,
    #[error("unsupported file type")]
    UnsupportedFileType,
    #[error("file exceeds size limit")]
    TooLarge,
    #[error("operation would block")]
    WouldBlock,
    #[error("directory exceeds entry limit")]
    TooManyEntries,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    File,
    Directory,
    BlockDevice,
    CharDevice,
    NamedPipe,
    UnixSocket,
    Unknown,
}

impl FsKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::BlockDevice => "block_device",
            Self::CharDevice => "character_device",
            Self::NamedPipe => "named_pipe",
            Self::UnixSocket => "unix_domain_socket",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsStat {
    pub kind: FsKind,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsSpace {
    pub total: u64,
    pub used: u64,
    pub avail: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WatchId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsWatchEvent {
    pub id: WatchId,
    pub name: String,
}

/// Multiplexes inotify watch descriptors onto a single reactor fd.
pub struct FsWatcher {
    inotify: Option<Inotify>,
    token: Option<FdToken>,
    watches: HashMap<WatchId, i32>,
    by_wd: HashMap<i32, Vec<WatchId>>,
    next_id: u32,
}

impl FsWatcher {
    pub fn new() -> Self {
        Self {
            inotify: None,
            token: None,
            watches: HashMap::new(),
            by_wd: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn add_watch(&mut self, reactor: &mut Reactor, path: &str) -> Result<WatchId, FsError> {
        self.ensure_inotify(reactor)?;
        let Some(inotify) = self.inotify.as_ref() else {
            return Err(FsError::Io(io::Error::other("inotify unavailable")));
        };
        let wd = inotify.add_dir(path)?;
        let id = WatchId(next_id_u32(&mut self.next_id));
        self.watches.insert(id, wd);
        self.by_wd.entry(wd).or_default().push(id);
        Ok(id)
    }

    pub fn remove_watch(&mut self, id: WatchId) -> bool {
        let Some(wd) = self.watches.remove(&id) else {
            return false;
        };
        let remove_wd = if let Some(ids) = self.by_wd.get_mut(&wd) {
            ids.retain(|&w| w != id);
            if ids.is_empty() {
                self.by_wd.remove(&wd);
                true
            } else {
                false
            }
        } else {
            true
        };
        if remove_wd && let Some(inotify) = &self.inotify {
            inotify.remove_watch(wd);
        }
        true
    }

    pub fn handle_event(&mut self, event: ReactorEvent, out: &mut Vec<FsWatchEvent>) -> bool {
        let ReactorEvent::Fd { token, .. } = event else {
            return false;
        };
        if self.token != Some(token) {
            return false;
        }
        let Some(inotify) = &self.inotify else {
            return true;
        };
        inotify.drain(|wd, name| {
            if let Some(ids) = self.by_wd.get(&wd) {
                for &id in ids {
                    out.push(FsWatchEvent {
                        id,
                        name: name.to_string(),
                    });
                }
            }
        });
        true
    }

    pub fn shutdown(&mut self, reactor: &mut Reactor) {
        if let Some(token) = self.token.take() {
            reactor.remove_fd(token);
        }
        self.inotify = None;
        self.watches.clear();
        self.by_wd.clear();
    }

    fn ensure_inotify(&mut self, reactor: &mut Reactor) -> io::Result<()> {
        if self.token.is_some() {
            return Ok(());
        }
        let inotify = Inotify::new()?;
        // SAFETY: inotify stays owned by self.inotify until shutdown removes the token.
        let token = unsafe { reactor.add_fd(inotify.as_raw_fd(), EventFlags::IN)? };
        self.inotify = Some(inotify);
        self.token = Some(token);
        Ok(())
    }
}

impl Default for FsWatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads a file up to `max_bytes` using O_NONBLOCK and chunked reads.
///
/// Sequential reads avoid `fstat().st_size`, which is 0 for `/proc` and `/sys` files.
/// `O_NONBLOCK` prevents opening a FIFO from blocking the caller thread.
pub fn read_file(path: &str, max_bytes: usize) -> Result<Vec<u8>, FsError> {
    if path.is_empty() || path.contains('\0') {
        return Err(FsError::InvalidPath);
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| match err.kind() {
            ErrorKind::NotFound => FsError::NotFound,
            ErrorKind::PermissionDenied => FsError::PermissionDenied,
            ErrorKind::IsADirectory => FsError::IsDirectory,
            _ => FsError::Io(err),
        })?;

    if let Ok(meta) = file.metadata() {
        let ft = meta.file_type();
        if ft.is_fifo() || ft.is_socket() {
            return Err(FsError::UnsupportedFileType);
        }
    }

    let mut out = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    let mut eintr_count = 0u32;

    while out.len() <= max_bytes {
        let remaining = (max_bytes - out.len()) + 1;
        let to_read = chunk.len().min(remaining);
        match file.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > max_bytes {
                    return Err(FsError::TooLarge);
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {
                eintr_count += 1;
                if eintr_count >= EINTR_RETRIES_MAX {
                    return Err(FsError::Io(err));
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => return Err(FsError::WouldBlock),
            Err(err) => return Err(FsError::Io(err)),
        }
    }
    Ok(out)
}

pub fn write_file(path: &str, data: &[u8]) -> Result<(), FsError> {
    validate_path(path)?;
    std::fs::write(path, data)?;
    Ok(())
}

pub fn append_file(path: &str, data: &[u8]) -> Result<(), FsError> {
    validate_path(path)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(data)?;
    Ok(())
}

pub fn exists(path: &str) -> bool {
    !path.is_empty() && !path.contains('\0') && std::fs::metadata(path).is_ok()
}

pub fn stat(path: &str) -> Result<FsStat, FsError> {
    validate_path(path)?;
    let meta = std::fs::metadata(path)?;
    let ft = meta.file_type();
    let kind = if ft.is_file() {
        FsKind::File
    } else if ft.is_dir() {
        FsKind::Directory
    } else if ft.is_block_device() {
        FsKind::BlockDevice
    } else if ft.is_char_device() {
        FsKind::CharDevice
    } else if ft.is_fifo() {
        FsKind::NamedPipe
    } else if ft.is_socket() {
        FsKind::UnixSocket
    } else {
        FsKind::Unknown
    };
    Ok(FsStat {
        kind,
        size: meta.len(),
        mtime: meta.mtime(),
    })
}

pub fn statvfs(path: &str) -> Result<FsSpace, FsError> {
    validate_path(path)?;
    let vfs = rustix::fs::statvfs(path).map_err(io::Error::from)?;
    let unit: u64 = if vfs.f_frsize > 0 {
        vfs.f_frsize
    } else {
        vfs.f_bsize
    };
    let total = vfs.f_blocks.saturating_mul(unit);
    let free = vfs.f_bfree.saturating_mul(unit);
    let avail = vfs.f_bavail.saturating_mul(unit);
    let used = total.saturating_sub(free);
    Ok(FsSpace {
        total,
        used,
        avail,
        free,
    })
}

pub fn list_dir(path: &str) -> Result<Vec<String>, FsError> {
    validate_path(path)?;
    let entries = std::fs::read_dir(path)?;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= MAX_DIR_ENTRIES {
            return Err(FsError::TooManyEntries);
        }
        out.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(out)
}

pub fn mkdir_all(path: &str) -> Result<(), FsError> {
    validate_path(path)?;
    std::fs::create_dir_all(path)?;
    Ok(())
}

pub fn remove_path(path: &str) -> Result<(), FsError> {
    validate_path(path)?;
    if let Err(file_err) = std::fs::remove_file(path) {
        let is_dir = file_err.kind() == ErrorKind::IsADirectory
            || std::fs::symlink_metadata(Path::new(path)).is_ok_and(|m| m.file_type().is_dir());
        if !is_dir {
            return Err(FsError::Io(file_err));
        }
        std::fs::remove_dir(path)?;
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<(), FsError> {
    if path.is_empty() || path.contains('\0') {
        return Err(FsError::InvalidPath);
    }
    Ok(())
}

fn next_id_u32(counter: &mut u32) -> u32 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn read_file_reads_proc_stat_with_zero_st_size() {
        let data = read_file("/proc/self/stat", READ_BYTES_MAX).expect("read /proc/self/stat");
        assert!(!data.is_empty());
    }

    #[test]
    fn read_file_enforces_max_bytes_and_rejects_fifo() {
        let dir = std::env::temp_dir().join(format!("hati-fs-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let regular = dir.join("sample.txt");
        let regular_str = regular.to_string_lossy().into_owned();
        write_file(&regular_str, b"0123456789").expect("write");
        assert_eq!(read_file(&regular_str, 10).expect("exact"), b"0123456789");
        assert!(matches!(read_file(&regular_str, 5), Err(FsError::TooLarge)));

        let fifo = dir.join("test.fifo");
        let fifo_str = fifo.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&fifo);
        let c_fifo = CString::new(fifo_str.as_str()).expect("cstring");
        // SAFETY: c_fifo is a valid NUL-terminated path.
        let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(rc, 0);
        assert!(matches!(
            read_file(&fifo_str, 64),
            Err(FsError::UnsupportedFileType)
        ));

        let _ = std::fs::remove_file(&fifo);
        let _ = std::fs::remove_file(&regular);
        let _ = std::fs::remove_dir(&dir);
    }
}

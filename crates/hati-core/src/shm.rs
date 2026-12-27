use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

/// Sealed anonymous shared-memory buffer backed by `memfd_create` and `mmap`.
///
/// Sealed with `F_SEAL_SHRINK | F_SEAL_SEAL` so a Wayland compositor reading the
/// mapping cannot trigger SIGBUS if the file were shrunk.
pub struct ShmBuffer {
    fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: ShmBuffer owns its memfd and mmap region exclusively.
unsafe impl Send for ShmBuffer {}

impl ShmBuffer {
    pub fn new(name: &CStr, size_bytes: usize) -> io::Result<Self> {
        assert!(size_bytes > 0);
        let size_u64 = u64::try_from(size_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shm size overflow"))?;

        let fd = memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)
            .map_err(io::Error::from)?;
        ftruncate(&fd, size_u64).map_err(io::Error::from)?;
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::SEAL).map_err(io::Error::from)?;

        // SAFETY: fd is a freshly created, sized memfd; MAP_SHARED allows compositor access.
        let raw_ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                size_bytes,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                &fd,
                0,
            )
            .map_err(io::Error::from)?
        };
        let ptr = NonNull::new(raw_ptr.cast::<u8>())
            .ok_or_else(|| io::Error::other("mmap returned null pointer"))?;

        Ok(Self {
            fd,
            ptr,
            len: size_bytes,
        })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: ptr is valid for self.len bytes for the lifetime of Self.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: ptr is valid and uniquely borrowed for self.len bytes.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        // SAFETY: ptr and len came from a successful mmap call in Self::new.
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_buffer_roundtrips_bytes() {
        let mut buf = ShmBuffer::new(c"hati-shm-test", 4096).expect("shm");
        assert_eq!(buf.len(), 4096);
        buf.as_mut_slice()[..4].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(&buf.as_slice()[..4], &[1, 2, 3, 4]);
    }
}

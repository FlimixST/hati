//! Shared primitives for the hati runtime: canonical IDs, epoll reactor,
//! non-blocking fd helpers, sealed SHM buffers, and inotify watches.

pub mod fd_io;
pub mod id;
pub mod inotify;
pub mod input;
pub mod reactor;
pub mod shm;

pub use fd_io::{WriteQueue, drain_fd, poll_fd_until, set_nonblock};
pub use id::{FdToken, TimerToken, WindowId};
pub use inotify::Inotify;
pub use input::{CursorShape, Modifiers, Position};
pub use reactor::{Reactor, ReactorEvent, ReactorOptions, Waker};
pub use shm::ShmBuffer;

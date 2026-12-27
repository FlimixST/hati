use slotmap::new_key_type;

new_key_type! {
    /// Canonical window identifier shared across Wayland, graphics, UI, and app layers.
    pub struct WindowId;
    /// Registration handle for a file descriptor in the epoll reactor.
    pub struct FdToken;
    /// Registration handle for a timer in the epoll reactor.
    pub struct TimerToken;
}

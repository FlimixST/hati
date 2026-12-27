//! Hati Wayland desktop shell runtime, Luau bindings, hot reload, and CLI entry points.

pub mod app;
pub mod error_surface;
pub mod hot_reload;
pub mod perf;
pub mod runtime;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

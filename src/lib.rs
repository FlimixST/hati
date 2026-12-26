pub mod app;
pub(crate) mod error_surface;
pub mod gpu;
pub mod platform;
pub mod runtime;
pub mod services;
pub mod sys;
pub mod ui;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

//! Wayland protocol integration: surfaces, windows, popups, input, clipboard,
//! window manager tracking, global hotkeys, and screencopy/DMA-BUF capture.

pub mod capture;
pub mod hotkeys;
pub mod protocols;
pub mod surface;
pub mod types;
pub mod wayland;
pub mod window;
pub mod wm;

pub use capture::{
    BufferDamage, CaptureBackend, CaptureFrame, CaptureManager, CaptureSlot, DamageRect,
    DmaBufBuffer, DmaBufFormatInfo, GbmDevice, OutputCaptureError, capture_output_rgba,
    capture_output_rgba_screencopy, query_vulkan_dmabuf_modifiers,
};
pub use hotkeys::{
    HotkeyBackup, HotkeyError, HotkeyManager, ParsedCombo, XxModifiers, parse_combo, parse_keysym,
};
pub use surface::{SCALE_BASE, Surface};
pub use types::{
    AnchorRect, Anchors, CapturedImage, CursorShape, HotkeyEvent, HotkeyEventKind, InputMode,
    InputRect, Keyboard, Layer, Margins, Modifiers, OutputInfo, PopupAlign, PopupPlacement,
    Position, WindowEvent, WindowId, WindowKind, WindowOptions, WmSnapshot, WmWindow, WmWorkspace,
};
pub use wayland::{WaylandConnection, WaylandError, WaylandState};
pub use window::{PlatformWindow, WindowRole};
pub use wm::{WmTracker, match_toplevel_index};
